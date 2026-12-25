use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use slicer_editor::{Command, PartTarget, PieceTarget, PurgeChange};
use slicer_model::{ColorId, Document, Mesh, Object, ObjectId, Paint, Part, PartId, PartKind, PartPaint, Placement, SlotIndex, Transform};
use slicer_paint::canvas::{self, Sampler};
use slicer_paint::{Shades, Surface, main_shade};
use slicer_threemf::fill_blank_purge;

use crate::flat::{is_mirrored, linear, placed};
use crate::nearest::{Nearest, parallel};
use crate::scene::{material, own_filament, printing};
use crate::vector::{Matrix, Point, add, area_vector, cross, dot, length, multiply, scale, subtract, turn, unit};
use crate::{ImportError, Imported, Kind, Options};

const SAMPLES: usize = 2_000;
const MODEL_SAMPLES: usize = 24_000;
const CLEAR: f64 = 0.97;
const COARSE: f64 = 0.03;
const FINE: f64 = 0.012;
const LEAST_MATCH: f64 = 0.45;
const BETTER: f64 = 0.03;
const SLIGHTLY: f64 = 0.002;
const SAME_PROPORTIONS: f64 = 1.03;
const TWINS: usize = 4_000;
const STRETCHES: usize = 5;
const MOST_STRETCHED: f64 = 1.23;
const SAME_CORNERS: f64 = 5e-4;
const SAME_SIZE: f64 = 0.004;
const SAME_SHAPE: f64 = 0.999;
const SMALL_GAP: f64 = 6.0;
const SMALL_GAP_SHARE: f64 = 0.0005;
const LEAST_LOST: f64 = 0.5;
const MOST_LOST: usize = 40;
const QUARTERS: [[f32; 3]; 4] = [[1.0 / 3.0; 3], [1.0 / 6.0, 1.0 / 6.0, 4.0 / 6.0], [1.0 / 6.0, 4.0 / 6.0, 1.0 / 6.0], [4.0 / 6.0, 1.0 / 6.0, 1.0 / 6.0]];
const IDENTITY: Matrix = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
const LAYERS: [Layer; 5] = [Layer::Color, Layer::Support, Layer::Seam, Layer::Fuzzy, Layer::Finished];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaintFrom {
    #[default]
    Old,
    New,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SizeFrom {
    #[default]
    Automatic,
    Old,
    New,
    SameScale,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Replacing {
    pub paint: PaintFrom,
    pub size: SizeFrom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Layer {
    Color,
    Support,
    Seam,
    Fuzzy,
    Finished,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeRule {
    KeptSize,
    NewSize,
    SameScale,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Lost {
    pub layer: Layer,
    pub color: ColorId,
    pub area: f64,
    pub center: Point,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReplaceReport {
    pub is_same_shape: bool,
    pub matched: f64,
    pub is_matched: bool,
    pub size_before: Point,
    pub size_after: Point,
    pub size_in_file: Point,
    pub size_rule: SizeRule,
    pub paint: PaintFrom,
    pub paint_kept: f64,
    pub lost: Vec<Lost>,
    pub lost_places: usize,
    pub new_surface: f64,
    pub parts_replaced: usize,
    pub parts_added: Vec<String>,
    pub parts_removed: Vec<String>,
    pub helpers_kept: Vec<String>,
    pub helpers_left_out: Vec<String>,
    pub colors_left_out: usize,
    pub settings_left_out: Vec<String>,
    pub colors_placed: Vec<(ColorId, SlotIndex)>,
}

#[derive(Clone, Debug)]
pub struct Replaced {
    pub commands: Vec<Command>,
    pub report: ReplaceReport,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ReplaceProblem {
    NoSuchPiece,
    NoSuchPart,
    NotOnAPlate,
    NoShape,
    SeveralModels(Vec<(ObjectId, String)>),
    TooManyColors,
    NothingNew,
}

fn layer(paint: &PartPaint, layer: Layer) -> &Paint {
    match layer {
        Layer::Color => &paint.color,
        Layer::Support => &paint.support,
        Layer::Seam => &paint.seam,
        Layer::Fuzzy => &paint.fuzzy,
        Layer::Finished => &paint.finished,
    }
}

fn inverse([a, b, c, d, e, f, g, h, i]: &Matrix) -> Option<Matrix> {
    let determinant = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    let turned = [e * i - f * h, c * h - b * i, b * f - c * e, f * g - d * i, a * i - c * g, c * d - a * f, d * h - e * g, b * g - a * h, a * e - b * d];
    (determinant.is_finite() && determinant.abs() > 1e-18).then(|| turned.map(|value| value / determinant))
}

fn is_even(matrix: &Matrix) -> bool {
    let rows: [Point; 3] = std::array::from_fn(|row| std::array::from_fn(|column| matrix[row * 3 + column]));
    let lengths = rows.map(length);
    let most = lengths.iter().copied().fold(0.0, f64::max);
    lengths.iter().all(|own| *own > most * 0.995) && (0..3).all(|row| dot(rows[row], rows[(row + 1) % 3]).abs() < most * most * 0.005)
}

fn size_of(matrix: &Matrix) -> f64 {
    let [a, b, c, d, e, f, g, h, i] = matrix;
    (a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g)).abs().cbrt()
}

fn stretch(matrix: &Matrix) -> Option<Matrix> {
    let across = |[a, b, c, d, e, f, g, h, i]: Matrix| [a, d, g, b, e, h, c, f, i];
    let mut turned = *matrix;
    for _ in 0..40 {
        let back = across(inverse(&turned)?);
        turned = std::array::from_fn(|index| (turned[index] + back[index]) / 2.0);
    }
    Some(multiply(matrix, &across(turned))).filter(|found| found.iter().all(|value| value.is_finite()))
}

fn orthogonal(matrix: &Matrix) -> Option<Matrix> {
    Some(multiply(&inverse(&stretch(matrix)?)?, matrix))
}

fn without_mirror(turned: Matrix) -> Matrix {
    if !is_mirrored(&turned) {
        return turned;
    }
    let flipped = |axis: usize| -> Matrix { std::array::from_fn(|index| if index % 3 == axis { -turned[index] } else { turned[index] }) };
    let trace = |matrix: &Matrix| matrix[0] + matrix[4] + matrix[8];
    [flipped(0), flipped(1), flipped(2)].into_iter().reduce(|best, next| if trace(&next) > trace(&best) + 0.01 { next } else { best }).unwrap_or(turned)
}

fn is_uneven(matrix: &Matrix) -> bool {
    let Some(found) = stretch(matrix) else { return false };
    let size = size_of(&found).max(1e-12);
    let most = (SAME_PROPORTIONS - 1.0) / 2.0;
    (0..9).any(|index| (found[index] / size - IDENTITY[index]).abs() > most)
}

#[derive(Clone, Copy, Debug)]
struct Motion {
    turn: Matrix,
    shift: Point,
}

impl Motion {
    fn apply(&self, point: Point) -> Point {
        add(turn(point, &self.turn), self.shift)
    }

    fn undo(&self) -> Option<Motion> {
        let back = inverse(&self.turn)?;
        Some(Motion { turn: back, shift: scale(turn(self.shift, &back), -1.0) })
    }
}

#[derive(Clone, Copy)]
struct Bounds {
    low: Point,
    high: Point,
}

impl Bounds {
    fn of(points: impl Iterator<Item = Point>) -> Option<Self> {
        let mut bounds = Self { low: [f64::INFINITY; 3], high: [f64::NEG_INFINITY; 3] };
        for point in points {
            (0..3).for_each(|axis| (bounds.low[axis], bounds.high[axis]) = (bounds.low[axis].min(point[axis]), bounds.high[axis].max(point[axis])));
        }
        bounds.low.iter().chain(&bounds.high).all(|value| value.is_finite()).then_some(bounds)
    }

    fn size(&self) -> Point {
        subtract(self.high, self.low)
    }

    fn foot(&self) -> Point {
        [(self.low[0] + self.high[0]) / 2.0, (self.low[1] + self.high[1]) / 2.0, self.low[2]]
    }

    fn middle(&self) -> Point {
        scale(add(self.low, self.high), 0.5)
    }
}

struct Solid {
    triangles: Vec<[Point; 3]>,
    owners: Vec<(u32, u32)>,
    mirrored: Vec<bool>,
    bounds: Bounds,
}

impl Solid {
    fn new(object: &Object, wanted: impl Fn(usize, &Part) -> bool, into: &Matrix) -> Option<Self> {
        let (mut triangles, mut owners, mut mirrored) = (Vec::new(), Vec::new(), Vec::new());
        for (index, part) in object.parts.iter().enumerate().filter(|(index, part)| wanted(*index, part)) {
            let is_flipped = is_mirrored(&multiply(&linear(&part.transform), into));
            let points: Vec<Point> = part.mesh.vertices.iter().map(|vertex| turn(placed(*vertex, &part.transform), into)).collect();
            for (number, corners) in part.mesh.triangles.iter().enumerate() {
                let [Some(a), Some(b), Some(c)] = corners.map(|corner| points.get(corner as usize).copied()) else { continue };
                triangles.push([a, b, c]);
                owners.push((index as u32, number as u32));
                mirrored.push(is_flipped);
            }
        }
        let bounds = Bounds::of(triangles.iter().flatten().copied())?;
        Some(Self { triangles, owners, mirrored, bounds })
    }

    fn outer_points(&self) -> Vec<Point> {
        const SIDES: usize = 2_000;
        let sides: Vec<Point> = (0..SIDES)
            .map(|index| {
                let (height, around) = (1.0 - (2 * index + 1) as f64 / SIDES as f64, index as f64 * 2.399_963_229_728_653);
                let wide = (1.0 - height * height).sqrt();
                [wide * around.cos(), wide * around.sin(), height]
            })
            .chain((0..6).map(|side| std::array::from_fn(|axis| if axis == side / 2 { if side % 2 == 0 { 1.0 } else { -1.0 } } else { 0.0 })))
            .collect();
        let step = (self.triangles.len() * 3 / 40_000).max(1);
        let corners: Vec<Point> = self.triangles.iter().flatten().step_by(step).copied().collect();
        let mut found: Vec<Point> = parallel(sides.len(), |side| corners.iter().copied().max_by(|a, b| dot(*a, sides[side]).total_cmp(&dot(*b, sides[side]))).unwrap_or_default());
        for corner in self.triangles.iter().flatten() {
            if (0..3).any(|axis| corner[axis] == self.bounds.low[axis] || corner[axis] == self.bounds.high[axis]) {
                found.push(*corner);
            }
        }
        found
    }

    fn tree(&self) -> Nearest {
        Nearest::new(self.triangles.iter().copied().zip(self.mirrored.iter().copied()))
    }

    fn samples(&self, most: usize) -> Vec<(Point, Point)> {
        let areas: Vec<f64> = self.triangles.iter().map(|corners| length(area_vector(*corners))).collect();
        let step = areas.iter().sum::<f64>() / most as f64;
        let (mut samples, mut waiting) = (Vec::with_capacity(most + 1), step * 0.5);
        for ((corners, is_flipped), area) in self.triangles.iter().zip(&self.mirrored).zip(&areas) {
            waiting += area;
            while waiting >= step && step > 0.0 && samples.len() <= most {
                waiting -= step;
                let [a, b] = [0.754_877_666, 0.569_840_291].map(|part: f64| (part * (samples.len() + 1) as f64).fract());
                let [a, b] = if a + b > 1.0 { [1.0 - a, 1.0 - b] } else { [a, b] };
                let point = std::array::from_fn(|axis| corners[0][axis] * (1.0 - a - b) + corners[1][axis] * a + corners[2][axis] * b);
                if let Some(normal) = unit(area_vector(*corners)) {
                    samples.push((point, if *is_flipped { scale(normal, -1.0) } else { normal }));
                }
            }
        }
        samples
    }
}

fn axis_turns() -> Vec<Matrix> {
    let mut turns = Vec::new();
    for (x, y) in (0..3).flat_map(|x| (0..3).filter(move |y| *y != x).map(move |y| (x, y))) {
        for signs in 0..4 {
            let (mut first, mut second) = ([0.0; 3], [0.0; 3]);
            first[x] = if signs & 1 == 0 { 1.0 } else { -1.0 };
            second[y] = if signs & 2 == 0 { 1.0 } else { -1.0 };
            let third = cross(first, second);
            turns.push(std::array::from_fn(|index| [first, second, third][index / 3][index % 3]));
        }
    }
    turns.sort_by_key(|turn: &Matrix| turn.iter().zip(&IDENTITY).filter(|(a, b)| a != b).count());
    turns
}

#[derive(Clone, Copy)]
struct Fit {
    motion: Motion,
    share: f64,
}

struct Matcher<'a> {
    samples: Vec<(Point, Point)>,
    rough: Nearest,
    new: &'a Nearest,
    diagonal: f64,
}

impl Matcher<'_> {
    fn share(&self, tree: &Nearest, motion: &Motion, tolerance: f64, step: usize) -> f64 {
        let Some(back) = motion.undo() else { return 0.0 };
        let size = size_of(&motion.turn);
        let far = self.diagonal * tolerance / size.max(1e-12);
        let wanted: Vec<_> = self.samples.iter().step_by(step).collect();
        let is_near = |index: usize| {
            let (point, normal) = wanted[index];
            let normal = unit(turn(*normal, &back.turn));
            tree.find(back.apply(*point), normal, far).is_some()
        };
        let found = parallel(wanted.len(), is_near).into_iter().filter(|is_near| *is_near).count();
        found as f64 / wanted.len().max(1) as f64
    }

    fn resized(&self, start: Motion, may_stretch: bool) -> Motion {
        let mut motion = start;
        for round in 0..12 {
            let Some(back) = motion.undo() else { return start };
            let far = self.diagonal * COARSE * 1.4_f64.powi(1 - round.min(7)) / size_of(&motion.turn).max(1e-12);
            let pair = |index: usize| {
                let (point, normal) = self.samples[index];
                let own = back.apply(point);
                let found = self.new.find(own, unit(turn(normal, &back.turn)), far)?;
                Some((self.new.point(&found), point))
            };
            let pairs: Vec<(Point, Point)> = parallel(self.samples.len(), pair).into_iter().flatten().collect();
            if pairs.len() * 3 < self.samples.len() {
                return start;
            }
            let part = 1.0 / pairs.len() as f64;
            let from = scale(pairs.iter().map(|pair| pair.0).fold([0.0; 3], add), part);
            let to = scale(pairs.iter().map(|pair| pair.1).fold([0.0; 3], add), part);
            let (mut mixed, mut own, mut around) = ([0.0; 9], [0.0; 9], 0.0);
            for (new, old) in &pairs {
                let (new, old) = (subtract(*new, from), subtract(*old, to));
                (0..9).for_each(|index| mixed[index] += new[index / 3] * old[index % 3]);
                (0..9).for_each(|index| own[index] += new[index / 3] * new[index % 3]);
                around += dot(new, new);
            }
            if may_stretch {
                let Some(stretched) = inverse(&own).map(|own| multiply(&own, &mixed)).filter(|stretched| inverse(stretched).is_some()) else { return start };
                motion = Motion { turn: stretched, shift: subtract(to, turn(from, &stretched)) };
                continue;
            }
            let Some(turned) = orthogonal(&mixed) else { return start };
            let size = (0..9).map(|index| turned[index] * mixed[index]).sum::<f64>() / around.max(1e-12);
            let turned = turned.map(|value| value * size);
            if !size.is_finite() || size <= 0.0 {
                return start;
            }
            motion = Motion { turn: turned, shift: subtract(to, turn(from, &turned)) };
        }
        motion
    }

    fn refined(&self, mut motion: Motion) -> Motion {
        for round in 0..14 {
            let Some(back) = motion.undo() else { return motion };
            let far = self.diagonal * COARSE * 1.5_f64.powi(2 - round.min(6)) / size_of(&motion.turn).max(1e-12);
            let pull = |index: usize| {
                let (point, normal) = self.samples[index];
                let normal = unit(turn(normal, &back.turn));
                let own = back.apply(point);
                let found = self.new.find(own, normal, far)?;
                let facing = self.new.normal(found.triangle);
                let away = dot(facing, subtract(own, self.new.point(&found)));
                Some((scale(turn(facing, &motion.turn), 1.0 / size_of(&motion.turn).max(1e-12)), away * size_of(&motion.turn)))
            };
            let pulls: Vec<(Point, f64)> = parallel(self.samples.len(), pull).into_iter().flatten().collect();
            if pulls.len() < 30 {
                return motion;
            }
            let mut sums = [0.0; 9];
            let mut right = [0.0; 3];
            for (facing, away) in &pulls {
                for row in 0..3 {
                    right[row] += facing[row] * away;
                    (0..3).for_each(|column| sums[row * 3 + column] += facing[row] * facing[column]);
                }
            }
            (0..3).for_each(|axis| sums[axis * 4] += pulls.len() as f64 * 1e-6);
            let Some(solved) = inverse(&sums) else { return motion };
            let by = turn(right, &solved);
            if length(by) > self.diagonal * COARSE * 3.0 {
                return motion;
            }
            motion.shift = add(motion.shift, by);
            if length(by) < self.diagonal * 1e-6 {
                break;
            }
        }
        motion
    }
}

fn spread(samples: &[(Point, Point)]) -> Option<(Point, Matrix, Point)> {
    let middle = scale(samples.iter().map(|(point, _)| *point).fold([0.0; 3], add), 1.0 / samples.len().max(1) as f64);
    let mut around = [0.0; 9];
    for (point, _) in samples {
        let away = subtract(*point, middle);
        (0..9).for_each(|index| around[index] += away[index / 3] * away[index % 3] / samples.len() as f64);
    }
    let mut axes = IDENTITY;
    for _ in 0..40 {
        for (p, q) in [(0, 1), (0, 2), (1, 2)] {
            let mixed = around[p * 3 + q];
            if mixed.abs() < 1e-12 * (around[p * 4] + around[q * 4]).abs().max(1e-30) {
                continue;
            }
            let angle = 0.5 * (2.0 * mixed).atan2(around[q * 4] - around[p * 4]);
            let mut by = IDENTITY;
            (by[p * 4], by[q * 4], by[p * 3 + q], by[q * 3 + p]) = (angle.cos(), angle.cos(), -angle.sin(), angle.sin());
            let back: Matrix = std::array::from_fn(|index| by[index % 3 * 3 + index / 3]);
            around = multiply(&multiply(&by, &around), &back);
            axes = multiply(&by, &axes);
        }
    }
    let mut order = [0, 1, 2];
    order.sort_by(|a, b| around[*b * 4].total_cmp(&around[*a * 4]));
    let sizes: Point = order.map(|axis| around[axis * 4].max(0.0).sqrt());
    let sorted: Matrix = std::array::from_fn(|index| axes[order[index / 3] * 3 + index % 3]);
    sizes.iter().chain(&sorted).all(|value| value.is_finite()).then_some((middle, sorted, sizes)).filter(|_| sizes[2] > 0.0)
}

fn along_own_axes(old: &Solid, new: &Solid) -> Vec<Motion> {
    let (Some((to, own, own_size)), Some((from, other, other_size))) = (spread(&old.samples(MODEL_SAMPLES)), spread(&new.samples(MODEL_SAMPLES))) else { return Vec::new() };
    let size = length(own_size) / length(other_size).max(1e-12);
    let back: Matrix = std::array::from_fn(|index| other[index % 3 * 3 + index / 3]);
    (0..8)
        .map(|signs: usize| {
            let signed: Matrix = std::array::from_fn(|index| if signs >> (index / 3) & 1 == 1 { -own[index] } else { own[index] });
            let turned = multiply(&back, &signed).map(|value| value * size);
            Motion { turn: turned, shift: subtract(to, turn(from, &turned)) }
        })
        .collect()
}

fn same_triangles(old: &Solid, new: &Solid) -> Option<Motion> {
    let count = old.triangles.len();
    let is_same_count = count == new.triangles.len() && old.owners.iter().zip(&new.owners).all(|(old, new)| old.1 == new.1);
    if !is_same_count || count == 0 {
        return None;
    }
    same_corners(old, new, [0, 1, 2]).or_else(|| same_corners(old, new, [0, 2, 1]))
}

fn same_corners(old: &Solid, new: &Solid, order: [usize; 3]) -> Option<Motion> {
    let count = old.triangles.len();
    let step = (count / TWINS).max(1);
    let pairs: Vec<(Point, Point)> = (0..count).step_by(step).flat_map(|index| (0..3).map(move |corner| (index, corner))).map(|(index, corner)| (new.triangles[index][order[corner]], old.triangles[index][corner])).collect();
    let middle = |of: fn(&(Point, Point)) -> Point| scale(pairs.iter().map(of).fold([0.0; 3], add), 1.0 / pairs.len() as f64);
    let (from, to) = (middle(|pair| pair.0), middle(|pair| pair.1));
    let (mut own, mut mixed) = ([0.0; 9], [0.0; 9]);
    for (new, old) in &pairs {
        let (new, old) = (subtract(*new, from), subtract(*old, to));
        for (row, column) in (0..3).flat_map(|row| (0..3).map(move |column| (row, column))) {
            own[row * 3 + column] += new[row] * new[column];
            mixed[row * 3 + column] += new[row] * old[column];
        }
    }
    let turned = multiply(&inverse(&own)?, &mixed);
    let motion = Motion { turn: turned, shift: subtract(to, turn(from, &turned)) };
    let norm = |matrix: &Matrix| matrix.iter().map(|value| value * value).sum::<f64>().sqrt();
    if norm(&turned) * norm(&inverse(&turned)?) > 3.0 * MOST_STRETCHED {
        return None;
    }
    let most = length(old.bounds.size()) * SAME_CORNERS;
    let is_near = |index: usize| (0..3).all(|corner| length(subtract(motion.apply(new.triangles[index][order[corner]]), old.triangles[index][corner])) < most);
    (0..count).all(is_near).then_some(motion)
}

fn fit(old: &Solid, new: &Solid, tree: &Nearest, raw: Option<Matrix>) -> Fit {
    if let Some(motion) = same_triangles(old, new) {
        return Fit { motion, share: 1.0 };
    }
    let diagonal = length(old.bounds.size());
    let small = length(new.bounds.size()) * 1e-3;
    let dots = new.samples(MODEL_SAMPLES).into_iter().map(|(point, normal)| {
        let [across, along] = crate::vector::perpendicular(normal).map(|side| scale(side, small));
        ([point, add(point, across), add(point, along)], dot(cross(across, along), normal) < 0.0)
    });
    let matcher = Matcher { samples: old.samples(SAMPLES), rough: Nearest::new(dots), new: tree, diagonal };
    let mut starts: Vec<Motion> = Vec::new();
    if let Some(raw) = raw {
        starts.push(Motion { turn: raw, shift: [0.0; 3] });
        let moved = Bounds::of(new.triangles.iter().flatten().map(|corner| turn(*corner, &raw)));
        starts.extend(moved.map(|moved| Motion { turn: raw, shift: subtract(old.bounds.foot(), moved.foot()) }));
    }
    for start in &starts {
        let share = matcher.share(tree, start, FINE, 1);
        let moved = Bounds::of(new.triangles.iter().flatten().map(|corner| start.apply(*corner)));
        let is_same_size = moved.is_some_and(|moved| (0..3).all(|axis| (moved.size()[axis] - old.bounds.size()[axis]).abs() < diagonal * SAME_SIZE));
        if share > CLEAR && is_same_size {
            return Fit { motion: *start, share };
        }
    }
    let outline: Vec<Point> = new.outer_points();
    let turns = axis_turns();
    let mirrored = turns.iter().map(|by| std::array::from_fn(|index| if index % 3 == 0 { -by[index] } else { by[index] }));
    for by in turns.iter().copied().chain(mirrored) {
        let Some(moved) = Bounds::of(outline.iter().map(|point| turn(*point, &by))) else { continue };
        let ratios: Point = std::array::from_fn(|axis| old.bounds.size()[axis] / moved.size()[axis].max(1e-9));
        let (least, most) = (ratios.iter().copied().fold(f64::INFINITY, f64::min), ratios.iter().copied().fold(0.0, f64::max));
        if !(most.is_finite() && least > 0.0 && most / least < 3.0) {
            continue;
        }
        let mut sizes = vec![1.0, ratios.iter().product::<f64>().cbrt()];
        sizes.extend(ratios);
        sizes.dedup_by(|a, b| (*a / *b - 1.0).abs() < 0.01);
        if most / least > 1.01 {
            let turned: Matrix = std::array::from_fn(|index| by[index] * ratios[index % 3]);
            starts.push(Motion { turn: turned, shift: subtract(old.bounds.foot(), std::array::from_fn(|axis| moved.foot()[axis] * ratios[axis])) });
        }
        for size in sizes {
            let turn: Matrix = by.map(|value| value * size);
            for (own, other) in [(old.bounds.foot(), moved.foot()), (old.bounds.middle(), moved.middle())] {
                starts.push(Motion { turn, shift: subtract(own, scale(other, size)) });
            }
        }
    }
    let raw_starts = if raw.is_some() { 2 } else { 0 };
    starts.extend(along_own_axes(old, new));
    let mut best = Fit { motion: Motion { turn: IDENTITY, shift: subtract(old.bounds.foot(), new.bounds.foot()) }, share: 0.0 };
    let mut tried: Vec<(f64, usize)> = starts.iter().enumerate().map(|(index, start)| (matcher.share(&matcher.rough, start, COARSE, 6), index)).collect();
    tried.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut chosen: Vec<usize> = tried.iter().take(8).map(|(_, index)| *index).collect();
    chosen.sort_unstable();
    for index in chosen {
        let slid = matcher.refined(starts[index]);
        for motion in [starts[index], slid, matcher.resized(slid, false)] {
            let share = matcher.share(tree, &motion, FINE, 1);
            let margin = if best.share > CLEAR { SLIGHTLY } else if best.share > 0.0 { BETTER } else { 0.0 };
            if share > best.share + margin || share > best.share && index < raw_starts {
                best = Fit { motion, share };
            }
        }
    }
    if best.share > LEAST_MATCH && best.share < CLEAR {
        let mut closer = best;
        for _ in 0..STRETCHES {
            let motion = matcher.resized(closer.motion, true);
            let share = matcher.share(tree, &motion, FINE, 1);
            if share <= closer.share {
                break;
            }
            closer = Fit { motion, share };
        }
        if closer.share > CLEAR {
            best = closer;
        }
    }
    best
}

impl Nearest {
    fn point(&self, found: &crate::nearest::Found) -> Point {
        let corners = self.corners(found.triangle);
        std::array::from_fn(|axis| (0..3).map(|corner| f64::from(found.shares[corner]) * corners[corner][axis]).sum())
    }
}

fn is_solid(_: usize, part: &Part) -> bool {
    part.kind == PartKind::Normal
}

pub(crate) fn copies<'a>(document: &'a Document, object: &'a ObjectId) -> impl Iterator<Item = &'a Placement> {
    document.plates.iter().flat_map(|plate| &plate.placements).chain(&document.unplaced).filter(move |placement| placement.object == *object)
}

fn model<'a>(other: &'a Document, wanted: Option<&ObjectId>) -> Result<(&'a Object, Option<&'a Placement>), ReplaceProblem> {
    let own = |id: &ObjectId| other.plates.iter().flat_map(|plate| &plate.placements).chain(&other.unplaced).find(|placement| placement.object == *id);
    let solid: Vec<&Object> = other.objects.values().filter(|object| object.parts.iter().any(|part| part.kind == PartKind::Normal && !part.mesh.triangles.is_empty())).collect();
    let object = match (wanted, &solid[..]) {
        (Some(id), _) => *solid.iter().find(|object| object.id == *id).ok_or(ReplaceProblem::NoShape)?,
        (None, []) => return Err(ReplaceProblem::NoShape),
        (None, [one]) => one,
        (None, _) => return Err(ReplaceProblem::SeveralModels(solid.iter().map(|object| (object.id.clone(), object.name.clone())).collect())),
    };
    Ok((object, own(&object.id)))
}

pub fn replace_piece(document: &Document, object: &ObjectId, other: &Document, wanted: Option<&ObjectId>, replacing: &Replacing) -> Result<Replaced, ReplaceProblem> {
    replace(document, object, None, other, wanted, replacing)
}

pub fn replace_part(document: &Document, object: &ObjectId, part: &PartId, other: &Document, wanted: Option<&ObjectId>, replacing: &Replacing) -> Result<Replaced, ReplaceProblem> {
    replace(document, object, Some(part), other, wanted, replacing)
}

fn most_shown(object: &Object, among: &BTreeMap<ColorId, SlotIndex>) -> Option<ColorId> {
    let mut areas: BTreeMap<ColorId, f64> = BTreeMap::new();
    for part in object.parts.iter().filter(|part| part.kind == PartKind::Normal) {
        let base = part.color.filter(|color| color.0 != 0).unwrap_or(object.color);
        let sampler = Sampler::new(&part.paint.color);
        for (number, corners) in part.mesh.triangles.iter().enumerate() {
            let [Some(a), Some(b), Some(c)] = corners.map(|corner| part.mesh.vertices.get(corner as usize).map(|vertex| vertex.map(f64::from))) else { continue };
            let state = main_state(part.paint.color.get(number), &sampler, &part.paint.color, number);
            *areas.entry(if state == 0 { base } else { ColorId(state) }).or_default() += length(area_vector([a, b, c]));
        }
    }
    areas.into_iter().filter(|(color, area)| among.contains_key(color) && area.is_finite()).max_by(|a, b| a.1.total_cmp(&b.1)).map(|(color, _)| color).or_else(|| among.keys().next().copied())
}

pub(crate) fn placed_colors(document: &Document, object: &Object, used: &BTreeSet<ColorId>, commands: &[Command]) -> (Vec<Command>, Vec<(ColorId, SlotIndex)>) {
    let mut placing = Vec::new();
    let mut placed = BTreeMap::new();
    for placement in copies(document, &object.id) {
        let set = commands.iter().filter_map(|command| match command {
            Command::SetColorMap { piece, colors } if *piece == PieceTarget::from(placement.id.clone()) => Some(colors.keys()),
            _ => None,
        });
        let known: BTreeSet<ColorId> = set.flatten().chain(placement.color_map.keys()).copied().collect();
        let missing: Vec<ColorId> = used.difference(&known).copied().filter(|color| color.0 != 0).collect();
        let Some(slot) = most_shown(object, &placement.color_map).and_then(|color| placement.color_map.get(&color)).copied().filter(|_| !missing.is_empty()) else { continue };
        placed.extend(missing.iter().map(|color| (*color, slot)));
        placing.push(Command::SetColorMap { piece: placement.id.clone().into(), colors: missing.into_iter().map(|color| (color, slot)).collect() });
    }
    (placing, placed.into_iter().collect())
}

pub(crate) fn resemblance(document: &Document, object: &ObjectId, other: &Document, model: &ObjectId) -> f64 {
    let solid = |document: &Document, id: &ObjectId| {
        let shape = copies(document, id).next().map_or(IDENTITY, |placement| linear(&placement.transform));
        Some((Solid::new(document.objects.get(id)?, is_solid, &shape)?, shape))
    };
    let (Some((old, shape)), Some((new, their_shape))) = (solid(document, object), solid(other, model)) else { return 0.0 };
    let share = |old: &Solid, new: &Solid, raw: Option<Matrix>| fit(old, new, &new.tree(), raw).share;
    let forward = share(&old, &new, inverse(&their_shape).map(|back| multiply(&back, &shape)));
    if forward < LEAST_MATCH { forward } else { forward.min(share(&new, &old, inverse(&shape).map(|back| multiply(&back, &their_shape)))) }
}

fn overlap(a: &Bounds, b: &Bounds) -> f64 {
    let volume = |low: Point, high: Point| (0..3).map(|axis| (high[axis] - low[axis]).max(0.0) + 1e-6).product::<f64>();
    let common = (0..3).all(|axis| a.high[axis].min(b.high[axis]) >= a.low[axis].max(b.low[axis]));
    let inside = volume(std::array::from_fn(|axis| a.low[axis].max(b.low[axis])), std::array::from_fn(|axis| a.high[axis].min(b.high[axis])));
    if common { inside / (volume(a.low, a.high) + volume(b.low, b.high) - inside) } else { 0.0 }
}

fn pairs(old: &[(usize, String, Bounds)], new: &[(usize, String, Bounds)]) -> Vec<(usize, usize)> {
    if let ([old], [new]) = (old, new) {
        return vec![(old.0, new.0)];
    }
    let mut scored: Vec<(f64, usize, usize)> = Vec::new();
    for (a, own) in old.iter().enumerate() {
        for (b, other) in new.iter().enumerate() {
            let is_named = !own.1.trim().is_empty() && own.1.trim().eq_ignore_ascii_case(other.1.trim());
            let score = overlap(&own.2, &other.2) + if is_named { 0.5 } else { 0.0 };
            if score > 0.05 {
                scored.push((score, a, b));
            }
        }
    }
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then((a.1, a.2).cmp(&(b.1, b.2))));
    let (mut taken_old, mut taken_new, mut found) = (BTreeSet::new(), BTreeSet::new(), Vec::new());
    for (_, a, b) in scored {
        if !taken_old.contains(&a) && !taken_new.contains(&b) {
            taken_old.insert(a);
            taken_new.insert(b);
            found.push((old[a].0, new[b].0));
        }
    }
    if found.is_empty()
        && let (Some(old), Some(new)) = (old.first(), new.first())
    {
        found.push((old.0, new.0));
    }
    found
}

fn replace(document: &Document, id: &ObjectId, only: Option<&PartId>, other: &Document, wanted: Option<&ObjectId>, replacing: &Replacing) -> Result<Replaced, ReplaceProblem> {
    let object = document.objects.get(id).ok_or(ReplaceProblem::NoSuchPiece)?;
    let (source, their_place) = model(other, wanted)?;
    let first = copies(document, id).next();
    let shape = first.map_or(IDENTITY, |placement| linear(&placement.transform));
    let their_shape = their_place.map_or(IDENTITY, |placement| linear(&placement.transform));
    let chosen = |index: usize, part: &Part| match only {
        Some(only) => object.parts[index].id == *only,
        None => part.kind == PartKind::Normal,
    };
    if only.is_some_and(|only| object.parts.iter().all(|part| part.id != *only)) {
        return Err(ReplaceProblem::NoSuchPart);
    }
    let old = Solid::new(object, chosen, &shape).ok_or(ReplaceProblem::NoShape)?;
    let new = Solid::new(source, is_solid, &their_shape).ok_or(ReplaceProblem::NoShape)?;
    let new_tree = new.tree();
    let raw = inverse(&their_shape).map(|back| multiply(&back, &shape)).filter(|raw| is_even(raw) || is_even(&their_shape));
    let fitted = fit(&old, &new, &new_tree, raw);
    let is_matched = fitted.share >= LEAST_MATCH;
    let mut motion = if is_matched { fitted.motion } else { Motion { turn: IDENTITY, shift: subtract(old.bounds.foot(), new.bounds.foot()) } };
    let moved = |motion: &Motion| Bounds::of(new.triangles.iter().flatten().map(|corner| motion.apply(*corner))).ok_or(ReplaceProblem::NoShape);
    let after = moved(&motion)?;
    let ratios: Point = std::array::from_fn(|axis| old.bounds.size()[axis] / after.size()[axis].max(1e-9));
    let (least, most) = (ratios.iter().copied().fold(f64::INFINITY, f64::min), ratios.iter().copied().fold(0.0, f64::max));
    let is_alike = least > 0.0 && most / least < SAME_PROPORTIONS;
    let to_old = {
        let longest = (0..3).max_by(|a, b| old.bounds.size()[*a].total_cmp(&old.bounds.size()[*b])).unwrap_or(2);
        if is_alike { ratios.iter().product::<f64>().cbrt() } else { ratios[longest] }
    };
    let to_new = 1.0 / size_of(&motion.turn).max(1e-12);
    let (mut by, size_rule) = match replacing.size {
        SizeFrom::Automatic if is_alike => (to_old, SizeRule::KeptSize),
        SizeFrom::Old => (to_old, SizeRule::KeptSize),
        SizeFrom::Automatic if is_matched && only.is_some() => (1.0, SizeRule::SameScale),
        SizeFrom::SameScale if is_matched => (1.0, SizeRule::SameScale),
        _ => (to_new, SizeRule::NewSize),
    };
    if !is_matched {
        motion = Motion { turn: motion.turn.map(|value| value * by), shift: [0.0; 3] };
        motion.shift = subtract(old.bounds.foot(), moved(&Motion { shift: [0.0; 3], ..motion })?.foot());
        by = 1.0;
    }
    if (by - 1.0).abs() < 1e-4 {
        by = 1.0;
    }
    let foot = moved(&motion)?.foot();
    let undone = inverse(&shape).ok_or(ReplaceProblem::NoShape)?;
    let is_stretched = is_uneven(&motion.turn) && matches!(replacing.size, SizeFrom::Automatic | SizeFrom::New);
    let size_rule = if is_matched && only.is_none() && is_stretched { SizeRule::NewSize } else { size_rule };
    let own_way = (is_matched && only.is_none() && (is_stretched || is_mirrored(&motion.turn))).then(|| {
        let size = if is_stretched { 1.0 } else { size_of(&motion.turn) * by };
        let wanted = without_mirror(orthogonal(&motion.turn)?).map(|value| value * size);
        Some(multiply(&multiply(&shape, &multiply(&inverse(&motion.turn)?, &wanted)), &undone))
    });
    let own_way = own_way.flatten();
    let by = if own_way.is_some() { 1.0 } else { by };
    let change = own_way.unwrap_or(IDENTITY.map(|value| value * by));

    let into_object = |part: &Part, vertex: [f32; 3], transform: &Matrix, shift: Point| {
        let at = motion.apply(turn(placed(vertex, &part.transform), &their_shape));
        turn(subtract(turn(at, &undone), shift), transform)
    };
    let olds: Vec<(usize, String, Bounds)> = object
        .parts
        .iter()
        .enumerate()
        .filter(|(index, part)| chosen(*index, part))
        .filter_map(|(index, part)| Some((index, part.name.clone(), Bounds::of(part.mesh.vertices.iter().map(|vertex| turn(placed(*vertex, &part.transform), &shape)))?)))
        .collect();
    let news: Vec<(usize, String, Bounds)> = source
        .parts
        .iter()
        .enumerate()
        .filter(|(index, part)| is_solid(*index, part) && !part.mesh.triangles.is_empty())
        .filter_map(|(index, part)| Some((index, part.name.clone(), Bounds::of(part.mesh.vertices.iter().map(|vertex| motion.apply(turn(placed(*vertex, &part.transform), &their_shape))))?)))
        .collect();
    let paired = pairs(&olds, &news);
    if paired.is_empty() {
        return Err(ReplaceProblem::NoShape);
    }

    let old_tree = old.tree();
    let carrier = Carrier { object, old: &old, tree: &old_tree, far: length(old.bounds.size()) * FINE, is_matched, samplers: samplers(object), exact: exact_triangles(&old), is_twin: fitted.share >= 1.0 && same_triangles(&old, &new).is_some() };
    let mut commands = Vec::new();
    let mut colors = NewColors::new(document, object, other, source, their_place, replacing.paint)?;
    commands.append(&mut colors.commands);
    let target = || slicer_editor::ObjectTarget::from(id.clone());
    let (mut new_surface, mut added, mut whole_same) = (0.0, Vec::new(), paired.len() == olds.len() && paired.len() == news.len());
    let mut bake = |new_index: usize, own: Option<&Part>| {
        let first = new.owners.iter().position(|(part, _)| *part as usize == new_index);
        let part = &source.parts[new_index];
        let (back, shift) = own.map_or((IDENTITY, [0.0; 3]), |own| (inverse(&linear(&own.transform)).unwrap_or(IDENTITY), std::array::from_fn(|axis| own.transform.0[9 + axis])));
        let mut mesh = Mesh { vertices: part.mesh.vertices.iter().map(|vertex| into_object(part, *vertex, &back, shift).map(|value| value as f32)).collect(), triangles: part.mesh.triangles.clone() };
        let whole = [&their_shape, &motion.turn, &undone, &back].into_iter().fold(linear(&part.transform), |known, next| multiply(&known, next));
        let is_turned = is_mirrored(&whole);
        if is_turned {
            mesh.triangles.iter_mut().for_each(|triangle| triangle.swap(1, 2));
        }
        let base = own.and_then(|own| own.color).filter(|color| color.0 != 0).unwrap_or(object.color);
        let place = |vertex: [f32; 3]| {
            let point = own.map_or_else(|| vertex.map(f64::from), |own| placed(vertex, &own.transform));
            turn(point, &shape)
        };
        let (paint, used, fresh) = match replacing.paint {
            PaintFrom::Old => carrier.carry(&mesh, first, place, own.map_or_else(|| is_mirrored(&shape), |own| is_mirrored(&multiply(&linear(&own.transform), &shape))), base),
            PaintFrom::New => colors.painted(part, source, is_turned),
        };
        new_surface += fresh;
        if only.is_some() && by != 1.0 {
            let stays = scale(turn(subtract(turn(foot, &undone), shift), &back), 1.0 - by);
            mesh.vertices.iter_mut().for_each(|vertex| *vertex = add(scale(vertex.map(f64::from), by), stays).map(|value| value as f32));
        }
        (mesh, paint, used)
    };
    for (old_index, new_index) in &paired {
        let own = &object.parts[*old_index];
        let (mesh, mut paint, used) = bake(*new_index, Some(own));
        let is_same = is_same_mesh(&own.mesh, &mesh);
        whole_same &= is_same;
        if replacing.paint == PaintFrom::Old && is_same {
            paint.texture.clone_from(&own.paint.texture);
        }
        commands.push(Command::ReplaceMesh { object: target(), part: own.id.clone().into(), mesh: Arc::new(mesh), paint: Arc::new(paint), colors: used });
    }
    for (index, name, _) in news.iter().filter(|(index, _, _)| paired.iter().all(|(_, new)| new != index)) {
        let kind = only.map_or(PartKind::Normal, |only| object.parts.iter().find(|part| part.id == *only).map_or(PartKind::Normal, |part| part.kind.clone()));
        let (mesh, paint, used) = bake(*index, None);
        let part = Part { id: PartId("new".to_owned()), name: name.clone(), kind, mesh: Arc::new(mesh), paint: Arc::new(paint), transform: Transform::IDENTITY, color: None, overrides: Default::default(), source: None };
        commands.push(Command::AddPart { name: None, object: target(), part: Box::new(part), colors: used });
        added.push(name.clone());
    }
    let mut removed = Vec::new();
    for (index, name, _) in olds.iter().filter(|(index, _, _)| paired.iter().all(|(old, _)| old != index)) {
        commands.push(Command::RemovePart { object: target(), part: PartTarget::from(object.parts[*index].id.clone()) });
        removed.push(name.clone());
    }
    if change != IDENTITY && only.is_none() {
        commands.push(Command::Reshape { object: target(), change });
    }
    let colors_placed = {
        let used = commands.iter().filter_map(|command| match command {
            Command::ReplaceMesh { colors, .. } | Command::AddPart { colors, .. } => Some(colors),
            _ => None,
        });
        let (placing, placed) = placed_colors(document, object, &used.flatten().copied().collect(), &commands);
        commands.splice(0..0, placing);
        placed
    };
    let after = {
        let seen = multiply(&multiply(&undone, &change), &shape);
        Bounds::of(new.triangles.iter().flatten().map(|corner| turn(motion.apply(*corner), &seen))).ok_or(ReplaceProblem::NoShape)?
    };
    if only.is_none() {
        commands.extend(resting(document, id, (&old, &new), &motion, &shape, &change));
    }
    let (paint_kept, lost, lost_places) = match replacing.paint {
        PaintFrom::New => (0.0, Vec::new(), 0),
        PaintFrom::Old => carrier.lost((&new, &new_tree), &motion, first, &shape),
    };
    let helper = |object: &Object| object.parts.iter().filter(|part| part.kind != PartKind::Normal).map(|part| part.name.clone()).collect::<Vec<_>>();
    let report = ReplaceReport {
        is_same_shape: whole_same || fitted.share >= SAME_SHAPE && is_alike && old.triangles.len() == new.triangles.len(),
        matched: fitted.share,
        is_matched,
        size_before: old.bounds.size(),
        size_after: after.size(),
        size_in_file: new.bounds.size(),
        size_rule,
        paint: replacing.paint,
        paint_kept,
        lost,
        lost_places,
        new_surface,
        parts_replaced: paired.len(),
        parts_added: added,
        parts_removed: removed,
        helpers_kept: if only.is_none() { helper(object) } else { Vec::new() },
        helpers_left_out: helper(source),
        colors_left_out: if replacing.paint == PaintFrom::Old { printing(source).len().saturating_sub(1) } else { 0 },
        settings_left_out: source.overrides.iter().filter(|(key, value)| object.overrides.get(*key) != Some(value)).map(|(key, _)| key.clone()).collect(),
        colors_placed,
    };
    Ok(Replaced { commands, report })
}

fn resting(document: &Document, id: &ObjectId, (old, new): (&Solid, &Solid), motion: &Motion, shape: &Matrix, change: &Matrix) -> Option<Command> {
    let undo = inverse(shape)?;
    let transforms = copies(document, id).filter_map(|placement| {
        let own = linear(&placement.transform);
        let resized = multiply(change, &own);
        let (seen, seen_after) = (multiply(&undo, &own), multiply(&undo, &resized));
        let before = Bounds::of(old.triangles.iter().flatten().map(|corner| turn(*corner, &seen)))?;
        let after = Bounds::of(new.triangles.iter().flatten().map(|corner| turn(motion.apply(*corner), &seen_after)))?;
        let shift = subtract(before.foot(), after.foot());
        let transform = std::array::from_fn(|index| if index < 9 { resized[index] } else { placement.transform.0[index] + shift[index - 9] });
        Some((placement.id.clone().into(), Transform(transform)))
    });
    Some(Command::SetTransforms { transforms: transforms.collect() }).filter(|command| !matches!(command, Command::SetTransforms { transforms } if transforms.is_empty()))
}

fn is_same_mesh(old: &Mesh, new: &Mesh) -> bool {
    let reach = old.vertices.iter().flatten().fold(0.0_f32, |most, value| most.max(value.abs())).max(1e-6);
    old.triangles == new.triangles
        && old.vertices.len() == new.vertices.len()
        && old.vertices.iter().flatten().zip(new.vertices.iter().flatten()).all(|(old, new)| (old - new).abs() < reach * 2e-4)
}

fn samplers(object: &Object) -> Vec<[Sampler; 5]> {
    object.parts.iter().map(|part| LAYERS.map(|own| Sampler::new(layer(&part.paint, own)))).collect()
}

type Exact = HashMap<[[i64; 3]; 3], u32>;

fn rounded(corners: [Point; 3], step: f64) -> [[i64; 3]; 3] {
    corners.map(|corner| corner.map(|value| (value / step).round() as i64))
}

fn exact_step(old: &Solid) -> f64 {
    (length(old.bounds.size()) * 2e-5).max(1e-6)
}

fn exact_triangles(old: &Solid) -> Exact {
    let step = exact_step(old);
    old.triangles.iter().enumerate().map(|(index, corners)| (rounded(*corners, step), index as u32)).collect()
}

struct Carrier<'a> {
    object: &'a Object,
    old: &'a Solid,
    tree: &'a Nearest,
    far: f64,
    is_matched: bool,
    samplers: Vec<[Sampler; 5]>,
    exact: Exact,
    is_twin: bool,
}

impl Carrier<'_> {
    fn base(&self, part: usize) -> u8 {
        self.object.parts[part].color.filter(|color| color.0 != 0).unwrap_or(self.object.color).0
    }

    fn states(&self, point: Point, normal: Option<Point>) -> Option<[u8; 5]> {
        let found = self.tree.find(point, normal, self.far)?;
        let (part, triangle) = self.old.owners[found.triangle];
        let (part, triangle) = (part as usize, triangle as usize);
        let mut states = std::array::from_fn(|index| self.samplers[part][index].color(layer(&self.object.parts[part].paint, LAYERS[index]), triangle, found.shares));
        if states[0] == 0 {
            states[0] = self.base(part);
        }
        Some(states)
    }

    fn carry(&self, mesh: &Mesh, first: Option<usize>, place: impl Fn([f32; 3]) -> Point + Sync, is_flipped: bool, base: ColorId) -> (PartPaint, BTreeSet<ColorId>, f64) {
        let surface = Surface::new(mesh);
        let count = surface.areas.len();
        let area = |face: usize| length(area_vector(surface.corners[face].map(|corner| place(surface.vertices[corner as usize]))));
        if !self.is_matched || self.object.parts.iter().all(|part| LAYERS.iter().all(|own| layer(&part.paint, *own).is_empty()) && part.color.is_none()) {
            let total = if self.is_matched { 0.0 } else { (0..count).map(area).sum() };
            return (PartPaint::default(), BTreeSet::from([base]), total);
        }
        let step = exact_step(self.old);
        let twins: Vec<Option<(usize, usize)>> = parallel(mesh.triangles.len(), |triangle| {
            let [Some(a), Some(b), Some(c)] = mesh.triangles[triangle].map(|corner| mesh.vertices.get(corner as usize).copied()) else { return None };
            let corners = [a, b, c].map(&place);
            let index = match first.map(|first| first + triangle).filter(|_| self.is_twin) {
                Some(index) => self.old.triangles.get(index).filter(|own| (0..3).all(|corner| length(subtract(own[corner], corners[corner])) < self.far * 0.05)).map(|_| index as u32)?,
                None => *self.exact.get(&rounded(corners, step))?,
            };
            let (part, triangle) = self.old.owners[index as usize];
            Some((part as usize, triangle as usize))
        });
        let look = |face: usize| -> [Option<[u8; 5]>; 4] {
            if let Some((part, triangle)) = twins[surface.owners[face] as usize] {
                let mut states = std::array::from_fn(|index| main_state(layer(&self.object.parts[part].paint, LAYERS[index]).get(triangle), &self.samplers[part][index], layer(&self.object.parts[part].paint, LAYERS[index]), triangle));
                if states[0] == 0 {
                    states[0] = self.base(part);
                }
                return [Some(states); 4];
            }
            let corners = surface.corners[face].map(|corner| place(surface.vertices[corner as usize]));
            let normal = unit(area_vector(corners)).map(|normal| if is_flipped { scale(normal, -1.0) } else { normal });
            QUARTERS.map(|shares| self.states(std::array::from_fn(|axis| (0..3).map(|corner| f64::from(shares[corner]) * corners[corner][axis]).sum()), normal))
        };
        let mut found = parallel(count, look);
        self.close_gaps(&surface, &mut found, area);
        let fresh = (0..count).filter(|face| found[*face].iter().all(Option::is_none)).map(area).sum();
        let mut used = BTreeSet::new();
        let layers = std::array::from_fn::<Paint, 5, _>(|index| {
            let plain = if index == 0 { base.0 } else { 0 };
            let shades: Vec<Shades> = found
                .iter()
                .map(|quarters| quarters.map(|states| states.map_or(0, |states| if states[index] == plain { 0 } else { states[index] })))
                .collect();
            let blank = vec![[0; 4]; count];
            let mut paint = canvas::write(&surface, &shades, &blank, &Paint::default());
            for (triangle, twin) in twins.iter().enumerate() {
                let Some((part, own)) = *twin else { continue };
                let (text, own_base) = (layer(&self.object.parts[part].paint, LAYERS[index]).get(own), self.base(part));
                if index > 0 || own_base == base.0 {
                    paint.set(triangle, text);
                } else if let Some(text) = with_base(text, own_base) {
                    paint.set(triangle, &text);
                }
            }
            paint
        });
        let [color, support, seam, fuzzy, finished] = layers;
        let shown = canvas::read(&surface, &color);
        used.extend(shown.into_iter().flatten().map(|shade| if shade == 0 { base } else { ColorId(shade) }));
        let small = color.used_texts().filter_map(|text| slicer_package::paint::states(text).ok()).flatten();
        used.extend(small.map(|state| if state == 0 { base } else { ColorId(state) }));
        (PartPaint { color, support, seam, fuzzy, finished, texture: None }, used, fresh)
    }

    fn close_gaps(&self, surface: &Surface, found: &mut [[Option<[u8; 5]>; 4]], area: impl Fn(usize) -> f64) {
        let largest = SMALL_GAP.min((0..found.len()).map(&area).sum::<f64>() * SMALL_GAP_SHARE);
        for quarters in found.iter_mut() {
            if let Some(known) = quarters.iter().flatten().next().copied() {
                quarters.iter_mut().for_each(|states| *states = states.or(Some(known)));
            }
        }
        let mut seen = vec![false; found.len()];
        for start in 0..found.len() {
            if seen[start] || found[start][0].is_some() {
                continue;
            }
            seen[start] = true;
            let (mut island, mut at, mut total) = (vec![start], 0, 0.0);
            let mut around: HashMap<[u8; 5], f32> = HashMap::new();
            while at < island.len() {
                total += area(island[at]);
                for link in surface.links(island[at]) {
                    let other = link.other as usize;
                    match found[other][0] {
                        Some(states) => *around.entry(states).or_default() += link.length,
                        None if !std::mem::replace(&mut seen[other], true) => island.push(other),
                        None => {}
                    }
                }
                at += 1;
            }
            let near = around.into_iter().max_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
            if let Some((states, _)) = near.filter(|_| total < largest) {
                let states = [states[0], 0, 0, 0, states[4]];
                island.iter().for_each(|face| found[*face] = [Some(states); 4]);
            }
        }
    }

    fn lost(&self, (new, tree): (&Solid, &Nearest), motion: &Motion, first: Option<&Placement>, shape: &Matrix) -> (f64, Vec<Lost>, usize) {
        let Some(back) = motion.undo() else { return (0.0, Vec::new(), 0) };
        let far = self.far / size_of(&motion.turn).max(1e-12);
        let step = exact_step(self.old);
        let same: std::collections::HashSet<[[i64; 3]; 3]> = new.triangles.iter().map(|corners| rounded(corners.map(|corner| motion.apply(corner)), step)).collect();
        let (mut painted, mut kept, mut lost) = (0.0, 0.0, Vec::new());
        let parts: BTreeSet<u32> = self.old.owners.iter().map(|(part, _)| *part).collect();
        for part in parts.into_iter().map(|part| &self.object.parts[part as usize]) {
            if LAYERS.iter().all(|own| layer(&part.paint, *own).is_empty()) {
                continue;
            }
            let surface = Surface::new(&part.mesh);
            let corners = |face: usize| surface.corners[face].map(|corner| turn(placed(surface.vertices[corner as usize], &part.transform), shape));
            let is_flipped = is_mirrored(&multiply(&linear(&part.transform), shape));
            let is_whole = parallel(part.mesh.triangles.len(), |triangle| {
                if self.is_twin {
                    return true;
                }
                let corners = part.mesh.triangles[triangle].map(|corner| part.mesh.vertices.get(corner as usize).map(|vertex| turn(placed(*vertex, &part.transform), shape)));
                matches!(corners, [Some(a), Some(b), Some(c)] if self.is_matched && same.contains(&rounded([a, b, c], step)))
            });
            let is_there = parallel(surface.areas.len(), |face| {
                if is_whole[surface.owners[face] as usize] {
                    return true;
                }
                let own = corners(face);
                let middle = scale(add(add(own[0], own[1]), own[2]), 1.0 / 3.0);
                let normal = unit(area_vector(own)).and_then(|normal| unit(turn(if is_flipped { scale(normal, -1.0) } else { normal }, &back.turn)));
                self.is_matched && tree.find(back.apply(middle), normal, far).is_some()
            });
            for own in LAYERS.into_iter().filter(|own| !layer(&part.paint, *own).is_empty()) {
                let kind: Vec<u8> = canvas::read(&surface, layer(&part.paint, own)).iter().map(main_shade).collect();
                let area = |face: usize| length(area_vector(corners(face)));
                let mut seen = vec![false; kind.len()];
                for start in 0..kind.len() {
                    if kind[start] == 0 || seen[start] {
                        continue;
                    }
                    if own == Layer::Color {
                        painted += area(start);
                    }
                    if is_there[start] {
                        kept += if own == Layer::Color { area(start) } else { 0.0 };
                        continue;
                    }
                    seen[start] = true;
                    let (mut island, mut at, mut total, mut sum) = (vec![start], 0, 0.0, [0.0; 3]);
                    while at < island.len() {
                        let face = island[at];
                        let size = area(face);
                        total += size;
                        if own == Layer::Color && at > 0 {
                            painted += size;
                        }
                        let own = corners(face);
                        sum = add(sum, scale(add(add(own[0], own[1]), own[2]), size / 3.0));
                        for link in surface.links(face) {
                            let other = link.other as usize;
                            if !seen[other] && kind[other] == kind[start] && !is_there[other] {
                                seen[other] = true;
                                island.push(other);
                            }
                        }
                        at += 1;
                    }
                    if total >= LEAST_LOST {
                        let by = first.map_or([0.0; 3], |first| std::array::from_fn(|axis| first.transform.0[9 + axis]));
                        lost.push(Lost { layer: own, color: ColorId(kind[start]), area: total, center: add(scale(sum, 1.0 / total), by) });
                    }
                }
            }
        }
        lost.sort_by(|a, b| b.area.total_cmp(&a.area));
        let count = lost.len();
        lost.truncate(MOST_LOST);
        (if painted > 0.0 { kept / painted } else { 1.0 }, lost, count)
    }
}

