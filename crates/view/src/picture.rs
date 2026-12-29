use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

use glam::{DAffine3, DVec2, DVec3};
use slicer_mcp::{
    BrushProblem, BrushRequest, Brushed, CompareRequest, Control, Feature, Picture, PictureRequest, Pictures, Refusal, SeenPart, SeenProblem, SeenSpot,
    Subject, View,
};
use slicer_model::{Document, Machine, Object, ObjectId, PartId, Placement, PlacementId, PlateId, SlotIndex};

use crate::Rgb;
use crate::brush::{brush, is_same_piece, is_same_shape};
use crate::camera::{Bounds, Camera};
use crate::geometry::Geometry;
use crate::ink::{Image, LETTER};
use crate::raster::{Layer, NOTHING, Target, draw, threads};
use crate::scene::{Colors, Piece, PlateView, Shapes};
use crate::text::text;

const SAMPLES: usize = 2;
const COLUMNS: u32 = 12;
const MOST_VIEWS: usize = 24;
const MOST_SPOTS: usize = 40;
pub(crate) const LARGEST_SPOT: f64 = 25.0;
const LARGEST_SHARE: f64 = 0.02;
const BUDGET: usize = 3_000_000;
const LARGEST_SIDE: u32 = 2048;
const MOST_PANELS: usize = 36;
const MOST_GEOMETRIES: usize = 3;
const COMPARED: [u32; 2] = [448, 448];
const LARGE: usize = 200_000;
const LEAST_AROUND: f64 = 7.0;

const BACKGROUND: Rgb = [0xDE, 0xE1, 0xDF];
const BED: Rgb = [0xC3, 0xC8, 0xC5];
const BED_LINE: Rgb = [0xB2, 0xB9, 0xB5];
const BED_SHADOW: Rgb = [0xA7, 0xAD, 0xAA];
const TOWER: Rgb = [0x5F, 0x69, 0x65];
const INK: Rgb = [0x1B, 0x21, 0x1F];
const PAPER: Rgb = [0xFF, 0xFF, 0xFF];
const SPOT: Rgb = [0xE0, 0x00, 0xC8];
const TROUBLE: Rgb = [0xE0, 0x20, 0x10];
const OVERHANG: Rgb = [0xFF, 0x7A, 0x00];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Frame {
    pub(crate) fn contains(&self, x: f64, y: f64) -> bool {
        let inside = |value: f64, start: u32, length: u32| value >= f64::from(start) && value < f64::from(start + length);
        inside(x, self.x, self.width) && inside(y, self.y, self.height)
    }
}

pub struct Panel {
    pub index: usize,
    pub frame: Frame,
    pub plate: PlateId,
    pub angle: String,
    pub camera: Camera,
}

