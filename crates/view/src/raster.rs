use std::sync::atomic::{AtomicUsize, Ordering};

use glam::{DAffine3, DMat4, Mat4, Vec3, Vec4Swizzles};

use crate::geometry::Geometry;

pub const NOTHING: u32 = u32::MAX;
const WORK: usize = 32_768;
const THREADS: usize = 6;

pub struct Target<'a> {
    pub geometry: &'a Geometry,
    pub level: usize,
    pub transform: DAffine3,
}

pub struct Layer {
    pub width: usize,
    pub height: usize,
    pub nearness: Vec<f32>,
    pub target: Vec<u32>,
    pub triangle: Vec<u32>,
}

impl Layer {
    fn new(width: usize, height: usize) -> Self {
        let cells = width * height;
        Self { width, height, nearness: vec![0.0; cells], target: vec![NOTHING; cells], triangle: vec![NOTHING; cells] }
    }

    fn put(&mut self, cell: usize, nearness: f32, target: u32, triangle: u32) {
        let known = self.nearness[cell];
        if nearness > known || nearness == known && (target, triangle) < (self.target[cell], self.triangle[cell]) {
            (self.nearness[cell], self.target[cell], self.triangle[cell]) = (nearness, target, triangle);
        }
    }

    fn fill(&mut self, points: [Vec3; 3], target: u32, triangle: u32) {
        let area = (points[1] - points[0]).truncate().perp_dot((points[2] - points[0]).truncate());
        if area == 0.0 || !area.is_finite() {
            return;
        }
        let low = points[0].min(points[1]).min(points[2]);
        let high = points[0].max(points[1]).max(points[2]);
        let first = |value: f32| (value - 0.5).ceil().max(0.0) as usize;
        let last = |value: f32, limit: usize| ((value - 0.5).floor() + 1.0).clamp(0.0, limit as f32) as usize;
        let (columns, rows) = (first(low.x)..last(high.x, self.width), first(low.y)..last(high.y, self.height));
        let edge = |from: Vec3, to: Vec3, x: f32, y: f32| (to.x - from.x) * (y - from.y) - (to.y - from.y) * (x - from.x);
        for row in rows {
            let y = row as f32 + 0.5;
            for column in columns.clone() {
                let x = column as f32 + 0.5;
                let weights = [edge(points[1], points[2], x, y), edge(points[2], points[0], x, y), edge(points[0], points[1], x, y)].map(|weight| weight / area);
                if weights.iter().all(|weight| *weight >= 0.0) {
                    let nearness = weights[0] * points[0].z + weights[1] * points[1].z + weights[2] * points[2].z;
                    self.put(row * self.width + column, nearness, target, triangle);
                }
            }
        }
    }

    fn merge(&mut self, other: &Self) {
        for cell in 0..self.nearness.len() {
            if other.target[cell] != NOTHING {
                self.put(cell, other.nearness[cell], other.target[cell], other.triangle[cell]);
            }
        }
    }
}

pub fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |count| count.get().min(THREADS))
}

pub fn draw(targets: &[Target], view: DMat4, [width, height]: [usize; 2], is_cancelled: &(dyn Fn() -> bool + Sync)) -> Option<Layer> {
    let parts = |target: &Target| target.geometry.levels[target.level].regions.len().div_ceil(WORK);
    let jobs: Vec<(usize, usize)> = targets.iter().enumerate().flat_map(|(index, target)| (0..parts(target)).map(move |part| (index, part))).collect();
    let next = AtomicUsize::new(0);
    let matrices: Vec<Mat4> = targets.iter().map(|target| (view * DMat4::from(target.transform)).as_mat4()).collect();
    let half = [width as f32 * 0.5, height as f32 * 0.5];
    let work = || {
        let mut layer = Layer::new(width, height);
        while let Some((index, part)) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
            if is_cancelled() {
                return None;
            }
            let (target, matrix) = (&targets[*index], &matrices[*index]);
            let level = &target.geometry.levels[target.level];
            let start = part * WORK;
            let end = (start + WORK).min(level.regions.len());
            for triangle in start..end {
                let corners = target.geometry.corners(target.level, triangle).map(|corner| *matrix * corner.extend(1.0));
                if corners.iter().any(|corner| corner.w <= 1e-3) {
                    continue;
                }
                let points = corners.map(|corner| {
                    let place = corner.xy() / corner.w;
                    Vec3::new((place.x + 1.0) * half[0], (1.0 - place.y) * half[1], 1.0 / corner.w)
                });
                layer.fill(points, *index as u32, triangle as u32);
            }
        }
        Some(layer)
    };
    let threads = threads().min(jobs.len()).max(1);
    let layers: Vec<Option<Layer>> = std::thread::scope(|scope| {
        let running: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        running.into_iter().map(|worker| worker.join().unwrap_or(None)).collect()
    });
    let mut layers = layers.into_iter().collect::<Option<Vec<Layer>>>()?.into_iter();
    let mut result = layers.next()?;
    layers.for_each(|layer| result.merge(&layer));
    Some(result)
}
