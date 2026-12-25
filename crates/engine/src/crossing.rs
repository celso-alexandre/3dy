use std::collections::{BTreeMap, HashMap};

use crate::checks::distance;
use crate::gcode::{Kind, NO_OBJECT, Segment, Share, Sliced};

const CELL: f32 = 1.0;
const DEEP: f32 = 0.5;
const USUAL_WIDTH: f32 = 0.42;
const LEAST_LINES: usize = 4;
const SAME_HEIGHT: f32 = 0.005;
const MOST_STEPS: usize = 4096;
const OVERLAP: f32 = 0.02;
const SEVERAL_LAYERS: usize = 3;
const USUAL_HEIGHT: f32 = 0.2;
const USUAL_NOZZLE: f32 = 4.0;
const HEAD_CELL: f32 = 1.0;
const HEAD_STEP: f32 = 2.0;
const HEAD_DOUBT: f32 = 2.0;
const MOST_HEAD: f32 = 120.0;
const MOST_CELLS: usize = 1024;
const FAR: f32 = 1e9;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Body {
    Tower,
    Piece(u16),
    Unnamed,
    Support,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Crossing {
    pub first: Body,
    pub second: Body,
    pub spot: [f32; 3],
    pub lines: usize,
    pub layers: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Meetings {
    pub crossed: Vec<Crossing>,
    pub touched: Option<Crossing>,
    pub hit_by_head: Vec<Crossing>,
}

#[derive(Clone, Copy)]
struct Area {
    low: [f32; 2],
    high: [f32; 2],
}

impl Area {
    fn of(segment: &Segment) -> Self {
        let edge = |pick: fn(f32, f32) -> f32| [0, 1].map(|axis| pick(segment.from[axis], segment.to[axis]));
        Self { low: edge(f32::min), high: edge(f32::max) }
    }

    fn grow(&mut self, other: &Self) {
        for axis in 0..2 {
            self.low[axis] = self.low[axis].min(other.low[axis]);
            self.high[axis] = self.high[axis].max(other.high[axis]);
        }
    }

    fn common(&self, other: &Self) -> Option<Self> {
        let low = [0, 1].map(|axis| self.low[axis].max(other.low[axis]) - USUAL_WIDTH);
        let high = [0, 1].map(|axis| self.high[axis].min(other.high[axis]) + USUAL_WIDTH);
        (low[0] < high[0] && low[1] < high[1]).then_some(Self { low, high })
    }

    fn meets(&self, other: &Self) -> bool {
        (0..2).all(|axis| self.low[axis] <= other.high[axis] && self.high[axis] >= other.low[axis])
    }
}

fn body(segment: &Segment) -> Option<Body> {
    match (segment.kind.share(), segment.kind, segment.object) {
        (Share::Tower, _, _) => Some(Body::Tower),
        (Share::Piece, Kind::Brim | Kind::Skirt, _) | (Share::Piece, Kind::Other, NO_OBJECT) => None,
        (Share::Piece, _, NO_OBJECT) => Some(Body::Unnamed),
        (Share::Piece, _, object) => Some(Body::Piece(object)),
        (Share::Support, _, _) => Some(Body::Support),
        _ => None,
    }
}

fn width(segment: &Segment) -> f32 {
    if segment.width == 0 { USUAL_WIDTH } else { f32::from(segment.width) / 1000.0 }
}

fn cells(segment: &Segment, common: &Area, mut visit: impl FnMut((i32, i32))) {
    let along = [segment.to[0] - segment.from[0], segment.to[1] - segment.from[1]];
    let steps = ((along[0].hypot(along[1]) / (CELL * 0.5)).ceil() as usize).clamp(1, MOST_STEPS);
    let mut last = None;
    for step in 0..=steps {
        let share = step as f32 / steps as f32;
        let point = [0, 1].map(|axis| segment.from[axis] + along[axis] * share);
        let is_inside = (0..2).all(|axis| (common.low[axis] - CELL..=common.high[axis] + CELL).contains(&point[axis]));
        let cell = ((point[0] / CELL).floor() as i32, (point[1] / CELL).floor() as i32);
        if is_inside && last.replace(cell) != Some(cell) {
            visit(cell);
        }
    }
}

fn crossed(first: &[&Segment], second: &[&Segment], common: &Area, reach: &dyn Fn(f32) -> f32) -> (usize, [f32; 2]) {
    let mut known: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
    for (index, segment) in first.iter().enumerate() {
        cells(segment, common, |cell| known.entry(cell).or_default().push(index as u32));
    }
    let (mut count, mut spot) = (0, [0.0; 2]);
    for segment in second {
        let mut is_crossed = false;
        cells(segment, common, |(column, row)| {
            for cell in (-1..=1).flat_map(|x| (-1..=1).map(move |y| (column + x, row + y))) {
                let near = || known.get(&cell).into_iter().flatten().map(|index| first[*index as usize]);
                is_crossed = is_crossed || near().any(|other| distance(segment, other) < reach((width(segment) + width(other)) / 2.0));
            }
        });
        if is_crossed {
            if count == 0 {
                spot = [0, 1].map(|axis| ((segment.from[axis] + segment.to[axis]) / 2.0).clamp(common.low[axis], common.high[axis]));
            }
            count += 1;
        }
    }
    (count, spot)
}

fn heights(sliced: &Sliced) -> Vec<(f32, Vec<&[Segment]>)> {
    let mut ordered: Vec<usize> = (0..sliced.layers.len()).collect();
    ordered.sort_by(|a, b| sliced.layers[*a].z.total_cmp(&sliced.layers[*b].z));
    let mut found: Vec<(f32, Vec<&[Segment]>)> = Vec::new();
    for index in ordered {
        let z = sliced.layers[index].z;
        match found.last_mut().filter(|(known, _)| (z - *known).abs() < SAME_HEIGHT) {
            Some((_, layers)) => layers.push(sliced.layer(index)),
            None => found.push((z, vec![sliced.layer(index)])),
        }
    }
    found
}

fn deep(width: f32) -> f32 {
    width * DEEP
}

fn touching(width: f32) -> f32 {
    width - OVERLAP
}

fn is_asked((first, second): (Body, Body)) -> bool {
    match (first, second) {
        (Body::Tower, _) | (Body::Piece(_), Body::Piece(_)) => true,
        _ => false,
    }
}

fn ordered(first: Body, second: Body) -> (Body, Body) {
    if first < second { (first, second) } else { (second, first) }
}

#[derive(Default)]
struct Found {
    deep: BTreeMap<(Body, Body), Crossing>,
    touched: Option<Crossing>,
}

impl Found {
    fn is_done(&self, pair: (Body, Body)) -> bool {
        let needed = if pair.1 == Body::Support { SEVERAL_LAYERS } else { 1 };
        self.deep.get(&pair).is_some_and(|known| known.lines >= LEAST_LINES && known.layers >= needed)
    }

    fn compare(&mut self, (first, second): (Body, Body), (own, other): (&[&Segment], &[&Segment]), common: &Area, z: f32) {
        if own.is_empty() || other.is_empty() {
            return;
        }
        let crossing = |([x, y], lines): ([f32; 2], usize)| Crossing { first, second, spot: [x, y, z], lines, layers: 0 };
        let (lines, spot) = crossed(own, other, common, &deep);
        if lines > 0 {
            let known = self.deep.entry((first, second)).or_insert(crossing((spot, 0)));
            (known.lines, known.layers) = (known.lines + lines, known.layers + 1);
        } else if second == Body::Support && self.touched.is_none() {
            let (lines, spot) = crossed(own, other, common, &touching);
            self.touched = (lines > 0).then(|| crossing((spot, lines)));
        }
    }

    fn by_layer(&mut self, sliced: &Sliced) {
        for (z, layers) in heights(sliced) {
            let printed = || layers.iter().flat_map(|layer| layer.iter()).filter_map(|segment| Some((body(segment)?, segment)));
            let mut areas: BTreeMap<Body, Area> = BTreeMap::new();
            let mut last: Option<(Body, Area)> = None;
            for (body, segment) in printed() {
                let area = Area::of(segment);
                match &mut last {
                    Some((known, whole)) if *known == body => whole.grow(&area),
                    _ => {
                        if let Some((known, whole)) = last.replace((body, area)) {
                            areas.entry(known).and_modify(|own| own.grow(&whole)).or_insert(whole);
                        }
                    }
                }
            }
            if let Some((known, whole)) = last {
                areas.entry(known).and_modify(|own| own.grow(&whole)).or_insert(whole);
            }
            let mut sorted: Vec<(Body, Area)> = areas.into_iter().collect();
            sorted.sort_by(|a, b| a.1.low[0].total_cmp(&b.1.low[0]));
            let mut near: Vec<((Body, Body), Area)> = Vec::new();
            for (index, (first, area)) in sorted.iter().enumerate() {
                for (second, other) in sorted[index + 1..].iter().take_while(|(_, other)| other.low[0] <= area.high[0] + USUAL_WIDTH) {
                    let pair = ordered(*first, *second);
                    if let Some(common) = area.common(other).filter(|_| is_asked(pair) && !self.is_done(pair)) {
                        near.push((pair, common));
                    }
                }
            }
            if near.is_empty() {
                continue;
            }
            let mut lines: Vec<(Vec<&Segment>, Vec<&Segment>)> = vec![Default::default(); near.len()];
            let mut wanted: BTreeMap<Body, Vec<(usize, bool)>> = BTreeMap::new();
            for (index, ((first, second), _)) in near.iter().enumerate() {
                wanted.entry(*first).or_default().push((index, true));
                wanted.entry(*second).or_default().push((index, false));
            }
            for (body, segment) in printed() {
                let Some(pairs) = wanted.get(&body) else { continue };
                let area = Area::of(segment);
                for (index, is_first) in pairs.iter().filter(|(index, _)| near[*index].1.meets(&area)) {
                    if *is_first { lines[*index].0.push(segment) } else { lines[*index].1.push(segment) }
                }
            }
            for ((pair, common), (own, other)) in near.iter().zip(&lines) {
                self.compare(*pair, (own, other), common, z);
            }
        }
    }
}

struct Whole<'a> {
    object: u16,
    area: Area,
    order: [usize; 2],
    layers: Vec<(f32, f32, Vec<&'a Segment>)>,
}

impl Whole<'_> {
    fn top(&self) -> f32 {
        self.layers.iter().map(|(_, top, _)| *top).fold(0.0, f32::max)
    }
}

fn wholes(sliced: &Sliced) -> Vec<Whole<'_>> {
    let mut order: BTreeMap<u16, [usize; 2]> = BTreeMap::new();
    for index in 0..sliced.layers.len() {
        for segment in sliced.layer(index) {
            if let Some(Body::Piece(object)) = body(segment) {
                order.entry(object).and_modify(|own| own[1] = index).or_insert([index, index]);
            }
        }
    }
    let is_alone = |own: &[usize; 2]| order.values().filter(|other| other[0] <= own[1] && other[1] >= own[0]).count() == 1;
    if order.len() < 2 || !order.values().any(is_alone) {
        return Vec::new();
    }
    let mut found: BTreeMap<u16, Whole> = BTreeMap::new();
    for (index, layer) in sliced.layers.iter().enumerate() {
        for segment in sliced.layer(index) {
            let Some(Body::Piece(object)) = body(segment) else { continue };
            let area = Area::of(segment);
            let whole = found.entry(object).or_insert_with(|| Whole { object, area, order: order[&object], layers: Vec::new() });
            whole.area.grow(&area);
            let height = if layer.height > 0.0 { layer.height } else { USUAL_HEIGHT };
            match whole.layers.last_mut().filter(|(_, top, _)| *top == layer.z) {
                Some((_, _, lines)) => lines.push(segment),
                None => whole.layers.push((layer.z - height, layer.z, vec![segment])),
            }
        }
    }
    found.into_values().collect()
}