pub struct Shown {
    pub plate: PlateId,
    pub placement: PlacementId,
    pub object: ObjectId,
    pub part: PartId,
    pub(crate) panel: usize,
    pub(crate) geometry: Arc<Geometry>,
    pub(crate) colors: Colors,
    pub(crate) transform: DAffine3,
    pub(crate) bounds: Bounds,
    level: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pixel {
    pub(crate) shown: u32,
    leaf: u32,
    nearness: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Surface {
    pub plate: PlateId,
    pub placement: PlacementId,
    pub object: ObjectId,
    pub part: PartId,
    pub triangle: usize,
    pub region: u32,
    pub point: [f64; 3],
    pub on_plate: [f64; 3],
}

#[derive(Clone, Debug, PartialEq)]
pub struct Spot {
    pub number: usize,
    pub object: ObjectId,
    pub part: PartId,
    pub regions: Vec<u32>,
    pub square_millimeters: f64,
    pub slot: usize,
    pub around: Option<usize>,
    pub point: [f64; 3],
    pub pixel: Option<[u32; 2]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    OutsidePlate,
    MayTouch,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Legend {
    pub plates: Vec<(usize, PlateId)>,
    pub pieces: Vec<(usize, PlacementId)>,
    pub spots: Vec<Spot>,
    pub hidden_spots: usize,
    pub parts: Vec<SeenPart>,
    pub problems: Vec<(Trouble, PlacementId)>,
    pub not_marked: Vec<String>,
}

pub struct PictureMap {
    pub size: [u32; 2],
    pub grid: Option<[u32; 2]>,
    pub panels: Vec<Panel>,
    pub shown: Vec<Shown>,
    pub legend: Legend,
    pub parts: Option<usize>,
    pixels: Vec<Pixel>,
    pieces: Vec<(Object, Placement)>,
}

pub struct Drawn {
    pub id: String,
    pub picture: Picture,
    pub map: Arc<PictureMap>,
}

fn cell_edge(index: u32, count: u32, length: u32) -> u32 {
    (u64::from(index) * u64::from(length) / u64::from(count)) as u32
}

fn read_cell(text: &str) -> Option<[u32; 2]> {
    let mut letters = text.trim().chars();
    let column = letters.next()?.to_ascii_uppercase();
    let row: u32 = letters.as_str().parse().ok()?;
    let column = (column as u32).checked_sub('A' as u32).filter(|column| *column < 26)?;
    Some([column, row.checked_sub(1)?])
}

pub fn cell_name(column: u32, row: u32) -> String {
    format!("{}{}", char::from(b'A' + (column % 26) as u8), row + 1)
}

fn grid_of(size: [u32; 2]) -> [u32; 2] {
    [COLUMNS, (size[1] * COLUMNS).div_ceil(size[0]).max(1)]
}

impl PictureMap {
    pub fn cells(&self, cells: &str) -> Option<Frame> {
        let [columns, rows] = self.grid.unwrap_or_else(|| grid_of(self.size));
        let (first, last) = cells.split_once(':').unwrap_or((cells, cells));
        let (first, last) = (read_cell(first)?, read_cell(last)?);
        let [left, right] = [first[0].min(last[0]), first[0].max(last[0]) + 1];
        let [top, bottom] = [first[1].min(last[1]), first[1].max(last[1]) + 1];
        if right > columns || bottom > rows {
            return None;
        }
        let (x, y) = (cell_edge(left, columns, self.size[0]), cell_edge(top, rows, self.size[1]));
        let (width, height) = (cell_edge(right, columns, self.size[0]) - x, cell_edge(bottom, rows, self.size[1]) - y);
        Some(Frame { x, y, width, height })
    }

    pub(crate) fn pixel(&self, x: u32, y: u32) -> Option<Pixel> {
        let pixel = *self.pixels.get(y as usize * self.size[0] as usize + x as usize)?;
        (pixel.shown != NOTHING).then_some(pixel)
    }

    pub fn panel_at(&self, x: f64, y: f64) -> Option<&Panel> {
        self.panels.iter().find(|panel| panel.frame.contains(x, y))
    }

    pub(crate) fn hit(&self, x: f64, y: f64) -> Option<(usize, usize, DVec3)> {
        if !(x >= 0.0 && y >= 0.0 && x < f64::from(self.size[0]) && y < f64::from(self.size[1])) {
            return None;
        }
        let pixel = self.pixel(x as u32, y as u32)?;
        let (panel, shown) = (self.panel_at(x, y)?, &self.shown[pixel.shown as usize]);
        let ray = panel.camera.ray(DVec2::new(x - f64::from(panel.frame.x), y - f64::from(panel.frame.y)));
        if let Some(hit) = shown.geometry.raycast(&shown.transform, panel.camera.eye, ray, shown.bounds) {
            return Some((pixel.shown as usize, hit.leaf, panel.camera.eye + ray * hit.depth));
        }
        (shown.level == 0).then(|| (pixel.shown as usize, pixel.leaf as usize, shown.middle(pixel.leaf as usize)))
    }

    fn looks_at(&self) -> Option<(PlateId, slicer_mcp::Spot)> {
        let panel = self.panels.first()?;
        let middle = [panel.frame.width, panel.frame.height].map(|side| f64::from(side) / 2.0);
        let rings = (0..12).flat_map(|ring| {
            let count = if ring == 0 { 1 } else { 12 };
            (0..count).map(move |step| (f64::from(ring) / 24.0, f64::from(step) * std::f64::consts::TAU / f64::from(count)))
        });
        let mut places = rings.map(|(share, turn)| [middle[0] * (1.0 + 2.0 * share * turn.cos()), middle[1] * (1.0 + 2.0 * share * turn.sin())]);
        let seen = places.find_map(|[x, y]| self.at(x + f64::from(panel.frame.x), y + f64::from(panel.frame.y)))?;
        let from = (panel.camera.eye - DVec3::from(seen.on_plate)).normalize_or_zero().to_array();
        Some((seen.plate, slicer_mcp::Spot { piece: seen.placement, point: seen.on_plate, from: Some(from) }))
    }

    pub fn at(&self, x: f64, y: f64) -> Option<Surface> {
        self.hit(x, y).map(|(shown, leaf, point)| self.shown[shown].surface(leaf, point))
    }

    pub(crate) fn is_seen(&self, shown: usize, at: DVec2, depth: f64, unit: f64) -> bool {
        let (x, y) = (at.x.floor() as i64, at.y.floor() as i64);
        (-1..=1).flat_map(|row| (-1..=1).map(move |column| (x + column, y + row))).any(|(x, y)| {
            let pixel = u32::try_from(x).ok().zip(u32::try_from(y).ok()).filter(|(x, y)| *x < self.size[0] && *y < self.size[1]);
            pixel.and_then(|(x, y)| self.pixel(x, y)).is_some_and(|pixel| {
                pixel.shown as usize == shown && (1.0 / f64::from(pixel.nearness) - depth).abs() <= unit * 3.0 + 0.02
            })
        })
    }

    pub(crate) fn has_shape(&self, object: &Object, placement: &Placement) -> bool {
        let known = self.pieces.iter().find(|(known, own)| known.id == object.id && own.id == placement.id);
        known.is_some_and(|(known, own)| is_same_shape(known, object) && own.transform.0[..9] == placement.transform.0[..9])
    }

    pub fn is_current(&self, object: &Object, placement: &Placement) -> bool {
        let is_unmoved = |known: &Placement| known.transform.0[..9] == placement.transform.0[..9] && known.color_map == placement.color_map;
        let own = || self.pieces.iter().filter(|(known, _)| known.id == object.id);
        own().next().is_some_and(|(known, _)| is_same_piece(known, object))
            && own().filter(|(_, known)| known.id == placement.id).all(|(_, known)| is_unmoved(known))
    }

    pub fn surfaces(&self, frame: Frame) -> Vec<Surface> {
        let mut found: BTreeMap<(u32, u32), [u32; 2]> = BTreeMap::new();
        for y in frame.y..(frame.y + frame.height).min(self.size[1]) {
            for x in frame.x..(frame.x + frame.width).min(self.size[0]) {
                if let Some(pixel) = self.pixel(x, y) {
                    found.entry((pixel.shown, pixel.leaf)).or_insert([x, y]);
                }
            }
        }
        let surface = |((shown, leaf), [x, y]): ((u32, u32), [u32; 2])| {
            let known = &self.shown[shown as usize];
            if known.level == 0 { Some(known.surface(leaf as usize, known.middle(leaf as usize))) } else { self.at(f64::from(x) + 0.5, f64::from(y) + 0.5) }
        };
        found.into_iter().filter_map(surface).collect()
    }
}

impl Shown {
    fn surface(&self, leaf: usize, on_plate: DVec3) -> Surface {
        Surface {
            plate: self.plate.clone(),
            placement: self.placement.clone(),
            object: self.object.clone(),
            part: self.part.clone(),
            triangle: self.geometry.triangle(leaf),
            region: self.geometry.levels[0].regions[leaf],
            point: self.transform.inverse().transform_point3(on_plate).to_array(),
            on_plate: on_plate.to_array(),
        }
    }

    fn middle(&self, leaf: usize) -> DVec3 {
        let [a, b, c] = self.geometry.corners(0, leaf);
        self.transform.transform_point3(((a + b + c) / 3.0).as_dvec3())
    }
}

pub struct Painter {
    machines: RwLock<Arc<[Machine]>>,
    shapes: Mutex<Shapes>,
    views: Mutex<VecDeque<(String, Arc<PictureMap>)>>,
    next: AtomicU64,
}

fn open<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

fn refuse(code: &str) -> Refusal {
    Refusal::Failed { code: code.to_owned(), message: text(&format!("error.{code}")) }
}

enum Zoom {
    Heights(f64, f64),
    Cells(Arc<PictureMap>, Frame),
}

fn angle(name: &str) -> Option<[f64; 2]> {
    let [azimuth, elevation] = match name.trim() {
        "iso" => [-30.0, 30.0],
        "front" => [0.0, 0.0],
        "back" => [180.0, 0.0],
        "left" => [-90.0, 0.0],
        "right" => [90.0, 0.0],
        "top" => [0.0, 90.0],
        "bottom" => [0.0, -90.0],
        other => {
            let (azimuth, elevation) = other.split_once(',')?;
            [azimuth.trim().parse().ok()?, elevation.trim().parse().ok()?]
        }
    };
    let usable = |value: f64| value.is_finite() && value.abs() <= 360.0;
    (usable(azimuth) && usable(elevation)).then_some([90.0 + azimuth, elevation])
}

fn points(view: &PlateView, item: Option<usize>, heights: Option<(f64, f64)>) -> Vec<DVec3> {
    const MOST: usize = 4000;
    let mut points = Vec::new();
    let level = if heights.is_some() { 25_000 } else { 1_500 };
    for piece in view.pieces.iter().filter(|piece| item.is_none_or(|item| piece.item == item)) {
        let geometry = &piece.shape.geometry;
        let indices = &geometry.levels[geometry.level_for(level)].indices;
        let step = (indices.len() / MOST).max(1);
        let vertices = indices.iter().step_by(step).map(|index| glam::Vec3::from(geometry.positions[*index as usize]).as_dvec3());
        points.extend(vertices.map(|vertex| piece.transform.transform_point3(vertex)));
    }
    if let Some((low, high)) = heights {
        points.retain(|point| point.z >= low && point.z <= high);
    }
    let step = (points.len() / MOST).max(1);
    points.into_iter().step_by(step).collect()
}

struct Wanted {
    plate: usize,
    item: Option<usize>,
    angle: String,
    turn: [f64; 2],
}

fn layout(count: usize, size: [u32; 2]) -> Vec<Frame> {
    let aspect = f64::from(size[0]) / f64::from(size[1]);
    let waste = |columns: usize| {
        let rows = count.div_ceil(columns);
        let cell = (aspect * rows as f64 / columns as f64).ln().abs();
        cell + (columns * rows - count) as f64 * 0.15
    };
    let columns = (1..=count).min_by(|first, second| waste(*first).total_cmp(&waste(*second))).unwrap_or(1);
    let rows = count.div_ceil(columns);
    let edge = |index: usize, parts: usize, length: u32| cell_edge(index as u32, parts as u32, length);
    (0..count)
        .map(|index| {
            let (column, row) = (index % columns, index / columns);
            let (x, y) = (edge(column, columns, size[0]), edge(row, rows, size[1]));
            Frame { x, y, width: edge(column + 1, columns, size[0]) - x, height: edge(row + 1, rows, size[1]) - y }
        })
        .collect()
}

pub(crate) fn shaded(color: Rgb, normal: DVec3, to_eye: DVec3) -> Rgb {
    let normal = if normal.dot(to_eye) < 0.0 { -normal } else { normal };
    let key = DVec3::new(-0.45, -0.65, 0.95).normalize();
    let facing = normal.dot(to_eye).max(0.0);
    let light = 0.40 + 0.13 * (0.5 + 0.5 * normal.z) + 0.27 * facing + 0.26 * normal.dot(key).max(0.0);
    let gloss = 0.08 * normal.dot((key + to_eye).normalize()).max(0.0).powi(24) + 0.09 * (1.0 - facing).powi(3);
    color.map(|channel| ((f64::from(channel).max(14.0) * light + gloss * 255.0).round()).clamp(0.0, 255.0) as u8)
}

fn mixed(color: Rgb, other: Rgb, share: f64) -> Rgb {
    std::array::from_fn(|channel| (f64::from(color[channel]) * (1.0 - share) + f64::from(other[channel]) * share).round() as u8)
}

fn spots_of(piece: &Piece) -> Vec<Spot> {
    let geometry = &piece.shape.geometry;
    let regions = geometry.regions.slots.len() as u32;
    let slots: Vec<u32> = (0..regions).map(|region| piece.slot(region).map_or(NOTHING, |slot| slot as u32)).collect();
    let matrix = piece.transform.matrix3;
    let mut areas = vec![0.0f64; regions as usize];
    let mut centers = vec![DVec3::ZERO; regions as usize];
    for (leaf, region) in geometry.levels[0].regions.iter().enumerate() {
        let [a, b, c] = geometry.corners(0, leaf).map(|corner| corner.as_dvec3());
        let area = (matrix * (b - a)).cross(matrix * (c - a)).length() * 0.5;
        areas[*region as usize] += area;
        centers[*region as usize] += (a + b + c) / 3.0 * area;
    }
    let total: f64 = areas.iter().sum();
    let mut seen = vec![false; regions as usize];
    let mut spots = Vec::new();
    for region in 0..regions {
        if seen[region as usize] {
            continue;
        }
        let mut together = geometry.regions.connected(&slots, region);
        together.iter().for_each(|region| seen[*region as usize] = true);
        together.sort_unstable();
        let sum = |values: &[f64]| together.iter().map(|region| values[*region as usize]).sum::<f64>();
        let area = sum(&areas);
        if area <= 0.0 || area > LARGEST_SPOT || area > total * LARGEST_SHARE || slots[region as usize] == NOTHING {
            continue;
        }
        let outside = together.iter().flat_map(|region| geometry.regions.beside(*region)).filter(|other| together.binary_search(other).is_err());
        let around = outside.max_by(|first, second| areas[**first as usize].total_cmp(&areas[**second as usize]));
        let center = together.iter().map(|region| centers[*region as usize]).sum::<DVec3>() / area;
        spots.push(Spot {
            number: 0,
            object: piece.object.clone(),
            part: PartId(String::new()),
            square_millimeters: area,
            slot: slots[region as usize] as usize,
            around: around.map(|region| slots[*region as usize]).filter(|slot| *slot != NOTHING).map(|slot| slot as usize),
            point: center.to_array(),
            pixel: None,
            regions: together,
        });
    }
    spots
}

fn troubles(view: &PlateView) -> Vec<(Trouble, usize)> {
    let mut found = Vec::new();
    let footprints = view.footprints();
    for item in footprints.keys() {
        let outside = view.item_bounds(*item).is_some_and(|bounds| {
            (0..2).any(|axis| bounds.min[axis] < -0.05 || bounds.max[axis] > view.bed[axis] + 0.05) || bounds.max.z - bounds.min.z > view.bed[2] + 0.05
        });
        if outside {
            found.push((Trouble::OutsidePlate, *item));
        }
    }
    let all: Vec<_> = footprints.iter().collect();
    for (index, (item, own)) in all.iter().enumerate() {
        let overlaps = |other: &crate::arrange::Footprint| (0..2).all(|axis| own.low[axis] + 0.05 < other.high[axis] && other.low[axis] + 0.05 < own.high[axis]);
        if all.iter().enumerate().any(|(at, (_, other))| at != index && overlaps(other)) {
            found.push((Trouble::MayTouch, **item));
        }
    }
    found
}

struct Look<'a> {
    marks: &'a [String],
    troubled: Vec<(usize, usize)>,
}

impl Look<'_> {
    fn has(&self, mark: &str) -> bool {
        self.marks.iter().any(|known| known == mark)
    }
}

impl Painter {
    pub fn new(machines: Vec<Machine>) -> Self {
        Self { machines: RwLock::new(machines.into()), shapes: Mutex::default(), views: Mutex::default(), next: AtomicU64::new(1) }
    }

