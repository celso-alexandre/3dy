use std::cmp::Reverse;
use std::collections::BinaryHeap;

use glam::{DVec3, Vec3};

use crate::geometry::Level;

const NONE: u32 = u32::MAX;
const EDGE_WEIGHT: f64 = 40.0;
const LEAST_TURN: f32 = 0.25;

#[derive(Clone, Copy, Default)]
struct Quadric([f64; 10]);

impl Quadric {
    fn plane(normal: DVec3, point: DVec3, weight: f64) -> Self {
        let (a, b, c, d) = (normal.x, normal.y, normal.z, -normal.dot(point));
        Self([a * a, a * b, a * c, a * d, b * b, b * c, b * d, c * c, c * d, d * d].map(|value| value * weight))
    }

    fn add(&mut self, other: &Self) {
        self.0.iter_mut().zip(other.0).for_each(|(own, other)| *own += other);
    }

    fn at(&self, p: DVec3) -> f64 {
        let [aa, ab, ac, ad, bb, bc, bd, cc, cd, dd] = self.0;
        let x = aa * p.x * p.x + bb * p.y * p.y + cc * p.z * p.z;
        (x + 2.0 * (ab * p.x * p.y + ac * p.x * p.z + bc * p.y * p.z + ad * p.x + bd * p.y + cd * p.z) + dd).max(0.0)
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Cost(f32);

impl Eq for Cost {}

impl PartialOrd for Cost {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Cost {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&other.0)
    }
}

type Wish = Reverse<(Cost, u32, u32, u32)>;

struct Work {
    names: Vec<u32>,
    points: Vec<Vec3>,
    corners: Vec<[u32; 3]>,
    regions: Vec<u32>,
    is_gone: Vec<bool>,
    around: Vec<Vec<u32>>,
    quadrics: Vec<Quadric>,
    versions: Vec<u32>,
    kinds: Vec<Kind>,
    left: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Inside,
    Border,
    Fixed,
}

fn sorted(first: u32, second: u32) -> (u32, u32) {
    (first.min(second), first.max(second))
}

impl Work {
    fn new(positions: &[[f32; 3]], from: &Level) -> Self {
        let mut own = vec![NONE; positions.len()];
        let mut names = Vec::new();
        let mut corners = Vec::with_capacity(from.regions.len());
        let mut regions = Vec::with_capacity(from.regions.len());
        for (triangle, region) in from.indices.chunks_exact(3).zip(&from.regions) {
            if triangle[0] == triangle[1] || triangle[1] == triangle[2] || triangle[2] == triangle[0] {
                continue;
            }
            regions.push(*region);
            corners.push(std::array::from_fn(|corner| {
                let name = triangle[corner];
                if own[name as usize] == NONE {
                    own[name as usize] = names.len() as u32;
                    names.push(name);
                }
                own[name as usize]
            }));
        }
        let points: Vec<Vec3> = names.iter().map(|name| Vec3::from(positions[*name as usize])).collect();
        let mut around = vec![Vec::new(); names.len()];
        for (index, triangle) in corners.iter().enumerate() {
            triangle.iter().for_each(|corner: &u32| around[*corner as usize].push(index as u32));
        }
        let count = corners.len();
        let mut work = Self {
            quadrics: vec![Quadric::default(); names.len()],
            versions: vec![0; names.len()],
            kinds: vec![Kind::Inside; names.len()],
            names,
            points,
            corners,
            regions,
            is_gone: vec![false; count],
            around,
            left: count,
        };
        work.measure();
        work.kinds = (0..work.names.len() as u32).map(|vertex| work.kind(vertex)).collect();
        work
    }

    fn point(&self, vertex: u32) -> DVec3 {
        self.points[vertex as usize].as_dvec3()
    }

    fn turn(&self, [a, b, c]: [u32; 3]) -> Vec3 {
        let [a, b, c] = [a, b, c].map(|corner| self.points[corner as usize]);
        (b - a).cross(c - a)
    }

    fn measure(&mut self) {
        for index in 0..self.corners.len() {
            let triangle = self.corners[index];
            let normal = self.turn(triangle).as_dvec3();
            let (area, normal) = (normal.length() * 0.5, normal.normalize_or_zero());
            let plane = Quadric::plane(normal, self.point(triangle[0]), area);
            triangle.iter().for_each(|corner| self.quadrics[*corner as usize].add(&plane));
            for side in 0..3 {
                let (from, to) = (triangle[side], triangle[(side + 1) % 3]);
                if !self.is_border(from, to) {
                    continue;
                }
                let along = self.point(to) - self.point(from);
                let wall = Quadric::plane(along.cross(normal).normalize_or_zero(), self.point(from), along.length_squared() * EDGE_WEIGHT);
                self.quadrics[from as usize].add(&wall);
                self.quadrics[to as usize].add(&wall);
            }
        }
    }

