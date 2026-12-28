#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

use slicer_guard::{AsOwn};
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let role = std::env::args().nth(1);
    let link = std::io::stdin().as_own().try_clone_to_owned()?;
    match role.as_deref() {
        Some(slicer_printers::GATE) => slicer_printers::serve_gate(link),
        Some(slicer_printers::WORKER) => slicer_printers::serve_worker(link),
        _ => Err("this program is started by 3dy".into()),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("3dy-printer: {error}");
            ExitCode::FAILURE
        }
    }
}
