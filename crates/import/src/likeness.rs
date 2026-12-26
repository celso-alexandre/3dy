use crate::palette::{GROUPS, Lab, apart, from_lab, group, lab, nearest};
use crate::photo::Photo;
use crate::raw::{Raw, Rgb};
use crate::vector::{Point, area_vector, length, unit};

const GRID: usize = 320;
const COARSE_GRID: usize = 110;
const COARSE: usize = 9;
const POINTS: usize = 600_000;
const DEEP: f64 = 0.02;
const RIM: usize = 3;
const CLEAR: u8 = 128;
const GROUND: f64 = 7.0;
const LEAST_GROUND: f64 = 1.2;
const STEP: f64 = 2.5;
const LEAST_ALIKE: f64 = 0.88;
const LEAST_PAIRS: usize = 40;
const STANDS: f64 = 0.86;
const LEAST_TIPPED: f64 = 20.0;
const BETTER: f64 = 0.08;
const LEAST_STRAIGHT: f64 = 0.75;
const LIT: f64 = 0.6;
const BITS: usize = 6;

struct Shape {
    grid: usize,
    tall: f64,
    cells: Vec<bool>,
}

impl Shape {
    fn shrunk(&self, by: usize) -> Self {
        let mut cells = self.cells.clone();
        for _ in 0..by {
            let before = cells.clone();
            for row in 0..self.grid {
                for column in 0..self.grid {
                    let is_inside = row > 0 && column > 0 && row + 1 < self.grid && column + 1 < self.grid;
                    let at = row * self.grid + column;
                    cells[at] = is_inside && before[at] && before[at - 1] && before[at + 1] && before[at - self.grid] && before[at + self.grid];
                }
            }
        }
        Self { grid: self.grid, tall: self.tall, cells }
    }

    fn alike(&self, other: &Self) -> f64 {
        let count = |test: fn(bool, bool) -> bool| self.cells.iter().zip(&other.cells).filter(|(a, b)| test(**a, **b)).count() as f64;
        let tall = (self.tall / other.tall.max(1e-9)).max(1e-9);
        tall.min(1.0 / tall) * count(|a, b| a && b) / count(|a, b| a || b).max(1.0)
    }
}

struct Subject {
    shape: Shape,
    colors: Vec<Lab>,
}

fn is_subject(photo: &Photo) -> Vec<bool> {
    if photo.pixels.iter().any(|pixel| pixel[3] < CLEAR) {
        return photo.pixels.iter().map(|pixel| pixel[3] >= CLEAR).collect();
    }
    let (width, height) = (photo.width, photo.height);
    let colors: Vec<Lab> = photo.pixels.iter().map(|[red, green, blue, _]| lab([*red, *green, *blue])).collect();
    let mut is_ground = vec![false; colors.len()];
    let rim = (0..width).flat_map(|x| [x, (height - 1) * width + x]).chain((0..height).flat_map(|y| [y * width, y * width + width - 1]));
    let mut open: Vec<(usize, Lab)> = Vec::new();
    let mut axes: [Vec<f64>; 3] = Default::default();
    let rim: Vec<usize> = rim.collect();
    rim.iter().for_each(|at| (0..3).for_each(|axis| axes[axis].push(colors[*at][axis])));
    let usual: Lab = axes.map(|mut values| middle(&mut values, 0.5));
    let mut away: Vec<f64> = rim.iter().map(|at| apart(colors[*at], usual).sqrt()).collect();
    let ground = (3.0 * middle(&mut away, 0.8)).clamp(LEAST_GROUND, GROUND);
    let step = STEP.min(ground);
    for at in rim {
        if !is_ground[at] && apart(colors[at], usual) < ground * ground {
            is_ground[at] = true;
            open.push((at, colors[at]));
        }
    }
    while let Some((at, from)) = open.pop() {
        let (x, y) = (at % width, at / width);
        let near = [(x > 0).then(|| at - 1), (x + 1 < width).then(|| at + 1), (y > 0).then(|| at - width), (y + 1 < height).then(|| at + width)];
        for next in near.into_iter().flatten() {
            let is_alike = apart(colors[next], usual) < ground * ground && apart(colors[next], from) < step * step;
            if !is_ground[next] && is_alike {
                is_ground[next] = true;
                open.push((next, colors[next]));
            }
        }
    }
    is_ground.into_iter().map(|is_ground| !is_ground).collect()
}

