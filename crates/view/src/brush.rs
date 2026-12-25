use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use glam::{DAffine3, DVec2, DVec3, Vec3};
use slicer_mcp::{Area, BrushAction, BrushProblem, BrushRequest, Brushed, Control};
use slicer_model::{ColorId, Object, Paint, PartKind};
use slicer_package::paint::{Node, Tree, decode, encode};

use crate::geometry::Geometry;
use crate::studio;
use crate::picture::{PictureMap, Shown};

const DISC_DETAIL: f64 = 0.08;
const AREA_DETAIL: f64 = 0.12;
const DEEPEST: usize = 12;
const MOST_POINTS: usize = 3000;

type Corners = [Vec3; 3];
type Inside<'a> = Box<dyn Fn(usize, Vec3) -> bool + 'a>;
type Recolor<'a> = Box<dyn Fn(Vec3, u8) -> u8 + 'a>;

struct Selection<'a> {
    shown: usize,
    triangles: Vec<usize>,
    inside: Inside<'a>,
    smallest: f64,
    detail: f64,
}

struct Leaves {
    whole: Vec<bool>,
    partly: HashMap<usize, Vec<Corners>>,
}

impl Leaves {
    fn new(geometry: &Geometry, triangles: usize, is_chosen: impl Fn(usize) -> bool) -> Self {
        let mut counts = vec![[0u32; 2]; triangles];
        for leaf in 0..geometry.levels[0].regions.len() {
            let count = &mut counts[geometry.triangle(leaf)];
            count[0] += 1;
            count[1] += u32::from(is_chosen(leaf));
        }
        let mut partly: HashMap<usize, Vec<Corners>> = HashMap::new();
        let is_partly = |triangle: usize| counts[triangle][1] > 0 && counts[triangle][1] < counts[triangle][0];
        for leaf in (0..geometry.levels[0].regions.len()).filter(|leaf| is_partly(geometry.triangle(*leaf)) && is_chosen(*leaf)) {
            partly.entry(geometry.triangle(leaf)).or_default().push(geometry.corners(0, leaf));
        }
        Self { whole: counts.iter().map(|[all, chosen]| *chosen > 0 && all == chosen).collect(), partly }
    }

    fn triangles(&self) -> Vec<usize> {
        (0..self.whole.len()).filter(|triangle| self.whole[*triangle] || self.partly.contains_key(triangle)).collect()
    }

    fn has(&self, triangle: usize, point: Vec3) -> bool {
        self.whole[triangle] || self.partly.get(&triangle).is_some_and(|leaves| leaves.iter().any(|corners| covers(corners, point)))
    }
}

fn covers(corners: &Corners, point: Vec3) -> bool {
    let normal = (corners[1] - corners[0]).cross(corners[2] - corners[0]);
    (0..3).all(|side| {
        let (from, to) = (corners[side], corners[(side + 1) % 3]);
        (to - from).cross(point - from).dot(normal) >= -1e-6 * normal.length_squared()
    })
}

fn split(corners: &Corners, children: u8, special_side: u8) -> Vec<Corners> {
    let v: Corners = std::array::from_fn(|index| corners[(usize::from(special_side) + index) % 3]);
    let middle = |first: Vec3, second: Vec3| (first + second) * 0.5;
    match children {
        2 => {
            let m = middle(v[2], v[1]);
            vec![[v[0], v[1], m], [m, v[2], v[0]]]
        }
        3 => {
            let (m, n) = (middle(v[1], v[0]), middle(v[0], v[2]));
            vec![[v[0], m, n], [m, v[1], n], [v[1], v[2], n]]
        }
        _ => {
            let (a, b, c) = (middle(v[1], v[0]), middle(v[2], v[1]), middle(v[0], v[2]));
            vec![[v[0], a, c], [a, v[1], b], [b, v[2], c], [a, b, c]]
        }
    }
}

struct Repainter<'a> {
    change: &'a dyn Fn(Vec3, u8) -> u8,
    transform: DAffine3,
    base: u8,
    smallest: f64,
    detail: f64,
    changed: BTreeMap<(u8, u8), f64>,
    points: Vec<[f64; 3]>,
}