    pub fn use_machines(&self, machines: Vec<Machine>) {
        *self.machines.write().unwrap_or_else(PoisonError::into_inner) = machines.into();
    }

    pub(crate) fn machines(&self) -> Arc<[Machine]> {
        Arc::clone(&self.machines.read().unwrap_or_else(PoisonError::into_inner))
    }

    pub fn shapes(&self, document: &Document) -> Shapes {
        let mut shapes = open(&self.shapes);
        shapes.update(document);
        shapes.clone()
    }

    pub fn forget(&self) {
        *open(&self.shapes) = Shapes::default();
        open(&self.views).clear();
    }

    pub fn view(&self, id: &str) -> Option<Arc<PictureMap>> {
        open(&self.views).iter().find(|(known, _)| known == id).map(|(_, map)| Arc::clone(map))
    }

    fn read_zoom(&self, words: &str) -> Result<Zoom, Refusal> {
        let (first, rest) = words.trim().split_once(' ').ok_or_else(|| refuse("bad_zoom"))?;
        if first == "z" {
            let (low, high) = rest.split_once("..").ok_or_else(|| refuse("bad_zoom"))?;
            let read = |text: &str| text.trim().parse::<f64>().ok().filter(|value| value.is_finite());
            let (low, high) = read(low).zip(read(high)).filter(|(low, high)| low < high).ok_or_else(|| refuse("bad_zoom"))?;
            return Ok(Zoom::Heights(low, high));
        }
        let map = self.view(first).ok_or_else(|| refuse("view_not_found"))?;
        let frame = map.cells(rest.trim()).ok_or_else(|| refuse("bad_zoom"))?;
        Ok(Zoom::Cells(map, frame))
    }

