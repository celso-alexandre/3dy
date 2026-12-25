use crate::outline::{CIRCLE, DIRECTIONS, Outline};

const HALF: usize = DIRECTIONS / 2;
const ROW: f64 = 0.5;
const SHIFTS: usize = 12;
const MOST_ROWS: usize = 4000;
const NOTHING: f64 = 1e-9;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub at: [f64; 2],
    pub steps: usize,
}

#[derive(Clone, Debug)]
pub struct Obstacle {
    pub outline: Outline,
}

#[derive(Clone, Debug)]
pub struct Ground {
    pub low: [f64; 2],
    pub high: [f64; 2],
    pub obstacles: Vec<Obstacle>,
    pub gap: f64,
}

#[derive(Clone, Debug)]
pub struct Kind {
    pub outline: Outline,
    pub quantity: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effort {
    Glance,
    Quick,
    Best,
}

type Blocked = [f64; DIRECTIONS];

fn blocked(fixed: &Outline, moving: &Outline, gap: f64) -> Blocked {
    std::array::from_fn(|index| fixed.reach[index] + moving.reach[(index + HALF) % DIRECTIONS] + gap)
}

fn is_blocked(area: &Blocked, by: [f64; 2]) -> bool {
    let mut is_inside = true;
    for index in 0..DIRECTIONS {
        is_inside &= CIRCLE[index][0] * by[0] + CIRCLE[index][1] * by[1] < area[index] - NOTHING;
    }
    is_inside
}

fn exit(area: &Blocked, across: usize, other: f64) -> f64 {
    let mut nearest = f64::INFINITY;
    for index in 0..DIRECTIONS {
        let along = CIRCLE[index][across];
        if along > 1e-6 {
            nearest = nearest.min((area[index] - CIRCLE[index][1 - across] * other) / along);
        }
    }
    nearest
}

pub fn is_separate(first: (&Outline, Place), second: (&Outline, Place), gap: f64) -> bool {
    let area = blocked(&first.0.turned(first.1.steps), &second.0.turned(second.1.steps), gap);
    let by: [f64; 2] = std::array::from_fn(|axis| second.1.at[axis] - first.1.at[axis]);
    !is_blocked(&area.map(|reach| reach - 1e-6), by)
}

struct Shapes {
    outlines: Vec<Outline>,
    steps: Vec<usize>,
    pairs: Vec<Blocked>,
    fixed: Vec<Vec<Blocked>>,
}

impl Shapes {
    fn new(ground: &Ground, options: &[(Outline, usize)]) -> Self {
        let outlines: Vec<Outline> = options.iter().map(|(outline, steps)| outline.turned(*steps)).collect();
        let pairs = outlines.iter().flat_map(|fixed| outlines.iter().map(|moving| blocked(fixed, moving, ground.gap))).collect();
        let against = |outline: &Outline| ground.obstacles.iter().map(|obstacle| blocked(&obstacle.outline, outline, ground.gap)).collect();
        Self { fixed: outlines.iter().map(against).collect(), steps: options.iter().map(|(_, steps)| *steps).collect(), pairs, outlines }
    }

    fn pair(&self, fixed: usize, moving: usize) -> &Blocked {
        &self.pairs[fixed * self.outlines.len() + moving]
    }

    fn is_inside(&self, ground: &Ground, option: usize, at: [f64; 2]) -> bool {
        let own = &self.outlines[option];
        at[0] - own.left() >= ground.low[0] - NOTHING
            && at[0] + own.right() <= ground.high[0] + NOTHING
            && at[1] - own.front() >= ground.low[1] - NOTHING
            && at[1] + own.back() <= ground.high[1] + NOTHING
            && !self.fixed[option].iter().any(|area| is_blocked(area, at))
    }
}

#[derive(Clone, Copy)]
struct Put {
    option: usize,
    at: [f64; 2],
}

struct Filler<'a> {
    ground: &'a Ground,
    shapes: &'a Shapes,
    placed: Vec<Put>,
}

