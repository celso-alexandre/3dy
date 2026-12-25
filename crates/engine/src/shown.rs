use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use slicer_model::{Color, ColorId, Document, ObjectId, PartKind, Plate, SettingValue, SlotIndex, Transform};
use slicer_project::{REPLACED_BY_PIECE, effective, has_colored_changers, referred_slot, roll_places};

const POINTS_BY_PLACE: usize = 240;
const STEEPEST: f64 = 0.3;
const ABOVE_THE_BED: f64 = 0.6;
const FLATTEST: f64 = 0.98;
pub(crate) const ON_THE_BED: f64 = 0.05;
const MIDDLE_OF_THE_WALL: f64 = 0.2;
const SURE_WIDTH: f64 = 0.6;
const OUTER_WALL: &str = "outer_wall_filament_id";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ShownColors {
    pub places: Vec<Option<String>>,
    pub purge: Vec<Vec<Option<f64>>>,
    pub points: Vec<ColorPoint>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Face {
    Side,
    Top,
    Bottom,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ColorPoint {
    pub face: Face,
    pub at: [f64; 3],
    pub place: u8,
    pub area: f64,
    pub is_sure: bool,
}

pub fn written(color: Color) -> String {
    format!("#{:02X}{:02X}{:02X}", color.red, color.green, color.blue)
}

fn apply(Transform(values): &Transform, point: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|axis| values[axis] * point[0] + values[3 + axis] * point[1] + values[6 + axis] * point[2] + values[9 + axis])
}

fn is_mirrored(Transform(values): &Transform) -> bool {
    let [a, b, c, d, e, f, g, h, i] = std::array::from_fn::<f64, 9, _>(|index| values[index]);
    a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g) < 0.0
}

fn has_other_walls(document: &Document, plate: &Plate) -> bool {
    let is_moved = |key: &str, value: &SettingValue| match referred_slot(value) {
        Some(slot) => key == OUTER_WALL || slot > 0,
        None => false,
    };
    let keys = || REPLACED_BY_PIECE.into_iter().take(1).chain([OUTER_WALL]);
    let of_plate = || keys().any(|key| effective(document, &plate.settings.process, key).is_some_and(|value| is_moved(key, value)));
    let objects = plate.placements.iter().filter_map(|placement| document.objects.get(&placement.object));
    let mut own = objects.flat_map(|object| std::iter::once(&object.overrides).chain(object.parts.iter().map(|part| &part.overrides)));
    of_plate() || own.any(|settings| keys().any(|key| settings.get(key).is_some_and(|value| is_moved(key, value))))
}

impl ShownColors {
    pub fn of(document: &Document, plate: &Plate, places: usize, used: &BTreeSet<usize>, has_tool_changes: bool) -> Self {
        let placed = roll_places(document, plate, places);
        let is_used = |slot: &Option<SlotIndex>| slot.is_some_and(|slot| used.contains(&usize::from(slot.0)));
        let placed: Vec<Option<usize>> = placed.into_iter().map(|slot| Some(slot).filter(is_used).flatten().map(|slot| usize::from(slot.0))).collect();
        let palette = &plate.settings.palette;
        let volume = |from: usize, to: usize| plate.settings.purge.volumes.get(from)?.get(to)?.trim().parse().ok();
        let purge = placed.iter().map(|from| placed.iter().map(|to| from.zip(*to).and_then(|(from, to)| if from == to { None } else { volume(from, to) })).collect());
        let is_told_elsewhere = has_tool_changes || plate.settings.purge.into_objects || has_colored_changers(document, plate) || has_other_walls(document, plate);
        Self {
            places: placed.iter().map(|slot| slot.and_then(|slot| palette.get(slot)).map(|slot| written(slot.color))).collect(),
            purge: purge.collect(),
            points: if is_told_elsewhere { Vec::new() } else { points(document, plate, &placed) },
        }
    }
}