struct Head {
    radius: f32,
    height: f32,
}

impl Head {
    fn of(sliced: &Sliced) -> Option<Self> {
        let value = |keys: &[&str]| keys.iter().find_map(|key| sliced.numbers(key).first().copied()).filter(|value| *value > 0.0).map(|value| value as f32);
        let radius = value(&["extruder_clearance_max_radius", "extruder_clearance_radius"])?;
        Some(Self { radius: (radius - HEAD_DOUBT).min(MOST_HEAD), height: value(&["nozzle_height"]).unwrap_or(USUAL_NOZZLE) })
    }

    fn hits(&self, standing: &Whole, printed: &Whole) -> Option<[f32; 3]> {
        let reach = self.radius;
        let is_far = (0..2).any(|axis| standing.area.low[axis] - printed.area.high[axis] > reach || printed.area.low[axis] - standing.area.high[axis] > reach);
        if is_far || standing.top() <= self.height {
            return None;
        }
        let low = [0, 1].map(|axis| standing.area.low[axis].min(printed.area.low[axis]) - HEAD_CELL);
        let size = [0, 1].map(|axis| (((standing.area.high[axis].max(printed.area.high[axis]) - low[axis]) / HEAD_CELL).ceil() as usize + 2).min(MOST_CELLS));
        let cell = |point: [f32; 2]| [0, 1].map(|axis| (((point[axis] - low[axis]) / HEAD_CELL).max(0.0) as usize).min(size[axis] - 1));
        let mut tops = vec![f32::MIN; size[0] * size[1]];
        for (_, top, lines) in &standing.layers {
            lines.iter().for_each(|segment| along(segment, |point| {
                let [x, y] = cell(point);
                tops[y * size[0] + x] = tops[y * size[0] + x].max(*top);
            }));
        }
        let mut lowest = vec![f32::MAX; size[0] * size[1]];
        for (_, top, lines) in &printed.layers {
            lines.iter().for_each(|segment| along(segment, |point| {
                let [x, y] = cell(point);
                lowest[y * size[0] + x] = lowest[y * size[0] + x].min(*top);
            }));
        }
        let mut steps: Vec<i32> = lowest.iter().filter(|z| **z < f32::MAX).map(|z| (z / HEAD_STEP).floor() as i32).collect();
        steps.sort_unstable();
        steps.dedup();
        for step in steps {
            let over = (step + 1) as f32 * HEAD_STEP + self.height;
            if over >= standing.top() {
                break;
            }
            let away = distances(&tops.iter().map(|top| *top > over).collect::<Vec<_>>(), size);
            let found = (0..lowest.len()).filter(|at| lowest[*at] < f32::MAX && (lowest[*at] / HEAD_STEP).floor() as i32 == step).min_by(|a, b| away[*a].total_cmp(&away[*b]));
            if let Some(at) = found.filter(|at| away[*at].sqrt() * HEAD_CELL < reach) {
                return Some([low[0] + ((at % size[0]) as f32 + 0.5) * HEAD_CELL, low[1] + ((at / size[0]) as f32 + 0.5) * HEAD_CELL, lowest[at]]);
            }
        }
        None
    }
}

