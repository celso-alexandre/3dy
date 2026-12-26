use std::collections::HashMap;
use std::sync::Arc;

use crate::nearest::{Nearest, parallel};
use crate::raw::{Origin, Raw};
use crate::vector::{Point, add, area_vector, dot, scale, subtract, unit};

const FINEST: f64 = 0.15;
const CELLS_ACROSS: f64 = 400.0;
const MOST_CELLS: f64 = 80e6;
const SEAL: usize = 2;
const WIDER_SEALS: [usize; 3] = [6, 14, 28];
const MOST_OPEN: f64 = 0.15;
const LEAST_ROOM: usize = 200;
const HOLLOW: f64 = 0.6;
const LEAST_PIECE: f64 = 0.02;
const FLAT: f64 = 0.4;
const LOOK: f64 = 6.0;
const SMOOTH: [f64; 2] = [0.5, -0.53];
const ROUNDS: usize = 2;
const LAST_ROUNDS: usize = 6;
const LOOSE_RINGS: usize = 1;
const STRETCHES: usize = 12;
const FARTHEST_STEP: f64 = 1.8;
const SAME_SIDE: f64 = 0.7;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Filled {
    pub before: f64,
    pub after: f64,
}

struct Grid {
    low: Point,
    cell: f64,
    size: [usize; 3],
}

impl Grid {
    fn around(raw: &Raw) -> Option<Self> {
        let [low, high] = raw.bounds()?;
        let sides = subtract(high, low);
        let mut cell = (sides.into_iter().fold(0.0, f64::max) / CELLS_ACROSS).max(FINEST);
        let room = WIDER_SEALS[2] as f64 + 3.0;
        let count = |cell: f64| sides.iter().map(|side| side / cell + 2.0 * room).product::<f64>();
        while count(cell) > MOST_CELLS {
            cell *= 1.05;
        }
        let size = sides.map(|side| (side / cell + 2.0 * room).ceil() as usize + 1);
        Some(Self { low: low.map(|value| value - room * cell), cell, size })
    }

    fn at(&self, [x, y, z]: [usize; 3]) -> usize {
        (x * self.size[1] + y) * self.size[2] + z
    }

    fn cell_of(&self, point: Point) -> Option<usize> {
        let place: [f64; 3] = std::array::from_fn(|axis| (point[axis] - self.low[axis]) / self.cell);
        let is_inside = (0..3).all(|axis| place[axis] >= 0.0 && place[axis] < self.size[axis] as f64);
        is_inside.then(|| self.at(place.map(|value| value as usize)))
    }

    fn steps(&self) -> [usize; 3] {
        [self.size[1] * self.size[2], self.size[2], 1]
    }

    fn count(&self) -> usize {
        self.size.iter().product()
    }
}

fn shell(raw: &Raw, grid: &Grid) -> Vec<bool> {
    let mut cells = vec![false; grid.count()];
    for triangle in 0..raw.triangles.len() {
        let [a, b, c] = raw.corners(triangle);
        let longest = [subtract(a, b), subtract(b, c), subtract(c, a)].map(crate::vector::length).into_iter().fold(0.0, f64::max);
        let steps = (longest / (grid.cell * 0.35)) as usize + 1;
        for i in 0..=steps {
            for j in 0..=steps - i {
                let (u, v) = (i as f64 / steps as f64, j as f64 / steps as f64);
                let point = std::array::from_fn(|axis| a[axis] * (1.0 - u - v) + b[axis] * u + c[axis] * v);
                if let Some(cell) = grid.cell_of(point) {
                    cells[cell] = true;
                }
            }
        }
    }
    cells
}

fn thickened(mut cells: Vec<bool>, grid: &Grid, by: usize) -> Vec<bool> {
    let steps = grid.steps();
    for axis in 0..3 {
        let (step, length) = (steps[axis], grid.size[axis]);
        let (one, two) = ((axis + 1) % 3, (axis + 2) % 3);
        let mut line = vec![false; length];
        for i in 0..grid.size[one] {
            for j in 0..grid.size[two] {
                let start = i * steps[one] + j * steps[two];
                line.iter_mut().enumerate().for_each(|(at, value)| *value = cells[start + at * step]);
                let mut reach = 0;
                for at in 0..length + by {
                    if at < length && line[at] {
                        reach = at + 2 * by + 1;
                    }
                    if at >= by {
                        cells[start + (at - by) * step] = at < reach;
                    }
                }
            }
        }
    }
    cells
}