    fn panels(&self, request: &PictureRequest, views: &[PlateView], zoom: Option<&Zoom>) -> Result<Vec<Panel>, Refusal> {
        let subjects: Vec<(usize, Option<usize>)> = match &request.subject {
            Subject::AllPlates => (0..views.len()).map(|plate| (plate, None)).collect(),
            Subject::Plate(id) => views.iter().position(|view| view.id == *id).map(|plate| (plate, None)).into_iter().collect(),
            Subject::Object(object) => {
                let home = views.iter().enumerate().find_map(|(plate, view)| Some((plate, view.pieces.iter().find(|piece| piece.object == *object)?.item)));
                vec![home.map(|(plate, item)| (plate, Some(item))).ok_or_else(|| refuse("no_piece"))?]
            }
        };
        let angles: Vec<(String, [f64; 2])> = request.angles.iter().filter_map(|name| Some((name.clone(), angle(name)?))).collect();
        let angles = if angles.is_empty() { vec![("iso".to_owned(), [60.0, 30.0])] } else { angles };
        let mut wanted: Vec<Wanted> = subjects
            .iter()
            .flat_map(|(plate, item)| angles.iter().map(|(name, turn)| Wanted { plate: *plate, item: *item, angle: name.clone(), turn: *turn }))
            .take(MOST_PANELS)
            .collect();
        if let Some(Zoom::Cells(map, frame)) = zoom
            && request.angles.is_empty()
        {
            let center = [f64::from(frame.x) + f64::from(frame.width) / 2.0, f64::from(frame.y) + f64::from(frame.height) / 2.0];
            if let Some(panel) = map.panel_at(center[0], center[1]) {
                let turn = [panel.camera.yaw.to_degrees(), panel.camera.pitch.to_degrees()];
                let plate = views.iter().position(|view| view.id == panel.plate).ok_or_else(|| refuse("view_not_found"))?;
                let item = wanted.first().and_then(|wanted| wanted.item);
                wanted = vec![Wanted { plate, item, angle: panel.angle.clone(), turn }];
            }
        }
        let size = request.size.map(|side| side.clamp(64, LARGEST_SIDE));
        let frames = layout(wanted.len(), size);
        let panel = |(index, (wanted, frame)): (usize, (Wanted, Frame))| {
            let view = &views[wanted.plate];
            let viewport = DVec2::new(f64::from(frame.width), f64::from(frame.height));
            let mut camera = Camera::new(view.bounds(), viewport);
            camera.look(wanted.turn[0], wanted.turn[1], camera.limits);
            match zoom {
                Some(Zoom::Heights(low, high)) => {
                    let points = points(view, wanted.item, Some((*low, *high)));
                    if points.is_empty() {
                        return Err(refuse("nothing_there"));
                    }
                    camera.frame_points(&points, 0.08);
                }
                Some(Zoom::Cells(map, cells)) => {
                    let mut seen: Vec<DVec3> = map.surfaces(*cells).iter().map(|surface| DVec3::from(surface.on_plate)).collect();
                    if seen.is_empty() {
                        return Err(refuse("nothing_there"));
                    }
                    let step = (seen.len() / 2000).max(1);
                    seen = seen.into_iter().step_by(step).collect();
                    camera.frame_points(&seen, 0.06);
                }
                None if view.pieces.is_empty() => camera.frame_points(&view.bounds().corners(), 0.08),
                None => camera.frame_points(&points(view, wanted.item, None), if wanted.item.is_some() { 0.1 } else { 0.16 }),
            }
            Ok(Panel { index, frame, plate: view.id.clone(), angle: wanted.angle, camera })
        };
        wanted.into_iter().zip(frames).enumerate().map(panel).collect()
    }

    pub fn draw_with_map(&self, request: &PictureRequest, control: &Control) -> Result<Drawn, Refusal> {
        let (image, map) = self.render(request, None, control)?;
        self.keep(&image, map)
    }

    fn keep(&self, image: &Image, map: PictureMap) -> Result<Drawn, Refusal> {
        let bytes = image.png().map_err(|_| refuse("nothing_there"))?;
        let id = format!("v{}", self.next.fetch_add(1, Ordering::Relaxed));
        let map = Arc::new(map);
        let mut kept = open(&self.views);
        kept.push_back((id.clone(), Arc::clone(&map)));
        let mut geometries: Vec<*const Geometry> = Vec::new();
        let mut is_kept = 0;
        for (_, map) in kept.iter().rev().take(MOST_VIEWS) {
            for shown in &map.shown {
                let own = Arc::as_ptr(&shown.geometry);
                let is_large = shown.geometry.levels[0].regions.len() > LARGE;
                if is_large && !geometries.contains(&own) {
                    geometries.push(own);
                }
            }
            if geometries.len() > MOST_GEOMETRIES && is_kept > 0 {
                break;
            }
            is_kept += 1;
        }
        let old = kept.len() - is_kept;
        kept.drain(..old);
        Ok(Drawn { id, picture: Picture { kind: "image/png", bytes }, map })
    }

    fn render(&self, request: &PictureRequest, camera: Option<Camera>, control: &Control) -> Result<(Image, PictureMap), Refusal> {
        if request.layer.is_some() || request.color_by.as_deref().is_some_and(|by| by != "filament") {
            return Err(Refusal::NotAvailable(Feature::Slicing));
        }
        let shapes = self.shapes(&request.document);
        let plates = request.document.plates.iter();
        let machines = self.machines();
        let views: Vec<PlateView> = plates.map(|plate| PlateView::new(&request.document, plate, &shapes, &machines, |_| String::new())).collect();
        let zoom = request.zoom.as_deref().map(|words| self.read_zoom(words)).transpose()?;
        let mut panels = self.panels(request, &views, zoom.as_ref())?;
        if let Some((camera, panel)) = camera.zip(panels.first_mut()) {
            panel.camera = camera;
        }
        let only = match &request.subject {
            Subject::Object(object) => views.iter().find_map(|view| Some(view.items[view.pieces.iter().find(|piece| piece.object == *object)?.item].clone())),
            _ => None,
        };
        let size = request.size.map(|side| side.clamp(64, LARGEST_SIDE));
        let mut image = Image::new(size[0] as usize, size[1] as usize, BACKGROUND);
        let empty = Pixel { shown: NOTHING, leaf: NOTHING, nearness: 0.0 };
        let pieces = request.document.plates.iter().filter(|plate| panels.iter().any(|panel| panel.plate == plate.id)).flat_map(|plate| &plate.placements);
        let pieces = pieces.filter_map(|placement| Some((request.document.objects.get(&placement.object)?.clone(), placement.clone()))).collect();
        let mut map = PictureMap { parts: request.parts, pieces, size, grid: request.grid.then(|| grid_of(size)), panels, shown: Vec::new(), legend: Legend::default(), pixels: vec![empty; image.pixels.len()] };
        let known = ["spots", "problems", "pieces", "overhangs"];
        map.legend.not_marked = request.marks.iter().filter(|mark| !known.contains(&mark.as_str())).cloned().collect();
        let mut look = Look { marks: &request.marks, troubled: Vec::new() };
        for (index, view) in views.iter().enumerate().filter(|(_, view)| map.panels.iter().any(|panel| panel.plate == view.id)) {
            if look.has("problems") {
                let found = troubles(view);
                look.troubled.extend(found.iter().map(|(_, item)| (index, *item)));
                map.legend.problems.extend(found.into_iter().map(|(trouble, item)| (trouble, view.items[item].clone())));
            }
        }
        if look.has("spots") {
            let mut done: Vec<(ObjectId, usize)> = Vec::new();
            let shown = views.iter().zip(&request.document.plates).filter(|(view, _)| map.panels.iter().any(|panel| panel.plate == view.id));
            let mut spots = Vec::new();
            for piece in shown.flat_map(|(view, _)| &view.pieces) {
                let key = (piece.object.clone(), piece.part);
                let wanted = only.is_none() || matches!(&request.subject, Subject::Object(object) if piece.object == *object);
                if !wanted || done.contains(&key) {
                    continue;
                }
                let part = &request.document.objects[&piece.object].parts[piece.part].id;
                spots.extend(spots_of(piece).into_iter().map(|spot| Spot { part: part.clone(), ..spot }));
                done.push(key);
            }
            spots.sort_by(|first, second| second.square_millimeters.total_cmp(&first.square_millimeters));
            map.legend.hidden_spots = spots.len().saturating_sub(MOST_SPOTS);
            spots.truncate(MOST_SPOTS);
            spots.iter_mut().enumerate().for_each(|(index, spot)| spot.number = index + 1);
            map.legend.spots = spots;
        }
        for index in 0..map.panels.len() {
            if control.is_cancelled() {
                return Err(Refusal::Cancelled);
            }
            let plate = views.iter().position(|view| view.id == map.panels[index].plate).ok_or_else(|| refuse("nothing_there"))?;
            self.draw_panel(request, &views, plate, index, only.as_ref(), &look, &mut image, &mut map, control)?;
        }
        if let Some(count) = request.parts {
            show_parts(request, count, &mut image, &mut map);
        }
        if map.panels.len() > 1 {
            for frame in map.panels.iter().map(|panel| panel.frame) {
                image.fill([i64::from(frame.x), i64::from(frame.y)], [i64::from(frame.width), 1], INK, 0.35);
                image.fill([i64::from(frame.x), i64::from(frame.y)], [1, i64::from(frame.height)], INK, 0.35);
            }
        }
        if let Some([columns, rows]) = map.grid {
            draw_grid(&mut image, columns, rows);
        }
        Ok((image, map))
    }

