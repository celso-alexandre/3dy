use std::collections::{HashMap, HashSet};

use crate::polygon;
use crate::raw::Raw;
use crate::stl::Mixed;
use crate::vector::{Point, add, area_vector, cross, dot, length, perpendicular, scale, subtract, unit};

const NONE: u32 = u32::MAX;
const SMALL_HOLE: f64 = 0.12;
const FLATNESS: f64 = 0.02;
const MOST_ASKED: usize = 256;
const MOST_CORNERS: usize = 100_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Repairs {
    pub joined_corners: usize,
    pub removed_triangles: usize,
    pub turned_triangles: usize,
    pub closed_holes: usize,
    pub open_holes: usize,
    pub crowded_edges: usize,
    pub shells: usize,
}

#[derive(Clone, Copy)]
struct Half {
    low: u32,
    high: u32,
    half: u32,
}

fn halves(triangles: &[[u32; 3]]) -> Vec<Half> {
    let mut halves = Vec::with_capacity(triangles.len() * 3);
    for (triangle, corners) in triangles.iter().enumerate() {
        for side in 0..3 {
            let (a, b) = (corners[side], corners[(side + 1) % 3]);
            halves.push(Half { low: a.min(b), high: a.max(b), half: (triangle * 3 + side) as u32 });
        }
    }
    halves.sort_unstable_by_key(|half| (half.low, half.high, half.half));
    halves
}

fn is_forward(triangles: &[[u32; 3]], half: u32) -> bool {
    let (triangle, side) = (half as usize / 3, half as usize % 3);
    triangles[triangle][side] < triangles[triangle][(side + 1) % 3]
}

fn join_equal(raw: &mut Raw) -> usize {
    let mut known: HashMap<[u64; 3], u32, Mixed> = HashMap::default();
    let mut points = Vec::with_capacity(raw.points.len());
    let mut place = vec![NONE; raw.points.len()];
    for corner in raw.triangles.iter_mut().flatten() {
        let old = *corner as usize;
        if place[old] == NONE {
            let point = raw.points[old];
            place[old] = *known.entry(point.map(|value| u64::from((value as f32 + 0.0).to_bits()))).or_insert_with(|| {
                points.push(point);
                points.len() as u32 - 1
            });
        }
        *corner = place[old];
    }
    let used = place.iter().filter(|place| **place != NONE).count();
    let joined = used - points.len();
    raw.points = points;
    joined
}

fn join_near(raw: &mut Raw, open: &[u32], reach: f64) -> usize {
    let cell = |point: Point| point.map(|value| (value / (2.0 * reach)).floor() as i64);
    let mut cells: HashMap<[i64; 3], Vec<u32>, Mixed> = HashMap::default();
    let mut place: Vec<u32> = (0..raw.points.len() as u32).collect();
    let mut joined = 0;
    for point in open {
        let own = raw.points[*point as usize];
        let at = cell(own);
        let mut best: Option<(f64, u32)> = None;
        for shift in 0..27 {
            let near = [at[0] + shift % 3 - 1, at[1] + shift / 3 % 3 - 1, at[2] + shift / 9 - 1];
            for other in cells.get(&near).into_iter().flatten() {
                let away = length(subtract(raw.points[*other as usize], own));
                if away <= reach && best.is_none_or(|(least, _)| away < least) {
                    best = Some((away, *other));
                }
            }
        }
        match best {
            Some((_, other)) => {
                place[*point as usize] = other;
                joined += 1;
            }
            None => cells.entry(at).or_default().push(*point),
        }
    }
    raw.triangles.iter_mut().flatten().for_each(|corner| *corner = place[*corner as usize]);
    joined
}

fn remove_useless(raw: &mut Raw) -> usize {
    let flat = raw.keep_by(|[a, b, c]| a != b && b != c && a != c);
    let mut order: Vec<([u32; 3], u32)> = raw
        .triangles
        .iter()
        .enumerate()
        .map(|(index, triangle)| {
            let mut key = *triangle;
            key.sort_unstable();
            (key, index as u32)
        })
        .collect();
    order.sort_unstable();
    let mut is_extra = vec![false; raw.triangles.len()];
    let mut pairs = Vec::new();
    for group in order.chunk_by(|a, b| a.0 == b.0).filter(|group| group.len() > 1) {
        group[1..].iter().for_each(|(_, triangle)| is_extra[*triangle as usize] = true);
        let first = raw.triangles[group[0].1 as usize];
        if group.iter().filter(|(_, triangle)| is_turned(first, raw.triangles[*triangle as usize])).count() * 2 == group.len() {
            pairs.push(group[0].1);
        }
    }
    inner_walls(&raw.triangles, &is_extra, &pairs).into_iter().for_each(|triangle| is_extra[triangle as usize] = true);
    flat + raw.keep(|triangle| !is_extra[triangle])
}

