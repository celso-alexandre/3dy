use std::fs::File;
use std::time::Instant;

fn main() -> std::io::Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [program, package, name] = &arguments[..] else { return Err(std::io::Error::other("usage: hand_over PROGRAM PACKAGE NAME")) };
    let started = Instant::now();
    slicer_guard::hand_to_program(program, File::open(package)?, name, &mut |step| println!("{:.1} s {step:?}", started.elapsed().as_secs_f64()));
    Ok(())
}
