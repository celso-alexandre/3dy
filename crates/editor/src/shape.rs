use slicer_model::{Object, PartKind, Transform};

type Linear = [f64; 9];
type Turn = (f64, f64);

const TOLERANCE: f64 = 1e-4;

pub(crate) fn linear(transform: &Transform) -> Linear {
    std::array::from_fn(|index| transform.0[index])
}

pub(crate) fn with_linear(transform: &Transform, linear: &Linear) -> Transform {
    Transform(std::array::from_fn(|index| linear.get(index).copied().unwrap_or(transform.0[index])))
}

pub(crate) fn multiply(first: &Linear, second: &Linear) -> Linear {
    std::array::from_fn(|index| {
        let (row, column) = (index / 3, index % 3);
        (0..3).map(|middle| first[row * 3 + middle] * second[middle * 3 + column]).sum()
    })
}

fn inverse(linear: &Linear) -> Option<Linear> {
    let [a, b, c, d, e, f, g, h, i] = *linear;
    let determinant = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    let adjugate = [
        e * i - f * h,
        c * h - b * i,
        b * f - c * e,
        f * g - d * i,
        a * i - c * g,
        c * d - a * f,
        d * h - e * g,
        b * g - a * h,
        a * e - b * d,
    ];
    let result = adjugate.map(|value| value / determinant);
    result.iter().all(|value| value.is_finite()).then_some(result)
}

pub fn shape_change(from: &Transform, to: &Transform) -> Option<[f64; 9]> {
    Some(multiply(&linear(to), &inverse(&linear(from))?))
}

fn nearest_turn(from: &Linear, to: &Linear) -> Turn {
    let rows = || (0..3).map(|row| row * 3);
    let cosine: f64 = rows().map(|row| from[row] * to[row] + from[row + 1] * to[row + 1]).sum();
    let sine: f64 = rows().map(|row| from[row] * to[row + 1] - from[row + 1] * to[row]).sum();
    let length = cosine.hypot(sine);
    if length.is_normal() { (cosine / length, sine / length) } else { (1.0, 0.0) }
}

fn turned(linear: &Linear, (cosine, sine): Turn) -> Linear {
    std::array::from_fn(|index| {
        let row = index / 3 * 3;
        let (x, y) = (linear[row], linear[row + 1]);
        match index % 3 {
            0 => x * cosine - y * sine,
            1 => x * sine + y * cosine,
            _ => linear[index],
        }
    })
}

pub(crate) fn nearest(shape: &Linear, wanted: &Linear) -> Linear {
    turned(shape, nearest_turn(shape, wanted))
}

pub(crate) fn same_shape(first: &Linear, second: &Linear) -> bool {
    let size = first.iter().chain(second).fold(0.0_f64, |size, value| size.max(value.abs()));
    let candidate = nearest(first, second);
    candidate.iter().zip(second).all(|(first, second)| (first - second).abs() <= TOLERANCE * size)
}

pub fn share_shape(first: &Transform, second: &Transform) -> bool {
    same_shape(&linear(first), &linear(second))
}

pub(crate) struct Resting<'a> {
    object: &'a Object,
    center: [f64; 3],
    lowest: Vec<([u64; 3], f64)>,
}

impl<'a> Resting<'a> {
    pub fn new(object: &'a Object) -> Self {
        let mut low = [f64::INFINITY; 3];
        let mut high = [f64::NEG_INFINITY; 3];
        for part in solid_parts(object) {
            for vertex in &part.mesh.vertices {
                let point = place(&part.transform, vertex);
                for axis in 0..3 {
                    low[axis] = low[axis].min(point[axis]);
                    high[axis] = high[axis].max(point[axis]);
                }
            }
        }
        let center = std::array::from_fn(|axis| finite((low[axis] + high[axis]) / 2.0));
        Self { object, center, lowest: Vec::new() }
    }

    fn lowest(&mut self, linear: &Linear) -> f64 {
        let up = [linear[2], linear[5], linear[8]];
        let key = up.map(f64::to_bits);
        if let Some((_, lowest)) = self.lowest.iter().find(|(known, _)| *known == key) {
            return *lowest;
        }
        let mut lowest = f64::INFINITY;
        for part in solid_parts(self.object) {
            let matrix = &part.transform.0;
            let row = |row: usize| (0..3).map(|axis| matrix[row * 3 + axis] * up[axis]).sum::<f64>();
            let (x, y, z, offset) = (row(0), row(1), row(2), row(3));
            for vertex in &part.mesh.vertices {
                let [a, b, c] = vertex.map(f64::from);
                lowest = lowest.min(a * x + b * y + c * z + offset);
            }
        }
        let lowest = finite(lowest);
        self.lowest.push((key, lowest));
        lowest
    }

    pub fn reshaped(&mut self, transform: &Transform, new: &Linear) -> Transform {
        let old = linear(transform);
        let center = self.center;
        let along = |linear: &Linear, axis: usize| (0..3).map(|row| center[row] * linear[row * 3 + axis]).sum::<f64>();
        let mut result = with_linear(transform, new);
        result.0[9] += along(&old, 0) - along(new, 0);
        result.0[10] += along(&old, 1) - along(new, 1);
        result.0[11] += self.lowest(&old) - self.lowest(new);
        result
    }
}

fn finite(value: f64) -> f64 {
    if value.is_finite() { value } else { 0.0 }
}

fn solid_parts(object: &Object) -> impl Iterator<Item = &slicer_model::Part> {
    let any = object.parts.iter().any(|part| part.kind == PartKind::Normal);
    object.parts.iter().filter(move |part| !any || part.kind == PartKind::Normal)
}

fn place(transform: &Transform, vertex: &[f32; 3]) -> [f64; 3] {
    let matrix = &transform.0;
    let [x, y, z] = vertex.map(f64::from);
    std::array::from_fn(|axis| x * matrix[axis] + y * matrix[3 + axis] + z * matrix[6 + axis] + matrix[9 + axis])
}
