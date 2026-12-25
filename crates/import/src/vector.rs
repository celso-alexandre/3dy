pub type Point = [f64; 3];

pub fn add(a: Point, b: Point) -> Point {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub fn subtract(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub fn scale(a: Point, by: f64) -> Point {
    a.map(|value| value * by)
}

pub fn dot(a: Point, b: Point) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn cross(a: Point, b: Point) -> Point {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

pub fn length(a: Point) -> f64 {
    dot(a, a).sqrt()
}

pub fn unit(a: Point) -> Option<Point> {
    let size = length(a);
    (size > 1e-12 && size.is_finite()).then(|| scale(a, 1.0 / size))
}

pub fn area_vector([a, b, c]: [Point; 3]) -> Point {
    scale(cross(subtract(b, a), subtract(c, a)), 0.5)
}

pub fn perpendicular(normal: Point) -> [Point; 2] {
    let helper = if normal[0].abs() < 0.6 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
    let across = unit(cross(helper, normal)).unwrap_or([1.0, 0.0, 0.0]);
    [across, cross(normal, across)]
}

pub type Matrix = [f64; 9];

pub const IDENTITY: Matrix = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];

pub fn turn(point: Point, by: &Matrix) -> Point {
    std::array::from_fn(|axis| (0..3).map(|row| point[row] * by[row * 3 + axis]).sum())
}

pub fn multiply(first: &Matrix, second: &Matrix) -> Matrix {
    std::array::from_fn(|index| (0..3).map(|middle| first[index / 3 * 3 + middle] * second[middle * 3 + index % 3]).sum())
}

pub fn turning(from: Point, to: Point) -> Matrix {
    let (axis, cosine) = (cross(from, to), dot(from, to).clamp(-1.0, 1.0));
    let sine = length(axis);
    let axis = match unit(axis).filter(|_| sine > 1e-9) {
        Some(axis) => axis,
        None if cosine > 0.0 => return IDENTITY,
        None => perpendicular(from)[0],
    };
    let sine = if cosine < 0.0 && sine <= 1e-9 { 0.0 } else { sine };
    let [x, y, z] = axis;
    let rest = 1.0 - cosine;
    [
        cosine + x * x * rest,
        y * x * rest + z * sine,
        z * x * rest - y * sine,
        x * y * rest - z * sine,
        cosine + y * y * rest,
        z * y * rest + x * sine,
        x * z * rest + y * sine,
        y * z * rest - x * sine,
        cosine + z * z * rest,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turning_takes_one_direction_to_another() {
        let directions = [[0.0, 0.0, 1.0], [0.0, 0.0, -1.0], [1.0, 0.0, 0.0], [0.6, 0.0, 0.8], [0.48, 0.6, 0.64]];
        for from in directions {
            for to in directions {
                let turned = turn(from, &turning(from, to));
                assert!(length(subtract(turned, to)) < 1e-9, "{from:?} {to:?} {turned:?}");
            }
        }
    }
}
