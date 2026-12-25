use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};

use slicer_model::{Mesh, Object, ObjectId, Part, PartId, PartKind};
use slicer_paint::{Parts, Surface};

use crate::workspace::Workspace;

const MOST_KEPT: usize = 3;

pub struct Prepared {
    pub mesh: Arc<Mesh>,
    pub surface: Surface,
    first_faces: Vec<u32>,
    parts: OnceLock<Parts>,
}

type Slot = Arc<(Arc<Mesh>, OnceLock<Arc<Prepared>>)>;

static KEPT: LazyLock<Mutex<Vec<Slot>>> = LazyLock::new(Mutex::default);

fn kept() -> MutexGuard<'static, Vec<Slot>> {
    KEPT.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn prepare_mesh(mesh: &Arc<Mesh>) -> Arc<Prepared> {
    let slot = {
        let mut kept = kept();
        let known = kept.iter().position(|slot| Arc::ptr_eq(&slot.0, mesh));
        let slot = known.map_or_else(|| Arc::new((Arc::clone(mesh), OnceLock::new())), |at| kept.remove(at));
        kept.push(Arc::clone(&slot));
        let extra = kept.len().saturating_sub(MOST_KEPT);
        kept.drain(..extra);
        slot
    };
    Arc::clone(slot.1.get_or_init(|| Arc::new(Prepared::new(Arc::clone(mesh)))))
}

pub(crate) fn forget() {
    kept().clear();
}

pub fn known_mesh(mesh: &Arc<Mesh>) -> Option<Arc<Prepared>> {
    kept().iter().find(|slot| Arc::ptr_eq(&slot.0, mesh)).and_then(|slot| slot.1.get().cloned())
}

impl Prepared {
    fn new(mesh: Arc<Mesh>) -> Self {
        let surface = Surface::new(&mesh);
        let mut first_faces = vec![0_u32; mesh.triangles.len() + 1];
        surface.owners.iter().for_each(|owner| first_faces[*owner as usize + 1] += 1);
        for triangle in 1..first_faces.len() {
            first_faces[triangle] += first_faces[triangle - 1];
        }
        Self { mesh, surface, first_faces, parts: OnceLock::new() }
    }

    pub fn parts(&self) -> &Parts {
        self.parts.get_or_init(|| Parts::new(&self.surface, None))
    }

    pub fn face(&self, triangle: usize, point: [f32; 3]) -> Option<u32> {
        let faces = *self.first_faces.get(triangle)?..*self.first_faces.get(triangle + 1)?;
        let away = |face: &u32| {
            let center = self.surface.centers[*face as usize];
            (0..3).map(|axis| (center[axis] - point[axis]).powi(2)).sum::<f32>()
        };
        faces.min_by(|first, second| away(first).total_cmp(&away(second)))
    }
}

pub struct NumberedPart {
    pub index: usize,
    pub first: usize,
    pub count: usize,
    pub prepared: Arc<Prepared>,
    pub numbers: Vec<u32>,
}

pub fn numbered_parts(object: &Object, count: usize) -> Vec<NumberedPart> {
    let printed = object.parts.iter().enumerate().filter(|(_, part)| part.kind == PartKind::Normal);
    let printed: Vec<(usize, Arc<Prepared>)> = printed.map(|(index, part)| (index, prepare_mesh(&part.mesh))).collect();
    let area = |prepared: &Prepared| prepared.surface.areas.iter().map(|area| f64::from(*area)).sum::<f64>();
    let areas: Vec<f64> = printed.iter().map(|(_, prepared)| area(prepared)).collect();
    let total: f64 = areas.iter().sum::<f64>().max(1e-9);
    let mut first = 1;
    let mut found = Vec::new();
    for ((index, prepared), area) in printed.into_iter().zip(areas) {
        let wanted = ((count as f64 * area / total).round() as usize).max(1);
        let numbers = prepared.parts().numbered(wanted);
        let count = numbers.iter().filter(|number| **number != u32::MAX).max().map_or(0, |most| *most as usize + 1);
        found.push(NumberedPart { index, first, count, prepared, numbers });
        first += count;
    }
    found
}

impl Workspace {
    fn part_of(&self, tab: &str, object: &ObjectId, part: &PartId) -> Option<&Part> {
        let document = self.tabs.iter().find(|open| open.id == tab)?.editor.document();
        document.objects.get(object)?.parts.iter().find(|own| own.id == *part)
    }

    pub fn prepared(&self, tab: &str, object: &ObjectId, part: &PartId) -> Option<Arc<Prepared>> {
        known_mesh(&self.part_of(tab, object, part)?.mesh)
    }

    pub fn prepare_painting(&self, tab: &str, object: &ObjectId, part: &PartId, ready: impl FnOnce(Arc<Prepared>) + Send + 'static) {
        if let Some(part) = self.part_of(tab, object, part) {
            let mesh = Arc::clone(&part.mesh);
            std::thread::spawn(move || {
                let prepared = prepare_mesh(&mesh);
                prepared.parts();
                ready(prepared);
            });
        }
    }
}
