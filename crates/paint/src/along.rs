use std::collections::HashMap;

use crate::cleanup::main_shade;
use crate::stroke::Shades;
use crate::surface::{NONE, Surface};
use crate::vector::{length, subtract};

pub const RIM: f32 = 0.9;
const FAR: f32 = 5.0;
const LEAST_BESIDE: f32 = 0.2;
const UNDECIDED: f32 = 25.0;
const MOST_ROUNDS: usize = 3;
const LARGEST_SHARE: f32 = 0.12;
const LARGEST_THIN_SHARE: f32 = 0.3;
const LARGEST_CRUMB: f32 = 0.6;
const LINE: f32 = 2.0;
const WHOLE: f32 = 1.6;
const DEEPEST: f32 = 1.6;
const MOSTLY_BESIDE: f32 = 0.6;
const LEAST_BORDER: f32 = 0.2;

#[derive(Clone, Copy, Debug)]
pub struct Rims {
    pub width: f32,
    pub between_two_colors: bool,
}

impl Rims {
    pub fn of_area(scale: f32) -> Self {
        Self { width: RIM / scale.max(1e-9), between_two_colors: false }
    }

    pub fn of_stroke(scale: f32) -> Self {
        Self { between_two_colors: true, ..Self::of_area(scale) }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Along {
    pub changes: Vec<(u32, Shades)>,
    pub area: f32,
    pub undecided: Vec<(u32, Shades)>,
    pub undecided_area: f32,
}

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Whole,
    Thin,
}

#[derive(Default)]
struct Borders {
    beside: f32,
    outside: f32,
    is_cut: bool,
    source: u32,
    repainted: f32,
}

struct Sources {
    of: Vec<u32>,
    areas: Vec<f32>,
}

impl Sources {
    fn new(surface: &Surface, faces: impl Iterator<Item = u32>, is_own: impl Fn(u32) -> bool) -> Self {
        let mut found = Self { of: vec![NONE; surface.areas.len()], areas: Vec::new() };
        for start in faces {
            if found.of[start as usize] != NONE {
                continue;
            }
            let number = found.areas.len() as u32;
            found.of[start as usize] = number;
            let (mut open, mut area) = (vec![start], 0.0);
            while let Some(face) = open.pop() {
                area += surface.areas[face as usize];
                for link in surface.links(face as usize) {
                    if found.of[link.other as usize] == NONE && is_own(link.other) {
                        found.of[link.other as usize] = number;
                        open.push(link.other);
                    }
                }
            }
            found.areas.push(area);
        }
        found
    }
}

struct Region {
    faces: Vec<u32>,
    place: Vec<u32>,
}

impl Region {
    fn at(&self, face: u32) -> Option<usize> {
        self.place.get(face as usize).filter(|place| **place != NONE).map(|place| *place as usize)
    }
}

fn near(surface: &Surface, starts: &[u32], far: f32, inside: impl Fn(u32) -> bool) -> Region {
    let mut region = Region { faces: Vec::new(), place: vec![NONE; surface.areas.len()] };
    for start in starts {
        if region.at(*start).is_none() {
            region.place[*start as usize] = region.faces.len() as u32;
            region.faces.push(*start);
        }
    }
    let mut from: Vec<u32> = region.faces.clone();
    let mut at = 0;
    while at < region.faces.len() {
        let (face, origin) = (region.faces[at], from[at]);
        for link in surface.links(face as usize) {
            let is_close = || length(subtract(surface.centers[link.other as usize], surface.centers[origin as usize])) < far;
            if region.at(link.other).is_none() && inside(link.other) && is_close() {
                region.place[link.other as usize] = region.faces.len() as u32;
                region.faces.push(link.other);
                from.push(origin);
            }
        }
        at += 1;
    }
    region
}

fn race(surface: &Surface, region: &Region, starts: impl Iterator<Item = (usize, f32)>, far: f32, is_open: impl Fn(u32) -> bool) -> Vec<f32> {
    let mut costs = vec![f32::INFINITY; region.faces.len()];
    let mut queue = std::collections::BinaryHeap::new();
    for (at, cost) in starts {
        if cost < costs[at] {
            costs[at] = cost;
            queue.push(std::cmp::Reverse(((cost / far * 65_536.0) as u32, at as u32)));
        }
    }
    while let Some(std::cmp::Reverse((key, at))) = queue.pop() {
        let (at, cost) = (at as usize, costs[at as usize]);
        if (cost / far * 65_536.0) as u32 != key || cost > far {
            continue;
        }
        let face = region.faces[at] as usize;
        for link in surface.links(face).iter().filter(|link| is_open(link.other)) {
            let Some(other) = region.at(link.other) else { continue };
            let next = cost + length(subtract(surface.centers[face], surface.centers[link.other as usize]));
            if next < costs[other] {
                costs[other] = next;
                queue.push(std::cmp::Reverse(((next / far * 65_536.0) as u32, other as u32)));
            }
        }
    }
    costs
}

fn thin(surface: &Surface, region: &Region, width: f32, is_own: impl Fn(u32) -> bool + Copy) -> (Vec<bool>, Vec<f32>) {
    let half = |face: u32| surface.areas[face as usize].sqrt() * 0.4;
    let is_border = |face: u32| surface.links(face as usize).iter().any(|link| !is_own(link.other));
    let own = || region.faces.iter().enumerate().filter(|(_, face)| is_own(**face));
    let inner = race(surface, region, own().filter(|(_, face)| is_border(**face)).map(|(at, face)| (at, half(*face))), width * 2.0, is_own);
    let reached = race(surface, region, own().filter(|(at, _)| inner[*at] >= width * 0.5).map(|(at, _)| (at, 0.0)), width, is_own);
    let is_thin = region.faces.iter().enumerate().map(|(at, face)| is_own(*face) && reached[at] > width * 0.75).collect();
    (is_thin, inner)
}

fn groups(surface: &Surface, region: &Region, is_wanted: impl Fn(usize) -> bool) -> Vec<Vec<usize>> {
    let mut seen = vec![false; region.faces.len()];
    let mut found = Vec::new();
    for start in 0..seen.len() {
        if seen[start] || !is_wanted(start) {
            continue;
        }
        seen[start] = true;
        let (mut group, mut next) = (vec![start], 0);
        while next < group.len() {
            for link in surface.links(region.faces[group[next]] as usize) {
                if let Some(other) = region.at(link.other).filter(|other| !seen[*other] && is_wanted(*other)) {
                    seen[other] = true;
                    group.push(other);
                }
            }
            next += 1;
        }
        found.push(group);
    }
    found
}

pub fn along(surface: &Surface, before: &[Shades], changes: &[(u32, Shades)], open: impl Fn(u32) -> u8, rims: &Rims) -> Along {
    let mut result = Along::default();
    let mut all = changes.to_vec();
    for round in 0..MOST_ROUNDS {
        let found = once(surface, before, &all, &open, rims, round == 0);
        (result.undecided, result.undecided_area) = (found.undecided, found.undecided_area);
        if found.changes.is_empty() {
            break;
        }
        result.area += found.area;
        all.extend(&found.changes);
        result.changes.extend(found.changes);
    }
    let last: HashMap<u32, Shades> = result.changes.iter().copied().collect();
    result.changes = last.into_iter().collect();
    result.changes.sort_unstable();
    result
}

fn once(surface: &Surface, before: &[Shades], changes: &[(u32, Shades)], open: impl Fn(u32) -> u8, rims: &Rims, is_first: bool) -> Along {
    let mut result = Along::default();
    let mut new = before.to_vec();
    changes.iter().for_each(|(face, shades)| new[*face as usize] = *shades);
    let after = |face: u32| new[face as usize];
    let was = |face: u32| main_shade(&before[face as usize]);
    let is = |face: u32| main_shade(&after(face));
    let mut starts: HashMap<(u8, u8), Vec<u32>> = HashMap::new();
    for (face, _) in changes.iter().filter(|(face, _)| was(*face) != is(*face)) {
        let (old, color) = (was(*face), is(*face));
        for link in surface.links(*face as usize) {
            if is(link.other) == old && was(link.other) == old && open(link.other) != 0 {
                starts.entry((old, color)).or_default().push(link.other);
            }
        }
    }
    let mut starts: Vec<_> = starts.into_iter().collect();
    starts.sort_unstable_by_key(|(colors, _)| *colors);
    let far = rims.width * FAR;
    for ((old, color), mut starts) in starts {
        starts.sort_unstable();
        starts.dedup();
        let is_left = |face: u32| is(face) == old && was(face) == old && open(face) != 0;
        let is_repainted = |face: u32| was(face) == old && is(face) == color;
        let left = near(surface, &starts, far, is_left);
        let (is_thin, depth) = thin(surface, &left, rims.width, |face| is(face) == old);
        let around = near(surface, &left.faces, rims.width * LINE * 2.0, |face| was(face) == old);
        let (was_thin, _) = thin(surface, &around, rims.width * LINE, |face| was(face) == old);
        let was_thin: Vec<bool> = left.faces.iter().map(|face| around.at(*face).is_some_and(|at| was_thin[at])).collect();
        let area = |group: &[usize]| group.iter().map(|at| surface.areas[left.faces[*at] as usize]).sum::<f32>();
        let mut is_taken = vec![false; left.faces.len()];
        let sources = Sources::new(surface, changes.iter().map(|(face, _)| *face).filter(|face| is_repainted(*face)), is_repainted);
        let mut taken_from = vec![NONE; left.faces.len()];
        let borders = |group: &[usize], is_taken: &[bool], taken_from: &[u32]| {
            let mut borders = Borders::default();
            let mut beside = Vec::new();
            for link in group.iter().flat_map(|at| surface.links(left.faces[*at] as usize)) {
                let is_joined = left.at(link.other).is_some_and(|at| is_taken[at]);
                beside.extend(Some(sources.of[link.other as usize]).filter(|source| *source != NONE));
                beside.extend(left.at(link.other).map(|at| taken_from[at]).filter(|source| *source != NONE));
                if is(link.other) == color || is_joined {
                    borders.beside += link.length;
                } else if is(link.other) == old {
                    borders.is_cut |= left.at(link.other).is_none();
                } else {
                    borders.outside += link.length;
                }
            }
            beside.sort_unstable();
            beside.dedup();
            borders.source = beside.iter().copied().max_by(|a, b| sources.areas[*a as usize].total_cmp(&sources.areas[*b as usize])).unwrap_or(NONE);
            borders.repainted = beside.iter().map(|source| sources.areas[*source as usize]).sum();
            borders
        };
        let is_rim = |group: &[usize], borders: &Borders, width: f32, share: f32| {
            area(group) <= borders.beside * width && area(group) <= borders.repainted * share && borders.beside > borders.outside * LEAST_BESIDE && (!rims.between_two_colors || borders.outside > borders.beside * LEAST_BORDER)
        };
        let limit = |borders: &Borders| rims.width * if borders.beside > borders.outside * MOSTLY_BESIDE { DEEPEST } else { 1.0 };
        let is_detail = |group: &[usize]| {
            let line: f32 = group.iter().filter(|at| was_thin[**at]).map(|at| surface.areas[left.faces[*at] as usize]).sum();
            let size = area(group);
            size > LARGEST_CRUMB * rims.width * rims.width && line > size * 0.5
        };
        for step in if is_first { &[Step::Whole, Step::Thin, Step::Whole][..] } else { &[Step::Whole] } {
            let wanted: Vec<bool> = (0..left.faces.len()).map(|at| !is_taken[at] && (*step == Step::Whole || is_thin[at] && !was_thin[at])).collect();
            for group in groups(surface, &left, |at| wanted[at]) {
                let borders = borders(&group, &is_taken, &taken_from);
                let is_rim = match step {
                    Step::Whole => !borders.is_cut && !is_detail(&group) && group.iter().all(|at| depth[*at] < limit(&borders)) && is_rim(&group, &borders, rims.width * WHOLE, LARGEST_SHARE),
                    _ => is_rim(&group, &borders, rims.width, LARGEST_THIN_SHARE),
                };
                if is_rim {
                    group.iter().for_each(|at| (is_taken[*at], taken_from[*at]) = (true, borders.source));
                }
            }
        }
        for group in groups(surface, &left, |at| !is_taken[at]) {
            let (borders, size) = (borders(&group, &is_taken, &taken_from), area(&group));
            let is_leftover = !borders.is_cut && !is_detail(&group) && size <= borders.repainted * LARGEST_SHARE && size < UNDECIDED * rims.width * rims.width && borders.beside > borders.outside * LEAST_BESIDE;
            if is_leftover && !rims.between_two_colors {
                let faces = group.iter().map(|at| left.faces[*at]);
                result.undecided.extend(faces.map(|face| (face, repainted(after(face), old, color, open(face)))));
                result.undecided_area += size;
            }
        }
        let is_kept = |face: u32| is(face) == old && left.at(face).is_none_or(|at| !is_taken[at]);
        let mut edges: Vec<u32> = Vec::new();
        let taken = || left.faces.iter().enumerate().filter(|(at, _)| is_taken[*at]).map(|(_, face)| *face);
        for face in taken() {
            result.changes.push((face, repainted(after(face), old, color, open(face))));
            result.area += surface.areas[face as usize];
        }
        let painted = changes.iter().map(|(face, _)| *face).filter(|face| is_repainted(*face));
        for face in painted.chain(taken()) {
            edges.extend(surface.links(face as usize).iter().map(|link| link.other));
            edges.push(face);
        }
        edges.sort_unstable();
        edges.dedup();
        for face in edges {
            let own = after(face);
            let is_partly = own.contains(&old) && is(face) != old && left.at(face).is_none_or(|at| !is_taken[at]);
            if is_partly && open(face) != 0 && !surface.links(face as usize).iter().any(|link| is_kept(link.other)) {
                let next = repainted(own, old, color, open(face));
                if next != own {
                    result.area += surface.areas[face as usize] * (0..4).filter(|at| next[*at] != own[*at]).count() as f32 / 4.0;
                    result.changes.push((face, next));
                }
            }
        }
    }
    result
}

fn repainted(shades: Shades, old: u8, color: u8, open: u8) -> Shades {
    std::array::from_fn(|at| if shades[at] == old && open >> at & 1 == 1 { color } else { shades[at] })
}


#[cfg(test)]
mod tests {
    use slicer_model::Mesh;

