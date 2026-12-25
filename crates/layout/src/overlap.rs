use std::collections::HashMap;

use slicer_editor::Command;
use slicer_model::{Document, Machine, Object, PartKind, Placement, PlacementId, PlateId, Transform};

use crate::outline::{CIRCLE, Outline, Outlines, linear, multiply};
use crate::pack::{Place, is_separate};
use crate::plate::{Problem, Reader, RoomProblem, arrange_plate};

type Point = [f64; 3];

const LEAST_CELL: f64 = 1.0;
const MOST_CELLS: f64 = 60.0;
const MOST_TESTS: usize = 40_000_000;
const MOST_ENTRIES: usize = 20_000_000;
const GAP: f64 = 2.0;
const SKIN: f64 = 0.05;
const SAMPLES: usize = 12;
const STEP: f64 = 1.0;
const HERE: Place = Place { at: [0.0; 2], steps: 0 };

fn minus(a: Point, b: Point) -> Point {
    std::array::from_fn(|axis| a[axis] - b[axis])
}

fn cross(a: Point, b: Point) -> Point {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn dot(a: Point, b: Point) -> f64 {
    (0..3).map(|axis| a[axis] * b[axis]).sum()
}

fn crosses(from: Point, to: Point, [a, b, c]: [Point; 3]) -> bool {
    const EDGE: f64 = 1e-9;
    let (along, first, second) = (minus(to, from), minus(b, a), minus(c, a));
    let h = cross(along, second);
    let size = dot(first, h);
    if size.abs() < 1e-12 {
        return false;
    }
    let away = minus(from, a);
    let u = dot(away, h) / size;
    let q = cross(away, first);
    let v = dot(along, q) / size;
    let depth = dot(second, q) / size;
    u > EDGE && v > EDGE && u + v < 1.0 - EDGE && depth > EDGE && depth < 1.0 - EDGE
}

fn cut_each_other(a: [Point; 3], b: [Point; 3]) -> bool {
    (0..3).any(|side| crosses(a[side], a[(side + 1) % 3], b) || crosses(b[side], b[(side + 1) % 3], a))
}

pub(crate) struct Solid<'a> {
    object: &'a Object,
    pub(crate) transforms: Vec<(usize, [f64; 12])>,
    pub(crate) low: Point,
    pub(crate) high: Point,
}

impl<'a> Solid<'a> {
    pub(crate) fn new(document: &'a Document, placement: &Placement) -> Option<Self> {
        let object = document.objects.get(&placement.object)?;
        let whole = linear(&placement.transform);
        let mut solid = Self { object, transforms: Vec::new(), low: [f64::INFINITY; 3], high: [f64::NEG_INFINITY; 3] };
        for (index, part) in object.parts.iter().enumerate().filter(|(_, part)| part.kind == PartKind::Normal) {
            let shape = multiply(&linear(&part.transform), &whole);
            let by = &part.transform.0[9..];
            let moved: [f64; 12] = std::array::from_fn(|index| match index {
                0..9 => shape[index],
                _ => (0..3).map(|row| by[row] * whole[row * 3 + index - 9]).sum::<f64>() + placement.transform.0[index],
            });
            for vertex in &part.mesh.vertices {
                let point = place(&moved, *vertex);
                (0..3).for_each(|axis| (solid.low[axis], solid.high[axis]) = (solid.low[axis].min(point[axis]), solid.high[axis].max(point[axis])));
            }
            solid.transforms.push((index, moved));
        }
        (!solid.transforms.is_empty() && solid.low.iter().chain(&solid.high).all(|value| value.is_finite())).then_some(solid)
    }

    pub(crate) fn triangles(&self) -> impl Iterator<Item = [Point; 3]> + '_ {
        self.transforms.iter().flat_map(|(part, transform)| {
            let mesh = &self.object.parts[*part].mesh;
            mesh.triangles.iter().filter_map(move |corners| {
                let [a, b, c] = corners.map(|corner| mesh.vertices.get(corner as usize).map(|vertex| place(transform, *vertex)));
                Some([a?, b?, c?])
            })
        })
    }

    fn holds(&self, point: Point) -> bool {
        let mut count = 0;
        for [a, b, c] in self.triangles() {
            let side = |from: Point, to: Point| (to[0] - from[0]) * (point[1] - from[1]) - (to[1] - from[1]) * (point[0] - from[0]);
            let sides = [side(a, b), side(b, c), side(c, a)];
            let area: f64 = sides.iter().sum();
            if area == 0.0 || !(sides.iter().all(|side| *side > 0.0) || sides.iter().all(|side| *side < 0.0)) {
                continue;
            }
            let height = (sides[1] * a[2] + sides[2] * b[2] + sides[0] * c[2]) / area;
            count += usize::from(height > point[2]);
        }
        count % 2 == 1
    }
}

