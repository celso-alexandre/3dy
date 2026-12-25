use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::{Arc, Mutex, PoisonError};

use glam::{DAffine3, DMat3, DVec3, Vec3};
use slicer_model::{Mesh, Paint};
use slicer_package::paint::{Node, Tree, decode, encode};

use crate::camera::Bounds;
use crate::region::{Regions, weld};
use crate::simplify::simplify;

const ROUGH: [usize; 2] = [400_000, 100_000];
const CAREFUL: [usize; 3] = [25_000, 6_000, 1_500];
const CHUNK: usize = 128;

#[derive(Default)]
pub struct Level {
    pub indices: Vec<u32>,
    pub regions: Vec<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub depth: f64,
    pub region: u32,
    pub leaf: usize,
}

pub struct Geometry {
    pub positions: Vec<[f32; 3]>,
    pub levels: Vec<Level>,
    pub regions: Regions,
    pub minimum: [f32; 3],
    pub maximum: [f32; 3],
    chunks: Vec<[[f32; 3]; 2]>,
    leaves: Vec<u32>,
    sources: Vec<u32>,
    split_by: Paint,
    extents: Mutex<Vec<(DMat3, Bounds)>>,
}

#[derive(Default)]
struct Draft {
    positions: Vec<[f32; 3]>,
    indices: Vec<u32>,
    states: Vec<u8>,
    owners: Vec<u32>,
    owner: u32,
    middles: Vec<(u32, u32, u32)>,
}

impl Draft {
    fn split(&mut self, corners: [u32; 3], nodes: &mut impl Iterator<Item = Node>) {
        let (children, special_side) = match nodes.next() {
            None => (0, 0),
            Some(Node::Leaf(state)) => return self.leaf(corners, state),
            Some(Node::Split { children, special_side }) => (children, usize::from(special_side)),
        };
        let v: [u32; 3] = std::array::from_fn(|index| corners[(special_side + index) % 3]);
        let children: Vec<[u32; 3]> = match children {
            0 => return self.leaf(corners, 0),
            2 => {
                let m = self.middle(v[2], v[1]);
                vec![[v[0], v[1], m], [m, v[2], v[0]]]
            }
            3 => {
                let (m, n) = (self.middle(v[1], v[0]), self.middle(v[0], v[2]));
                vec![[v[0], m, n], [m, v[1], n], [v[1], v[2], n]]
            }
            _ => {
                let (a, b, c) = (self.middle(v[1], v[0]), self.middle(v[2], v[1]), self.middle(v[0], v[2]));
                vec![[v[0], a, c], [a, v[1], b], [b, v[2], c], [a, b, c]]
            }
        };
        for child in children.into_iter().rev() {
            self.split(child, nodes);
        }
    }

    fn leaf(&mut self, corners: [u32; 3], state: u8) {
        self.indices.extend(corners);
        self.states.push(state);
        self.owners.push(self.owner);
    }

    fn middle(&mut self, first: u32, second: u32) -> u32 {
        let (p, q) = (self.positions[first as usize], self.positions[second as usize]);
        self.positions.push(std::array::from_fn(|axis| (p[axis] + q[axis]) * 0.5));
        let new = self.positions.len() as u32 - 1;
        self.middles.push((new, first, second));
        new
    }
}

struct Trees(Vec<Tree>);

impl Trees {
    fn of(paint: &Paint) -> Self {
        let read = |text: &str| decode(text).unwrap_or_default();
        Self(std::iter::once(Tree::default()).chain(paint.texts().map(read)).collect())
    }
    fn at(&self, paint: &Paint, triangle: usize) -> &Tree {
        &self.0[paint.position(triangle)]
    }
}

fn leaf_states(tree: &Tree) -> impl Iterator<Item = u8> {
    let whole = tree.nodes().is_empty().then_some(0);
    whole.into_iter().chain(tree.nodes().iter().filter_map(|node| match node {
        Node::Leaf(state) => Some(*state),
        Node::Split { .. } => None,
    }))
}

fn same_splits(first: &Tree, second: &Tree) -> bool {
    let is_whole = |tree: &Tree| tree.nodes().len() <= 1;
    if is_whole(first) || is_whole(second) {
        return is_whole(first) && is_whole(second);
    }
    first.nodes().len() == second.nodes().len()
        && first.nodes().iter().zip(second.nodes()).all(|pair| match pair {
            (Node::Leaf(_), Node::Leaf(_)) => true,
            (first, second) => first == second,
        })
}

