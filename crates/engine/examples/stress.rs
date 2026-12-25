use std::path::Path;
use std::time::{Duration, Instant};

use slicer_engine::{Cache, Cancel, Limits, Locks, OfficialEngines, Pictures, Problem, Progress, QuietDesk, Original, Request, Slicer};
use slicer_model::MachineId;
use slicer_package::Package;
use slicer_profiles::{Catalog, retarget};

type Failure = Box<dyn std::error::Error>;

fn running(folder: &Path) -> usize {
    let mark = folder.to_string_lossy().into_owned();
    let processes = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    let is_ours = |entry: &std::fs::DirEntry| {
        let number = entry.file_name().to_string_lossy().parse::<u32>().ok();
        let line = std::fs::read(entry.path().join("cmdline")).unwrap_or_default();
        let line = String::from_utf8_lossy(&line).into_owned();
        number.is_some_and(|number| number != std::process::id()) && line.contains(&mark) && line.contains("/app/bin/")
    };
    processes.filter(is_ours).count()
}

fn main() -> Result<(), Failure> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [file, folder, machine] = &arguments[..] else { return Err("usage: stress FILE FOLDER MACHINE".into()) };
    let folder = Path::new(folder);
    let catalog = Catalog::installed()?;
    let loaded = slicer_threemf::load(Package::read(Path::new(file))?)?;
    let mut document = slicer_project::adopt(loaded.document);
    let target = catalog.target(&MachineId(machine.clone())).ok_or("unknown machine")?;
    let id = document.plates[0].id.clone();
    let result = retarget(&document, &id, target)?;
    document.profiles.extend(result.profiles);
    document.plates[0].settings = result.settings;
    let request = Request { document: &document, original: Original::File(&loaded.source), plate: &id, target };
    let run = |name: &str, limits: Limits, stops: bool| -> Result<Problem, Failure> {
        let slicer = Slicer {
            engine: Box::new(OfficialEngines::installed()),
            locks: Locks::of_this_computer(),
            cache: Cache { folder: folder.join(name), limit: 1 << 30 },
            journal: None,
            limits,
            quiet: QuietDesk::default(),
        };
        let cancel = Cancel::default();
        let started = Instant::now();
        let mut stopped = None;
        let result = slicer.slice(request, &Pictures::default(), &cancel, &mut |step| {
            if stops && matches!(step, Progress::Slicing { .. }) {
                stopped.get_or_insert_with(Instant::now);
                cancel.cancel();
            }
        });
        let since = stopped.unwrap_or(started).elapsed();
        std::thread::sleep(Duration::from_millis(300));
        let problem = result.err().ok_or("it was not stopped")?;
        let left = std::fs::read_dir(folder.join(name))?.count();
        println!("{name}: {problem}, after {} ms, {} processes and {left} folders left", since.as_millis(), running(folder));
        if running(folder) > 0 || left > 0 { Err(format!("{name} left something behind").into()) } else { Ok(problem) }
    };
    let normal = Limits::default;
    let ok = matches!(run("cancel", normal(), true)?, Problem::Cancelled)
        & matches!(run("time", Limits { time: Duration::from_secs(1), ..normal() }, false)?, Problem::TimedOut { .. })
        & matches!(run("memory", Limits { memory: 120 << 20, ..normal() }, false)?, Problem::OutOfMemory { .. })
        & matches!(run("free", Limits { keep_free: 1 << 50, ..normal() }, false)?, Problem::NotEnoughMemory { .. });
    println!("{}", if ok { "all stopped for the right reason" } else { "WRONG REASON" });
    if ok { Ok(()) } else { Err("a stop had the wrong reason".into()) }
}