    #[expect(clippy::too_many_arguments)]
    fn draw_panel(
        &self,
        request: &PictureRequest,
        views: &[PlateView],
        plate: usize,
        index: usize,
        only: Option<&PlacementId>,
        look: &Look,
        image: &mut Image,
        map: &mut PictureMap,
        control: &Control,
    ) -> Result<(), Refusal> {
        let view = &views[plate];
        let (frame, camera) = (map.panels[index].frame, map.panels[index].camera);
        let pieces: Vec<&Piece> = view.pieces.iter().filter(|piece| only.is_none_or(|only| view.items[piece.item] == *only)).collect();
        let total: usize = pieces.iter().map(|piece| piece.shape.geometry.levels[0].regions.len()).sum();
        let budget = if total * map.panels.len() <= BUDGET { usize::MAX } else { BUDGET / map.panels.len() / pieces.len().max(1) };
        let targets: Vec<Target> = pieces
            .iter()
            .map(|piece| Target { geometry: &piece.shape.geometry, level: piece.shape.geometry.level_for(budget), transform: piece.transform })
            .collect();
        let sampled = [frame.width as usize * SAMPLES, frame.height as usize * SAMPLES];
        let cancelled = || control.is_cancelled();
        let shadows = self.shadow(&pieces, &camera, sampled, only.is_none(), &cancelled)?;
        let layer = draw(&targets, camera.view_projection(), sampled, &cancelled).ok_or(Refusal::Cancelled)?;
        let first = map.shown.len() as u32;
        map.shown.extend(pieces.iter().zip(&targets).map(|(piece, target)| Shown {
            plate: view.id.clone(),
            placement: view.items[piece.item].clone(),
            object: piece.object.clone(),
            part: request.document.objects[&piece.object].parts[piece.part].id.clone(),
            panel: index,
            geometry: Arc::clone(&piece.shape.geometry),
            colors: piece.shape.colors.clone(),
            transform: piece.transform,
            bounds: piece.bounds(),
            level: target.level,
        }));
        let spots: Vec<Option<HashMap<u32, usize>>> = pieces
            .iter()
            .map(|piece| {
                let part = &request.document.objects[&piece.object].parts[piece.part].id;
                let own = map.legend.spots.iter().filter(|spot| spot.object == piece.object && spot.part == *part);
                let regions: HashMap<u32, usize> = own.flat_map(|spot| spot.regions.iter().map(|region| (*region, spot.number))).collect();
                (!regions.is_empty()).then_some(regions)
            })
            .collect();
        let brush = Brush { pieces: &pieces, targets: &targets, view, camera: &camera, shadows: shadows.as_ref(), overhangs: look.has("overhangs"), sampled, plain: only.is_some() };
        let width = frame.width as usize;
        let mut marks = vec![0u32; width * frame.height as usize];
        let height = frame.height as usize;
        let rows = height.div_ceil(threads()).max(1);
        let finished = |x: usize, y: usize| {
            let mut sum = [0u32; 3];
            for (row, column) in (0..SAMPLES * SAMPLES).map(|sample| (y * SAMPLES + sample / SAMPLES, x * SAMPLES + sample % SAMPLES)) {
                let color = brush.color(&layer, column, row);
                (0..3).for_each(|channel| sum[channel] += u32::from(color[channel]));
            }
            let color = sum.map(|channel| (channel / (SAMPLES * SAMPLES) as u32) as u8);
            let sample = (y * SAMPLES + SAMPLES / 2) * sampled[0] + x * SAMPLES + SAMPLES / 2;
            let target = layer.target[sample];
            if target == NOTHING {
                return (color, Pixel { shown: NOTHING, leaf: NOTHING, nearness: 0.0 }, 0);
            }
            let own = &targets[target as usize];
            let region = own.geometry.levels[own.level].regions[layer.triangle[sample] as usize];
            let spot = spots[target as usize].as_ref().and_then(|regions| regions.get(&region)).map_or(0, |number| *number as u32);
            let is_troubled = look.troubled.contains(&(plate, pieces[target as usize].item));
            (color, Pixel { shown: first + target, leaf: layer.triangle[sample], nearness: layer.nearness[sample] }, spot | if is_troubled { 1 << 31 } else { 0 })
        };
        let bands: Vec<Vec<(Rgb, Pixel, u32)>> = std::thread::scope(|scope| {
            let band = |start: usize| {
                let finished = &finished;
                scope.spawn(move || (start..(start + rows).min(height)).flat_map(|y| (0..width).map(move |x| finished(x, y))).collect())
            };
            let running: Vec<_> = (0..height).step_by(rows).map(band).collect();
            running.into_iter().map(|band| band.join().unwrap_or_default()).collect()
        });
        for (place, (color, pixel, mark)) in bands.into_iter().flatten().enumerate() {
            let at = (frame.y as usize + place / width) * image.width + frame.x as usize + place % width;
            (image.pixels[at], map.pixels[at], marks[place]) = (color, pixel, mark);
        }
        outline(image, frame, &marks);
        self.label(view, plate, &pieces, look, image, map, frame, &marks, only);
        Ok(())
    }