fn is_turned([a, b, _]: [u32; 3], other: [u32; 3]) -> bool {
    other.iter().position(|corner| *corner == a).is_some_and(|at| other[(at + 1) % 3] != b)
}

fn inner_walls(triangles: &[[u32; 3]], is_extra: &[bool], pairs: &[u32]) -> Vec<u32> {
    if pairs.is_empty() {
        return Vec::new();
    }
    let edges = |triangle: u32| {
        let corners = triangles[triangle as usize];
        [0, 1, 2].map(|side| (corners[side].min(corners[(side + 1) % 3]), corners[side].max(corners[(side + 1) % 3])))
    };
    let mut beside: HashMap<(u32, u32), (Vec<u32>, usize), Mixed> = HashMap::default();
    for triangle in pairs {
        edges(*triangle).into_iter().for_each(|edge| beside.entry(edge).or_default().0.push(*triangle));
    }
    let known: HashSet<u32, Mixed> = pairs.iter().copied().collect();
    for triangle in (0..triangles.len() as u32).filter(|triangle| !is_extra[*triangle as usize] && !known.contains(triangle)) {
        for edge in edges(triangle) {
            if let Some((_, others)) = beside.get_mut(&edge) {
                *others += 1;
            }
        }
    }
    let mut seen: HashSet<u32, Mixed> = HashSet::default();
    let mut walls = Vec::new();
    for start in pairs {
        if !seen.insert(*start) {
            continue;
        }
        let (mut patch, mut at, mut inside, mut ends) = (vec![*start], 0, 0, 0);
        while let Some(triangle) = patch.get(at).copied() {
            at += 1;
            for edge in edges(triangle) {
                let (own, others) = &mut beside.entry(edge).or_default();
                match others {
                    1 => ends += 1,
                    2 => inside += 1,
                    _ => {}
                }
                patch.extend(std::mem::take(own).into_iter().filter(|other| seen.insert(*other)));
            }
        }
        if inside > ends {
            walls.extend(patch);
        }
    }
    walls
}

impl Raw {
    fn keep_by(&mut self, is_kept: impl Fn([u32; 3]) -> bool) -> usize {
        let kept: Vec<bool> = self.triangles.iter().map(|triangle| is_kept(*triangle)).collect();
        if kept.iter().all(|kept| *kept) { 0 } else { self.keep(|triangle| kept[triangle]) }
    }
}

struct Shells {
    of: Vec<u32>,
    turned: Vec<bool>,
    count: usize,
}

fn shells(triangles: &[[u32; 3]], halves: &[Half]) -> Shells {
    let mut beside = vec![[(NONE, false); 3]; triangles.len()];
    for pair in halves.chunk_by(|a, b| (a.low, a.high) == (b.low, b.high)).filter(|group| group.len() == 2) {
        let agree = is_forward(triangles, pair[0].half) != is_forward(triangles, pair[1].half);
        for (own, other) in [(pair[0], pair[1]), (pair[1], pair[0])] {
            beside[own.half as usize / 3][own.half as usize % 3] = (other.half / 3, agree);
        }
    }
    let mut found = Shells { of: vec![NONE; triangles.len()], turned: vec![false; triangles.len()], count: 0 };
    let mut open = Vec::new();
    for start in 0..triangles.len() {
        if found.of[start] != NONE {
            continue;
        }
        let number = found.count as u32;
        found.count += 1;
        found.of[start] = number;
        open.push(start);
        let mut members = vec![start];
        while let Some(at) = open.pop() {
            for (other, agree) in beside[at] {
                if other != NONE && found.of[other as usize] == NONE {
                    found.of[other as usize] = number;
                    found.turned[other as usize] = found.turned[at] == agree;
                    open.push(other as usize);
                    members.push(other as usize);
                }
            }
        }
        let turned = members.iter().filter(|member| found.turned[**member]).count();
        if turned * 2 > members.len() {
            members.iter().for_each(|member| found.turned[*member] = !found.turned[*member]);
        }
    }
    found
}