fn points(document: &Document, plate: &Plate, placed: &[Option<usize>]) -> Vec<ColorPoint> {
    let mut seen: BTreeSet<(&ObjectId, &BTreeMap<ColorId, SlotIndex>)> = BTreeSet::new();
    let mut found: BTreeMap<(u8, Face), Vec<ColorPoint>> = BTreeMap::new();
    for placement in plate.placements.iter().filter(|placement| placement.printable) {
        let Some(object) = document.objects.get(&placement.object).filter(|_| seen.insert((&placement.object, &placement.color_map))) else { continue };
        let place = |color: ColorId| {
            let slot = usize::from(placement.color_map.get(&color)?.0);
            u8::try_from(placed.iter().position(|known| *known == Some(slot))?).ok()
        };
        let parts = || object.parts.iter().filter(|part| part.kind == PartKind::Normal);
        let is_alone = parts().count() == 1;
        for part in parts() {
            let own = part.color.unwrap_or(object.color);
            let turn = if is_mirrored(&placement.transform) == is_mirrored(&part.transform) { 1.0 } else { -1.0 };
            let corners: Vec<[f64; 3]> =
                part.mesh.vertices.iter().map(|vertex| apply(&placement.transform, apply(&part.transform, vertex.map(f64::from)))).collect();
            for (index, triangle) in part.mesh.triangles.iter().enumerate() {
                let [Some(a), Some(b), Some(c)] = triangle.map(|corner| corners.get(corner as usize).copied()) else { continue };
                let at: [f64; 3] = std::array::from_fn(|axis| (a[axis] + b[axis] + c[axis]) / 3.0);
                let sides = [b, c].map(|other| -> [f64; 3] { std::array::from_fn(|axis| other[axis] - a[axis]) });
                let [first, second] = sides;
                let normal = [first[1] * second[2] - first[2] * second[1], first[2] * second[0] - first[0] * second[2], first[0] * second[1] - first[1] * second[0]];
                let length = normal.iter().map(|part| part * part).sum::<f64>().sqrt();
                let slope = if length > 0.0 { turn * normal[2] / length } else { continue };
                let face = match slope {
                    _ if slope.abs() <= STEEPEST && at[2] >= ABOVE_THE_BED => Face::Side,
                    _ if slope >= FLATTEST && at[2] > ON_THE_BED => Face::Top,
                    _ if slope <= -FLATTEST && at[2].abs() <= ON_THE_BED => Face::Bottom,
                    _ => continue,
                };
                let inside = if face == Face::Side { turn * MIDDLE_OF_THE_WALL / length } else { 0.0 };
                let at = [at[0] - normal[0] * inside, at[1] - normal[1] * inside, at[2]];
                let color = match Some(part.paint.color.get(index)).filter(|text| !text.is_empty()) {
                    None => own,
                    Some(text) => match slicer_package::paint::states(text).ok().map(|states| states.into_iter().collect::<Vec<_>>()).as_deref() {
                        Some([] | [0]) => own,
                        Some([state]) => ColorId(*state),
                        _ => continue,
                    },
                };
                let Some(place) = place(color) else { continue };
                let distance = |from: [f64; 3], to: [f64; 3]| (0..3).map(|axis| (from[axis] - to[axis]).powi(2)).sum::<f64>().sqrt();
                let around = distance(a, b) + distance(b, c) + distance(c, a);
                let known = found.entry((place, face)).or_default();
                known.push(ColorPoint { face, at, place, area: length / 2.0, is_sure: is_alone && length / around >= SURE_WIDTH });
                if known.len() >= 64 * POINTS_BY_PLACE {
                    keep_largest(known);
                }
            }
        }
    }
    found.values_mut().for_each(keep_largest);
    let mut all: Vec<ColorPoint> = found.into_values().flatten().collect();
    all.sort_by(|first, second| first.at[2].total_cmp(&second.at[2]));
    all
}

fn keep_largest(points: &mut Vec<ColorPoint>) {
    points.sort_by(|first, second| second.area.total_cmp(&first.area));
    points.truncate(POINTS_BY_PLACE);
}
