use std::collections::BTreeMap;
use std::path::Path;

use slicer_engine::{Cancel, Engine, Family, Job, Limits, Locks, OfficialEngines, Original, Request, Run};
use slicer_model::MachineId;
use slicer_package::Package;
use slicer_profiles::Catalog;

type Failure = Box<dyn std::error::Error>;

struct Parts {
    moves: Vec<String>,
    settings: BTreeMap<String, String>,
}

fn parts(path: &Path) -> Result<Parts, Failure> {
    let bytes = std::fs::read(path)?;
    let text = String::from_utf8_lossy(&bytes);
    let mut parts = Parts { moves: Vec::new(), settings: BTreeMap::new() };
    let mut is_running = false;
    for line in text.lines() {
        if line.starts_with("; EXECUTABLE_BLOCK_START") {
            is_running = true;
        }
        if is_running {
            parts.moves.push(line.to_owned());
        } else if let Some((key, value)) = line.strip_prefix("; ").and_then(|line| line.split_once(" = ")) {
            parts.settings.insert(key.to_owned(), value.to_owned());
        }
        if line.starts_with("; EXECUTABLE_BLOCK_END") {
            is_running = false;
        }
    }
    Ok(parts)
}

fn main() -> Result<(), Failure> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [file, machine, folder] = &arguments[..] else { return Err("usage: fidelity FILE MACHINE FOLDER".into()) };
    let folder = Path::new(folder);
    let (official, ours) = (folder.join("official"), folder.join("ours"));
    let _ = std::fs::remove_dir_all(folder);
    std::fs::create_dir_all(&official)?;
    std::fs::create_dir_all(&ours)?;
    let catalog = Catalog::installed()?;
    let target = catalog.target(&MachineId(machine.clone())).ok_or("unknown machine")?;
    let family = Family::of(target.printer.model()).ok_or("family")?;
    let loaded = slicer_threemf::load(Package::read(Path::new(file))?)?;
    let document = slicer_project::adopt(loaded.document);
    let plate = &document.plates[0].id;
    let job = Job::new(Request { document: &document, original: Original::File(&loaded.source), plate, target })?;
    let input = job.write(Original::File(&loaded.source), &ours)?;
    let copy = official.join("copy.3mf");
    std::fs::copy(file, &copy)?;
    let (engine, limits, cancel) = (OfficialEngines::installed(), Limits::default(), Cancel::default());
    let _held = Locks::of_this_computer().take(limits.wait, &cancel, &mut |_| ())?;
    let mut outputs = Vec::new();
    for (input, folder) in [(&copy, &official), (&input, &ours)] {
        let started = std::time::Instant::now();
        let output = engine.slice(Run { family, input, folder, limits: &limits, cancel: &cancel, quiet: None, check: &|| Ok(()), progress: &mut |_| () });
        match output {
            Ok(output) => outputs.push(output),
            Err(problem) => {
                println!("{} failed after {:.1} s: {problem}", folder.display(), started.elapsed().as_secs_f64());
                return Err("no comparison".into());
            }
        }
    }
    let (first, second) = (parts(&outputs[0].gcode)?, parts(&outputs[1].gcode)?);
    let different = first.moves.iter().zip(&second.moves).filter(|(first, second)| first != second);
    let count = different.clone().count();
    println!(
        "{} lines, {} against {}, {count} differ; grams {:?} {:?}",
        if count == 0 && first.moves.len() == second.moves.len() { "SAME" } else { "DIFFERENT" },
        first.moves.len(), second.moves.len(), outputs[0].grams, outputs[1].grams
    );
    for (first, second) in different.take(6) {
        println!("  official {:.150}\n  ours     {:.150}", first, second);
    }
    let keys: std::collections::BTreeSet<&String> = first.settings.keys().chain(second.settings.keys()).collect();
    for key in keys {
        let (first, second) = (first.settings.get(key), second.settings.get(key));
        if first != second {
            println!("  setting {key}: official {:.90} | ours {:.90}", first.map_or("absent", String::as_str), second.map_or("absent", String::as_str));
        }
    }
    if std::env::var_os("KEEP").is_none() {
        std::fs::remove_dir_all(folder)?;
    }
    Ok(())
}