    fn sharing(&self, from: u32, to: u32) -> impl Iterator<Item = u32> + '_ {
        self.around[from as usize].iter().copied().filter(move |triangle| self.corners[*triangle as usize].contains(&to))
    }

    fn is_border(&self, from: u32, to: u32) -> bool {
        let mut sharing = self.sharing(from, to).map(|triangle| self.regions[triangle as usize]);
        match (sharing.next(), sharing.next(), sharing.next()) {
            (Some(first), Some(second), None) => first != second,
            _ => true,
        }
    }

    fn kind(&self, vertex: u32) -> Kind {
        let own = &self.around[vertex as usize];
        let mut found = [NONE; 3];
        let mut count = 0;
        let mut others: [u32; 64] = [NONE; 64];
        let mut times = [0_u8; 64];
        let mut known = 0;
        for triangle in own {
            let region = self.regions[*triangle as usize];
            if !found[..count].contains(&region) {
                if count == 2 {
                    return Kind::Fixed;
                }
                found[count] = region;
                count += 1;
            }
            for corner in self.corners[*triangle as usize].into_iter().filter(|corner| *corner != vertex) {
                match others[..known].iter().position(|other| *other == corner) {
                    Some(at) => times[at] = times[at].saturating_add(1),
                    None if known == others.len() => return Kind::Fixed,
                    None => {
                        (others[known], times[known]) = (corner, 1);
                        known += 1;
                    }
                }
            }
        }
        if count == 1 && times[..known].iter().all(|times| *times == 2) { Kind::Inside } else { Kind::Border }
    }

    fn may_go(&self, from: u32, to: u32) -> bool {
        match self.kinds[from as usize] {
            Kind::Inside => true,
            Kind::Border => self.is_border(from, to),
            Kind::Fixed => false,
        }
    }

    fn cost(&self, from: u32, to: u32) -> f32 {
        let mut both = self.quadrics[from as usize];
        both.add(&self.quadrics[to as usize]);
        both.at(self.point(to)) as f32
    }

    fn wish(&self, first: u32, second: u32) -> Option<Wish> {
        let ways = [(first, second), (second, first)].into_iter().filter(|(from, to)| self.may_go(*from, *to)).map(|(from, to)| (Cost(self.cost(from, to)), from, to));
        let (cost, from, to) = ways.min()?;
        let version = self.versions[from as usize].wrapping_add(self.versions[to as usize]);
        Some(Reverse((cost, from, to, version)))
    }

    fn neighbors(&self, vertex: u32, found: &mut Vec<u32>) {
        found.clear();
        found.extend(self.around[vertex as usize].iter().flat_map(|triangle| self.corners[*triangle as usize]).filter(|other| *other != vertex));
        found.sort_unstable();
        found.dedup();
    }

    fn keeps_shape(&self, from: u32, to: u32, [own, others]: &mut [Vec<u32>; 2]) -> bool {
        let shared = self.sharing(from, to).count();
        self.neighbors(from, own);
        self.neighbors(to, others);
        let common = own.iter().filter(|vertex| others.binary_search(vertex).is_ok()).count();
        if common > shared {
            return false;
        }
        self.around[from as usize].iter().map(|triangle| self.corners[*triangle as usize]).filter(|corners| !corners.contains(&to)).all(|corners| {
            let before = self.turn(corners);
            let after = self.turn(corners.map(|corner| if corner == from { to } else { corner }));
            after.dot(before) > LEAST_TURN * after.length() * before.length()
        })
    }

    fn collapse(&mut self, from: u32, to: u32) {
        let moved = std::mem::take(&mut self.around[from as usize]);
        let mut touched = Vec::with_capacity(5);
        touched.push(to);
        for triangle in moved {
            let corners = &mut self.corners[triangle as usize];
            if corners.contains(&to) {
                let corners = *corners;
                self.is_gone[triangle as usize] = true;
                self.left -= 1;
                for corner in corners.into_iter().filter(|corner| *corner != from) {
                    self.around[corner as usize].retain(|other| *other != triangle);
                    touched.push(corner);
                }
            } else {
                corners.iter_mut().filter(|corner| **corner == from).for_each(|corner| *corner = to);
                self.around[to as usize].push(triangle);
            }
        }
        let own = self.quadrics[from as usize];
        self.quadrics[to as usize].add(&own);
        self.versions[from as usize] = self.versions[from as usize].wrapping_add(1);
        self.versions[to as usize] = self.versions[to as usize].wrapping_add(1);
        touched.into_iter().for_each(|vertex| self.kinds[vertex as usize] = self.kind(vertex));
    }

