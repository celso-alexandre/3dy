use std::collections::HashMap;

use crate::vector::{Matrix, Point, add, area_vector, cross, dot, length, perpendicular, scale, subtract, turning, unit};

const DOWN: Point = [0.0, 0.0, -1.0];
const MOST_SIDES: usize = 14;
const WAYS: usize = 64;
const STEEP: f64 = 0.72;
const MOST_SAMPLES: usize = 400_000;
const SLIGHTLY_OFF: f64 = 0.9945;
const ALMOST_AS_DRAWN: f64 = 0.96;
const TALLEST: f64 = 10.0;
const TALLEST_AS_DRAWN: f64 = 30.0;
const SHEET: f64 = 0.25;
const LEAST_COVER: f64 = 0.015;
const BETTER: f64 = 2.0;
const ITS_FOOT: f64 = 10.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Side {
    pub down: Point,
    pub touching: f64,
    pub covers: f64,
    pub height: f64,
    pub hanging: f64,
    pub is_stable: bool,
    pub leans: f64,
    pub foot: [f64; 2],
    pub score: f64,
}

impl Side {
    pub fn can_stand(&self) -> bool {
        self.stands_up_to(TALLEST)
    }

    fn stands_up_to(&self, tallest: f64) -> bool {
        const LEAST_TOUCHING: f64 = 0.01;
        const LEANS: f64 = 0.15;
        let [wide, deep] = self.foot;
        self.leans < LEANS * self.height && self.touching > LEAST_TOUCHING * wide * deep && self.height < tallest * wide.min(deep)
    }
}

struct Faces {
    normals: Vec<Point>,
    areas: Vec<f64>,
    corners: Vec<[Point; 3]>,
    middle: Point,
    total: f64,
    size: f64,
}

impl Faces {
    fn new(triangles: impl Iterator<Item = [Point; 3]>) -> Self {
        let mut faces = Self { normals: Vec::new(), areas: Vec::new(), corners: Vec::new(), middle: [0.0; 3], total: 0.0, size: 0.0 };
        let (mut low, mut high) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        let (mut by_volume, mut volume, mut by_area) = ([0.0; 3], 0.0, [0.0; 3]);
        let mut start = None;
        for corners in triangles {
            let vector = area_vector(corners);
            let area = length(vector);
            let Some(normal) = unit(vector) else { continue };
            for corner in corners {
                low = std::array::from_fn(|axis| low[axis].min(corner[axis]));
                high = std::array::from_fn(|axis| high[axis].max(corner[axis]));
            }
            let from = *start.get_or_insert(corners[0]);
            let [a, b, c] = corners.map(|corner| subtract(corner, from));
            let part = dot(a, cross(b, c)) / 6.0;
            by_volume = add(by_volume, scale(add(add(a, b), c), part / 4.0));
            volume += part;
            by_area = add(by_area, scale(add(add(a, b), c), area / 3.0));
            faces.total += area;
            faces.normals.push(normal);
            faces.areas.push(area);
            faces.corners.push(corners);
        }
        faces.size = length(subtract(high, low));
        let start = start.unwrap_or_default();
        let is_solid = volume > faces.total * faces.size * 1e-3;
        let middle = if is_solid { scale(by_volume, 1.0 / volume) } else { scale(by_area, 1.0 / faces.total.max(1e-12)) };
        faces.middle = add(start, middle);
        faces
    }

