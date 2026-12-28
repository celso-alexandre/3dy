use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use slicer_editor::Editor;
use slicer_model::{Full, Machine, MachineId};
use slicer_layout::{Effort, Outlines, fill, spacing};

fn machines() -> Vec<Machine> {
    let machine = |id: &str, model: &str, bed| Machine { id: MachineId(id.into()), name: id.into(), printer_model: model.into(), places: Vec::new(), bed, nozzle: slicer_model::USUAL_NOZZLE.into() };
    vec![machine("kobra_x", "Anycubic Kobra X", [260; 3]), machine("a1_mini", "Bambu Lab A1 mini", [180; 3])]
}

fn main() {
    let machines = machines();
    println!("placed quick best first_ms again_ms best_ms gap_need size name");
    for path in std::env::args().skip(1) {
        let Ok(package) = slicer_package::Package::read(Path::new(&path)) else { continue };
        let Ok(loaded) = slicer_threemf::load(package) else { continue };
        let editor = Editor::new(loaded.document);
        let document = editor.document();
        let mut counts = BTreeMap::new();
        for placement in document.plates.iter().flat_map(|plate| &plate.placements) {
            *counts.entry(&placement.object).or_insert(0usize) += 1;
        }
        let largest = document.units.values().filter(|unit| unit.members.iter().any(|member| counts.contains_key(&member.object))).max_by_key(|unit| unit.count);
        let Some(unit) = largest.filter(|unit| unit.count >= 6) else { continue };
        let outlines = Outlines;
        let run = |document: &slicer_model::Document, full, effort| {
            let start = Instant::now();
            let found = fill(document, &machines, outlines, &unit.id, &[], full, None, effort);
            if let Err(problem) = &found {
                println!("! {problem:?} {path}");
            }
            (found.map_or(0, |found| found.count), start.elapsed().as_millis())
        };
        let mut alone = document.clone();
        for plate in &mut alone.plates {
            let mut seen = std::collections::BTreeSet::new();
            plate.placements.retain(|placement| seen.insert(placement.object.clone()));
        }
        let (first, again, best) = (run(&alone, Full::default(), Effort::Quick), run(&alone, Full::default(), Effort::Quick), run(&alone, Full::TIGHT.wider(), Effort::Best));
        let with_hers = run(document, Full::default(), Effort::Best).0;
        let name = Path::new(&path).file_name().unwrap_or_default().to_string_lossy().into_owned();
        let plate = document.plates.iter().max_by_key(|plate| plate.placements.len());
        let real = plate.and_then(|plate| spacing(document, &machines, outlines, plate));
        let real = real.map_or_else(String::new, |real| format!("gap={:.1} grow={:.1} edge={:.1}", real.nearest, real.growth, real.edge));
        println!("{} {} {} {} {} {} {real} {with_hers} {}", unit.count, first.0, best.0, first.1, again.1, best.1, name);
    }
}
