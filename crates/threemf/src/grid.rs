use crate::transform::Bounds;

const GAP: f64 = 1.2;
const USUAL_BEDS: [[f64; 2]; 11] = [
    [256.0, 256.0],
    [260.0, 260.0],
    [180.0, 180.0],
    [220.0, 220.0],
    [250.0, 250.0],
    [255.0, 255.0],
    [300.0, 300.0],
    [330.0, 320.0],
    [340.0, 320.0],
    [350.0, 320.0],
    [350.0, 350.0],
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub bed: [f64; 2],
    pub corner: [f64; 2],
    pub plates: usize,
}

impl Grid {
    pub fn new(area: Option<([f64; 2], [f64; 2])>, plates: usize) -> Self {
        let (corner, bed) = match area {
            Some((minimum, maximum)) => (minimum, [maximum[0] - minimum[0], maximum[1] - minimum[1]]),
            None => ([0.0; 2], USUAL_BEDS[0]),
        };
        Self { bed, corner, plates }
    }

    pub fn estimate(plates: usize, listed: &[(usize, Bounds)]) -> Self {
        let candidates = USUAL_BEDS.map(|bed| Self { bed, corner: [0.0; 2], plates });
        let outside = |grid: &Self| {
            listed.iter().filter(|(plate, bounds)| grid.overlap(*plate, bounds) < 0.5 * area(bounds)).count()
        };
        candidates.into_iter().min_by_key(outside).unwrap_or(candidates[0])
    }

    pub fn origin(&self, plate: usize) -> [f64; 2] {
        let mut columns = 1;
        while columns * columns < self.plates {
            columns += 1;
        }
        [(plate % columns) as f64 * self.bed[0] * GAP, -((plate / columns) as f64) * self.bed[1] * GAP]
    }

    fn overlap(&self, plate: usize, bounds: &Bounds) -> f64 {
        let origin = self.origin(plate);
        let side = |axis: usize| {
            let start = origin[axis] + self.corner[axis];
            bounds.maximum[axis].min(start + self.bed[axis]) - bounds.minimum[axis].max(start)
        };
        let (width, depth) = (side(0), side(1));
        if width > 0.0 && depth > 0.0 { width * depth } else { 0.0 }
    }

    pub fn find(&self, bounds: &Bounds, listed: Option<usize>) -> Option<usize> {
        if bounds.is_empty() {
            return None;
        }
        if let Some(listed) = listed
            && self.overlap(listed, bounds) > 0.0
        {
            return Some(listed);
        }
        (0..self.plates)
            .map(|plate| (plate, self.overlap(plate, bounds)))
            .filter(|(_, overlap)| *overlap > 0.0)
            .max_by(|first, second| first.1.total_cmp(&second.1).then(second.0.cmp(&first.0)))
            .map(|(plate, _)| plate)
    }
}

fn area(bounds: &Bounds) -> f64 {
    ((bounds.maximum[0] - bounds.minimum[0]) * (bounds.maximum[1] - bounds.minimum[1])).max(1e-12)
}

pub fn printable_area<'a>(points: impl Iterator<Item = &'a str>) -> Option<([f64; 2], [f64; 2])> {
    let mut bounds = Bounds::EMPTY;
    for text in points {
        let (x, y) = text.trim().split_once(['x', ','])?;
        let point: [f64; 2] = [x.trim().parse().ok()?, y.trim().parse().ok()?];
        if point.iter().any(|value| !value.is_finite() || value.abs() > 1e5) {
            return None;
        }
        bounds.add([point[0], point[1], 0.0]);
    }
    let (minimum, maximum) = (bounds.minimum, bounds.maximum);
    (maximum[0] - minimum[0] >= 1.0 && maximum[1] - minimum[1] >= 1.0)
        .then_some(([minimum[0], minimum[1]], [maximum[0], maximum[1]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x: f64, y: f64) -> Bounds {
        Bounds { minimum: [x - 5.0, y - 5.0, 0.0], maximum: [x + 5.0, y + 5.0, 1.0] }
    }

    #[test]
    fn origins_follow_the_grid_of_other_apps() {
        let area = printable_area(["0x0", "256x0", "256x256", "0x256"].into_iter());
        let origins = |plates| (0..plates).map(|plate| Grid::new(area, plates).origin(plate)).collect::<Vec<_>>();
        assert_eq!(origins(2), [[0.0, 0.0], [307.2, 0.0]]);
        assert_eq!(origins(3), [[0.0, 0.0], [307.2, 0.0], [0.0, -307.2]]);
        assert_eq!(origins(5)[4], [307.2, -307.2]);
        assert_eq!(origins(10)[9], [307.2, -614.4]);
    }

    #[test]
    fn position_beats_a_wrong_list() {
        let grid = Grid::new(Some(([0.0; 2], [180.0; 2])), 3);
        assert_eq!(grid.find(&square(300.0, 50.0), None), Some(1));
        assert_eq!(grid.find(&square(300.0, 50.0), Some(0)), Some(1));
        assert_eq!(grid.find(&square(182.0, 50.0), Some(0)), Some(0));
        assert_eq!(grid.find(&square(-50.0, 50.0), None), None);
        assert_eq!(grid.find(&Bounds::EMPTY, Some(0)), None);
    }

    #[test]
    fn unknown_beds_are_estimated() {
        let listed = [(1, square(217.0, 5.0)), (0, square(10.0, 10.0))];
        assert_eq!(Grid::estimate(2, &listed).bed, [180.0, 180.0]);
        assert_eq!(Grid::estimate(1, &[]).bed, [256.0, 256.0]);
    }

    #[test]
    fn strange_areas_are_refused() {
        for points in [vec!["0x0"], vec!["a"], vec!["0x0", "infxinf"], vec!["0x0", "1e9x1e9"], vec![]] {
            assert!(printable_area(points.into_iter()).is_none());
        }
    }
}