fn crosses(corners: [Point; 3], from: Point) -> bool {
    let flat = corners.map(|corner| [corner[0] - from[0], corner[1] - from[1]]);
    let side = |a: [f64; 2], b: [f64; 2]| a[0] * b[1] - a[1] * b[0];
    let (u, v, w) = (side(flat[1], flat[2]), side(flat[2], flat[0]), side(flat[0], flat[1]));
    let whole = u + v + w;
    if whole == 0.0 || (u < 0.0 || v < 0.0 || w < 0.0) && (u > 0.0 || v > 0.0 || w > 0.0) {
        return false;
    }
    (u * corners[0][2] + v * corners[1][2] + w * corners[2][2]) / whole > from[2]
}

fn face_outward(raw: &mut Raw) -> usize {
    let halves = halves(&raw.triangles);
    let found = shells(&raw.triangles, &halves);
    let mut turned = 0;
    for triangle in (0..raw.triangles.len()).filter(|triangle| found.turned[*triangle]) {
        raw.flip(triangle);
        turned += 1;
    }
    let mut volumes = vec![0.0; found.count];
    let mut sizes = vec![0usize; found.count];
    let mut starts = vec![[0.0; 3]; found.count];
    for (triangle, shell) in found.of.iter().enumerate() {
        let shell = *shell as usize;
        let [a, b, c] = raw.corners(triangle);
        if sizes[shell] == 0 {
            starts[shell] = a;
        }
        let [a, b, c] = [a, b, c].map(|point| subtract(point, starts[shell]));
        volumes[shell] += dot(a, cross(b, c)) / 6.0;
        sizes[shell] += 1;
    }
    let mut inverted: Vec<usize> = (0..found.count).filter(|shell| volumes[*shell] < 0.0).collect();
    if inverted.is_empty() {
        return turned;
    }
    inverted.sort_by(|a, b| volumes[*a].total_cmp(&volumes[*b]));
    let total = |sign: f64| volumes.iter().filter(|volume| **volume * sign > 0.0).map(|volume| volume.abs()).sum::<f64>();
    if total(-1.0) > total(1.0) {
        let largest = inverted[0];
        let is_outside = |shell: usize| shell == largest || volumes[shell].abs() < volumes[largest].abs();
        if (0..found.count).all(is_outside) {
            volumes.iter_mut().for_each(|volume| *volume = -*volume);
            (0..raw.triangles.len()).for_each(|triangle| raw.flip(triangle));
            turned += raw.triangles.len();
            inverted = (0..found.count).filter(|shell| volumes[*shell] < 0.0).collect();
            inverted.sort_by(|a, b| volumes[*a].total_cmp(&volumes[*b]));
        }
    }
    inverted.truncate(MOST_ASKED);
    let mut votes: Vec<HashMap<u32, u32>> = vec![HashMap::new(); inverted.len()];
    if !inverted.is_empty() {
        let probes: Vec<Point> = inverted.iter().map(|shell| add(starts[*shell], [1.234e-5, 2.345e-5, 0.0])).collect();
        for (triangle, shell) in found.of.iter().enumerate() {
            let corners = raw.corners(triangle);
            let range = |axis: usize| {
                let values = corners.map(|corner| corner[axis]);
                (values[0].min(values[1]).min(values[2]), values[0].max(values[1]).max(values[2]))
            };
            let (x, y) = (range(0), range(1));
            for (index, probe) in probes.iter().enumerate() {
                if probe[0] >= x.0 && probe[0] <= x.1 && probe[1] >= y.0 && probe[1] <= y.1 && inverted[index] != *shell as usize && crosses(corners, *probe) {
                    *votes[index].entry(*shell).or_default() += 1;
                }
            }
        }
    }
    let is_cavity: Vec<bool> = votes
        .iter()
        .map(|crossed| crossed.iter().any(|(shell, count)| count % 2 == 1 && volumes[*shell as usize] > 0.0))
        .collect();
    let flipped: Vec<usize> = inverted.iter().zip(&is_cavity).filter(|(_, cavity)| !**cavity).map(|(shell, _)| *shell).collect();
    if !flipped.is_empty() {
        let mut is_flipped = vec![false; found.count];
        flipped.iter().for_each(|shell| is_flipped[*shell] = true);
        for triangle in (0..raw.triangles.len()).filter(|triangle| is_flipped[found.of[*triangle] as usize]) {
            raw.flip(triangle);
            turned += 1;
        }
    }
    turned
}

