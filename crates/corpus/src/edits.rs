use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;

use slicer_editor::{Batch, Command, Editor, Origin, PlateTarget, Section, SlotChange, Target, UnitTarget};
use slicer_model::{Color, ColorId, Document, PaletteSlot, Plate, PlateId, ObjectId, ProfileKind, ProfileUse, SettingValue, SlotIndex, UnitId};

use crate::checks::variant;

pub struct Edited {
    pub editor: Editor,
    pub before: Document,
    pub touched: BTreeSet<PlateId>,
}

pub enum Attempt {
    Done(Box<Edited>),
    NotPossible(&'static str),
}

fn batch(commands: Vec<Command>) -> Batch {
    Batch::new(Origin::Person, "corpus", commands)
}

fn number(raw: &str, places: &[SettingValue]) -> SettingValue {
    match places.first() {
        Some(SettingValue::Many(values)) => SettingValue::Many(vec![raw.to_owned(); values.len().max(1)]),
        _ => SettingValue::One(raw.to_owned()),
    }
}

fn effective(document: &Document, using: &ProfileUse, key: &str) -> Vec<SettingValue> {
    let frozen = || document.profiles.get(&using.profile).and_then(|profile| profile.values.get(key));
    using.changes.get(key).or_else(frozen).cloned().into_iter().collect()
}

fn used(plate: &Plate) -> BTreeSet<SlotIndex> {
    plate.placements.iter().flat_map(|placement| placement.color_map.values().copied()).collect()
}

fn recolor(plate: &Plate, target: &PlateTarget) -> Vec<Command> {
    (0..plate.settings.palette.len())
        .map(|index| {
            let old = plate.settings.palette[index].color;
            let color = Color { red: old.red.wrapping_add(101), green: old.green.wrapping_add(57 + index as u8), blue: old.blue.wrapping_add(31), alpha: 255 };
            Command::ChangeColor { plate: target.clone(), slot: SlotIndex(index as u8), change: SlotChange { color: Some(color), ..SlotChange::default() } }
        })
        .collect()
}

fn bring_colors(from: &Plate, to: &Plate, map: &BTreeMap<ColorId, SlotIndex>) -> (Vec<PaletteSlot>, BTreeMap<ColorId, SlotIndex>) {
    let mut added: Vec<PaletteSlot> = Vec::new();
    let mut moved = BTreeMap::new();
    for (id, slot) in map {
        let Some(slot) = from.settings.palette.get(usize::from(slot.0)) else { continue };
        let known = to.settings.palette.iter().chain(&added).position(|other| other.color == slot.color && other.filament == slot.filament);
        let position = known.unwrap_or_else(|| {
            added.push(PaletteSlot { feeder_place: None, ..slot.clone() });
            to.settings.palette.len() + added.len() - 1
        });
        moved.insert(*id, SlotIndex(position as u8));
    }
    (added, moved)
}

pub fn attempt(name: &str, document: Document, choice: usize) -> Result<Attempt, String> {
    let mut editor = Editor::new(document);
    if name != "rename" && name != "duplicate-recolor" && editor.document().plates.iter().filter(|plate| !plate.placements.is_empty()).count() < 2 {
        let Some(plate) = editor.document().plates.iter().find(|plate| !plate.placements.is_empty()) else { return Ok(Attempt::NotPossible("no pieces")) };
        let command = Command::DuplicatePlate { name: None, plate: plate.id.clone().into(), at: None, label: "Twin".to_owned(), with_pieces: true };
        editor.run(batch(vec![command])).map_err(|error| format!("edit: duplicate {}", variant(&error.kind)))?;
    }
    let before = editor.document().clone();
    let filled: Vec<&Plate> = before.plates.iter().filter(|plate| !plate.placements.is_empty()).collect();
    let Some(plate) = filled.get(choice % filled.len().max(1)).copied() else { return Ok(Attempt::NotPossible("no pieces")) };
    let target: PlateTarget = plate.id.clone().into();
    let mut touched = BTreeSet::from([plate.id.clone()]);
    let commands = match name {
        "rename" => vec![Command::RenamePlate { plate: target, label: "Corpus & <label> ç \"x\"".to_owned() }],
        "settings" => {
            let mut set = BTreeMap::new();
            for (key, value) in [("layer_height", "0.17"), ("wall_loops", "7"), ("sparse_infill_density", "37%"), ("brim_width", "11"), ("travel_speed", "321")] {
                set.insert(key.to_owned(), number(value, &effective(&before, &plate.settings.process, key)));
            }
            let temperature = effective(&before, &plate.settings.palette.first().ok_or("edit: empty palette")?.filament, "nozzle_temperature");
            let warmer = BTreeMap::from([("nozzle_temperature".to_owned(), number("233", &temperature))]);
            vec![
                Command::ChangeSettings { plate: target.clone(), section: Section::Process, set, reset: Vec::new() },
                Command::ChangeSettings { plate: target.clone(), section: Section::Filament(SlotIndex(0)), set: warmer, reset: Vec::new() },
                Command::SetPlateType { plate: target, plate_type: "Cool Plate".to_owned() },
            ]
        }
        "recolor" => recolor(plate, &target),
        "duplicate-recolor" => {
            touched.clear();
            let twin = Target::New("twin".to_owned());
            let duplicate = Command::DuplicatePlate { name: Some("twin".to_owned()), plate: target, at: Some(0), label: "Twin".to_owned(), with_pieces: true };
            std::iter::once(duplicate).chain(recolor(plate, &twin)).collect()
        }
        "merge-colors" => {
            let used: Vec<SlotIndex> = used(plate).into_iter().collect();
            let (Some(first), Some(last)) = (used.first(), used.last()) else { return Ok(Attempt::NotPossible("no colors")) };
            if first == last {
                return Ok(Attempt::NotPossible("one color"));
            }
            vec![Command::MergeColors { plate: target, into: BTreeMap::from([(*last, *first)]) }]
        }
        "move-piece" => {
            let Some(other) = filled.iter().find(|other| other.id != plate.id) else { return Ok(Attempt::NotPossible("one plate")) };
            touched.insert(other.id.clone());
            let piece = &plate.placements[0];
            let (added, map) = bring_colors(plate, other, &piece.color_map);
            if other.settings.palette.len() + added.len() > 32 {
                return Ok(Attempt::NotPossible("too many colors"));
            }
            let to: PlateTarget = other.id.clone().into();
            let move_piece = Command::MovePiece { piece: piece.id.clone().into(), to: Some(to.clone()), transform: None, color_map: Some(map) };
            added.into_iter().map(|slot| Command::AddColor { plate: to.clone(), slot }).chain([move_piece]).collect()
        }
        "unit" => {
            touched.clear();
            let mut objects: Vec<ObjectId> = before.plates.iter().flat_map(|plate| &plate.placements).map(|placement| placement.object.clone()).collect();
            objects.sort();
            objects.dedup();
            let unit_of = |object: &ObjectId| before.units.values().find(|unit| unit.members.iter().any(|member| member.object == *object)).map(|unit| unit.id.clone());
            let count = |unit: &UnitId| before.units.get(unit).map(|unit| unit.count);
            let Some(first) = objects.get(choice % objects.len().max(1)) else { return Ok(Attempt::NotPossible("no pieces")) };
            let quantity = Command::SetMemberQuantity { object: first.clone().into(), quantity: NonZeroU32::MIN.saturating_add(1) };
            let (into, others): (Option<UnitId>, Vec<UnitId>) = (unit_of(first), objects.iter().filter_map(unit_of).collect());
            let into = into.ok_or("edit: object without a unit")?;
            let units: Vec<UnitTarget> = others.into_iter().filter(|unit| *unit != into && count(unit) == count(&into)).take(2).map(UnitTarget::from).collect();
            if units.is_empty() { vec![quantity] } else { vec![Command::JoinUnits { into: into.into(), units, positions: Vec::new() }, quantity] }
        }
        "retarget" => {
            let Some(profile) = before.profiles.get(&plate.settings.printer.profile) else { return Ok(Attempt::NotPossible("no printer profile")) };
            let mut profile = profile.clone();
            profile.kind = ProfileKind::Printer;
            profile.name = "Corpus printer".to_owned();
            let area = ["0x0", "350x0", "350x340", "0x340"].map(str::to_owned).to_vec();
            profile.values.insert("printable_area".to_owned(), SettingValue::Many(area));
            profile.values.insert("printer_model".to_owned(), SettingValue::One("Corpus printer".to_owned()));
            let (id, profile) = slicer_project::freeze(profile);
            let printer = ProfileUse { profile: id.clone(), changes: plate.settings.printer.changes.clone() };
            vec![Command::AddProfiles { profiles: vec![(id, profile)] }, Command::SetProfile { plate: target, section: Section::Printer, profile: printer }]
        }
        _ => return Err("unknown edit".to_owned()),
    };
    if commands.is_empty() {
        return Ok(Attempt::NotPossible("nothing to change"));
    }
    editor.run(batch(commands)).map_err(|error| {
        if std::env::var_os("SLICER_CORPUS_EXPLAIN").is_some() {
            eprintln!("{error}");
        }
        format!("edit: {}", variant(&error.kind))
    })?;
    Ok(Attempt::Done(Box::new(Edited { editor, before, touched })))
}
