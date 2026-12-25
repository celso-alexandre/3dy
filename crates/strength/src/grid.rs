use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::{Point, Solid};

const MOST_LISTED: usize = 100_000_000;

pub struct Grid {
    pub count: [usize; 3],
    pub low: Point,
    pub size: Point,
    pub cell: f64,
    pub cells: Vec<bool>,
}

pub fn in_parallel<Job: Send, Made: Send>(
    jobs: Vec<Job>,
    threads: usize,
    stop: &AtomicBool,
    work: impl Fn(Job) -> Made + Sync,
) -> Option<Vec<Made>> {
    let count = jobs.len();
    let waiting: Vec<Mutex<Option<Job>>> = jobs.into_iter().map(|job| Mutex::new(Some(job))).collect();
    let next = AtomicUsize::new(0);
    let run = || {
        let mut made = Vec::new();
        loop {
            let at = next.fetch_add(1, Ordering::Relaxed);
            let Some(slot) = waiting.get(at) else { return made };
            if stop.load(Ordering::Relaxed) {
                return made;
            }
            if let Some(job) = slot.lock().unwrap_or_else(PoisonError::into_inner).take() {
                made.push((at, work(job)));
            }
        }
    };
    let mut made: Vec<(usize, Made)> = std::thread::scope(|scope| {
        let helpers: Vec<_> = (0..threads.min(count)).map(|_| scope.spawn(run)).collect();
        helpers.into_iter().filter_map(|helper| helper.join().ok()).flatten().collect()
    });
    made.sort_by_key(|(at, _)| *at);
    (made.len() == count).then(|| made.into_iter().map(|(_, made)| made).collect())
}

struct Buckets {
    first: Vec<u32>,
    triangles: Vec<u32>,
}

impl Grid {
    pub fn point(&self, cell: usize) -> Point {
        let (column, rest) = (cell % self.count[0], cell / self.count[0]);
        let at = [column, rest % self.count[1], rest / self.count[1]];
        std::array::from_fn(|axis| self.center(axis, at[axis] as f64))
    }

    fn center(&self, axis: usize, at: f64) -> f64 {
        self.low[axis] + (at + 0.5) * self.cell
    }

    pub fn new(solids: &[Solid], smallest: f64, most: f64, threads: usize, stop: &AtomicBool) -> Option<Self> {
        let (mut low, mut high) = ([f64::MAX; 3], [f64::MIN; 3]);
        for solid in solids.iter().filter(|solid| !solid.is_hole) {
            for index in solid.triangles.iter().flatten() {
                let vertex = solid.vertices.get(*index as usize)?;
                for axis in 0..3 {
                    low[axis] = low[axis].min(f64::from(vertex[axis]));
                    high[axis] = high[axis].max(f64::from(vertex[axis]));
                }
            }
        }
        let size: Point = std::array::from_fn(|axis| high[axis] - low[axis]);
        if size.iter().any(|side| !side.is_finite() || *side <= 0.0 || *side > 5000.0) {
            return None;
        }
        let mut cell = smallest;
        while size.iter().map(|side| side / cell + 3.0).product::<f64>() > most {
            cell *= 1.05;
        }
        let count = size.map(|side| (side / cell).ceil() as usize + 2);
        let mut grid = Self { count, low: low.map(|low| low - cell), size, cell, cells: Vec::new() };
        let listed = |solid: &Solid| solid.triangles.iter().map(|triangle| grid.layers(solid, triangle).len()).sum::<usize>();
        if solids.iter().map(listed).sum::<usize>() > MOST_LISTED {
            return None;
        }
        let mut cells = vec![false; count.iter().product()];
        let buckets = in_parallel(solids.iter().collect(), threads, stop, |solid: &Solid| grid.buckets(solid))?;
        let layers: Vec<(usize, &mut [bool])> = cells.chunks_mut(count[0] * count[1]).enumerate().collect();
        in_parallel(layers, threads, stop, |(layer, cells)| grid.fill(solids, &buckets, layer, cells))?;
        grid.cells = cells;
        Some(grid)
    }

    fn rows(&self, axis: usize, low: f64, high: f64) -> std::ops::Range<usize> {
        let first = ((low - self.low[axis]) / self.cell - 0.5).ceil().max(0.0) as usize;
        let last = ((high - self.low[axis]) / self.cell - 0.5).floor();
        if last < 0.0 { 0..0 } else { first..(last as usize + 1).min(self.count[axis]) }
    }

