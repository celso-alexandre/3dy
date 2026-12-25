use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use slicer_editor::{Batch, Command, Editor, Origin, PlateTarget, Section, SlotChange, Target};
use slicer_model::{Color, SettingValue, SlotIndex};

use crate::checks::{documents, variant};
use crate::document::Reader;
use crate::library;
use crate::reader::Facts;
use crate::view::{self, Aspects, Differences, View};

type Example = (&'static str, [(&'static str, &'static str); 4], u8);

const PLATES: [Example; 3] = [
    ("Fine", [("layer_height", "0.12"), ("wall_loops", "4"), ("sparse_infill_density", "35%"), ("enable_support", "1")], 0),
    ("Draft", [("layer_height", "0.24"), ("wall_loops", "2"), ("sparse_infill_density", "10%"), ("enable_support", "0")], 90),
    ("Strong", [("layer_height", "0.2"), ("wall_loops", "6"), ("sparse_infill_density", "60%"), ("enable_support", "0")], 180),
];

pub fn create(base: &Path, folder: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    let opened = library::open(base)?;
    let mut editor = Editor::new(opened.document.clone());
    let document = editor.document().clone();
    let plate = document.plates.iter().find(|plate| !plate.placements.is_empty()).ok_or("the base has no piece on a plate")?;
    let first: PlateTarget = plate.id.clone().into();
    let mut commands: Vec<Command> = document.plates.iter().filter(|other| other.id != plate.id).map(|other| Command::RemovePlate { plate: other.id.clone().into() }).collect();
    for (index, (label, settings, shift)) in PLATES.into_iter().enumerate() {
        let target = if index == 0 { first.clone() } else { Target::New(label.to_owned()) };
        if index == 0 {
            commands.push(Command::RenamePlate { plate: first.clone(), label: label.to_owned() });
        } else {
            commands.push(Command::DuplicatePlate { name: Some(label.to_owned()), plate: first.clone(), at: None, label: label.to_owned(), with_pieces: true });
        }
        let set: BTreeMap<_, _> = settings.into_iter().map(|(key, value)| (key.to_owned(), SettingValue::One(value.to_owned()))).collect();
        commands.push(Command::ChangeSettings { plate: target.clone(), section: Section::Process, set, reset: Vec::new() });
        for (slot, old) in plate.settings.palette.iter().enumerate().filter(|_| shift > 0) {
            let color = Color { red: old.color.red.wrapping_add(shift), green: old.color.green.wrapping_sub(shift / 2), blue: old.color.blue.wrapping_add(shift / 3), alpha: 255 };
            commands.push(Command::ChangeColor { plate: target.clone(), slot: SlotIndex(slot as u8), change: SlotChange { color: Some(color), ..SlotChange::default() } });
        }
    }
    if let Some(piece) = plate.placements.first() {
        commands.push(Command::SetMemberQuantity { object: piece.object.clone().into(), quantity: NonZeroU32::MIN.saturating_add(1) });
    }
    editor.run(Batch::new(Origin::Person, "three plates", commands)).map_err(|error| format!("edit: {}", variant(&error.kind)))?;
    let target = folder.join("three.3mf");
    library::save(editor.document(), &opened, &target)?;
    let mut differences = Differences::new();
    documents(editor.document(), &library::open(&target)?.document, &mut differences);
    print_differences("reopened by us", &differences);
    std::fs::write(folder.join("resave.sh"), include_str!("resave.sh")).map_err(|error| error.to_string())?;
    Ok(target)
}

fn print_differences(title: &str, differences: &Differences) {
    println!("{title}: {}", if differences.is_empty() { "equal" } else { "different" });
    differences.iter().for_each(|(kind, count)| println!("  {count}\t{kind}"));
}

pub fn compare(first: &Path, second: &Path) -> Result<bool, String> {
    let (ours, theirs) = (library::open(first)?, library::open(second)?);
    println!("our data present: {}", theirs.has_project);
    let mut units = Differences::new();
    crate::units::check(&theirs.document, "after the other app", &mut units);
    crate::units::check_reports(&ours.document, &theirs.document, &theirs.notices, "after the other app", &mut units);
    print_differences("units", &units);
    let mut reader = Reader::default();
    let (before, after) = (reader.view(&ours.document), reader.view(&theirs.document));
    let aspects = Aspects { values: true, attachments: false, colors: true, unplaced_colors: false, recentered: true };
    let mut differences = view::compare(&before, &after, aspects);
    for (index, (before, after)) in before.plates.iter().zip(&after.plates).enumerate() {
        if before.palette != after.palette {
            differences.insert(format!("plate {} palette", index + 1), 1);
        }
        for kind in view::value_differences("setting", &before.values, &after.values) {
            differences.insert(format!("plate {} {kind}", index + 1), 1);
        }
    }
    print_differences("what the libraries see", &differences);
    let mut identities = Differences::new();
    documents(&ours.document, &theirs.document, &mut identities);
    print_differences("whole document", &identities);
    let raw = view::compare(&View::of(&Facts::read(first)?), &View::of(&Facts::read(second)?), Aspects { values: false, ..aspects });
    print_differences("the standard 3mf alone", &raw);
    Ok(differences.is_empty() && units.is_empty())
}
