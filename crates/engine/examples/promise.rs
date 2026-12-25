use std::collections::BTreeMap;
use std::path::Path;

use slicer_editor::{Batch, Command, Editor, Origin, PlateTarget, Section, SlotChange, Target};
use slicer_model::{Color, MachineId, SettingValue, SlotIndex};
use slicer_package::Package;
use slicer_profiles::{A1_MINI, Catalog, KOBRA_X, KOBRA_X_ACE, retarget};
use slicer_project::Carried;

type Failure = Box<dyn std::error::Error>;
type Wish = (&'static str, &'static str, [(&'static str, &'static str); 3], usize, bool);

const WISHES: [Wish; 4] = [
    ("Seven", KOBRA_X_ACE, [("layer_height", "0.2"), ("sparse_infill_density", "15%"), ("wall_loops", "2")], 7, false),
    ("Four", KOBRA_X, [("layer_height", "0.16"), ("sparse_infill_density", "30%"), ("wall_loops", "3")], 4, false),
    ("Recolored", KOBRA_X_ACE, [("layer_height", "0.24"), ("sparse_infill_density", "45%"), ("wall_loops", "4")], 7, true),
    ("Mini", A1_MINI, [("layer_height", "0.12"), ("sparse_infill_density", "20%"), ("wall_loops", "2")], 1, true),
];

fn edit(editor: &mut Editor, commands: Vec<Command>) -> Result<(), Failure> {
    editor.run(Batch::new(Origin::Person, "promise", commands)).map(|_| ()).map_err(|error| format!("{:?}", error.kind).into())
}

fn main() -> Result<(), Failure> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [base, output] = &arguments[..] else { return Err("usage: promise BASE OUTPUT".into()) };
    let catalog = Catalog::installed()?;
    let loaded = slicer_threemf::load(Package::read(Path::new(base))?)?;
    let mut editor = Editor::new(slicer_project::adopt(loaded.document));
    editor.set_machines(catalog.machines());
    let first = editor.document().plates[0].id.clone();
    let others: Vec<Command> =
        editor.document().plates.iter().skip(1).map(|plate| Command::RemovePlate { plate: plate.id.clone().into() }).collect();
    if !others.is_empty() {
        edit(&mut editor, others)?;
    }
    for (label, ..) in WISHES.into_iter().skip(1) {
        let (name, label) = (Some(label.to_owned()), label.to_owned());
        edit(&mut editor, vec![Command::DuplicatePlate { name, plate: first.clone().into(), at: None, label, with_pieces: true }])?;
    }
    for (index, (label, machine, settings, colors, is_recolored)) in WISHES.into_iter().enumerate() {
        let plate = editor.document().plates[index].clone();
        let id = || PlateTarget::from(plate.id.clone());
        let mut commands = vec![Command::RenamePlate { plate: id(), label: label.to_owned() }];
        let count = plate.settings.palette.len();
        if colors < count {
            let into = (colors..count).map(|slot| (SlotIndex(slot as u8), SlotIndex((slot % colors) as u8))).collect();
            commands.push(Command::MergeColors { plate: id(), into });
        }
        edit(&mut editor, commands)?;
        if is_recolored {
            let palette = &editor.document().plates[index].settings.palette;
            let change = |(slot, old): (usize, &slicer_model::PaletteSlot)| {
                let color = Color { red: old.color.blue ^ 0x40, green: old.color.red, blue: old.color.green ^ 0x20, alpha: 255 };
                Command::ChangeColor { plate: id(), slot: SlotIndex(slot as u8), change: SlotChange { color: Some(color), ..SlotChange::default() } }
            };
            let commands = palette.iter().enumerate().map(change).collect();
            edit(&mut editor, commands)?;
        }
        let target = catalog.target(&MachineId(machine.to_owned())).ok_or("the machine is not in the catalog")?;
        let retargeted = retarget(editor.document(), &plate.id, target)?;
        edit(&mut editor, retargeted.commands(&plate.id))?;
        let set: BTreeMap<_, _> =
            settings.into_iter().map(|(key, value)| (key.to_owned(), SettingValue::One(value.to_owned()))).collect();
        edit(&mut editor, vec![Command::ChangeSettings { plate: id(), section: Section::Process, set, reset: Vec::new() }])?;
        if machine == A1_MINI {
            let moves = editor.document().plates[index].placements.iter().map(|placement| {
                let mut transform = placement.transform.clone();
                (transform.0[9], transform.0[10]) = (90.0, 90.0);
                (Target::Existing(placement.id.clone()), transform)
            });
            let transforms = moves.collect();
            edit(&mut editor, vec![Command::SetTransforms { transforms }])?;
        }
    }
    let document = editor.document();
    let carried = Carried::default();
    let write = |written: &_| slicer_project::write(document, written, &carried);
    slicer_threemf::save(document, Some(&loaded.source), &write, Path::new(output))?;
    Ok(())
}