fn open_halves(raw: &Raw) -> (Vec<u32>, usize) {
    let halves = halves(&raw.triangles);
    let mut open = Vec::new();
    let mut crowded = 0;
    for group in halves.chunk_by(|a, b| (a.low, a.high) == (b.low, b.high)) {
        match group.len() {
            1 => open.push(group[0].half),
            2 => {}
            _ => crowded += 1,
        }
    }
    (open, crowded)
}

fn loops(raw: &Raw, open: &[u32]) -> Vec<Vec<u32>> {
    let start = |half: u32| raw.triangles[half as usize / 3][(half as usize % 3 + 1) % 3];
    let end = |half: u32| raw.triangles[half as usize / 3][half as usize % 3];
    let mut from: HashMap<u32, Vec<u32>, Mixed> = HashMap::default();
    open.iter().for_each(|half| from.entry(start(*half)).or_default().push(*half));
    let mut found = Vec::new();
    for first in open {
        if !from.get(&start(*first)).is_some_and(|halves| halves.contains(first)) {
            continue;
        }
        let mut chain = Vec::new();
        let mut places: HashMap<u32, usize, Mixed> = HashMap::default();
        let mut at = start(*first);
        while let Some(half) = from.get_mut(&at).and_then(Vec::pop) {
            places.insert(at, chain.len());
            chain.push(half);
            at = end(half);
            if let Some(known) = places.get(&at).copied() {
                let ring = chain.split_off(known);
                for half in &ring {
                    places.remove(&start(*half));
                }
                found.push(ring);
                if chain.is_empty() {
                    break;
                }
            }
        }
        if !chain.is_empty() {
            found.push(chain);
        }
    }
    found
}

fn close(raw: &mut Raw, open: &[u32], size: f64, repairs: &mut Repairs) {
    for chain in loops(raw, open) {
        let corner = |half: u32| raw.triangles[half as usize / 3][(half as usize % 3 + 1) % 3];
        let ring: Vec<u32> = chain.iter().map(|half| corner(*half)).collect();
        let last = chain[chain.len() - 1] as usize;
        let is_closed = raw.triangles[last / 3][last % 3] == ring[0];
        if !is_closed || !(3..=MOST_CORNERS).contains(&ring.len()) {
            repairs.open_holes += usize::from(!is_closed || ring.len() > MOST_CORNERS);
            continue;
        }
        let points: Vec<Point> = ring.iter().map(|point| raw.points[*point as usize]).collect();
        let middle = scale(points.iter().copied().fold([0.0; 3], add), 1.0 / points.len() as f64);
        let around = |index: usize| points[index % points.len()];
        let normal = (0..points.len()).map(|index| area_vector([middle, around(index), around(index + 1)])).fold([0.0; 3], add);
        let extent = points.iter().map(|point| 2.0 * length(subtract(*point, middle))).fold(0.0, f64::max);
        let Some(normal) = unit(normal) else {
            repairs.open_holes += 1;
            continue;
        };
        let bent = points.iter().map(|point| dot(subtract(*point, middle), normal).abs()).fold(0.0, f64::max);
        if extent > SMALL_HOLE * size && bent > FLATNESS * extent {
            repairs.open_holes += 1;
            continue;
        }
        let [across, up] = perpendicular(normal);
        let flat: Vec<[f64; 2]> = points.iter().map(|point| subtract(*point, middle)).map(|point| [dot(point, across), dot(point, up)]).collect();
        let triangles = polygon::triangulate(&flat, &[(0..ring.len() as u32).collect()]);
        for triangle in triangles {
            let neighbor = chain[triangle[0] as usize] as usize;
            raw.triangles.push(triangle.map(|corner| ring[corner as usize]));
            if !raw.colors.is_empty() {
                raw.colors.push([raw.colors[neighbor / 3][(neighbor % 3 + 1) % 3]; 3]);
            }
            if !raw.textured.is_empty() {
                let mut textured = raw.textured[neighbor / 3];
                textured.places = [textured.places[(neighbor % 3 + 1) % 3]; 3];
                raw.textured.push(textured);
            }
        }
        repairs.closed_holes += 1;
    }
}

