use std::sync::atomic::AtomicBool;

use crate::grid::in_parallel;

pub const FAR: f32 = 1e9;

fn nearest(from: &[f32], into: &mut [f32], order: &mut [usize], starts: &mut [f32]) {
    let mut last = 0;
    order[0] = 0;
    (starts[0], starts[1]) = (f32::NEG_INFINITY, f32::INFINITY);
    let meet = |right: usize, left: usize| {
        let (at_right, at_left) = (from[right] + (right * right) as f32, from[left] + (left * left) as f32);
        (at_right - at_left) / (2 * (right - left)) as f32
    };
    for at in 1..from.len() {
        let mut start = meet(at, order[last]);
        while start <= starts[last] && last > 0 {
            last -= 1;
            start = meet(at, order[last]);
        }
        last += 1;
        order[last] = at;
        (starts[last], starts[last + 1]) = (start, f32::INFINITY);
    }
    last = 0;
    for (at, into) in into.iter_mut().enumerate() {
        while starts[last + 1] < at as f32 {
            last += 1;
        }
        let away = at as f32 - order[last] as f32;
        *into = away * away + from[order[last]];
    }
}

struct Lines {
    from: Vec<f32>,
    into: Vec<f32>,
    order: Vec<usize>,
    starts: Vec<f32>,
}

impl Lines {
    fn new(most: usize) -> Self {
        Self { from: vec![0.0; most], into: vec![0.0; most], order: vec![0; most], starts: vec![0.0; most + 1] }
    }

    fn sweep(&mut self, cells: &mut [f32], first: usize, step: usize, count: usize) {
        let mut is_plain = true;
        for (at, from) in self.from[..count].iter_mut().enumerate() {
            *from = cells[first + at * step];
            is_plain &= *from == 0.0;
        }
        if is_plain {
            return;
        }
        nearest(&self.from[..count], &mut self.into[..count], &mut self.order, &mut self.starts);
        for (at, into) in self.into[..count].iter().enumerate() {
            cells[first + at * step] = *into;
        }
    }
}

pub fn distances(mut cells: Vec<f32>, [wide, deep, tall]: [usize; 3], threads: usize, stop: &AtomicBool) -> Option<Vec<f32>> {
    in_parallel(cells.chunks_mut(wide * deep).collect(), threads, stop, |layer: &mut [f32]| {
        let mut lines = Lines::new(wide.max(deep));
        (0..deep).for_each(|row| lines.sweep(layer, row * wide, 1, wide));
        (0..wide).for_each(|column| lines.sweep(layer, column, wide, deep));
    })?;
    let upright = in_parallel((0..deep).collect(), threads, stop, |row: usize| {
        let mut plane = Vec::with_capacity(wide * tall);
        for layer in 0..tall {
            let start = (layer * deep + row) * wide;
            plane.extend_from_slice(&cells[start..start + wide]);
        }
        let mut lines = Lines::new(tall);
        (0..wide).for_each(|column| lines.sweep(&mut plane, column, wide, tall));
        plane
    })?;
    in_parallel(cells.chunks_mut(wide * deep).enumerate().collect(), threads, stop, |(at, layer): (usize, &mut [f32])| {
        for (row, plane) in upright.iter().enumerate() {
            let from = &plane[at * wide..(at + 1) * wide];
            for (into, from) in layer[row * wide..(row + 1) * wide].iter_mut().zip(from) {
                *into = from.sqrt();
            }
        }
    })?;
    Some(cells)
}
