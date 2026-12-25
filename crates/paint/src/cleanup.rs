use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

use crate::parts::Parts;
use crate::stroke::{Shades, Stroke, covered};
use crate::surface::{NONE, Surface};
use crate::vector::{Point, add, length, scale, subtract};

#[derive(Clone, Copy, Debug)]
pub struct Cleanup {
    pub speck: f32,
    pub smooth: f32,
    pub thinnest: f32,
    pub least_thin: f32,
    pub widen: bool,
}

impl Default for Cleanup {
    fn default() -> Self {
        Self { speck: 0.5, smooth: 0.5, thinnest: 0.42, least_thin: 1.0, widen: false }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Found {
    pub face: u32,
    pub center: Point,
    pub area: f32,
    pub width: f32,
    pub color: u8,
}

#[derive(Clone, Debug, Default)]
pub struct Cleaned {
    pub shades: Vec<Shades>,
    pub specks: Vec<Found>,
    pub doubtful: Vec<Found>,
    pub thin: Vec<Found>,
    pub patches: Vec<Patch>,
}

#[derive(Clone, Debug)]
pub struct Patch {
    pub found: Found,
    pub faces: Vec<u32>,
    pub holder: u8,
}

const DOUBTFUL: f32 = 4.0;
const LEAST_DOT: f32 = 0.08;
const ROUND: f32 = 0.35;
const SPIKE: f32 = 4.0;
const SMALLEST_SMOOTHED: f32 = 1.0;
const TOGETHER: f32 = 3.0;
const APART: f32 = 12.0;
const LARGEST_STAIN: f32 = 60.0;
const MOST_ROUNDS: usize = 8;
const MOST_PASSES: usize = 6;
const MOST_REPEATED: f32 = 0.3;

pub fn main_shade(shades: &Shades) -> u8 {
    let count = |shade: u8| shades.iter().filter(|other| **other == shade).count();
    shades.iter().copied().max_by_key(|shade| (count(*shade), *shade)).unwrap_or(0)
}

pub(crate) struct Islands {
    pub(crate) of: Vec<u32>,
    pub(crate) areas: Vec<f32>,
    pub(crate) members: Vec<Vec<u32>>,
}

pub(crate) fn islands(surface: &Surface, kind: &[u8], wanted: impl Fn(usize) -> bool) -> Islands {
    let mut result = Islands { of: vec![NONE; kind.len()], areas: Vec::new(), members: Vec::new() };
    for start in 0..kind.len() {
        if result.of[start] != NONE || !wanted(start) {
            continue;
        }
        let number = result.areas.len() as u32;
        result.of[start] = number;
        let mut found = vec![start as u32];
        let mut at = 0;
        while at < found.len() {
            for link in surface.links(found[at] as usize) {
                let other = link.other as usize;
                if result.of[other] == NONE && kind[other] == kind[start] && wanted(other) {
                    result.of[other] = number;
                    found.push(link.other);
                }
            }
            at += 1;
        }
        result.areas.push(found.iter().map(|face| surface.areas[*face as usize]).sum());
        result.members.push(found);
    }
    result
}

pub(crate) fn describe(surface: &Surface, members: &[u32], color: u8, width: f32) -> Found {
    let area: f32 = members.iter().map(|face| surface.areas[*face as usize]).sum();
    let sum = members.iter().map(|face| scale(surface.centers[*face as usize], surface.areas[*face as usize])).fold([0.0; 3], add);
    let center = scale(sum, 1.0 / area.max(1e-12));
    let away = |face: u32| length(subtract(surface.centers[face as usize], center));
    let face = members.iter().copied().min_by(|a, b| away(*a).total_cmp(&away(*b))).unwrap_or(0);
    Found { face, center, area, width, color }
}

struct Cluster {
    islands: Vec<usize>,
    area: f32,
    border: f32,
    center: Point,
    color: u8,
    holder: u8,
}

impl Cluster {
    fn roundness(&self) -> f32 {
        4.0 * std::f32::consts::PI * self.area / (self.border * self.border).max(1e-9)
    }
}

fn clusters(surface: &Surface, kind: &[u8], found: &Islands) -> Vec<Cluster> {
    let is_small = |island: u32| found.areas[island as usize] < DOUBTFUL;
    let mut seen = vec![false; found.areas.len()];
    let mut result = Vec::new();
    for start in (0..seen.len()).filter(|island| is_small(*island as u32)) {
        if std::mem::replace(&mut seen[start], true) {
            continue;
        }
        let mut islands = vec![start];
        let mut around = [0.0f32; 256];
        let mut at = 0;
        while at < islands.len() {
            for face in &found.members[islands[at]] {
                for link in surface.links(*face as usize) {
                    let other = found.of[link.other as usize];
                    if other == islands[at] as u32 {
                        continue;
                    }
                    if !is_small(other) {
                        around[kind[link.other as usize] as usize] += link.length;
                    } else if !std::mem::replace(&mut seen[other as usize], true) {
                        islands.push(other as usize);
                    }
                }
            }
            at += 1;
        }
        let members = || islands.iter().flat_map(|island| found.members[*island].iter());
        let area = islands.iter().map(|island| found.areas[*island]).sum::<f32>();
        let sum = members().map(|face| scale(surface.centers[*face as usize], surface.areas[*face as usize])).fold([0.0; 3], add);
        let largest = islands.iter().copied().max_by(|a, b| found.areas[*a].total_cmp(&found.areas[*b])).unwrap_or(start);
        let holder = (0..256).max_by(|a, b| around[*a].total_cmp(&around[*b])).unwrap_or(0) as u8;
        result.push(Cluster {
            area,
            border: around.iter().sum(),
            center: scale(sum, 1.0 / area.max(1e-12)),
            color: kind[found.members[largest][0] as usize],
            holder,
            islands,
        });
    }
    result
}

fn is_changed(before: &[Shades], after: &[Shades], face: u32) -> bool {
    main_shade(&before[face as usize]) != main_shade(&after[face as usize])
}

fn changed_places(surface: &Surface, before: &[Shades], after: &[Shades]) -> Vec<Found> {
    let kind: Vec<u8> = before.iter().map(main_shade).collect();
    let found = islands(surface, &kind, |face| is_changed(before, after, face as u32));
    found.members.iter().map(|members| describe(surface, members, kind[members[0] as usize], 0.0)).collect()
}

fn large_patches(surface: &Surface, cleaned: &Cleaned, settings: &Cleanup, parts: &Parts) -> Vec<Patch> {
    let kind: Vec<u8> = cleaned.shades.iter().map(main_shade).collect();
    let stains = parts.stains(surface, &kind).into_iter().map(|(faces, holder)| Patch { found: describe(surface, &faces, kind[faces[0] as usize], 0.0), faces, holder });
    stains.filter(|patch| patch.found.area >= settings.speck * LARGEST_STAIN).collect()
}

fn remove_stains(surface: &Surface, cleaned: &mut Cleaned, settings: &Cleanup, parts: &Parts, before: &[Shades]) {
    let kind: Vec<u8> = cleaned.shades.iter().map(main_shade).collect();
    for (members, holder) in parts.stains(surface, &kind) {
        let area = |is_wanted: &dyn Fn(u32) -> bool| members.iter().filter(|face| is_wanted(**face)).map(|face| surface.areas[*face as usize]).sum::<f32>();
        if area(&|face| is_changed(before, &cleaned.shades, face)) > MOST_REPEATED * area(&|_| true) {
            continue;
        }
        let stain = describe(surface, &members, kind[members[0] as usize], 0.0);
        if (settings.speck..settings.speck * LARGEST_STAIN).contains(&stain.area) {
            cleaned.specks.push(stain);
            members.iter().for_each(|face| cleaned.shades[*face as usize] = [holder; 4]);
        }
    }
}

fn remove_specks(surface: &Surface, cleaned: &mut Cleaned, settings: &Cleanup) {
    for _ in 0..MOST_ROUNDS {
        let before = cleaned.specks.len();
        remove_specks_once(surface, cleaned, settings);
        if cleaned.specks.len() == before {
            return;
        }
    }
}

fn remove_specks_once(surface: &Surface, cleaned: &mut Cleaned, settings: &Cleanup) {
    cleaned.doubtful.clear();
    let mut kind: Vec<u8> = cleaned.shades.iter().map(main_shade).collect();
    let found = islands(surface, &kind, |_| true);
    let clusters = clusters(surface, &kind, &found);
    let is_round = |cluster: &Cluster| cluster.area >= LEAST_DOT && cluster.roundness() > ROUND;
    let mut cells: HashMap<[i32; 3], Vec<usize>> = HashMap::new();
    let cell = |center: Point| center.map(|value| (value / APART).floor() as i32);
    for (index, cluster) in clusters.iter().enumerate().filter(|(_, cluster)| is_round(cluster)) {
        cells.entry(cell(cluster.center)).or_default().push(index);
    }
    let has_twin = |index: usize| {
        let own = &clusters[index];
        let at = cell(own.center);
        let reach = (own.area.sqrt() * 14.0).min(APART);
        (0..27).any(|shift| {
            let near = [at[0] + shift % 3 - 1, at[1] + shift / 3 % 3 - 1, at[2] + shift / 9 - 1];
            cells.get(&near).into_iter().flatten().any(|other| {
                let twin = &clusters[*other];
                *other != index
                    && twin.color == own.color
                    && twin.holder == own.holder
                    && twin.area.min(own.area) > 0.5 * twin.area.max(own.area)
                    && length(subtract(twin.center, own.center)) < reach
            })
        })
    };
    for (index, cluster) in clusters.iter().enumerate() {
        let is_kept = cluster.area >= settings.speck || (is_round(cluster) && (cluster.islands.len() > 1 || has_twin(index)));
        for island in &cluster.islands {
            let members = &found.members[*island];
            let color = kind[members[0] as usize];
            if is_kept && (found.areas[*island] >= LEAST_DOT || cluster.islands.len() > 1) {
                cleaned.doubtful.push(describe(surface, members, color, 0.0));
            } else if cluster.border > 0.0 {
                cleaned.specks.push(describe(surface, members, color, 0.0));
            }
        }
        if !is_kept && cluster.border > 0.0 {
            for face in cluster.islands.iter().flat_map(|island| found.members[*island].iter()) {
                kind[*face as usize] = cluster.holder;
                cleaned.shades[*face as usize] = [cluster.holder; 4];
            }
        }
    }
}

fn race(surface: &Surface, starts: &[(u32, f32)], far: f32, inside: impl Fn(u32, u32) -> bool) -> Vec<f32> {
    let mut costs = vec![f32::INFINITY; surface.areas.len()];
    let mut queue = BinaryHeap::new();
    for (face, cost) in starts {
        if *cost < costs[*face as usize] {
            costs[*face as usize] = *cost;
            queue.push(Reverse(((cost * 1024.0) as u32, *face)));
        }
    }
    while let Some(Reverse((key, face))) = queue.pop() {
        let cost = costs[face as usize];
        if (cost * 1024.0) as u32 != key || cost > far {
            continue;
        }
        for link in surface.links(face as usize).iter().filter(|link| inside(face, link.other)) {
            let next = cost + length(subtract(surface.centers[face as usize], surface.centers[link.other as usize]));
            if next < costs[link.other as usize] {
                costs[link.other as usize] = next;
                queue.push(Reverse(((next * 1024.0) as u32, link.other)));
            }
        }
    }
    costs
}

fn thin(surface: &Surface, kind: &[u8], width: f32) -> (Vec<bool>, Vec<f32>) {
    let half = |face: u32| surface.areas[face as usize].sqrt() * 0.4;
    let borders: Vec<(u32, f32)> = (0..kind.len() as u32)
        .filter(|face| surface.links(*face as usize).iter().any(|link| kind[link.other as usize] != kind[*face as usize]))
        .map(|face| (face, half(face)))
        .collect();
    let same = |a: u32, b: u32| kind[a as usize] == kind[b as usize];
    let inner = race(surface, &borders, width, same);
    let middles: Vec<(u32, f32)> =
        (0..kind.len() as u32).filter(|face| inner[*face as usize] >= width * 0.5).map(|face| (face, 0.0)).collect();
    let reached = race(surface, &middles, width, same);
    let is_thin = (0..kind.len()).map(|face| reached[face] > width * 0.75 && inner[face].is_finite()).collect();
    (is_thin, inner)
}

fn smooth(surface: &Surface, shades: &mut [Shades], settings: &Cleanup) {
    let kind: Vec<u8> = shades.iter().map(main_shade).collect();
    let (mut is_held, inner) = thin(surface, &kind, settings.smooth * 1.6);
    let lines = islands(surface, &kind, |face| is_held[face]);
    for (members, area) in lines.members.iter().zip(&lines.areas) {
        let color = kind[members[0] as usize];
        let is_attached = members.iter().any(|face| {
            surface.links(*face as usize).iter().any(|link| kind[link.other as usize] == color && !is_held[link.other as usize])
        });
        if is_attached && *area < SPIKE * settings.smooth * settings.smooth {
            members.iter().for_each(|face| is_held[*face as usize] = false);
        }
    }
    let whole = islands(surface, &kind, |_| true);
    for (members, _) in whole.members.iter().zip(&whole.areas).filter(|(_, area)| **area < SMALLEST_SMOOTHED) {
        members.iter().for_each(|face| is_held[*face as usize] = true);
    }
    let live: Vec<u32> =
        (0..kind.len() as u32).filter(|face| inner[*face as usize] < settings.smooth * 1.6 && !is_held[*face as usize]).collect();
    for (face, new) in diffuse(surface, shades, live, settings.smooth) {
        shades[face as usize] = new;
    }
}

fn diffuse(surface: &Surface, shades: &[Shades], mut band: Vec<u32>, radius: f32) -> Vec<(u32, Shades)> {
    let kind = |face: u32| main_shade(&shades[face as usize]);
    let mut place = vec![NONE; shades.len()];
    let live = band.len();
    band.iter().enumerate().for_each(|(at, face)| place[*face as usize] = at as u32);
    for at in 0..live {
        for link in surface.links(band[at] as usize) {
            if place[link.other as usize] == NONE {
                place[link.other as usize] = band.len() as u32;
                band.push(link.other);
            }
        }
    }
    let mut colors: Vec<u8> = band.iter().map(|face| kind(*face)).collect();
    colors.sort_unstable();
    colors.dedup();
    let steps: f32 = band[..live]
        .iter()
        .flat_map(|face| surface.links(*face as usize).iter().map(|link| length(subtract(surface.centers[*face as usize], surface.centers[link.other as usize]))))
        .sum();
    let links: usize = band[..live].iter().map(|face| surface.links(*face as usize).len()).sum();
    let step = (steps / links.max(1) as f32).max(1e-3);
    let turns = ((radius / step).powi(2) * 1.5).ceil().clamp(1.0, 150.0) as usize;
    let mut best = vec![([f32::MIN; 4], [0u8; 4]); live];
    let mut corners = vec![(0.0f32, 0.0f32); surface.vertices.len()];
    for color in colors {
        let mut field: Vec<f32> = band
            .iter()
            .map(|face| shades[*face as usize].iter().filter(|shade| **shade == color).count() as f32 / 4.0)
            .collect();
        for _ in 0..turns {
            let next = crate::vector::fill(live, |at| {
                let face = band[at] as usize;
                let (mut sum, mut total) = (field[at] * 0.5, 0.5);
                for link in surface.links(face) {
                    let weight = (-(3.0 * link.bend.max(0.0)).powi(2)).exp() * link.length / step;
                    sum += field[place[link.other as usize] as usize] * weight;
                    total += weight;
                }
                sum / total
            });
            field[..live].copy_from_slice(&next);
        }
        for face in &band {
            surface.corners[*face as usize].iter().for_each(|vertex| corners[*vertex as usize] = (0.0, 0.0));
        }
        for (at, face) in band.iter().enumerate() {
            let area = surface.areas[*face as usize].max(1e-9);
            for vertex in surface.corners[*face as usize] {
                let sum = &mut corners[vertex as usize];
                *sum = (sum.0 + field[at] * area, sum.1 + area);
            }
        }
        for at in 0..live {
            let [a, b, c] = surface.corners[band[at] as usize].map(|vertex| corners[vertex as usize]).map(|(sum, area)| 0.5 * (sum / area + field[at]));
            let values = [(a + b + c) / 3.0, (a + b + 4.0 * c) / 6.0, (a + 4.0 * b + c) / 6.0, (4.0 * a + b + c) / 6.0];
            for (part, value) in values.into_iter().enumerate() {
                if value > best[at].0[part] {
                    best[at].0[part] = value;
                    best[at].1[part] = color;
                }
            }
        }
    }
    (0..live).map(|at| (band[at], best[at].1)).filter(|(face, new)| shades[*face as usize] != *new).collect()
}

pub fn repair(surface: &Surface, shades: &[Shades], stroke: &Stroke, strength: f32) -> Vec<(u32, Shades)> {
    diffuse(surface, shades, covered(surface, stroke), strength)
}

fn joined(surface: &Surface, kind: &[u8], found: Islands, gap: f32) -> Vec<Vec<u32>> {
    fn root(parents: &mut [u32], mut at: u32) -> u32 {
        while parents[at as usize] != at {
            parents[at as usize] = parents[parents[at as usize] as usize];
            at = parents[at as usize];
        }
        at
    }
    let mut parents: Vec<u32> = (0..found.members.len() as u32).collect();
    let mut owners = found.of;
    let mut open: std::collections::VecDeque<(u32, u32)> = found.members.iter().flatten().map(|face| (*face, *face)).collect();
    while let Some((face, source)) = open.pop_front() {
        let owner = owners[face as usize];
        for link in surface.links(face as usize).iter().filter(|link| kind[link.other as usize] == kind[source as usize]) {
            let other = owners[link.other as usize];
            if other != NONE {
                let (a, b) = (root(&mut parents, owner), root(&mut parents, other));
                parents[a.max(b) as usize] = a.min(b);
            } else if length(subtract(surface.centers[link.other as usize], surface.centers[source as usize])) < gap / 2.0 {
                owners[link.other as usize] = owner;
                open.push_back((link.other, source));
            }
        }
    }
    let mut groups: Vec<Vec<u32>> = vec![Vec::new(); parents.len()];
    for (island, members) in found.members.into_iter().enumerate() {
        groups[root(&mut parents, island as u32) as usize].extend(members);
    }
    groups.retain(|members| !members.is_empty());
    groups
}

fn report_thin(surface: &Surface, cleaned: &mut Cleaned, settings: &Cleanup) {
    let kind: Vec<u8> = cleaned.shades.iter().map(main_shade).collect();
    let (is_thin, inner) = thin(surface, &kind, settings.thinnest);
    let whole = islands(surface, &kind, |_| true);
    for members in joined(surface, &kind, islands(surface, &kind, |face| is_thin[face]), settings.thinnest * TOGETHER) {
        let width = 2.0 * members.iter().map(|face| inner[*face as usize]).fold(0.0, f32::max);
        let color = kind[members[0] as usize];
        let one = describe(surface, &members, color, width);
        if one.area < settings.least_thin {
            continue;
        }
        cleaned.thin.push(one);
        if settings.widen {
            let ridge: Vec<(u32, f32)> = members
                .iter()
                .filter(|face| surface.links(**face as usize).iter().all(|link| kind[link.other as usize] != color || inner[link.other as usize] <= inner[**face as usize] * 1.05))
                .map(|face| (*face, 0.0))
                .collect();
            let near = nearby(surface, &ridge, settings.thinnest * 0.55);
            let is_detail = |face: u32| kind[face as usize] != color && whole.areas[whole.of[face as usize] as usize] < settings.least_thin * DOUBTFUL;
            near.into_iter().filter(|face| !is_detail(*face)).for_each(|face| cleaned.shades[face as usize] = [color; 4]);
        }
    }
    if settings.widen {
        let mut wide = Cleaned { shades: std::mem::take(&mut cleaned.shades), ..Cleaned::default() };
        remove_specks(surface, &mut wide, &Cleanup { speck: settings.speck.max(settings.least_thin * 0.5), ..*settings });
        cleaned.shades = wide.shades;
    }
}

fn nearby(surface: &Surface, starts: &[(u32, f32)], far: f32) -> Vec<u32> {
    let mut found = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (start, _) in starts {
        let center = surface.centers[*start as usize];
        let mut open = vec![*start];
        let mut own = std::collections::HashSet::from([*start]);
        while let Some(face) = open.pop() {
            if seen.insert(face) {
                found.push(face);
            }
            for link in surface.links(face as usize) {
                if length(subtract(surface.centers[link.other as usize], center)) < far && own.insert(link.other) {
                    open.push(link.other);
                }
            }
        }
    }
    found
}

pub fn clean(surface: &Surface, shades: &[Shades], settings: &Cleanup) -> Cleaned {
    clean_with(surface, shades, settings, None)
}

pub fn clean_with(surface: &Surface, shades: &[Shades], settings: &Cleanup, parts: Option<&Parts>) -> Cleaned {
    let mut cleaned = Cleaned { shades: shades.to_vec(), ..Cleaned::default() };
    for _ in 0..MOST_PASSES {
        let start = cleaned.shades.clone();
        for _ in 0..MOST_ROUNDS {
            let before = cleaned.specks.len();
            if let Some(parts) = parts {
                remove_stains(surface, &mut cleaned, settings, parts, &start);
            }
            remove_specks(surface, &mut cleaned, settings);
            if parts.is_none() || cleaned.specks.len() == before {
                break;
            }
        }
        if parts.is_none() || (0..start.len() as u32).all(|face| !is_changed(&start, &cleaned.shades, face)) {
            break;
        }
    }
    cleaned.specks = changed_places(surface, shades, &cleaned.shades);
    if let Some(parts) = parts {
        cleaned.patches = large_patches(surface, &cleaned, settings, parts);
    }
    if settings.smooth > 0.0 {
        smooth(surface, &mut cleaned.shades, settings);
    }
    report_thin(surface, &mut cleaned, settings);
    cleaned
}

#[cfg(test)]
mod tests {
    use slicer_model::Mesh;

    use super::*;

    fn sheet() -> Surface {
        let mut mesh = Mesh::default();
        for index in 0..161u32 * 161 {
            mesh.vertices.push([(index % 161) as f32 * 0.125, (index / 161) as f32 * 0.125, 0.0]);
        }
        for index in (0..161 * 160u32).filter(|index| index % 161 != 160) {
            mesh.triangles.extend([[index, index + 1, index + 162], [index, index + 162, index + 161]]);
        }
        Surface::new(&mesh)
    }

    fn painted(surface: &Surface, color: impl Fn(f32, f32) -> u8) -> Vec<Shades> {
        surface.centers.iter().map(|center| [color(center[0], center[1]); 4]).collect()
    }

    fn at(surface: &Surface, shades: &[Shades], x: f32, y: f32) -> u8 {
        let away = |face: usize| (surface.centers[face][0] - x).hypot(surface.centers[face][1] - y);
        main_shade(&shades[(0..shades.len()).min_by(|a, b| away(*a).total_cmp(&away(*b))).expect("face")])
    }

    #[test]
    fn a_lone_speck_goes_but_two_small_eyes_stay() {
        let surface = sheet();
        let dot = |x: f32, y: f32, u: f32, v: f32| (x - u).hypot(y - v) < 0.3;
        let shades = painted(&surface, |x, y| u8::from(dot(x, y, 5.0, 5.0) || dot(x, y, 7.0, 5.0) || dot(x, y, 15.0, 17.0)));
        let done = clean(&surface, &shades, &Cleanup::default());
        assert_eq!([(5.0, 5.0), (7.0, 5.0), (15.0, 17.0)].map(|(x, y)| at(&surface, &done.shades, x, y)), [1, 1, 0]);
        assert_eq!((done.specks.len(), done.doubtful.len()), (1, 2));
    }

    #[test]
    fn a_frayed_border_becomes_straight_and_a_thin_line_survives() {
        let surface = sheet();
        let shades = painted(&surface, |x, y| {
            let fray = if ((x / 0.4) as u32).is_multiple_of(2) { 0.5 } else { 0.0 };
            if y < 8.0 + fray || (y - 14.0).abs() < 0.3 { 1 } else { 0 }
        });
        let done = clean(&surface, &shades, &Cleanup::default());
        let ragged = |shades: &[Shades]| (0..60).filter(|step| at(&surface, shades, 2.0 + *step as f32 * 0.25, 8.4) == 1).count();
        assert!(ragged(&shades) > 20 && ragged(&done.shades) < 4, "{} {}", ragged(&shades), ragged(&done.shades));
        assert!((0..60).all(|step| at(&surface, &done.shades, 2.0 + step as f32 * 0.25, 14.0) == 1));
    }

    #[test]
    fn the_repair_brush_smooths_only_where_it_passed() {
        let surface = sheet();
        let shades = painted(&surface, |x, y| u8::from(y < 8.0 + 3.0 * ((x * 7.0).sin() * (x * 2.3 + 1.0).cos()).abs()));
        let points = (0..20).map(|step| {
            let (x, y) = (step as f32 * 0.5, 9.5);
            let away = |face: usize| (surface.centers[face][0] - x).hypot(surface.centers[face][1] - y);
            let face = (0..shades.len()).min_by(|a, b| away(*a).total_cmp(&away(*b))).expect("face");
            (face as u32, surface.centers[face])
        });
        let changes = repair(&surface, &shades, &Stroke { points: points.collect(), radius: 3.0, color: 0 }, 1.2);
        let mut after = shades.clone();
        changes.iter().for_each(|(face, new)| after[*face as usize] = *new);
        let border = |shades: &[Shades], low: f32, high: f32| {
            let faces = (0..shades.len()).filter(|face| (low..high).contains(&surface.centers[*face][0]));
            let links = faces.flat_map(|face| surface.links(face).iter().map(move |link| (face, link)));
            links.filter(|(face, link)| main_shade(&shades[*face]) != main_shade(&shades[link.other as usize])).map(|(_, link)| link.length).sum::<f32>()
        };
        assert!(border(&after, 1.0, 9.0) < 0.6 * border(&shades, 1.0, 9.0));
        assert_eq!(border(&after, 14.0, 20.0), border(&shades, 14.0, 20.0));
    }

    #[test]
    fn cleaning_once_leaves_nothing_to_clean_and_widening_adds_no_stain() {
        let surface = sheet();
        let mut seed = 7_u64;
        let mut next = |limit: f32| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 40) as f32 / 16_777_216.0 * limit
        };
        for _ in 0..12 {
            let dots: Vec<(f32, f32, f32, u8)> = (0..60).map(|_| (next(20.0), next(20.0), 0.1 + next(0.45), 1 + next(3.0) as u8)).collect();
            let lines: Vec<(f32, f32, u8)> = (0..5).map(|_| (next(20.0), 0.08 + next(0.2), 1 + next(3.0) as u8)).collect();
            let shades = painted(&surface, |x, y| {
                let dot = dots.iter().find(|(u, v, size, _)| (x - u).hypot(y - v) < *size).map(|dot| dot.3);
                let line = || lines.iter().find(|(at, half, _)| (y - at - (x * 0.8).sin()).abs() < *half).map(|line| line.2);
                dot.or_else(line).unwrap_or(0)
            });
            let settings = Cleanup { smooth: 0.0, ..Cleanup::default() };
            let once = clean(&surface, &shades, &settings);
            assert!(!once.specks.is_empty());
            assert_eq!(clean(&surface, &once.shades, &settings).specks.len(), 0);
            let wide = clean(&surface, &once.shades, &Cleanup { speck: 0.0, widen: true, ..settings });
            assert_eq!(clean(&surface, &wide.shades, &settings).specks.len(), 0);
        }
    }