    fn shadow(&self, pieces: &[&Piece], camera: &Camera, size: [usize; 2], wanted: bool, cancelled: &(dyn Fn() -> bool + Sync)) -> Result<Option<Layer>, Refusal> {
        if !wanted || camera.eye.z <= 0.0 {
            return Ok(None);
        }
        let flat = DAffine3::from_cols(DVec3::X.into(), DVec3::Y.into(), DVec3::new(0.22, 0.16, 0.0).into(), DVec3::ZERO.into());
        let share = 200_000 / pieces.len().max(1);
        let targets: Vec<Target> = pieces
            .iter()
            .map(|piece| Target { geometry: &piece.shape.geometry, level: piece.shape.geometry.level_for(share), transform: flat * piece.transform })
            .collect();
        if targets.is_empty() {
            return Ok(None);
        }
        draw(&targets, camera.view_projection(), size, cancelled).map(Some).ok_or(Refusal::Cancelled)
    }

    #[expect(clippy::too_many_arguments)]
    fn label(
        &self,
        view: &PlateView,
        plate: usize,
        pieces: &[&Piece],
        look: &Look,
        image: &mut Image,
        map: &mut PictureMap,
        frame: Frame,
        marks: &[u32],
        only: Option<&PlacementId>,
    ) {
        let mut seen: HashMap<u32, (u64, u64, u64)> = HashMap::new();
        for (at, mark) in marks.iter().enumerate().map(|(at, mark)| (at, mark & !(1 << 31))).filter(|(_, mark)| *mark != 0) {
            let entry = seen.entry(mark).or_default();
            *entry = (entry.0 + 1, entry.1 + (at % frame.width as usize) as u64, entry.2 + (at / frame.width as usize) as u64);
        }
        let mut numbers: Vec<_> = seen.into_iter().collect();
        numbers.sort_unstable();
        for (number, (count, x, y)) in numbers {
            let (x, y) = ((x / count) as u32, (y / count) as u32);
            let nearest = (0..marks.len()).filter(|at| marks[*at] & !(1 << 31) == number).min_by_key(|at| {
                let (column, row) = ((at % frame.width as usize) as i64, (at / frame.width as usize) as i64);
                (column - i64::from(x)).pow(2) + (row - i64::from(y)).pow(2)
            });
            let Some(at) = nearest else { continue };
            let pixel = [frame.x + (at % frame.width as usize) as u32, frame.y + (at / frame.width as usize) as u32];
            if let Some(spot) = map.legend.spots.iter_mut().find(|spot| spot.number == number as usize) {
                spot.pixel.get_or_insert(pixel);
            }
            image.tag(&number.to_string(), [i64::from(pixel[0]) + 9, i64::from(pixel[1]) - 24], SPOT, PAPER);
        }
        if look.has("pieces") {
            for (item, placement) in view.items.iter().enumerate().filter(|(_, placement)| only.is_none_or(|only| only == *placement)) {
                let number = match map.legend.pieces.iter().find(|(_, known)| known == placement) {
                    Some((number, _)) => *number,
                    None => {
                        map.legend.pieces.push((map.legend.pieces.len() + 1, placement.clone()));
                        map.legend.pieces.len()
                    }
                };
                let bounds = pieces.iter().filter(|piece| piece.item == item).map(|piece| piece.bounds()).reduce(Bounds::union);
                let panel = map.panels.iter().find(|panel| panel.frame == frame);
                if let Some(point) = bounds.zip(panel).and_then(|(bounds, panel)| panel.camera.project(bounds.center())) {
                    let at = [f64::from(frame.x) + point.x, f64::from(frame.y) + point.y];
                    if frame.contains(at[0], at[1]) {
                        image.tag(&number.to_string(), [at[0] as i64 - 8, at[1] as i64 - 10], INK, PAPER);
                    }
                }
            }
        }
        if map.panels.iter().any(|panel| panel.plate != view.id) {
            if !map.legend.plates.iter().any(|(number, _)| *number == plate + 1) {
                map.legend.plates.push((plate + 1, view.id.clone()));
            }
            image.tag(&(plate + 1).to_string(), [i64::from(frame.x) + 6, i64::from(frame.y) + 6], INK, PAPER);
        }
    }
}

fn through(bounds: Bounds, eye: DVec3, ray: DVec3) -> Option<(f64, DVec3)> {
    let (mut enter, mut leave, mut normal) = (0.0, f64::INFINITY, DVec3::Z);
    for axis in 0..3 {
        if ray[axis].abs() < 1e-12 {
            if eye[axis] < bounds.min[axis] || eye[axis] > bounds.max[axis] {
                return None;
            }
            continue;
        }
        let sides = [bounds.min[axis], bounds.max[axis]].map(|side| (side - eye[axis]) / ray[axis]);
        if sides[0].min(sides[1]) > enter {
            enter = sides[0].min(sides[1]);
            normal = DVec3::AXES[axis] * -ray[axis].signum();
        }
        leave = leave.min(sides[0].max(sides[1]));
    }
    (enter < leave).then_some((enter, normal))
}

struct Brush<'a> {
    pieces: &'a [&'a Piece],
    targets: &'a [Target<'a>],
    view: &'a PlateView,
    camera: &'a Camera,
    shadows: Option<&'a Layer>,
    overhangs: bool,
    sampled: [usize; 2],
    plain: bool,
}

impl Brush<'_> {
    fn color(&self, layer: &Layer, column: usize, row: usize) -> Rgb {
        let cell = row * layer.width + column;
        let scale = self.camera.viewport.x / self.sampled[0] as f64;
        let ray = self.camera.ray(DVec2::new((column as f64 + 0.5) * scale, (row as f64 + 0.5) * scale));
        let is_empty = layer.target[cell] == NOTHING;
        let color = if is_empty { self.ground(ray, cell) } else { self.surface(layer, cell) };
        let reach = if is_empty { f64::INFINITY } else { 1.0 / f64::from(layer.nearness[cell]) };
        let tower = self.view.tower.filter(|_| !self.plain).and_then(|tower| through(tower, self.camera.eye, ray));
        match tower.filter(|(depth, _)| *depth < reach) {
            Some((_, normal)) => mixed(color, shaded(TOWER, normal, -ray.normalize_or(DVec3::NEG_Z)), 0.5),
            None => color,
        }
    }

    fn surface(&self, layer: &Layer, cell: usize) -> Rgb {
        let target = layer.target[cell];
        let (piece, target) = (self.pieces[target as usize], &self.targets[target as usize]);
        let triangle = layer.triangle[cell] as usize;
        let corners = target.geometry.corners(target.level, triangle).map(|corner| target.transform.transform_point3(corner.as_dvec3()));
        let normal = (corners[1] - corners[0]).cross(corners[2] - corners[0]).normalize_or(DVec3::Z);
        let slot = piece.slot(target.geometry.levels[target.level].regions[triangle]);
        let color = slot.and_then(|slot| self.view.rolls.get(slot)).map_or([200; 3], |roll| roll.color);
        let hangs = self.overhangs && {
            let outward = if target.transform.matrix3.determinant() < 0.0 { -normal } else { normal };
            outward.z < -0.72 && corners.iter().any(|corner| corner.z > 0.4)
        };
        let color = shaded(color, normal, (self.camera.eye - corners[0]).normalize_or(DVec3::Z));
        if hangs { mixed(color, OVERHANG, 0.8) } else { color }
    }

    fn ground(&self, ray: DVec3, cell: usize) -> Rgb {
        if self.plain || ray.z.abs() < 1e-9 {
            return BACKGROUND;
        }
        let depth = -self.camera.eye.z / ray.z;
        let point = self.camera.eye + ray * depth;
        if depth <= 0.0 || (0..2).any(|axis| point[axis] < 0.0 || point[axis] > self.view.bed[axis]) {
            return BACKGROUND;
        }
        let width = self.camera.units_per_pixel(depth) * 0.6;
        let on_line = |value: f64, step: f64| (value / step - (value / step).round()).abs() * step < width;
        let is_edge = (0..2).any(|axis| point[axis] < width * 2.0 || point[axis] > self.view.bed[axis] - width * 2.0);
        if is_edge {
            return [0x8B, 0x94, 0x90];
        }
        if self.shadows.is_some_and(|shadows| shadows.target[cell] != NOTHING) {
            return BED_SHADOW;
        }
        if on_line(point.x, 20.0) || on_line(point.y, 20.0) { BED_LINE } else { BED }
    }
}