pub(crate) fn place(transform: &[f64; 12], vertex: [f32; 3]) -> Point {
    let [x, y, z] = vertex.map(f64::from);
    std::array::from_fn(|axis| x * transform[axis] + y * transform[3 + axis] + z * transform[6 + axis] + transform[9 + axis])
}

fn is_crossed(first: &Solid, second: &Solid) -> bool {
    let low: Point = std::array::from_fn(|axis| first.low[axis].max(second.low[axis]));
    let high: Point = std::array::from_fn(|axis| first.high[axis].min(second.high[axis]));
    if (0..3).any(|axis| high[axis] - low[axis] <= 1e-6) {
        return false;
    }
    let size = (0..3).map(|axis| high[axis] - low[axis]).fold(0.0, f64::max);
    let mut cell = (size / MOST_CELLS).max(LEAST_CELL);
    let is_near = |triangle: &[Point; 3]| (0..3).all(|axis| triangle.iter().any(|corner| corner[axis] >= low[axis]) && triangle.iter().any(|corner| corner[axis] <= high[axis]));
    let cells_of = |triangle: &[Point; 3], cell: f64| -> [[i32; 2]; 3] {
        std::array::from_fn(|axis| {
            let ends = triangle.iter().fold([f64::INFINITY, f64::NEG_INFINITY], |[least, most], corner| [least.min(corner[axis]), most.max(corner[axis])]);
            [ends[0].max(low[axis]), ends[1].min(high[axis])].map(|value| ((value - low[axis]) / cell) as i32)
        })
    };
    let own: Vec<[Point; 3]> = first.triangles().filter(is_near).collect();
    let entries = |cell: f64| own.iter().map(|triangle| cells_of(triangle, cell).iter().map(|[from, to]| (to - from + 1).max(0) as usize).product::<usize>()).sum::<usize>();
    while cell < size && entries(cell) > MOST_ENTRIES {
        cell *= 1.5;
    }
    let cells = |triangle: &[Point; 3]| cells_of(triangle, cell);
    let mut known: HashMap<[i32; 3], Vec<u32>> = HashMap::new();
    for (index, triangle) in own.iter().enumerate() {
        let [across, along, up] = cells(triangle);
        for (x, y, z) in (across[0]..=across[1]).flat_map(|x| (along[0]..=along[1]).flat_map(move |y| (up[0]..=up[1]).map(move |z| (x, y, z)))) {
            known.entry([x, y, z]).or_default().push(index as u32);
        }
    }
    let mut tests = 0;
    for triangle in second.triangles().filter(is_near) {
        let [across, along, up] = cells(&triangle);
        for (x, y, z) in (across[0]..=across[1]).flat_map(|x| (along[0]..=along[1]).flat_map(move |y| (up[0]..=up[1]).map(move |z| (x, y, z)))) {
            let near = known.get(&[x, y, z]).map_or(&[][..], Vec::as_slice);
            if near.iter().any(|other| cut_each_other(own[*other as usize], triangle)) {
                return true;
            }
            tests += near.len();
            if tests > MOST_TESTS {
                return false;
            }
        }
    }
    is_buried(first, second, &is_near) || is_buried(second, first, &is_near)
}

fn is_buried(inner: &Solid, outer: &Solid, is_near: &impl Fn(&[Point; 3]) -> bool) -> bool {
    let near: Vec<[Point; 3]> = inner.triangles().filter(is_near).collect();
    let step = (near.len() / SAMPLES).max(1);
    near.iter().step_by(step).any(|[a, b, c]| {
        let normal = cross(minus(*b, *a), minus(*c, *a));
        let size = dot(normal, normal).sqrt();
        let middle: Point = std::array::from_fn(|axis| a[axis] * 0.41 + b[axis] * 0.33 + c[axis] * 0.26 - normal[axis] / size * SKIN);
        size > 1e-9 && inner.holds(middle) && outer.holds(middle)
    })
}

