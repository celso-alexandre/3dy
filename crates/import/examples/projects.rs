use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use slicer_editor::{Batch, Editor, Origin};
use slicer_import::{Cutting, Into, Pins, Plane, cut, join};
use slicer_model::{Document, Object, PartKind, Transform};
use slicer_profiles::Catalog;

fn through(point: [f64; 3], by: &Transform) -> [f64; 3] {
    std::array::from_fn(|axis| (0..3).map(|row| point[row] * by.0[row * 3 + axis]).sum::<f64>() + by.0[9 + axis])
}

fn measures(object: &Object) -> (f64, Vec<f64>) {
    let mut volume = 0.0;
    let mut areas = vec![0.0; 40];
    for part in object.parts.iter().filter(|part| part.kind == PartKind::Normal) {
        let sampler = slicer_paint::canvas::Sampler::new(&part.paint.color);
        for (index, triangle) in part.mesh.triangles.iter().enumerate() {
            let [a, b, c] = triangle.map(|vertex| through(part.mesh.vertices[vertex as usize].map(f64::from), &part.transform));
            let cross = |a: [f64; 3], b: [f64; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
            let minus = |a: [f64; 3], b: [f64; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
            let normal = cross(b, c);
            volume += (a[0] * normal[0] + a[1] * normal[1] + a[2] * normal[2]) / 6.0;
            let area = cross(minus(b, a), minus(c, a)).iter().map(|value| value * value).sum::<f64>().sqrt() / 2.0;
            for shares in [[0.34, 0.33, 0.33], [0.66, 0.17, 0.17], [0.17, 0.66, 0.17], [0.17, 0.17, 0.66]] {
                let state = usize::from(sampler.color(&part.paint.color, index, shares));
                areas[state.min(39)] += area / 4.0;
            }
        }
    }
    (volume, areas)
}

fn load(path: &str) -> Option<Document> {
    let package = slicer_package::Package::read(Path::new(path)).ok()?;
    Some(slicer_project::adopt(slicer_threemf::load(package).ok()?.document))
}

fn run(document: &Document, commands: Vec<slicer_editor::Command>, machines: &[slicer_model::Machine]) -> Result<Document, String> {
    let mut editor = Editor::new(document.clone());
    editor.set_machines(machines.to_vec());
    let before = editor.document().clone();
    editor.run(Batch::new(Origin::Person, "step", commands)).map_err(|error| format!("{:?}", error.kind).chars().take(200).collect::<String>())?;
    let after = editor.document().clone();
    editor.undo(Origin::Person).map_err(|_| "undo")?;
    if *editor.document() != before {
        return Err("undo differs".into());
    }
    Ok(after)
}

fn saved(document: &Document, target: &Path) -> Result<Document, String> {
    let project = |known: &_| slicer_project::write(document, known, &Default::default());
    slicer_threemf::save(document, None, &project, target).map_err(|error| error.to_string())?;
    let package = slicer_package::Package::read(target).map_err(|error| error.to_string())?;
    let loaded = slicer_threemf::load(package).map_err(|error| error.to_string())?;
    let project = loaded.project.ok_or("no project")?;
    let _ = std::fs::remove_file(target);
    Ok(slicer_project::reconcile(loaded.document, &project, &loaded.evidence).document)
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let catalog = Catalog::installed().expect("catalog");
    let machines = catalog.machines();
    let target = &catalog.targets[1.min(catalog.targets.len() - 1)];
    let list = std::fs::read_to_string(&arguments[0]).expect("list");
    let files: Vec<&str> = list.lines().collect();
    let next = AtomicUsize::new(0);
    let print = Mutex::new(());
    std::thread::scope(|scope| {
        for thread in 0..arguments[2].parse().expect("threads") {
            let (files, next, print, machines, arguments) = (&files, &next, &print, &machines, &arguments);
            scope.spawn(move || {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(path) = files.get(index) else { break };
                    let Some(document) = load(path) else { continue };
                    let Some(plate) = document.plates.iter().find(|plate| !plate.placements.is_empty()) else { continue };
                    let placement = &plate.placements[0];
                    let object = &document.objects[&placement.object];
                    let (mut low, mut high) = ([f64::MAX; 3], [f64::MIN; 3]);
                    for part in object.parts.iter().filter(|part| part.kind == PartKind::Normal) {
                        for vertex in &part.mesh.vertices {
                            let point = through(through(vertex.map(f64::from), &part.transform), &placement.transform);
                            low = std::array::from_fn(|axis| low[axis].min(point[axis]));
                            high = std::array::from_fn(|axis| high[axis].max(point[axis]));
                        }
                    }
                    let middle = std::array::from_fn(|axis| low[axis] + (high[axis] - low[axis]) * 0.47);
                    let plane = Plane { point: middle, normal: if index % 3 == 2 { [0.2, 1.0, 0.1] } else { [0.05, 0.02, 1.0] } };
                    let names = ["Lower", "Upper", "Pin"].map(str::to_owned);
                    let cutting = Cutting { plane, pins: Some(Pins { count: 1 + index % 3, diameter: None }), lay: None, names, new_plate: "Rest".into() };
                    let started = Instant::now();
                    let made = cut(&document, &placement.id, &cutting, machines);
                    let took = started.elapsed().as_millis();
                    let file = std::path::PathBuf::from(format!("{}/{thread}.3mf", arguments[1]));
                    let text = match made {
                        Err(problem) => format!("cut {:.90}", format!("{problem:?}")),
                        Ok(made) => {
                            let (volume, areas) = measures(object);
                            let halves = made.halves.each_ref().map(measures);
                            let sum = halves[0].0 + halves[1].0;
                            let painted: f64 = areas[1..].iter().sum();
                            let kept: f64 = (1..40).map(|color| (halves[0].1[color] + halves[1].1[color] - areas[color]).abs()).sum();
                            let after = run(&document, made.commands, machines);
                            let ending = match &after {
                                Err(error) => format!("RUN {error}"),
                                Ok(after) => match saved(after, &file) {
                                    Err(error) => format!("SAVE {error}"),
                                    Ok(again) => {
                                        let count = |document: &Document| (document.objects.len(), document.plates.iter().map(|plate| plate.placements.len()).collect::<Vec<_>>());
                                        let is_same = count(&again) == count(after);
                                        format!("{} {:?}", if is_same { "ok" } else { "REOPENED DIFFERENT" }, count(after))
                                    }
                                },
                            };
                            format!(
                                "cut ms {took} volume {:.4}% paint {:.2}% of {:.0} open {} pins {} plates+{} {ending}",
                                100.0 * (sum - volume) / volume.abs().max(1e-9),
                                100.0 * kept / painted.max(1e-9),
                                painted,
                                made.report.open_contours,
                                made.report.pins,
                                made.report.plates_added
                            )
                        }
                    };
                    let other = files.get((index + 1) % files.len()).and_then(|path| load(path));
                    let mut joins = Vec::new();
                    if let Some(other) = other {
                        let machine = target.machine.printer_model.as_str();
                        for into in [Into::Plate(plate.id.clone()), Into::NewPlates] {
                            let name = if into == Into::NewPlates { "plates" } else { "plate" };
                            let _ = machine;
                            joins.push(match join(&document, &other, &into, Some(target), machines) {
                                Err(problem) => format!("{name} {:.40}", format!("{problem:?}")),
                                Ok(joined) => match run(&document, joined.commands, machines).and_then(|after| saved(&after, &file).map(|again| (after, again))) {
                                    Err(error) => format!("{name} FAILED {error}"),
                                    Ok((after, again)) => {
                                        let count = |document: &Document| document.plates.iter().map(|plate| (plate.placements.len(), plate.settings.palette.len())).collect::<Vec<_>>();
                                        let carried = joined.carried;
                                        format!("{name} {} +{}pc +{}col ={} set{} left{} {:?}", if count(&after).iter().map(|plate| plate.0).eq(count(&again).iter().map(|plate| plate.0)) { "ok" } else { "DIFFERENT" }, carried.pieces, carried.colors_added, carried.colors_shared, carried.settings_on_pieces.len(), carried.settings_left.len(), carried.kept_other_printer)
                                    }
                                },
                            });
                        }
                    }
                    let _guard = print.lock().expect("lock");
                    println!("{index} {text} | join {}", joins.join(" / "));
                }
            });
        }
    });
}
