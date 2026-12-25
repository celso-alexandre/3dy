use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

fn peak_megabytes() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            let line = status.lines().find(|line| line.starts_with("VmHWM"))?;
            line.split_whitespace().nth(1)?.parse::<u64>().ok()
        })
        .unwrap_or(0)
        / 1024
}

fn kind(value: &impl std::fmt::Debug) -> String {
    format!("{value:?}").chars().take_while(|character| character.is_alphanumeric()).collect()
}

fn measure(path: &str, target: Option<&str>) {
    let started = Instant::now();
    let package = slicer_package::Package::read(Path::new(path)).expect("readable package");
    let loaded = slicer_threemf::load(package).expect("loadable file");
    let elapsed = started.elapsed();
    let objects = loaded.document.objects.values();
    let triangles: usize = objects.flat_map(|object| &object.parts).map(|part| part.mesh.triangles.len()).sum();
    let pieces: usize = loaded.document.plates.iter().map(|plate| plate.placements.len()).sum();
    println!(
        "load {:.2} s, peak {} MB, {} objects, {pieces} pieces, {triangles} triangles in parts, warnings {:?}",
        elapsed.as_secs_f64(),
        peak_megabytes(),
        loaded.document.objects.len(),
        loaded.warnings.iter().map(kind).collect::<Vec<_>>()
    );
    let Some(target) = target else { return };
    let mut document = loaded.document;
    let settings = &mut document.plates[0].settings;
    settings.palette.iter_mut().for_each(|slot| slot.color.red ^= 0x55);
    settings.purge.volumes.clear();
    slicer_threemf::fill_blank_purge(settings, &document.profiles);
    let mut copy = document.plates[0].clone();
    copy.id = slicer_model::PlateId("copy".into());
    copy.settings.palette.iter_mut().for_each(|slot| slot.color.blue ^= 0x33);
    for placement in &mut copy.placements {
        placement.id.0.push_str("-copy");
    }
    document.plates.insert(0, copy);
    let started = Instant::now();
    let saved = slicer_threemf::save(&document, Some(&loaded.source), &|_| b"{}".to_vec(), Path::new(target));
    println!(
        "save of a recolored copy {:.2} s, peak {} MB, {:?}",
        started.elapsed().as_secs_f64(),
        peak_megabytes(),
        saved.map(|saved| saved.warnings.iter().map(kind).collect::<Vec<_>>())
    );
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments.first().map(String::as_str) != Some("--list") {
        let [path, rest @ ..] = arguments.as_slice() else { return };
        return measure(path, rest.first().map(String::as_str));
    }
    let text = std::fs::read_to_string(&arguments[1]).expect("readable list");
    let files: Vec<(usize, &str)> =
        text.lines().enumerate().filter_map(|(index, line)| Some((index, line.split_once('\t')?.1))).collect();
    let next = AtomicUsize::new(arguments.get(2).and_then(|text| text.parse().ok()).unwrap_or(0));
    let seconds = arguments.get(3).and_then(|text| text.parse().ok()).unwrap_or(50);
    let counts: Mutex<BTreeMap<String, Vec<usize>>> = Mutex::default();
    let started = Instant::now();
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while started.elapsed() < Duration::from_secs(seconds) {
                    let Some((index, path)) = files.get(next.fetch_add(1, Ordering::Relaxed)) else { return };
                    let result = slicer_package::Package::read(Path::new(path))
                        .map_err(|error| format!("package {}", kind(&error)))
                        .and_then(|package| slicer_threemf::load(package).map_err(|error| format!("load {}", kind(&error))));
                    let kinds = match result {
                        Ok(loaded) => {
                            let mut kinds: Vec<String> = loaded.warnings.iter().map(kind).collect();
                            kinds.sort();
                            kinds.dedup();
                            kinds.push("loaded".into());
                            kinds
                        }
                        Err(error) => vec![error],
                    };
                    let mut counts = counts.lock().expect("no panic in workers");
                    for kind in kinds {
                        counts.entry(kind).or_default().push(*index);
                    }
                }
            });
        }
    });
    println!("next {} of {}", next.load(Ordering::Relaxed), files.len());
    for (kind, files) in counts.into_inner().expect("no panic in workers") {
        println!("{kind}: {} {:?}", files.len(), &files[..files.len().min(8)]);
    }
}
