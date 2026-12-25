use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};

use slicer_model::{Mesh, Object, PartKind, Transform};

pub const DIRECTIONS: usize = 72;
const MOST_KNOWN: usize = 512;
const STEEP: f32 = 0.72;
const LEAST_OVERHANG: f64 = 6.0;

pub type Linear = [f64; 9];

pub(crate) static CIRCLE: LazyLock<[[f64; 2]; DIRECTIONS]> = LazyLock::new(|| {
    std::array::from_fn(|index| {
        let quarter = DIRECTIONS / 4;
        let (sine, cosine) = ((index % quarter) as f64 * std::f64::consts::TAU / DIRECTIONS as f64).sin_cos();
        match index / quarter {
            0 => [cosine, sine],
            1 => [-sine, cosine],
            2 => [-cosine, -sine],
            _ => [sine, -cosine],
        }
    })
});

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Outline {
    pub reach: [f64; DIRECTIONS],
}

impl Outline {
    pub fn rectangle(size: [f64; 2]) -> Self {
        Self { reach: CIRCLE.map(|[x, y]| (x.abs() * size[0] + y.abs() * size[1]) / 2.0) }
    }

    pub fn around(points: &[[f64; 2]]) -> Self {
        let farthest = |[x, y]: [f64; 2]| points.iter().map(|point| point[0] * x + point[1] * y).fold(f64::NEG_INFINITY, f64::max);
        Self { reach: CIRCLE.map(farthest) }
    }

    pub fn grown(&self, by: f64) -> Self {
        Self { reach: self.reach.map(|reach| reach + by) }
    }

    pub fn scaled(&self, by: f64) -> Self {
        Self { reach: self.reach.map(|reach| reach * by) }
    }

    pub fn moved(&self, by: [f64; 2]) -> Self {
        Self { reach: std::array::from_fn(|index| self.reach[index] + CIRCLE[index][0] * by[0] + CIRCLE[index][1] * by[1]) }
    }

    pub fn turned(&self, steps: usize) -> Self {
        Self { reach: std::array::from_fn(|index| self.reach[(index + DIRECTIONS - steps % DIRECTIONS) % DIRECTIONS]) }
    }

    pub(crate) fn join(&self, other: &Self) -> Self {
        Self { reach: std::array::from_fn(|index| self.reach[index].max(other.reach[index])) }
    }

    pub fn right(&self) -> f64 {
        self.reach[0]
    }

    pub fn back(&self) -> f64 {
        self.reach[DIRECTIONS / 4]
    }

    pub fn left(&self) -> f64 {
        self.reach[DIRECTIONS / 2]
    }

    pub fn front(&self) -> f64 {
        self.reach[DIRECTIONS * 3 / 4]
    }

    pub fn is_finite(&self) -> bool {
        self.reach.iter().all(|reach| reach.is_finite())
    }

    pub fn area(&self) -> f64 {
        (self.right() + self.left()) * (self.back() + self.front())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Seen {
    pub outline: Outline,
    pub hanging: Outline,
    pub foot: Outline,
    pub low: f64,
    pub high: f64,
    pub overhang: f64,
}

type Key = (usize, [i64; 9]);

type Known = HashMap<Key, (Weak<Mesh>, Seen)>;

static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Mutex::default);

#[derive(Clone, Copy, Debug, Default)]
pub struct Outlines;

pub(crate) fn linear(transform: &Transform) -> Linear {
    std::array::from_fn(|index| transform.0[index])
}

pub(crate) fn multiply(first: &Linear, second: &Linear) -> Linear {
    std::array::from_fn(|index| (0..3).map(|middle| first[index / 3 * 3 + middle] * second[middle * 3 + index % 3]).sum())
}

fn look(mesh: &Mesh, linear: &Linear) -> Seen {
    let matrix = linear.map(|value| value as f32);
    let circle: ([f32; DIRECTIONS], [f32; DIRECTIONS]) =
        (std::array::from_fn(|index| CIRCLE[index][0] as f32), std::array::from_fn(|index| CIRCLE[index][1] as f32));
    let place = |[x, y, z]: [f32; 3]| -> [f32; 3] { std::array::from_fn(|axis| x * matrix[axis] + y * matrix[3 + axis] + z * matrix[6 + axis]) };
    let mut reach = [f32::NEG_INFINITY; DIRECTIONS];
    let (mut low, mut high) = (f32::INFINITY, f32::NEG_INFINITY);
    for vertex in &mesh.vertices {
        let [x, y, z] = place(*vertex);
        for (known, (across, away)) in reach.iter_mut().zip(circle.0.iter().zip(&circle.1)) {
            let along = x * across + y * away;
            *known = if along > *known { along } else { *known };
        }
        (low, high) = (low.min(z), high.max(z));
    }
    let floor = low + (high - low) * 0.02;
    let mut foot = [f32::NEG_INFINITY; DIRECTIONS];
    for [x, y, _] in mesh.vertices.iter().map(|vertex| place(*vertex)).filter(|[_, _, z]| *z <= floor) {
        for (known, (across, away)) in foot.iter_mut().zip(circle.0.iter().zip(&circle.1)) {
            *known = known.max(x * across + y * away);
        }
    }
    let is_mirrored = {
        let [a, b, c, d, e, f, g, h, i] = matrix;
        a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g) < 0.0
    };
    let mut overhang = 0.0;
    let mut hanging = [f32::NEG_INFINITY; DIRECTIONS];
    for triangle in &mesh.triangles {
        let [a, b, c] = triangle.map(|vertex| place(mesh.vertices[vertex as usize]));
        if a[2].min(b[2]).min(c[2]) <= floor {
            continue;
        }
        let (u, v): ([f32; 3], [f32; 3]) = (std::array::from_fn(|axis| b[axis] - a[axis]), std::array::from_fn(|axis| c[axis] - a[axis]));
        let normal = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
        let length = normal.iter().map(|value| value * value).sum::<f32>().sqrt();
        let down = if is_mirrored { normal[2] } else { -normal[2] };
        if down > STEEP * length {
            overhang += f64::from(down) / 2.0;
            for [x, y, _] in [a, b, c] {
                for (known, (across, away)) in hanging.iter_mut().zip(circle.0.iter().zip(&circle.1)) {
                    let along = x * across + y * away;
                    *known = if along > *known { along } else { *known };
                }
            }
        }
    }
    let hanging = Outline { reach: hanging.map(f64::from) };
    Seen { outline: Outline { reach: reach.map(|reach| f64::from(reach) + 1e-4) }, hanging, foot: Outline { reach: foot.map(f64::from) }, low: f64::from(low), high: f64::from(high), overhang }
}

