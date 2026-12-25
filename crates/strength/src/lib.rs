mod brace;
pub mod grid;
mod depth;
mod joints;
mod regions;

use std::sync::atomic::AtomicBool;

pub use brace::brace;
pub use joints::{Bar, Joint, Report, Risk, Thin, Waist};

pub type Point = [f64; 3];

const MOST_CELLS: f64 = 16e6;
const SMALLEST_CELL: f64 = 0.1;

pub struct Solid<'a> {
    pub vertices: Vec<[f32; 3]>,
    pub triangles: &'a [[u32; 3]],
    pub is_hole: bool,
}

pub fn measure(solids: &[Solid], threads: usize, stop: &AtomicBool) -> Option<Report> {
    let grid = grid::Grid::new(solids, SMALLEST_CELL, MOST_CELLS, threads.max(1), stop)?;
    joints::find(&grid, threads.max(1), stop)
}