fn outside(walls: &[bool], grid: &Grid) -> Vec<bool> {
    let mut is_outside = vec![false; walls.len()];
    let mut open = vec![0_usize];
    is_outside[0] = true;
    let steps = grid.steps();
    while let Some(cell) = open.pop() {
        let place = [cell / steps[0], cell / steps[1] % grid.size[1], cell % grid.size[2]];
        for axis in 0..3 {
            let near = [(place[axis] > 0).then(|| cell - steps[axis]), (place[axis] + 1 < grid.size[axis]).then(|| cell + steps[axis])];
            for next in near.into_iter().flatten() {
                if !is_outside[next] && !walls[next] {
                    is_outside[next] = true;
                    open.push(next);
                }
            }
        }
    }
    is_outside
}

type Surface = (Vec<Point>, Vec<[u32; 3]>);

fn surface(is_outside: &[bool], grid: &Grid) -> Surface {
    const SIDES: [(usize, bool, [[usize; 3]; 4]); 6] = [
        (0, true, [[1, 0, 0], [1, 1, 0], [1, 1, 1], [1, 0, 1]]),
        (0, false, [[0, 0, 0], [0, 0, 1], [0, 1, 1], [0, 1, 0]]),
        (1, true, [[0, 1, 0], [0, 1, 1], [1, 1, 1], [1, 1, 0]]),
        (1, false, [[0, 0, 0], [1, 0, 0], [1, 0, 1], [0, 0, 1]]),
        (2, true, [[0, 0, 1], [1, 0, 1], [1, 1, 1], [0, 1, 1]]),
        (2, false, [[0, 0, 0], [0, 1, 0], [1, 1, 0], [1, 0, 0]]),
    ];
    let (steps, mut known, mut points, mut triangles) = (grid.steps(), HashMap::new(), Vec::new(), Vec::new());
    for (cell, _) in is_outside.iter().enumerate().filter(|(_, is_outside)| !**is_outside) {
        let place = [cell / steps[0], cell / steps[1] % grid.size[1], cell % grid.size[2]];
        for (axis, is_up, corners) in SIDES {
            let next = if is_up { cell + steps[axis] } else { cell - steps[axis] };
            if !is_outside[next] {
                continue;
            }
            let [a, b, c, d] = corners.map(|corner| {
                let corner: [usize; 3] = std::array::from_fn(|axis| place[axis] + corner[axis]);
                *known.entry(corner).or_insert_with(|| {
                    points.push(std::array::from_fn(|axis| grid.low[axis] + corner[axis] as f64 * grid.cell));
                    points.len() as u32 - 1
                })
            });
            triangles.extend([[a, b, c], [a, c, d]]);
        }
    }
    (points, triangles)
}

fn without_crumbs((points, triangles): Surface) -> Surface {
    fn root(parents: &mut [u32], mut at: u32) -> u32 {
        while parents[at as usize] != at {
            parents[at as usize] = parents[parents[at as usize] as usize];
            at = parents[at as usize];
        }
        at
    }
    let mut parents: Vec<u32> = (0..points.len() as u32).collect();
    for [a, b, c] in &triangles {
        for other in [b, c] {
            let (one, two) = (root(&mut parents, *a), root(&mut parents, *other));
            parents[two as usize] = one;
        }
    }
    let mut counts = vec![0_usize; points.len()];
    triangles.iter().for_each(|[a, ..]| counts[root(&mut parents, *a) as usize] += 1);
    let least = (LEAST_PIECE * triangles.len() as f64) as usize;
    let kept: Vec<[u32; 3]> = triangles.into_iter().filter(|[a, ..]| counts[root(&mut parents, *a) as usize] >= least).collect();
    let mut places = vec![u32::MAX; points.len()];
    let mut used = Vec::new();
    let kept = kept.into_iter().map(|triangle| triangle.map(|point| {
        if places[point as usize] == u32::MAX {
            places[point as usize] = used.len() as u32;
            used.push(points[point as usize]);
        }
        places[point as usize]
    })).collect();
    (used, kept)
}

struct Near {
    starts: Vec<u32>,
    points: Vec<u32>,
}

