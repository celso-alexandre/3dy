use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

use crate::surface::{Link, NONE, Surface};
use crate::vector::{Point, add, dot, length, scale, subtract};

pub type Shades = [u8; 4];

#[derive(Clone, Debug)]
pub struct Stroke {
    pub points: Vec<(u32, Point)>,
    pub radius: f32,
    pub color: u8,
}

#[derive(Clone, Copy, Debug)]
pub struct Pull {
    pub concave: f32,
    pub convex: f32,
    pub painted: f32,
    pub reach: f32,
}

impl Default for Pull {
    fn default() -> Self {
        Self { concave: 4.0, convex: 0.3, painted: 1.0, reach: 1.7 }
    }
}

const SHORTEST: f32 = 0.25;
const SAME: f32 = 0.35;
const STEPS: f32 = 256.0;
const BUCKETS: usize = 16 * 256;
const BEATEN: f32 = 0.3;

fn to_line(point: Point, a: Point, b: Point) -> f32 {
    let along = subtract(b, a);
    let share = (dot(subtract(point, a), along) / dot(along, along).max(1e-12)).clamp(0.0, 1.0);
    length(subtract(point, add(a, scale(along, share))))
}

#[derive(Clone, Copy, Default)]
struct Mixer(u64);

impl Hasher for Mixer {
    fn finish(&self) -> u64 {
        self.0 ^ self.0 >> 29
    }

    fn write(&mut self, bytes: &[u8]) {
        for part in bytes.chunks(4) {
            let value = part.iter().fold(0u64, |value, byte| value << 8 | u64::from(*byte));
            self.0 = (self.0.rotate_left(23) ^ value).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        }
    }
}

type Cells = HashMap<[i32; 3], Vec<u32>, BuildHasherDefault<Mixer>>;

struct Line<'a> {
    points: &'a [(u32, Point)],
    cells: Cells,
    cell: f32,
}

impl<'a> Line<'a> {
    fn new(points: &'a [(u32, Point)], far: f32) -> Self {
        let cell = far.max(1e-3);
        let mut cells = Cells::default();
        let mut insert = |at: [i32; 3], index: u32| {
            for shift in 0..27 {
                let near = [at[0] + shift % 3 - 1, at[1] + shift / 3 % 3 - 1, at[2] + shift / 9 - 1];
                let list = cells.entry(near).or_default();
                if list.last() != Some(&index) {
                    list.push(index);
                }
            }
        };
        for index in 0..points.len() {
            let (a, b) = (points[index].1, points[(index + 1).min(points.len() - 1)].1);
            let steps = (length(subtract(a, b)) / cell).ceil().clamp(1.0, 1000.0) as usize;
            for step in 0..=steps {
                let at = add(a, scale(subtract(b, a), step as f32 / steps as f32)).map(|value| (value / cell).floor() as i32);
                insert(at, index as u32);
            }
        }
        Self { points, cells, cell }
    }

    fn distance(&self, point: Point) -> f32 {
        let at = point.map(|value| (value / self.cell).floor() as i32);
        let mut least = f32::INFINITY;
        for index in self.cells.get(&at).into_iter().flatten() {
            let (a, b) = (*index as usize, (*index as usize + 1).min(self.points.len() - 1));
            least = least.min(to_line(point, self.points[a].1, self.points[b].1));
        }
        least
    }
}

fn steady(surface: &Surface, points: &[(u32, Point)], radius: f32) -> Vec<(u32, Point)> {
    let mut runs = vec![(0, 0.0f32)];
    let mut starts = vec![0];
    let turn = |a: u32, b: u32| {
        let (p, q) = (a as usize, b as usize);
        crate::vector::bend(surface.normals[p], surface.normals[q], surface.centers[p], surface.centers[q])
    };
    for index in 1..points.len() {
        if turn(points[index - 1].0, points[index].0) > 0.6 {
            starts.push(index);
            runs.push((index, 0.0));
        }
        let last = runs.len() - 1;
        runs[last].1 += length(subtract(points[index].1, points[index - 1].1));
    }
    starts.push(points.len());
    let longest = runs.iter().map(|run| run.1).fold(0.0, f32::max);
    let kept = |run: usize| runs[run].1 >= (longest * SHORTEST).min(radius) || runs[run].1 >= longest;
    (0..runs.len()).filter(|run| kept(*run)).flat_map(|run| points[starts[run]..starts[run + 1]].iter().copied()).collect()
}

pub(crate) fn covered(surface: &Surface, stroke: &Stroke) -> Vec<u32> {
    let radius = stroke.radius.max(1e-3);
    let count = surface.areas.len() as u32;
    let points: Vec<_> = stroke.points.iter().copied().filter(|(face, _)| *face < count).collect();
    let line = Line::new(&points, radius);
    let mut seen = vec![false; surface.areas.len()];
    let mut found: Vec<u32> = Vec::new();
    for (face, _) in &points {
        if !std::mem::replace(&mut seen[*face as usize], true) {
            found.push(*face);
        }
    }
    let mut at = 0;
    while at < found.len() {
        for link in surface.links(found[at] as usize) {
            let other = link.other as usize;
            if !seen[other] && line.distance(surface.centers[other]) < radius {
                seen[other] = true;
                found.push(link.other);
            }
        }
        at += 1;
    }
    found
}