    fn layers(&self, solid: &Solid, triangle: &[u32; 3]) -> std::ops::Range<usize> {
        let heights = triangle.map(|index| solid.vertices.get(index as usize).map_or(f64::NAN, |vertex| f64::from(vertex[2])));
        if heights.iter().any(|height| height.is_nan()) {
            return 0..0;
        }
        let (low, high) = heights.iter().fold((f64::MAX, f64::MIN), |(low, high), height| (low.min(*height), high.max(*height)));
        self.rows(2, low, high)
    }

    fn buckets(&self, solid: &Solid) -> Buckets {
        let layers = |triangle: &[u32; 3]| self.layers(solid, triangle);
        let mut first = vec![0_u32; self.count[2] + 1];
        for triangle in solid.triangles {
            layers(triangle).for_each(|layer| first[layer + 1] += 1);
        }
        for layer in 1..first.len() {
            first[layer] += first[layer - 1];
        }
        let mut next = first.clone();
        let mut triangles = vec![0; first.last().map_or(0, |last| *last as usize)];
        for (index, triangle) in solid.triangles.iter().enumerate() {
            for layer in layers(triangle) {
                triangles[next[layer] as usize] = index as u32;
                next[layer] += 1;
            }
        }
        Buckets { first, triangles }
    }

    fn fill(&self, solids: &[Solid], buckets: &[Buckets], layer: usize, cells: &mut [bool]) {
        let height = self.center(2, layer as f64);
        let mut crossings: Vec<Vec<(f64, i32)>> = vec![Vec::new(); self.count[1]];
        for is_hole in [false, true] {
            for (solid, bucket) in solids.iter().zip(buckets).filter(|(solid, _)| solid.is_hole == is_hole) {
                crossings.iter_mut().for_each(Vec::clear);
                let listed = bucket.first[layer] as usize..bucket.first[layer + 1] as usize;
                for index in &bucket.triangles[listed] {
                    self.cross(solid, *index, height, &mut crossings);
                }
                for (row, crossings) in crossings.iter_mut().enumerate() {
                    self.fill_row(crossings, !is_hole, &mut cells[row * self.count[0]..(row + 1) * self.count[0]]);
                }
            }
        }
    }

    fn cross(&self, solid: &Solid, index: u32, height: f64, crossings: &mut [Vec<(f64, i32)>]) {
        let corners = solid.triangles[index as usize].map(|index| solid.vertices[index as usize].map(f64::from));
        let (mut up, mut down) = (None, None);
        for side in 0..3 {
            let (start, end) = (corners[side], corners[(side + 1) % 3]);
            if (start[2] <= height) == (end[2] <= height) {
                continue;
            }
            let (low, high) = if start[2] < end[2] { (start, end) } else { (end, start) };
            let along = (height - low[2]) / (high[2] - low[2]);
            let point = [low[0] + (high[0] - low[0]) * along, low[1] + (high[1] - low[1]) * along];
            *(if start[2] <= height { &mut up } else { &mut down }) = Some(point);
        }
        let (Some(start), Some(end)) = (up, down) else { return };
        for row in self.rows(1, start[1].min(end[1]), start[1].max(end[1])) {
            let line = self.center(1, row as f64);
            if (start[1] <= line) == (end[1] <= line) {
                continue;
            }
            let (low, high) = if start[1] < end[1] { (start, end) } else { (end, start) };
            let across = low[0] + (high[0] - low[0]) * (line - low[1]) / (high[1] - low[1]);
            crossings[row].push((across, if start[1] < end[1] { 1 } else { -1 }));
        }
    }

    fn fill_row(&self, crossings: &mut [(f64, i32)], value: bool, cells: &mut [bool]) {
        crossings.sort_by(|first, second| first.0.total_cmp(&second.0));
        let is_closed = crossings.iter().map(|(_, turn)| turn).sum::<i32>() == 0;
        let mut around = 0;
        for (index, pair) in crossings.windows(2).enumerate() {
            around += pair[0].1;
            let is_inside = if is_closed { around != 0 } else { index % 2 == 0 };
            if is_inside {
                self.rows(0, pair[0].0, pair[1].0).for_each(|column| cells[column] = value);
            }
        }
    }
}