    #[test]
    fn a_small_loose_shell_of_one_color_is_not_a_stain() {
        let mesh = Mesh { vertices: vec![[0.0; 3], [0.2, 0.0, 0.0], [0.0, 0.2, 0.0], [0.0, 0.0, 0.2]], triangles: vec![[0, 2, 1], [0, 1, 3], [1, 2, 3], [2, 0, 3]] };
        let surface = Surface::new(&mesh);
        assert!(clean(&surface, &vec![[1; 4]; surface.centers.len()], &Cleanup::default()).specks.is_empty());
    }

    #[test]
    fn short_slivers_are_ignored_and_pieces_of_one_line_count_once() {
        let surface = sheet();
        let line = |x: f32, y: f32, from: f32, to: f32, at: f32| x > from && x < to && (y - at).abs() < 0.15;
        let shades = painted(&surface, |x, y| u8::from(line(x, y, 2.0, 10.0, 5.0) || line(x, y, 2.0, 3.0, 15.0) || (x - 6.0).hypot(y - 5.0) < 0.4));
        let thin = clean(&surface, &shades, &Cleanup { speck: 0.0, smooth: 0.0, ..Cleanup::default() }).thin;
        assert_eq!(thin.len(), 1, "{thin:?}");
        assert!(thin[0].area > 1.0 && (thin[0].center[1] - 5.0).abs() < 0.2);
    }

    #[test]
    fn a_line_too_thin_to_print_is_reported_and_widened() {
        let surface = sheet();
        let shades = painted(&surface, |_, y| u8::from((y - 10.0).abs() < 0.13));
        let done = clean(&surface, &shades, &Cleanup { smooth: 0.0, ..Cleanup::default() });
        assert!(done.thin.len() == 1 && done.thin[0].width < 0.42);
        let wide = clean(&surface, &shades, &Cleanup { smooth: 0.0, widen: true, ..Cleanup::default() });
        let area = |shades: &[Shades]| (0..shades.len()).filter(|face| main_shade(&shades[*face]) == 1).map(|face| surface.areas[face]).sum::<f32>() / 20.0;
        assert!(area(&wide.shades) >= 0.4 && area(&wide.shades) < 0.8, "{}", area(&wide.shades));
    }
}
