use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use slicer_editor::{Batch, Command, Editor, Origin, Section};
use slicer_mcp::{Knowledge, Measures, PrinterRefusal, printer_change};
use slicer_model::{Document, PlateId};
use slicer_profiles::{Catalog, Printer, STEP_COUNT};

fn try_steps(editor: &mut Editor, plate: &PlateId, printer: &Printer) -> Result<usize, String> {
    for step in 0..STEP_COUNT {
        let document = editor.document();
        let process = &document.plates.iter().find(|own| own.id == *plate).ok_or("no plate")?.settings.process;
        let change = printer.step_change(step, &document.profiles[&process.profile], &process.changes).ok_or("no step")?;
        let command = Command::ChangeSettings { plate: plate.clone().into(), section: Section::Process, set: change.set, reset: change.reset };
        editor.run(Batch::new(Origin::Person, "step", vec![command])).map_err(|error| format!("step {step}: {:?}", error.kind))?;
        let process = &editor.document().plates.iter().find(|own| own.id == *plate).ok_or("no plate")?.settings.process;
        let reached = printer.step_of(&editor.document().profiles[&process.profile], &process.changes);
        if reached != Some(step) {
            return Err(format!("step {step}: reads back as {reached:?}"));
        }
    }
    Ok(STEP_COUNT)
}

fn editor_of(document: &Document, catalog: &Catalog) -> Editor {
    let mut editor = Editor::new(document.clone());
    editor.set_machines(catalog.machines());
    editor.set_known_settings(Knowledge::standard().keys());
    editor
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let catalog = Catalog::installed()?;
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut failures = BTreeSet::new();
    for path in std::env::args_os().skip(1).map(PathBuf::from) {
        let Ok(opened) = slicer_mcp::open_project(&path) else {
            *counts.entry("not opened".into()).or_default() += 1;
            continue;
        };
        *counts.entry("files".into()).or_default() += 1;
        let document = opened.editor.document();
        for plate in document.plates.iter().take(4) {
            for target in &catalog.targets {
                let mut tries = vec![("as in the file", editor_of(document, &catalog))];
                match printer_change(document, &plate.id, &target.machine.id, &catalog.machines(), Some(&catalog), &mut Measures::default()) {
                    Ok(change) => {
                        let mut editor = editor_of(document, &catalog);
                        editor.run(Batch::new(Origin::Person, "printer", change.commands)).map_err(|error| format!("{:?}", error.kind))?;
                        tries.push(("after choosing", editor));
                    }
                    Err(PrinterRefusal::TooManyColors { .. }) => *counts.entry("too many colors".into()).or_default() += 1,
                    Err(error) => return Err(format!("{error:?}").into()),
                }
                for (name, mut editor) in tries {
                    match try_steps(&mut editor, &plate.id, &target.printer) {
                        Ok(steps) => *counts.entry(format!("steps {name}")).or_default() += steps,
                        Err(error) => {
                            failures.insert(format!("{} {name}: {error}", target.machine.id.0));
                            *counts.entry("failures".into()).or_default() += 1;
                        }
                    }
                }
            }
        }
    }
    println!("{counts:#?}\n{failures:#?}");
    if failures.is_empty() { Ok(()) } else { Err("some steps failed".into()) }
}