impl Filler<'_> {
    fn free_from(&self, option: usize, near: &[Put], start: f64, y: f64) -> Option<f64> {
        let own = &self.shapes.outlines[option];
        let limit = self.ground.high[0] - own.right() + NOTHING;
        let mut x = start.max(self.ground.low[0] + own.left());
        'search: while x <= limit {
            for area in &self.shapes.fixed[option] {
                if is_blocked(area, [x, y]) {
                    x = exit(area, 0, y);
                    continue 'search;
                }
            }
            for put in near {
                let area = self.shapes.pair(put.option, option);
                if is_blocked(area, [x - put.at[0], y - put.at[1]]) {
                    x = put.at[0] + exit(area, 0, y - put.at[1]);
                    continue 'search;
                }
            }
            return Some(x);
        }
        None
    }

    fn fill(&mut self, options: &[usize], most: usize) -> usize {
        let mut count = 0;
        let height = |option: &usize| self.shapes.outlines[*option].front() + self.shapes.outlines[*option].back();
        let shortest = options.iter().map(height).fold(f64::INFINITY, f64::min);
        let rows = ((self.ground.high[1] - self.ground.low[1] - shortest) / ROW).floor();
        if !(rows >= 0.0 && shortest > 0.0) {
            return 0;
        }
        for row in 0..=(rows as usize).min(MOST_ROWS) {
            let bottom = self.ground.low[1] + row as f64 * ROW;
            let rows: Vec<(usize, f64)> = options
                .iter()
                .map(|option| (*option, bottom + self.shapes.outlines[*option].front()))
                .filter(|(option, y)| y + self.shapes.outlines[*option].back() <= self.ground.high[1] + NOTHING)
                .collect();
            let mut near: Vec<Put> = Vec::new();
            for put in &self.placed {
                let own = &self.shapes.outlines[put.option];
                let is_near = put.at[1] + own.back() + self.ground.gap > bottom && {
                    let highest = rows.iter().map(|(option, y)| y + self.shapes.outlines[*option].back()).fold(bottom, f64::max);
                    put.at[1] - own.front() - self.ground.gap < highest
                };
                if is_near {
                    near.push(*put);
                }
            }
            let mut starts = vec![f64::NEG_INFINITY; rows.len()];
            loop {
                if count == most {
                    return count;
                }
                let mut best: Option<(f64, Put)> = None;
                for (index, (option, y)) in rows.iter().enumerate() {
                    if starts[index] == f64::INFINITY {
                        continue;
                    }
                    let found = self.free_from(*option, &near, starts[index], *y);
                    starts[index] = found.unwrap_or(f64::INFINITY);
                    if let Some(x) = found {
                        let end = x + self.shapes.outlines[*option].right();
                        if best.is_none_or(|(known, _)| end < known - 1e-6) {
                            best = Some((end, Put { option: *option, at: [x, *y] }));
                        }
                    }
                }
                let Some((_, put)) = best else { break };
                near.push(put);
                self.placed.push(put);
                count += 1;
            }
        }
        count
    }
}

struct Lattice {
    options: [usize; 2],
    across: bool,
    shift: f64,
    period: f64,
    step: f64,
    height: f64,
}

fn rows_apart(shapes: &Shapes, below: &[(usize, f64)], above: &[(usize, f64)], shift: f64, period: f64) -> f64 {
    let mut height = 0.0_f64;
    for (first, x) in below {
        for (second, other) in above {
            let area = shapes.pair(*first, *second);
            let width = exit(area, 0, 0.0).max(area[0]) + area[HALF];
            let around = (width / period).ceil() as i64 + 1;
            for turn in -around..=around {
                let by = other + shift - x + turn as f64 * period;
                if by < area[0] && -by < area[HALF] {
                    height = height.max(exit(area, 1, by));
                }
            }
        }
    }
    height
}

fn lattices(shapes: &Shapes) -> Vec<Lattice> {
    let mut found = Vec::new();
    let mut add = |options: [usize; 2], across: bool| {
        let row = |start: usize| -> (Vec<(usize, f64)>, f64) {
            let (first, second) = (options[start], options[1 - start]);
            if across {
                let step = exit(shapes.pair(first, second), 0, 0.0);
                let alone = exit(shapes.pair(first, first), 0, 0.0).max(exit(shapes.pair(second, second), 0, 0.0));
                (vec![(first, 0.0), (second, step)], alone.max(step + exit(shapes.pair(second, first), 0, 0.0)))
            } else {
                (vec![(first, 0.0)], exit(shapes.pair(first, first), 0, 0.0))
            }
        };
        let (below, first_period) = row(0);
        let (above, second_period) = if across { (below.clone(), first_period) } else { row(1) };
        let period = first_period.max(second_period);
        for index in 0..SHIFTS {
            let shift = period * index as f64 / SHIFTS as f64;
            let up = rows_apart(shapes, &below, &above, shift, period);
            let down = rows_apart(shapes, &above, &below, -shift, period);
            let twice = rows_apart(shapes, &below, &below, 0.0, period).max(rows_apart(shapes, &above, &above, 0.0, period));
            let height = up.max(down).max(twice / 2.0);
            if height > 0.1 && period > 0.1 {
                let step = below.get(1).map_or(0.0, |(_, x)| *x);
                found.push(Lattice { options, across, shift, period, step, height });
            }
        }
    };
    add([0, 0], false);
    if shapes.outlines.len() > 1 {
        add([0, 1], false);
        add([0, 1], true);
    }
    found
}