fn middle(values: &mut [f64], share: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let at = ((values.len() - 1) as f64 * share) as usize;
    *values.select_nth_unstable_by(at, f64::total_cmp).1
}

fn subject(photo: &Photo, grid: usize) -> Option<Subject> {
    let is_subject = is_subject(photo);
    let (width, height) = (photo.width, photo.height);
    let least = (width.max(height) / 200).max(1);
    let is_used = |count: usize| count > least;
    let columns: Vec<usize> = (0..width).filter(|x| is_used((0..height).filter(|y| is_subject[y * width + x]).count())).collect();
    let rows: Vec<usize> = (0..height).filter(|y| is_used((0..width).filter(|x| is_subject[y * width + x]).count())).collect();
    let ([left, right], [top, bottom]) = ([*columns.first()?, *columns.last()? + 1], [*rows.first()?, *rows.last()? + 1]);
    if right - left < 24 || bottom - top < 24 {
        return None;
    }
    let place = |cell: usize, from: usize, to: usize| from + ((cell as f64 + 0.5) / grid as f64 * (to - from) as f64) as usize;
    let cells = (0..grid).flat_map(|row| (0..grid).map(move |column| (row, column)));
    let at: Vec<usize> = cells.map(|(row, column)| place(row, top, bottom) * width + place(column, left, right)).collect();
    let colors = at.iter().map(|at| lab([photo.pixels[*at][0], photo.pixels[*at][1], photo.pixels[*at][2]])).collect();
    Some(Subject { shape: Shape { grid, tall: (bottom - top) as f64 / (right - left) as f64, cells: at.iter().map(|at| is_subject[*at]).collect() }, colors })
}

#[derive(Clone, Copy, Debug)]
struct Dot {
    point: Point,
    normal: Point,
    color: Lab,
}

#[derive(Clone, Copy, Debug)]
struct View {
    around: f64,
    above: f64,
    near: f64,
}

struct Spot {
    cell: usize,
    depth: f64,
    dot: usize,
}

fn dots(raw: &Raw) -> Option<Vec<Dot>> {
    let [low, high] = raw.bounds()?;
    let center: Point = std::array::from_fn(|axis| (low[axis] + high[axis]) / 2.0);
    let size = (0..3).map(|axis| high[axis] - low[axis]).fold(1e-9, f64::max);
    let areas: Vec<f64> = (0..raw.triangles.len()).map(|triangle| length(area_vector(raw.corners(triangle)))).collect();
    let step = areas.iter().sum::<f64>() / POINTS as f64;
    let mut dots = Vec::with_capacity(POINTS + 1);
    let mut waiting = 0.0;
    for (triangle, area) in areas.iter().enumerate() {
        waiting += area;
        if waiting < step || step <= 0.0 {
            continue;
        }
        let corners = raw.corners(triangle);
        let normal = unit(area_vector(corners)).unwrap_or([0.0; 3]);
        while waiting >= step {
            waiting -= step;
            let [a, b] = [0.754_877_666, 0.569_840_291].map(|part: f64| (part * (dots.len() + 1) as f64).fract());
            let shares = if a + b > 1.0 { [1.0 - a, 1.0 - b, a + b - 1.0] } else { [a, b, 1.0 - a - b] };
            let point = std::array::from_fn(|axis| ((0..3).map(|corner| corners[corner][axis] * shares[corner]).sum::<f64>() - center[axis]) / size);
            dots.push(Dot { point, normal, color: lab(raw.color(triangle, shares.map(|share| share as f32))) });
        }
    }
    Some(dots)
}