fn along(segment: &Segment, mut visit: impl FnMut([f32; 2])) {
    let way = [segment.to[0] - segment.from[0], segment.to[1] - segment.from[1]];
    let steps = ((way[0].hypot(way[1]) / (HEAD_CELL * 0.5)).ceil() as usize).clamp(1, MOST_STEPS);
    (0..=steps).for_each(|step| visit([0, 1].map(|axis| segment.from[axis] + way[axis] * step as f32 / steps as f32)));
}

fn distances(is_there: &[bool], [wide, deep]: [usize; 2]) -> Vec<f32> {
    let mut away: Vec<f32> = is_there.iter().map(|is_there| if *is_there { 0.0 } else { FAR }).collect();
    let mut line = Vec::new();
    for row in 0..deep {
        line.clear();
        line.extend_from_slice(&away[row * wide..(row + 1) * wide]);
        away[row * wide..(row + 1) * wide].copy_from_slice(&nearest(&line));
    }
    for column in 0..wide {
        line.clear();
        line.extend((0..deep).map(|row| away[row * wide + column]));
        nearest(&line).into_iter().enumerate().for_each(|(row, value)| away[row * wide + column] = value);
    }
    away
}

fn nearest(line: &[f32]) -> Vec<f32> {
    let meet = |a: usize, b: usize| ((line[b] + (b * b) as f32) - (line[a] + (a * a) as f32)) / (2 * (b - a)) as f32;
    let (mut lowest, mut from): (Vec<usize>, Vec<f32>) = (vec![0], vec![f32::MIN]);
    for at in 1..line.len() {
        while from.len() > 1 && meet(lowest[lowest.len() - 1], at) <= from[from.len() - 1] {
            lowest.pop();
            from.pop();
        }
        from.push(meet(lowest[lowest.len() - 1], at));
        lowest.push(at);
    }
    let mut own = 0;
    (0..line.len()).map(|at| {
        while own + 1 < lowest.len() && from[own + 1] < at as f32 {
            own += 1;
        }
        let side = at as f32 - lowest[own] as f32;
        side * side + line[lowest[own]]
    }).collect()
}