    fn flat_sides(&self) -> Vec<Point> {
        let mut cells: HashMap<[i32; 3], (Point, f64)> = HashMap::new();
        for (normal, area) in self.normals.iter().zip(&self.areas) {
            let sum = cells.entry(normal.map(|value| (value * 40.0).round() as i32)).or_default();
            *sum = (add(sum.0, scale(*normal, *area)), sum.1 + area);
        }
        let mut sides: Vec<(Point, f64)> = cells.into_values().collect();
        sides.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal)));
        sides.into_iter().take(MOST_SIDES).filter(|(_, area)| *area > self.total * 0.004).filter_map(|(normal, _)| unit(normal)).collect()
    }

    fn rate(&self, down: Point) -> Side {
        let [across, along] = perpendicular(down);
        let mut lowest = f64::NEG_INFINITY;
        let mut highest = f64::INFINITY;
        let mut reach = [f64::NEG_INFINITY; 4];
        for corner in self.corners.iter().flatten() {
            let depth = dot(*corner, down);
            (lowest, highest) = (lowest.max(depth), highest.min(depth));
            let (x, y) = (dot(*corner, across), dot(*corner, along));
            reach = [reach[0].max(x), reach[1].max(-x), reach[2].max(y), reach[3].max(-y)];
        }
        let near = (self.size * 0.004).clamp(0.02, 0.4);
        let (mut touching, mut hanging) = (0.0, 0.0);
        let mut support = [f64::NEG_INFINITY; WAYS];
        let directions: [[f64; 2]; WAYS] = std::array::from_fn(|index| {
            let (sine, cosine) = (index as f64 * std::f64::consts::TAU / WAYS as f64).sin_cos();
            [cosine, sine]
        });
        for ((corners, normal), area) in self.corners.iter().zip(&self.normals).zip(&self.areas) {
            let depths = corners.map(|corner| lowest - dot(corner, down));
            let facing = dot(*normal, down);
            if facing > 0.985 && depths.iter().all(|depth| *depth < near) {
                touching += area * facing;
            } else if facing > STEEP {
                hanging += area * facing;
            }
            for (corner, _) in corners.iter().zip(depths).filter(|(_, depth)| *depth < near) {
                let (x, y) = (dot(*corner, across), dot(*corner, along));
                for (known, direction) in support.iter_mut().zip(directions) {
                    *known = known.max(x * direction[0] + y * direction[1]);
                }
            }
        }
        let (x, y) = (dot(self.middle, across), dot(self.middle, along));
        let leans = support.iter().zip(directions).map(|(reach, direction)| x * direction[0] + y * direction[1] - reach).fold(f64::NEG_INFINITY, f64::max);
        let is_stable = leans < 0.0;
        let area = ((reach[0] + reach[1]) * (reach[2] + reach[3])).max(1e-12);
        let height = lowest - highest;
        let score = 1.5 * hanging / self.total.max(1e-12) + 0.4 * height / self.size.max(1e-12) - 0.6 * (touching / area).min(1.0)
            + if is_stable { 0.0 } else { 0.4 };
        let across_foot = |index: usize| (support[index % WAYS] + support[(index + WAYS / 2) % WAYS]).max(0.0);
        let narrowest = (0..WAYS / 2).min_by(|a, b| across_foot(*a).total_cmp(&across_foot(*b))).unwrap_or(0);
        let foot = [narrowest, narrowest + WAYS / 4].map(across_foot);
        Side { down, touching, covers: touching / area, height, hanging, is_stable, leans, foot, score }
    }
}