pub(crate) fn standing(document: &Document, placement: &Placement, at: &Transform) -> Option<Outline> {
    let object = document.objects.get(&placement.object)?;
    Some(Outlines.object(object, &linear(at))?.outline.moved([at.0[9], at.0[10]]))
}

pub fn overlapping(document: &Document, plate: &PlateId) -> Vec<[PlacementId; 2]> {
    let Some(plate) = document.plates.iter().find(|own| own.id == *plate) else { return Vec::new() };
    let outlines: Vec<Option<Outline>> = plate.placements.iter().map(|placement| standing(document, placement, &placement.transform)).collect();
    let mut solids: Vec<Option<Option<Solid>>> = plate.placements.iter().map(|_| None).collect();
    let mut found = Vec::new();
    for (first, second) in (0..outlines.len()).flat_map(|first| (first + 1..outlines.len()).map(move |second| (first, second))) {
        let (Some(one), Some(other)) = (&outlines[first], &outlines[second]) else { continue };
        if is_separate((one, HERE), (other, HERE), 0.0) {
            continue;
        }
        for index in [first, second] {
            solids[index].get_or_insert_with(|| Solid::new(document, &plate.placements[index]));
        }
        if let (Some(Some(one)), Some(Some(other))) = (&solids[first], &solids[second])
            && is_crossed(one, other)
        {
            found.push([first, second].map(|index| plate.placements[index].id.clone()));
        }
    }
    found
}

fn nearest_free(bed: [f64; 2], own: &Outline, others: &[Outline]) -> Option<[f64; 2]> {
    let is_free = |by: [f64; 2]| {
        let moved = own.moved(by);
        let is_inside = -moved.left() >= GAP && -moved.front() >= GAP && moved.right() <= bed[0] - GAP && moved.back() <= bed[1] - GAP;
        is_inside && others.iter().all(|other| is_separate((other, HERE), (&moved, HERE), GAP))
    };
    let rings = (1..=(bed[0].hypot(bed[1]) / STEP) as usize).map(|ring| ring as f64 * STEP);
    let around = rings.flat_map(|away| {
        let each = if away < 24.0 { 2 } else { 1 };
        (0..CIRCLE.len()).step_by(each).map(move |index| CIRCLE[index].map(|side| side * away))
    });
    std::iter::once([0.0; 2]).chain(around).find(|by| is_free(*by))
}