pub fn repair(raw: &mut Raw) -> Repairs {
    let mut repairs = Repairs { joined_corners: join_equal(raw), ..Repairs::default() };
    repairs.removed_triangles = remove_useless(raw);
    let size = raw.bounds().map_or(0.0, |[low, high]| length(subtract(high, low)));
    let (mut open, _) = open_halves(raw);
    for share in [2e-6, 2e-5] {
        if open.is_empty() {
            break;
        }
        let mut corners: Vec<u32> =
            open.iter().flat_map(|half| [0, 1].map(|end| raw.triangles[*half as usize / 3][(*half as usize % 3 + end) % 3])).collect();
        corners.sort_unstable();
        corners.dedup();
        let mut tried = raw.clone();
        let joined = join_near(&mut tried, &corners, (size * share).max(1e-7 * size));
        if joined == 0 {
            continue;
        }
        let removed = remove_useless(&mut tried);
        let (left, _) = open_halves(&tried);
        if left.len() < open.len() {
            *raw = tried;
            open = left;
            repairs.joined_corners += joined;
            repairs.removed_triangles += removed;
        }
    }
    repairs.turned_triangles = face_outward(raw);
    let (open, crowded) = open_halves(raw);
    repairs.crowded_edges = crowded;
    if !open.is_empty() {
        close(raw, &open, size, &mut repairs);
        repairs.removed_triangles += remove_useless(raw);
    }
    repairs.shells = shells(&raw.triangles, &halves(&raw.triangles)).count;
    repairs
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn cube(raw: &mut Raw, at: Point, size: f64, is_inverted: bool) {
        let start = raw.points.len() as u32;
        raw.points.extend((0..8).map(|corner| add(at, [corner & 1, corner >> 1 & 1, corner >> 2].map(|value| f64::from(value) * size))));
        let faces = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
        for [a, b, c, d] in faces {
            for triangle in [[a, b, c], [a, c, d]] {
                let [a, b, c] = triangle.map(|corner| corner + start);
                raw.triangles.push(if is_inverted { [a, c, b] } else { [a, b, c] });
            }
        }
    }

    #[test]
    fn loose_corners_are_joined_and_duplicates_removed() {
        let mut raw = Raw::default();
        cube(&mut raw, [0.0; 3], 10.0, false);
        raw.points = raw.triangles.iter().flatten().map(|point| raw.points[*point as usize]).collect();
        raw.triangles = (0..12).map(|triangle| [triangle * 3, triangle * 3 + 1, triangle * 3 + 2]).collect();
        raw.points[4] = add(raw.points[4], [1e-5, 0.0, 0.0]);
        raw.triangles.push(raw.triangles[3]);
        let repairs = repair(&mut raw);
        assert_eq!((raw.points.len() - 8 <= 1, raw.triangles.len()), (true, 12));
        assert_eq!((repairs.removed_triangles, repairs.open_holes, repairs.closed_holes, repairs.shells), (1, 0, 0, 1), "{repairs:?}");
        assert!((raw.volume() - 1000.0).abs() < 1e-2);
    }

    #[test]
    fn holes_are_closed_and_faces_turned_outward() {
        let mut raw = Raw::default();
        cube(&mut raw, [0.0; 3], 10.0, false);
        raw.triangles.drain(2..4);
        [1, 4, 7].into_iter().for_each(|triangle| raw.flip(triangle));
        let repairs = repair(&mut raw);
        assert_eq!((repairs.closed_holes, repairs.open_holes, repairs.turned_triangles), (1, 0, 3));
        assert!((raw.volume() - 1000.0).abs() < 1e-9 && open_halves(&raw).0.is_empty());
    }

    #[test]
    fn a_mirrored_piece_is_turned_but_its_cavity_stays_a_cavity() {
        for is_inverted in [false, true] {
            let mut raw = Raw::default();
            cube(&mut raw, [0.0; 3], 10.0, is_inverted);
            cube(&mut raw, [2.0; 3], 3.0, !is_inverted);
            cube(&mut raw, [20.0; 3], 4.0, true);
            let repairs = repair(&mut raw);
            assert!((raw.volume() - (1000.0 - 27.0 + 64.0)).abs() < 1e-9, "{is_inverted} {} {repairs:?}", raw.volume());
            assert_eq!(repairs.shells, 3);
        }
    }

    #[test]
    fn a_large_crooked_opening_is_reported_and_left_open() {
        let mut raw = Raw::default();
        cube(&mut raw, [0.0; 3], 10.0, false);
        raw.points[7] = [10.0, 10.0, 14.0];
        raw.triangles.drain(2..4);
        assert_eq!(repair(&mut raw).open_holes, 1);
    }
}