pub fn sides(count: usize, corners: impl Fn(usize) -> [Point; 3], preferred: &[(Point, f64)]) -> Vec<Side> {
    let step = count.div_ceil(MOST_SAMPLES).max(1);
    let faces = Faces::new((0..count).step_by(step).map(corners));
    if faces.corners.is_empty() {
        return Vec::new();
    }
    let axes = [DOWN, [0.0, 0.0, 1.0], [0.0, -1.0, 0.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [1.0, 0.0, 0.0]];
    let mut wanted: Vec<Point> = Vec::new();
    for down in preferred.iter().map(|(down, _)| *down).chain(faces.flat_sides()).chain(axes) {
        if wanted.iter().all(|known| dot(*known, down) < 0.9995) {
            wanted.push(down);
        }
    }
    let mut rated: Vec<Side> = std::thread::scope(|scope| {
        let threads = std::thread::available_parallelism().map_or(1, |threads| threads.get().min(8));
        let running: Vec<_> = wanted
            .chunks(wanted.len().div_ceil(threads))
            .map(|part| {
                let faces = &faces;
                scope.spawn(move || part.iter().map(|down| faces.rate(*down)).collect::<Vec<_>>())
            })
            .collect();
        running.into_iter().filter_map(|one| one.join().ok()).flatten().collect()
    });
    for (down, bonus) in preferred {
        rated.iter_mut().filter(|side| dot(side.down, *down) > 0.9995).for_each(|side| side.score -= bonus);
    }
    rated.sort_by(|a, b| a.score.total_cmp(&b.score));
    rated
}

pub fn as_drawn(count: usize, corners: impl Fn(usize) -> [Point; 3], preferred: &[(Point, f64)]) -> Option<Side> {
    let rated = sides(count, corners, preferred);
    let is_own = |side: &&Side| preferred.iter().any(|(down, _)| dot(side.down, *down) > 0.9995);
    let is_near = |side: &&Side| preferred.iter().any(|(down, _)| dot(side.down, *down) > ALMOST_AS_DRAWN);
    let standing = || rated.iter().filter(|side| side.can_stand());
    let is_sheet = |side: &&Side| side.is_stable && side.touching > SHEET * side.foot[0] * side.foot[1];
    let own = rated.iter().find(is_own);
    let is_worth_it = |side: &&Side| side.covers > LEAST_COVER && side.touching > BETTER * own.map_or(0.0, |own| own.touching);
    let most_touching = rated.iter().filter(|side| side.is_stable || is_near(side)).map(|side| side.touching).fold(0.0, f64::max);
    let is_drawn_standing = |side: &&Side| side.stands_up_to(TALLEST_AS_DRAWN) && most_touching < ITS_FOOT * side.touching;
    let far = || standing().find(is_worth_it).or(rated.first().filter(is_sheet).filter(is_worth_it));
    let is_slight = |side: &Side| preferred.iter().any(|(down, _)| dot(side.down, *down) > SLIGHTLY_OFF);
    let is_its_foot = |side: &&Side| is_near(side) && side.covers > LEAST_COVER && side.touching > own.map_or(0.0, |own| own.touching) * if is_slight(side) { BETTER } else { ITS_FOOT };
    standing().find(is_its_foot).or_else(|| standing().find(is_own)).or_else(|| own.filter(is_drawn_standing)).or_else(|| standing().find(is_near)).or_else(far).or(own).copied()
}

pub fn onto(side: &Side) -> Matrix {
    let axis = side.down.map(f64::round);
    turning(if length(axis) < 1.1 && dot(axis, side.down) > 0.9995 { axis } else { side.down }, DOWN)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(size: Point) -> Vec<[Point; 3]> {
        let corner = |corner: usize| [corner & 1, corner >> 1 & 1, corner >> 2].map(|value| value as f64);
        let point = |index: usize| std::array::from_fn(|axis| corner(index)[axis] * size[axis]);
        let faces = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
        faces.iter().flat_map(|[a, b, c, d]| [[*a, *b, *c], [*a, *c, *d]]).map(|triangle| triangle.map(point)).collect()
    }

    #[test]
    fn an_upright_plate_is_laid_flat_and_a_cube_stays() {
        let best = |size: Point| {
            let triangles = block(size);
            sides(triangles.len(), |index| triangles[index], &[(DOWN, 0.25)])[0].down
        };
        assert_eq!(best([10.0, 10.0, 10.0]), DOWN);
        assert_eq!(best([50.0, 40.0, 3.0]), DOWN);
        assert!(best([50.0, 2.0, 60.0])[1].abs() > 0.99);
    }

    #[test]
    fn a_standing_figure_stays_and_a_sheet_on_its_edge_does_not() {
        let base = block([60.0, 30.0, 8.0]);
        let body = block([40.0, 24.0, 90.0]).into_iter().map(|corners| corners.map(|corner| add(corner, [10.0, 8.0, 8.0])));
        let arm = block([6.0, 40.0, 6.0]).into_iter().map(|corners| corners.map(|corner| add(corner, [20.0, 32.0, 60.0])));
        let nose = block([6.0, 30.0, 6.0]).into_iter().map(|corners| corners.map(|corner| add(corner, [20.0, -22.0, 70.0])));
        let figure: Vec<_> = base.into_iter().chain(body).chain(arm).chain(nose).collect();
        let choose = |triangles: &[[Point; 3]]| as_drawn(triangles.len(), |index| triangles[index], &[(DOWN, 0.25)]).unwrap().down;
        assert_eq!(choose(&figure), DOWN);
        assert_ne!(choose(&block([50.0, 2.0, 60.0])), DOWN);
        let hung = |corners: [Point; 3], [x, y, z]: [usize; 3], signs: Point| corners.map(|corner| [corner[x] * signs[0], corner[y] * signs[1], corner[z] * signs[2]]);
        for (order, signs, foot) in [([0, 2, 1], [1.0, -1.0, 1.0], [0.0, 1.0, 0.0]), ([0, 2, 1], [-1.0, 1.0, 1.0], [0.0, -1.0, 0.0])] {
            let lying: Vec<_> = figure.iter().map(|corners| hung(*corners, order, signs)).collect();
            assert!(dot(choose(&lying), foot) > 0.999, "{foot:?} {:?}", choose(&lying));
        }
    }

    #[test]
    fn a_figure_without_a_flat_foot_stays_and_a_leaning_one_is_only_set_straight() {
        let choose = |triangles: &[[Point; 3]]| as_drawn(triangles.len(), |index| triangles[index], &[(DOWN, 0.25)]).unwrap().down;
        let round = |low: f64, high: f64, wide: f64, deep: f64| {
            let point = |row: usize, step: usize| {
                let (sine, cosine) = (step as f64 * std::f64::consts::TAU / 24.0).sin_cos();
                let (rise, out) = ((row as f64 / 12.0 * std::f64::consts::PI).cos(), (row as f64 / 12.0 * std::f64::consts::PI).sin());
                [wide * out * cosine, deep * out * sine, low + (high - low) * (1.0 - rise) / 2.0]
            };
            let cell = move |row: usize, step: usize| [[point(row, step), point(row + 1, step + 1), point(row, step + 1)], [point(row, step), point(row + 1, step), point(row + 1, step + 1)]];
            (0..12).flat_map(move |row| (0..24).map(move |step| (row, step))).flat_map(move |(row, step)| cell(row, step)).collect::<Vec<_>>()
        };
        let seated: Vec<_> = round(0.0, 40.0, 14.0, 12.0).into_iter().chain(round(35.0, 58.0, 16.0, 13.0)).collect();
        assert_eq!(choose(&seated), DOWN);
        let standing: Vec<_> = block([30.0, 24.0, 4.0]).into_iter().chain(round(3.0, 60.0, 14.0, 11.0).into_iter().map(|corners| corners.map(|corner| add(corner, [15.0, 12.0, 0.0])))).collect();
        let lean = turning(DOWN, unit([0.0, 0.07, -1.0]).unwrap());
        let leaning: Vec<_> = standing.iter().map(|corners| corners.map(|corner| crate::vector::turn(corner, &lean))).collect();
        assert!(dot(choose(&leaning), unit([0.0, 0.07, -1.0]).unwrap()) > 0.9999, "{:?}", choose(&leaning));
    }

    #[test]
    fn turning_a_slanted_side_down_keeps_the_size() {
        for down in [[0.0, 0.7, -0.72], [0.6, -0.6, 0.55], [0.0, 0.02, -1.0], [0.0, 1.0, 0.0]] {
            let down = unit(down).unwrap();
            let side = Side { down, ..sides(12, |index| block([4.0, 5.0, 6.0])[index], &[])[0] };
            let matrix = onto(&side);
            assert!([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]].into_iter().all(|axis| (length(crate::vector::turn(axis, &matrix)) - 1.0).abs() < 1e-9), "{down:?}");
            assert!(crate::vector::turn(down, &matrix)[2] < -0.9995);
        }
    }

    #[test]
    fn a_leaning_block_finds_its_flat_side() {
        let lean = turning([0.0, 0.0, 1.0], unit([0.3, 0.2, 0.9]).unwrap());
        let triangles: Vec<_> = block([40.0, 30.0, 12.0]).iter().map(|corners| corners.map(|corner| crate::vector::turn(corner, &lean))).collect();
        let best = sides(triangles.len(), |index| triangles[index], &[(DOWN, 0.25)])[0];
        assert!((best.height - 12.0).abs() < 1e-6 && best.is_stable && (best.touching - 1200.0).abs() < 1e-6, "{best:?}");
    }
}
