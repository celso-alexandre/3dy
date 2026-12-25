use std::collections::{BTreeMap, BTreeSet};

use slicer_editor::{Batch, Command, Editor, Origin, PlateTarget, PurgeChange};
use slicer_model::{Document, Machine, ObjectId, Placement, Plate, PlateId, ProfileUse, Settings, SlotIndex, Transform};

use crate::bounds::Measures;
use crate::text::say;

const TOWER_PLACE: [&str; 2] = ["wipe_tower_x", "wipe_tower_y"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlateRefusal {
    OnePiece,
    OnePlate,
    OtherSettings,
    OtherPauses,
    TooManyColors,
    DoesNotFit,
    NotPossible,
}

impl PlateRefusal {
    pub fn words(self) -> String {
        match self {
            Self::OnePiece => say!("plates.one_piece"),
            Self::OnePlate => say!("plates.one_plate"),
            Self::OtherSettings => say!("plates.other_settings"),
            Self::OtherPauses => say!("plates.other_pauses"),
            Self::TooManyColors => say!("plates.too_many_colors"),
            Self::DoesNotFit => say!("plates.does_not_fit"),
            Self::NotPossible => say!("plates.not_possible"),
        }
    }
}

pub fn readable_name(name: &str) -> Option<String> {
    let name = name.trim();
    let stem = name.rsplit_once('.').filter(|(_, end)| ["stl", "obj", "3mf", "step", "stp", "amf"].contains(&&*end.to_lowercase()));
    let words = stem.map_or(name, |(stem, _)| stem).replace('_', " ");
    let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
    let letters: String = words.chars().filter(|letter| letter.is_alphabetic()).flat_map(char::to_lowercase).collect();
    let generic = ["", "assemble", "assembly", "object", "obj", "mesh", "model", "part", "group", "body", "untitled", "unnamed", "shape", "stl", "component", "geometry"];
    let is_code = words.split([' ', '.']).any(|word| word.len() >= 12 && word.chars().all(|letter| letter.is_ascii_hexdigit()));
    (!is_code && letters.chars().count() >= 2 && !generic.contains(&&*letters)).then_some(words)
}

pub fn different_pieces(plate: &Plate) -> Vec<ObjectId> {
    let mut found: Vec<ObjectId> = Vec::new();
    for placement in &plate.placements {
        if !found.contains(&placement.object) {
            found.push(placement.object.clone());
        }
    }
    found
}

fn draft(document: &Document, machines: &[Machine], commands: &[Command]) -> Option<Document> {
    let mut editor = Editor::new(document.clone());
    editor.set_machines(machines.to_vec());
    editor.set_known_settings(crate::knowledge::Knowledge::standard().keys());
    Some(editor.dry_run(&Batch::new(Origin::Person, "", commands.to_vec())).ok()?.document)
}

fn no_longer_full(document: &Document, objects: &BTreeSet<ObjectId>) -> Vec<Command> {
    let full = document.units.values().filter(|unit| unit.full.is_some() && unit.members.iter().any(|member| objects.contains(&member.object)));
    full.map(|unit| Command::SetUnitFull { unit: unit.id.clone().into(), full: None, plates: Vec::new() }).collect()
}

fn centered(document: &Document, machines: &[Machine], measures: &mut Measures, plate: &Plate) -> Option<Command> {
    let machine = plate.machine.as_ref().and_then(|id| machines.iter().find(|machine| machine.id == *id))?;
    let (mut low, mut high) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for placement in &plate.placements {
        let bounds = measures.piece(document.objects.get(&placement.object)?, placement)?;
        for axis in 0..2 {
            low[axis] = low[axis].min(bounds.low[axis]);
            high[axis] = high[axis].max(bounds.high[axis]);
        }
    }
    let shift: [f64; 2] = std::array::from_fn(|axis| (f64::from(machine.bed[axis]) - low[axis] - high[axis]) / 2.0);
    let fits = (0..2).all(|axis| high[axis] - low[axis] <= f64::from(machine.bed[axis]));
    let is_on_the_tower = slicer_layout::towers(document, plate).is_some_and(|(at, size)| {
        (0..2).all(|axis| low[axis] + shift[axis] < at[axis] + size[axis] && high[axis] + shift[axis] > at[axis])
    });
    if !fits || is_on_the_tower || shift.iter().any(|shift| !shift.is_finite()) {
        return None;
    }
    let moved = |placement: &Placement| {
        let mut transform: Transform = placement.transform.clone();
        transform.0[9] += shift[0];
        transform.0[10] += shift[1];
        (placement.id.clone().into(), transform)
    };
    Some(Command::SetTransforms { transforms: plate.placements.iter().map(moved).collect() })
}

pub fn split(document: &Document, machines: &[Machine], measures: &mut Measures, plate: &PlateId, prefix: &str) -> Result<Vec<Command>, PlateRefusal> {
    let at = document.plates.iter().position(|own| own.id == *plate).ok_or(PlateRefusal::NotPossible)?;
    let own = &document.plates[at];
    let pieces = different_pieces(own);
    if pieces.len() < 2 {
        return Err(PlateRefusal::OnePiece);
    }
    let mut commands = no_longer_full(document, &pieces.iter().cloned().collect());
    let was_full = !commands.is_empty();
    let mut labels: BTreeSet<String> = document.plates.iter().map(|plate| plate.label.clone()).collect();
    let mut names = Vec::new();
    for (place, object) in pieces.iter().enumerate().skip(1) {
        let readable = document.objects.get(object).and_then(|object| readable_name(&object.name)).filter(|name| !labels.contains(name));
        let label = readable.unwrap_or_else(|| {
            if own.label.trim().is_empty() {
                return String::new();
            }
            let numbered = (place + 1..).map(|number| format!("{} {number}", own.label.trim()).trim().to_owned());
            numbered.into_iter().find(|label| !labels.contains(label)).unwrap_or_default()
        });
        labels.insert(label.clone());
        let name = format!("{prefix}{place}");
        commands.push(Command::DuplicatePlate { name: Some(name.clone()), plate: plate.clone().into(), at: Some(at + place), label, with_pieces: false });
        let moved = own.placements.iter().filter(|placement| placement.object == *object);
        commands.extend(moved.map(|placement| Command::MovePiece {
            piece: placement.id.clone().into(),
            to: Some(PlateTarget::New(name.clone())),
            transform: None,
            color_map: Some(placement.color_map.clone()),
        }));
        names.push(name);
    }
    commands.push(Command::RemoveUnusedColors { plate: plate.clone().into() });
    commands.extend(names.iter().map(|name| Command::RemoveUnusedColors { plate: PlateTarget::New(name.clone()) }));
    let separated = draft(document, machines, &commands).ok_or(PlateRefusal::NotPossible)?;
    let settled = separated.plates.get(at..at + pieces.len()).ok_or(PlateRefusal::NotPossible)?;
    for plate in settled {
        let center = if was_full { None } else { centered(&separated, machines, measures, plate) };
        match center {
            Some(center) => commands.push(center),
            None => commands.extend(slicer_layout::arrange_plate(&separated, machines, &plate.id, 0.0).unwrap_or_default().into_iter().filter(|command| matches!(command, Command::SetTransforms { .. }))),
        }
    }
    draft(document, machines, &commands).map(|_| commands).ok_or(PlateRefusal::NotPossible)
}

pub fn own_purge_left(document: &Document, machines: &[Machine], plate: &PlateId, commands: &[Command]) -> usize {
    let Some(before) = document.plates.iter().find(|own| own.id == *plate) else { return 0 };
    let Some(after) = draft(document, machines, commands) else { return 0 };
    let mut usual = before.settings.clone();
    usual.purge.volumes = Vec::new();
    slicer_threemf::fill_blank_purge(&mut usual, &document.profiles);
    let known: BTreeSet<&PlateId> = document.plates.iter().map(|own| &own.id).collect();
    let made: Vec<&Plate> = after.plates.iter().filter(|own| own.id == *plate || !known.contains(&own.id)).collect();
    let palette = &before.settings.palette;
    let has = |own: &Plate, slot: usize| own.settings.palette.iter().any(|other| other.color == palette[slot].color && other.filament == palette[slot].filament);
    let amount = |volumes: &[Vec<String>], from: usize, to: usize| volumes.get(from).and_then(|row| row.get(to)).and_then(|cell| cell.trim().parse::<f64>().ok());
    let is_left = |(from, to): &(usize, usize)| {
        let own = amount(&before.settings.purge.volumes, *from, *to).zip(amount(&usual.purge.volumes, *from, *to));
        let is_used = |slot: usize| made.iter().any(|plate| has(plate, slot));
        own.is_some_and(|(own, usual)| (own - usual).abs() > 1.0) && is_used(*from) && is_used(*to) && !made.iter().any(|plate| has(plate, *from) && has(plate, *to))
    };
    (0..palette.len()).flat_map(|from| (0..palette.len()).map(move |to| (from, to))).filter(|(from, to)| from != to).filter(is_left).count()
}

fn is_same_process(first: &ProfileUse, second: &ProfileUse) -> bool {
    let without_tower = |used: &ProfileUse| {
        let changes = used.changes.iter().filter(|(key, _)| !TOWER_PLACE.contains(&key.as_str()));
        changes.map(|(key, value)| (key.clone(), value.clone())).collect::<Settings>()
    };
    first.profile == second.profile && without_tower(first) == without_tower(second)
}

fn family(plate: &Plate) -> BTreeSet<&PlateId> {
    plate.copied_from.iter().chain([&plate.id]).collect()
}

pub fn separated_from(document: &Document, plate: &PlateId) -> Vec<PlateId> {
    let Some(own) = document.plates.iter().find(|own| own.id == *plate) else { return Vec::new() };
    let related = document.plates.iter().filter(|other| !family(other).is_disjoint(&family(own))).map(|other| other.id.clone());
    let related: Vec<PlateId> = related.collect();
    if related.len() > 1 { related } else { document.plates.iter().map(|plate| plate.id.clone()).collect() }
}

pub fn gather(document: &Document, machines: &[Machine], plates: &[PlateId], pauses: impl Fn(&Plate) -> usize) -> Result<Vec<Command>, PlateRefusal> {
    let chosen: Vec<&Plate> = document.plates.iter().filter(|plate| plates.contains(&plate.id)).collect();
    let [first, others @ ..] = &chosen[..] else { return Err(PlateRefusal::OnePlate) };
    if others.is_empty() {
        return Err(PlateRefusal::OnePlate);
    }
    let own = &first.settings;
    let mut palette = own.palette.clone();
    let mut commands = no_longer_full(document, &chosen.iter().flat_map(|plate| &plate.placements).map(|placement| placement.object.clone()).collect());
    let mut moves = Vec::new();
    let mut known_purge: BTreeMap<(usize, usize), String> = BTreeMap::new();
    for other in others {
        let theirs = &other.settings;
        let has_same_purge = (own.purge.into_infill, own.purge.into_objects, own.purge.into_support) == (theirs.purge.into_infill, theirs.purge.into_objects, theirs.purge.into_support);
        if first.machine != other.machine || own.printer != theirs.printer || !is_same_process(&own.process, &theirs.process) || own.plate_type != theirs.plate_type || own.purge.multiplier != theirs.purge.multiplier || !has_same_purge {
            return Err(PlateRefusal::OtherSettings);
        }
        let changes = |plate: &Plate| pauses(plate) + plate.reserved_slots.len();
        let counts = (changes(first), changes(other));
        if counts.0 != counts.1 || (counts.0 > 0 && family(first).is_disjoint(&family(other))) {
            return Err(PlateRefusal::OtherPauses);
        }
        let mut slots = BTreeMap::new();
        for (index, wanted) in theirs.palette.iter().enumerate() {
            let known = palette.iter().position(|slot| slot.color == wanted.color && slot.filament == wanted.filament);
            let at = known.unwrap_or_else(|| {
                let is_taken = wanted.feeder_place.is_some_and(|place| palette.iter().any(|slot| slot.feeder_place == Some(place)));
                let mut slot = wanted.clone();
                slot.feeder_place = slot.feeder_place.filter(|_| !is_taken);
                commands.push(Command::AddColor { plate: first.id.clone().into(), slot: slot.clone() });
                palette.push(slot);
                palette.len() - 1
            });
            slots.insert(SlotIndex(index as u8), SlotIndex(at as u8));
        }
        let place = |index: usize| slots.get(&SlotIndex(index as u8)).map(|slot| usize::from(slot.0));
        for (from, row) in theirs.purge.volumes.iter().enumerate() {
            for (to, cell) in row.iter().enumerate().filter(|(_, cell)| !cell.trim().is_empty()) {
                if let (Some(from), Some(to)) = (place(from), place(to)) {
                    known_purge.entry((from, to)).or_insert_with(|| cell.clone());
                }
            }
        }
        moves.extend(other.placements.iter().map(|placement| Command::MovePiece {
            piece: placement.id.clone().into(),
            to: Some(first.id.clone().into()),
            transform: None,
            color_map: Some(placement.color_map.iter().map(|(color, slot)| (*color, slots.get(slot).copied().unwrap_or(*slot))).collect()),
        }));
        moves.push(Command::RemovePlate { plate: other.id.clone().into() });
    }
    let places = first.machine.as_ref().and_then(|id| machines.iter().find(|machine| machine.id == *id)).map(|machine| machine.places.len());
    if places.is_some_and(|places| palette.len() > places) {
        return Err(PlateRefusal::TooManyColors);
    }
    commands.extend(moves);
    let mut gathered = draft(document, machines, &commands).ok_or(PlateRefusal::NotPossible)?;
    if let Some(plate) = gathered.plates.iter().find(|plate| plate.id == first.id) {
        let mut volumes = plate.settings.purge.volumes.clone();
        for ((from, to), known) in known_purge {
            if let Some(cell) = volumes.get_mut(from).and_then(|row| row.get_mut(to)).filter(|cell| cell.trim().is_empty()) {
                *cell = known;
            }
        }
        if volumes != plate.settings.purge.volumes {
            let mut settings = plate.settings.clone();
            settings.purge.volumes = volumes;
            slicer_threemf::fill_blank_purge(&mut settings, &gathered.profiles);
            let change = PurgeChange { volumes: Some(settings.purge.volumes), ..PurgeChange::default() };
            commands.push(Command::SetPurge { plate: first.id.clone().into(), change });
            gathered = draft(document, machines, &commands).ok_or(PlateRefusal::NotPossible)?;
        }
    }
    let arranged = slicer_layout::arrange_plate(&gathered, machines, &first.id, 0.0).map_err(|_| PlateRefusal::DoesNotFit)?;
    commands.extend(arranged);
    draft(document, machines, &commands).map(|_| commands).ok_or(PlateRefusal::NotPossible)
}