fn outline(image: &mut Image, frame: Frame, marks: &[u32]) {
    let (width, height) = (frame.width as i64, frame.height as i64);
    let mark = |x: i64, y: i64| if x < 0 || y < 0 || x >= width || y >= height { 0 } else { marks[(y * width + x) as usize] };
    for y in 0..height {
        for x in 0..width {
            let own = mark(x, y);
            let near = [(1, 0), (-1, 0), (0, 1), (0, -1)].map(|(dx, dy)| mark(x + dx, y + dy));
            let at = [i64::from(frame.x) + x, i64::from(frame.y) + y];
            if near.iter().any(|other| other >> 31 != own >> 31) {
                image.blend(at[0], at[1], TROUBLE, 1.0);
            }
            let number = |mark: u32| mark & !(1 << 31);
            if number(own) == 0 && near.iter().any(|other| number(*other) != 0) {
                image.blend(at[0], at[1], SPOT, 1.0);
            }
        }
    }
}

fn part_color(number: usize) -> Rgb {
    let turn = (number as f64 * 0.618_034).fract() * 6.0;
    let level = [1.0, 0.72, 0.5][number % 3];
    let channel = |shift: f64| {
        let place = (turn + shift).rem_euclid(6.0);
        (255.0 * level * (2.0 - (place - 3.0).abs()).clamp(0.0, 1.0).mul_add(-0.85, 1.0)) as u8
    };
    [channel(0.0), channel(2.0), channel(4.0)]
}

fn show_parts(request: &PictureRequest, count: usize, image: &mut Image, map: &mut PictureMap) {
    let mut objects: Vec<ObjectId> = Vec::new();
    map.shown.iter().for_each(|shown| if !objects.contains(&shown.object) { objects.push(shown.object.clone()) });
    let Some(id) = objects.first().filter(|_| objects.len() == 1) else {
        map.legend.not_marked.push("parts".to_owned());
        return;
    };
    let Some(object) = request.document.objects.get(id) else { return };
    let numbered = slicer_mcp::numbered_parts(object, count);
    let mut numbers = vec![0_u32; map.pixels.len()];
    for (at, pixel) in map.pixels.iter().enumerate().filter(|(_, pixel)| pixel.shown != NOTHING) {
        let shown = &map.shown[pixel.shown as usize];
        let Some(part) = numbered.iter().find(|part| object.parts[part.index].id == shown.part) else { continue };
        let panel = &map.panels[shown.panel];
        let own = shown.geometry.corners(shown.level, pixel.leaf as usize);
        let spot = DVec2::new((at % map.size[0] as usize) as f64 + 0.5 - f64::from(panel.frame.x), (at / map.size[0] as usize) as f64 + 0.5 - f64::from(panel.frame.y));
        let placed = panel.camera.eye + panel.camera.ray(spot) / f64::from(pixel.nearness);
        let point = shown.transform.inverse().transform_point3(placed).as_vec3();
        let triangle = if shown.level == 0 { shown.geometry.triangle(pixel.leaf as usize) } else { continue };
        let point = if point.is_finite() { point } else { (own[0] + own[1] + own[2]) / 3.0 };
        if let Some(number) = part.prepared.face(triangle, point.to_array()).map(|face| part.numbers[face as usize]) {
            numbers[at] = part.first as u32 + number;
        }
    }
    let (width, height) = (map.size[0] as usize, map.size[1] as usize);
    for at in (0..numbers.len()).filter(|at| numbers[*at] != 0) {
        let own = numbers[at];
        let is_edge = (at % width + 1 < width && numbers[at + 1] != own) || (at / width + 1 < height && numbers[at + width] != own);
        image.pixels[at] = if is_edge { INK } else { mixed(image.pixels[at], part_color(own as usize), 0.6) };
    }
    let mut middles: BTreeMap<(usize, u32), (u64, u64, u64)> = BTreeMap::new();
    for (at, number) in numbers.iter().enumerate().filter(|(_, number)| **number != 0) {
        let panel = map.shown[map.pixels[at].shown as usize].panel;
        let sum = middles.entry((panel, *number)).or_default();
        *sum = (sum.0 + 1, sum.1 + (at % width) as u64, sum.2 + (at / width) as u64);
    }
    let mut places: BTreeMap<u32, (u64, [u32; 2])> = BTreeMap::new();
    let mut nearest: BTreeMap<(usize, u32), (u64, usize)> = BTreeMap::new();
    for (at, number) in numbers.iter().enumerate().filter(|(_, number)| **number != 0) {
        let key = (map.shown[map.pixels[at].shown as usize].panel, *number);
        let (count, x, y) = middles[&key];
        let away = ((at % width) as u64).abs_diff(x / count).pow(2) + ((at / width) as u64).abs_diff(y / count).pow(2);
        let best = nearest.entry(key).or_insert((away, at));
        *best = (*best).min((away, at));
    }
    for ((panel, number), (_, at)) in &nearest {
        let size = middles[&(*panel, *number)].0;
        if size < 40 {
            continue;
        }
        let pixel = [(at % width) as u32, (at / width) as u32];
        image.tag(&number.to_string(), [i64::from(pixel[0]) - 8, i64::from(pixel[1]) - 10], INK, PAPER);
        let known = places.entry(*number).or_insert((size, pixel));
        *known = if size > known.0 { (size, pixel) } else { *known };
    }
    let slots = |color: u8| {
        let placed = request.document.plates.iter().flat_map(|plate| &plate.placements).find(|placement| placement.object == *id)?;
        placed.color_map.get(&slicer_model::ColorId(color)).copied()
    };
    let scale = map.shown.first().map_or(1.0, |shown| shown.transform.matrix3.determinant().abs().cbrt());
    for part in &numbered {
        let own = &object.parts[part.index];
        let base = own.color.filter(|color| color.0 != 0).unwrap_or(object.color).0;
        let raw = slicer_paint::canvas::read(&part.prepared.surface, &own.paint.color);
        let shades: Vec<_> = raw.into_iter().map(|shades| shades.map(|shade| if shade == 0 { base } else { shade })).collect();
        let areas = &part.prepared.surface.areas;
        let colors = crate::studio::main_slot(&shades, &part.numbers, areas, part.count);
        let mut sizes = vec![0.0_f64; part.count];
        part.numbers.iter().zip(areas).filter(|(number, _)| (**number as usize) < part.count).for_each(|(number, area)| sizes[*number as usize] += f64::from(*area));
        map.legend.parts.extend(sizes.into_iter().zip(colors).enumerate().map(|(index, (size, color))| SeenPart {
            number: part.first + index,
            object: id.clone(),
            square_millimeters: size * scale * scale,
            slot: slots(color),
            pixel: places.get(&((part.first + index) as u32)).map(|(_, pixel)| *pixel),
        }));
    }
}