#[derive(Clone, Copy, Default)]
struct Mixer(u64);

impl Hasher for Mixer {
    fn finish(&self) -> u64 {
        self.0 ^ self.0 >> 29
    }
    fn write(&mut self, bytes: &[u8]) {
        bytes.iter().for_each(|byte| self.write_u32(u32::from(*byte)));
    }
    fn write_u32(&mut self, value: u32) {
        self.0 = (self.0.rotate_left(23) ^ u64::from(value)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
}

type Mixed = BuildHasherDefault<Mixer>;

fn reduce(positions: &[[f32; 3]], minimum: [f32; 3], extent: f32, from: &Level, target: usize) -> Level {
    let mut resolution = (target as f32 / 6.4).sqrt().min(1000.0);
    loop {
        let mut cells: HashMap<u32, u32, Mixed> = HashMap::default();
        let mut seen: HashSet<(u32, u32, u32), Mixed> = HashSet::default();
        let mut nearest = vec![u32::MAX; positions.len()];
        let mut result = Level::default();
        let mut share = 1.0;
        for (index, (triangle, region)) in from.indices.chunks_exact(3).zip(&from.regions).enumerate() {
            if result.regions.len() > target {
                share = index as f32 / from.regions.len() as f32;
                break;
            }
            let corners: [u32; 3] = std::array::from_fn(|index| {
                let vertex = triangle[index] as usize;
                if nearest[vertex] != u32::MAX {
                    return nearest[vertex];
                }
                let point = positions[vertex];
                let cell: [u32; 3] = std::array::from_fn(|axis| ((point[axis] - minimum[axis]) / extent * resolution) as u32);
                nearest[vertex] = *cells.entry(cell[0] | cell[1] << 10 | cell[2] << 20).or_insert(triangle[index]);
                nearest[vertex]
            });
            let mut key = corners;
            key.sort_unstable();
            if key[0] != key[1] && key[1] != key[2] && seen.insert(key.into()) {
                result.indices.extend(corners);
                result.regions.push(*region);
            }
        }
        if result.regions.len() <= target {
            result.indices.shrink_to_fit();
            result.regions.shrink_to_fit();
            return result;
        }
        resolution *= (share * 0.97).sqrt().min(0.95);
    }
}

fn spread(value: u64) -> u64 {
    let mut v = value & 0x3FF;
    v = (v | v << 16) & 0x0300_00FF;
    v = (v | v << 8) & 0x0300_F00F;
    v = (v | v << 4) & 0x030C_30C3;
    (v | v << 2) & 0x0924_9249
}

impl Geometry {
    pub fn build(mesh: &Mesh, paint: &Paint) -> Self {
        let trees = Trees::of(paint);
        let mut draft = Draft { positions: mesh.vertices.clone(), ..Draft::default() };
        for (index, corners) in mesh.triangles.iter().enumerate() {
            let tree = trees.at(paint, index);
            draft.owner = index as u32;
            draft.split(*corners, &mut tree.nodes().iter().copied());
        }
        let same = weld(&draft.positions);
        for index in &mut draft.indices {
            *index = same[*index as usize];
        }
        let welded = |point: u32| same[point as usize];
        let middles: Vec<_> = draft.middles.iter().map(|(m, a, b)| (welded(*m), welded(*a), welded(*b))).collect();
        drop(same);
        let (regions, leaves) = Regions::build(draft.positions.len(), &draft.indices, &draft.states, &middles);
        let mut positions = draft.positions;
        positions.shrink_to_fit();
        let low = positions.iter().fold(Vec3::MAX, |low, point| low.min(Vec3::from(*point)));
        let high = positions.iter().fold(Vec3::MIN, |high, point| high.max(Vec3::from(*point)));
        let extent = (high - low).max_element().max(1e-3);
        let corner = |index: u32| Vec3::from(positions[index as usize]);
        let mut order: Vec<u64> = draft
            .indices
            .chunks_exact(3)
            .enumerate()
            .map(|(index, triangle)| {
                let middle = (corner(triangle[0]) + corner(triangle[1]) + corner(triangle[2])) / 3.0 - low;
                let cell = (middle / extent * 1023.0).to_array().map(|value| spread(value as u64));
                (cell[0] | cell[1] << 1 | cell[2] << 2) << 32 | index as u64
            })
            .collect();
        order.sort_unstable();
        let mut sources = Vec::with_capacity(leaves.len());
        let mut full = Level { indices: Vec::with_capacity(draft.indices.len()), regions: Vec::with_capacity(leaves.len()) };
        for entry in order {
            let index = (entry & 0xFFFF_FFFF) as usize;
            full.indices.extend_from_slice(&draft.indices[index * 3..index * 3 + 3]);
            full.regions.push(leaves[index]);
            sources.push(draft.owners[index]);
        }
        let bounds = |chunk: &[u32]| {
            let points = || chunk.iter().map(|index| corner(*index));
            [points().fold(Vec3::MAX, Vec3::min).to_array(), points().fold(Vec3::MIN, Vec3::max).to_array()]
        };
        let chunks = full.indices.chunks(CHUNK * 3).map(bounds).collect();
        let mut levels = vec![full];
        let rough = |levels: &mut Vec<Level>, target: usize| {
            let last = &levels[levels.len() - 1];
            if last.regions.len() > target * 5 / 4 {
                let level = reduce(&positions, low.to_array(), extent, last, target);
                levels.push(level);
            }
        };
        ROUGH.into_iter().for_each(|target| rough(&mut levels, target));
        let last = &levels[levels.len() - 1];
        let wanted: Vec<usize> = CAREFUL.into_iter().filter(|target| last.regions.len() > target * 5 / 4).collect();
        let careful = simplify(&positions, last, &wanted);
        let done = careful.len();
        levels.extend(careful);
        wanted.into_iter().skip(done).for_each(|target| rough(&mut levels, target));
        Self { positions, levels, regions, minimum: low.to_array(), maximum: high.to_array(), chunks, leaves, sources, split_by: paint.clone(), extents: Mutex::default() }
    }

    pub fn placed_bounds(&self, transform: &DAffine3) -> Bounds {
        const MOST_KNOWN: usize = 512;
        let moved = |bounds: Bounds| Bounds { min: bounds.min + transform.translation, max: bounds.max + transform.translation };
        let matrix = transform.matrix3;
        let mut known = self.extents.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, bounds)) = known.iter().find(|(other, _)| *other == matrix) {
            return moved(*bounds);
        }
        let straight = matrix.to_cols_array().iter().filter(|value| value.abs() > 1e-12).count() <= 3;
        let local = Bounds { min: Vec3::from(self.minimum).as_dvec3(), max: Vec3::from(self.maximum).as_dvec3() };
        let corners = local.corners();
        let placed: Box<dyn Iterator<Item = DVec3>> =
            if straight { Box::new(corners.into_iter()) } else { Box::new(self.positions.iter().map(|point| Vec3::from(*point).as_dvec3())) };
        let nothing = (DVec3::INFINITY, DVec3::NEG_INFINITY);
        let (min, max) = placed.map(|point| matrix * point).fold(nothing, |(low, high), point| (low.min(point), high.max(point)));
        let bounds = if min.is_finite() && max.is_finite() { Bounds { min, max } } else { local };
        if known.len() >= MOST_KNOWN {
            known.clear();
        }
        known.push((matrix, bounds));
        moved(bounds)
    }

