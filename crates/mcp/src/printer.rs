use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};
use slicer_editor::{Command, Section};
use slicer_model::{Document, Machine, MachineId, Plate, PlateId, SettingValue, SlotIndex, Transform};
use slicer_profiles::{Catalog, Change, DropReason, RetargetError, Retargeted, Target, retarget};

use crate::answer::fields;
use crate::bounds::Measures;

const TOLERANCE: f64 = 0.01;
const MOST_LISTED: usize = 8;

#[derive(Clone, Debug)]
pub struct PrinterChange {
    pub commands: Vec<Command>,
    pub settings: Option<Retargeted>,
    pub is_moved: bool,
    pub is_tower_moved: bool,
    pub has_place_for_tower: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrinterRefusal {
    NoSuchPlate,
    NoSuchMachine,
    TooManyColors { colors: usize, places: usize },
}

fn old_bed(document: &Document, plate: &Plate) -> Option<[f64; 2]> {
    let area = slicer_editor::effective(&document.profiles, &plate.settings.printer, "printable_area")?;
    let corners: Vec<&str> = match area {
        SettingValue::One(text) => text.split(',').collect(),
        SettingValue::Many(texts) => texts.iter().map(String::as_str).collect(),
    };
    let corners: Option<Vec<[f64; 2]>> = corners
        .iter()
        .map(|corner| corner.split_once('x').and_then(|(x, y)| Some([x.trim().parse().ok()?, y.trim().parse().ok()?])))
        .collect();
    let corners = corners.filter(|corners| !corners.is_empty() && corners.iter().flatten().all(|value: &f64| value.is_finite()))?;
    let edge = |axis: usize, pick: fn(f64, f64) -> f64| corners.iter().map(|corner| corner[axis]).reduce(pick).unwrap_or(0.0);
    let starts_at_zero = (0..2).all(|axis| edge(axis, f64::min) == 0.0);
    starts_at_zero.then(|| [edge(0, f64::max), edge(1, f64::max)])
}

fn is_outside([low, high]: [f64; 2], bed: f64, shift: f64) -> bool {
    low + shift < -TOLERANCE || high + shift > bed + TOLERANCE
}

fn shift_for([low, high]: [f64; 2], old: Option<f64>, bed: f64) -> f64 {
    let same_middle = old.map_or(0.0, |old| (bed - old) / 2.0);
    if is_outside([low, high], bed, same_middle) { (bed - low - high) / 2.0 } else { same_middle }
}

fn bring_inside(document: &Document, measures: &mut Measures, plate: &Plate, machine: &Machine) -> Option<(Command, bool)> {
    let mut low = [f64::INFINITY; 2];
    let mut high = [f64::NEG_INFINITY; 2];
    for placement in &plate.placements {
        let object = document.objects.get(&placement.object)?;
        let bounds = measures.piece(object, placement)?;
        for axis in 0..2 {
            low[axis] = low[axis].min(bounds.low[axis]);
            high[axis] = high[axis].max(bounds.high[axis]);
        }
    }
    let old = old_bed(document, plate);
    let mut was_outside = false;
    let shift: [f64; 2] = std::array::from_fn(|axis| {
        let bed = f64::from(machine.bed[axis]);
        was_outside |= is_outside([low[axis], high[axis]], bed, 0.0);
        shift_for([low[axis], high[axis]], old.map(|old| old[axis]), bed)
    });
    if plate.placements.is_empty() || shift == [0.0; 2] || shift.iter().any(|shift| !shift.is_finite()) {
        return None;
    }
    let moved = |transform: &Transform| {
        let mut moved = transform.clone();
        moved.0[9] += shift[0];
        moved.0[10] += shift[1];
        moved
    };
    let pieces = plate.placements.iter();
    let transforms = pieces.map(|placement| (placement.id.clone().into(), moved(&placement.transform))).collect();
    Some((Command::SetTransforms { transforms }, was_outside))
}

fn only_the_machine(plate: &Plate, old: Option<&Machine>, machine: &Machine) -> Result<Vec<Command>, PrinterRefusal> {
    let used: BTreeSet<usize> = plate
        .placements
        .iter()
        .flat_map(|placement| placement.color_map.values())
        .chain(&plate.reserved_slots)
        .map(|slot| usize::from(slot.0))
        .collect();
    if used.len() > machine.places.len() {
        return Err(PrinterRefusal::TooManyColors { colors: used.len(), places: machine.places.len() });
    }
    let same_place = |place: u8| {
        let name = old?.places.get(usize::from(place))?;
        machine.places.iter().position(|own| own == name)
    };
    let palette = &plate.settings.palette;
    let mut taken = BTreeSet::new();
    let mut places: Vec<Option<usize>> =
        palette.iter().map(|slot| slot.feeder_place.and_then(same_place).filter(|place| taken.insert(*place))).collect();
    for slot in used.iter().filter(|slot| **slot < palette.len()) {
        if places[*slot].is_some() {
            continue;
        }
        let free = (0..machine.places.len()).find(|place| taken.insert(*place));
        let lender = || (0..places.len()).find(|other| !used.contains(other) && places[*other].is_some());
        places[*slot] = match free {
            Some(free) => Some(free),
            None => lender().and_then(|lender| places[lender].take()),
        };
    }
    let places: BTreeMap<SlotIndex, Option<u8>> = (0_u8..)
        .map(SlotIndex)
        .zip(places.into_iter().map(|place| place.and_then(|place| u8::try_from(place).ok())))
        .collect();
    let id = plate.id.clone();
    let mut commands = vec![Command::SetMachine { plate: id.clone().into(), machine: Some(machine.id.clone()) }];
    if !places.is_empty() {
        commands.push(Command::SetFeederPlaces { plate: id.into(), places });
    }
    Ok(commands)
}

pub fn printer_change(
    document: &Document,
    plate: &PlateId,
    machine: &MachineId,
    machines: &[Machine],
    catalog: Option<&Catalog>,
    measures: &mut Measures,
) -> Result<PrinterChange, PrinterRefusal> {
    let own = document.plates.iter().find(|own| own.id == *plate).ok_or(PrinterRefusal::NoSuchPlate)?;
    let find = |id: &MachineId| machines.iter().find(|machine| machine.id == *id);
    let machine = find(machine).ok_or(PrinterRefusal::NoSuchMachine)?;
    let target = catalog.and_then(|catalog| catalog.target(&machine.id));
    let target = target.map(|target| Target { machine: machine.clone(), ..target.clone() });
    let (mut commands, settings) = match target {
        Some(target) => match retarget(document, plate, &target) {
            Ok(settings) => (settings.commands(plate), Some(settings)),
            Err(RetargetError::UnknownPlate(_)) => return Err(PrinterRefusal::NoSuchPlate),
            Err(RetargetError::TooManyColors { colors, places }) => {
                return Err(PrinterRefusal::TooManyColors { colors, places });
            }
        },
        None => (only_the_machine(own, own.machine.as_ref().and_then(find), machine)?, None),
    };
    let inside = bring_inside(document, measures, own, machine);
    let is_moved = inside.as_ref().is_some_and(|(_, was_outside)| *was_outside);
    commands.extend(inside.map(|(command, _)| command));
    let tower = crate::tower::after(document, machines, plate, &mut commands);
    let has_place_for_tower = !matches!(tower, Err(slicer_layout::Problem::NoPlaceForTower(_)));
    let is_tower_moved = tower.unwrap_or(false);
    Ok(PrinterChange { commands, settings, is_moved, is_tower_moved, has_place_for_tower })
}

fn short(value: &SettingValue) -> String {
    let text = match value {
        SettingValue::One(text) => text,
        SettingValue::Many(texts) => texts.first().map_or("", String::as_str),
    };
    if text.chars().count() > 24 { "...".to_owned() } else { text.to_owned() }
}

impl PrinterChange {
    fn tower_words(&self) -> Value {
        match (self.has_place_for_tower, self.is_tower_moved) {
            (false, _) => json!("does not fit on this plate; no pieces were moved: remove a piece or merge colors"),
            (true, true) => json!("moved to a free place inside the plate"),
            (true, false) => Value::Null,
        }
    }