pub fn meetings(sliced: &Sliced) -> Meetings {
    let mut found = Found::default();
    found.by_layer(sliced);
    let wholes = wholes(sliced);
    let head = Head::of(sliced);
    let mut hit_by_head = Vec::new();
    for (first, second) in wholes.iter().flat_map(|first| wholes.iter().map(move |second| (first, second))).filter(|(first, second)| first.order[1] < second.order[0]) {
        let pair = ordered(Body::Piece(first.object), Body::Piece(second.object));
        if let Some(common) = first.area.common(&second.area) {
            for (low, high, lines) in &first.layers {
                if found.is_done(pair) {
                    break;
                }
                let inside = |lines: &[&'_ Segment]| lines.iter().any(|segment| common.meets(&Area::of(segment)));
                let own: Vec<&Segment> = lines.iter().copied().filter(|segment| common.meets(&Area::of(segment))).collect();
                for (_, top, others) in second.layers.iter().filter(|(bottom, top, _)| *bottom + SAME_HEIGHT < *high && *top > *low + SAME_HEIGHT) {
                    if !own.is_empty() && inside(others) {
                        if pair.0 == Body::Piece(first.object) { found.compare(pair, (&own, others), &common, *top) } else { found.compare(pair, (others, &own), &common, *top) }
                    }
                }
            }
        }
        let is_crossed = found.deep.contains_key(&pair);
        if let Some(spot) = head.as_ref().filter(|_| !is_crossed).and_then(|head| head.hits(first, second)) {
            hit_by_head.push(Crossing { first: Body::Piece(first.object), second: Body::Piece(second.object), spot, lines: 0, layers: 0 });
        }
    }
    let is_real = |crossing: &Crossing| crossing.lines >= LEAST_LINES && (crossing.second != Body::Support || crossing.layers >= SEVERAL_LAYERS);
    let (crossed, slight): (Vec<Crossing>, Vec<Crossing>) = found.deep.into_values().partition(is_real);
    let slight = slight.into_iter().find(|crossing| crossing.second == Body::Support);
    let is_supported = crossed.iter().any(|crossing| crossing.second == Body::Support);
    Meetings { crossed, touched: slight.or(found.touched).filter(|_| !is_supported), hit_by_head }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gcode::Layer;

    fn crossings(sliced: &Sliced) -> Vec<Crossing> {
        meetings(sliced).crossed
    }

    type Square = ([f32; 2], f32, Kind, u16);

    fn sliced(layers: &[(f32, &[Square])]) -> Sliced {
        let mut made = Sliced::default();
        for (z, squares) in layers {
            made.layers.push(Layer { z: *z, height: 0.2, first: made.segments.len() });
            for ([x, y], side, kind, object) in *squares {
                let mut line = |from: [f32; 2], to: [f32; 2]| made.segments.push(Segment { from, to, z: *z, width: 420, object: *object, kind: *kind, tool: 0 });
                let corners = [[*x, *y], [x + side, *y], [x + side, y + side], [*x, y + side]];
                (0..4).for_each(|corner| line(corners[corner], corners[(corner + 1) % 4]));
                let rows = (side / 2.0) as usize;
                (1..rows).for_each(|row| line([*x, y + row as f32 * 2.0], [x + side, y + row as f32 * 2.0]));
            }
        }
        made
    }

    #[test]
    fn a_tower_or_piece_through_a_piece_is_found_on_any_layer() {
        let piece = ([10.0, 10.0], 30.0, Kind::OuterWall, 0);
        let beside = ([60.0, 10.0], 10.0, Kind::Tower, NO_OBJECT);
        let through = ([30.0, 20.0], 25.0, Kind::Tower, NO_OBJECT);
        let other = ([35.0, 12.0], 30.0, Kind::SparseInfill, 1);
        assert!(crossings(&sliced(&[(0.2, &[piece, beside]), (0.4, &[piece, beside])])).is_empty());
        let found = crossings(&sliced(&[(0.2, &[piece, beside]), (0.4, &[piece, through])]));
        assert!(matches!(&found[..], [one] if one.first == Body::Tower && one.second == Body::Piece(0) && one.spot[2] == 0.4), "{found:?}");
        assert!((29.0..41.0).contains(&found[0].spot[0]) && (19.0..41.0).contains(&found[0].spot[1]), "{found:?}");
        let found = crossings(&sliced(&[(0.2, &[piece]), (0.4, &[piece, other])]));
        assert!(matches!(&found[..], [one] if (one.first, one.second) == (Body::Piece(0), Body::Piece(1))), "{found:?}");
        let small_inside = ([15.1, 15.1], 8.0, Kind::Tower, NO_OBJECT);
        assert_eq!(crossings(&sliced(&[(0.2, &[piece, small_inside])])).len(), 1);
    }

    #[test]
    fn a_sheet_of_many_pieces_takes_no_time() {
        let square = |index: u16| ([f32::from(index % 30) * 8.0, f32::from(index / 30) * 8.0], 7.0, Kind::OuterWall, index);
        let row: Vec<Square> = (0..900).map(square).collect();
        let layers: Vec<(f32, &[Square])> = (1..200).map(|layer| (layer as f32 * 0.2, &row[..])).collect();
        let sliced = sliced(&layers);
        let started = std::time::Instant::now();
        assert!(crossings(&sliced).is_empty());
        assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    }

    #[test]
    fn pieces_printed_one_after_the_other_are_compared_at_the_same_height() {
        let (first, second) = (([10.0, 10.0], 30.0, Kind::OuterWall, 0), ([30.0, 20.0], 30.0, Kind::OuterWall, 1));
        let away = ([80.0, 20.0], 30.0, Kind::OuterWall, 1);
        assert_eq!(crossings(&sliced(&[(0.2, &[first]), (0.4, &[first]), (0.2, &[second]), (0.4, &[second])])).len(), 1);
        assert!(crossings(&sliced(&[(0.2, &[first]), (0.4, &[first]), (0.2, &[away]), (0.4, &[away])])).is_empty());
    }

    #[test]
    fn what_is_normal_is_not_an_alarm() {
        let piece = ([10.0, 10.0], 30.0, Kind::OuterWall, 0);
        for (kind, object, at) in [
            (Kind::Brim, NO_OBJECT, [35.0, 10.0]),
            (Kind::Skirt, 1, [35.0, 10.0]),
            (Kind::Support, 1, [35.0, 10.0]),
            (Kind::Purge, NO_OBJECT, [20.0, 20.0]),
            (Kind::Start, NO_OBJECT, [20.0, 20.0]),
            (Kind::OuterWall, 0, [20.0, 20.0]),
            (Kind::OuterWall, 1, [40.42, 10.0]),
            (Kind::OuterWall, 1, [40.3, 10.0]),
            (Kind::Tower, NO_OBJECT, [40.5, 20.0]),
        ] {
            assert!(crossings(&sliced(&[(0.2, &[piece, (at, 20.0, kind, object)]), (0.4, &[piece])])).is_empty(), "{kind:?} {object} {at:?}");
        }
        let frame: Vec<Square> = vec![([10.0, 10.0], 80.0, Kind::OuterWall, 0)];
        let mut inside = sliced(&[(0.2, &frame)]);
        inside.segments.truncate(4);
        let own = sliced(&[(0.2, &[([30.0, 30.0], 20.0, Kind::OuterWall, 1)])]);
        inside.segments.extend(own.segments);
        assert!(crossings(&inside).is_empty() && crossings(&Sliced::default()).is_empty());
    }
    #[test]
    fn a_tower_in_a_support_stops_and_one_that_touches_only_warns() {
        let support = ([10.0, 10.0], 20.0, Kind::Support, 0);
        let layers = |tower: Square, count: usize| -> Meetings {
            let (both, alone) = ([support, tower], [support]);
            let all: Vec<(f32, &[Square])> = (0..6).map(|layer| (0.2 * (layer + 1) as f32, if layer < count { &both[..] } else { &alone[..] })).collect();
            meetings(&sliced(&all))
        };
        let through = ([20.0, 15.0], 20.0, Kind::Tower, NO_OBJECT);
        let found = layers(through, 6);
        assert!(matches!(&found.crossed[..], [one] if one.second == Body::Support && one.layers == SEVERAL_LAYERS) && found.touched.is_none(), "{found:?}");
        let found = layers(through, 2);
        assert!(found.crossed.is_empty() && found.touched.is_some_and(|one| one.second == Body::Support), "{found:?}");
        let found = layers(([30.35, 10.0], 20.0, Kind::Tower, NO_OBJECT), 6);
        assert!(found.crossed.is_empty() && found.touched.is_some(), "{found:?}");
        assert_eq!(layers(([30.5, 10.0], 20.0, Kind::Tower, NO_OBJECT), 6), Meetings::default());
    }

    #[test]
    fn the_head_does_not_run_into_a_finished_piece() {
        let print = |x: f32, first: f32, second: f32, by_layer: bool| {
            let square = |x: f32, object: u16| [([x, 10.0], 20.0, Kind::OuterWall, object)];
            let (one, other) = (square(10.0, 0), square(x, 1));
            let mut layers: Vec<(f32, &[Square])> = Vec::new();
            let steps = |height: f32| (1..=(height / 0.2).round() as usize).map(|step| step as f32 * 0.2);
            layers.extend(steps(first).map(|z| (z, &one[..])));
            layers.extend(steps(second).map(|z| (z, &other[..])));
            if by_layer {
                layers.sort_by(|a, b| a.0.total_cmp(&b.0));
            }
            let mut made = sliced(&layers);
            for (key, value) in [("extruder_clearance_radius", "65"), ("nozzle_height", "4")] {
                made.settings.insert(key.into(), value.into());
            }
            made
        };
        let near = meetings(&print(60.0, 20.0, 20.0, false));
        assert!(near.crossed.is_empty() && near.hit_by_head.len() == 1, "{near:?}");
        let [x, _, z] = near.hit_by_head[0].spot;
        assert!((59.0..81.0).contains(&x) && z < 0.3, "{near:?}");
        for (x, first, second, by_layer) in [(96.0, 20.0, 20.0, false), (60.0, 3.8, 40.0, false), (60.0, 20.0, 20.0, true)] {
            assert_eq!(meetings(&print(x, first, second, by_layer)), Meetings::default(), "{x} {first} {second} {by_layer}");
        }
        let mut unknown = print(60.0, 20.0, 20.0, false);
        unknown.settings.clear();
        assert_eq!(meetings(&unknown), Meetings::default());
    }

    #[test]
    fn pieces_one_after_the_other_with_other_layers_are_compared_over_their_height() {
        let (first, second) = ([([10.0, 10.0], 30.0, Kind::OuterWall, 1)], [([30.0, 20.0], 30.0, Kind::OuterWall, 0)]);
        let layers: Vec<(f32, &[Square])> = vec![(0.2, &first), (0.4, &first), (0.6, &first), (0.28, &second), (0.56, &second)];
        assert_eq!(crossings(&sliced(&layers)).len(), 1);
    }

    #[test]
    fn distances_are_the_shortest_ones() {
        let mut is_there = vec![false; 12 * 9];
        [(2, 3), (10, 7), (5, 0)].iter().for_each(|(x, y)| is_there[y * 12 + x] = true);
        for (at, found) in distances(&is_there, [12, 9]).into_iter().enumerate() {
            let away = |(x, y): (f32, f32)| ((at % 12) as f32 - x).powi(2) + ((at / 12) as f32 - y).powi(2);
            let wanted = [(2.0, 3.0), (10.0, 7.0), (5.0, 0.0)].map(away).into_iter().fold(f32::MAX, f32::min);
            assert!((found - wanted).abs() < 1e-2, "{at} {found} {wanted}");
        }
    }
}