impl Near {
    fn of(count: usize, triangles: &[[u32; 3]]) -> Self {
        let mut pairs: Vec<(u32, u32)> = triangles.iter().flat_map(|[a, b, c]| [(*a, *b), (*b, *a), (*b, *c), (*c, *b), (*c, *a), (*a, *c)]).collect();
        pairs.sort_unstable();
        pairs.dedup();
        let mut starts = vec![0_u32; count + 1];
        pairs.iter().for_each(|(from, _)| starts[*from as usize + 1] += 1);
        (0..count).for_each(|at| starts[at + 1] += starts[at]);
        Self { starts, points: pairs.into_iter().map(|(_, to)| to).collect() }
    }

    fn around(&self, point: usize) -> &[u32] {
        &self.points[self.starts[point] as usize..self.starts[point + 1] as usize]
    }

    fn grown(&self, mut is_chosen: Vec<bool>, rings: usize) -> Vec<bool> {
        for _ in 0..rings {
            is_chosen = (0..is_chosen.len()).map(|at| is_chosen[at] || self.around(at).iter().any(|near| is_chosen[*near as usize])).collect();
        }
        is_chosen
    }

    fn stretched(&self, points: &mut Vec<Point>, is_loose: &[bool], rounds: usize) {
        for _ in 0..rounds {
            *points = parallel(points.len(), |at| {
                let near = self.around(at);
                if !is_loose[at] || near.is_empty() {
                    return points[at];
                }
                scale(near.iter().fold([0.0; 3], |sum, near| add(sum, points[*near as usize])), 1.0 / near.len() as f64)
            });
        }
    }

    fn smooth(&self, points: &mut Vec<Point>, rounds: usize) {
        for by in (0..rounds).flat_map(|_| SMOOTH) {
            *points = points.iter().enumerate().map(|(at, point)| {
                let near = self.around(at);
                let sum = near.iter().fold([0.0; 3], |sum, near| add(sum, points[*near as usize]));
                if near.is_empty() { *point } else { add(*point, scale(subtract(scale(sum, 1.0 / near.len() as f64), *point), by)) }
            }).collect();
        }
    }
}

fn normals(points: &[Point], triangles: &[[u32; 3]], near: &Near) -> Vec<Point> {
    let mut normals = vec![[0.0; 3]; points.len()];
    for triangle in triangles {
        let area = area_vector(triangle.map(|point| points[point as usize]));
        triangle.iter().for_each(|point| normals[*point as usize] = add(normals[*point as usize], area));
    }
    for _ in 0..4 {
        let own: Vec<Point> = normals.iter().map(|normal| unit(*normal).unwrap_or([0.0; 3])).collect();
        normals = (0..own.len()).map(|at| near.around(at).iter().fold(own[at], |sum, near| add(sum, own[*near as usize]))).collect();
    }
    normals.into_iter().map(|normal| unit(normal).unwrap_or([0.0, 0.0, 1.0])).collect()
}

struct Solid {
    is_outside: Vec<bool>,
    is_far_outside: Vec<bool>,
    volume: f64,
}

fn solid(cells: Vec<bool>, grid: &Grid, seal: usize) -> Solid {
    let is_far_outside = outside(&thickened(cells, grid, seal), grid);
    let is_outside = thickened(is_far_outside.clone(), grid, seal);
    let volume = is_outside.iter().filter(|is_outside| !**is_outside).count() as f64 * grid.cell.powi(3);
    Solid { is_outside, is_far_outside, volume }
}

fn enclosed(cells: &[bool], is_outside: &[bool], grid: &Grid, seal: usize) -> Vec<usize> {
    let is_open = thickened(outside(&thickened(cells.to_vec(), grid, seal), grid), grid, seal);
    let walls = thickened(cells.to_vec(), grid, SEAL);
    let mut is_known: Vec<bool> = (0..cells.len()).map(|cell| is_open[cell] || walls[cell] || !is_outside[cell]).collect();
    let steps = grid.steps();
    let mut inside = Vec::new();
    for start in 0..cells.len() {
        if is_known[start] {
            continue;
        }
        is_known[start] = true;
        let (mut room, mut at, mut open, mut closed) = (vec![start], 0, 0_usize, 0_usize);
        while at < room.len() {
            let cell = room[at];
            at += 1;
            for next in steps.iter().flat_map(|step| [cell - step, cell + step]) {
                if walls[next] || !is_outside[next] {
                    closed += 1;
                } else if is_open[next] {
                    open += 1;
                } else if !is_known[next] {
                    is_known[next] = true;
                    room.push(next);
                }
            }
        }
        if room.len() >= LEAST_ROOM && (open as f64) < MOST_OPEN * (open + closed) as f64 {
            inside.append(&mut room);
        }
    }
    inside
}

