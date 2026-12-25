use std::sync::atomic::AtomicBool;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

use slicer_model::{Mesh, Object, PartKind, Transform};
use slicer_strength::{Report, Solid, measure};

use crate::bounds::{Linear, apply, linear, translation};

const MOST_KEPT: usize = 12;
const COMPARED: usize = 5000;
const SAME: f64 = 1e-6;

struct Known {
    parts: Vec<(Arc<Mesh>, Transform, bool)>,
    shape: Linear,
    report: Arc<Report>,
}

static KNOWN: LazyLock<Mutex<Vec<Known>>> = LazyLock::new(Mutex::default);

fn known() -> MutexGuard<'static, Vec<Known>> {
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn forget() {
    known().clear();
}

fn printed(object: &Object) -> Vec<(Arc<Mesh>, Transform, bool)> {
    let is_solid = |kind: &PartKind| matches!(kind, PartKind::Normal | PartKind::Negative);
    let parts = object.parts.iter().filter(|part| is_solid(&part.kind));
    parts.map(|part| (part.mesh.clone(), part.transform.clone(), part.kind == PartKind::Negative)).collect()
}

fn is_same_mesh(first: &Arc<Mesh>, second: &Arc<Mesh>) -> bool {
    Arc::ptr_eq(first, second) || first.triangles.len() <= COMPARED && first == second
}

fn is_same(known: &Known, parts: &[(Arc<Mesh>, Transform, bool)], shape: &Linear) -> bool {
    known.parts.len() == parts.len()
        && known.shape.iter().zip(shape).all(|(first, second)| (first - second).abs() < SAME)
        && known.parts.iter().zip(parts).all(|(first, second)| is_same_mesh(&first.0, &second.0) && (&first.1, first.2) == (&second.1, second.2))
}

pub fn known_strength(object: &Object, shape: &Linear) -> Option<Arc<Report>> {
    let parts = printed(object);
    known().iter().find(|known| is_same(known, &parts, shape)).map(|known| known.report.clone())
}

pub fn strength_of(object: &Object, shape: &Linear, stop: &AtomicBool) -> Option<Arc<Report>> {
    if let Some(report) = known_strength(object, shape) {
        return Some(report);
    }
    let parts = printed(object);
    let solids: Vec<Solid> = parts
        .iter()
        .map(|(mesh, own, is_hole)| {
            let (turn, offset) = (linear(own), translation(own));
            let place = |vertex: &[f32; 3]| {
                let point = apply(vertex.map(f64::from), &turn);
                apply(std::array::from_fn(|axis| point[axis] + offset[axis]), shape).map(|side| side as f32)
            };
            Solid { vertices: mesh.vertices.iter().map(place).collect(), triangles: &mesh.triangles, is_hole: *is_hole }
        })
        .collect();
    let threads = std::thread::available_parallelism().map_or(2, |count| count.get().div_ceil(2));
    let report = Arc::new(measure(&solids, threads, stop)?);
    drop(solids);
    let mut known = known();
    known.push(Known { parts, shape: *shape, report: report.clone() });
    let extra = known.len().saturating_sub(MOST_KEPT);
    known.drain(..extra);
    Some(report)
}