pub fn spread(surface: &Surface, shades: &[Shades], stroke: &Stroke, pull: &Pull) -> Vec<(u32, Shades)> {
    let radius = stroke.radius.max(1e-3);
    let count = surface.areas.len() as u32;
    let points: Vec<_> = stroke.points.iter().copied().filter(|(face, _)| *face < count).collect();
    if points.is_empty() {
        return Vec::new();
    }
    let points = steady(surface, &points, radius);
    let mut thinned: Vec<(u32, Point)> = Vec::new();
    for point in &points {
        if thinned.last().is_none_or(|last| length(subtract(last.1, point.1)) > radius * 0.3) {
            thinned.push(*point);
        }
    }
    thinned.extend(points.last());
    let line = Line::new(&thinned, radius * pull.reach);
    let mut places = vec![NONE; count as usize];
    let mut faces = Vec::new();
    let mut ratios: Vec<f32> = Vec::new();
    for (face, _) in &points {
        if places[*face as usize] == NONE {
            places[*face as usize] = faces.len() as u32;
            faces.push(*face);
            ratios.push(0.0);
        }
    }
    let seeds = faces.len();
    let mut done = 0;
    while done < faces.len() {
        let known = faces.len();
        for at in done..known {
            if ratios[at] < pull.reach {
                for link in surface.links(faces[at] as usize) {
                    if places[link.other as usize] == NONE {
                        places[link.other as usize] = faces.len() as u32;
                        faces.push(link.other);
                    }
                }
            }
        }
        done = known;
        let new = &faces[known..];
        let ratio = |at: usize| line.distance(surface.centers[new[at] as usize]) / radius;
        if new.len() > 2000 {
            ratios.extend(crate::vector::fill(new.len(), ratio));
        } else {
            ratios.extend((0..new.len()).map(ratio));
        }
    }
    let is_same = |place: usize| shades[faces[place] as usize] == [stroke.color; 4];
    let mut costs = [vec![f32::INFINITY; faces.len()], vec![f32::INFINITY; faces.len()]];
    for place in 0..faces.len() {
        if place < seeds || ratios[place] < 2.0 - pull.reach {
            costs[0][place] = 0.0;
        } else if is_same(place) && ratios[place] < 1.0 {
            costs[0][place] = SAME;
        }
        if ratios[place] >= pull.reach && !is_same(place) {
            costs[1][place] = 0.0;
        }
    }
    let mut buckets: Vec<Vec<(u32, u8)>> = vec![Vec::new(); BUCKETS];
    for place in 0..faces.len() {
        for (side, costs) in costs.iter().enumerate() {
            let own = costs[place];
            let is_edge = |link: &Link| match places[link.other as usize] {
                NONE => false,
                other => costs[other as usize] > own,
            };
            if own.is_finite() && surface.links(faces[place] as usize).iter().any(is_edge) {
                buckets[(own * STEPS) as usize].push((place as u32, side as u8));
            }
        }
    }
    for bucket in 0..BUCKETS {
        while let Some((place, side)) = buckets[bucket].pop() {
            let (place, side) = (place as usize, usize::from(side));
            let own = costs[side][place];
            if (own * STEPS) as usize != bucket || own > costs[1 - side][place] + BEATEN {
                continue;
            }
            let face = faces[place] as usize;
            for link in surface.links(face) {
                let next = link.other as usize;
                let other = places[next];
                if other == NONE || costs[side][other as usize] <= own {
                    continue;
                }
                let turn = if link.bend > 0.0 { link.bend * pull.concave } else { -link.bend * pull.convex };
                let edge = if shades[face][0] != shades[next][0] { pull.painted } else { 0.0 };
                let step = length(subtract(surface.centers[face], surface.centers[next])) / radius + turn + edge;
                let cost = own + step.max(1e-4);
                let to = (cost * STEPS) as usize;
                if cost < costs[side][other as usize] && to < BUCKETS {
                    costs[side][other as usize] = cost;
                    buckets[to].push((other, side as u8));
                }
            }
        }
    }
    let [inner, outer] = costs;
    let lead = |place: usize| if inner[place].is_infinite() { -1.0 } else { (outer[place] - inner[place]).clamp(-BEATEN, BEATEN) / BEATEN };
    let mut corners: Vec<(f32, f32)> = vec![(0.0, 0.0); surface.vertices.len()];
    for (place, face) in faces.iter().enumerate() {
        let area = surface.areas[*face as usize].max(1e-9);
        for vertex in surface.corners[*face as usize] {
            let sum = &mut corners[vertex as usize];
            *sum = (sum.0 + lead(place) * area, sum.1 + area);
        }
    }
    let mut changed = Vec::new();
    for (place, face) in faces.iter().enumerate().filter(|(place, _)| ratios[*place] < pull.reach) {
        let own = lead(place);
        let [a, b, c] = surface.corners[*face as usize].map(|vertex| corners[vertex as usize]).map(|(sum, area)| 0.5 * (sum / area + own));
        let middle = (a + b + c) / 3.0;
        let inside = [middle, (b + 4.0 * c + a) / 6.0, (a + 4.0 * b + c) / 6.0, (4.0 * a + b + c) / 6.0].map(|value| value > 0.0);
        let before = shades[*face as usize];
        let after = std::array::from_fn(|index| if inside[index] { stroke.color } else { before[index] });
        if after != before {
            changed.push((*face, after));
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use slicer_model::{Mesh, Paint};

    use super::*;
    use crate::canvas;

    fn plate(cells: u32, size: f32, height: impl Fn(f32, f32) -> f32) -> Mesh {
        let mut mesh = Mesh::default();
        let row = cells + 1;
        for index in 0..row * row {
            let (x, y) = ((index % row) as f32 * size, (index / row) as f32 * size);
            mesh.vertices.push([x, y, height(x, y)]);
        }
        for index in (0..row * cells).filter(|index| index % row != cells) {
            mesh.triangles.extend([[index, index + 1, index + row + 1], [index, index + row + 1, index + row]]);
        }
        mesh
    }

    fn nearest(surface: &Surface, x: f32, y: f32) -> (u32, Point) {
        let away = |face: usize| (surface.centers[face][0] - x).hypot(surface.centers[face][1] - y);
        let face = (0..surface.areas.len()).min_by(|a, b| away(*a).total_cmp(&away(*b))).expect("face");
        (face as u32, surface.centers[face])
    }

    fn painted(surface: &Surface, changed: &[(u32, Shades)], inside: impl Fn(Point) -> bool) -> [f32; 2] {
        let mut sums = [0.0; 2];
        for (face, shades) in changed {
            let share = shades.iter().filter(|shade| **shade == 2).count() as f32 / 4.0;
            sums[usize::from(!inside(surface.centers[*face as usize]))] += share * surface.areas[*face as usize];
        }
        sums
    }

    #[test]
    fn a_dot_on_two_huge_triangles_is_round() {
        let surface = Surface::new(&plate(1, 40.0, |_, _| 0.0));
        let shades = vec![[0; 4]; surface.areas.len()];
        let stroke = Stroke { points: vec![nearest(&surface, 20.0, 20.0)], radius: 5.0, color: 2 };
        let changed = spread(&surface, &shades, &stroke, &Pull::default());
        let [inside, outside] = painted(&surface, &changed, |p| (p[0] - 20.0).hypot(p[1] - 20.0) < 5.4);
        assert!((60.0..95.0).contains(&inside) && outside < 4.0, "{inside} {outside}");
    }

    #[test]
    fn a_stroke_snaps_to_a_crease_it_slightly_missed() {
        let surface = Surface::new(&plate(80, 0.5, |x, _| (20.0 - x).max(0.0)));
        let shades = vec![[0; 4]; surface.areas.len()];
        let points = (0..20).map(|step| nearest(&surface, 24.0, 10.0 + step as f32)).collect();
        let stroke = Stroke { points, radius: 5.0, color: 2 };
        let changed = spread(&surface, &shades, &stroke, &Pull::default());
        let [inside, outside] = painted(&surface, &changed, |p| p[0] > 19.5);
        assert!(inside > 200.0 && outside < inside * 0.02, "{inside} {outside}");
    }

    #[test]
    fn written_paint_reads_back_the_same_and_leaves_the_rest_alone() {
        let surface = Surface::new(&plate(4, 10.0, |x, y| (x * 0.2).sin() + y * 0.1));
        let mut paint = Paint::default();
        paint.set(31, "8");
        paint.set(30, "0C");
        let before = canvas::read(&surface, &paint);
        let stroke = Stroke { points: vec![nearest(&surface, 9.0, 9.0), nearest(&surface, 16.0, 12.0)], radius: 3.0, color: 2 };
        let mut after = before.clone();
        for (face, shades) in spread(&surface, &before, &stroke, &Pull::default()) {
            after[face as usize] = shades;
        }
        let written = canvas::write(&surface, &after, &before, &paint);
        assert!(canvas::read(&surface, &written) == after && after != before);
        assert_eq!((written.get(31), written.get(30)), ("8", "0C"));
        assert!(canvas::write(&surface, &before, &before, &paint) == paint);
    }

    #[test]
    fn strange_strokes_change_nothing_or_little() {
        let surface = Surface::new(&plate(4, 1.0, |_, _| 0.0));
        let shades = vec![[0; 4]; surface.areas.len()];
        for (points, radius) in [(Vec::new(), 1.0), (vec![(NONE, [0.0; 3])], 1.0), (vec![(0, [f32::NAN; 3])], f32::NAN), (vec![(0, [0.0; 3])], 1e30)] {
            let changed = spread(&surface, &shades, &Stroke { points, radius, color: 2 }, &Pull::default());
            assert!(changed.len() <= shades.len());
        }
    }
}