    use super::*;

    const STEP: f32 = 0.125;

    fn sheet() -> Surface {
        let mut mesh = Mesh::default();
        for index in 0..161u32 * 161 {
            mesh.vertices.push([(index % 161) as f32 * STEP, (index / 161) as f32 * STEP, 0.0]);
        }
        for index in (0..161 * 160u32).filter(|index| index % 161 != 160) {
            mesh.triangles.extend([[index, index + 1, index + 162], [index, index + 162, index + 161]]);
        }
        Surface::new(&mesh)
    }

    fn painted(surface: &Surface, color: impl Fn(f32, f32) -> u8) -> Vec<Shades> {
        surface.centers.iter().map(|center| [color(center[0], center[1]); 4]).collect()
    }

    fn part(surface: &Surface, inside: impl Fn(f32, f32) -> bool, color: u8) -> Vec<(u32, Shades)> {
        (0..surface.centers.len() as u32).filter(|face| inside(surface.centers[*face as usize][0], surface.centers[*face as usize][1])).map(|face| (face, [color; 4])).collect()
    }

    fn after(shades: &[Shades], changes: &[(u32, Shades)], found: &Along) -> Vec<Shades> {
        let mut after = shades.to_vec();
        changes.iter().chain(&found.changes).for_each(|(face, new)| after[*face as usize] = *new);
        after
    }