fn seen(dots: &[Dot], every: usize, view: View, grid: usize) -> (Vec<Spot>, Shape) {
    let (across, up) = (view.around.to_radians().sin_cos(), view.above.to_radians().sin_cos());
    let turned = |[x, y, z]: Point| {
        let (x, y) = (x * across.1 + y * across.0, y * across.1 - x * across.0);
        [x, y * up.1 - z * up.0, z * up.1 + y * up.0]
    };
    let placed: Vec<(usize, [f64; 2], f64, bool)> = (0..dots.len()).step_by(every).map(|index| {
        let ([x, y, z], normal) = (turned(dots[index].point), turned(dots[index].normal));
        let shrink = 1.0 / (1.0 + y * view.near);
        let toward = normal[1] + view.near * (normal[0] * x + normal[1] * y + normal[2] * z);
        (index, [x * shrink, -z * shrink], y, toward < 0.0)
    }).collect();
    let (mut low, mut high) = ([f64::MAX; 2], [f64::MIN; 2]);
    for (_, at, ..) in &placed {
        (0..2).for_each(|axis| (low[axis], high[axis]) = (low[axis].min(at[axis]), high[axis].max(at[axis])));
    }
    let cell = |at: [f64; 2], axis: usize| (((at[axis] - low[axis]) / (high[axis] - low[axis]).max(1e-9) * grid as f64) as usize).min(grid - 1);
    let mut depths = vec![f64::INFINITY; grid * grid];
    let mut spots = Vec::with_capacity(placed.len() / 2);
    for (dot, at, depth, faces_us) in placed {
        let cell = cell(at, 1) * grid + cell(at, 0);
        depths[cell] = depths[cell].min(depth);
        if faces_us {
            spots.push(Spot { cell, depth, dot });
        }
    }
    spots.retain(|spot| spot.depth <= depths[spot.cell] + DEEP);
    (spots, Shape { grid, tall: (high[1] - low[1]) / (high[0] - low[0]).max(1e-9), cells: depths.iter().map(|depth| depth.is_finite()).collect() })
}

struct Match {
    score: f64,
    alike: f64,
}

fn compare(dots: &[Dot], kinds: &[u8], count: usize, view: View, subject: &Subject) -> Match {
    let (spots, shape) = seen(dots, COARSE, view, subject.shape.grid);
    let alike = shape.alike(&subject.shape);
    let mut sums = vec![([0.0; 3], 0.0, 0.0); count];
    for spot in spots.iter().filter(|spot| subject.shape.cells[spot.cell]) {
        let (color, sum) = (subject.colors[spot.cell], &mut sums[usize::from(kinds[spot.dot])]);
        (0..3).for_each(|axis| sum.0[axis] += color[axis]);
        sum.1 += color.iter().map(|value| value * value).sum::<f64>();
        sum.2 += 1.0;
    }
    let share = |sum: &([f64; 3], f64, f64)| (sum.2 / spots.len().max(1) as f64).sqrt();
    let whole: f64 = sums.iter().map(share).sum();
    let mixed = sums.iter().filter(|sum| sum.2 > 0.0).map(|sum| {
        let spread = (sum.1 - sum.0.iter().map(|value| value * value).sum::<f64>() / sum.2) / sum.2;
        share(sum) * spread.max(0.0).sqrt()
    });
    Match { score: 100.0 * alike - mixed.sum::<f64>() / whole.max(1e-9), alike }
}