impl Outlines {
    fn mesh(self, mesh: &Arc<Mesh>, linear: &Linear) -> Seen {
        let size = linear.iter().map(|value| value * value).sum::<f64>().sqrt();
        if !(size.is_finite() && size > 1e-9) || mesh.vertices.is_empty() {
            let nothing = Outline { reach: [f64::NAN; DIRECTIONS] };
            return Seen { outline: nothing, hanging: nothing, foot: nothing, low: 0.0, high: 0.0, overhang: 0.0 };
        }
        let shape = linear.map(|value| (value / size * 1e9).round() / 1e9);
        let key = (Arc::as_ptr(mesh).addr(), shape.map(|value| (value * 1e9) as i64));
        let known = || KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
        let found = known().get(&key).filter(|(owner, _)| owner.upgrade().is_some_and(|owner| Arc::ptr_eq(&owner, mesh))).map(|(_, seen)| *seen);
        let seen = found.unwrap_or_else(|| {
            let seen = look(mesh, &shape);
            let mut known = known();
            if known.len() >= MOST_KNOWN {
                known.clear();
            }
            known.insert(key, (Arc::downgrade(mesh), seen));
            seen
        });
        Seen { outline: seen.outline.scaled(size), hanging: seen.hanging.scaled(size), foot: seen.foot.scaled(size), low: seen.low * size, high: seen.high * size, overhang: seen.overhang * size * size }
    }

    pub fn object(self, object: &Object, shape: &Linear) -> Option<Seen> {
        let mut whole: Option<Seen> = None;
        for part in object.parts.iter().filter(|part| part.kind == PartKind::Normal) {
            let own = self.mesh(&part.mesh, &multiply(&linear(&part.transform), shape));
            let by = [9, 10, 11].map(|index| part.transform.0[index]);
            let lift = (0..3).map(|row| by[row] * shape[row * 3 + 2]).sum::<f64>();
            let (low, high) = (own.low + lift, own.high + lift);
            let by: [f64; 2] = std::array::from_fn(|axis| (0..3).map(|row| by[row] * shape[row * 3 + axis]).sum());
            let (outline, hanging, foot) = (own.outline.moved(by), own.hanging.moved(by), own.foot.moved(by));
            whole = Some(match whole {
                Some(known) => Seen { outline: known.outline.join(&outline), hanging: known.hanging.join(&hanging), foot: lowest(&known, (low, &foot)), low: known.low.min(low), high: known.high.max(high), overhang: known.overhang + own.overhang },
                None => Seen { outline, hanging, foot, low, high, overhang: own.overhang },
            });
        }
        whole.filter(|seen| seen.outline.is_finite())
    }
}

fn lowest(known: &Seen, (low, foot): (f64, &Outline)) -> Outline {
    const SAME: f64 = 0.4;
    match low - known.low {
        above if above > SAME => known.foot,
        above if above < -SAME => *foot,
        _ => known.foot.join(foot),
    }
}

impl Seen {
    pub fn needs_support(&self) -> bool {
        self.overhang > LEAST_OVERHANG
    }
}