pub fn pull_apart(document: &Document, machines: &[Machine], plate: &PlateId, moved: Option<&PlacementId>) -> Result<Vec<Command>, RoomProblem> {
    let pairs = overlapping(document, plate);
    if pairs.is_empty() {
        return Ok(Vec::new());
    }
    let own = document.plates.iter().find(|own| own.id == *plate).ok_or(Problem::NotOnAPlate)?;
    let reader = Reader { document, plate: own };
    let bed = reader.bed(machines).ok_or_else(|| Problem::UnknownBed(plate.clone()))?;
    let outline = |id: &PlacementId| own.placements.iter().find(|placement| placement.id == *id).and_then(|placement| standing(document, placement, &placement.transform));
    let mut left = pairs;
    let mut leaving: Vec<PlacementId> = Vec::new();
    while let Some(pair) = left.first() {
        let times = |id: &PlacementId| left.iter().filter(|pair| pair.contains(id)).count();
        let size = |id: &PlacementId| outline(id).map_or(0.0, |outline| outline.area());
        let chosen = moved.filter(|moved| pair.contains(moved)).unwrap_or_else(|| {
            let [first, second] = pair;
            let is_second = times(second).cmp(&times(first)).then(size(first).total_cmp(&size(second))).is_ge();
            if is_second { second } else { first }
        });
        let chosen = chosen.clone();
        left.retain(|pair| !pair.contains(&chosen));
        leaving.push(chosen);
    }
    let mut taken: Vec<Outline> = own.placements.iter().filter(|placement| !leaving.contains(&placement.id)).filter_map(|placement| standing(document, placement, &placement.transform)).collect();
    taken.extend(reader.excluded());
    taken.extend(reader.tower().map(|tower| tower.outline(tower.at)));
    let mut transforms = Vec::new();
    for id in &leaving {
        let (Some(outline), Some(placement)) = (outline(id), own.placements.iter().find(|placement| placement.id == *id)) else { continue };
        let Some(by) = nearest_free(bed, &outline, &taken) else { return arrange_plate(document, machines, plate, 0.0) };
        taken.push(outline.moved(by));
        let mut transform = placement.transform.clone();
        (0..2).for_each(|axis| transform.0[9 + axis] += by[axis]);
        transforms.push((id.clone().into(), transform));
    }
    Ok(vec![Command::SetTransforms { transforms }])
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use slicer_editor::{Batch, Editor, Origin};
    use slicer_model::{ColorId, Mesh, ObjectId, Part, PartId, PartPaint, Plate, PlateSettings, Settings};

    pub(crate) fn block([x, y, z]: [f32; 3], at: [f32; 3]) -> Mesh {
        let corner = |index: usize| [at[0] + if index & 1 > 0 { x } else { 0.0 }, at[1] + if index & 2 > 0 { y } else { 0.0 }, at[2] + if index & 4 > 0 { z } else { 0.0 }];
        let triangles = vec![[0, 2, 1], [1, 2, 3], [4, 5, 6], [5, 7, 6], [0, 1, 4], [1, 5, 4], [2, 6, 3], [3, 6, 7], [0, 4, 2], [2, 4, 6], [1, 3, 5], [3, 7, 5]];
        Mesh { vertices: (0..8).map(corner).collect(), triangles }
    }

    fn frame() -> Vec<Mesh> {
        vec![block([60.0, 5.0, 5.0], [0.0; 3]), block([60.0, 5.0, 5.0], [0.0, 55.0, 0.0]), block([5.0, 60.0, 5.0], [0.0; 3]), block([5.0, 60.0, 5.0], [55.0, 0.0, 0.0])]
    }

    pub(crate) fn plate_with(pieces: Vec<(Vec<Mesh>, [f64; 2])>) -> Document {
        let used = || slicer_model::ProfileUse { profile: slicer_model::ProfileId("p".to_owned()), changes: Settings::new() };
        let purge = slicer_model::Purge { multiplier: "1".to_owned(), volumes: vec![vec!["0".to_owned()]], into_infill: false, into_objects: false, into_support: false };
        let color = slicer_model::PaletteSlot { color: slicer_model::Color { red: 9, green: 9, blue: 9, alpha: 255 }, name: String::new(), feeder_place: None, filament: used() };
        let settings = PlateSettings { printer: used(), process: used(), plate_type: String::new(), palette: vec![color], purge };
        let mut document = Document {
            id: slicer_model::DocumentId("d".to_owned()),
            objects: BTreeMap::new(),
            profiles: BTreeMap::new(),
            plates: Vec::new(),
            unplaced: Vec::new(),
            detached: Vec::new(),
            shelf: Vec::new(),
            units: BTreeMap::new(),
        };
        let mut placements = Vec::new();
        for (index, (meshes, [x, y])) in pieces.into_iter().enumerate() {
            let part = |(at, mesh): (usize, Mesh)| Part {
                id: PartId(format!("t{index}-{at}")),
                name: String::new(),
                kind: PartKind::Normal,
                mesh: Arc::new(mesh),
                paint: Arc::new(PartPaint::default()),
                transform: Transform::IDENTITY,
                color: None,
                overrides: Settings::new(),
                source: None,
            };
            let id = ObjectId(format!("o{index}"));
            let object = Object { id: id.clone(), name: String::new(), parts: meshes.into_iter().enumerate().map(part).collect(), color: ColorId(1), overrides: Settings::new(), reserved_colors: Default::default(), source: None };
            document.objects.insert(id.clone(), object);
            let one = std::num::NonZeroU32::MIN;
            let unit = slicer_model::UnitId(format!("u{index}"));
            document.units.insert(unit.clone(), slicer_model::Unit { id: unit, members: vec![slicer_model::UnitMember { object: id.clone(), quantity: one }], count: 1, full: None, loose: Default::default(), full_plates: Default::default() });
            let mut transform = Transform::IDENTITY;
            (transform.0[9], transform.0[10]) = (x, y);
            placements.push(Placement { id: PlacementId(format!("s{index}")), object: id, transform, printable: true, color_map: BTreeMap::from([(ColorId(1), slicer_model::SlotIndex(0))]) });
        }
        document.plates.push(Plate { id: PlateId("p".to_owned()), label: String::new(), machine: None, settings, reserved_slots: Default::default(), copied_from: Vec::new(), accepted: Vec::new(), placements });
        document
    }

    fn pairs(document: &Document) -> usize {
        overlapping(document, &document.plates[0].id).len()
    }

    #[test]
    fn a_piece_inside_a_frame_is_fine_and_through_it_is_not() {
        let small = || vec![block([20.0, 20.0, 30.0], [0.0; 3])];
        assert_eq!(pairs(&plate_with(vec![(frame(), [40.0, 40.0]), (small(), [60.0, 60.0])])), 0);
        assert_eq!(pairs(&plate_with(vec![(frame(), [40.0, 40.0]), (small(), [82.0, 60.0])])), 1);
        assert_eq!(pairs(&plate_with(vec![(small(), [40.0, 40.0]), (small(), [60.0, 40.0])])), 0);
        assert_eq!(pairs(&plate_with(vec![(small(), [40.0, 40.0]), (small(), [40.0, 40.0])])), 1);
        let inner = vec![block([4.0, 4.0, 4.0], [8.0, 8.0, 8.0])];
        assert_eq!(pairs(&plate_with(vec![(small(), [40.0, 40.0]), (inner, [40.0, 40.0])])), 1);
    }

    #[test]
    fn many_long_slanted_triangles_need_little_memory_and_are_still_compared() {
        let mut slanted = block([60.0, 60.0, 60.0], [0.0; 3]);
        slanted.triangles.extend(std::iter::repeat_n([0, 3, 7], 3000));
        let pole = || vec![block([4.0, 4.0, 60.0], [0.0; 3])];
        let start = std::time::Instant::now();
        assert_eq!(pairs(&plate_with(vec![(vec![slanted.clone()], [40.0, 40.0]), (pole(), [98.0, 60.0])])), 1);
        assert_eq!(pairs(&plate_with(vec![(vec![slanted], [40.0, 40.0]), (pole(), [100.5, 60.0])])), 0);
        assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
    }

    #[test]
    fn the_moved_piece_goes_to_the_nearest_free_place_and_the_rest_stays() {
        let small = || vec![block([20.0, 20.0, 30.0], [0.0; 3])];
        let document = plate_with(vec![(small(), [100.0, 100.0]), (small(), [112.0, 101.0]), (small(), [160.0, 100.0]), (small(), [10.0, 10.0])]);
        let moved = document.plates[0].placements[1].id.clone();
        let commands = pull_apart(&document, &[], &document.plates[0].id, Some(&moved)).expect("room");
        let mut editor = Editor::new(document.clone());
        editor.run(Batch::new(Origin::Person, "apart", commands)).expect("moved");
        let after = editor.document();
        assert_eq!(pairs(after), 0);
        for (index, (before, after)) in document.plates[0].placements.iter().zip(&after.plates[0].placements).enumerate() {
            let by = (0..2).map(|axis| (after.transform.0[9 + axis] - before.transform.0[9 + axis]).powi(2)).sum::<f64>().sqrt();
            assert!(if index == 1 { by > 9.0 && by < 14.0 } else { by == 0.0 }, "{index} {by}");
        }
        assert_eq!(pull_apart(after, &[], &after.plates[0].id, None).expect("nothing to do"), Vec::new());
    }

    #[test]
    fn a_heap_is_pulled_apart_or_refused() {
        let heap = |side: f32, count: usize| plate_with((0..count).map(|index| (vec![block([side, side, 5.0], [0.0; 3])], [90.0 + index as f64, 90.0])).collect());
        let document = heap(30.0, 9);
        assert!(pairs(&document) > 8 && pairs(&heap(20.0, 1)) == 0);
        let mut editor = Editor::new(document.clone());
        editor.run(Batch::new(Origin::Person, "apart", pull_apart(&document, &[], &document.plates[0].id, None).expect("room"))).expect("moved");
        assert_eq!(pairs(editor.document()), 0);
        let crowded = heap(140.0, 3);
        let refused = pull_apart(&crowded, &[], &crowded.plates[0].id, None);
        assert!(refused.is_err(), "{refused:?} {:?}", overlapping(&crowded, &crowded.plates[0].id));
    }
}
