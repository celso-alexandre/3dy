use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::num::NonZeroU32;
use std::sync::Arc;

use slicer_editor::{Command, ObjectTarget, Target as Named, UnitTarget, share_shape};
use slicer_model::{
    ColorId, Document, Machine, Mesh, Object, ObjectId, Paint, Part, PartId, PartKind, PartPaint, Placement, PlacementId, PlateId, Settings,
    SlotIndex, Transform,
};
use slicer_paint::canvas::{self, Sampler};

use crate::flat::{linear, placed};
use crate::polygon;
use crate::scene::{Placed, Wanted, find_room, first, printing, value};
use crate::stl::Mixed;
use crate::vector::{Matrix, Point, add, cross, dot, length, multiply, perpendicular, scale, subtract, turn, turning, unit};

const DOWN: Point = [0.0, 0.0, -1.0];
const CLEARANCE: f64 = 0.15;
const LEAST_WALL: f64 = 1.0;
const BOTTOM: f64 = 0.4;
const LEAST_DEPTH: f64 = 2.0;
const CORNERS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plane {
    pub point: Point,
    pub normal: Point,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lay {
    AsItStands,
    OnTheCut,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pins {
    pub count: usize,
    pub diameter: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cutting {
    pub plane: Plane,
    pub pins: Option<Pins>,
    pub lay: Option<[Lay; 2]>,
    pub names: [String; 3],
    pub new_plate: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CutProblem {
    NoSuchPiece,
    Misses,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CutReport {
    pub copies: usize,
    pub open_contours: usize,
    pub pins: usize,
    pub pin_diameter: f64,
    pub pin_length: f64,
    pub plates_added: usize,
    pub is_too_large: bool,
}

#[derive(Clone, Debug)]
pub struct Cut {
    pub commands: Vec<Command>,
    pub report: CutReport,
    pub halves: [Object; 2],
}

#[derive(Default)]
struct Half {
    vertices: Vec<[f32; 3]>,
    triangles: Vec<[u32; 3]>,
    texts: [Vec<(u32, String)>; 5],
    known: HashMap<u32, u32, Mixed>,
    added: HashMap<u32, u32, Mixed>,
}

impl Half {
    fn corner(&mut self, mesh: &Mesh, vertex: u32) -> u32 {
        *self.known.entry(vertex).or_insert_with(|| {
            self.vertices.push(mesh.vertices[vertex as usize]);
            self.vertices.len() as u32 - 1
        })
    }

    fn new_corner(&mut self, points: &[Point], point: u32) -> u32 {
        *self.added.entry(point).or_insert_with(|| {
            self.vertices.push(points[point as usize].map(|value| value as f32));
            self.vertices.len() as u32 - 1
        })
    }

    fn close(&mut self) {
        let key = |vertex: &[f32; 3]| vertex.map(|value| (value + 0.0).to_bits());
        let mut on_plane: HashMap<[u32; 3], u32, Mixed> = self.added.values().map(|index| (key(&self.vertices[*index as usize]), u32::MAX)).collect();
        let mut into: Vec<u32> = (0..self.vertices.len() as u32).collect();
        for (index, vertex) in self.vertices.iter().enumerate() {
            if let Some(first) = on_plane.get_mut(&key(vertex)) {
                *first = (*first).min(index as u32);
                into[index] = *first;
            }
        }
        let mut places = Vec::with_capacity(self.triangles.len());
        let mut kept = 0;
        self.triangles.retain_mut(|triangle| {
            *triangle = triangle.map(|corner| into[corner as usize]);
            let [a, b, c] = *triangle;
            let is_kept = a != b && b != c && c != a;
            places.push(is_kept.then_some(kept));
            kept += u32::from(is_kept);
            is_kept
        });
        for texts in &mut self.texts {
            texts.retain_mut(|(triangle, _)| places[*triangle as usize].is_some_and(|place| {
                *triangle = place;
                true
            }));
        }
    }

    fn finish(mut self) -> Option<(Mesh, PartPaint)> {
        self.close();
        let [color, support, seam, fuzzy, finished] = self.texts.map(|texts| {
            let mut paint = Paint::default();
            texts.iter().for_each(|(triangle, text)| paint.set(*triangle as usize, text));
            paint
        });
        (!self.triangles.is_empty())
            .then_some((Mesh { vertices: self.vertices, triangles: self.triangles }, PartPaint { color, support, seam, fuzzy, finished, texture: None }))
    }
}

struct Split {
    halves: [Option<(Mesh, PartPaint)>; 2],
    flat: Vec<[f64; 2]>,
    rings: Vec<Vec<u32>>,
    open: usize,
}

fn weld(mesh: &Mesh) -> Vec<u32> {
    let mut known: HashMap<[u32; 3], u32, Mixed> = HashMap::default();
    let key = |vertex: &[f32; 3]| vertex.map(|value| (value + 0.0).to_bits());
    mesh.vertices.iter().enumerate().map(|(index, vertex)| *known.entry(key(vertex)).or_insert(index as u32)).collect()
}

fn rings(segments: &[[u32; 2]], flat: &[[f64; 2]]) -> (Vec<Vec<u32>>, usize) {
    let mut from: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut waiting: BTreeMap<[u32; 2], usize> = BTreeMap::new();
    for [start, end] in segments.iter().filter(|[start, end]| start != end) {
        match waiting.get_mut(&[*end, *start]).filter(|count| **count > 0) {
            Some(count) => *count -= 1,
            None => *waiting.entry([*start, *end]).or_default() += 1,
        }
    }
    for ([start, end], count) in &waiting {
        (0..*count).for_each(|_| from.entry(*start).or_default().push(*end));
    }
    let mut into: HashMap<u32, usize> = HashMap::new();
    from.values().flatten().for_each(|end| *into.entry(*end).or_default() += 1);
    let mut starts: Vec<u32> = from.keys().copied().collect();
    starts.sort_by_key(|start| (from[start].len() <= into.get(start).copied().unwrap_or(0), *start));
    let (mut closed, mut chains) = (Vec::new(), Vec::new());
    for start in starts {
        while let Some(first) = from.get_mut(&start).and_then(Vec::pop) {
            let mut path = vec![start, first];
            let mut places: HashMap<u32, usize> = HashMap::from([(start, 0)]);
            loop {
                let at = path[path.len() - 1];
                if let Some(known) = places.get(&at).copied() {
                    let ring: Vec<u32> = path.drain(known + 1..).collect();
                    ring.iter().for_each(|point| {
                        places.remove(point);
                    });
                    places.insert(at, known);
                    if ring.len() >= 3 {
                        closed.push(ring);
                    }
                } else {
                    places.insert(at, path.len() - 1);
                }
                let at = path[path.len() - 1];
                match from.get_mut(&at).and_then(Vec::pop) {
                    Some(next) => path.push(next),
                    None => break,
                }
            }
            if path.len() >= 2 {
                chains.push(path);
            }
        }
    }
    let open = chains.len();
    let away = |a: u32, b: u32| {
        let (a, b) = (flat[a as usize], flat[b as usize]);
        (a[0] - b[0]).hypot(a[1] - b[1])
    };
    while let Some(mut chain) = chains.pop() {
        while !chains.is_empty() {
            let end = chain[chain.len() - 1];
            let nearest = (0..chains.len()).min_by(|a, b| away(end, chains[*a][0]).total_cmp(&away(end, chains[*b][0]))).unwrap_or(0);
            if away(end, chains[nearest][0]) >= away(end, chain[0]) {
                break;
            }
            chain.extend(chains.swap_remove(nearest));
        }
        if chain.len() >= 3 {
            closed.push(chain);
        }
    }
    (closed, open)
}

fn split(mesh: &Mesh, paint: &PartPaint, normal: Point, offset: f64) -> Split {
    let same = weld(mesh);
    let heights: Vec<f64> = mesh.vertices.iter().map(|vertex| dot(vertex.map(f64::from), normal) - offset).collect();
    let layers = [&paint.color, &paint.support, &paint.seam, &paint.fuzzy, &paint.finished];
    let samplers = layers.map(Sampler::new);
    let mut halves = [Half::default(), Half::default()];
    let mut points: Vec<Point> = Vec::new();
    let mut crossings: HashMap<[u32; 2], (u32, f64), Mixed> = HashMap::default();
    let mut segments = Vec::new();
    for (index, triangle) in mesh.triangles.iter().enumerate() {
        let is_up = triangle.map(|vertex| heights[same[vertex as usize] as usize] >= 0.0);
        if is_up[0] == is_up[1] && is_up[1] == is_up[2] {
            let half = &mut halves[usize::from(is_up[0])];
            let corners = triangle.map(|vertex| half.corner(mesh, vertex));
            for (texts, layer) in half.texts.iter_mut().zip(layers) {
                let text = layer.get(index);
                if !text.is_empty() {
                    texts.push((half.triangles.len() as u32, text.to_owned()));
                }
            }
            half.triangles.push(corners);
            continue;
        }
        let alone = (0..3).find(|corner| is_up[*corner] != is_up[(corner + 1) % 3] && is_up[*corner] != is_up[(corner + 2) % 3]).unwrap_or(0);
        let order = [alone, (alone + 1) % 3, (alone + 2) % 3];
        let mut crossing = |a: usize, b: usize| -> (u32, f64) {
            let (from, to) = (same[triangle[a] as usize], same[triangle[b] as usize]);
            let key = [from.min(to), from.max(to)];
            let (point, share) = *crossings.entry(key).or_insert_with(|| {
                let (low, high) = (heights[key[0] as usize], heights[key[1] as usize]);
                let share = (low / (low - high)).clamp(0.0, 1.0);
                let [start, end] = key.map(|vertex| mesh.vertices[vertex as usize].map(f64::from));
                points.push(add(start, scale(subtract(end, start), share)));
                (points.len() as u32 - 1, share)
            });
            (point, if key[0] == from { share } else { 1.0 - share })
        };
        let ((first, first_share), (second, second_share)) = (crossing(order[0], order[1]), crossing(order[0], order[2]));
        let corner = |place: usize| -> [f32; 3] { std::array::from_fn(|index| if index == place { 1.0 } else { 0.0 }) };
        let between = |a: usize, b: usize, share: f64| -> [f32; 3] {
            let (from, to) = (corner(a), corner(b));
            std::array::from_fn(|index| from[index] + (to[index] - from[index]) * share as f32)
        };
        let shares = [corner(order[0]), corner(order[1]), corner(order[2]), between(order[0], order[1], first_share), between(order[0], order[2], second_share)];
        let up = usize::from(is_up[alone]);
        segments.push(if up == 1 { [second, first] } else { [first, second] });
        let depths = layers.map(|layer| {
            let text = layer.get(index);
            if text.len() <= 3 { 0 } else { (text.len() as f64).log(4.0).ceil().clamp(1.0, 6.0) as u8 + 1 }
        });
        for (side, corners) in [(up, [0, 3, 4]), (1 - up, [3, 1, 2]), (1 - up, [3, 2, 4])] {
            let half = &mut halves[side];
            let made = corners.map(|place: usize| match place {
                3 => half.new_corner(&points, first),
                4 => half.new_corner(&points, second),
                place => half.corner(mesh, triangle[order[place]]),
            });
            for (kind, (layer, sampler)) in layers.iter().zip(&samplers).enumerate() {
                let text = layer.get(index);
                if text.is_empty() {
                    continue;
                }
                let new = if depths[kind] == 0 {
                    text.to_owned()
                } else {
                    canvas::tree(depths[kind], |own| {
                        let mixed = std::array::from_fn(|axis| (0..3).map(|corner| shares[corners[corner]][axis] * own[corner]).sum());
                        sampler.color(layer, index, mixed)
                    })
                };
                half.texts[kind].push((half.triangles.len() as u32, new));
            }
            half.triangles.push(made);
        }
    }
    let [across, along] = perpendicular(normal);
    let flat: Vec<[f64; 2]> = points.iter().map(|point| [dot(*point, across), dot(*point, along)]).collect();
    let (rings, open) = rings(&segments, &flat);
    for triangle in polygon::triangulate(&flat, &rings) {
        for (side, half) in halves.iter_mut().enumerate() {
            let [a, b, c] = triangle.map(|point| half.new_corner(&points, point));
            half.triangles.push(if side == 0 { [a, b, c] } else { [a, c, b] });
        }
    }
    Split { halves: halves.map(Half::finish), flat, rings, open }
}

fn cylinder(center: Point, axis: Point, radius: f64, [start, end]: [f64; 2], bevel: f64) -> Mesh {
    let [across, along] = perpendicular(axis);
    let ring = |height: f64, radius: f64| {
        (0..CORNERS).map(move |corner| {
            let (sine, cosine) = (corner as f64 * std::f64::consts::TAU / CORNERS as f64).sin_cos();
            add(center, add(scale(axis, height), add(scale(across, radius * cosine), scale(along, radius * sine))))
        })
    };
    let levels = [(start, radius - bevel), (start + bevel, radius), (end - bevel, radius), (end, radius - bevel)];
    let levels = if bevel > 0.0 { &levels[..] } else { &[(start, radius), (end, radius)] };
    let mut vertices: Vec<[f32; 3]> =
        levels.iter().flat_map(|(height, radius)| ring(*height, *radius)).map(|point| point.map(|value| value as f32)).collect();
    let count = CORNERS as u32;
    let mut triangles = Vec::new();
    for level in 0..levels.len() as u32 - 1 {
        for corner in 0..count {
            let next = (corner + 1) % count;
            let [a, b, c, d] = [level * count + corner, level * count + next, (level + 1) * count + corner, (level + 1) * count + next];
            triangles.extend([[a, b, d], [a, d, c]]);
        }
    }
    let ends = [start, end].map(|height| add(center, scale(axis, height)).map(|value| value as f32));
    vertices.extend(ends);
    let (first, top) = (vertices.len() as u32 - 2, (levels.len() as u32 - 1) * count);
    for corner in 0..count {
        let next = (corner + 1) % count;
        triangles.extend([[first, next, corner], [first + 1, top + corner, top + next]]);
    }
    Mesh { vertices, triangles }
}

fn hit(corners: [Point; 3], from: Point, direction: Point) -> Option<f64> {
    let (u, v) = (subtract(corners[1], corners[0]), subtract(corners[2], corners[0]));
    let p = cross(direction, v);
    let whole = dot(u, p);
    if whole.abs() < 1e-14 {
        return None;
    }
    let away = subtract(from, corners[0]);
    let first = dot(away, p) / whole;
    let q = cross(away, u);
    let second = dot(direction, q) / whole;
    let at = dot(v, q) / whole;
    (first >= -1e-9 && second >= -1e-9 && first + second <= 1.0 + 1e-9 && at > 1e-6).then_some(at)
}

struct Pinned {
    centers: Vec<Point>,
    radius: f64,
    depth: f64,
}

struct Contour {
    flat: Vec<[f64; 2]>,
    rings: Vec<Vec<u32>>,
    transform: Transform,
    normal: Point,
}

fn followed(first: &Transform, second: &Transform) -> Transform {
    let matrix = multiply(&linear(first), &linear(second));
    let offset = turn(std::array::from_fn(|axis| first.0[9 + axis]), &linear(second));
    Transform(std::array::from_fn(|index| matrix.get(index).copied().unwrap_or_else(|| offset[index - 9] + second.0[index])))
}

fn carried_into(mut mesh: Mesh, transform: &Transform) -> Option<Mesh> {
    let back = slicer_editor::shape_change(&Transform(std::array::from_fn(|index| if index < 9 { transform.0[index] } else { 0.0 })), &Transform::IDENTITY)?;
    for vertex in &mut mesh.vertices {
        let away = std::array::from_fn(|axis| f64::from(vertex[axis]) - transform.0[9 + axis]);
        *vertex = turn(away, &back).map(|value| value as f32);
    }
    let [a, b, c, d, e, f, g, h, i] = linear(transform);
    if a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g) < 0.0 {
        mesh.triangles.iter_mut().for_each(|triangle| triangle.swap(1, 2));
    }
    Some(mesh)
}

fn choose_pins(object: &Object, contours: &[Contour], normal: Point, offset: f64, pins: Pins, whole: &Transform) -> Option<Pinned> {
    let [across, along] = perpendicular(normal);
    let mut rings: Vec<Vec<[f64; 2]>> = Vec::new();
    for contour in contours {
        let [own_across, own_along] = perpendicular(contour.normal);
        let start = scale(contour.normal, contour_offset(contour, normal, offset));
        for ring in &contour.rings {
            let whole = ring.iter().map(|point| {
                let [x, y] = contour.flat[*point as usize];
                let point = add(start, add(scale(own_across, x), scale(own_along, y)));
                let point = turn(point, &linear(&contour.transform));
                let point: Point = std::array::from_fn(|axis| point[axis] + contour.transform.0[9 + axis]);
                [dot(point, across), dot(point, along)]
            });
            rings.push(whole.collect());
        }
    }
    let points = || rings.iter().flatten();
    let bounds = |axis: usize| (points().map(|p| p[axis]).fold(f64::INFINITY, f64::min), points().map(|p| p[axis]).fold(f64::NEG_INFINITY, f64::max));
    let (x, y) = (bounds(0), bounds(1));
    if !(x.0 < x.1 && y.0 < y.1) {
        return None;
    }
    let coarse: Vec<Vec<[f64; 2]>> = rings.iter().map(|ring| ring.iter().copied().step_by(ring.len().div_ceil(400)).collect()).collect();
    let room = |at: [f64; 2]| {
        let mut is_inside = false;
        let mut least = f64::INFINITY;
        for ring in &coarse {
            for index in 0..ring.len() {
                let (a, b) = (ring[index], ring[(index + 1) % ring.len()]);
                if (a[1] > at[1]) != (b[1] > at[1]) && at[0] < (b[0] - a[0]) * (at[1] - a[1]) / (b[1] - a[1]) + a[0] {
                    is_inside = !is_inside;
                }
                let (u, v) = ([b[0] - a[0], b[1] - a[1]], [at[0] - a[0], at[1] - a[1]]);
                let share = ((u[0] * v[0] + u[1] * v[1]) / (u[0] * u[0] + u[1] * u[1]).max(1e-18)).clamp(0.0, 1.0);
                least = least.min((v[0] - share * u[0]).hypot(v[1] - share * u[1]));
            }
        }
        if is_inside { least } else { 0.0 }
    };
    const SIDE: usize = 64;
    let step = ((x.1 - x.0).max(y.1 - y.0)) / SIDE as f64;
    let mut places: Vec<([f64; 2], f64)> = Vec::new();
    for row in 0..=((y.1 - y.0) / step) as usize {
        for column in 0..=((x.1 - x.0) / step) as usize {
            let at = [x.0 + (column as f64 + 0.5) * step, y.0 + (row as f64 + 0.5) * step];
            places.push((at, room(at)));
        }
    }
    let widest = places.iter().map(|(_, room)| *room).fold(0.0, f64::max);
    let wall = LEAST_WALL;
    let several = if pins.count > 1 { 0.6 } else { 1.0 };
    let radius = pins.diameter.map_or((widest * 0.5 * several).clamp(1.5, 4.0), |diameter| diameter / 2.0);
    places.retain(|(_, room)| *room >= radius + CLEARANCE + wall);
    let mut chosen: Vec<[f64; 2]> = Vec::new();
    while chosen.len() < pins.count.min(12) {
        let value = |(at, room): &([f64; 2], f64)| {
            let apart = chosen.iter().map(|known| (known[0] - at[0]).hypot(known[1] - at[1])).fold(f64::INFINITY, f64::min);
            if apart < 2.0 * radius + 2.0 * wall { 0.0 } else if chosen.is_empty() && pins.count == 1 { *room } else { (room - radius).min(3.0 * radius) + 0.5 * apart.min(1e6 * radius) }
        };
        let best = if chosen.is_empty() && pins.count > 1 {
            let middle = [(x.0 + x.1) / 2.0, (y.0 + y.1) / 2.0];
            let far = |(at, _): &&([f64; 2], f64)| (at[0] - middle[0]).hypot(at[1] - middle[1]);
            places.iter().max_by(|a, b| far(a).total_cmp(&far(b)))
        } else {
            places.iter().filter(|place| value(place) > 0.0).max_by(|a, b| value(a).total_cmp(&value(b)))
        };
        let Some((at, _)) = best else { break };
        chosen.push(*at);
    }
    let start = scale(normal, offset);
    let centers: Vec<Point> = chosen.iter().map(|at| add(start, add(scale(across, at[0]), scale(along, at[1])))).collect();
    let wanted = (radius * 3.0).clamp(4.0, 10.0);
    let below = wall + BOTTOM;
    let mut free = vec![wanted + below; centers.len()];
    for part in object.parts.iter().filter(|part| part.kind == PartKind::Normal) {
        let transform = followed(&part.transform, whole);
        for triangle in &part.mesh.triangles {
            let corners = triangle.map(|vertex| placed(part.mesh.vertices[vertex as usize], &transform));
            let heights = corners.map(|corner| (dot(corner, normal) - offset).abs());
            if heights.iter().all(|height| *height > wanted + below) {
                continue;
            }
            for (center, free) in centers.iter().zip(&mut free) {
                for rim in 0..5 {
                    let shift = match rim {
                        4 => [0.0; 3],
                        rim => {
                            let (sine, cosine) = (f64::from(rim) * std::f64::consts::FRAC_PI_2).sin_cos();
                            add(scale(across, radius * cosine), scale(along, radius * sine))
                        }
                    };
                    for direction in [normal, scale(normal, -1.0)] {
                        if let Some(at) = hit(corners, add(*center, shift), direction) {
                            *free = free.min(at);
                        }
                    }
                }
            }
        }
    }
    let kept: Vec<(Point, f64)> = centers.into_iter().zip(free).map(|(center, free)| (center, free - below)).filter(|(_, depth)| *depth >= LEAST_DEPTH).collect();
    let depth = kept.iter().map(|(_, depth)| *depth).fold(wanted, f64::min);
    (!kept.is_empty()).then(|| Pinned { centers: kept.into_iter().map(|(center, _)| center).collect(), radius, depth })
}

fn into_part(normal: Point, offset: f64, transform: &Transform) -> (Point, f64) {
    let matrix = &transform.0;
    let own: Point = std::array::from_fn(|row| (0..3).map(|axis| matrix[row * 3 + axis] * normal[axis]).sum());
    let offset = offset - (0..3).map(|axis| matrix[9 + axis] * normal[axis]).sum::<f64>();
    let size = length(own);
    if size > 1e-12 { (scale(own, 1.0 / size), offset / size) } else { (normal, f64::INFINITY) }
}

fn contour_offset(contour: &Contour, normal: Point, offset: f64) -> f64 {
    into_part(normal, offset, &contour.transform).1
}

fn part(name: &str, kind: PartKind, mesh: Mesh) -> Part {
    Part {
        id: PartId(String::new()),
        name: name.to_owned(),
        kind,
        mesh: Arc::new(mesh),
        paint: Arc::default(),
        transform: Transform::IDENTITY,
        color: None,
        overrides: Settings::new(),
        source: None,
    }
}

fn low_and_middle(object: &Object, shape: &Matrix) -> (f64, [f64; 2]) {
    let ([low, high], height) = extent(object, shape);
    (height, [(low[0] + high[0]) / 2.0, (low[1] + high[1]) / 2.0])
}

fn extent(object: &Object, shape: &Matrix) -> ([[f64; 2]; 2], f64) {
    let (mut low, mut high) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for part in object.parts.iter().filter(|part| part.kind == PartKind::Normal) {
        for vertex in &part.mesh.vertices {
            let point = turn(placed(*vertex, &part.transform), shape);
            for axis in 0..3 {
                low[axis] = low[axis].min(point[axis]);
                high[axis] = high[axis].max(point[axis]);
            }
        }
    }
    ([[low[0], low[1]], [high[0], high[1]]], low[2])
}

const HALF_NAMES: [&str; 2] = ["cut lower", "cut upper"];
const PIN_NAME: &str = "cut pin";

fn piece_name(plate: usize, half: &str, number: usize) -> String {
    format!("{half} {plate} {number}")
}

pub fn above(object: &Object, transform: &Transform, height: f64) -> Option<Object> {
    let (normal, offset) = into_part([0.0, 0.0, 1.0], height, transform);
    let mut upper = Object { parts: Vec::new(), ..object.clone() };
    for part in &object.parts {
        let (normal, offset) = into_part(normal, offset, &part.transform);
        let [_, made] = split(&part.mesh, &part.paint, normal, offset).halves;
        let Some((mesh, paint)) = made else { continue };
        upper.parts.push(Part { mesh: Arc::new(mesh), paint: Arc::new(paint), source: None, ..part.clone() });
    }
    upper.parts.iter().any(|part| part.kind == PartKind::Normal).then_some(upper)
}

pub fn cut(document: &Document, piece: &PlacementId, cutting: &Cutting, machines: &[Machine]) -> Result<Cut, CutProblem> {
    let all = || document.plates.iter().flat_map(|plate| &plate.placements);
    let clicked = all().find(|placement| placement.id == *piece).ok_or(CutProblem::NoSuchPiece)?;
    let object = document.objects.get(&clicked.object).ok_or(CutProblem::NoSuchPiece)?;
    let world = unit(cutting.plane.normal).ok_or(CutProblem::Misses)?;
    let (normal, offset) = into_part(world, dot(cutting.plane.point, world), &clicked.transform);
    if !offset.is_finite() {
        return Err(CutProblem::Misses);
    }
    let mut report = CutReport::default();
    let mut halves = [0, 1].map(|side: usize| Object {
        id: ObjectId(HALF_NAMES[side].to_owned()),
        name: cutting.names[side].clone(),
        parts: Vec::new(),
        source: None,
        ..object.clone()
    });
    let mut contours = Vec::new();
    for part in &object.parts {
        let (normal, offset) = into_part(normal, offset, &part.transform);
        let found = split(&part.mesh, &part.paint, normal, offset);
        for (half, made) in halves.iter_mut().zip(found.halves) {
            let Some((mesh, paint)) = made else { continue };
            half.parts.push(Part { mesh: Arc::new(mesh), paint: Arc::new(paint), source: None, ..part.clone() });
        }
        if part.kind == PartKind::Normal {
            report.open_contours += found.open;
            contours.push(Contour { flat: found.flat, rings: found.rings, transform: followed(&part.transform, &clicked.transform), normal });
        }
    }
    if halves.iter().any(|half| half.parts.iter().all(|part| part.kind != PartKind::Normal)) {
        return Err(CutProblem::Misses);
    }
    let pinned = cutting.pins.filter(|pins| pins.count > 0).and_then(|pins| choose_pins(object, &contours, world, dot(cutting.plane.point, world), pins, &clicked.transform));
    let mut pin = None;
    if let Some(pinned) = &pinned {
        let hole = pinned.radius + CLEARANCE;
        let (over, bottom) = (0.2, pinned.depth + BOTTOM);
        for center in &pinned.centers {
            let ranges = [[-bottom, over], [-over, bottom]];
            for (half, range) in halves.iter_mut().zip(ranges) {
                let mesh = carried_into(cylinder(*center, world, hole, range, 0.0), &clicked.transform).ok_or(CutProblem::Misses)?;
                half.parts.push(part(&cutting.names[2], PartKind::Negative, mesh));
            }
        }
        report.pins = pinned.centers.len();
        report.pin_diameter = 2.0 * pinned.radius;
        report.pin_length = 2.0 * pinned.depth;
        let mesh = cylinder([0.0; 3], [0.0, 0.0, 1.0], pinned.radius, [0.0, report.pin_length], 0.4);
        let color = object.parts.iter().find(|part| part.kind == PartKind::Normal).and_then(|part| part.color).unwrap_or(object.color);
        pin = Some(Object {
            id: ObjectId(PIN_NAME.to_owned()),
            color,
            name: cutting.names[2].clone(),
            parts: vec![part(&cutting.names[2], PartKind::Normal, mesh)],
            source: None,
            overrides: Settings::new(),
            reserved_colors: BTreeSet::new(),
            ..object.clone()
        });
    }

    let usual = [if world[2].abs() > 0.7 { Lay::AsItStands } else { Lay::OnTheCut }; 2];
    let lay = cutting.lay.unwrap_or(usual);
    let lay_down = |side: usize, shape: &Matrix| -> Matrix {
        let world = unit(turned_normal(normal, shape)).unwrap_or(DOWN);
        let outward = if side == 0 { world } else { scale(world, -1.0) };
        match lay[side] {
            Lay::AsItStands => *shape,
            Lay::OnTheCut => multiply(shape, &turning(outward, DOWN)),
        }
    };
    let is_lower_up = world[2] < 0.0;
    let stays = usize::from(is_lower_up);
    let moves = 1 - stays;
    let mut commands = Vec::new();
    let used = halves.iter().map(printing).collect::<Vec<_>>();
    let limited = |colors: &BTreeMap<ColorId, SlotIndex>, used: &BTreeSet<ColorId>| -> BTreeMap<ColorId, SlotIndex> {
        colors.iter().filter(|(color, _)| used.contains(color)).map(|(color, slot)| (*color, *slot)).collect()
    };
    for (side, half) in halves.iter().enumerate() {
        let colors = limited(&clicked.color_map, &used[side]).into_keys().collect();
        commands.push(Command::AddObject { name: Some(HALF_NAMES[side].to_owned()), object: Box::new(half.clone()), colors });
    }
    if let Some(pin) = &pin {
        let colors = BTreeSet::from([pin.color]);
        commands.push(Command::AddObject { name: Some(PIN_NAME.to_owned()), object: Box::new(pin.clone()), colors });
    }

    let new = |name: &str| ObjectTarget::New(name.to_owned());
    let mut pieces = Vec::new();
    for (index, plate) in document.plates.iter().enumerate() {
        let own: Vec<&Placement> =
            plate.placements.iter().filter(|placement| placement.object == object.id && share_shape(&placement.transform, &clicked.transform)).collect();
        let Some(model) = own.first() else { continue };
        report.copies += own.len();
        commands.push(Command::RemovePieces { pieces: own.iter().map(|placement| placement.id.clone().into()).collect() });
        let mut tried = document.clone();
        tried.plates[index].placements.retain(|placement| own.iter().all(|gone| gone.id != placement.id));
        let id = halves[stays].id.clone();
        tried.objects.insert(id.clone(), halves[stays].clone());
        for (number, placement) in own.iter().enumerate() {
            let shape = linear(&placement.transform);
            let (old_low, middle) = low_and_middle(object, &shape);
            let turned = lay_down(stays, &shape);
            let (low, center) = if lay[stays] == Lay::AsItStands { (low_and_middle(&halves[stays], &turned).0, middle) } else { low_and_middle(&halves[stays], &turned) };
            let mut transform = Transform(std::array::from_fn(|index| turned.get(index).copied().unwrap_or(placement.transform.0[index])));
            transform.0[9] += middle[0] - center[0];
            transform.0[10] += middle[1] - center[1];
            transform.0[11] += old_low - low;
            let color_map = limited(&placement.color_map, &used[stays]);
            tried.plates[index].placements.push(Placement {
                id: PlacementId(format!("cut {number}")),
                object: id.clone(),
                transform: transform.clone(),
                printable: placement.printable,
                color_map: color_map.clone(),
            });
            pieces.push(Command::AddPiece { name: Some(piece_name(index, HALF_NAMES[stays], number)), plate: Some(plate.id.clone().into()), object: new(HALF_NAMES[stays]), transform, color_map });
        }
        let resting = |object: &Object, shape: Matrix| {
            let (low, _) = low_and_middle(object, &shape);
            Transform(std::array::from_fn(|index| shape.get(index).copied().unwrap_or(if index == 11 { -low } else { 0.0 })))
        };
        let count = own.len() as u32;
        let mut wanted = vec![Wanted {
            transform: resting(&halves[moves], lay_down(moves, &linear(&model.transform))),
            object: halves[moves].clone(),
            colors: limited(&model.color_map, &used[moves]),
            count,
        }];
        if let Some(pin) = &pin {
            let colors = limited(&model.color_map, &BTreeSet::from([pin.color]));
            wanted.push(Wanted { transform: Transform::IDENTITY, object: pin.clone(), colors, count: count * report.pins as u32 });
        }
        let (target, found) = match find_room(&tried, machines, &plate.id, &wanted) {
            Ok(found) => (Named::from(plate.id.clone()), found),
            Err(_) => {
                let empty = PlateId("cut plate".to_owned());
                let copy = slicer_model::Plate { id: empty.clone(), placements: Vec::new(), ..tried.plates[index].clone() };
                tried.plates.push(copy);
                let found = find_room(&tried, machines, &empty, &wanted).unwrap_or_else(|_| {
                    report.is_too_large = true;
                    side_by_side(&wanted, bed(document, plate, machines))
                });
                let name = format!("cut plate {index}");
                pieces.push(Command::DuplicatePlate {
                    name: Some(name.clone()),
                    plate: plate.id.clone().into(),
                    at: None,
                    label: cutting.new_plate.clone(),
                    with_pieces: false,
                });
                report.plates_added += 1;
                (Named::New(name), found)
            }
        };
        let of_others = |command: &Command| match command {
            Command::SetTransforms { transforms } => Command::SetTransforms {
                transforms: transforms.iter().filter(|(piece, _)| all().any(|known| Named::from(known.id.clone()) == *piece)).cloned().collect(),
            },
            other => other.clone(),
        };
        let moved: BTreeMap<String, Transform> = found
            .moves
            .iter()
            .filter_map(|command| if let Command::SetTransforms { transforms } = command { Some(transforms) } else { None })
            .flatten()
            .filter_map(|(piece, transform)| if let Named::Existing(id) = piece { Some((id.0.clone(), transform.clone())) } else { None })
            .collect();
        let start = pieces.len().saturating_sub(own.len());
        if !moved.is_empty() {
            for (number, command) in pieces[start..].iter_mut().enumerate() {
                if let (Command::AddPiece { transform, .. }, Some(new)) = (command, moved.get(&format!("cut {number}"))) {
                    *transform = new.clone();
                }
            }
        }
        pieces.extend(found.moves.iter().map(of_others));
        for ((wanted, transforms), name) in wanted.iter().zip(found.transforms).zip([HALF_NAMES[moves], PIN_NAME]) {
            pieces.extend(transforms.into_iter().enumerate().map(|(number, transform)| Command::AddPiece {
                name: Some(piece_name(index, name, number)),
                plate: Some(target.clone()),
                object: new(name),
                transform,
                color_map: wanted.colors.clone(),
            }));
        }
        for (number, _) in own.iter().enumerate().filter(|(_, placement)| !placement.printable) {
            let pins = (0..report.pins).map(|pin| (PIN_NAME, number * report.pins + pin));
            pieces.extend(HALF_NAMES.map(|name| (name, number)).into_iter().chain(pins).map(|(name, number)| Command::SetPrintable {
                piece: Named::New(piece_name(index, name, number)),
                printable: false,
            }));
        }
    }
    commands.extend(pieces);

    let unit_of = |name: &str| UnitTarget::OfObject(new(name));
    let old = document.units.values().find(|unit| unit.members.iter().any(|member| member.object == object.id));
    let quantity = old.and_then(|unit| unit.members.iter().find(|member| member.object == object.id)).map_or(1, |member| member.quantity.get());
    let mut amounts = vec![(HALF_NAMES[0], quantity), (HALF_NAMES[1], quantity)];
    amounts.extend(pin.is_some().then_some((PIN_NAME, quantity * report.pins as u32)));
    for (name, amount) in amounts.iter().filter(|(_, amount)| *amount > 1) {
        if let Some(quantity) = NonZeroU32::new(*amount) {
            commands.push(Command::SetMemberQuantity { object: new(name), quantity });
        }
    }
    let rest = amounts[1..].iter().map(|(name, _)| unit_of(name)).collect();
    commands.push(Command::JoinUnits { into: unit_of(HALF_NAMES[0]), units: rest, positions: Vec::new() });
    if let Some(other) = old.and_then(|unit| unit.members.iter().find(|member| member.object != object.id)) {
        let into = UnitTarget::OfObject(other.object.clone().into());
        commands.push(Command::LeaveUnit { name: None, object: object.id.clone().into() });
        commands.push(Command::JoinUnits { into, units: vec![unit_of(HALF_NAMES[0])], positions: Vec::new() });
    }
    Ok(Cut { commands, report, halves })
}

fn bed(document: &Document, plate: &slicer_model::Plate, machines: &[Machine]) -> [f64; 2] {
    let model = value(&document.profiles, &plate.settings.printer, "printer_model").map(first);
    let own = machines.iter().find(|machine| Some(&machine.id) == plate.machine.as_ref() || Some(machine.printer_model.as_str()) == model);
    own.map_or([256.0; 2], |machine| [f64::from(machine.bed[0]), f64::from(machine.bed[1])])
}

fn side_by_side(wanted: &[Wanted], bed: [f64; 2]) -> Placed {
    let mut right = 0.0;
    let place = |wanted: &Wanted, right: &mut f64| {
        let shape = linear(&wanted.transform);
        let ([low, high], _) = extent(&wanted.object, &shape);
        let mut transform = wanted.transform.clone();
        transform.0[9] = *right + (bed[0] - low[0] - high[0]) / 2.0;
        transform.0[10] = (bed[1] - low[1] - high[1]) / 2.0;
        *right += high[0] - low[0] + 5.0;
        transform
    };
    let transforms = wanted.iter().map(|wanted| (0..wanted.count).map(|_| place(wanted, &mut right)).collect()).collect();
    Placed { moves: Vec::new(), transforms }
}

fn turned_normal(normal: Point, shape: &Matrix) -> Point {
    let row = |index: usize| -> Point { std::array::from_fn(|axis| shape[index * 3 + axis]) };
    let sides = [cross(row(1), row(2)), cross(row(2), row(0)), cross(row(0), row(1))];
    let sign = if dot(row(0), sides[0]) < 0.0 { -1.0 } else { 1.0 };
    (0..3).map(|index| scale(sides[index], normal[index] * sign)).fold([0.0; 3], add)
}