fn with_base(text: &str, base: u8) -> Option<String> {
    use slicer_package::paint::{Node, Tree, decode, encode};
    let filled = |node: &Node| if *node == Node::Leaf(0) { Node::Leaf(base) } else { *node };
    let nodes = decode(text).ok().filter(|_| !text.is_empty())?.nodes().iter().map(filled).collect();
    Some(encode(&Tree::from_nodes(nodes).ok()?))
}

fn main_state(text: &str, sampler: &Sampler, paint: &Paint, triangle: usize) -> u8 {
    if text.is_empty() { 0 } else { sampler.color(paint, triangle, [1.0 / 3.0; 3]) }
}

struct NewColors {
    commands: Vec<Command>,
    into: BTreeMap<ColorId, ColorId>,
}

impl NewColors {
    fn new(document: &Document, object: &Object, other: &Document, source: &Object, their_place: Option<&Placement>, from: PaintFrom) -> Result<Self, ReplaceProblem> {
        let mut result = Self { commands: Vec::new(), into: BTreeMap::new() };
        if from == PaintFrom::Old {
            return Ok(result);
        }
        let place = their_place.ok_or(ReplaceProblem::NotOnAPlate)?;
        let their_plate = other.plates.iter().find(|plate| plate.placements.iter().any(|own| own.id == place.id)).ok_or(ReplaceProblem::NotOnAPlate)?;
        let highest = copies(document, &object.id).flat_map(|placement| placement.color_map.keys()).chain(&printing(object)).map(|color| color.0).max().unwrap_or(0);
        for (next, color) in printing(source).into_iter().enumerate() {
            let new = u8::try_from(usize::from(highest) + next + 1).ok().filter(|new| *new <= 96).ok_or(ReplaceProblem::TooManyColors)?;
            result.into.insert(color, ColorId(new));
        }
        for plate in document.plates.iter().filter(|plate| plate.placements.iter().any(|placement| placement.object == object.id)) {
            let mut settings = plate.settings.clone();
            let before = settings.palette.len();
            let placed = plate.placements.iter().find(|placement| placement.object == object.id);
            let own_filament = placed.and_then(|placement| own_filament(&settings.palette, &placement.color_map, object.color));
            let own_material = own_filament.as_ref().and_then(|own| material(&document.profiles, own));
            let mut map = BTreeMap::new();
            for (theirs, ours) in &result.into {
                let slot = place.color_map.get(theirs).and_then(|slot| their_plate.settings.palette.get(usize::from(slot.0)));
                let Some(slot) = slot else { return Err(ReplaceProblem::NotOnAPlate) };
                let known = settings.palette.iter().position(|own| own.color == slot.color && material(&document.profiles, &own.filament) == own_material);
                let at = known.unwrap_or_else(|| {
                    let like = own_filament.clone().unwrap_or_else(|| slot.filament.clone());
                    settings.palette.push(slicer_model::PaletteSlot { color: slot.color, name: slot.name.clone(), feeder_place: None, filament: like });
                    settings.palette.len() - 1
                });
                map.insert(*ours, SlotIndex(u8::try_from(at).map_err(|_| ReplaceProblem::TooManyColors)?));
            }
            for slot in &settings.palette[before..] {
                result.commands.push(Command::AddColor { plate: plate.id.clone().into(), slot: slot.clone() });
            }
            if settings.palette.len() > before {
                settings.purge.volumes = crate::join::widened(std::mem::take(&mut settings.purge.volumes), before, settings.palette.len());
                fill_blank_purge(&mut settings, &document.profiles);
                let change = PurgeChange { volumes: Some(settings.purge.volumes.clone()), ..PurgeChange::default() };
                result.commands.push(Command::SetPurge { plate: plate.id.clone().into(), change });
            }
            for placement in plate.placements.iter().filter(|placement| placement.object == object.id) {
                result.commands.push(Command::SetColorMap { piece: placement.id.clone().into(), colors: map.clone() });
            }
        }
        let kept: Vec<&Placement> = document.unplaced.iter().filter(|placement| placement.object == object.id).collect();
        if !kept.is_empty() {
            let mut shelf = document.shelf.clone();
            let own_filament = own_filament(&shelf, &kept[0].color_map, object.color);
            let own_material = own_filament.as_ref().and_then(|own| material(&document.profiles, own));
            let mut map = BTreeMap::new();
            for (theirs, ours) in &result.into {
                let slot = place.color_map.get(theirs).and_then(|slot| their_plate.settings.palette.get(usize::from(slot.0))).ok_or(ReplaceProblem::NotOnAPlate)?;
                let at = shelf.iter().position(|own| own.color == slot.color && material(&document.profiles, &own.filament) == own_material).unwrap_or_else(|| {
                    let like = own_filament.clone().unwrap_or_else(|| slot.filament.clone());
                    shelf.push(slicer_model::PaletteSlot { color: slot.color, name: slot.name.clone(), feeder_place: None, filament: like });
                    shelf.len() - 1
                });
                map.insert(*ours, SlotIndex(u8::try_from(at).map_err(|_| ReplaceProblem::TooManyColors)?));
            }
            result.commands.push(Command::SetShelf { shelf });
            result.commands.extend(kept.into_iter().map(|placement| Command::SetColorMap { piece: placement.id.clone().into(), colors: map.clone() }));
        }
        Ok(result)
    }