fn draw_grid(image: &mut Image, columns: u32, rows: u32) {
    let (width, height) = (image.width as u32, image.height as u32);
    for column in 0..columns {
        let x = i64::from(cell_edge(column, columns, width));
        image.fill([x, 0], [1, i64::from(height)], INK, 0.28);
    }
    for row in 0..rows {
        let y = i64::from(cell_edge(row, rows, height));
        image.fill([0, y], [i64::from(width), 1], INK, 0.28);
        for column in 0..columns {
            let x = i64::from(cell_edge(column, columns, width));
            let name = cell_name(column, row);
            image.fill([x + 1, y + 1], [(name.len() * LETTER[0]) as i64 + 2, LETTER[1] as i64 + 2], PAPER, 0.7);
            image.write(&name, [x + 2, y + 2], 1, INK);
        }
    }
}

impl Drawn {
    fn view(self) -> View {
        let grid = self.map.grid.map(|[columns, rows]| format!("A1:{}", cell_name(columns - 1, rows - 1)));
        let cell = |[x, y]: [u32; 2]| {
            let [columns, rows] = self.map.grid?;
            Some(cell_name(x * columns / self.map.size[0], y * rows / self.map.size[1]))
        };
        let slot = |slot: usize| SlotIndex(u8::try_from(slot).unwrap_or(u8::MAX));
        let legend = &self.map.legend;
        let spots = legend.spots.iter().map(|spot| SeenSpot {
            number: spot.number,
            object: spot.object.clone(),
            part: spot.part.clone(),
            slot: slot(spot.slot),
            around: spot.around.map(slot),
            square_millimeters: spot.square_millimeters,
            pixel: spot.pixel,
            cell: spot.pixel.and_then(cell),
        });
        let problem = |trouble: &Trouble| match trouble {
            Trouble::OutsidePlate => SeenProblem::OutsidePlate,
            Trouble::MayTouch => SeenProblem::MayTouch,
        };
        let millimeters_per_pixel = self.map.panels.first().and_then(|panel| {
            let own = self.map.shown.iter().filter(|shown| shown.panel == panel.index);
            let depth = own.map(|shown| panel.camera.depth_of(shown.bounds.center())).reduce(f64::min)?;
            Some(panel.camera.units_per_pixel(depth)).filter(|scale| scale.is_finite())
        });
        View {
            millimeters_per_pixel,
            grid,
            spots: spots.collect(),
            parts: legend.parts.clone(),
            more_spots: legend.hidden_spots,
            plates: legend.plates.clone(),
            pieces: legend.pieces.clone(),
            problems: legend.problems.iter().map(|(trouble, placement)| (problem(trouble), placement.clone())).collect(),
            not_marked: legend.not_marked.clone(),
            looks_at: self.map.looks_at(),
            id: self.id,
            picture: self.picture,
        }
    }
}

impl Painter {
    fn side_by_side(&self, request: &CompareRequest, control: &Control) -> Result<Drawn, Refusal> {
        let wanted = |document: &Document| PictureRequest {
            document: document.clone(),
            subject: Subject::Object(request.object.clone()),
            angles: vec!["front".to_owned()],
            zoom: None,
            marks: Vec::new(),
            layer: None,
            color_by: None,
            grid: false,
            parts: None,
            size: COMPARED,
        };
        let points: Vec<DVec3> = request.points.iter().copied().map(DVec3::from).collect();
        let seen = request.view.as_deref().and_then(|id| self.view(id));
        let panel = seen.as_ref().and_then(|map| {
            let sees = |panel: &&Panel| points.iter().filter(|point| {
                let at = panel.camera.project(**point);
                at.is_some_and(|at| map.shown.iter().enumerate().any(|(index, shown)| {
                    let corner = DVec2::new(f64::from(panel.frame.x), f64::from(panel.frame.y));
                    let depth = panel.camera.depth_of(**point);
                    shown.panel == panel.index && map.is_seen(index, at + corner, depth, panel.camera.units_per_pixel(depth))
                }))
            }).count();
            map.panels.iter().max_by_key(sees)
        });
        let camera = panel.filter(|_| !points.is_empty()).map(|panel| {
            let mut camera = panel.camera;
            camera.viewport = DVec2::new(f64::from(COMPARED[0]), f64::from(COMPARED[1]));
            let center = points.iter().sum::<DVec3>() / points.len() as f64;
            let around = [camera.right(), camera.up()].into_iter().flat_map(|axis| [center + axis * LEAST_AROUND, center - axis * LEAST_AROUND]);
            let points: Vec<DVec3> = points.iter().copied().chain(around).collect();
            camera.frame_points(&points, 0.1);
            camera
        });
        let (before, old) = self.render(&wanted(&request.before), camera, control)?;
        drop(old);
        let (after, mut map) = self.render(&wanted(&request.after), camera, control)?;
        let [width, height] = COMPARED;
        let mut image = Image::new(width as usize * 2, height as usize, INK);
        let empty = Pixel { shown: NOTHING, leaf: NOTHING, nearness: 0.0 };
        let mut pixels = vec![empty; image.pixels.len()];
        for row in 0..height as usize {
            let (start, own, length) = (row * image.width, row * width as usize, width as usize);
            image.pixels[start..start + length].copy_from_slice(&before.pixels[own..own + length]);
            image.pixels[start + length..start + 2 * length].copy_from_slice(&after.pixels[own..own + length]);
            pixels[start + length..start + 2 * length].copy_from_slice(&map.pixels[own..own + length]);
        }
        image.fill([i64::from(width) - 1, 0], [2, i64::from(height)], INK, 1.0);
        map.parts = seen.as_ref().and_then(|seen| seen.parts);
        map.size = [width * 2, height];
        map.pixels = pixels;
        map.panels.iter_mut().for_each(|panel| panel.frame.x += width);
        self.keep(&image, map)
    }
}

impl Pictures for Painter {
    fn prepare(&self, document: &Document) {
        self.shapes(document);
    }

    fn draw(&self, request: &PictureRequest, control: &Control) -> Result<View, Refusal> {
        self.draw_with_map(request, control).map(Drawn::view)
    }

    fn brush(&self, request: &BrushRequest, control: &Control) -> Result<Brushed, BrushProblem> {
        let map = self.view(&request.view).ok_or(BrushProblem::ViewNotFound)?;
        let mut brushed = brush(&map, request, control)?;
        if let ([panel], Some(point)) = (&map.panels[..], brushed.points.first()) {
            brushed.from = Some((panel.camera.eye - DVec3::from(*point)).normalize_or_zero().to_array());
        }
        Ok(brushed)
    }

    fn compare(&self, request: &CompareRequest, control: &Control) -> Result<View, Refusal> {
        self.side_by_side(request, control).map(Drawn::view)
    }
}

#[cfg(test)]
pub(crate) mod tests;
