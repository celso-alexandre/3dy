use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

use crate::surface::{NONE, Surface};
use crate::vector::{Point, add, bend, length, scale, subtract, unit};

const PATCHES: f32 = 50_000.0;
const DETOUR: f32 = 12.0;
const BROAD: usize = 2;
const APART: f32 = 0.6;
const STEP: f32 = 1.3;
const NEAREST: f32 = 0.05;
const SMOOTH_BORDER: f32 = 0.1;
const CLEAR_BORDER: f32 = 0.1;
const STANDS_OUT: f32 = 3.0;
const LARGEST_JOINED: f32 = 0.2;
const MOST_SEGMENTS: usize = 1_000;
const STAIN_BORDER: f32 = 0.6;
const STAIN_SHARE: f32 = 0.35;
const STAIN_STANDS_OUT: f32 = 50.0;

#[derive(Clone, Copy, Debug)]
pub struct Weights {
    pub convex: f32,
    pub near: f32,
    pub wide: f32,
    pub broad: f32,
    pub flat: f32,
    pub neck: f32,
    pub size: f32,
    pub paint: f32,
}

impl Default for Weights {
    fn default() -> Self {
        Self { convex: 0.04, near: 0.17, wide: 1.0, broad: 0.2, flat: 0.0012, neck: 0.44, size: 2.3, paint: 4.0 }
    }
}

#[derive(Clone, Copy, Default)]
struct Contact {
    length: f32,
    concave: f32,
    convex: f32,
    painted: f32,
}

