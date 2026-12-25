use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Weak};

use slicer_model::{Mesh, Object, PartKind, Placement, Transform};

pub type Linear = [f64; 9];

const MOST_KNOWN: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub low: [f64; 3],
    pub high: [f64; 3],
}

impl Bounds {
    const EMPTY: Self = Self { low: [f64::INFINITY; 3], high: [f64::NEG_INFINITY; 3] };

    fn join(self, other: Self) -> Self {
        Self {
            low: std::array::from_fn(|axis| self.low[axis].min(other.low[axis])),
            high: std::array::from_fn(|axis| self.high[axis].max(other.high[axis])),
        }
    }

    pub fn moved(self, by: [f64; 3]) -> Self {
        Self {
            low: std::array::from_fn(|axis| self.low[axis] + by[axis]),
            high: std::array::from_fn(|axis| self.high[axis] + by[axis]),
        }
    }

    pub fn size(&self) -> [f64; 3] {
        std::array::from_fn(|axis| self.high[axis] - self.low[axis])
    }

    pub fn center(&self) -> [f64; 3] {
        std::array::from_fn(|axis| (self.high[axis] + self.low[axis]) / 2.0)
    }

    fn is_finite(&self) -> bool {
        self.low.iter().chain(&self.high).all(|value| value.is_finite())
    }
}

type Key = (usize, [u64; 9]);

#[derive(Debug, Default)]
pub struct Measures {
    known: HashMap<Key, (Weak<Mesh>, Bounds)>,
    order: VecDeque<Key>,
}

pub fn linear(transform: &Transform) -> Linear {
    std::array::from_fn(|index| transform.0[index])
}

pub fn translation(transform: &Transform) -> [f64; 3] {
    [transform.0[9], transform.0[10], transform.0[11]]
}

pub fn transform(linear: &Linear, translation: [f64; 3]) -> Transform {
    Transform(std::array::from_fn(|index| linear.get(index).copied().unwrap_or_else(|| translation[index - 9])))
}

pub fn multiply(first: &Linear, second: &Linear) -> Linear {
    std::array::from_fn(|index| {
        (0..3).map(|middle| first[index / 3 * 3 + middle] * second[middle * 3 + index % 3]).sum()
    })
}

pub fn apply(point: [f64; 3], linear: &Linear) -> [f64; 3] {
    std::array::from_fn(|axis| (0..3).map(|row| point[row] * linear[row * 3 + axis]).sum())
}

fn measure(mesh: &Mesh, linear: &Linear) -> Bounds {
    let matrix = linear.map(|value| value as f32);
    let (mut low, mut high) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    for [x, y, z] in &mesh.vertices {
        for axis in 0..3 {
            let value = x * matrix[axis] + y * matrix[3 + axis] + z * matrix[6 + axis];
            low[axis] = low[axis].min(value);
            high[axis] = high[axis].max(value);
        }
    }
    Bounds { low: low.map(f64::from), high: high.map(f64::from) }
}

impl Measures {
    fn mesh(&mut self, mesh: &Arc<Mesh>, linear: &Linear) -> Bounds {
        let key = (Arc::as_ptr(mesh).addr(), linear.map(f64::to_bits));
        if let Some((_, bounds)) = self.known.get(&key) {
            return *bounds;
        }
        let bounds = measure(mesh, linear);
        self.known.insert(key, (Arc::downgrade(mesh), bounds));
        self.order.push_back(key);
        if self.order.len() > MOST_KNOWN
            && let Some(oldest) = self.order.pop_front()
        {
            self.known.remove(&oldest);
        }
        bounds
    }

    pub fn object(&mut self, object: &Object, shape: &Linear) -> Option<Bounds> {
        let has_normal = object.parts.iter().any(|part| part.kind == PartKind::Normal);
        let mut bounds = Bounds::EMPTY;
        for part in object.parts.iter().filter(|part| !has_normal || part.kind == PartKind::Normal) {
            let combined = multiply(&linear(&part.transform), shape);
            let by = apply(translation(&part.transform), shape);
            bounds = bounds.join(self.mesh(&part.mesh, &combined).moved(by));
        }
        bounds.is_finite().then_some(bounds)
    }

    pub fn piece(&mut self, object: &Object, placement: &Placement) -> Option<Bounds> {
        let bounds = self.object(object, &linear(&placement.transform))?;
        Some(bounds.moved(translation(&placement.transform)))
    }
}