fn view_of(dots: &[Dot], kinds: &[u8], count: usize, photo: &Photo) -> Option<View> {
    let subject = subject(photo, COARSE_GRID)?;
    let mut views = Vec::new();
    for around in (-5..=5).map(|step| f64::from(step) * 9.0) {
        for above in (-1..=5).map(|step| f64::from(step) * 9.0) {
            views.extend([0.0, 0.35].map(|near| View { around, above, near }));
        }
    }
    let threads = std::thread::available_parallelism().map_or(2, usize::from).clamp(1, 8);
    let best = |views: &[View]| {
        let found = std::thread::scope(|scope| {
            let work: Vec<_> = views.chunks(views.len().div_ceil(threads).max(1)).map(|views| scope.spawn(|| views.iter().map(|view| (*view, compare(dots, kinds, count, *view, &subject))).collect::<Vec<_>>())).collect();
            work.into_iter().flat_map(|work| work.join().unwrap_or_default()).collect::<Vec<_>>()
        });
        found.into_iter().max_by(|a, b| a.1.score.total_cmp(&b.1.score))
    };
    let mut found = best(&views)?;
    for step in [4.0, 2.0, 1.0] {
        let View { around, above, near } = found.0;
        let steps = [-step, 0.0, step];
        let nears = [-0.04 * step, 0.0, 0.04 * step].map(|more| (near + more).clamp(0.0, 0.8));
        let views: Vec<View> = steps.iter().flat_map(|a| steps.iter().flat_map(move |b| nears.map(|near| View { around: around + a, above: above + b, near }))).collect();
        found = best(&views)?;
    }
    (found.1.alike >= LEAST_ALIKE).then_some(found.0)
}

fn tipped(point: Point, forward: f64, aside: f64) -> Point {
    let ((sine, cosine), [x, y, z]) = (forward.to_radians().sin_cos(), point);
    let (y, z) = (cosine * y - sine * z, sine * y + cosine * z);
    let (sine, cosine) = aside.to_radians().sin_cos();
    [cosine * x + sine * z, y, cosine * z - sine * x]
}

pub fn straighten(raw: &mut Raw, photo: &Photo) -> Option<[f64; 2]> {
    let subject = subject(photo, COARSE_GRID)?;
    let dots: Vec<Dot> = dots(raw)?.into_iter().step_by(COARSE).collect();
    let views: Vec<View> = [-20.0, 0.0, 20.0].into_iter().flat_map(|around| [0.0, 14.0, 28.0].map(|above| View { around, above, near: 0.2 })).collect();
    let alike = |[forward, aside]: [f64; 2]| {
        let turned: Vec<Dot> = dots.iter().map(|dot| Dot { point: tipped(dot.point, forward, aside), normal: tipped(dot.normal, forward, aside), ..*dot }).collect();
        views.iter().map(|view| seen(&turned, 1, *view, subject.shape.grid).1.alike(&subject.shape)).fold(0.0, f64::max)
    };
    let best = |angles: Vec<[f64; 2]>| {
        let found = crate::nearest::parallel_few(angles.len(), |at| (angles[at], alike(angles[at])));
        found.into_iter().max_by(|a, b| a.1.total_cmp(&b.1))
    };
    let standing = alike([0.0; 2]);
    if standing >= STANDS {
        return None;
    }
    let steps = |by: f64, count: i32| (-count..=count).map(move |step| f64::from(step) * by);
    let (mut angles, _) = best(steps(15.0, 6).flat_map(|forward| steps(15.0, 2).map(move |aside| [forward, aside])).collect())?;
    let around = angles;
    let (finer, found) = best(steps(5.0, 2).flat_map(|forward| steps(5.0, 2).map(move |aside| [around[0] + forward, around[1] + aside])).collect())?;
    angles = finer;
    if angles[0].abs().max(angles[1].abs()) < LEAST_TIPPED || found < standing + BETTER || found < LEAST_STRAIGHT {
        return None;
    }
    raw.points.iter_mut().for_each(|point| *point = tipped(*point, angles[0], angles[1]));
    Some(angles)
}

