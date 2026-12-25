use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use slicer_editor::Command;
use slicer_model::{ColorId, Document, Machine, Plate, PlateId};

use crate::outline::Outline;
use crate::overlap::{Solid, place};
use crate::pack::{Place, is_separate};
use crate::plate::{Problem, Reader, move_tower, standing_outlines};

const MARGIN: f64 = 1.0;
const BESIDE_PIECES: f64 = 2.0;
const STEP: f64 = 2.0;
const DOUBT: f64 = 1.5;
const SLAB: f64 = 1.0;
const MOST_SLABS: i64 = 2000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Body {
    pub at: [f64; 2],
    pub core: [f64; 2],
    pub over: [f64; 2],
    pub brim: f64,
}

impl Body {
    pub fn outline(&self, at: [f64; 2]) -> Outline {
        Outline::rectangle(self.size()).moved(std::array::from_fn(|axis| at[axis] + self.core[axis] / 2.0))
    }

    fn smaller(&self, by: f64) -> Self {
        Self { over: self.over.map(|over| (over - by).max(0.0)), ..*self }
    }

    pub fn size(&self) -> [f64; 2] {
        std::array::from_fn(|axis| self.core[axis] + 2.0 * self.over[axis])
    }

    pub fn limits(&self, axis: usize, bed: [f64; 2], margin: f64) -> [f64; 2] {
        [self.over[axis] + margin, bed[axis] - self.core[axis] - self.over[axis] - margin]
    }

    fn fits(&self, bed: [f64; 2]) -> bool {
        (0..2).all(|axis| {
            let [low, high] = self.limits(axis, bed, 0.0);
            (low..=high).contains(&self.at[axis])
        })
    }

    fn free_place(&self, bed: [f64; 2], obstacles: &[Outline]) -> Option<[f64; 2]> {
        let choices = |axis: usize| -> Vec<f64> {
            let [low, high] = self.limits(axis, bed, MARGIN);
            if low > high {
                return Vec::new();
            }
            let count = ((high - low) / STEP) as usize;
            let steps = (0..=count).map(|step| low + step as f64 * STEP);
            steps.chain([high, self.at[axis].clamp(low, high)]).collect()
        };
        let [across, along] = [choices(0), choices(1)];
        let mut places: Vec<[f64; 2]> = across.iter().flat_map(|x| along.iter().map(|y| [*x, *y])).collect();
        let distance = |at: &[f64; 2]| (at[0] - self.at[0]).hypot(at[1] - self.at[1]);
        places.sort_by(|first, second| distance(first).total_cmp(&distance(second)));
        let here = Place { at: [0.0; 2], steps: 0 };
        places.into_iter().find(|at| {
            let outline = self.outline(*at);
            obstacles.iter().all(|obstacle| is_separate((obstacle, here), (&outline, here), BESIDE_PIECES))
        })
    }
}

fn covers([low, high]: [[f64; 2]; 2], corners: [[f64; 2]; 3]) -> bool {
    let is_beside = (0..2).any(|axis| {
        let along = corners.map(|corner| corner[axis]);
        along.iter().all(|value| *value <= low[axis]) || along.iter().all(|value| *value >= high[axis])
    });
    let is_past = |side: usize| {
        let (from, to, third) = (corners[side], corners[(side + 1) % 3], corners[(side + 2) % 3]);
        let normal = [from[1] - to[1], to[0] - from[0]];
        let away = |point: [f64; 2]| (point[0] - from[0]) * normal[0] + (point[1] - from[1]) * normal[1];
        let own = away(third);
        let around = [low, [high[0], low[1]], high, [low[0], high[1]]].map(away);
        let is_flat = own.abs() <= 1e-9 * (normal[0].abs() + normal[1].abs());
        let is_far = normal != [0.0; 2];
        is_far && (own <= 0.0 || is_flat) && around.iter().all(|corner| *corner >= 0.0) || is_far && (own >= 0.0 || is_flat) && around.iter().all(|corner| *corner <= 0.0)
    };
    !is_beside && !(0..3).any(is_past)
}