pub struct Patches {
    pub of: Vec<u32>,
    pub areas: Vec<f32>,
    centers: Vec<Point>,
    shells: Vec<u32>,
    contacts: Vec<(u32, u32, Contact, [f32; 2])>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stop {
    pub nodes: Vec<u32>,
    pub area: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Reaching {
    pub segments: usize,
    pub least_growth: f32,
    pub neck: f32,
    pub size: f32,
    pub flat: f32,
    pub near: f32,
    pub smooth: f32,
    pub torn: f32,
}

impl Default for Reaching {
    fn default() -> Self {
        Self { segments: 40, least_growth: 1.08, neck: 0.44, size: 0.5, flat: 0.02, near: 1.0, smooth: 0.1, torn: 0.3 }
    }
}

struct Segments {
    of: Vec<u32>,
    cut: Vec<u32>,
    nodes: Vec<Vec<u32>>,
    areas: Vec<f32>,
    around: Vec<Vec<(u32, f32, f32)>>,
    centers: Vec<Point>,
}

pub struct Parts {
    pub patches: Vec<u32>,
    pub patch_count: usize,
    pub parents: Vec<u32>,
    pub areas: Vec<f32>,
    pub costs: Vec<f32>,
    stains: Vec<u32>,
    order: Vec<u32>,
    ranges: Vec<(u32, u32)>,
    borders: Vec<(u32, u32, f32, f32)>,
    rings: Vec<[f32; 2]>,
    centers: Vec<Point>,
    segments: std::sync::OnceLock<Segments>,
}

fn grow(surface: &Surface, colors: Option<&[u8]>) -> (Vec<u32>, usize) {
    let total: f32 = surface.areas.iter().sum();
    let cell = (total / PATCHES).sqrt().max(1e-6);
    let mut seen = HashSet::new();
    let mut owners = vec![NONE; surface.areas.len()];
    let mut distances = vec![f32::INFINITY; owners.len()];
    let mut queue = BinaryHeap::new();
    let mut count = 0;
    for (face, center) in surface.centers.iter().enumerate() {
        if surface.areas[face] > 0.0 && seen.insert((center.map(|value| (value / cell).floor() as i32), surface.shells[face])) {
            owners[face] = count;
            distances[face] = 0.0;
            queue.push(Reverse((0u32, face as u32)));
            count += 1;
        }
    }
    drop(seen);
    let unit = cell / 256.0;
    let mut rest = 0;
    loop {
        while let Some(Reverse((distance, face))) = queue.pop() {
            let face = face as usize;
            if (distances[face] / unit) as u32 != distance {
                continue;
            }
            for link in surface.links(face) {
                let other = link.other as usize;
                if distances[other] <= distances[face] {
                    continue;
                }
                let across = colors.is_some_and(|colors| colors[face] != colors[other]);
                let turn = link.bend.abs() + if across { 6.0 } else { 0.0 };
                let step = length(subtract(surface.centers[face], surface.centers[other])).max(unit) * (1.0 + DETOUR * turn);
                let reached = distances[face] + step;
                if reached < distances[other] {
                    distances[other] = reached;
                    owners[other] = owners[face];
                    queue.push(Reverse(((reached / unit) as u32, other as u32)));
                }
            }
        }
        while rest < owners.len() && owners[rest] != NONE {
            rest += 1;
        }
        if rest == owners.len() {
            return (owners, count as usize);
        }
        owners[rest] = count;
        distances[rest] = 0.0;
        queue.push(Reverse((0, rest as u32)));
        count += 1;
    }
}

impl Patches {
    pub fn new(surface: &Surface, colors: Option<&[u8]>) -> Self {
        let (of, count) = grow(surface, colors);
        let mut areas = vec![0.0f32; count];
        let mut shells = vec![0; count];
        let mut centers: Vec<Point> = vec![[0.0; 3]; count];
        let mut normals: Vec<Point> = vec![[0.0; 3]; count];
        for (face, patch) in of.iter().enumerate() {
            let (patch, area) = (*patch as usize, surface.areas[face]);
            areas[patch] += area;
            shells[patch] = surface.shells[face];
            centers[patch] = add(centers[patch], scale(surface.centers[face], area));
            normals[patch] = add(normals[patch], scale(surface.normals[face], area));
        }
        for patch in 0..count {
            centers[patch] = scale(centers[patch], 1.0 / areas[patch].max(1e-20));
            normals[patch] = unit(normals[patch]);
        }
        let mut borders = Vec::new();
        for (face, patch) in of.iter().enumerate() {
            for link in surface.links(face) {
                let next = of[link.other as usize];
                if next != *patch {
                    let (length, turn) = (link.length * 0.5, link.bend);
                    let painted = colors.is_some_and(|colors| colors[face] != colors[link.other as usize]);
                    let contact = Contact {
                        length,
                        concave: turn.max(0.0) * length,
                        convex: (-turn).max(0.0) * length,
                        painted: if painted { length } else { 0.0 },
                    };
                    borders.push(((*patch).min(next), (*patch).max(next), contact));
                }
            }
        }
        borders.sort_unstable_by_key(|(a, b, _)| (*a, *b));
        let mut broad = normals.clone();
        for _ in 0..BROAD {
            let mut sums: Vec<Point> = (0..count).map(|patch| scale(broad[patch], areas[patch])).collect();
            for group in borders.chunk_by(|a, b| (a.0, a.1) == (b.0, b.1)) {
                let (p, q) = (group[0].0 as usize, group[0].1 as usize);
                sums[p] = add(sums[p], scale(broad[q], areas[q]));
                sums[q] = add(sums[q], scale(broad[p], areas[p]));
            }
            broad = sums.into_iter().map(unit).collect();
        }
        let contacts = borders
            .chunk_by(|a, b| (a.0, a.1) == (b.0, b.1))
            .map(|group| {
                let (a, b, _) = group[0];
                let sum = group.iter().fold(Contact::default(), |sum, (_, _, one)| Contact {
                    length: sum.length + one.length,
                    concave: sum.concave + one.concave,
                    convex: sum.convex + one.convex,
                    painted: sum.painted + one.painted,
                });
                let (p, q) = (a as usize, b as usize);
                (a, b, sum, [&normals, &broad].map(|normals| bend(normals[p], normals[q], centers[p], centers[q])))
            })
            .collect();
        let mut contacts: Vec<_> = contacts;
        contacts.extend(touching(surface, &of, count, &areas));
        Self { of, areas, centers, shells, contacts }
    }
}

fn touching(surface: &Surface, of: &[u32], count: usize, areas: &[f32]) -> Vec<(u32, u32, Contact, [f32; 2])> {
    if surface.shell_count < 2 {
        return Vec::new();
    }
    let near = (areas.iter().sum::<f32>() / count.max(1) as f32).sqrt().max(1e-6);
    let cell = |center: Point| center.map(|value| (value / near).floor() as i32);
    let mut cells: HashMap<[i32; 3], Vec<u32>> = HashMap::new();
    let mut last: HashMap<([i32; 3], u32), ()> = HashMap::new();
    for (face, patch) in of.iter().enumerate() {
        let at = cell(surface.centers[face]);
        if last.insert((at, *patch), ()).is_none() {
            cells.entry(at).or_default().push(*patch);
        }
    }
    let mut shells = vec![0; count];
    for (face, patch) in of.iter().enumerate() {
        shells[*patch as usize] = surface.shells[face];
    }
    let mut pairs = Vec::new();
    for list in cells.values().filter(|list| list.len() < 64) {
        for (index, a) in list.iter().enumerate() {
            let others = list[index + 1..].iter().filter(|b| shells[*a as usize] != shells[**b as usize]);
            pairs.extend(others.map(|b| (*a.min(b), *a.max(b))));
        }
    }
    pairs.sort_unstable();
    pairs
        .chunk_by(|a, b| a == b)
        .map(|group| {
            let length = near * group.len() as f32 * 0.5;
            (group[0].0, group[0].1, Contact { length, ..Contact::default() }, [APART; 2])
        })
        .collect()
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

fn arrange(of: &[u32], parents: &[u32]) -> (Vec<u32>, Vec<(u32, u32)>) {
    let mut sizes = vec![0u32; parents.len()];
    for patch in of {
        sizes[*patch as usize] += 1;
    }
    for node in 0..parents.len() {
        if parents[node] != NONE {
            sizes[parents[node] as usize] += sizes[node];
        }
    }
    let mut next = vec![0u32; parents.len()];
    let mut ranges = vec![(0, 0); parents.len()];
    let mut end = 0;
    for node in (0..parents.len()).rev() {
        let place = match parents[node] {
            NONE => &mut end,
            parent => &mut next[parent as usize],
        };
        let start = *place;
        *place += sizes[node];
        next[node] = start;
        ranges[node] = (start, start + sizes[node]);
    }
    let mut order = vec![0; of.len()];
    for (face, patch) in of.iter().enumerate() {
        let place = &mut next[*patch as usize];
        order[*place as usize] = face as u32;
        *place += 1;
    }
    (order, ranges)
}

fn rings(borders: &[(u32, u32, f32, f32)], parents: &[u32]) -> Vec<[f32; 2]> {
    let mut rings = vec![[0.0; 2]; parents.len()];
    for (a, b, length, strength) in borders {
        let own = [*length, if *strength < length * SMOOTH_BORDER { *length } else { 0.0 }];
        let (mut first, mut second) = (*a, *b);
        while first != second {
            let lower = if first < second { &mut first } else { &mut second };
            *lower = parents[*lower as usize];
        }
        for at in 0..2 {
            rings[*a as usize][at] += own[at];
            rings[*b as usize][at] += own[at];
            if let Some(both) = rings.get_mut(first as usize) {
                both[at] -= 2.0 * own[at];
            }
        }
    }
    for node in 0..parents.len() {
        let own = rings[node];
        if let Some(parent) = rings.get_mut(parents[node] as usize) {
            (0..2).for_each(|at| parent[at] += own[at]);
        }
    }
    rings
}

impl Parts {
    pub fn new(surface: &Surface, colors: Option<&[u8]>) -> Self {
        Self::merge(&Patches::new(surface, colors), &Weights::default())
    }

    pub fn merge(patches: &Patches, weights: &Weights) -> Self {
        let count = patches.areas.len();
        let total: f32 = patches.areas.iter().sum::<f32>().max(1e-20);
        let mut areas = patches.areas.clone();
        let mut parents = vec![NONE; count];
        let mut costs = vec![0.0f32; count];
        let mut around: Vec<HashMap<u32, (f32, f32, f32)>> = vec![HashMap::new(); count];
        let mut natural = costs.clone();
        let mut is_mixed = vec![false; count];
        let mut stains = Vec::new();
        let mut borders = Vec::with_capacity(patches.contacts.len());
        for (a, b, contact, turns) in &patches.contacts {
            let [wide, broad] = turns.map(|turn| if turn > 0.0 { turn } else { -turn * weights.convex });
            let strength = contact.concave * weights.near
                + contact.convex * weights.convex * weights.near
                + contact.painted * weights.paint
                + (wide * weights.wide + broad * weights.broad) * contact.length;
            borders.push((*a, *b, contact.length, strength));
            around[*a as usize].insert(*b, (contact.length, strength, contact.painted));
            around[*b as usize].insert(*a, (contact.length, strength, contact.painted));
        }
        let price = |a: f32, b: f32, (length, strength, _): (f32, f32, f32)| {
            let small = a.min(b).max(total * 1e-9);
            let length = length.max(1e-9);
            (strength / length + weights.flat) * (small.sqrt() / length).powf(weights.neck) * (small / total).powf(weights.size)
        };
        let mut queue: BinaryHeap<Reverse<(Cost, u32, u32)>> = BinaryHeap::new();
        for (a, list) in around.iter().enumerate() {
            for (b, contact) in list.iter().filter(|(b, _)| **b > a as u32) {
                queue.push(Reverse((Cost(price(areas[a], areas[*b as usize], *contact)), a as u32, *b)));
            }
        }
        let mut shell_roots: HashMap<u32, u32> = HashMap::new();
        let mut shells = patches.shells.clone();
        while let Some(Reverse((cost, a, b))) = queue.pop() {
            let (p, q) = (a as usize, b as usize);
            if parents[p] != NONE || parents[q] != NONE {
                continue;
            }
            let node = parents.len() as u32;
            parents[p] = node;
            parents[q] = node;
            parents.push(NONE);
            areas.push(areas[p] + areas[q]);
            let is_joined_by_color = around[p].get(&b).is_some_and(|contact| contact.2 <= contact.0 * 0.05);
            let (small, large) = if areas[p] < areas[q] { (p, q) } else { (q, p) };
            let is_stain = is_joined_by_color && !is_mixed[small] && areas[small] < areas[large] * STAIN_SHARE && {
                let (border, painted) = around[small].values().fold((0.0, 0.0), |sum, contact| (sum.0 + contact.0, sum.1 + contact.2));
                painted > border * STAIN_BORDER
            };
            natural.push(cost.0.max(natural[p]).max(natural[q]));
            costs.push(natural[node as usize] * if is_stain { STAIN_STANDS_OUT } else { 1.0 });
            is_mixed.push(is_mixed[p] || is_mixed[q] || !is_joined_by_color);
            if is_stain {
                stains.push(small as u32);
            }
            shells.push(shells[p]);
            let (mut large, mut small) = (std::mem::take(&mut around[p]), std::mem::take(&mut around[q]));
            if large.len() < small.len() {
                std::mem::swap(&mut large, &mut small);
            }
            for (other, contact) in small {
                let known = large.entry(other).or_default();
                *known = (known.0 + contact.0, known.1 + contact.1, known.2 + contact.2);
            }
            large.remove(&a);
            large.remove(&b);
            for (other, contact) in &large {
                let list = &mut around[*other as usize];
                list.remove(&a);
                list.remove(&b);
                list.insert(node, *contact);
                queue.push(Reverse((Cost(price(areas[node as usize], areas[*other as usize], *contact)), *other, node)));
            }
            around.push(large);
        }
        for node in 0..parents.len() {
            if parents[node] == NONE {
                shell_roots.insert(shells[node], node as u32);
            }
        }
        if shell_roots.len() > 1 {
            let root = parents.len() as u32;
            for node in shell_roots.into_values() {
                parents[node as usize] = root;
            }
            parents.push(NONE);
            areas.push(total);
            costs.push(f32::INFINITY);
        }
        let (order, ranges) = arrange(&patches.of, &parents);
        let rings = rings(&borders, &parents);
        Self { patches: patches.of.clone(), patch_count: count, parents, areas, costs, stains, order, ranges, borders, rings, centers: patches.centers.clone(), segments: std::sync::OnceLock::new() }
    }

    pub fn members(&self, node: u32) -> &[u32] {
        let (start, end) = self.ranges[node as usize];
        &self.order[start as usize..end as usize]
    }

    pub fn stains(&self, surface: &Surface, kind: &[u8]) -> Vec<(Vec<u32>, u8)> {
        let mut seen = HashSet::new();
        let mut found = Vec::new();
        for node in self.stains.iter().rev() {
            let members = self.members(*node);
            let Some(color) = members.first().map(|face| kind[*face as usize]) else { continue };
            if members.iter().any(|face| kind[*face as usize] != color || seen.contains(face)) {
                continue;
            }
            let own: HashSet<u32> = members.iter().copied().collect();
            let mut around = [0.0f32; 256];
            for link in members.iter().flat_map(|face| surface.links(*face as usize)).filter(|link| !own.contains(&link.other)) {
                around[usize::from(kind[link.other as usize])] += link.length;
            }
            let border: f32 = around.iter().sum();
            let holder = (0..256).filter(|shade| *shade != usize::from(color)).max_by(|a, b| around[*a].total_cmp(&around[*b])).unwrap_or(0);
            if around[holder] > border * STAIN_BORDER && around[usize::from(color)] > 0.0 {
                found.push((members.to_vec(), holder as u8));
                seen.extend(own);
            }
        }
        found
    }

    pub fn is_stop(&self, node: u32) -> bool {
        let parent = self.parents[node as usize];
        parent == NONE || self.areas[parent as usize] >= self.areas[node as usize] * STEP
    }

    pub fn smooth_share(&self, node: u32) -> f32 {
        let [length, smooth] = self.rings[node as usize];
        if length > self.areas[node as usize].sqrt() * 1e-3 { (smooth / length).clamp(0.0, 1.0) } else { 0.0 }
    }

    pub fn is_clear(&self, node: u32) -> bool {
        self.smooth_share(node) <= CLEAR_BORDER
    }

    pub fn natural(&self, face: usize, sizes: std::ops::RangeInclusive<f32>) -> Option<u32> {
        let stops = self.stops(face);
        let ratio = |at: usize| {
            let cost = |stop: u32| self.costs[stop as usize].max(1e-9);
            let after = stops.get(at + 1).map_or(f32::MAX, |next| cost(*next));
            (after / cost(stops[at])).max(1.0)
        };
        let smooth = |at: usize| self.smooth_share(stops[at]);
        let stands_out = |at: usize| ratio(at).ln() * (1.0 - smooth(at)).powi(2);
        let fits = || (0..stops.len().saturating_sub(1)).filter(|at| sizes.contains(&self.areas[stops[*at] as usize]));
        let clear = fits().find(|at| smooth(*at) <= CLEAR_BORDER && ratio(*at) >= STANDS_OUT);
        let natural = clear.or_else(|| fits().max_by(|first, second| stands_out(*first).total_cmp(&stands_out(*second))));
        let large_enough = || stops.iter().position(|stop| self.areas[*stop as usize] >= *sizes.start());
        let at = natural.or_else(large_enough).unwrap_or(stops.len().checked_sub(1)?);
        Some(stops[at])
    }

    pub fn stops(&self, face: usize) -> Vec<u32> {
        let mut found = Vec::new();
        let mut node = self.patches[face];
        while node != NONE {
            if self.is_stop(node) {
                found.push(node);
            }
            node = self.parents[node as usize];
        }
        found
    }

    fn divided(&self, reaching: &Reaching) -> Segments {
        let (cut, pieces) = self.cut(reaching.segments);
        let mut sums: HashMap<(u32, u32), [f32; 3]> = HashMap::new();
        let add_border = |sums: &mut HashMap<(u32, u32), [f32; 3]>, a: u32, b: u32, border: [f32; 3]| {
            if a != b {
                let sum = sums.entry((a.min(b), a.max(b))).or_default();
                *sum = std::array::from_fn(|at| sum[at] + border[at]);
            }
        };
        for (a, b, length, strength) in &self.borders {
            let smooth = if *strength < length * reaching.smooth { *length } else { 0.0 };
            add_border(&mut sums, cut[*a as usize], cut[*b as usize], [*length, *strength, smooth]);
        }
        let mut areas: Vec<f32> = pieces.iter().map(|node| self.areas[*node as usize]).collect();
        let largest = areas.iter().sum::<f32>() * LARGEST_JOINED;
        let mut joined: Vec<u32> = (0..pieces.len() as u32).collect();
        while pieces.len() <= MOST_SEGMENTS {
            let openness = |(&(a, b), &[_, _, smooth]): (&(u32, u32), &[f32; 3])| {
                let (a_area, b_area) = (areas[a as usize], areas[b as usize]);
                (a_area + b_area < largest).then(|| (Cost(smooth / a_area.min(b_area).max(1e-20).sqrt()), a, b))
            };
            let Some((_, a, b)) = sums.iter().filter_map(openness).max().filter(|(open, _, _)| open.0 > reaching.torn) else { break };
            joined.iter_mut().filter(|own| **own == b).for_each(|own| *own = a);
            areas[a as usize] += areas[b as usize];
            for ((first, second), border) in std::mem::take(&mut sums) {
                add_border(&mut sums, if first == b { a } else { first }, if second == b { a } else { second }, border);
            }
        }
        let mut kept: Vec<u32> = joined.clone();
        kept.sort_unstable();
        kept.dedup();
        let number = |own: u32| kept.partition_point(|known| *known < own) as u32;
        let mut nodes = vec![Vec::new(); kept.len()];
        joined.iter().zip(&pieces).for_each(|(own, node)| nodes[number(*own) as usize].push(*node));
        let of: Vec<u32> = cut.iter().map(|piece| if *piece == NONE { NONE } else { number(joined[*piece as usize]) }).collect();
        let areas: Vec<f32> = kept.iter().map(|own| areas[*own as usize]).collect();
        let mut around = vec![Vec::new(); kept.len()];
        for ((a, b), [length, strength, _]) in sums {
            let (a, b) = (number(a), number(b));
            around[a as usize].push((b, length, strength));
            around[b as usize].push((a, length, strength));
        }
        around.iter_mut().for_each(|list| list.sort_unstable_by_key(|(other, _, _)| *other));
        let mut centers = vec![[0.0; 3]; kept.len()];
        for (patch, center) in self.centers.iter().enumerate() {
            let own = &mut centers[of[patch] as usize];
            *own = add(*own, scale(*center, self.areas[patch]));
        }
        for (center, area) in centers.iter_mut().zip(&areas) {
            *center = scale(*center, 1.0 / area.max(1e-20));
        }
        let cut = cut[..self.centers.len()].iter().map(|piece| pieces[*piece as usize]).collect();
        Segments { of, cut, nodes, areas, around, centers }
    }

    pub fn reach(&self, face: usize, natural: Option<u32>) -> Vec<Stop> {
        self.reach_with(face, natural, &Reaching::default())
    }

    pub fn reach_with(&self, face: usize, natural: Option<u32>, reaching: &Reaching) -> Vec<Stop> {
        let segments = self.segments.get_or_init(|| self.divided(reaching));
        let Some(patch) = self.patches.get(face) else { return Vec::new() };
        let holder = segments.cut[*patch as usize];
        let (mut found, mut node, mut has_natural) = (Vec::new(), *patch, natural.is_none());
        let mut has_holder = false;
        loop {
            has_natural |= natural == Some(node);
            has_holder |= node == holder;
            if self.is_stop(node) || has_holder && has_natural {
                found.push(Stop { nodes: vec![node], area: self.areas[node as usize] });
            }
            if has_holder && has_natural || self.parents[node as usize] == NONE {
                break;
            }
            node = self.parents[node as usize];
        }

        let is_inside = |own: u32| {
            let mut own = own;
            while own < node {
                own = self.parents[own as usize];
            }
            own == node
        };
        let mut is_in: Vec<bool> = (0..segments.nodes.len()).map(|segment| segments.nodes[segment].iter().all(|node| is_inside(*node))).collect();
        let size = |segment: usize| segments.areas[segment];
        let total: f32 = (0..segments.nodes.len()).map(size).sum::<f32>().max(1e-20);
        let clicked = self.centers[*patch as usize];
        let away = |segment: usize| length(subtract(segments.centers[segment], clicked)) / total.sqrt();
        let mut open: HashMap<u32, (f32, f32)> = HashMap::new();
        let reveal = |segment: usize, is_in: &[bool], open: &mut HashMap<u32, (f32, f32)>| {
            for (other, length, strength) in segments.around[segment].iter().filter(|(other, _, _)| !is_in[*other as usize]) {
                let sum = open.entry(*other).or_default();
                *sum = (sum.0 + length, sum.1 + strength);
            }
        };
        (0..is_in.len()).filter(|segment| is_in[*segment]).for_each(|segment| reveal(segment, &is_in, &mut open));
        let mut nodes = vec![node];
        let mut area = self.areas[node as usize];
        let mut stopped = area;
        let mut first = Some(segments.of[*patch as usize] as usize).filter(|own| !is_in[*own]);
        loop {
            let price = |segment: usize, (length, strength): (f32, f32)| {
                let small = size(segment).min(area).max(total * 1e-9);
                let length = length.max(1e-9);
                (strength / length + reaching.flat)
                    * (small.sqrt() / length).powf(reaching.neck)
                    * (size(segment) / total).powf(reaching.size)
                    * (NEAREST + away(segment)).powf(reaching.near)
            };
            if is_in.len() > MOST_SEGMENTS {
                nodes = segments.nodes.concat();
                found.push(Stop { nodes, area: total });
                break;
            }
            let nearest = || (0..is_in.len()).filter(|segment| !is_in[*segment]).min_by(|a, b| away(*a).total_cmp(&away(*b)));
            let next = open.iter().map(|(segment, contact)| (Cost(price(*segment as usize, *contact)), *segment as usize)).min().map(|(_, segment)| segment);
            let Some(segment) = first.take().or(next).or_else(nearest) else { break };
            open.remove(&(segment as u32));
            is_in[segment] = true;
            reveal(segment, &is_in, &mut open);
            for own in segments.nodes[segment].iter().filter(|own| !is_inside(**own)) {
                nodes.push(*own);
                area += self.areas[*own as usize];
            }
            if area >= stopped * reaching.least_growth || is_in.iter().all(|is_in| *is_in) {
                found.push(Stop { nodes: nodes.clone(), area });
                stopped = area;
            }
        }
        found
    }

    pub fn reached<'a>(&'a self, stop: &'a Stop) -> impl Iterator<Item = &'a u32> {
        stop.nodes.iter().flat_map(|node| self.members(*node))
    }

    pub fn numbered(&self, count: usize) -> Vec<u32> {
        let (numbers, _) = self.cut(count);
        self.patches.iter().map(|patch| numbers[*patch as usize]).collect()
    }

    fn cut(&self, count: usize) -> (Vec<u32>, Vec<u32>) {
        let nodes = self.parents.len();
        let mut children = vec![Vec::new(); nodes];
        for node in 0..nodes {
            if self.parents[node] != NONE {
                children[self.parents[node] as usize].push(node as u32);
            }
        }
        let mut open: BinaryHeap<(Cost, u32)> =
            (0..nodes).filter(|node| self.parents[*node] == NONE).map(|node| (Cost(self.costs[node]), node as u32)).collect();
        let mut done = Vec::new();
        while open.len() + done.len() < count {
            let Some((_, node)) = open.pop() else { break };
            if children[node as usize].is_empty() {
                done.push(node);
            }
            open.extend(children[node as usize].iter().map(|child| (Cost(self.costs[*child as usize]), *child)));
        }
        done.extend(open.into_iter().map(|(_, node)| node));
        done.sort_unstable_by(|a, b| self.areas[*b as usize].total_cmp(&self.areas[*a as usize]).then(a.cmp(b)));
        let mut numbers = vec![NONE; nodes];
        for (number, node) in done.iter().enumerate() {
            numbers[*node as usize] = number as u32;
        }
        for node in (0..nodes).rev() {
            if numbers[node] == NONE && self.parents[node] != NONE {
                numbers[node] = numbers[self.parents[node] as usize];
            }
        }
        (numbers, done)
    }
}

#[cfg(test)]
mod tests {
    use slicer_model::Mesh;

    use super::*;

    fn snowman(is_loose: bool) -> Mesh {
        const AROUND: u32 = 96;
        const ALONG: u32 = 120;
        let mut mesh = Mesh::default();
        for ring in 0..=ALONG {
            let height = ring as f32 / ALONG as f32 * 34.0;
            let body = (100.0 - (height - 10.0).powi(2)).max(0.0).sqrt();
            let head = (64.0 - (height - 26.0).powi(2)).max(0.0).sqrt();
            for step in 0..AROUND {
                let angle = step as f32 / AROUND as f32 * std::f32::consts::TAU;
                let radius = body.max(head);
                mesh.vertices.push([radius * angle.cos(), radius * angle.sin(), height]);
            }
        }
        for ring in 0..ALONG {
            for step in 0..AROUND {
                let next = (step + 1) % AROUND;
                let [a, b, c, d] = [ring * AROUND + step, ring * AROUND + next, (ring + 1) * AROUND + step, (ring + 1) * AROUND + next];
                mesh.triangles.extend([[a, b, d], [a, d, c]]);
            }
        }
        if is_loose {
            mesh.vertices = mesh.triangles.iter().flatten().map(|vertex| mesh.vertices[*vertex as usize]).collect();
            mesh.triangles = (0..mesh.triangles.len() as u32).map(|face| [face * 3, face * 3 + 1, face * 3 + 2]).collect();
        }
        mesh
    }

    #[test]
    fn a_snowman_splits_at_its_neck() {
        let mesh = snowman(false);
        let surface = Surface::new(&mesh);
        let numbers = Parts::new(&surface, None).numbered(2);
        let sides = |low: f32, high: f32| {
            let faces = (0..numbers.len()).filter(|face| (low..high).contains(&surface.centers[*face][2]));
            faces.map(|face| numbers[face]).collect::<HashSet<_>>()
        };
        assert_eq!((sides(1.0, 17.0), sides(20.0, 33.0)), (HashSet::from([0]), HashSet::from([1])));
    }

    #[test]
    fn loose_triangles_give_the_same_parts_every_time() {
        let parts = |is_loose| Parts::new(&Surface::new(&snowman(is_loose)), None).numbered(12);
        assert!(parts(false) == parts(true));
        assert!(parts(false) == parts(false));
    }

    #[test]
    fn the_wheel_only_grows_and_ends_at_the_whole_piece() {
        let parts = Parts::new(&Surface::new(&snowman(false)), None);
        let areas: Vec<f32> = parts.stops(5000).iter().map(|node| parts.areas[*node as usize]).collect();
        assert!(areas.len() > 3 && areas.is_sorted());
        assert!((areas[areas.len() - 1] / parts.areas[..parts.patch_count].iter().sum::<f32>() - 1.0).abs() < 1e-3);
    }

    #[test]
    fn growing_adds_one_neighbor_at_a_time_and_ends_at_the_whole_piece() {
        for is_loose in [false, true] {
            let surface = Surface::new(&snowman(is_loose));
            let parts = Parts::new(&surface, None);
            let total: f32 = surface.areas.iter().sum();
            let top = (0..surface.areas.len()).max_by(|a, b| surface.centers[*a][2].total_cmp(&surface.centers[*b][2])).expect("a face");
            for natural in [None, parts.stops(top).get(3).copied(), parts.stops(top).last().copied()] {
                let stops = parts.reach(top, natural);
                let faces: Vec<HashSet<u32>> = stops.iter().map(|stop| parts.reached(stop).copied().collect()).collect();
                for (stop, faces) in stops.iter().zip(&faces) {
                    let area: f32 = faces.iter().map(|face| surface.areas[*face as usize]).sum();
                    assert!((area - stop.area).abs() < total * 1e-3 && faces.contains(&(top as u32)) && faces.len() == parts.reached(stop).count());
                }
                assert!(faces.windows(2).all(|pair| pair[0].is_subset(&pair[1]) && pair[0].len() < pair[1].len()));
                assert_eq!(faces.last().map(HashSet::len), Some(surface.areas.len()));
                assert!(natural.is_none_or(|natural| stops.iter().any(|stop| stop.nodes == [natural])));
            }
            let stops = parts.reach(top, None);
            let head = |stop: &Stop| parts.reached(stop).all(|face| surface.centers[*face as usize][2] > 17.5);
            let above: f32 = (0..surface.areas.len()).filter(|face| surface.centers[*face][2] > 18.5).map(|face| surface.areas[face]).sum();
            let last_of_head = stops.iter().rfind(|stop| head(stop)).expect("the head");
            assert!(last_of_head.area > above * 0.9, "{} {above}", last_of_head.area);
        }
    }

    #[test]
    fn existing_paint_makes_its_own_part() {
        let surface = Surface::new(&snowman(false));
        let is_spot = |face: usize| {
            let [x, y, z] = surface.centers[face];
            x > 0.0 && y.hypot(z - 10.0) < 4.0
        };
        let colors: Vec<u8> = (0..surface.areas.len()).map(|face| u8::from(is_spot(face))).collect();
        let parts = Parts::new(&surface, Some(&colors));
        let spot: f32 = (0..colors.len()).filter(|face| is_spot(*face)).map(|face| surface.areas[face]).sum();
        let face = (0..colors.len()).find(|face| is_spot(*face)).expect("spot");
        assert!(parts.stops(face).iter().any(|node| (parts.areas[*node as usize] / spot - 1.0).abs() < 0.01));
    }

    #[test]
    fn a_stain_that_touches_its_color_across_a_crease_stands_out() {
        let surface = Surface::new(&snowman(false));
        let is_spill = |face: usize| {
            let [x, y, z] = surface.centers[face];
            z < 19.125 && z > 14.5 && x > 0.0 && y.abs() < 2.5
        };
        let colors: Vec<u8> = (0..surface.areas.len()).map(|face| u8::from(is_spill(face) || surface.centers[face][2] >= 19.125)).collect();
        let parts = Parts::new(&surface, Some(&colors));
        let spill: f32 = (0..colors.len()).filter(|face| is_spill(*face)).map(|face| surface.areas[face]).sum();
        let size = |stain: &(Vec<u32>, u8)| stain.0.iter().map(|face| surface.areas[*face as usize]).sum::<f32>();
        let mut stains = parts.stains(&surface, &colors);
        stains.sort_by(|a, b| size(b).total_cmp(&size(a)));
        let area = size(&stains[0]);
        assert!(stains.iter().skip(1).all(|other| size(other) < area * 0.1));
        assert!(stains[0].1 == 0 && (area / spill - 1.0).abs() < 0.25, "{area} {spill}");
        let stops = parts.stops(stains[0].0[0] as usize);
        let stands_out = |at: usize| parts.costs[stops[at + 1] as usize] / parts.costs[stops[at] as usize].max(1e-9);
        let best = (0..stops.len() - 1).max_by(|a, b| stands_out(*a).total_cmp(&stands_out(*b))).expect("stops");
        assert!((parts.areas[stops[best] as usize] / area - 1.0).abs() < 0.05);
        let plain = Parts::new(&surface, None);
        assert!(plain.stains(&surface, &vec![0; colors.len()]).is_empty());
    }

    #[test]
    fn shells_that_touch_join_before_the_one_far_away() {
        let mut mesh = Mesh::default();
        for (from, radius) in [([0.0, 0.0, 0.0], 1.0), ([13.0, 0.0, 0.0], 1.0), ([60.0, 0.0, 0.0], 1.5)] {
            let one = snowman(false);
            let start = mesh.vertices.len() as u32;
            mesh.vertices.extend(one.vertices.iter().map(|point| add(scale(*point, radius), from)));
            mesh.triangles.extend(one.triangles.iter().map(|triangle| triangle.map(|vertex| vertex + start)));
        }
        let surface = Surface::new(&mesh);
        let parts = Parts::new(&surface, None);
        assert_eq!(surface.shell_count, 3);
        let one = (0..surface.areas.len()).filter(|face| surface.shells[*face] == 0).map(|face| surface.areas[face]).sum::<f32>();
        let is_pair = |node: &u32| (parts.areas[*node as usize] / (2.0 * one) - 1.0).abs() < 0.05;
        assert!(parts.stops(1000).iter().any(is_pair));
    }

    #[test]
    fn broken_meshes_do_not_panic() {
        let broken = [
            Mesh::default(),
            Mesh { vertices: Vec::new(), triangles: vec![[0, 1, 2]] },
            Mesh { vertices: vec![[0.0; 3]], triangles: vec![[0, 0, 0], [7, 8, 9]] },
            Mesh {
                vertices: vec![[f32::NAN; 3], [f32::INFINITY, 0.0, 0.0], [1e38, -1e38, 1e38], [0.0, 1.0, 0.0]],
                triangles: vec![[0, 1, 2], [1, 2, 3], [1, 2, 0], [2, 1, 3], [1, 2, 3]],
            },
        ];
        for mesh in broken {
            let parts = Parts::new(&Surface::new(&mesh), None);
            for face in (0..parts.patches.len()).step_by(997) {
                assert!(!parts.reach(face, None).is_empty());
            }
            assert!(parts.numbered(5).len() <= mesh.triangles.len().max(1) * 4096);
        }
    }
}