impl Lattice {
    fn puts(&self, ground: &Ground, shapes: &Shapes) -> Vec<Put> {
        let front = |option: usize| shapes.outlines[option].front();
        let left = |option: usize| shapes.outlines[option].left();
        let base = ground.low[1] + if self.across { front(self.options[0]).max(front(self.options[1])) } else { front(self.options[0]) };
        let mut found = Vec::new();
        let rows = ((ground.high[1] - ground.low[1]) / self.height) as usize + 1;
        for row in 0..rows.min(MOST_ROWS) {
            let y = base + row as f64 * self.height;
            let own = if self.across { self.options[0] } else { self.options[row % 2] };
            let mut start = ground.low[0] + left(own);
            if row % 2 == 1 {
                let wanted = ground.low[0] + left(self.options[0]) + self.shift;
                start = wanted - ((wanted - start) / self.period + 1e-9).floor() * self.period;
            }
            let columns = ((ground.high[0] - ground.low[0]) / self.period) as usize + 2;
            for column in 0..columns {
                let x = start + column as f64 * self.period;
                let mut put = |option: usize, x: f64| {
                    if shapes.is_inside(ground, option, [x, y]) {
                        found.push(Put { option, at: [x, y] });
                    }
                };
                put(own, x);
                if self.across {
                    if column == 0 {
                        put(self.options[1], x + self.step - self.period);
                    }
                    put(self.options[1], x + self.step);
                }
            }
        }
        found
    }
}

fn turned(ground: &Ground, outline: &Outline, steps: usize) -> [Shapes; 1] {
    [Shapes::new(ground, &[(*outline, steps), (*outline, steps + HALF)])]
}

fn alike(ground: &Ground, outline: &Outline, most: usize, effort: Effort) -> Vec<Place> {
    let stride = match effort {
        Effort::Glance | Effort::Quick => 3,
        Effort::Best => 1,
    };
    let finished = match effort {
        Effort::Glance => 0,
        Effort::Quick => 10,
        Effort::Best => 60,
    };
    let turns: Vec<usize> = [0, DIRECTIONS / 4].into_iter().chain((1..HALF).filter(|steps| steps % stride == 0 && *steps != DIRECTIONS / 4)).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(1, |count| count.get().min(6)).min(turns.len());
    type Found = (usize, usize, Vec<Put>);
    let mut starts: Vec<Found> = std::thread::scope(|scope| {
        let work = || {
            let mut own: Vec<Found> = Vec::new();
            while let Some(steps) = turns.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                let order = turns.iter().position(|known| known == steps).unwrap_or(0) * 1000;
                for shapes in turned(ground, outline, *steps) {
                    let grids = lattices(&shapes).into_iter().enumerate();
                    let mut best: Vec<Found> = grids.map(|(index, lattice)| (order + index, *steps, lattice.puts(ground, &shapes))).collect();
                    best.sort_by_key(|(index, _, puts)| (std::cmp::Reverse(puts.len()), *index));
                    best.truncate(4);
                    own.extend(best);
                    own.push((order + 900, *steps, Vec::new()));
                }
            }
            own
        };
        let running: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        running.into_iter().filter_map(|worker| worker.join().ok()).flatten().collect()
    });
    let largest = starts.iter().map(|(_, _, puts)| puts.len()).max().unwrap_or(0);
    if largest >= most
        && let Some((_, steps, puts)) = starts.iter().filter(|(_, _, puts)| puts.len() >= most).min_by_key(|(index, ..)| *index)
    {
        return places(&puts[..most], &[*steps, *steps + HALF]);
    }
    if effort == Effort::Glance {
        let best = starts.iter().min_by_key(|(index, _, puts)| (std::cmp::Reverse(puts.len()), *index));
        return best.map_or_else(Vec::new, |(_, steps, puts)| places(puts, &[*steps, *steps + HALF]));
    }
    starts.sort_by_key(|(index, _, puts)| {
        let is_plain = puts.is_empty() && (*index < 2000 || effort == Effort::Best);
        (std::cmp::Reverse(if is_plain { largest } else { puts.len() }), *index)
    });
    starts.truncate(finished);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let full: Vec<Found> = std::thread::scope(|scope| {
        let work = || {
            let mut own: Vec<Found> = Vec::new();
            while let Some((order, steps, puts)) = starts.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                let [shapes] = turned(ground, outline, *steps);
                let mut filler = Filler { ground, shapes: &shapes, placed: puts.clone() };
                let single = puts.is_empty() && order % 2000 == 900;
                filler.fill(if single { &[0] } else { &[0, 1] }, most.saturating_sub(puts.len()));
                own.push((*order, *steps, filler.placed));
            }
            own
        };
        let running: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        running.into_iter().filter_map(|worker| worker.join().ok()).flatten().collect()
    });
    let best = full.into_iter().min_by_key(|(index, _, puts)| (std::cmp::Reverse(puts.len()), *index));
    best.map_or_else(Vec::new, |(_, steps, puts)| places(&puts, &[steps, steps + HALF]))
}