    fn left(surface: &Surface, shades: &[Shades], color: u8, low: [f32; 2], high: [f32; 2]) -> f32 {
        let is_in = |face: &usize| (0..2).all(|axis| (low[axis]..high[axis]).contains(&surface.centers[*face][axis]));
        (0..shades.len()).filter(is_in).map(|face| surface.areas[face] * shades[face].iter().filter(|shade| **shade == color).count() as f32 / 4.0).sum()
    }

    #[test]
    fn a_ragged_rim_of_the_old_color_goes_along() {
        let surface = sheet();
        let shades = painted(&surface, |x, y| if y < 10.5 + 0.4 * (x * 5.0).sin() { 2 } else { 1 });
        let changes = part(&surface, |_, y| y < 10.0, 4);
        let found = along(&surface, &shades, &changes, |_| 15, &Rims::of_area(1.0));
        let after = after(&shades, &changes, &found);
        assert_eq!((left(&surface, &after, 2, [0.0; 2], [20.0; 2]), found.undecided.len()), (0.0, 0));
        assert!((found.area - 10.0).abs() < 1.5, "{}", found.area);
        assert_eq!(left(&surface, &after, 1, [0.0; 2], [20.0; 2]), left(&surface, &shades, 1, [0.0; 2], [20.0; 2]));
    }