fn touches_a_piece(document: &Document, plate: &Plate, body: &Body) -> bool {
    let low: [f64; 2] = std::array::from_fn(|axis| body.at[axis] - body.over[axis]);
    let high: [f64; 2] = std::array::from_fn(|axis| body.at[axis] + body.core[axis] + body.over[axis]);
    plate.placements.iter().filter(|placement| placement.printable).filter_map(|placement| Solid::new(document, placement)).any(|solid| {
        let is_near = (0..2).all(|axis| solid.low[axis] < high[axis] && solid.high[axis] > low[axis]);
        is_near && solid.triangles().any(|corners| covers([low, high], corners.map(|[x, y, _]| [x, y])))
    })
}

fn most_colors_in_a_layer(document: &Document, plate: &Plate) -> usize {
    let mut layers: BTreeMap<i64, BTreeSet<u8>> = BTreeMap::new();
    let mut add = |low: f64, high: f64, slots: &[u8]| {
        for layer in ((low / SLAB).floor() as i64 - 1)..=((high / SLAB).floor() as i64 + 1).min(MOST_SLABS) {
            layers.entry(layer).or_default().extend(slots);
        }
    };
    let mut seen = HashSet::new();
    for placement in &plate.placements {
        let heights = [2, 5, 8, 11].map(|index| placement.transform.0[index].to_bits());
        if !seen.insert((&placement.object, heights, &placement.color_map)) {
            continue;
        }
        let Some(object) = document.objects.get(&placement.object) else { continue };
        let Some(solid) = Solid::new(document, placement) else { continue };
        let slot = |color: ColorId| placement.color_map.get(&color).map(|slot| slot.0);
        for (index, transform) in &solid.transforms {
            let part = &object.parts[*index];
            let own = part.color.unwrap_or(object.color);
            let height = |corner: u32| part.mesh.vertices.get(corner as usize).map(|vertex| place(transform, *vertex)[2]);
            let whole = part.mesh.vertices.iter().map(|vertex| place(transform, *vertex)[2]).fold([f64::INFINITY, f64::NEG_INFINITY], |[low, high], z| [low.min(z), high.max(z)]);
            if whole[0] <= whole[1] {
                add(whole[0], whole[1], slot(own).as_slice());
            }
            let mut known: HashMap<usize, Vec<u8>> = HashMap::new();
            for (triangle, text) in part.paint.color.painted() {
                let slots = known.entry(part.paint.color.position(triangle)).or_insert_with(|| {
                    let states = slicer_package::paint::states(text).unwrap_or_default();
                    states.into_iter().filter_map(|state| slot(if state == 0 { own } else { ColorId(state) })).collect()
                });
                let Some(corners) = part.mesh.triangles.get(triangle) else { continue };
                let heights: Vec<f64> = corners.iter().filter_map(|corner| height(*corner)).collect();
                if let (Some(low), Some(high)) = (heights.iter().copied().reduce(f64::min), heights.iter().copied().reduce(f64::max)) {
                    add(low, high, slots);
                }
            }
        }
    }
    layers.values().map(BTreeSet::len).max().unwrap_or(0)
}

pub fn settle_tower(document: &Document, machines: &[Machine], plate: &PlateId) -> Result<Option<Command>, Problem> {
    let own = document.plates.iter().find(|own| own.id == *plate).ok_or(Problem::NotOnAPlate)?;
    let reader = Reader { document, plate: own };
    let Some(largest) = reader.tower() else { return Ok(None) };
    let bed = reader.bed(machines).ok_or_else(|| Problem::UnknownBed(plate.clone()))?;
    let is_good = |body: &Body| body.fits(bed) && !touches_a_piece(document, own, body);
    if is_good(&largest) {
        return Ok(None);
    }
    let closer = if reader.has_colors_by_setting() { None } else { reader.tower_for(most_colors_in_a_layer(document, own)) };
    let body = closer.unwrap_or(largest);
    if is_good(&body) {
        return Ok(None);
    }
    let obstacles = standing_outlines(&reader);
    if let Some(at) = largest.free_place(bed, &obstacles).or_else(|| body.free_place(bed, &obstacles)) {
        return Ok(Some(move_tower(document, own, at)));
    }
    if is_good(&body.smaller(DOUBT)) { Ok(None) } else { Err(Problem::NoPlaceForTower(plate.clone())) }
}

#[cfg(test)]
mod tests;
