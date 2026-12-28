use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use glam::{DAffine3, DVec3};
use slicer_editor::effective;
use slicer_model::{
    Color, ColorId, Document, Machine, Mesh, Object, ObjectId, Part, PartPaint, PartKind, Placement, PlacementId, Plate, PlateId,
    SettingValue, SlotIndex, Transform,
};

use crate::arrange::Footprint;
use crate::camera::Bounds;
use crate::Rgb;
use crate::geometry::{Geometry, build_all};

pub fn affine(transform: &Transform) -> DAffine3 {
    DAffine3::from_cols_slice(&transform.0)
}

pub fn rgb(color: Color) -> Rgb {
    [color.red, color.green, color.blue]
}

pub fn first(value: &SettingValue) -> &str {
    match value {
        SettingValue::One(value) => value,
        SettingValue::Many(values) => values.first().map_or("", String::as_str),
    }
}

#[derive(Clone)]
pub struct Colors(pub Arc<Vec<u32>>);

impl PartialEq for Colors {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}

#[derive(Clone)]
pub struct Shape {
    mesh: Arc<Mesh>,
    paint: Arc<PartPaint>,
    base: u8,
    pub geometry: Arc<Geometry>,
    pub colors: Colors,
}

#[derive(Clone, Default)]
pub struct Shapes {
    geometries: Vec<(Arc<Mesh>, Arc<Geometry>)>,
    shapes: Vec<Shape>,
}

fn base_color(object: &Object, part: &Part) -> u8 {
    part.color.filter(|color| color.0 != 0).unwrap_or(object.color).0
}

fn printed_parts(document: &Document) -> impl Iterator<Item = (&Object, &Part)> {
    let parts = document.objects.values().flat_map(|object| object.parts.iter().map(move |part| (object, part)));
    parts.filter(|(_, part)| part.kind == PartKind::Normal)
}

impl Shapes {
    pub fn new_triangles(&self, document: &Document) -> usize {
        let is_new = |(object, part): &(&Object, &Part)| {
            let base = base_color(object, part);
            !self.shapes.iter().any(|shape| Arc::ptr_eq(&shape.mesh, &part.mesh) && Arc::ptr_eq(&shape.paint, &part.paint) && shape.base == base)
        };
        printed_parts(document).filter(is_new).map(|(_, part)| part.mesh.triangles.len()).sum()
    }

    pub fn update(&mut self, document: &Document) {
        let mut missing: Vec<(Arc<Mesh>, Arc<PartPaint>)> = Vec::new();
        let mut waiting = Vec::new();
        let mut kept = Vec::new();
        for (object, part) in printed_parts(document) {
            let base = base_color(object, part);
            let same = |shape: &&Shape| Arc::ptr_eq(&shape.mesh, &part.mesh) && Arc::ptr_eq(&shape.paint, &part.paint) && shape.base == base;
            if kept.iter().any(|shape| same(&shape)) {
                continue;
            }
            if let Some(shape) = self.shapes.iter().find(same) {
                kept.push(shape.clone());
                continue;
            }
            let known = self.geometries.iter().filter(|(mesh, _)| Arc::ptr_eq(mesh, &part.mesh));
            let shape = known.filter_map(|(mesh, geometry)| Self::shape(mesh, part, base, geometry)).next();
            match shape {
                Some(shape) => kept.push(shape),
                None => {
                    if !missing.iter().any(|(mesh, paint)| Arc::ptr_eq(mesh, &part.mesh) && Arc::ptr_eq(paint, &part.paint)) {
                        missing.push((Arc::clone(&part.mesh), Arc::clone(&part.paint)));
                    }
                    waiting.push((part, base));
                }
            }
        }
        self.geometries.extend(build_all(missing));
        for (part, base) in waiting {
            let known = self.geometries.iter().rev().filter(|(mesh, _)| Arc::ptr_eq(mesh, &part.mesh));
            kept.extend(known.filter_map(|(mesh, geometry)| Self::shape(mesh, part, base, geometry)).next());
        }
        self.shapes = kept;
        let recent = self.geometries.len().saturating_sub(4);
        let shapes = &self.shapes;
        let mut position = 0;
        self.geometries.retain(|(_, geometry)| {
            position += 1;
            position > recent || shapes.iter().any(|shape| Arc::ptr_eq(&shape.geometry, geometry))
        });
    }

    fn shape(mesh: &Arc<Mesh>, part: &Part, base: u8, geometry: &Arc<Geometry>) -> Option<Shape> {
        let colors = geometry.colors(mesh, &part.paint.color, base)?;
        let (mesh, paint) = (Arc::clone(mesh), Arc::clone(&part.paint));
        Some(Shape { mesh, paint, base, geometry: Arc::clone(geometry), colors: Colors(Arc::new(colors)) })
    }