impl Repainter<'_> {
    fn walk(&mut self, corners: &Corners, nodes: &mut impl Iterator<Item = Node>, result: &mut Vec<Node>) {
        match nodes.next() {
            None => self.refine(corners, 0, 0, result),
            Some(Node::Leaf(state)) => self.refine(corners, state, 0, result),
            Some(Node::Split { children, special_side }) => {
                let start = result.len();
                result.push(Node::Split { children, special_side });
                for child in split(corners, children, special_side).iter().rev() {
                    self.walk(child, nodes, result);
                }
                join(result, start);
            }
        }
    }

    fn refine(&mut self, corners: &Corners, state: u8, depth: usize, result: &mut Vec<Node>) {
        let [a, b, c] = *corners;
        let center = (a + b + c) / 3.0;
        let near = |point: Vec3| point + (center - point) * 0.02;
        let samples = [a, b, c, (a + b) * 0.5, (b + c) * 0.5, (c + a) * 0.5].map(|point| (self.change)(near(point), state));
        let middle = (self.change)(center, state);
        let placed = corners.map(|corner| self.transform.transform_vector3(corner.as_dvec3()));
        let longest = (0..3).map(|side| placed[side].distance(placed[(side + 1) % 3])).fold(0.0, f64::max);
        let is_even = samples.iter().all(|sample| *sample == middle);
        let limit = if is_even { self.smallest } else { self.detail };
        if longest <= limit || depth >= DEEPEST {
            let shown = |state: u8| if state == 0 { self.base } else { state };
            if shown(middle) != shown(state) {
                let area = (placed[1] - placed[0]).cross(placed[2] - placed[0]).length() * 0.5;
                *self.changed.entry((shown(state), shown(middle))).or_default() += area;
                self.points.push(self.transform.transform_point3(center.as_dvec3()).to_array());
                result.push(Node::Leaf(middle));
            } else {
                result.push(Node::Leaf(state));
            }
            return;
        }
        let start = result.len();
        result.push(Node::Split { children: 4, special_side: 0 });
        for child in split(corners, 4, 0).iter().rev() {
            self.refine(child, state, depth + 1, result);
        }
        join(result, start);
    }
}

fn join(nodes: &mut Vec<Node>, start: usize) {
    if let Some(Node::Leaf(state)) = nodes.get(start + 1).copied()
        && nodes[start + 1..].iter().all(|node| *node == Node::Leaf(state))
    {
        nodes.truncate(start);
        nodes.push(Node::Leaf(state));
    }
}

struct Spot3 {
    shown: usize,
    leaf: usize,
    center: DVec3,
    normal: DVec3,
    right: DVec3,
    up: DVec3,
}

fn normal(corners: &[DVec3; 3]) -> DVec3 {
    (corners[1] - corners[0]).cross(corners[2] - corners[0])
}

struct Brush<'a> {
    map: &'a PictureMap,
    request: &'a BrushRequest,
}

impl<'a> Brush<'a> {
    fn is_own(&self, shown: &Shown) -> bool {
        shown.object == self.request.object.id
    }

    fn part(&self, shown: &Shown) -> Option<usize> {
        self.request.object.parts.iter().position(|part| part.id == shown.part)
    }