    pub fn triangle(&self, leaf: usize) -> usize {
        self.sources.get(leaf).map_or(0, |triangle| *triangle as usize)
    }

    pub fn corners(&self, level: usize, triangle: usize) -> [Vec3; 3] {
        let indices = &self.levels[level].indices[triangle * 3..triangle * 3 + 3];
        std::array::from_fn(|corner| Vec3::from(self.positions[indices[corner] as usize]))
    }

    pub fn level_for(&self, budget: usize) -> usize {
        self.levels.iter().position(|level| level.regions.len() <= budget).unwrap_or(self.levels.len() - 1)
    }

    pub fn is_empty(&self) -> bool {
        self.leaves.is_empty()
    }

    pub fn colors(&self, mesh: &Mesh, paint: &Paint, base: u8) -> Option<Vec<u32>> {
        const UNKNOWN: u32 = u32::MAX;
        let (trees, built) = (Trees::of(paint), Trees::of(&self.split_by));
        let mut colors = vec![UNKNOWN; self.regions.slots.len()];
        let mut leaf = 0;
        for triangle in 0..mesh.triangles.len() {
            let tree = trees.at(paint, triangle);
            if !same_splits(tree, built.at(&self.split_by, triangle)) {
                return None;
            }
            for state in leaf_states(tree) {
                let color = u32::from(if state == 0 { base } else { state });
                let known = &mut colors[*self.leaves.get(leaf)? as usize];
                if *known != UNKNOWN && *known != color {
                    return None;
                }
                *known = color;
                leaf += 1;
            }
        }
        (leaf == self.leaves.len()).then_some(colors)
    }

