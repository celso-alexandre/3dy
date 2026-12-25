use crate::Kind;

const INCH: f64 = 25.4;
const DETAILED: usize = 20_000;
const FIGURE_HEIGHT: f64 = 60.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Units {
    Millimeters,
    Inches,
    Meters,
    Micrometers,
    NoUnit { height: f64 },
}

impl Units {
    pub fn guess(kind: Kind, size: [f64; 3], volume: f64, triangles: usize) -> Self {
        let largest = size.into_iter().fold(0.0, f64::max);
        let volume = volume.abs();
        let is_normalized = [1.0, 2.0].iter().any(|side: &f64| (largest - side).abs() < 0.03 * side) && triangles > DETAILED;
        if is_normalized || kind == Kind::Obj && (0.7..=2.3).contains(&largest) {
            return Self::NoUnit { height: FIGURE_HEIGHT };
        }
        if kind == Kind::Glb {
            return match largest {
                size if size < 0.7 => Self::Meters,
                size if size <= 10.0 => Self::NoUnit { height: FIGURE_HEIGHT },
                _ => Self::Millimeters,
            };
        }
        if largest < 0.7 && volume < 1e-3 {
            return Self::Meters;
        }
        if largest < 10.0 && volume < 8.0 {
            return Self::Inches;
        }
        if largest > 5000.0 && largest / 1000.0 >= 5.0 {
            return Self::Micrometers;
        }
        Self::Millimeters
    }

    pub fn factor(self, size: [f64; 3]) -> f64 {
        match self {
            Self::Millimeters => 1.0,
            Self::Inches => INCH,
            Self::Meters => 1000.0,
            Self::Micrometers => 0.001,
            Self::NoUnit { height } => height / size.into_iter().fold(0.0, f64::max).max(1e-9),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_become_printable() {
        let guess = |kind, side: f64| {
            let units = Units::guess(kind, [side; 3], side.powi(3) * 0.5, 500);
            (units, units.factor([side; 3]) * side)
        };
        assert_eq!(guess(Kind::Stl, 50.0), (Units::Millimeters, 50.0));
        assert_eq!(guess(Kind::Stl, 0.05), (Units::Meters, 50.0));
        assert_eq!(guess(Kind::Stl, 2.0), (Units::Inches, 50.8));
        assert_eq!(guess(Kind::Glb, 0.08), (Units::Meters, 80.0));
        assert_eq!(guess(Kind::Glb, 1.9), (Units::NoUnit { height: 60.0 }, 60.0));
        assert_eq!(guess(Kind::Glb, 45.0), (Units::Millimeters, 45.0));
        assert_eq!(guess(Kind::Obj, 1.0), (Units::NoUnit { height: 60.0 }, 60.0));
        assert_eq!(guess(Kind::Stl, 40_000.0), (Units::Micrometers, 40.0));
        assert_eq!(guess(Kind::Stl, 900.0), (Units::Millimeters, 900.0));
        assert_eq!(guess(Kind::Stl, 3.0).0, Units::Millimeters);
        assert_eq!(Units::guess(Kind::Stl, [0.6, 1.0, 0.7], 0.1, 1_000_000), Units::NoUnit { height: 60.0 });
    }
}