    fn mesh_triangles(&self, shown: usize) -> &'a [[u32; 3]] {
        self.part(&self.map.shown[shown]).map_or(&[], |part| &self.request.object.parts[part].mesh.triangles)
    }

    fn placed(&self, shown: usize, triangle: usize) -> [DVec3; 3] {
        let (own, triangles) = (&self.map.shown[shown], self.mesh_triangles(shown));
        let mut corners = triangles[triangle];
        if own.transform.matrix3.determinant() < 0.0 {
            corners.swap(1, 2);
        }
        corners.map(|vertex| own.transform.transform_point3(Vec3::from(own.geometry.positions[vertex as usize]).as_dvec3()))
    }

    fn hit(&self, pixel: [f64; 2]) -> Result<(usize, usize, DVec3), BrushProblem> {
        let (shown, leaf, point) = self.map.hit(pixel[0], pixel[1]).ok_or(BrushProblem::NothingThere)?;
        if self.is_own(&self.map.shown[shown]) { Ok((shown, leaf, point)) } else { Err(BrushProblem::OtherPiece) }
    }

    fn spot(&self, pixel: [f64; 2], radius: f64) -> Result<Spot3, BrushProblem> {
        let (shown, leaf, center) = self.hit(pixel)?;
        let own = &self.map.shown[shown];
        let camera = self.map.panel_at(pixel[0], pixel[1]).ok_or(BrushProblem::NothingThere)?.camera;
        let mut sum = DVec3::ZERO;
        let mut add = |triangle: usize| {
            let corners = self.placed(shown, triangle);
            let direction = normal(&corners);
            let middle = (corners[0] + corners[1] + corners[2]) / 3.0;
            if direction.dot(camera.eye - middle) > 0.0 {
                sum += direction;
            }
        };
        add(own.geometry.triangle(leaf));
        self.close(shown, center, radius).into_iter().for_each(&mut add);
        let normal = sum.normalize_or(-camera.forward());
        let right = (camera.right() - normal * camera.right().dot(normal)).normalize_or(normal.any_orthonormal_vector());
        Ok(Spot3 { shown, leaf, center, normal, right, up: normal.cross(right) })
    }

    fn close(&self, shown: usize, center: DVec3, radius: f64) -> Vec<usize> {
        let (low, high) = (center - radius, center + radius);
        let own = &self.map.shown[shown];
        let place = |vertex: u32| own.transform.transform_point3(Vec3::from(own.geometry.positions[vertex as usize]).as_dvec3());
        let is_close = |triangle: &[u32; 3]| {
            let [a, b, c] = triangle.map(place);
            a.min(b).min(c).cmple(high).all() && a.max(b).max(c).cmpge(low).all()
        };
        let triangles = self.mesh_triangles(shown).iter().enumerate();
        triangles.filter(|(_, triangle)| is_close(triangle)).map(|(index, _)| index).collect()
    }

    fn connected(&self, shown: usize, among: &[usize], from: usize, may_cross: impl Fn(usize, usize) -> bool) -> HashSet<usize> {
        let positions = &self.map.shown[shown].geometry.positions;
        let triangles = self.mesh_triangles(shown);
        let key = |vertex: u32| positions[vertex as usize].map(|value| (value + 0.0).to_bits());
        let edges = |triangle: usize| {
            let corners = triangles[triangle].map(key);
            (0..3).map(move |side| {
                let (first, second) = (corners[side], corners[(side + 1) % 3]);
                if first < second { (first, second) } else { (second, first) }
            })
        };
        let mut beside: HashMap<_, Vec<usize>> = HashMap::with_capacity(among.len() * 2);
        for triangle in among {
            edges(*triangle).for_each(|edge| beside.entry(edge).or_default().push(*triangle));
        }
        let mut found = HashSet::from([from]);
        let mut open = vec![from];
        while let Some(triangle) = open.pop() {
            for other in edges(triangle).filter_map(|edge| beside.get(&edge)).flatten() {
                if !found.contains(other) && may_cross(triangle, *other) {
                    found.insert(*other);
                    open.push(*other);
                }
            }
        }
        found
    }

    fn disc(&self, pixel: [f64; 2], millimeters: f64) -> Result<(Spot3, Selection<'a>), BrushProblem> {
        let radius = millimeters / 2.0;
        let spot = self.spot(pixel, radius)?;
        let own = &self.map.shown[spot.shown];
        let faces = |triangle: usize| normal(&self.placed(spot.shown, triangle)).dot(spot.normal) > 0.0;
        let among: Vec<usize> = self.close(spot.shown, spot.center, radius * 1.3).into_iter().filter(|triangle| faces(*triangle)).collect();
        let found = self.connected(spot.shown, &among, own.geometry.triangle(spot.leaf), |_, _| true);
        let (transform, center, axis) = (own.transform, spot.center, spot.normal);
        let inside = move |_: usize, point: Vec3| {
            let offset = transform.transform_point3(point.as_dvec3()) - center;
            let height = offset.dot(axis);
            height.abs() <= radius.max(0.5) && (offset - axis * height).length_squared() <= radius * radius
        };
        let mut triangles: Vec<usize> = found.into_iter().collect();
        triangles.sort_unstable();
        let detail = DISC_DETAIL.min(millimeters / 12.0);
        Ok((spot, Selection { shown: spot_shown(own, self.map), triangles, inside: Box::new(inside), smallest: millimeters / 4.0, detail }))
    }

    fn leaves(&self, shown: usize, regions: &[u32]) -> Selection<'a> {
        let own = &self.map.shown[shown];
        let mut chosen = vec![false; own.geometry.regions.slots.len()];
        regions.iter().for_each(|region| chosen[*region as usize] = true);
        let geometry = &own.geometry;
        let is_chosen = |leaf: usize| chosen[geometry.levels[0].regions[leaf] as usize];
        let leaves = Leaves::new(geometry, self.mesh_triangles(shown).len(), is_chosen);
        let triangles = leaves.triangles();
        Selection { shown, triangles, inside: Box::new(move |triangle, point| leaves.has(triangle, point)), smallest: f64::MAX, detail: AREA_DETAIL }
    }

    fn touching(&self, pixel: [f64; 2]) -> Result<(usize, Vec<u32>), BrushProblem> {
        let (shown, leaf, _) = self.hit(pixel)?;
        let own = &self.map.shown[shown];
        Ok((shown, own.geometry.regions.connected(&own.colors.0, own.geometry.levels[0].regions[leaf])))
    }

    fn around(&self, shown: usize, together: &[u32], areas: &[f64]) -> Option<u8> {
        let own = &self.map.shown[shown];
        let inside: HashSet<u32> = together.iter().copied().collect();
        let outside = together.iter().flat_map(|region| own.geometry.regions.beside(*region)).filter(|other| !inside.contains(other));
        let largest = outside.max_by(|first, second| areas[**first as usize].total_cmp(&areas[**second as usize]))?;
        u8::try_from(own.colors.0[*largest as usize]).ok()
    }

    fn areas(&self, shown: usize) -> Vec<f64> {
        let own = &self.map.shown[shown];
        let mut areas = vec![0.0; own.geometry.regions.slots.len()];
        for (leaf, region) in own.geometry.levels[0].regions.iter().enumerate() {
            let corners = own.geometry.corners(0, leaf).map(|corner| own.transform.transform_vector3(corner.as_dvec3()));
            areas[*region as usize] += normal(&corners).length() * 0.5;
        }
        areas
    }

    fn numbered(&self, numbers: &[usize]) -> Result<Vec<(usize, Vec<u32>)>, BrushProblem> {
        let find = |number: &usize| {
            let spot = self.map.legend.spots.iter().find(|spot| spot.number == *number).ok_or(BrushProblem::NoSuchSpot(*number))?;
            if spot.object != self.request.object.id {
                return Err(BrushProblem::OtherPiece);
            }
            let shown = self.map.shown.iter().position(|shown| shown.object == spot.object && shown.part == spot.part);
            Ok((shown.ok_or(BrushProblem::NothingThere)?, spot.regions.clone()))
        };
        numbers.iter().map(find).collect()
    }

    fn blend(&self) -> Result<Vec<(Selection<'a>, u8)>, BrushProblem> {
        let groups = match &self.request.area {
            Area::Spots(numbers) => self.numbered(numbers)?,
            Area::Touching(pixel) => vec![self.touching(*pixel)?],
            _ => return Err(BrushProblem::WrongArea),
        };
        let mut areas: HashMap<usize, Vec<f64>> = HashMap::new();
        let mut result = Vec::new();
        for (shown, regions) in groups {
            let sizes = areas.entry(shown).or_insert_with(|| self.areas(shown));
            if let Some(color) = self.around(shown, &regions, sizes) {
                result.push((self.leaves(shown, &regions), color));
            }
        }
        if result.is_empty() { Err(BrushProblem::NoSpotThere) } else { Ok(result) }
    }

    fn select(&self) -> Result<Vec<Selection<'a>>, BrushProblem> {
        let found = match &self.request.area {
            Area::Spots(numbers) => self.numbered(numbers)?.into_iter().map(|(shown, regions)| self.leaves(shown, &regions)).collect(),
            Area::Touching(pixel) => {
                let (shown, regions) = self.touching(*pixel)?;
                vec![self.leaves(shown, &regions)]
            }
            _ => return Err(BrushProblem::WrongArea),
        };
        if found.iter().all(|selection: &Selection| selection.triangles.is_empty()) { Err(BrushProblem::NothingThere) } else { Ok(found) }
    }

    fn copy(&self, from: [f64; 2], mirrored: bool) -> Result<(Selection<'a>, Recolor<'a>), BrushProblem> {
        let Area::At { pixel: center, millimeters } = &self.request.area else { return Err(BrushProblem::WrongArea) };
        let (target, selection) = self.disc(*center, *millimeters)?;
        let (source, area) = self.disc(from, *millimeters)?;
        let own = &self.map.shown[source.shown];
        let near: HashSet<usize> = area.triangles.iter().copied().collect();
        let radius = millimeters * 0.65;
        let flat = move |point: DVec3| DVec2::new((point - source.center).dot(source.right), (point - source.center).dot(source.up));
        let mut leaves: Vec<([DVec2; 3], u8)> = Vec::new();
        for leaf in (0..own.geometry.levels[0].regions.len()).filter(|leaf| near.contains(&own.geometry.triangle(*leaf))) {
            let corners = own.geometry.corners(0, leaf).map(|corner| flat(own.transform.transform_point3(corner.as_dvec3())));
            if corners.iter().any(|corner| corner.length() <= radius * 1.5) {
                let color = own.colors.0[own.geometry.levels[0].regions[leaf] as usize];
                leaves.push((corners, u8::try_from(color).unwrap_or(0)));
            }
        }
        let transform = self.map.shown[target.shown].transform;
        let recolor = move |point: Vec3, state: u8| {
            let offset = transform.transform_point3(point.as_dvec3()) - target.center;
            let across = offset.dot(target.right);
            let wanted = DVec2::new(if mirrored { -across } else { across }, offset.dot(target.up));
            let covers = |corners: &[DVec2; 3]| {
                let side = |a: DVec2, b: DVec2| (b - a).perp_dot(wanted - a);
                let sides = [side(corners[0], corners[1]), side(corners[1], corners[2]), side(corners[2], corners[0])];
                sides.iter().all(|side| *side >= 0.0) || sides.iter().all(|side| *side <= 0.0)
            };
            leaves.iter().find(|(corners, _)| covers(corners)).map_or(state, |(_, color)| *color)
        };
        Ok((selection, Box::new(recolor)))
    }
}