    pub fn repaint(&self, mesh: &Mesh, paint: &Paint, regions: &[u32], color: u8) -> Paint {
        let mut chosen = vec![false; self.regions.slots.len()];
        for region in regions {
            chosen[*region as usize] = true;
        }
        let trees = Trees::of(paint);
        let mut result = paint.clone();
        let mut leaf = 0;
        for triangle in 0..mesh.triangles.len() {
            let tree = trees.at(paint, triangle);
            let leaves = leaf_states(tree).count();
            let own = &self.leaves[leaf..leaf + leaves];
            leaf += leaves;
            if !own.iter().any(|region| chosen[*region as usize]) {
                continue;
            }
            let mut own = own.iter();
            let mut nodes: Vec<Node> = tree.nodes().to_vec();
            if nodes.is_empty() {
                nodes.push(Node::Leaf(0));
            }
            for node in &mut nodes {
                if let Node::Leaf(state) = node
                    && own.next().is_some_and(|region| chosen[*region as usize])
                {
                    *state = color;
                }
            }
            if let Ok(tree) = Tree::from_nodes(nodes) {
                result.set(triangle, &encode(&tree));
            }
        }
        result
    }

    pub fn raycast(&self, transform: &DAffine3, eye: DVec3, direction: DVec3, bounds: Bounds) -> Option<Hit> {
        let inverse = direction.recip();
        let (a, b) = ((bounds.min - eye) * inverse, (bounds.max - eye) * inverse);
        if a.max(b).min_element() < a.min(b).max_element().max(0.0) {
            return None;
        }
        let to_local = transform.inverse();
        let origin = to_local.transform_point3(eye).as_vec3();
        let ray = to_local.transform_vector3(direction).as_vec3();
        let inverse = ray.recip();
        let full = &self.levels[0];
        let (mut best, mut hit) = (f32::MAX, None);
        for (index, [low, high]) in self.chunks.iter().enumerate() {
            let (a, b) = ((Vec3::from(*low) - origin) * inverse, (Vec3::from(*high) - origin) * inverse);
            let (near, far) = (a.min(b).max_element(), a.max(b).min_element());
            if far < near.max(0.0) || near > best {
                continue;
            }
            let start = index * CHUNK;
            let end = (start + CHUNK).min(full.regions.len());
            for (offset, triangle) in full.indices[start * 3..end * 3].chunks_exact(3).enumerate() {
                let point = |corner: usize| Vec3::from(self.positions[triangle[corner] as usize]);
                let (p0, e1, e2) = (point(0), point(1) - point(0), point(2) - point(0));
                let h = ray.cross(e2);
                let determinant = e1.dot(h);
                if determinant.abs() < 1e-12 {
                    continue;
                }
                let s = (origin - p0) / determinant;
                let u = s.dot(h);
                let q = s.cross(e1);
                let v = ray.dot(q);
                let depth = e2.dot(q);
                if u >= 0.0 && v >= 0.0 && u + v <= 1.0 && depth > 1e-3 && depth < best {
                    (best, hit) = (depth, Some(start + offset));
                }
            }
        }
        hit.map(|leaf| Hit { depth: f64::from(best), region: full.regions[leaf], leaf })
    }
}

