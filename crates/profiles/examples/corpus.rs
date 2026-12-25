use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use slicer_editor::{Batch, Editor, Origin};
use slicer_model::{Document, PlateId, SettingValue};
use slicer_package::Package;
use slicer_profiles::{Catalog, Library, RetargetError, Unknown, retarget};

type Failure = Box<dyn std::error::Error>;

fn open(path: &Path) -> Result<Document, Failure> {
    let loaded = slicer_threemf::load(Package::read(path)?)?;
    Ok(slicer_project::adopt(loaded.document))
}

fn others(document: &Document, plate: &PlateId) -> Document {
    let mut document = document.clone();
    document.plates.retain(|other| other.id != *plate);
    document
}

fn check(document: &Document, catalog: &Catalog, counts: &mut BTreeMap<String, usize>) -> Result<(), Failure> {
    for plate in &document.plates {
        for target in &catalog.targets {
            let mut count = |name: &str| *counts.entry(name.to_owned()).or_default() += 1;
            let result = match retarget(document, &plate.id, target) {
                Ok(result) => result,
                Err(RetargetError::TooManyColors { .. }) => {
                    count("too many colors");
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            count("retargeted");
            let mut editor = Editor::new(document.clone());
            editor.set_machines(catalog.machines());
            let before = editor.document().clone();
            let batch = Batch::new(Origin::Person, "retarget", result.commands(&plate.id));
            let outcome = editor.run(batch).map_err(|error| format!("{:?}", error.kind))?;
            if outcome.steps.len() != 1 {
                return Err(format!("{} undo steps", outcome.steps.len()).into());
            }
            let after = editor.document().clone();
            let (mut left, mut right) = (others(&before, &plate.id), others(&after, &plate.id));
            left.profiles.clear();
            right.profiles.clear();
            right.shelf = result.shelf.clone().unwrap_or(right.shelf);
            left.shelf.clone_from(&right.shelf);
            if left != right {
                return Err("another plate or a piece changed".into());
            }
            let changed = after.plates.iter().find(|other| other.id == plate.id).ok_or("the plate disappeared")?;
            if changed.settings != result.settings || changed.placements != plate.placements {
                return Err("the editor result differs".into());
            }
            let again = retarget(&after, &plate.id, target)?;
            if !again.changes.is_empty() || again.shelf.is_some() || again.settings != result.settings {
                return Err(format!("second time changed {:?}", again.changes).into());
            }
            editor.undo(Origin::Person).map_err(|error| format!("{:?}", error.kind))?;
            if editor.document().plates != before.plates {
                return Err("undo differs".into());
            }
        }
    }
    Ok(())
}

fn text(value: &SettingValue) -> String {
    match value {
        SettingValue::One(text) => text.clone(),
        SettingValue::Many(texts) => texts.join(","),
    }
}

fn describe(document: &Document, catalog: &Catalog) -> serde_json::Value {
    let plate = &document.plates[0];
    let Some(target) = catalog.targets.get(1) else { return serde_json::Value::Null };
    let Ok(result) = retarget(document, &plate.id, target) else { return serde_json::Value::Null };
    let effective = |used: &slicer_model::ProfileUse| {
        let mut values = result.profiles[&used.profile].values.clone();
        values.extend(used.changes.clone());
        values.iter().map(|(key, value)| (key.clone(), text(value).into())).collect::<serde_json::Map<_, _>>()
    };
    serde_json::json!({
        "process": result.profiles[&result.settings.process.profile].name,
        "process_values": effective(&result.settings.process),
        "filaments": result.settings.palette.iter().map(|slot| result.profiles[&slot.filament.profile].name.clone()).collect::<Vec<_>>(),
        "filament_values": result.settings.palette.iter().map(|slot| effective(&slot.filament)).collect::<Vec<_>>(),
        "colors": result.settings.palette.iter().map(|slot| format!("{:02X}{:02X}{:02X}{:02X}", slot.color.red, slot.color.green, slot.color.blue, slot.color.alpha)).collect::<Vec<_>>(),
        "purge": result.settings.purge.volumes,
        "into_infill": result.settings.purge.into_infill,
        "plates": document.plates.len(),
        "changes": result.changes.iter().map(|change| format!("{change:?}")).collect::<Vec<_>>(),
    })
}

fn main() -> Result<(), Failure> {
    let mut arguments = std::env::args().skip(1);
    let list = std::fs::read_to_string(arguments.next().ok_or("usage: corpus LIST [REPORT]")?)?;
    let mut report = arguments.next().map(std::fs::File::create).transpose()?;
    let started = std::time::Instant::now();
    let catalog = Catalog::installed()?;
    eprintln!("catalog {:?}", started.elapsed());
    let library = Library::installed().with_catalog(&catalog);
    let (mut counts, mut origins, mut missing) = (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
    let mut failed = 0;
    for path in list.lines() {
        let document = match open(Path::new(path)) {
            Ok(document) => document,
            Err(error) => {
                *counts.entry(format!("not opened: {error}").chars().take(60).collect()).or_default() += 1;
                continue;
            }
        };
        let completed = library.complete(&document);
        for origin in completed.origins.values() {
            for original in origin.known.values() {
                *origins.entry(format!("{:?}", original.certainty)).or_insert(0_usize) += 1;
            }
            for (key, unknown) in &origin.unknown {
                let name = match unknown {
                    Unknown::OnlyOtherVersions(_) => "OnlyOtherVersions".to_owned(),
                    other => format!("{other:?}"),
                };
                *missing.entry(format!("{name} {key}")).or_insert(0_usize) += 1;
                *origins.entry(name).or_default() += 1;
            }
        }
        let document = completed.apply(document);
        if let Err(error) = check(&document, &catalog, &mut counts) {
            failed += 1;
            println!("FAIL {path}: {error}");
        }
        if let Some(report) = &mut report {
            writeln!(report, "{}", serde_json::json!({ "path": path, "result": describe(&document, &catalog) }))?;
        }
    }
    println!("{counts:#?}\n{origins:#?}\nfailed {failed}");
    let mut missing: Vec<_> = missing.into_iter().collect();
    missing.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    for (key, count) in missing.iter().take(40) { println!("{count} {key}"); }
    Ok(())
}
