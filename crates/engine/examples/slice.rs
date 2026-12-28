use std::path::Path;

use slicer_engine::{Cache, Cancel, Journal, Limits, Locks, OfficialEngines, Pictures, Progress, QuietDesk, Original, Request, Slicer, totals};
use slicer_package::Package;
use slicer_profiles::{Catalog, retarget};

type Failure = Box<dyn std::error::Error>;

fn main() -> Result<(), Failure> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [file, folder, machine @ ..] = &arguments[..] else { return Err("usage: slice FILE FOLDER [MACHINE or =MACHINE to keep the settings of the file]".into()) };
    let folder = Path::new(folder);
    std::fs::create_dir_all(folder)?;
    let mut catalog = Catalog::installed()?;
    let chosen = slicer_profiles::KNOWN.iter().flat_map(|known| [1, 4].map(|places| slicer_profiles::Choice { model: known.model.to_owned(), places }));
    let chosen: Vec<_> = chosen.filter(|choice| machine.first().is_some_and(|name| name.trim_start_matches('=') == choice.id().0)).collect();
    catalog.add_installed(&chosen).iter().for_each(|(choice, problem)| eprintln!("{}: {problem}", choice.model));
    let loaded = slicer_threemf::load(Package::read(Path::new(file))?)?;
    let mut document = match loaded.project {
        Some(project) => slicer_project::reconcile(loaded.document, &project, &loaded.evidence).document,
        None => slicer_project::adopt(loaded.document),
    };
    if let Some(machine) = machine.first() {
        let keeps_settings = machine.starts_with('=');
        let machine = machine.trim_start_matches('=');
        let target = catalog.target(&slicer_model::MachineId(machine.to_owned())).ok_or("unknown machine")?;
        for index in 0..document.plates.len() {
            if keeps_settings {
                document.plates[index].machine = Some(target.machine.id.clone());
                continue;
            }
            let result = retarget(&document, &document.plates[index].id.clone(), target)?;
            document.profiles.extend(result.profiles);
            document.plates[index].settings = result.settings;
            document.plates[index].machine = Some(result.machine);
        }
    }
    let slicer = Slicer {
        engine: Box::new(OfficialEngines::installed()),
        locks: Locks::of_this_computer(),
        cache: Cache { folder: folder.join("cache"), limit: 1 << 32 },
        journal: Some(Journal { folder: folder.join("journal"), limit: 1 << 20 }),
        limits: Limits { threads: std::env::var("SLICE_THREADS").ok().and_then(|text| text.parse().ok()), ..Limits::default() },
        quiet: QuietDesk::default(),
    };
    let mut reports = Vec::new();
    for (index, plate) in document.plates.iter().enumerate() {
        let target = plate.machine.as_ref().and_then(|machine| catalog.target(machine)).ok_or("the plate has no machine")?;
        let request = Request { document: &document, original: Original::File(&loaded.source), plate: &plate.id, target };
        let mut steps = Vec::new();
        let result = slicer.slice(request, &Pictures::default(), &Cancel::default(), &mut |step| {
            if let Progress::Slicing { percent, .. } = step { steps.push(percent) }
        });
        let slice = match result {
            Ok(slice) => slice,
            Err(problem) => {
                println!("plate {}: {problem}\n  {}\n  {}", index + 1, problem.cause(), problem.advice());
                reports.push(None);
                continue;
            }
        };
        let report = &slice.report;
        println!(
            "plate {} for {}: {:.2} g, {:.0} min, {} layers, {} changes, official {:?} g, {}, engine {:.1} s {} MB, cached {}, {} steps",
            index + 1, target.machine.name, report.grams(), report.seconds / 60.0, report.layers, report.color_changes,
            report.official_grams, report.engine, report.engine_seconds, report.peak_memory >> 20, slice.is_from_cache, steps.len()
        );
        for used in &report.tools {
            let grams = used.grams;
            println!(
                "  slot {} #{:02X}{:02X}{:02X}: piece {:.2} support {:.2} purge {:.2} tower {:.2}",
                used.tool.slot.0 + 1, used.tool.color.red, used.tool.color.green, used.tool.color.blue,
                grams.piece, grams.support, grams.purge, grams.tower
            );
        }
        for finding in &report.findings {
            println!("  {finding:?}");
        }
        slice.export_package(&folder.join(format!("plate-{}.gcode.3mf", index + 1)))?;
        std::fs::copy(&slice.gcode, folder.join(format!("plate-{}.gcode", index + 1)))?;
        reports.push(Some(slice.report));
    }
    let all: Vec<_> = reports.iter().map(Option::as_ref).collect();
    let totals = totals(&all, &|_, _| Some(100.0), None);
    println!("all: {:.2} g, {:.0} min, cost {:.2}, not sliced {:?}", totals.grams.total(), totals.seconds / 60.0, totals.cost, totals.not_sliced);
    Ok(())
}
