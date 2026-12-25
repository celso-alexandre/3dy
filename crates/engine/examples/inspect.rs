use std::collections::BTreeMap;
use std::io::BufReader;

use slicer_engine::gcode::{self, Share};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    for path in std::env::args().skip(1) {
        let started = std::time::Instant::now();
        let sliced = gcode::read(BufReader::with_capacity(1 << 20, std::fs::File::open(&path)?))?;
        let mut shares: BTreeMap<Share, f64> = BTreeMap::new();
        for ((tool, share), millimeters) in &sliced.laid {
            *shares.entry(*share).or_default() += sliced.grams(*tool, *millimeters);
        }
        println!(
            "{path}\n  {} ms, {} layers, {} segments, {} objects, complete {}, {:?} s, {} changes, by {}",
            started.elapsed().as_millis(),
            sliced.layers.len(),
            sliced.segments.len(),
            sliced.objects.len(),
            sliced.is_complete,
            sliced.seconds.map(f64::round),
            sliced.changes.iter().filter(|change| change.purged > 0.0).count(),
            sliced.generator
        );
        println!("  grams {shares:.2?} total {:.2}, engine says {:?}", shares.values().sum::<f64>(), sliced.setting("total filament used [g]"));
    }
    Ok(())
}