    pub(crate) fn describe(&self, plate: &str) -> Value {
        let Some(settings) = &self.settings else {
            let missing = "profiles of this printer were not found; print settings are still those of the old printer";
            return fields([
                ("plate", json!(plate)),
                ("settings", json!(missing)),
                ("moved_into_the_bed", if self.is_moved { json!(true) } else { Value::Null }),
                ("purge_tower", self.tower_words()),
            ]);
        };
        let mut profiles = Vec::new();
        let mut guessed = Vec::new();
        let mut dropped: Vec<&String> = Vec::new();
        let mut limited = Map::new();
        let mut others = Vec::new();
        for change in &settings.changes {
            match change {
                Change::Profile { section: Section::Process, to, .. } => profiles.push(to),
                Change::MaterialGuessed { from, to, .. } => guessed.push(format!("{from} -> {to}")),
                Change::Dropped { reason: DropReason::CustomGcode, .. } => others.push("custom G-code of the old printer removed".to_owned()),
                Change::Dropped { key, reason: DropReason::MachineDependent | DropReason::ShopRule | DropReason::MissingColor, .. } => {
                    dropped.push(key);
                }
                Change::Limited { key, from, to } => drop(limited.insert(key.clone(), json!(format!("{from} -> {to}")))),
                Change::PlateType { to, .. } => others.push(match to.as_str() {
                    slicer_profiles::SMOOTH_PLATE => "smooth plate".to_owned(),
                    slicer_profiles::TEXTURED_PLATE => "textured plate".to_owned(),
                    other => format!("plate type: {other}"),
                }),
                Change::PurgeIntoInfill { on } => others.push(if *on { "purge goes into the infill" } else { "purge no longer goes into the infill" }.to_owned()),
                Change::Purge { .. } => others.push("purge amounts recalculated for the colors".to_owned()),
                _ => {}
            }
        }
        let has_no_effect = |key: &str| slicer_profiles::without_effect(&settings.machine, key).is_some();
        let purge = &settings.settings.purge;
        let switches = [("flush_into_infill", purge.into_infill), ("flush_into_objects", purge.into_objects), ("flush_into_support", purge.into_support)];
        let idle: Vec<&str> = switches.into_iter().filter(|(key, is_on)| *is_on && has_no_effect(key)).map(|(key, _)| key).collect();
        if !idle.is_empty() {
            others.push(format!("{} stays as it was but does nothing here: this printer purges by itself, outside the pieces", idle.join(", ")));
        }
        others.dedup();
        let kept = settings.kept.iter().filter(|kept| !matches!(kept.section, Section::Filament(_)));
        let kept: Map<String, Value> = kept.take(MOST_LISTED).map(|kept| (kept.key.clone(), json!(short(&kept.value)))).collect();
        let idle_settings: Vec<&String> = settings.kept.iter().map(|kept| &kept.key).filter(|key| has_no_effect(key)).take(MOST_LISTED).collect();
        dropped.sort();
        dropped.dedup();
        let more = dropped.len().saturating_sub(MOST_LISTED);
        dropped.truncate(MOST_LISTED);
        let mut pieces: Vec<&String> = settings.piece_settings.iter().map(|setting| &setting.key).collect();
        pieces.sort();
        pieces.dedup();
        pieces.truncate(MOST_LISTED);
        fields([
            ("plate", json!(plate)),
            ("process", json!(profiles)),
            ("kept_from_file", Value::Object(kept)),
            ("kept_but_does_nothing_on_this_printer", json!(idle_settings)),
            ("back_to_normal", json!(dropped)),
            ("more_back_to_normal", if more > 0 { json!(more) } else { Value::Null }),
            ("limited", Value::Object(limited)),
            ("similar_filament_used", json!(guessed)),
            ("piece_exceptions_to_check", json!(pieces)),
            ("also", json!(others)),
            ("moved_into_the_bed", if self.is_moved { json!(true) } else { Value::Null }),
            ("purge_tower", self.tower_words()),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::shift_for;

    #[test]
    fn the_layout_stays_in_the_middle_of_another_bed() {
        assert_eq!(shift_for([10.0, 246.0], Some(256.0), 260.0), 2.0);
        assert_eq!(shift_for([100.0, 150.0], Some(256.0), 180.0), -38.0);
        assert_eq!(shift_for([10.0, 110.0], Some(256.0), 180.0), 30.0);
        assert_eq!(shift_for([10.0, 50.0], None, 180.0), 0.0);
    }
}
