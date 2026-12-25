use std::path::Path;
use std::time::{Duration, Instant};

use slicer_engine::{Cache, Cancel, Limits, Locks, OfficialEngines, Pictures, Progress, Quiet, QuietDesk, Original, Request, Slicer};
use slicer_model::MachineId;
use slicer_package::Package;
use slicer_profiles::{Catalog, retarget};

type Failure = Box<dyn std::error::Error>;

fn moves(path: &Path) -> Result<String, Failure> {
    let bytes = std::fs::read(path)?;
    let lines = bytes.split(|byte| *byte == b'\n').filter(|line| line.starts_with(b"G") || line.starts_with(b"T"));
    Ok(String::from_utf8_lossy(&lines.collect::<Vec<_>>().join(&b'\n')).into_owned())
}

fn differing(first: &Path, second: &Path) -> Result<String, Failure> {
    let (first, second) = (moves(first)?, moves(second)?);
    let mut counts: std::collections::HashMap<&str, i64> = std::collections::HashMap::new();
    first.lines().for_each(|line| *counts.entry(line).or_default() += 1);
    second.lines().for_each(|line| *counts.entry(line).or_default() -= 1);
    Ok(format!("{} of {}", counts.values().map(|count| count.abs()).sum::<i64>() / 2, first.lines().count()))
}

fn scope() -> Option<std::path::PathBuf> {
    let processes = std::fs::read_dir("/proc").ok()?.flatten();
    let mark = format!("work-{}-", std::process::id());
    processes.into_iter().find_map(|entry| {
        let line = std::fs::read(entry.path().join("cmdline")).ok()?;
        let line = String::from_utf8_lossy(&line).into_owned();
        (line.starts_with("/app/bin/") && line.contains(&mark)).then_some(())?;
        let group = std::fs::read_to_string(entry.path().join("cgroup")).ok()?;
        Some(Path::new("/sys/fs/cgroup").join(group.trim().strip_prefix("0::/")?))
    })
}

fn used(scope: &Path) -> f64 {
    let text = std::fs::read_to_string(scope.join("cpu.stat")).unwrap_or_default();
    text.split_whitespace().nth(1).and_then(|text| text.parse::<f64>().ok()).unwrap_or(0.0) / 1e6
}

fn main() -> Result<(), Failure> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [file, machine, folder, seconds] = &arguments[..] else { return Err("usage: quiet FILE MACHINE FOLDER SECONDS".into()) };
    let (folder, wait) = (Path::new(folder), Duration::from_secs(seconds.parse()?));
    let catalog = Catalog::installed()?;
    let loaded = slicer_threemf::load(Package::read(Path::new(file))?)?;
    let mut document = slicer_project::adopt(loaded.document);
    let target = catalog.target(&MachineId(machine.clone())).ok_or("unknown machine")?;
    let id = document.plates[0].id.clone();
    let result = retarget(&document, &id, target)?;
    document.profiles.extend(result.profiles);
    document.plates[0].settings = result.settings;
    let request = Request { document: &document, original: Original::File(&loaded.source), plate: &id, target };
    let pictures = Pictures::default();
    let slicer = |name: &str| Slicer {
        engine: Box::new(OfficialEngines::installed()),
        locks: Locks { shared: folder.join(format!("{name}.lock")), others: Vec::new() },
        cache: Cache { folder: folder.join(name), limit: 1 << 30 },
        journal: None,
        limits: Limits::default(),
        quiet: QuietDesk::at_any_moment(None),
    };
    std::fs::create_dir_all(folder)?;
    println!("real check of the moment: {:?}", Slicer { quiet: QuietDesk::default(), ..slicer("moment") }.slice_quietly(request, &pictures, &{
        let quiet = Quiet::default();
        quiet.cancel.cancel();
        quiet
    }).err());
    std::fs::create_dir_all(folder)?;
    let _held = Locks::of_this_computer().take(Duration::from_secs(600), &Cancel::default(), &mut |_| ())?;
    let normal = slicer("normal");
    let started = Instant::now();
    let mut steps = Vec::new();
    let first = normal.slice(request, &pictures, &Cancel::default(), &mut |step| {
        if let Progress::Slicing { percent, .. } = step { steps.push((started.elapsed().as_secs(), percent)) }
    })?;
    println!("normal: {:.1} s, {:.2} g, progress {steps:?}", started.elapsed().as_secs_f64(), first.report.grams());

    let quietly = slicer("quiet");
    let again = Instant::now();
    let repeated = slicer("repeated").slice(request, &pictures, &Cancel::default(), &mut |_| ())?;
    let spent = again.elapsed().as_secs_f64();
    println!("normal again: {spent:.1} s, {} moves differ from the first", differing(&first.gcode, &repeated.gcode)?);
    println!("support: {:?}", quietly.quiet.support());
    let quiet = Quiet::default();
    std::thread::scope(|threads| -> Result<(), Failure> {
        threads.spawn(|| {
            let answer = quietly.slice_quietly(request, &pictures, &quiet);
            println!("quiet slice ended: {:?}", answer.map(|slice| slice.report.grams()));
        });
        std::thread::sleep(Duration::from_secs(3));
        let scope = scope().ok_or("the engine is not running")?;
        let read = |name: &str| std::fs::read_to_string(scope.join(name)).unwrap_or_default().trim().to_owned();
        let (before, since) = (used(&scope), Instant::now());
        std::thread::sleep(wait);
        println!("quiet: cpu.max {}, cpu.idle {}, io.weight {}, {:.2} processors, {:?}", read("cpu.max"), read("cpu.idle"), read("io.weight"), (used(&scope) - before) / since.elapsed().as_secs_f64(), quiet.latest());
        let asked = Instant::now();
        threads.spawn({
            let scope = scope.clone();
            move || {
                while std::fs::read_to_string(scope.join("cpu.max")).is_ok_and(|text| !text.starts_with("max")) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                let (raised, before) = (asked.elapsed(), used(&scope));
                std::thread::sleep(Duration::from_secs(3));
                println!("raised after {} ms, then {:.2} processors", raised.as_millis(), (used(&scope) - before) / 3.0);
            }
        });
        let second = quietly.slice(request, &pictures, &Cancel::default(), &mut |_| ())?;
        println!("taken over: {:.1} s after the click, {} moves differ", asked.elapsed().as_secs_f64(), differing(&first.gcode, &second.gcode)?);
        Ok(())
    })?;
    let third = slicer("third");
    let quiet = Quiet::default();
    std::thread::scope(|threads| {
        let running = threads.spawn(|| third.slice_quietly(request, &pictures, &quiet).is_err());
        std::thread::sleep(Duration::from_secs(6));
        let asked = Instant::now();
        third.quiet.allow(false);
        println!("switched off: {} after {} ms", running.join().unwrap_or(false), asked.elapsed().as_millis());
    });
    std::fs::remove_dir_all(folder)?;
    Ok(())
}
