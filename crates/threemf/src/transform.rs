use slicer_model::{Mesh, Transform};

pub fn parse(text: &str) -> Option<Transform> {
    let mut numbers = [0.0f64; 12];
    let mut words = text.split_ascii_whitespace();
    for number in &mut numbers {
        *number = words.next()?.parse().ok()?;
        if !number.is_finite() || number.abs() > 1e9 {
            return None;
        }
    }
    words.next().is_none().then_some(Transform(numbers))
}

pub fn text(transform: &Transform) -> String {
    transform.0.map(|number| (number + 0.0).to_string()).join(" ")
}

pub fn point(transform: &Transform, point: [f64; 3]) -> [f64; 3] {
    let m = &transform.0;
    std::array::from_fn(|axis| {
        point[0] * m[axis] + point[1] * m[3 + axis] + point[2] * m[6 + axis] + m[9 + axis]
    })
}

pub fn compose(inner: &Transform, outer: &Transform) -> Transform {
    if *inner == Transform::IDENTITY {
        return outer.clone();
    }
    if *outer == Transform::IDENTITY {
        return inner.clone();
    }
    let mut result = [0.0; 12];
    for row in 0..4 {
        for column in 0..3 {
            result[row * 3 + column] =
                (0..3).map(|middle| inner.0[row * 3 + middle] * outer.0[middle * 3 + column]).sum::<f64>()
                    + if row == 3 { outer.0[9 + column] } else { 0.0 };
        }
    }
    Transform(result)
}

pub fn scale_offset(transform: &Transform, factor: f64) -> Transform {
    let mut result = transform.clone();
    if factor != 1.0 {
        for value in &mut result.0[9..] {
            *value *= factor;
        }
    }
    result
}

pub fn round(value: f64) -> f64 {
    (value * 1e9).round() / 1e9 + 0.0
}

pub fn moved(transform: &Transform, offset: [f64; 2]) -> Transform {
    let mut result = transform.clone();
    result.0[9] = round(result.0[9] + offset[0]);
    result.0[10] = round(result.0[10] + offset[1]);
    result
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub minimum: [f64; 3],
    pub maximum: [f64; 3],
}

impl Bounds {
    pub const EMPTY: Self = Self { minimum: [f64::INFINITY; 3], maximum: [f64::NEG_INFINITY; 3] };

    pub fn of(mesh: &Mesh) -> Self {
        let mut bounds = Self::EMPTY;
        for vertex in &mesh.vertices {
            bounds.add(vertex.map(f64::from));
        }
        bounds
    }

    pub fn is_empty(&self) -> bool {
        self.minimum[0] > self.maximum[0]
    }

    pub fn add(&mut self, point: [f64; 3]) {
        for (axis, value) in point.into_iter().enumerate() {
            self.minimum[axis] = self.minimum[axis].min(value);
            self.maximum[axis] = self.maximum[axis].max(value);
        }
    }

    pub fn include(&mut self, other: &Self) {
        if !other.is_empty() {
            self.add(other.minimum);
            self.add(other.maximum);
        }
    }

    pub fn through(&self, transform: &Transform) -> Self {
        let mut result = Self::EMPTY;
        if self.is_empty() {
            return result;
        }
        for corner in 0..8 {
            result.add(point(
                transform,
                std::array::from_fn(
                    |axis| if corner >> axis & 1 == 0 { self.minimum[axis] } else { self.maximum[axis] },
                ),
            ));
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composition_applies_the_inner_transform_first() {
        let turn = parse("0 1 0 -1 0 0 0 0 1 10 0 0").unwrap();
        let scale = parse("2 0 0 0 2 0 0 0 2 0 5 0").unwrap();
        let start = [1.0, 2.0, 3.0];
        assert_eq!(point(&compose(&turn, &scale), start), point(&scale, point(&turn, start)));
        assert_eq!(point(&turn, start), [8.0, 1.0, 3.0]);
    }

    #[test]
    fn text_is_exact() {
        let transform = parse("6.123234e-17 -1 0 1 -0 0 0 0 1 226.26962 228.39304 0.1").unwrap();
        assert_eq!(parse(&text(&transform)).unwrap(), transform);
        for bad in ["", "1 2 3", "1 0 0 0 1 0 0 0 1 0 0 nan", "1 0 0 0 1 0 0 0 1 0 0 1e300", "1 0 0 0 1 0 0 0 1 0 0 0 0"] {
            assert!(parse(bad).is_none(), "{bad}");
        }
    }
}