pub fn match_photo(raw: &mut Raw, photo: &Photo) -> bool {
    let Some(dots) = dots(raw).filter(|dots| !dots.is_empty()) else { return false };
    let samples: Vec<(Lab, f64)> = dots.iter().step_by(4).map(|dot| (dot.color, 1.0)).collect();
    let groups: Vec<Lab> = group(&samples, GROUPS).0.into_iter().map(|(color, _)| color).collect();
    let kinds: Vec<u8> = dots.iter().map(|dot| nearest(dot.color, &groups) as u8).collect();
    let Some(view) = view_of(&dots, &kinds, groups.len(), photo) else { return false };
    let Some(subject) = subject(photo, GRID) else { return false };
    let (spots, model) = seen(&dots, 1, view, GRID);
    let (ours, theirs) = (model.shrunk(RIM), subject.shape.shrunk(RIM));
    let spots: Vec<&Spot> = spots.iter().filter(|spot| ours.cells[spot.cell] && theirs.cells[spot.cell]).collect();
    if spots.len() < LEAST_PAIRS {
        return false;
    }
    let mut pairs: Vec<[Vec<f64>; 3]> = vec![Default::default(); groups.len()];
    for spot in &spots {
        let color = subject.colors[spot.cell];
        let own = &mut pairs[usize::from(kinds[spot.dot])];
        (0..3).for_each(|axis| own[axis].push(color[axis]));
    }
    let shifts: Vec<(Lab, Lab)> = groups.iter().zip(&mut pairs).filter(|(_, pairs)| pairs[0].len() >= LEAST_PAIRS).map(|(group, pairs)| {
        let real: Lab = [middle(&mut pairs[0], LIT), middle(&mut pairs[1], 0.5), middle(&mut pairs[2], 0.5)];
        (*group, std::array::from_fn(|axis| real[axis] - group[axis]))
    }).collect();
    if shifts.is_empty() {
        return false;
    }
    let shifted = |color: Rgb| -> [i16; 3] {
        let own = lab(color);
        let (mut sum, mut whole) = ([0.0; 3], 0.0);
        for (group, shift) in &shifts {
            let weight = (apart(own, *group) + 1.0).powi(-2);
            (0..3).for_each(|axis| sum[axis] += shift[axis] * weight);
            whole += weight;
        }
        let new = from_lab(std::array::from_fn(|axis| own[axis] + sum[axis] / whole));
        std::array::from_fn(|channel| i16::from(new[channel]) - i16::from(color[channel]))
    };
    let (side, wide) = (1 << BITS, 8 - BITS);
    let table: Vec<[i16; 3]> = (0..side * side * side)
        .map(|key| shifted([key >> (2 * BITS), key >> BITS & (side - 1), key & (side - 1)].map(|value| (value << wide | value >> (2 * BITS - 8)) as u8)))
        .collect();
    let corrected = |color: &mut Rgb| {
        let shift = table[color.iter().fold(0, |key, value| key << BITS | usize::from(*value) >> wide)];
        *color = std::array::from_fn(|channel| (i16::from(color[channel]) + shift[channel]).clamp(0, 255) as u8);
    };
    raw.pictures.iter_mut().flat_map(|picture| &mut picture.pixels).for_each(corrected);
    raw.colors.iter_mut().flatten().for_each(corrected);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const SKIN: Rgb = [150, 110, 85];
    const EYE: Rgb = [240, 238, 235];
    const COAT: Rgb = [70, 130, 200];

    fn dimmed(color: Rgb) -> Rgb {
        color.map(|value| (f64::from(value) / 255.0).powf(2.2).mul_add(255.0, 0.0) as u8)
    }

    fn figure(paint: fn(Rgb) -> Rgb) -> Raw {
        const AROUND: usize = 96;
        const UP: usize = 64;
        let mut raw = Raw::default();
        let point = |column: usize, row: usize| -> Point {
            let (turn, height) = (column as f64 / AROUND as f64 * std::f64::consts::TAU, row as f64 / UP as f64);
            let wide = if height < 0.55 { 0.42 - 0.2 * height } else { 0.12 + 0.3 * (1.0 - ((height - 0.78) / 0.23).powi(2)).max(0.0).sqrt() };
            [wide * turn.cos() * 1.2, wide * turn.sin(), height * 1.6]
        };
        for row in 0..UP {
            for column in 0..AROUND {
                let corners = [point(column, row), point(column + 1, row), point(column + 1, row + 1), point(column, row + 1)];
                let middle = corners[0];
                let is_eye = middle[1] < 0.0 && (middle[0].abs() - 0.16).abs() < 0.08 && (middle[2] - 1.28).abs() < 0.1;
                let color = paint(if is_eye { EYE } else if middle[2] > 0.88 { SKIN } else { COAT });
                let start = raw.points.len() as u32;
                raw.points.extend(corners);
                raw.triangles.extend([[start, start + 1, start + 2], [start, start + 2, start + 3]]);
                raw.colors.extend([[color; 3]; 2]);
            }
        }
        raw
    }

    fn photo_of(raw: &Raw, view: View) -> Photo {
        const SIDE: usize = 200;
        let dots = dots(raw).expect("dots");
        let (spots, shape) = seen(&dots, 1, view, SIDE);
        let tall = (SIDE as f64 * shape.tall) as usize;
        let mut cells = vec![[200, 203, 206, 255]; SIDE * SIDE];
        spots.iter().for_each(|spot| {
            let [red, green, blue] = from_lab(dots[spot.dot].color);
            cells[spot.cell] = [red, green, blue, 255];
        });
        let (width, height) = (SIDE + 40, tall + 40);
        let pixels = (0..width * height).map(|at| {
            let (x, y) = (at % width, at / width);
            if (20..20 + SIDE).contains(&x) && (20..20 + tall).contains(&y) { cells[(y - 20) * SIDE / tall * SIDE + x - 20] } else { [200, 203, 206, 255] }
        });
        Photo { width, height, pixels: pixels.collect() }
    }

    fn has(raw: &Raw, wanted: Rgb) -> bool {
        raw.colors.iter().any(|corners| (0..3).all(|channel| corners[0][channel].abs_diff(wanted[channel]) < 22))
    }

    #[test]
    fn dark_colors_come_back_from_a_photo_taken_from_the_side() {
        let photo = photo_of(&figure(|color| color), View { around: 17.0, above: 11.0, near: 0.2 });
        let mut raw = figure(dimmed);
        assert!(!has(&raw, SKIN) && !has(&raw, COAT));
        assert!(match_photo(&mut raw, &photo));
        assert!([SKIN, COAT, EYE].into_iter().all(|color| has(&raw, color)));
    }

    #[test]
    fn a_white_beard_is_told_from_a_white_wall() {
        const SIDE: usize = 80;
        let inside = |at: usize| (20..60).contains(&(at % SIDE)) && (20..60).contains(&(at / SIDE));
        let wall = |at: usize| 255 - (at % 2) as u8;
        let pixels = (0..SIDE * SIDE).map(|at| if inside(at) { [242, 238, 235, 255] } else { [wall(at), 255, 255, 255] }).collect();
        let found = is_subject(&Photo { width: SIDE, height: SIDE, pixels });
        assert!((0..SIDE * SIDE).all(|at| found[at] == inside(at)));
    }

    #[test]
    fn a_figure_that_lies_down_is_put_on_its_feet_and_a_standing_one_stays() {
        let photo = photo_of(&figure(|color| color), View { around: 10.0, above: 8.0, near: 0.2 });
        let mut raw = figure(|color| color);
        assert_eq!(straighten(&mut raw, &photo), None);
        raw.points.iter_mut().for_each(|point| *point = tipped(*point, -75.0, 0.0));
        let [forward, aside] = straighten(&mut raw, &photo).expect("it was lying");
        assert!((forward - 75.0).abs() <= 10.0 && aside.abs() <= 10.0, "{forward} {aside}");
    }

    #[test]
    fn a_photo_of_something_else_changes_nothing() {
        let mut raw = figure(dimmed);
        let before = raw.colors.clone();
        let inside = |x: usize, y: usize| (40..360).contains(&x) && (60..100).contains(&y);
        let pixels = (0..400 * 160).map(|at| if inside(at % 400, at / 400) { [250, 20, 20, 255] } else { [200, 203, 206, 255] }).collect();
        assert!(!match_photo(&mut raw, &Photo { width: 400, height: 160, pixels }));
        assert!(!match_photo(&mut raw, &Photo { width: 30, height: 30, pixels: vec![[9, 9, 9, 255]; 900] }));
        assert_eq!(raw.colors, before);
    }
}
