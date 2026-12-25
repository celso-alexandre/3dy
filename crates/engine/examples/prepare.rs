use std::path::Path;

use slicer_engine::{Job, Original, Request};
use slicer_model::MachineId;
use slicer_package::Package;
use slicer_profiles::{Catalog, retarget};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [file, plate, machine, folder] = &arguments[..] else { return Err("usage: prepare FILE PLATE MACHINE FOLDER".into()) };
    let started = std::time::Instant::now();
    let catalog = Catalog::installed()?;
    let loaded = slicer_threemf::load(Package::read(Path::new(file))?)?;
    let mut document = match loaded.project {
        Some(project) => slicer_project::reconcile(loaded.document, &project, &loaded.evidence).document,
        None => slicer_project::adopt(loaded.document),
    };
    let index = plate.parse::<usize>()?.checked_sub(1).filter(|index| *index < document.plates.len()).ok_or("no such plate")?;
    let id = document.plates[index].id.clone();
    let target = catalog.target(&MachineId(machine.clone())).ok_or("unknown machine")?;
    let result = retarget(&document, &id, target)?;
    document.profiles.extend(result.profiles);
    document.plates[index].settings = result.settings;
    println!("opened in {:.1} s", started.elapsed().as_secs_f64());
    let job = Job::new(Request { document: &document, original: Original::File(&loaded.source), plate: &id, target })?;
    println!("checked at {:.1} s", started.elapsed().as_secs_f64());
    let path = job.write(Original::File(&loaded.source), Path::new(folder))?;
    println!("wrote {} at {:.1} s", path.display(), started.elapsed().as_secs_f64());
    Ok(())
}
