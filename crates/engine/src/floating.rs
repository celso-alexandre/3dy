use crate::gcode::{Kind, Segment, Share, Sliced};

const CELL: f32 = 0.5;
const LEAST_CELLS: usize = 3;
const APART: f32 = 6.0;
const MOST_SPOTS: usize = 6;
const MOST_CELLS_ASIDE: f32 = 2048.0;
const REACH: usize = 2;

struct Grid {
    low: [f32; 2],
    size: [usize; 2],
}

impl Grid {
    fn around(segments: &[Segment]) -> Option<Self> {
        let (mut low, mut high) = ([f32::MAX; 2], [f32::MIN; 2]);
        for point in segments.iter().filter(|segment| holds(segment)).flat_map(|segment| [segment.from, segment.to]) {
            for axis in 0..2 {
                low[axis] = low[axis].min(point[axis]);
                high[axis] = high[axis].max(point[axis]);
            }
        }
        let size = [0, 1].map(|axis| ((high[axis] - low[axis]) / CELL).ceil() + 5.0);
        let is_usable = size.iter().all(|size| size.is_finite() && (1.0..MOST_CELLS_ASIDE).contains(size));
        is_usable.then(|| Self { low: low.map(|low| low - 2.0 * CELL), size: size.map(|size| size as usize) })
    }

    fn cell(&self, point: [f32; 2]) -> usize {
        let [x, y] = [0, 1].map(|axis| (((point[axis] - self.low[axis]) / CELL) as usize).clamp(1, self.size[axis] - 2));
        y * self.size[0] + x
    }

    fn middle(&self, cell: usize) -> [f32; 2] {
        [self.low[0] + ((cell % self.size[0]) as f32 + 0.5) * CELL, self.low[1] + ((cell / self.size[0]) as f32 + 0.5) * CELL]
    }

    fn around_cell(&self, cell: usize) -> impl Iterator<Item = usize> + use<> {
        let wide = self.size[0];
        [cell - wide - 1, cell - wide, cell - wide + 1, cell - 1, cell, cell + 1, cell + wide - 1, cell + wide, cell + wide + 1].into_iter()
    }

    fn cells(&self, segment: &Segment) -> impl Iterator<Item = usize> {
        let along = [segment.to[0] - segment.from[0], segment.to[1] - segment.from[1]];
        let steps = (along[0].hypot(along[1]) / (CELL * 0.5)).ceil().max(1.0) as usize;
        (0..=steps).map(move |step| {
            let share = step as f32 / steps as f32;
            self.cell([segment.from[0] + along[0] * share, segment.from[1] + along[1] * share])
        })
    }
}

fn is_piece(segment: &Segment) -> bool {
    segment.kind.share() == Share::Piece && !matches!(segment.kind, Kind::Brim | Kind::Skirt)
}

fn holds(segment: &Segment) -> bool {
    is_piece(segment) || segment.kind.share() == Share::Support
}

pub fn floating(sliced: &Sliced) -> Vec<[f32; 3]> {
    let Some(grid) = Grid::around(&sliced.segments) else { return Vec::new() };
    let count = grid.size[0] * grid.size[1];
    let (mut last, mut taken) = (vec![0usize; count], vec![0usize; count]);
    let mut found: Vec<(usize, [f32; 3])> = Vec::new();
    for (index, layer) in sliced.layers.iter().enumerate() {
        let now = index + 1;
        let end = sliced.layers.get(now).map_or(sliced.segments.len(), |next| next.first);
        let segments = sliced.segments.get(layer.first..end).unwrap_or_default();
        let mut cells: Vec<usize> = Vec::new();
        for cell in segments.iter().filter(|segment| is_piece(segment)).flat_map(|segment| grid.cells(segment)) {
            if taken[cell] != now {
                taken[cell] = now;
                cells.push(cell);
            }
        }
        for start in cells.iter().copied().filter(|_| index > 0) {
            if taken[start] != now {
                continue;
            }
            taken[start] = 0;
            let (mut island, mut at, mut is_held) = (vec![start], 0, false);
            while let Some(cell) = island.get(at).copied() {
                at += 1;
                for near in grid.around_cell(cell).filter(|near| *near < count) {
                    is_held |= last[near] > 0 && now - last[near] <= REACH;
                    if taken[near] == now {
                        taken[near] = 0;
                        island.push(near);
                    }
                }
            }
            if !is_held && island.len() >= LEAST_CELLS {
                let sum = island.iter().map(|cell| grid.middle(*cell)).fold([0.0; 2], |sum, point| [sum[0] + point[0], sum[1] + point[1]]);
                found.push((island.len(), [sum[0] / island.len() as f32, sum[1] / island.len() as f32, layer.z]));
            }
        }
        for cell in segments.iter().filter(|segment| holds(segment)).flat_map(|segment| grid.cells(segment)) {
            last[cell] = now;
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0));
    let mut spots: Vec<[f32; 3]> = Vec::new();
    for (_, spot) in found {
        let away = |other: &[f32; 3]| (0..3).map(|axis| (spot[axis] - other[axis]).powi(2)).sum::<f32>().sqrt();
        if spots.len() < MOST_SPOTS && spots.iter().all(|other| away(other) > APART) {
            spots.push(spot);
        }
    }
    spots
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gcode::Layer;

    fn sliced(layers: &[&[([f32; 2], Kind)]]) -> Sliced {
        let mut made = Sliced::default();
        for (index, squares) in layers.iter().enumerate() {
            let z = (index + 1) as f32 * 0.2;
            made.layers.push(Layer { z, height: 0.2, first: made.segments.len() });
            for ([x, y], kind) in *squares {
                for row in 0..8 {
                    let y = y + row as f32 * 0.4;
                    made.segments.push(Segment { from: [*x, y], to: [x + 3.0, y], z, width: 42, object: 0, kind: *kind, tool: 0 });
                }
            }
        }
        made
    }

    #[test]
    fn only_a_part_that_starts_in_the_air_is_found() {
        let post = ([0.0, 0.0], Kind::OuterWall);
        let hand = ([20.0, 0.0], Kind::OuterWall);
        let support = ([20.0, 0.0], Kind::Support);
        let alone = floating(&sliced(&[&[post], &[post], &[post, hand], &[post, hand]]));
        assert_eq!(alone.len(), 1);
        assert!((alone[0][0] - 21.5).abs() < 0.6 && (alone[0][2] - 0.6).abs() < 1e-3, "{alone:?}");
        assert!(floating(&sliced(&[&[post, support], &[post, support], &[post, hand]])).is_empty());
        assert!(floating(&sliced(&[&[post, support], &[post], &[post, hand]])).is_empty());
        assert!(floating(&sliced(&[&[post], &[post]])).is_empty() && floating(&Sliced::default()).is_empty());
    }
}
