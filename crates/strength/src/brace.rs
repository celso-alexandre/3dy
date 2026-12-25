use std::f64::consts::TAU;

use crate::Point;

const SIDES: usize = 40;
const CAP_RINGS: usize = 5;
const CAP_HEIGHT: f64 = 0.6;

fn minus(first: Point, second: Point) -> Point {
    std::array::from_fn(|axis| first[axis] - second[axis])
}

fn along(start: Point, direction: Point, distance: f64) -> Point {
    std::array::from_fn(|axis| start[axis] + direction[axis] * distance)
}

fn dot(first: Point, second: Point) -> f64 {
    (0..3).map(|axis| first[axis] * second[axis]).sum()
}

fn unit(vector: Point) -> Option<Point> {
    let length = dot(vector, vector).sqrt();
    (length > 1e-6).then(|| vector.map(|side| side / length))
}

fn cross(first: Point, second: Point) -> Point {
    [
        first[1] * second[2] - first[2] * second[1],
        first[2] * second[0] - first[0] * second[2],
        first[0] * second[1] - first[1] * second[0],
    ]
}

struct Ring {
    middle: Point,
    radius: f64,
    direction: Point,
}

fn smooth(path: &[Point]) -> Vec<Point> {
    let mut path = path.to_vec();
    for _ in 0..4 {
        let before = path.clone();
        for at in 1..path.len().saturating_sub(1) {
            path[at] = std::array::from_fn(|axis| (before[at - 1][axis] + 2.0 * before[at][axis] + before[at + 1][axis]) / 4.0);
        }
    }
    path
}

pub fn brace(path: &[Point], width: f64) -> Option<(Vec<[f32; 3]>, Vec<[u32; 3]>)> {
    let radius = width / 2.0;
    let mut path = smooth(path);
    if path.len() == 1 {
        path = vec![along(path[0], [0.0, 0.0, 1.0], -0.5 * radius), along(path[0], [0.0, 0.0, 1.0], 0.5 * radius)];
    }
    let last = path.len().checked_sub(1)?;
    let directions: Vec<Point> =
        (0..=last).map(|at| unit(minus(path[(at + 1).min(last)], path[at.saturating_sub(1)]))).collect::<Option<_>>()?;
    let cap = |ring: usize| (ring as f64 / CAP_RINGS as f64 * TAU / 4.0).sin_cos();
    let capped = |end: usize, side: f64, ring: usize| {
        let (sine, cosine) = cap(ring);
        let middle = along(path[end], directions[end], side * radius * CAP_HEIGHT * cosine);
        Ring { middle, radius: radius * sine, direction: directions[end] }
    };
    let mut rings: Vec<Ring> = (1..=CAP_RINGS).map(|ring| capped(0, -1.0, ring)).collect();
    rings.extend((1..last).map(|at| Ring { middle: path[at], radius, direction: directions[at] }));
    rings.extend((1..=CAP_RINGS).rev().map(|ring| capped(last, 1.0, ring)));
    let tips = [(0, -1.0), (last, 1.0)].map(|(end, side)| along(path[end], directions[end], side * radius * CAP_HEIGHT));
    let mut vertices: Vec<Point> = tips.to_vec();
    let helper = if directions[0][2].abs() < 0.9 { [0.0, 0.0, 1.0] } else { [1.0, 0.0, 0.0] };
    let mut across = unit(cross(directions[0], helper))?;
    for Ring { middle, radius, direction } in &rings {
        across = unit(along(across, *direction, -dot(across, *direction)))?;
        let other = cross(*direction, across);
        for side in 0..SIDES {
            let (sine, cosine) = (side as f64 / SIDES as f64 * TAU).sin_cos();
            vertices.push(along(along(*middle, across, radius * cosine), other, radius * sine));
        }
    }
    let at = |ring: usize, side: usize| (2 + ring * SIDES + side % SIDES) as u32;
    let mut triangles = Vec::new();
    for side in 0..SIDES {
        triangles.push([0, at(0, side + 1), at(0, side)]);
        triangles.push([1, at(rings.len() - 1, side), at(rings.len() - 1, side + 1)]);
        for ring in 1..rings.len() {
            let (below, above) = (ring - 1, ring);
            triangles.push([at(below, side), at(below, side + 1), at(above, side + 1)]);
            triangles.push([at(below, side), at(above, side + 1), at(above, side)]);
        }
    }
    let vertices = vertices.into_iter().map(|vertex| vertex.map(|side| side as f32)).collect();
    Some((vertices, triangles))
}
