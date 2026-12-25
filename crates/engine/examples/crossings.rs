use std::io::{BufRead, BufReader, Cursor};
use std::time::Instant;

use slicer_engine::{gcode, meetings};

fn main() {
    for path in std::io::stdin().lock().lines().map_while(Result::ok) {
        let text = if path.ends_with(".3mf") {
            let Ok(package) = slicer_package::Package::read(std::path::Path::new(&path)) else { continue };
            let entry = package.entries().find(|entry| entry.ends_with(".gcode")).map(str::to_owned);
            let Some(bytes) = entry.and_then(|entry| package.bytes(&entry).ok()) else { continue };
            bytes.to_vec()
        } else {
            std::fs::read(&path).unwrap_or_default()
        };
        let started = Instant::now();
        let Ok(sliced) = gcode::read(BufReader::new(Cursor::new(text))) else { continue };
        let read = started.elapsed();
        let started = Instant::now();
        let found = meetings(&sliced);
        println!("{} segments {} layers {} objects read {read:.0?} check {:.0?} {found:.1?} {path}", sliced.segments.len(), sliced.layers.len(), sliced.objects.len(), started.elapsed());
    }
}