    #[test]
    fn details_other_areas_lashes_and_protected_paint_stay() {
        let surface = sheet();
        let pupil = |x: f32, y: f32| (x - 5.0).hypot(y - 14.0) < 1.5;
        let apart = |x: f32, y: f32| (12.0..18.0).contains(&x) && (10.9..11.3).contains(&y);
        let lash = |x: f32, y: f32| (15.0..15.5).contains(&x) && (5.0..10.0).contains(&y) || (15.0..19.0).contains(&x) && (9.5..10.0).contains(&y);
        let shades = painted(&surface, |x, y| if y < 5.5 || pupil(x, y) || apart(x, y) || lash(x, y) { 2 } else { 1 });
        let changes = part(&surface, |_, y| y < 5.0, 4);
        let found = along(&surface, &shades, &changes, |_| 15, &Rims::of_area(1.0));
        let done = after(&shades, &changes, &found);
        assert_eq!(left(&surface, &done, 2, [0.0, 5.0], [14.0, 5.6]), 0.0);
        for (low, high) in [([3.0, 12.0], [7.0, 16.0]), ([11.0, 10.5], [19.0, 12.0]), ([14.5, 6.5], [20.0, 10.2])] {
            assert_eq!(left(&surface, &done, 2, low, high), left(&surface, &shades, 2, low, high), "{low:?}");
        }
        let half = along(&surface, &shades, &changes, |face| if surface.centers[face as usize][0] < 7.0 { 0 } else { 15 }, &Rims::of_area(1.0));
        let done = after(&shades, &changes, &half);
        assert_eq!(left(&surface, &done, 2, [0.0, 5.0], [6.9, 5.6]), left(&surface, &shades, 2, [0.0, 5.0], [6.9, 5.6]));
    }

