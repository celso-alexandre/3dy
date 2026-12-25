pub const GAP: f64 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Footprint {
    pub low: [f64; 2],
    pub high: [f64; 2],
}

impl Footprint {
    fn size(&self, axis: usize) -> f64 {
        self.high[axis] - self.low[axis]
    }
    pub fn moved(&self, shift: [f64; 2]) -> Self {
        let add = |point: [f64; 2]| [point[0] + shift[0], point[1] + shift[1]];
        Self { low: add(self.low), high: add(self.high) }
    }
    pub fn is_clear_of(&self, other: &Self) -> bool {
        (0..2).any(|axis| self.high[axis] + GAP - 1e-6 <= other.low[axis] || other.high[axis] + GAP - 1e-6 <= self.low[axis])
    }
}

pub fn free_place(piece: &Footprint, taken: &[Footprint], bed: [f64; 2]) -> Option<[f64; 2]> {
    let starts = |axis: usize| {
        let size = piece.size(axis);
        let beside = taken.iter().flat_map(|other| [other.high[axis] + GAP, other.low[axis] - GAP - size]);
        let edges = [0.0, piece.low[axis], bed[axis] - size];
        edges.into_iter().chain(beside).filter(move |start| *start >= -1e-6 && start + size <= bed[axis] + 1e-6).collect::<Vec<f64>>()
    };
    let (columns, rows) = (starts(0), starts(1));
    let shifts = columns.iter().flat_map(|x| rows.iter().map(move |y| [x - piece.low[0], y - piece.low[1]]));
    let mut candidates: Vec<([f64; 2], f64)> = shifts.map(|shift| (shift, shift[0].hypot(shift[1]))).collect();
    candidates.sort_by(|first, second| first.1.total_cmp(&second.1));
    candidates.into_iter().map(|(shift, _)| shift).find(|shift| taken.iter().all(|other| piece.moved(*shift).is_clear_of(other)))
}

pub fn free_places(piece: &Footprint, taken: &[Footprint], bed: [f64; 2], wanted: usize) -> Vec<[f64; 2]> {
    let mut taken = taken.to_vec();
    let mut found = Vec::new();
    while found.len() < wanted {
        let Some(shift) = free_place(piece, &taken, bed) else { break };
        taken.push(piece.moved(shift));
        found.push(shift);
    }
    found
}

fn pack_from(sizes: &[[f64; 2]], reserved: &[Footprint], bed: [f64; 2], across: usize) -> Option<Vec<[f64; 2]>> {
    let down = 1 - across;
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    order.sort_by(|first, second| {
        let key = |index: &usize| (sizes[*index][down], sizes[*index][across]);
        key(second).0.total_cmp(&key(first).0).then(key(second).1.total_cmp(&key(first).1))
    });
    let mut taken = reserved.to_vec();
    let mut places = vec![[0.0; 2]; sizes.len()];
    for index in order {
        let size = sizes[index];
        let starts = |axis: usize| {
            let mut starts: Vec<f64> = std::iter::once(0.0).chain(taken.iter().map(|other| (other.high[axis] + GAP).max(0.0))).collect();
            starts.retain(|start| start + size[axis] <= bed[axis] + 1e-6);
            starts.sort_by(f64::total_cmp);
            starts.dedup_by(|first, second| (*first - *second).abs() < 1e-3);
            starts
        };
        let columns = starts(across);
        let at = |main: f64, cross: f64| if across == 0 { [main, cross] } else { [cross, main] };
        let candidates = starts(down).into_iter().flat_map(|cross| columns.iter().map(move |main| at(*main, cross)).collect::<Vec<_>>());
        let block = |low: [f64; 2]| Footprint { low, high: [low[0] + size[0], low[1] + size[1]] };
        let place = candidates.into_iter().find(|low| taken.iter().all(|other| block(*low).is_clear_of(other)))?;
        taken.push(block(place));
        places[index] = place;
    }
    Some(places)
}

pub fn pack(sizes: &[[f64; 2]], reserved: &[Footprint], bed: [f64; 2]) -> Option<Vec<[f64; 2]>> {
    let fits = |size: &[f64; 2]| (0..2).all(|axis| size[axis].is_finite() && size[axis] <= bed[axis] + 1e-6);
    let area: f64 = sizes.iter().map(|size| size[0] * size[1]).sum();
    if !sizes.iter().all(fits) || area > bed[0] * bed[1] {
        return None;
    }
    let mut places = pack_from(sizes, reserved, bed, 0).or_else(|| pack_from(sizes, reserved, bed, 1))?;
    if reserved.is_empty() {
        for axis in 0..2 {
            let end = places.iter().zip(sizes).map(|(place, size)| place[axis] + size[axis]).fold(0.0, f64::max);
            places.iter_mut().for_each(|place| place[axis] += (bed[axis] - end) * 0.5);
        }
    }
    Some(places)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PIECE: Footprint = Footprint { low: [10.0, 10.0], high: [60.0, 60.0] };

    fn block_at(low: [f64; 2], size: [f64; 2]) -> Footprint {
        Footprint { low, high: [low[0] + size[0], low[1] + size[1]] }
    }

    #[test]
    fn copies_fill_the_plate_without_touching() {
        let shifts = free_places(&PIECE, &[PIECE], [260.0, 260.0], 500);
        assert_eq!(shifts.len(), 15);
        let mut all: Vec<Footprint> = shifts.iter().map(|shift| PIECE.moved(*shift)).collect();
        all.push(PIECE);
        for (index, first) in all.iter().enumerate() {
            assert!((0..2).all(|axis| first.low[axis] >= -1e-6 && first.high[axis] <= 260.0 + 1e-6));
            assert!(all[index + 1..].iter().all(|second| first.is_clear_of(second)));
        }
    }

    #[test]
    fn the_nearest_free_place_wins_and_a_full_plate_has_none() {
        let shift = free_place(&PIECE, &[PIECE], [260.0, 260.0]).expect("a place");
        assert_eq!(shift[0].hypot(shift[1]), 54.0);
        assert_eq!(free_place(&PIECE, &[PIECE], [80.0, 80.0]), None);
    }

    #[test]
    fn packing_never_overlaps_and_stays_on_the_plate() {
        let sizes: Vec<[f64; 2]> = (0..40).map(|index| [12.0 + (index * 7 % 23) as f64, 9.0 + (index * 5 % 31) as f64]).collect();
        let tower = Footprint { low: [200.0, 200.0], high: [240.0, 240.0] };
        for reserved in [&[][..], &[tower]] {
            let places = pack(&sizes, reserved, [260.0, 260.0]).expect("they fit");
            let blocks: Vec<Footprint> = places.iter().zip(&sizes).map(|(low, size)| block_at(*low, *size)).collect();
            for (index, first) in blocks.iter().enumerate() {
                assert!((0..2).all(|axis| first.low[axis] >= -1e-6 && first.high[axis] <= 260.0 + 1e-6));
                assert!(blocks[index + 1..].iter().chain(reserved).all(|second| first.is_clear_of(second)));
            }
        }
    }

    #[test]
    fn packing_makes_room_that_scattered_pieces_block() {
        let scattered = [block_at([40.0, 40.0], [50.0, 50.0])];
        let bed = [180.0, 180.0];
        assert!(free_places(&scattered[0], &scattered, bed, 8).len() < 8);
        assert_eq!(pack(&[[50.0, 50.0]; 9], &[], bed).map(|places| places.len()), Some(9));
        assert_eq!(pack(&[[50.0, 50.0]; 10], &[], bed), None);
        assert_eq!(pack(&[[200.0, 10.0]], &[], bed), None);
    }
}
