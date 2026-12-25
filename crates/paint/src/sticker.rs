use std::collections::{HashMap, HashSet};

use slicer_model::{Mesh, Paint};

use crate::canvas;
use crate::cleanup::{Found, describe, main_shade};
use crate::stroke::Shades;
use crate::surface::Surface;
use crate::vector::{Point, add, cross, dot, length, scale, subtract, unit};

pub const LEAST_DETAIL: f32 = 0.6;
const HIGHLIGHT_ROOM: f32 = 0.5;
const FINEST: f32 = 0.08;
const DEEPEST: f32 = 1.2;
const STEEPEST: f32 = -0.05;

#[derive(Clone, Debug, PartialEq)]
pub enum Outline {
    Ellipse { width: f32, height: f32 },
    Arc { width: f32, bow: f32, thickness: f32 },
    Free(Vec<Vec<[f32; 2]>>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub outline: Outline,
    pub offset: [f32; 2],
    pub turn: f32,
    pub color: u8,
    pub is_mirrored: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub face: u32,
    pub center: Point,
    pub normal: Point,
    pub right: Point,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Eye {
    pub width: f32,
    pub height: f32,
    pub white: Option<u8>,
    pub iris: Option<u8>,
    pub pupil: u8,
    pub highlight: Option<u8>,
}

impl Outline {
    pub fn contains(&self, [x, y]: [f32; 2]) -> bool {
        match self {
            Self::Ellipse { width, height } => {
                let (x, y) = (2.0 * x / width.max(1e-6), 2.0 * y / height.max(1e-6));
                x * x + y * y < 1.0
            }
            Self::Arc { width, bow, thickness } => {
                let half = width / 2.0;
                let along = x.clamp(-half, half);
                let height = |x: f32| bow * ((x / half.max(1e-6)).powi(2) - 0.5);
                let slope = 2.0 * bow * along / (half * half).max(1e-6);
                let away = (y - height(along)) / (1.0 + slope * slope).sqrt();
                away.hypot(x - along) < thickness.max(LEAST_DETAIL) / 2.0
            }
            Self::Free(rings) => {
                let mut is_inside = false;
                for ring in rings {
                    for (index, a) in ring.iter().enumerate() {
                        let b = ring[(index + 1) % ring.len()];
                        if (a[1] > y) != (b[1] > y) && x < (b[0] - a[0]) * (y - a[1]) / (b[1] - a[1]) + a[0] {
                            is_inside = !is_inside;
                        }
                    }
                }
                is_inside
            }
        }
    }

    fn reach(&self) -> f32 {
        match self {
            Self::Ellipse { width, height } => width.max(*height) / 2.0,
            Self::Arc { width, bow, thickness } => width.hypot(*bow) / 2.0 + thickness.max(LEAST_DETAIL),
            Self::Free(rings) => rings.iter().flatten().map(|point| point[0].hypot(point[1])).fold(0.0, f32::max),
        }
    }
}

impl Eye {
    pub fn layers(&self) -> Vec<Layer> {
        let layer = |width: f32, height: f32, offset: [f32; 2], color: u8, is_mirrored: bool| Layer {
            outline: Outline::Ellipse { width, height },
            offset,
            turn: 0.0,
            color,
            is_mirrored,
        };
        let least_pupil = LEAST_DETAIL + self.highlight.map_or(0.0, |_| HIGHLIGHT_ROOM);
        let (width, height) = (self.width.max(least_pupil), self.height.max(least_pupil));
        let small = width.min(height);
        let mut layers = Vec::new();
        let mut size = [width, height];
        if let Some(white) = self.white.filter(|_| small * 0.55 >= least_pupil) {
            layers.push(layer(width, height, [0.0; 2], white, true));
            size = [(width * 0.72).min(height * 0.8).max(least_pupil); 2];
        }
        if let Some(iris) = self.iris.filter(|_| size[0].min(size[1]) - 2.0 * LEAST_DETAIL >= least_pupil) {
            layers.push(layer(size[0], size[1], [0.0; 2], iris, true));
            size = size.map(|size| (size * 0.6).max(least_pupil).min(size - 2.0 * LEAST_DETAIL));
        }
        layers.push(layer(size[0], size[1], [0.0; 2], self.pupil, true));
        if let Some(highlight) = self.highlight {
            let dot = (0.22 * size[0].min(size[1])).max(LEAST_DETAIL);
            let place = size.map(|size| 0.55 * (size - dot).max(0.0) / 2.0);
            layers.push(layer(dot, dot, place, highlight, false));
        }
        layers
    }
}

fn around(surface: &Surface, spot: &Spot, radius: f32) -> Vec<u32> {
    let mut found = vec![spot.face];
    let mut seen = HashSet::from([spot.face]);
    let mut at = 0;
    while at < found.len() {
        for link in surface.links(found[at] as usize) {
            let other = link.other as usize;
            let away = subtract(surface.centers[other], spot.center);
            let depth = dot(away, spot.normal);
            let flat = length(subtract(away, scale(spot.normal, depth)));
            let margin = surface.areas[other].sqrt() * 1.5;
            let is_near = flat < radius + margin && depth.abs() < radius * 1.5 + margin;
            if is_near && dot(surface.normals[other], spot.normal) > 0.1 && seen.insert(link.other) {
                found.push(link.other);
            }
        }
        at += 1;
    }
    found
}

fn across(surface: &Surface, spot: &Spot, radius: f32) -> Vec<u32> {
    let deepest = radius * DEEPEST;
    let mut found = vec![spot.face];
    let mut seen = HashSet::from([spot.face]);
    let mut at = 0;
    while at < found.len() {
        for link in surface.links(found[at] as usize) {
            let other = link.other as usize;
            let away = subtract(surface.centers[other], spot.center);
            let depth = dot(away, spot.normal);
            let flat = length(subtract(away, scale(spot.normal, depth)));
            let margin = surface.areas[other].sqrt() * 1.5;
            if flat < radius + margin && depth.abs() < deepest + margin && seen.insert(link.other) {
                found.push(link.other);
            }
        }
        at += 1;
    }
    found.retain(|face| dot(surface.normals[*face as usize], spot.normal) > STEEPEST);
    found
}

impl Spot {
    pub fn new(surface: &Surface, face: u32, center: Point, size: f32, up: Point) -> Self {
        let first = Self { face, center, normal: surface.normals[face as usize], right: [0.0; 3] };
        let sum = around(surface, &first, size / 2.0)
            .iter()
            .map(|face| scale(surface.normals[*face as usize], surface.areas[*face as usize]))
            .fold([0.0; 3], add);
        let normal = if length(sum) > 0.0 { unit(sum) } else { first.normal };
        let right = [cross(up, normal), cross([0.0, 1.0, 0.0], normal), cross([1.0, 0.0, 0.0], normal)];
        let right = right.into_iter().find(|right| length(*right) > 0.1).map_or([1.0, 0.0, 0.0], unit);
        Self { normal, right, ..first }
    }

    fn up(&self) -> Point {
        cross(self.normal, self.right)
    }

    fn flat(&self, point: Point) -> [f32; 2] {
        let away = subtract(point, self.center);
        [dot(away, self.right), dot(away, cross(self.normal, self.right))]
    }

    pub fn place(&self, surface: &Surface, mesh: &Mesh, paint: &Paint, layers: &[Layer], is_partner: bool) -> Paint {
        let side = |layer: &Layer| if is_partner && layer.is_mirrored { -1.0 } else { 1.0 };
        let radius = layers.iter().map(|layer| layer.outline.reach() + layer.offset[0].hypot(layer.offset[1])).fold(0.0, f32::max);
        let mut triangles: Vec<u32> =
            across(surface, self, radius).into_iter().map(|face| surface.owners[face as usize]).collect();
        triangles.sort_unstable();
        triangles.dedup();
        canvas::stamp(mesh, paint, &triangles, FINEST, |point| {
            let depth = dot(subtract(point, self.center), self.normal);
            let [x, y] = self.flat(point);
            let covering = layers.iter().rev().find(|layer| {
                let (sin, cos) = layer.turn.sin_cos();
                let (x, y) = (x * side(layer) - layer.offset[0], y - layer.offset[1]);
                layer.outline.contains([x * cos + y * sin, y * cos - x * sin])
            });
            covering.filter(|_| depth.abs() < radius * DEEPEST + 1.0).map(|layer| layer.color)
        })
    }

    pub fn skin(&self, surface: &Surface, shades: &[Shades], width: f32) -> Option<u8> {
        let mut sums = [0.0f32; 256];
        for face in around(surface, self, width * 1.4) {
            let [x, y] = self.flat(surface.centers[face as usize]);
            if x.hypot(y) > width * 0.75 {
                sums[shades[face as usize][0] as usize] += surface.areas[face as usize];
            }
        }
        let best = (0..256).max_by(|a, b| sums[*a].total_cmp(&sums[*b]))?;
        (sums[best] > 0.0).then_some(best as u8)
    }

    pub fn erase(&self, surface: &Surface, shades: &[Shades], width: f32, skin: u8) -> Vec<(u32, Shades)> {
        let near: HashSet<u32> = around(surface, self, width * 1.5).into_iter().collect();
        let is_other = |face: u32| shades[face as usize] != [skin; 4];
        let away = |face: u32| {
            let [x, y] = self.flat(surface.centers[face as usize]);
            x.hypot(y)
        };
        let mut seen = HashSet::new();
        let mut erased = Vec::new();
        for start in near.iter().copied().filter(|face| is_other(*face) && away(*face) < width * 0.6) {
            if !seen.insert(start) {
                continue;
            }
            let mut found = vec![start];
            let mut at = 0;
            let mut is_open = false;
            while at < found.len() {
                for link in surface.links(found[at] as usize).iter().filter(|link| is_other(link.other)) {
                    if !near.contains(&link.other) {
                        is_open = true;
                    } else if seen.insert(link.other) {
                        found.push(link.other);
                    }
                }
                at += 1;
            }
            is_open |= found.iter().any(|face| away(*face) > width * 0.75);
            erased.extend(found.into_iter().filter(|face| !is_open || away(*face) < width * 0.55).map(|face| (face, [skin; 4])));
        }
        erased.sort_unstable();
        erased
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Symmetry {
    pub normal: Point,
    pub offset: f32,
    pub score: f32,
}

type Sum = (Point, Point, f32, f32, u8);

struct Cell {
    center: Point,
    normal: Point,
    weight: f32,
    color: u8,
}

impl Symmetry {
    pub fn reflect(&self, point: Point) -> Point {
        subtract(point, scale(self.normal, 2.0 * (dot(point, self.normal) - self.offset)))
    }

    fn turn(&self, direction: Point) -> Point {
        subtract(direction, scale(self.normal, 2.0 * dot(direction, self.normal)))
    }

    pub fn find(surface: &Surface, shades: Option<&[Shades]>, spot: &Spot, width: f32) -> Option<Self> {
        let size = width * 0.45;
        let reach = width * 13.0;
        let key = |point: Point| subtract(point, spot.center).map(|value| (value / size).floor() as i32);
        let mut cells: HashMap<[i32; 3], Sum> = HashMap::new();
        for face in 0..surface.areas.len() {
            let center = surface.centers[face];
            if length(subtract(center, spot.center)) < reach {
                let area = surface.areas[face];
                let cell = cells.entry(key(center)).or_default();
                cell.0 = add(cell.0, scale(center, area));
                cell.1 = add(cell.1, scale(surface.normals[face], area));
                cell.2 += area;
                if let Some(shades) = shades.filter(|_| cell.3 < area) {
                    (cell.3, cell.4) = (area, shades[face][0]);
                }
            }
        }
        let cells: HashMap<[i32; 3], Cell> = cells
            .into_iter()
            .filter(|(_, cell)| cell.2 > 0.0)
            .map(|(key, (center, normal, area, _, color))| {
                let center = scale(center, 1.0 / area);
                let near = length(subtract(center, spot.center)) / (width * 6.0);
                (key, Cell { center, normal: unit(normal), weight: (-near * near).exp(), color })
            })
            .collect();
        let mut samples: Vec<(&[i32; 3], f32)> = Vec::new();
        for (key, cell) in &cells {
            let mut bend = 0.0f32;
            let mut count = 0.0f32;
            for shift in 0..27 {
                let near = [key[0] + shift % 3 - 1, key[1] + shift / 3 % 3 - 1, key[2] + shift / 9 - 1];
                if let Some(other) = cells.get(&near) {
                    bend += 1.0 - dot(other.normal, cell.normal);
                    count += 1.0;
                }
            }
            samples.push((key, cell.weight * (0.08 + bend / count.max(1.0))));
        }
        samples.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(b.0)));
        let score = |plane: &Self, most: usize| {
            let (mut sum, mut total) = (0.0, 0.0);
            for (at, weight) in samples.iter().take(most) {
                let cell = &cells[*at];
                let (point, normal) = (plane.reflect(cell.center), plane.turn(cell.normal));
                let place = key(point);
                let mut best = 0.0f32;
                for shift in 0..27 {
                    let near = [place[0] + shift % 3 - 1, place[1] + shift / 3 % 3 - 1, place[2] + shift / 9 - 1];
                    if let Some(other) = cells.get(&near) {
                        let away = subtract(point, other.center);
                        let gap = dot(away, other.normal).abs() / (0.4 * size);
                        let side = length(away) / (1.2 * size);
                        let same = ((dot(normal, other.normal) - 0.6) / 0.4).max(0.0);
                        let color = if other.color == cell.color { 1.0 } else { 0.25 };
                        best = best.max((-gap * gap - side * side).exp() * same * same * color);
                    }
                }
                sum += best * weight;
                total += weight;
            }
            sum / total.max(1e-9)
        };
        let mut planes = Vec::new();
        const TURNS: usize = 500;
        for index in 0..TURNS {
            let height = 1.0 - (2 * index + 1) as f32 / TURNS as f32;
            let angle = index as f32 * 2.399_963;
            let flat = (1.0 - height * height).sqrt();
            let normal = [flat * angle.cos(), flat * angle.sin(), height];
            if dot(normal, spot.normal).abs() > 0.8 {
                continue;
            }
            let from = dot(normal, spot.center);
            for step in 0..24 {
                let plane = Self { normal, offset: from + width * (0.6 + step as f32 * 0.2), score: 0.0 };
                let partner = key(plane.reflect(spot.center));
                let facing = plane.turn(spot.normal);
                let is_there = (0..27).any(|shift| {
                    let near = [partner[0] + shift % 3 - 1, partner[1] + shift / 3 % 3 - 1, partner[2] + shift / 9 - 1];
                    cells.get(&near).is_some_and(|cell| dot(cell.normal, facing) > 0.7)
                });
                if is_there {
                    planes.push(plane);
                }
            }
        }
        let rate = |planes: Vec<Self>, most: usize| {
            let scores = crate::vector::spread_out(planes.len(), |index| score(&planes[index], most));
            let mut planes: Vec<_> = planes.into_iter().zip(scores).map(|(plane, score)| Self { score, ..plane }).collect();
            planes.sort_by(|a, b| b.score.total_cmp(&a.score));
            planes
        };
        let mut best = rate(planes, 250);
        best.truncate(40);
        let mut step = 0.12f32;
        while step > 0.004 {
            let mut tries = Vec::new();
            for plane in best.iter().take(12) {
                tries.push(*plane);
                let side = unit(cross(plane.normal, spot.normal));
                let pivot = add(spot.center, scale(plane.normal, plane.offset - dot(plane.normal, spot.center)));
                for (axis, sign) in [(side, 1.0), (side, -1.0), (spot.normal, 1.0), (spot.normal, -1.0)] {
                    let normal = unit(add(plane.normal, scale(axis, step * sign)));
                    tries.push(Self { normal, offset: dot(normal, pivot), score: 0.0 });
                }
                for sign in [1.0, -1.0] {
                    tries.push(Self { offset: plane.offset + sign * step * width * 1.5, ..*plane });
                }
            }
            let before = best.first().map_or(0.0, |plane| plane.score);
            best = rate(tries, 900);
            if best.first().map_or(0.0, |plane| plane.score) <= before + 1e-4 {
                step *= 0.6;
            }
        }
        best.into_iter().next().filter(|plane| dot(plane.normal, spot.center) < plane.offset - width * 0.3)
    }

    pub fn partner(&self, surface: &Surface, spot: &Spot, width: f32) -> Option<Spot> {
        let (center, normal) = (self.reflect(spot.center), self.turn(spot.normal));
        let away = |face: usize| length(subtract(surface.centers[face], center));
        let face = (0..surface.areas.len())
            .filter(|face| dot(surface.normals[*face], normal) > 0.4 && surface.areas[*face] > 0.0)
            .min_by(|a, b| away(*a).total_cmp(&away(*b)))?;
        (away(face) < width).then(|| Spot::new(surface, face as u32, surface.centers[face], width, self.turn(spot.up())).facing(self))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Pair {
    pub first: Spot,
    pub second: Spot,
    pub symmetry: Symmetry,
    pub size: f32,
}

#[derive(Clone, Debug)]
pub struct Replaced {
    pub paint: Paint,
    pub leftovers: Vec<Found>,
}

fn old_eye(surface: &Surface, shades: &[Shades], spot: &Spot, size: f32) -> Option<(Vec<u32>, u8, f32)> {
    let skin = spot.skin(surface, shades, size)?;
    let faces: Vec<u32> = spot.erase(surface, shades, size, skin).into_iter().map(|(face, _)| face).collect();
    let area = faces.iter().map(|face| surface.areas[*face as usize]).sum();
    Some((faces, skin, area))
}

impl Pair {
    pub fn find(surface: &Surface, shades: Option<&[Shades]>, face: u32, center: Point, size: f32, up: Point) -> Option<Self> {
        let first = Spot::new(surface, face, center, size, up);
        let symmetry = Symmetry::find(surface, None, &first, size)?;
        let first = first.facing(&symmetry);
        let second = symmetry.partner(surface, &first, size)?;
        let pair = Self { first, second, symmetry, size };
        Some(shades.and_then(|shades| pair.snapped(surface, shades)).unwrap_or(pair))
    }

    fn snapped(&self, surface: &Surface, shades: &[Shades]) -> Option<Self> {
        let (_, _, wanted) = old_eye(surface, shades, &self.first, self.size)?;
        let skin = self.second.skin(surface, shades, self.size * 1.4)?;
        let near = around(surface, &self.second, self.size * 2.2);
        let inside: HashSet<u32> = near.iter().copied().collect();
        let mut seen = HashSet::new();
        let mut best: Option<(f32, Point)> = None;
        for start in near.iter().copied().filter(|face| main_shade(&shades[*face as usize]) != skin) {
            if !seen.insert(start) {
                continue;
            }
            let mut found = vec![start];
            let (mut at, mut is_open) = (0, false);
            while at < found.len() {
                for link in surface.links(found[at] as usize).iter().filter(|link| main_shade(&shades[link.other as usize]) != skin) {
                    if !inside.contains(&link.other) {
                        is_open = true;
                    } else if seen.insert(link.other) {
                        found.push(link.other);
                    }
                }
                at += 1;
            }
            let area: f32 = found.iter().map(|face| surface.areas[*face as usize]).sum();
            let sum = found.iter().map(|face| scale(surface.centers[*face as usize], surface.areas[*face as usize])).fold([0.0; 3], add);
            let center = scale(sum, 1.0 / area.max(1e-9));
            let away = length(subtract(center, self.second.center));
            let is_alike = area > wanted * 0.6 && area < wanted * 1.7;
            if !is_open && is_alike && away < self.size * 1.5 && best.is_none_or(|(least, _)| away < least) {
                best = Some((away, center));
            }
        }
        let (_, center) = best?;
        let away = |face: u32| length(subtract(surface.centers[face as usize], center));
        let face = near.into_iter().min_by(|a, b| away(*a).total_cmp(&away(*b)))?;
        Some(self.with_second(surface, face, surface.centers[face as usize]))
    }

    pub fn with_second(&self, surface: &Surface, face: u32, center: Point) -> Self {
        let second = Spot::new(surface, face, center, self.size, self.second.up()).facing(&self.symmetry);
        Self { second, ..*self }
    }

    pub fn with_first(&self, surface: &Surface, face: u32, center: Point) -> Option<Self> {
        let first = Spot::new(surface, face, center, self.size, self.first.up()).facing(&self.symmetry);
        let usual = self.symmetry.reflect(self.first.center);
        let wanted = add(self.symmetry.reflect(center), subtract(self.second.center, usual));
        let away = |face: u32| length(subtract(surface.centers[face as usize], wanted));
        let reach = self.size + length(subtract(center, self.first.center)) * 1.5;
        let face = around(surface, &self.second, reach).into_iter().min_by(|a, b| away(*a).total_cmp(&away(*b)))?;
        Some(Self { first, ..self.with_second(surface, face, surface.centers[face as usize]) })
    }

    pub fn replace(&self, surface: &Surface, mesh: &Mesh, paint: &Paint, shades: &[Shades], layers: &[Layer]) -> Replaced {
        let mut bare = shades.to_vec();
        let mut leftovers = Vec::new();
        for spot in [&self.first, &self.second] {
            let Some((faces, skin, _)) = old_eye(surface, &bare, spot, self.size) else { continue };
            let old: HashSet<u8> = faces.iter().map(|face| main_shade(&bare[*face as usize])).filter(|color| *color != skin).collect();
            faces.iter().for_each(|face| bare[*face as usize] = [skin; 4]);
            let away = |face: u32| {
                let [x, y] = spot.flat(surface.centers[face as usize]);
                x.hypot(y)
            };
            let is_old = |bare: &[Shades], face: u32| old.contains(&main_shade(&bare[face as usize]));
            let mut seen = HashSet::new();
            for start in around(surface, spot, self.size * 1.1) {
                if away(start) > self.size * 0.9 || !is_old(&bare, start) || !seen.insert(start) {
                    continue;
                }
                let mut found = vec![start];
                let mut at = 0;
                while at < found.len() && found.len() < 200_000 {
                    for link in surface.links(found[at] as usize) {
                        if is_old(&bare, link.other) && seen.insert(link.other) {
                            found.push(link.other);
                        }
                    }
                    at += 1;
                }
                let one = describe(surface, &found, main_shade(&bare[start as usize]), 0.0);
                if found.iter().all(|face| away(*face) < self.size * 0.75) {
                    let edge = found.iter().flat_map(|face| surface.links(*face as usize)).map(|link| link.other);
                    for face in found.iter().copied().chain(edge) {
                        bare[face as usize].iter_mut().filter(|shade| old.contains(shade)).for_each(|shade| *shade = skin);
                    }
                } else if one.area < 3.0 * self.size * self.size && one.area > 0.2 {
                    leftovers.push(one);
                }
            }
        }
        let cleaned = canvas::write(surface, &bare, shades, paint);
        let placed = self.first.place(surface, mesh, &cleaned, layers, false);
        Replaced { paint: self.second.place(surface, mesh, &placed, layers, true), leftovers }
    }
}

impl Spot {
    pub fn facing(self, symmetry: &Symmetry) -> Self {
        let across = subtract(symmetry.normal, scale(self.normal, dot(symmetry.normal, self.normal)));
        if length(across) < 0.2 {
            return self;
        }
        let across = unit(across);
        Self { right: if dot(across, self.right) < 0.0 { scale(across, -1.0) } else { across }, ..self }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head() -> Mesh {
        let mut mesh = Mesh::default();
        for index in 0..181u32 * 180 {
            let (side, tall) = ((index % 180) as f32 / 180.0 * std::f32::consts::TAU, (index / 180) as f32 / 180.0 * std::f32::consts::PI);
            let out = [tall.sin() * side.cos(), tall.sin() * side.sin(), tall.cos()];
            let bump = |to: Point, tall: f32, wide: f32| tall * (-(length(subtract(out, unit(to))) / wide).powi(2)).exp();
            let nose = bump([0.0, -1.0, 0.0], 3.0, 0.15);
            let ears = bump([1.0, 0.0, 0.1], 4.0, 0.25) + bump([-1.0, 0.0, 0.1], 4.0, 0.25);
            let mouth = bump([0.0, -1.0, -0.5], -1.5, 0.2);
            mesh.vertices.push(scale(out, 20.0 + nose + ears + mouth));
        }
        for index in 0..180 * 180u32 {
            let next = if index % 180 == 179 { index - 179 } else { index + 1 };
            mesh.triangles.extend([[index, index + 180, next + 180], [index, next + 180, next]]);
        }
        mesh
    }

    fn eye_at(surface: &Surface, out: Point) -> Spot {
        let out = unit(out);
        let face = (0..surface.areas.len()).max_by(|a, b| dot(unit(surface.centers[*a]), out).total_cmp(&dot(unit(surface.centers[*b]), out)));
        let face = face.expect("face");
        Spot::new(surface, face as u32, surface.centers[face], 5.0, [0.0, 0.0, 1.0])
    }

    const EYE: Eye = Eye { width: 5.0, height: 6.0, white: Some(2), iris: Some(3), pupil: 4, highlight: Some(2) };

    #[test]
    fn the_other_eye_is_found_from_the_shape() {
        let surface = Surface::new(&head());
        let spot = eye_at(&surface, [0.35, -0.9, 0.25]);
        let symmetry = Symmetry::find(&surface, None, &spot, 5.0).expect("symmetry");
        let partner = symmetry.partner(&surface, &spot, 5.0).expect("partner");
        let wanted = [-spot.center[0], spot.center[1], spot.center[2]];
        assert!(length(subtract(partner.center, wanted)) < 0.35 * 5.0, "{partner:?}");
    }

    #[test]
    fn new_eyes_replace_the_old_ones_and_have_the_asked_size() {
        let mesh = head();
        let surface = Surface::new(&mesh);
        let spot = eye_at(&surface, [0.35, -0.9, 0.25]);
        let mut shades = vec![[1; 4]; surface.areas.len()];
        for (face, center) in surface.centers.iter().enumerate() {
            if length(subtract(*center, spot.center)) < 3.4 {
                shades[face] = [5; 4];
            }
        }
        assert_eq!(spot.skin(&surface, &shades, 6.8), Some(1));
        for (face, new) in spot.erase(&surface, &shades, 6.8, 1) {
            shades[face as usize] = new;
        }
        assert!(shades.iter().all(|shade| *shade == [1; 4]));
        let empty = vec![[0; 4]; shades.len()];
        let bare = canvas::write(&surface, &shades, &empty, &Paint::default());
        let layers = EYE.layers();
        let painted = canvas::read(&surface, &spot.place(&surface, &mesh, &bare, &layers, false));
        let area = |color: u8| {
            let part = |face: usize| painted[face].iter().filter(|shade| **shade == color).count() as f32 / 4.0;
            (0..painted.len()).map(|face| part(face) * surface.areas[face]).sum::<f32>()
        };
        let eye = area(2) + area(3) + area(4);
        assert!((22.0..30.0).contains(&eye), "{eye}");
        assert!(area(3) > 2.0 && area(4) > 1.0 && area(5) == 0.0);
    }

    #[test]
    fn eyes_move_together_or_only_the_partner() {
        let surface = Surface::new(&head());
        let spot = eye_at(&surface, [0.35, -0.9, 0.25]);
        let pair = Pair::find(&surface, None, spot.face, spot.center, 5.0, [0.0, 0.0, 1.0]).expect("pair");
        let hung = Pair::find(&surface, None, spot.face, spot.center, 5.0, [0.0, 0.0, -1.0]).expect("the same pair upside down");
        assert!(dot(pair.first.up(), pair.second.up()) > 0.5 && dot(hung.first.up(), hung.second.up()) > 0.5);
        assert!(dot(pair.first.up(), hung.first.up()) < -0.9 && dot(pair.second.up(), hung.second.up()) < -0.9);
        let higher = eye_at(&surface, [0.35, -0.9, 0.45]);
        let alone = pair.with_second(&surface, higher.face, higher.center);
        assert_eq!((alone.first, alone.second.center), (pair.first, higher.center));
        let both = pair.with_first(&surface, higher.face, higher.center).expect("both");
        assert_eq!(both.first.center, higher.center);
        assert!(both.second.center[2] - pair.second.center[2] > 1.5 && both.second.center[0] < 0.0);
    }

    #[test]
    fn small_eyes_keep_the_shop_minimums() {
        let layers = Eye { width: 0.7, height: 0.9, ..EYE }.layers();
        assert_eq!(layers.iter().map(|layer| layer.color).collect::<Vec<_>>(), [4, 2]);
        assert_eq!(layers[0].outline, Outline::Ellipse { width: 1.1, height: 1.1 });
        assert_eq!(layers[1].outline, Outline::Ellipse { width: 0.6, height: 0.6 });
        assert_eq!(EYE.layers().len(), 4);
    }

    #[test]
    fn outlines_know_their_inside() {
        let smile = Outline::Arc { width: 6.0, bow: 1.5, thickness: 0.1 };
        assert!(smile.contains([0.0, -0.75]) && smile.contains([3.0, 0.75]) && !smile.contains([0.0, 0.75]));
        let square = |size: f32| vec![[-size, -size], [size, -size], [size, size], [-size, size]];
        let ring = Outline::Free(vec![square(2.0), square(1.0)]);
        assert!(ring.contains([1.5, 0.0]) && !ring.contains([0.0, 0.0]) && !ring.contains([3.0, 0.0]));
        assert!(!Outline::Free(vec![Vec::new(), vec![[f32::NAN; 2]]]).contains([0.0; 2]));
    }

    #[test]
    fn a_sticker_is_whole_on_long_thin_triangles() {
        for (count, radius) in [(4_u32, 60.0_f32), (64, 50.0)] {
            let mut mesh = Mesh { vertices: vec![[0.0; 3]], triangles: Vec::new() };
            for step in 0..count {
                let angle = step as f32 / count as f32 * std::f32::consts::TAU;
                mesh.vertices.push([radius * angle.cos(), radius * angle.sin(), 0.0]);
                mesh.triangles.push([0, step + 1, (step + 1) % count + 1]);
            }
            let surface = Surface::new(&mesh);
            for away in [0.15, 0.45] {
                let center = [radius * away * 0.8, radius * away * 0.6, 0.0];
                let face = (0..surface.areas.len()).min_by(|a, b| length(subtract(surface.centers[*a], center)).total_cmp(&length(subtract(surface.centers[*b], center)))).unwrap();
                let spot = Spot::new(&surface, face as u32, center, 10.0, [0.0, 1.0, 0.0]);
                let layer = Layer { outline: Outline::Ellipse { width: 10.0, height: 10.0 }, offset: [0.0; 2], turn: 0.0, color: 3, is_mirrored: false };
                let paint = spot.place(&surface, &mesh, &Paint::default(), &[layer], false);
                let shades = canvas::read(&surface, &paint);
                let area: f32 = shades.iter().zip(&surface.areas).map(|(shades, area)| area * shades.iter().filter(|shade| **shade == 3).count() as f32 / 4.0).sum();
                assert!((area / 78.54 - 1.0).abs() < 0.1, "{count} {radius} {away}: {area}");
            }
        }
    }
}
