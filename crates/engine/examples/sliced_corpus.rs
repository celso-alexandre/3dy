use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::Path;

use slicer_engine::gcode;
use slicer_package::{Limits, Package};

fn value(plate: &str, key: &str) -> Option<String> {
    let line = plate.lines().find(|line| line.contains(&format!("key=\"{key}\"")))?;
    Some(line.split("value=\"").nth(1)?.split('"').next()?.to_owned())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let list = std::fs::read_to_string(std::env::args().nth(1).ok_or("usage: sliced_corpus LIST")?)?;
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut worst: Vec<(f64, f64, usize, String)> = Vec::new();
    for (number, line) in list.lines().enumerate() {
        let path = line.split_once('\t').map_or(line, |(_, path)| path);
        let Ok(package) = Package::read_with_limits(Path::new(path), &Limits::default()) else { continue };
        let entries: Vec<String> = package.entries().filter(|entry| entry.ends_with(".gcode")).map(str::to_owned).collect();
        let Some(information) = package.bytes("Metadata/slice_info.config").ok().filter(|_| !entries.is_empty()) else { continue };
        let information = String::from_utf8_lossy(&information).into_owned();
        for entry in entries {
            let mut count = |name: &str| *counts.entry(name.to_owned()).or_default() += 1;
            let Ok(bytes) = package.bytes(&entry) else {
                count("unreadable entry");
                continue;
            };
            let sliced = gcode::read(Cursor::new(&bytes))?;
            count(if sliced.is_complete { "complete" } else { "incomplete" });
            let index = entry.trim_end_matches(".gcode").rsplit('_').next().unwrap_or_default().to_owned();
            let plate = information.split("<plate>").find(|plate| value(plate, "index").as_deref() == Some(&index));
            let known = |key: &str| plate.and_then(|plate| value(plate, key)?.parse::<f64>().ok()).filter(|value| *value > 0.0);
            let (Some(weight), Some(time)) = (known("weight"), known("prediction")) else {
                count("no totals to compare");
                continue;
            };
            let grams: f64 = sliced.laid.iter().map(|((tool, _), millimeters)| sliced.grams(*tool, *millimeters)).sum();
            let seconds = sliced.seconds.unwrap_or(0.0);
            count(if sliced.layers.is_empty() { "no layers" } else { "layers" });
            let model = sliced.setting("printer_model").unwrap_or("-").to_owned();
            worst.push((grams / weight - 1.0, seconds / time - 1.0, number, format!("{model}, {} colors", sliced.numbers("filament_diameter").len())));
        }
    }
    println!("{counts:?}");
    for (name, pick) in [("weight", 0), ("time", 1)] {
        let mut values: Vec<_> = worst.iter().map(|(grams, time, number, model)| (if pick == 0 { *grams } else { *time }, *number, model)).collect();
        values.sort_by(|first, second| first.0.total_cmp(&second.0));
        let at = |part: f64| values.get((values.len().saturating_sub(1) as f64 * part) as usize).map_or(0.0, |value| value.0 * 100.0);
        println!("{name} difference %: least {:.2}, 5% {:.2}, middle {:.2}, 95% {:.2}, most {:.2}", at(0.0), at(0.05), at(0.5), at(0.95), at(1.0));
        for (value, number, model) in values.iter().take(4).chain(values.iter().rev().take(6)) {
            println!("  {:.2}% file {number} {model}", value * 100.0);
        }
    }
    Ok(())
}