    fn painted(&self, part: &Part, source: &Object, is_flipped: bool) -> (PartPaint, BTreeSet<ColorId>, f64) {
        let own = part.color.filter(|color| color.0 != 0).unwrap_or(source.color);
        let surface = Surface::new(&part.mesh);
        let raw = canvas::read(&surface, &part.paint.color);
        let state = |shade: u8| self.into.get(&if shade == 0 { own } else { ColorId(shade) }).map_or(0, |color| color.0);
        let mut color = Paint::default();
        let plain = canvas::tree(0, |_| state(0));
        let sampler = Sampler::new(&part.paint.color);
        for triangle in 0..part.mesh.triangles.len() {
            let text = part.paint.color.get(triangle);
            if text.is_empty() {
                color.set(triangle, &plain);
                continue;
            }
            let depth = if text.len() <= 3 { 0 } else { (text.len() as f64).log(4.0).ceil().clamp(1.0, 6.0) as u8 + 1 };
            let turned = |[a, b, c]: [f32; 3]| if is_flipped { [a, c, b] } else { [a, b, c] };
            color.set(triangle, &canvas::tree(depth, |shares| state(sampler.color(&part.paint.color, triangle, turned(shares)))));
        }
        let used = raw.into_iter().flatten().map(|shade| ColorId(state(shade))).collect();
        (PartPaint { color, support: part.paint.support.clone(), seam: part.paint.seam.clone(), fuzzy: part.paint.fuzzy.clone(), finished: Paint::default(), texture: part.paint.texture.clone().filter(|_| !is_flipped) }, used, 0.0)
    }
}

pub fn open_with_picture(path: &Path, name: &str, picture: &Path, options: &Options) -> Result<Imported, ImportError> {
    let new = slicer_package::door::read(picture).map_err(|_| ImportError::Unreadable)?;
    crate::picture::picture(&new).ok_or(ImportError::NotThisKind)?;
    let kind = Kind::of(path).filter(|kind| *kind == Kind::Obj).ok_or(ImportError::NotThisKind)?;
    let bytes = slicer_package::door::read(path).map_err(|_| ImportError::Unreadable)?;
    let read = crate::beside(path);
    if !crate::obj::picture_names(&bytes, &read).iter().any(|known| known == name) {
        return Err(ImportError::NotThisKind);
    }
    let files = |wanted: &str| if wanted == name { Some(new.clone()) } else { read(wanted) };
    let title: PathBuf = path.file_stem().unwrap_or_default().into();
    crate::build::from_bytes(&title.to_string_lossy(), kind, &bytes, &files, options)
}