    fn level(&self) -> Level {
        let mut level = Level { indices: Vec::with_capacity(self.left * 3), regions: Vec::with_capacity(self.left) };
        for (index, corners) in self.corners.iter().enumerate().filter(|(index, _)| !self.is_gone[*index]) {
            level.indices.extend(corners.map(|corner| self.names[corner as usize]));
            level.regions.push(self.regions[index]);
        }
        level
    }
}

pub fn simplify(positions: &[[f32; 3]], from: &Level, targets: &[usize]) -> Vec<Level> {
    let mut work = Work::new(positions, from);
    let mut edges: Vec<(u32, u32)> = work.corners.iter().flat_map(|[a, b, c]| [sorted(*a, *b), sorted(*b, *c), sorted(*c, *a)]).collect();
    edges.sort_unstable();
    edges.dedup();
    let mut wishes: BinaryHeap<Wish> = edges.iter().filter_map(|(first, second)| work.wish(*first, *second)).collect();
    let mut levels = Vec::new();
    let mut space = [Vec::new(), Vec::new()];
    for target in targets {
        while work.left > *target {
            let Some(Reverse((_, from, to, version))) = wishes.pop() else { return levels };
            let is_current = version == work.versions[from as usize].wrapping_add(work.versions[to as usize]);
            let is_edge = is_current && !work.around[from as usize].is_empty() && work.sharing(from, to).next().is_some();
            if !is_edge || !work.may_go(from, to) || !work.keeps_shape(from, to, &mut space) {
                continue;
            }
            work.collapse(from, to);
            work.neighbors(to, &mut space[0]);
            wishes.extend(space[0].iter().filter_map(|other| work.wish(to, *other)));
        }
        levels.push(work.level());
    }
    levels
}

#[cfg(test)]
mod tests {
    use super::*;

    fn painted_ball(side: u32) -> (Vec<[f32; 3]>, Level) {
        let mut positions = Vec::new();
        for index in 0..(side + 1) * side {
            let (turn, tall) = ((index % side) as f32 / side as f32 * std::f32::consts::TAU, (index / side) as f32 / side as f32 * std::f32::consts::PI);
            positions.push([50.0 * tall.sin() * turn.cos(), 50.0 * tall.sin() * turn.sin(), 50.0 * tall.cos()]);
        }
        let mut level = Level::default();
        for index in 0..side * side {
            let next = index / side * side + (index + 1) % side;
            for triangle in [[index, index + side, next], [next, index + side, next + side]] {
                let middle = triangle.iter().map(|corner| Vec3::from(positions[*corner as usize])).sum::<Vec3>() / 3.0;
                let is_eye = [Vec3::new(45.0, 14.0, 15.0), Vec3::new(45.0, -14.0, 15.0)].iter().any(|eye| middle.distance(*eye) < 7.0);
                level.indices.extend(triangle);
                level.regions.push(u32::from(is_eye));
            }
        }
        (positions, level)
    }

    fn area_of(positions: &[[f32; 3]], level: &Level, region: u32) -> f32 {
        let triangles = level.indices.chunks_exact(3).zip(&level.regions).filter(|(_, own)| **own == region);
        triangles
            .map(|(triangle, _)| {
                let [a, b, c] = [0, 1, 2].map(|corner| Vec3::from(positions[triangle[corner] as usize]));
                (b - a).cross(c - a).length() * 0.5
            })
            .sum()
    }

    #[test]
    fn painted_eyes_stay_whole_down_to_few_triangles() {
        let (positions, full) = painted_ball(160);
        let targets = [12_000, 3_000, 800];
        let levels = simplify(&positions, &full, &targets);
        assert!(levels.len() == 3 && levels.iter().zip(targets).all(|(level, target)| (target - 10..=target).contains(&level.regions.len())));
        for level in &levels {
            for region in [0, 1] {
                let share = area_of(&positions, level, region) / area_of(&positions, &full, region);
                assert!((share - 1.0).abs() < 0.04, "{region}: {share} with {}", level.regions.len());
            }
        }
    }

    #[test]
    fn open_and_broken_shapes_end_without_harm() {
        let (positions, mut full) = painted_ball(40);
        full.indices.truncate(3 * 900);
        full.regions.truncate(900);
        full.indices.extend_from_within(0..30);
        full.regions.extend_from_within(0..10);
        let levels = simplify(&positions, &full, &[500, 100, 0]);
        assert!(levels.len() <= 3 && levels.iter().all(|level| level.indices.len() == level.regions.len() * 3));
        assert!(simplify(&[], &Level::default(), &[10]).iter().all(|level| level.regions.is_empty()));
    }
}