fn outer(raw: &Raw, grid: &Grid, solid: &Solid) -> Vec<usize> {
    let far = (SEAL as f64 + LOOK) * grid.cell;
    let is_outer = |triangle: &usize| {
        let corners = raw.corners(*triangle);
        let Some(normal) = unit(area_vector(corners)) else { return false };
        let middle = scale(add(add(corners[0], corners[1]), corners[2]), 1.0 / 3.0);
        (2..=10).any(|step| grid.cell_of(add(middle, scale(normal, far * f64::from(step) / 10.0))).is_none_or(|cell| solid.is_far_outside[cell]))
    };
    (0..raw.triangles.len()).filter(is_outer).collect()
}

pub fn fill(raw: &mut Raw) -> Option<Filled> {
    let before = raw.volume().abs();
    let grid = Grid::around(raw)?;
    let cells = shell(raw, &grid);
    let mut found = solid(cells.clone(), &grid, SEAL);
    for seal in WIDER_SEALS {
        let inside = enclosed(&cells, &found.is_outside, &grid, seal);
        if inside.is_empty() {
            continue;
        }
        inside.into_iter().for_each(|cell| found.is_outside[cell] = false);
        let grown = thickened(found.is_outside.iter().map(|is_outside| !is_outside).collect(), &grid, SEAL + 1);
        found.is_outside = thickened(grown.into_iter().map(|is_solid| !is_solid).collect(), &grid, SEAL + 1);
        found.is_far_outside.iter_mut().zip(&found.is_outside).for_each(|(far, is_outside)| *far &= *is_outside);
    }
    found.volume = found.is_outside.iter().filter(|is_outside| !**is_outside).count() as f64 * grid.cell.powi(3);
    if found.volume <= 0.0 || before >= HOLLOW * found.volume {
        return None;
    }
    let seen = outer(raw, &grid, &found);
    let nearest = Nearest::new(seen.iter().map(|triangle| (raw.corners(*triangle), false)));
    let (mut points, triangles) = without_crumbs(surface(&found.is_outside, &grid));
    let near = Near::of(points.len(), &triangles);
    near.smooth(&mut points, ROUNDS);
    let normals = normals(&points, &triangles, &near);
    let reach = (SEAL + 1) as f64 * grid.cell;
    let far = grid.cell * CELLS_ACROSS;
    let moved: Vec<(Option<f64>, crate::raw::Rgb)> = parallel(points.len(), |at| {
        let (point, normal) = (points[at], normals[at]);
        if let Some(hit) = nearest.find(point, Some(normal), reach) {
            let corners = raw.corners(seen[hit.triangle]);
            let place: Point = std::array::from_fn(|axis| (0..3).map(|corner| corners[corner][axis] * f64::from(hit.shares[corner])).sum());
            let way = dot(subtract(place, point), normal);
            let is_real = way.abs() <= FARTHEST_STEP * grid.cell && unit(area_vector(corners)).is_some_and(|own| dot(own, normal) > SAME_SIDE);
            return (is_real.then_some(way), raw.color(seen[hit.triangle], hit.shares));
        }
        let hit = nearest.find(point, None, far);
        (None, hit.map_or([255; 3], |hit| raw.color(seen[hit.triangle], hit.shares)))
    });
    let (ways, shades): (Vec<Option<f64>>, Vec<crate::raw::Rgb>) = moved.into_iter().unzip();
    points.iter_mut().zip(&normals).zip(&ways).for_each(|((point, normal), way)| *point = add(*point, scale(*normal, way.unwrap_or_default())));
    let is_loose = near.grown(ways.iter().map(Option::is_none).collect(), LOOSE_RINGS);
    near.stretched(&mut points, &is_loose, STRETCHES);
    near.smooth(&mut points, LAST_ROUNDS);
    let floor = points.iter().map(|point| point[2]).fold(f64::INFINITY, f64::min) + FLAT;
    points.iter_mut().for_each(|point| point[2] = point[2].max(floor));
    let colors = if raw.has_colors() { triangles.iter().map(|triangle| triangle.map(|point| shades[point as usize])).collect() } else { Vec::new() };
    let name = raw.name.clone();
    let origin = Origin { nearest, seen, far, raw: std::mem::take(raw) };
    *raw = Raw { name, points, triangles, colors, origin: Some(Arc::new(origin)), ..Raw::default() };
    Some(Filled { before, after: found.volume })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ball(raw: &mut Raw, center: Point, radius: f64, is_inward: bool, is_kept: impl Fn(Point) -> bool) {
        const AROUND: usize = 72;
        const UP: usize = 36;
        let point = |column: usize, row: usize| -> Point {
            let (turn, rise) = (column as f64 / AROUND as f64 * std::f64::consts::TAU, row as f64 / UP as f64 * std::f64::consts::PI);
            [center[0] + radius * rise.sin() * turn.cos(), center[1] + radius * rise.sin() * turn.sin(), center[2] - radius * rise.cos()]
        };
        for (row, column) in (0..UP).flat_map(|row| (0..AROUND).map(move |column| (row, column))) {
            let corners = [point(column, row), point(column + 1, row), point(column + 1, row + 1), point(column, row + 1)];
            if !is_kept(corners[0]) {
                continue;
            }
            let start = raw.points.len() as u32;
            raw.points.extend(corners);
            let sides = [[start, start + 1, start + 2], [start, start + 2, start + 3]];
            raw.triangles.extend(sides.map(|[a, b, c]| if is_inward { [a, c, b] } else { [a, b, c] }));
            raw.colors.extend([[if is_inward { [9, 9, 9] } else { [200, 40, 40] }; 3]; 2]);
        }
    }

    fn ball_volume(radius: f64) -> f64 {
        4.0 / 3.0 * std::f64::consts::PI * radius.powi(3)
    }

    #[test]
    fn a_thin_shell_with_a_wide_hole_becomes_solid_and_keeps_its_outer_color() {
        let mut raw = Raw::default();
        let is_kept = |point: Point| point[0].hypot(point[1]) > 1.6 || point[2] > 0.0;
        ball(&mut raw, [0.0; 3], 10.0, false, is_kept);
        ball(&mut raw, [0.0; 3], 9.7, true, is_kept);
        let filled = fill(&mut raw).expect("it was hollow");
        assert!(filled.before < 0.2 * filled.after && (raw.volume() / ball_volume(10.0) - 1.0).abs() < 0.08, "{filled:?} {}", raw.volume());
        let sides = (0..raw.triangles.len()).step_by(997);
        assert!(sides.map(|triangle| raw.color(triangle, [0.4, 0.3, 0.3])).all(|color| color == [200, 40, 40]));
        let farthest = raw.points.iter().map(|point| crate::vector::length(*point)).fold(0.0, f64::max);
        assert!((farthest - 10.0).abs() < 0.25, "{farthest}");
        assert_eq!(fill(&mut raw), None);
    }

    #[test]
    fn the_gap_between_two_hollow_legs_stays_open_and_crumbs_go() {
        let mut raw = Raw::default();
        for side in [-1.0, 1.0] {
            ball(&mut raw, [side * 6.6, 0.0, 0.0], 6.0, false, |_| true);
            ball(&mut raw, [side * 6.6, 0.0, 0.0], 5.7, true, |_| true);
        }
        ball(&mut raw, [0.0, 0.0, 9.0], 0.5, false, |_| true);
        let filled = fill(&mut raw).expect("it was hollow");
        assert!((raw.volume() / (2.0 * ball_volume(6.0)) - 1.0).abs() < 0.08, "{filled:?} {}", raw.volume());
        assert!(raw.points.iter().all(|point| point[0].abs() > 0.3));
    }

    #[test]
    fn a_solid_piece_is_left_as_it_is() {
        let mut raw = Raw::default();
        ball(&mut raw, [0.0; 3], 8.0, false, |_| true);
        let points = raw.points.clone();
        assert_eq!((fill(&mut raw), raw.points), (None, points));
    }
}