fn places(puts: &[Put], steps: &[usize]) -> Vec<Place> {
    puts.iter().map(|put| Place { at: put.at, steps: steps[put.option] % DIRECTIONS }).collect()
}

fn mixed(ground: &Ground, kinds: &[Kind], units: usize, turns: &[usize], order: &[usize]) -> Option<Vec<Vec<Place>>> {
    let options: Vec<(Outline, usize)> = kinds.iter().flat_map(|kind| turns.iter().map(|steps| (kind.outline, *steps))).collect();
    let shapes = Shapes::new(ground, &options);
    let mut filler = Filler { ground, shapes: &shapes, placed: Vec::new() };
    let mut found = vec![Vec::new(); kinds.len()];
    for kind in order {
        let own: Vec<usize> = (0..turns.len()).map(|turn| kind * turns.len() + turn).collect();
        let start = filler.placed.len();
        let wanted = units * kinds[*kind].quantity;
        if filler.fill(&own, wanted) < wanted {
            return None;
        }
        found[*kind] = filler.placed[start..].iter().map(|put| Place { at: put.at, steps: shapes.steps[put.option] }).collect();
    }
    Some(found)
}

fn different(ground: &Ground, kinds: &[Kind], most: usize, effort: Effort) -> (usize, Vec<Vec<Place>>) {
    let room = (ground.high[0] - ground.low[0]) * (ground.high[1] - ground.low[1]);
    let each: f64 = kinds.iter().map(|kind| kind.outline.area() * 0.6 * kind.quantity as f64).sum();
    let limit = ((room / each.max(1.0)) as usize).max(1).min(most);
    let quarter = DIRECTIONS / 4;
    let choices: &[&[usize]] = match effort {
        Effort::Glance => &[&[0]],
        Effort::Quick => &[&[0], &[0, quarter]],
        Effort::Best => &[&[0], &[quarter], &[0, HALF], &[0, quarter], &[0, quarter, HALF, 3 * quarter]],
    };
    let mut order: Vec<usize> = (0..kinds.len()).collect();
    order.sort_by(|first, second| kinds[*second].outline.area().total_cmp(&kinds[*first].outline.area()));
    let mut best = (0, vec![Vec::new(); kinds.len()]);
    for turns in choices {
        let (mut low, mut high) = (best.0, limit);
        while low < high {
            let middle = (low + high).div_ceil(2);
            match mixed(ground, kinds, middle, turns, &order) {
                Some(found) => (low, best) = (middle, (middle, found)),
                None => high = middle - 1,
            }
        }
    }
    best
}