pub fn build_all(parts: Vec<(Arc<Mesh>, Arc<slicer_model::PartPaint>)>) -> Vec<(Arc<Mesh>, Arc<Geometry>)> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let workers = std::thread::available_parallelism().map_or(1, |count| count.get().min(4)).min(parts.len());
    let mut built: Vec<(usize, Arc<Geometry>)> = std::thread::scope(|scope| {
        let work = || {
            let mut own = Vec::new();
            while let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                && let Some((mesh, paint)) = parts.get(index)
            {
                own.push((index, Arc::new(Geometry::build(mesh, &paint.color))));
            }
            own
        };
        let running: Vec<_> = (0..workers).map(|_| scope.spawn(work)).collect();
        running.into_iter().filter_map(|worker| worker.join().ok()).flatten().collect()
    });
    built.sort_by_key(|(index, _)| *index);
    built.into_iter().map(|(index, geometry)| (Arc::clone(&parts[index].0), geometry)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strip(count: u32) -> Mesh {
        let vertices = (0..count + 2).map(|i| [(i / 2) as f32, (i % 2) as f32, 0.0]).collect();
        let triangle = |i: u32| if i.is_multiple_of(2) { [i, i + 1, i + 2] } else { [i + 1, i, i + 2] };
        Mesh { vertices, triangles: (0..count).map(triangle).collect() }
    }

    fn painted(texts: &[&str]) -> Paint {
        let mut paint = Paint::default();
        texts.iter().enumerate().for_each(|(triangle, text)| paint.set(triangle, text));
        paint
    }

    fn area(geometry: &Geometry) -> f32 {
        let point = |index: u32| Vec3::from(geometry.positions[index as usize]);
        geometry.levels[0].indices.chunks_exact(3).map(|t| (point(t[1]) - point(t[0])).cross(point(t[2]) - point(t[0])).z.abs() * 0.5).sum()
    }

    #[test]
    fn a_turned_round_piece_keeps_its_size() {
        const SIDES: u32 = 360;
        let rim = (0..SIDES).map(|side| (side as f32).to_radians()).map(|angle| [10.0 * angle.cos(), 10.0 * angle.sin(), 0.0]);
        let mesh = Mesh { vertices: rim.collect(), triangles: (1..SIDES - 1).map(|side| [0, side, side + 1]).collect() };
        let geometry = Geometry::build(&mesh, &Paint::default());
        for degrees in [0.0, 45.0, 90.0] {
            let turned = DAffine3::from_translation(DVec3::X * 5.0) * DAffine3::from_rotation_z(f64::to_radians(degrees));
            let bounds = geometry.placed_bounds(&turned);
            let size = bounds.max - bounds.min;
            assert!((size.x - 20.0).abs() < 0.01 && (size.y - 20.0).abs() < 0.01 && (bounds.max.x - 15.0).abs() < 0.01, "{degrees} {size}");
        }
    }

    #[test]
    fn split_triangles_cover_the_same_area() {
        let mesh = strip(6);
        for text in ["", "4", "481", "4846", "48483"] {
            let geometry = Geometry::build(&mesh, &painted(&[text; 6]));
            assert!((area(&geometry) - 3.0).abs() < 1e-5, "{text}");
        }
    }

    #[test]
    fn repainting_a_region_changes_only_that_region() {
        let mesh = strip(6);
        let paint = painted(&["4", "4", "8", "481", "", ""]);
        let geometry = Geometry::build(&mesh, &paint);
        let before = geometry.colors(&mesh, &paint, 3).expect("the same splits");
        assert_eq!(before, geometry.regions.slots.iter().map(|state| if *state == 0 { 3 } else { *state }).collect::<Vec<_>>());
        let region = before.iter().position(|color| *color == 3).expect("an unpainted region") as u32;
        let after = geometry.repaint(&mesh, &paint, &[region], 5);
        let expected: Vec<u32> = before.iter().map(|color| if *color == 3 { 5 } else { *color }).collect();
        assert_eq!(geometry.colors(&mesh, &after, 3), Some(expected));
        assert_eq!((after.get(0), after.get(3), after.get(4)), ("4", "481", "2C"));
    }

    #[test]
    fn other_splits_are_not_mistaken_for_a_repaint() {
        let mesh = strip(2);
        let geometry = Geometry::build(&mesh, &painted(&["481", "4"]));
        assert!(geometry.colors(&mesh, &painted(&["841", "8"]), 1).is_some());
        assert!(geometry.colors(&mesh, &painted(&["485", "4"]), 1).is_none());
        assert!(geometry.colors(&mesh, &painted(&["4", "4"]), 1).is_none());
    }

    #[test]
    fn a_ray_finds_the_region_under_it() {
        let mesh = strip(4);
        let geometry = Geometry::build(&mesh, &painted(&["4", "4", "8", "8"]));
        let bounds = Bounds { min: DVec3::new(0.0, 0.0, -0.1), max: DVec3::new(3.0, 1.0, 0.1) };
        let hit = |x: f64| geometry.raycast(&DAffine3::IDENTITY, DVec3::new(x, 0.4, 9.0), DVec3::new(0.0001, 0.0001, -1.0), bounds);
        let (left, right) = (hit(0.3).expect("a hit"), hit(1.8).expect("a hit"));
        assert!((left.depth - 9.0).abs() < 1e-3);
        assert_eq!((geometry.regions.slots[left.region as usize], geometry.regions.slots[right.region as usize]), (1, 2));
        assert_eq!((geometry.triangle(left.leaf), geometry.triangle(right.leaf)), (0, 3));
        assert!(hit(5.0).is_none());
    }
}