    #[test]
    fn half_an_area_and_a_neighbor_that_was_only_touched_stay() {
        let surface = sheet();
        let shades = painted(&surface, |x, _| if x < 10.0 { 2 } else { 3 });
        let changes = part(&surface, |x, y| x < 10.4 && y < 10.0, 4);
        let found = along(&surface, &shades, &changes, |_| 15, &Rims::of_area(1.0));
        let done = after(&shades, &changes, &found);
        assert!(left(&surface, &done, 2, [0.0, 10.0], [10.0, 20.0]) > 99.0);
        assert!(left(&surface, &done, 3, [10.5, 0.0], [20.0, 20.0]) > 188.0);
        let cell = painted(&surface, |x, y| if (5.0..8.0).contains(&x) && (5.0..6.5).contains(&y) { 3 } else { 1 });
        let changes = part(&surface, |_, y| y < 5.3, 4);
        let found = along(&surface, &cell, &changes, |_| 15, &Rims::of_area(1.0));
        assert!(left(&surface, &after(&cell, &changes, &found), 3, [5.0, 5.3], [8.0, 6.5]) > 3.4);
    }

    #[test]
    fn a_line_left_between_two_strokes_stays_and_a_rim_beside_a_stroke_goes() {
        let surface = sheet();
        let shades = painted(&surface, |_, y| if y < 12.0 { 2 } else { 1 });
        let changes = part(&surface, |_, y| (5.0..8.0).contains(&y) || (8.6..11.5).contains(&y), 4);
        let found = along(&surface, &shades, &changes, |_| 15, &Rims::of_stroke(1.0));
        let done = after(&shades, &changes, &found);
        assert!(left(&surface, &done, 2, [0.0, 8.0], [20.0, 8.6]) > 11.0);
        assert_eq!(left(&surface, &done, 2, [0.0, 11.5], [20.0, 12.5]), 0.0);
        let filled = along(&surface, &shades, &changes, |_| 15, &Rims::of_area(1.0));
        assert_eq!(left(&surface, &after(&shades, &changes, &filled), 2, [0.0, 8.0], [20.0, 8.6]), 0.0);
    }

    #[test]
    fn strange_input_does_no_harm() {
        let surface = sheet();
        let shades = painted(&surface, |x, y| ((x * 3.0) as u8 ^ (y * 2.0) as u8) % 5);
        assert!(along(&surface, &shades, &[], |_| 15, &Rims::of_area(1.0)).changes.is_empty());
        for scale in [0.0, 1e-6, 0.3, 40.0, 1e9] {
            let changes = part(&surface, |x, y| x + y < 17.0, 9);
            let found = along(&surface, &shades, &changes, |_| 15, &Rims::of_area(scale));
            assert!(found.changes.iter().all(|(face, new)| (*face as usize) < shades.len() && new.iter().zip(shades[*face as usize]).all(|(new, old)| *new == 9 || *new == old)));
        }
    }
}