pub fn pack(ground: &Ground, kinds: &[Kind], most: usize, effort: Effort) -> (usize, Vec<Vec<Place>>) {
    let is_usable = ground.low.iter().chain(&ground.high).all(|value| value.is_finite()) && ground.gap.is_finite();
    if !is_usable || kinds.is_empty() || most == 0 || kinds.iter().any(|kind| !kind.outline.is_finite() || kind.quantity == 0 || kind.outline.area() < 0.25) {
        return (0, vec![Vec::new(); kinds.len()]);
    }
    let [kind] = kinds else { return different(ground, kinds, most, effort) };
    let mut found = alike(ground, &kind.outline, most.saturating_mul(kind.quantity), effort);
    let units = found.len() / kind.quantity;
    found.truncate(units * kind.quantity);
    (units, vec![found])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ground(size: f64, obstacles: Vec<Obstacle>) -> Ground {
        Ground { low: [4.0; 2], high: [size - 4.0; 2], obstacles, gap: 4.0 }
    }

    fn shapes() -> Vec<Outline> {
        let triangle = Outline::around(&[[-15.0, -10.0], [17.0, -10.0], [2.0, 24.0]]);
        let round = Outline { reach: [13.0; DIRECTIONS] };
        let slanted = Outline::rectangle([46.0, 11.0]).turned(5).moved([3.0, -8.0]);
        vec![Outline::rectangle([30.0, 20.0]), triangle, round, slanted, Outline::rectangle([62.0, 58.0])]
    }

    fn check(ground: &Ground, kinds: &[Kind], found: &[Vec<Place>]) {
        let all: Vec<(&Outline, Place)> = kinds.iter().zip(found).flat_map(|(kind, places)| places.iter().map(|place| (&kind.outline, *place))).collect();
        for (index, (outline, place)) in all.iter().enumerate() {
            let own = outline.turned(place.steps);
            assert!(place.at[0] - own.left() >= ground.low[0] - 1e-6 && place.at[0] + own.right() <= ground.high[0] + 1e-6);
            assert!(place.at[1] - own.front() >= ground.low[1] - 1e-6 && place.at[1] + own.back() <= ground.high[1] + 1e-6);
            for other in &all[index + 1..] {
                assert!(is_separate((outline, *place), *other, ground.gap), "{place:?} {other:?}");
            }
            for obstacle in &ground.obstacles {
                assert!(is_separate((&obstacle.outline, Place { at: [0.0; 2], steps: 0 }), (outline, *place), ground.gap));
            }
        }
    }

    #[test]
    fn nothing_touches_and_the_same_input_gives_the_same_plate() {
        let tower = Obstacle { outline: Outline::rectangle([41.0, 41.0]).moved([230.0, 30.0]) };
        for obstacles in [vec![], vec![tower]] {
            for outline in shapes() {
                for effort in [Effort::Quick, Effort::Best] {
                    let ground = ground(260.0, obstacles.clone());
                    let kinds = [Kind { outline, quantity: 1 }];
                    let (count, found) = pack(&ground, &kinds, 500, effort);
                    assert!(count > 0 && count == found[0].len());
                    check(&ground, &kinds, &found);
                    assert_eq!(pack(&ground, &kinds, 500, effort).1, found);
                }
            }
        }
    }

    #[test]
    fn a_grid_is_never_beaten_and_turning_helps() {
        let count = |outline: Outline| pack(&ground(260.0, vec![]), &[Kind { outline, quantity: 1 }], 500, Effort::Quick).0;
        assert_eq!(count(Outline::rectangle([38.0, 38.0])), 36);
        assert_eq!(count(Outline::rectangle([38.0, 38.0]).turned(9)), 36);
        assert!(count(Outline { reach: [13.0; DIRECTIONS] }) > 64);
        assert_eq!(count(Outline::rectangle([253.0, 10.0])), 0);
        assert_eq!(count(Outline { reach: [f64::NAN; DIRECTIONS] }), 0);
    }

    #[test]
    fn units_of_several_pieces_stay_whole() {
        let ground = ground(180.0, vec![]);
        let kinds = [Kind { outline: Outline::rectangle([44.0, 45.0]), quantity: 1 }, Kind { outline: Outline { reach: [6.0; DIRECTIONS] }, quantity: 4 }];
        let (count, found) = pack(&ground, &kinds, 500, Effort::Quick);
        assert!(count >= 6, "{count}");
        assert_eq!((found[0].len(), found[1].len()), (count, 4 * count));
        check(&ground, &kinds, &found);
        assert_eq!(pack(&ground, &kinds, 2, Effort::Quick).0, 2);
    }
}