fn spot_shown(own: &Shown, map: &PictureMap) -> usize {
    map.shown.iter().position(|shown| std::ptr::eq(shown, own)).unwrap_or(0)
}

fn base(object: &Object, part: usize) -> u8 {
    object.parts[part].color.filter(|color| color.0 != 0).unwrap_or(object.color).0
}

pub fn brush(map: &PictureMap, request: &BrushRequest, control: &Control) -> Result<Brushed, BrushProblem> {
    if !map.shown.iter().any(|shown| shown.object == request.object.id) {
        return Err(BrushProblem::OtherPiece);
    }
    let is_by_shape = match request.area {
        Area::Parts(_) | Area::Line { .. } => true,
        Area::At { .. } => !matches!(request.action, BrushAction::Copy { .. }),
        _ => false,
    };
    let is_known = is_by_shape && map.has_shape(&request.object, &request.placement);
    if !is_known && !map.is_current(&request.object, &request.placement) {
        return Err(BrushProblem::PieceChanged);
    }
    if let Some(done) = studio::paint(map, request, control) {
        return done;
    }
    let brush = Brush { map, request };
    let only = &request.only_on;
    let steps: Vec<(Selection, Recolor)> = match &request.action {
        BrushAction::Color(color) => {
            let color = color.0;
            brush.select()?.into_iter().map(|selection| (selection, Box::new(move |_, _| color) as Recolor)).collect()
        }
        BrushAction::Erase => brush.select()?.into_iter().map(|selection| (selection, Box::new(|_, _| 0u8) as Recolor)).collect(),
        BrushAction::BlendIn => brush.blend()?.into_iter().map(|(selection, color)| (selection, Box::new(move |_, _| color) as Recolor)).collect(),
        BrushAction::Copy { from, mirrored } => vec![brush.copy(*from, *mirrored)?],
        BrushAction::Stick { .. } | BrushAction::Smooth | BrushAction::Clean { .. } => return Err(BrushProblem::WrongArea),
    };
    let mut paints: BTreeMap<usize, Paint> = BTreeMap::new();
    let mut result = Brushed::default();
    let mut changed: BTreeMap<(u8, u8), f64> = BTreeMap::new();
    for (selection, recolor) in &steps {
        let own = &map.shown[selection.shown];
        let Some(part) = brush.part(own) else { continue };
        let base = base(&request.painted, part);
        let paint = paints.entry(part).or_insert_with(|| request.painted.parts[part].paint.color.clone());
        let mesh = &request.object.parts[part].mesh;
        for triangle in &selection.triangles {
            let change = |point: Vec3, state: u8| {
                let shown = if state == 0 { base } else { state };
                let is_wanted = only.is_empty() || only.contains(&ColorId(shown));
                if is_wanted && (selection.inside)(*triangle, point) { recolor(point, state) } else { state }
            };
            let mut repainter = Repainter {
                change: &change,
                transform: own.transform,
                base,
                smallest: selection.smallest,
                detail: selection.detail,
                changed: BTreeMap::new(),
                points: Vec::new(),
            };
            let corners = mesh.triangles[*triangle].map(|vertex| Vec3::from(mesh.vertices[vertex as usize]));
            let tree = decode(paint.get(*triangle)).unwrap_or_default();
            let mut nodes = Vec::new();
            repainter.walk(&corners, &mut tree.nodes().iter().copied(), &mut nodes);
            if repainter.changed.is_empty() {
                continue;
            }
            if let Ok(tree) = Tree::from_nodes(nodes) {
                paint.set(*triangle, &encode(&tree));
                repainter.changed.into_iter().for_each(|(colors, area)| *changed.entry(colors).or_default() += area);
                result.points.extend(repainter.points);
            }
        }
    }
    let step = (result.points.len() / MOST_POINTS).max(1);
    result.points = result.points.into_iter().step_by(step).collect();
    result.changed = changed.into_iter().map(|((from, to), area)| (ColorId(from), ColorId(to), area)).collect();
    result.parts = paints.into_iter().collect();
    Ok(result)
}

pub(crate) fn is_same_shape(first: &Object, second: &Object) -> bool {
    let shapes = |object: &Object| object.parts.iter().filter(|part| part.kind == PartKind::Normal).map(|part| (part.id.clone(), Arc::as_ptr(&part.mesh), part.transform.clone())).collect::<Vec<_>>();
    first.id == second.id && shapes(first) == shapes(second)
}

pub(crate) fn is_same_piece(first: &Object, second: &Object) -> bool {
    let printed = |object: &Object| object.parts.iter().filter(|part| part.kind == PartKind::Normal).cloned().collect::<Vec<_>>();
    let (first_parts, second_parts) = (printed(first), printed(second));
    first.id == second.id
        && first.color == second.color
        && first_parts.len() == second_parts.len()
        && first_parts.iter().zip(&second_parts).all(|(first, second)| {
            first.id == second.id
                && first.color == second.color
                && first.transform == second.transform
                && Arc::ptr_eq(&first.mesh, &second.mesh)
                && (Arc::ptr_eq(&first.paint, &second.paint) || first.paint.color == second.paint.color)
        })
}


#[cfg(test)]
mod tests;