    fn find(&self, object: &Object, part: &Part) -> Option<&Shape> {
        let base = base_color(object, part);
        self.shapes
            .iter()
            .find(|shape| Arc::ptr_eq(&shape.mesh, &part.mesh) && Arc::ptr_eq(&shape.paint, &part.paint) && shape.base == base)
    }

    pub fn geometries(&self) -> Vec<Arc<Geometry>> {
        let mut unique: Vec<Arc<Geometry>> = Vec::new();
        for shape in &self.shapes {
            if !unique.iter().any(|known| Arc::ptr_eq(known, &shape.geometry)) {
                unique.push(Arc::clone(&shape.geometry));
            }
        }
        unique
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Roll {
    pub color: Rgb,
    pub kind: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub label: String,
    pub slot: Option<usize>,
    pub exists: bool,
}

pub struct Piece {
    pub item: usize,
    pub object: ObjectId,
    pub part: usize,
    pub shape: Shape,
    pub transform: DAffine3,
    pub slots: Vec<Option<u8>>,
}

impl Piece {
    pub fn bounds(&self) -> Bounds {
        self.shape.geometry.placed_bounds(&self.transform)
    }
    pub fn slot(&self, region: u32) -> Option<usize> {
        let color = *self.shape.colors.0.get(region as usize)?;
        self.slots.get(color as usize).copied().flatten().map(usize::from)
    }
    pub fn regions_of(&self, slot: usize) -> Vec<bool> {
        self.shape.colors.0.iter().map(|color| self.slots.get(*color as usize).copied().flatten() == Some(slot as u8)).collect()
    }
}

#[derive(Debug, PartialEq)]
pub enum Fit {
    Yes,
    MissingPlaces(usize),
    TooBig(f64),
}

pub struct PlateView {
    pub id: PlateId,
    pub label: String,
    pub machine: Option<usize>,
    pub model: String,
    pub nozzle: String,
    pub bed: [f64; 3],
    pub rolls: Vec<Roll>,
    pub places: Vec<Place>,
    pub used: BTreeSet<usize>,
    pub items: Vec<PlacementId>,
    pub reserved: Vec<Footprint>,
    pub pieces: Vec<Piece>,
}

fn color_slots(placement: &Placement) -> Vec<Option<u8>> {
    let mut slots = vec![None; 128];
    for (ColorId(color), SlotIndex(slot)) in &placement.color_map {
        if let Some(entry) = slots.get_mut(usize::from(*color)) {
            *entry = Some(*slot);
        }
    }
    slots
}

fn file_bed(document: &Document, plate: &Plate) -> [f64; 3] {
    let printer = &plate.settings.printer;
    let height = effective(&document.profiles, printer, "printable_height").and_then(|value| first(value).parse().ok());
    let points = effective(&document.profiles, printer, "printable_area").map(corners).unwrap_or_default();
    let size = |axis: usize| {
        let values = || points.iter().map(|point| point[axis]);
        values().fold(f64::MIN, f64::max) - values().fold(f64::MAX, f64::min)
    };
    let usable = |value: f64| value.is_finite() && (10.0..=2_000.0).contains(&value);
    let sides = if points.len() >= 3 && usable(size(0)) && usable(size(1)) { [size(0), size(1)] } else { [256.0, 256.0] };
    [sides[0], sides[1], height.filter(|height| usable(*height)).unwrap_or(256.0)]
}

fn corners(value: &SettingValue) -> Vec<[f64; 2]> {
    let texts: Vec<&str> = match value {
        SettingValue::Many(corners) => corners.iter().map(String::as_str).collect(),
        SettingValue::One(text) => text.split(',').collect(),
    };
    let point = |text: &str| text.trim().split_once('x').and_then(|(x, y)| Some([x.parse().ok()?, y.parse().ok()?]));
    texts.into_iter().filter_map(point).filter(|point: &[f64; 2]| point.iter().all(|value| value.is_finite())).collect()
}

fn reserved(document: &Document, plate: &Plate, colors: usize) -> Vec<Footprint> {
    let printer = effective(&document.profiles, &plate.settings.printer, "bed_exclude_area").map(corners).unwrap_or_default();
    let low = |axis: usize| printer.iter().map(|corner| corner[axis]).fold(f64::MAX, f64::min);
    let high = |axis: usize| printer.iter().map(|corner| corner[axis]).fold(f64::MIN, f64::max);
    let mut reserved = Vec::new();
    if printer.len() >= 3 && low(0) < high(0) && low(1) < high(1) {
        reserved.push(Footprint { low: [low(0), low(1)], high: [high(0), high(1)] });
    }
    let process = |key: &str| effective(&document.profiles, &plate.settings.process, key).map(first);
    let number = |key: &str| process(key)?.parse::<f64>().ok().filter(|value| value.is_finite());
    let has_tower = colors > 1 && process("enable_prime_tower").is_some_and(|value| value == "1" || value == "true");
    if let (true, Some(x), Some(y), Some(width)) = (has_tower, number("wipe_tower_x"), number("wipe_tower_y"), number("prime_tower_width")) {
        reserved.push(Footprint { low: [x, y], high: [x + width, y + width] });
    }
    reserved
}

pub fn suggest_machine(machines: &[Machine], model: &str, nozzle: &str, colors: usize) -> Option<usize> {
    let same = |machine: &&(usize, &Machine)| machine.1.printer_model.eq_ignore_ascii_case(model) && machine.1.has_nozzle(nozzle);
    let candidates: Vec<(usize, &Machine)> = machines.iter().enumerate().collect();
    let fitting = candidates.iter().filter(same).find(|(_, machine)| machine.places.len() >= colors);
    fitting.or_else(|| candidates.iter().filter(same).last()).map(|(position, _)| *position)
}

pub fn assign_places(names: Option<&[String]>, chosen: &[Option<u8>], used: &BTreeSet<usize>, unnamed: impl Fn(usize) -> String) -> Vec<Place> {
    let Some(names) = names else {
        return (0..chosen.len()).map(|slot| Place { label: unnamed(slot), slot: Some(slot), exists: true }).collect();
    };
    let slots: Vec<Option<usize>> = slicer_project::places(chosen, used, names.len()).into_iter().map(|slot| slot.map(|slot| usize::from(slot.0))).collect();
    let outside = used.iter().copied().filter(|slot| *slot < chosen.len() && !slots.contains(&Some(*slot)));
    let outside: Vec<Place> = outside.map(|slot| Place { label: String::new(), slot: Some(slot), exists: false }).collect();
    let inside = names.iter().zip(slots).map(|(name, slot)| Place { label: name.clone(), slot, exists: true });
    inside.chain(outside).collect()
}

impl PlateView {
    pub fn new(document: &Document, plate: &Plate, shapes: &Shapes, machines: &[Machine], unnamed: impl Fn(usize) -> String) -> Self {
        let palette = &plate.settings.palette;
        let kind = |slot: &slicer_model::PaletteSlot| {
            let kind = effective(&document.profiles, &slot.filament, "filament_type").map(|value| first(value).to_owned());
            kind.filter(|kind| !kind.is_empty()).unwrap_or_else(|| "PLA".to_owned())
        };
        let rolls: Vec<Roll> = palette.iter().map(|slot| Roll { color: rgb(slot.color), kind: kind(slot) }).collect();
        let mut pieces = Vec::new();
        let mut used = BTreeSet::new();
        for (item, placement) in plate.placements.iter().enumerate() {
            let Some(object) = document.objects.get(&placement.object) else { continue };
            let slots = color_slots(placement);
            for (part, shape) in object.parts.iter().enumerate().filter_map(|(at, part)| Some((at, shapes.find(object, part)?))) {
                if shape.geometry.is_empty() {
                    continue;
                }
                let own: BTreeSet<u32> = shape.colors.0.iter().copied().collect();
                used.extend(own.iter().filter_map(|color| slots.get(*color as usize).copied().flatten()).map(usize::from));
                pieces.push(Piece {
                    item,
                    object: object.id.clone(),
                    part,
                    shape: shape.clone(),
                    transform: affine(&placement.transform) * affine(&object.parts[part].transform),
                    slots: slots.clone(),
                });
            }
        }
        used.retain(|slot| *slot < rolls.len());
        let model = effective(&document.profiles, &plate.settings.printer, "printer_model").map_or("", first).to_owned();
        let nozzle = effective(&document.profiles, &plate.settings.printer, "nozzle_diameter").map_or("", first).to_owned();
        let chosen = plate.machine.as_ref().and_then(|id| machines.iter().position(|machine| machine.id == *id));
        let machine = chosen.or_else(|| suggest_machine(machines, &model, &nozzle, used.len()));
        let bed = machine.map_or_else(|| file_bed(document, plate), |machine| machines[machine].bed.map(f64::from));
        let wanted: Vec<Option<u8>> = palette.iter().map(|slot| slot.feeder_place).collect();
        let loaded = slicer_project::used_slots(document, plate);
        let places = assign_places(machine.map(|machine| &machines[machine].places[..]), &wanted, &loaded, unnamed);
        let items = plate.placements.iter().map(|placement| placement.id.clone()).collect();
        Self { id: plate.id.clone(), label: plate.label.clone(), machine, model, nozzle, bed, rolls, places, items, pieces, reserved: reserved(document, plate, used.len()), used }
    }

    pub fn item_bounds(&self, item: usize) -> Option<Bounds> {
        self.pieces.iter().filter(|piece| piece.item == item).map(Piece::bounds).reduce(Bounds::union)
    }
    pub fn pieces_bounds(&self) -> Option<Bounds> {
        self.pieces.iter().map(Piece::bounds).reduce(Bounds::union)
    }
    pub fn bounds(&self) -> Bounds {
        let plate = Bounds { min: DVec3::ZERO, max: DVec3::new(self.bed[0], self.bed[1], 1.0) };
        self.pieces_bounds().map_or(plate, |bounds| bounds.union(plate))
    }
    pub fn object_of(&self, item: usize) -> Option<&ObjectId> {
        self.pieces.iter().find(|piece| piece.item == item).map(|piece| &piece.object)
    }
    pub fn copies(&self, item: usize) -> usize {
        let object = self.object_of(item);
        self.pieces.iter().filter(|piece| Some(&piece.object) == object).map(|piece| piece.item).collect::<BTreeSet<_>>().len()
    }
    pub fn footprints(&self) -> BTreeMap<usize, Footprint> {
        let mut footprints: BTreeMap<usize, Bounds> = BTreeMap::new();
        for piece in &self.pieces {
            let bounds = piece.bounds();
            footprints.entry(piece.item).and_modify(|known| *known = known.union(bounds)).or_insert(bounds);
        }
        let flat = |bounds: Bounds| Footprint { low: [bounds.min.x, bounds.min.y], high: [bounds.max.x, bounds.max.y] };
        footprints.into_iter().map(|(item, bounds)| (item, flat(bounds))).collect()
    }
    pub fn fit(&self, machine: &Machine) -> Fit {
        if self.used.len() > machine.places.len() {
            return Fit::MissingPlaces(self.used.len() - machine.places.len());
        }
        let Some(bounds) = self.pieces_bounds() else { return Fit::Yes };
        let size = (bounds.max - bounds.min).to_array();
        let over = (0..3).map(|axis| size[axis] - f64::from(machine.bed[axis])).fold(0.0, f64::max);
        if over > 0.05 { Fit::TooBig(over) } else { Fit::Yes }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places(names: usize, chosen: &[Option<u8>], used: &[usize]) -> Vec<(Option<usize>, bool)> {
        let names: Vec<String> = (0..names).map(|name| name.to_string()).collect();
        let places = assign_places(Some(&names), chosen, &used.iter().copied().collect(), |slot| slot.to_string());
        places.into_iter().map(|place| (place.slot, place.exists)).collect()
    }

    #[test]
    fn chosen_places_win_and_used_colors_come_before_unused_ones() {
        assert_eq!(places(3, &[None, Some(0), None], &[2]), [(Some(1), true), (Some(2), true), (Some(0), true)]);
        assert_eq!(places(2, &[Some(1), Some(1)], &[0, 1]), [(Some(1), true), (Some(0), true)]);
    }

    #[test]
    fn colors_in_use_without_a_place_are_shown_and_unused_ones_are_not() {
        assert_eq!(places(1, &[None, None, None], &[0, 2]), [(Some(0), true), (Some(2), false)]);
        assert_eq!(places(2, &[], &[]), [(None, true), (None, true)]);
    }

    #[test]
    fn transforms_follow_the_file_order() {
        let transform = Transform([1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0]);
        assert_eq!(affine(&transform).transform_point3(DVec3::X).to_array(), [11.0, 13.0, 15.0]);
    }

    #[test]
    fn the_file_model_and_its_colors_pick_the_machine() {
        let machines = slicer_mcp::default_machines();
        assert_eq!(suggest_machine(&machines, "Anycubic Kobra X", "0.4", 4), Some(0));
        assert_eq!(suggest_machine(&machines, "Anycubic Kobra X", "0.4", 5), Some(1));
        assert_eq!(suggest_machine(&machines, "Anycubic Kobra X", "0.4", 9), Some(1));
        assert_eq!(suggest_machine(&machines, "Bambu Lab A1 mini", "0.4", 1), Some(2));
        assert_eq!(suggest_machine(&machines, "Bambu Lab A1", "0.4", 1), None);
        assert_eq!(suggest_machine(&machines, "Anycubic Kobra X", "", 4), Some(0));
        assert_eq!(suggest_machine(&machines, "Anycubic Kobra X", "0.6", 4), None);
    }
}
