use std::cmp::Reverse;
use std::collections::hash_map::Entry;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::sync::atomic::AtomicBool;

use crate::Point;
use crate::depth::{FAR, distances};
use crate::grid::Grid;
use crate::regions::{Meeting, Regions, around};

const FRAGILE: f64 = 3.0;
const NOZZLE: f64 = 0.8;
const DOUBTFUL: f64 = 4.5;
const NECK: f64 = 6.0;
const NECK_SHARE: f64 = 0.25;
const HEAD: f64 = 10.0;
const HIGH: f64 = 0.35;
const LONGEST_BRACE: f64 = 12.0;
const FLAT_ENOUGH: f32 = 0.8;
const SMALLEST_CORE: f64 = 3.0;
const SMALLEST_PIECE: f64 = 20.0;
const SMALLEST_SHARE: f64 = 0.003;
const CARRIES: f64 = 0.6;
const WAIST_HOLDS: f64 = 5.0;
const WAIST_SHARE: f64 = 0.03;
const LEAST_BODY: f64 = 0.1;
const WIDE_SEAM: f64 = 1.5;
const THIN: f64 = 1.2;
const BARS: [f64; 2] = [2.0, 3.2];
const SMALLEST_BAR: f64 = 4.0;
const SHORTEST_BAR: f64 = 2.0;
const BAR_STICKS_OUT: f64 = 1.5;
const ROD_STICKS_OUT: f64 = 4.0;
const SHEET_STICKS_OUT: f64 = 1.5;
const THINNEST_BAR: f64 = 0.4;
const ROD_LENGTH: f64 = 6.0;
const PATH_STEP: f64 = 1.0;
const ROD_SECTION: f64 = 8.0;
const SMALLEST_CONTACT: f64 = 0.8;
const MOST_BARS: usize = 3;
const SMALLEST_THIN: f64 = 25.0;
const MOST_JOINTS: usize = 40;
const MOST_THIN: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Risk {
    NotPrinted,
    Fragile,
    Doubtful,
}

#[derive(Clone, Debug)]
pub struct Joint {
    pub width: f64,
    pub section: f64,
    pub center: Point,
    pub ends: [Point; 2],
    pub holds: f64,
    pub held_volume: f64,
    pub is_neck: bool,
    pub is_across_layers: bool,
}

#[derive(Clone, Debug)]
pub struct Thin {
    pub width: f64,
    pub volume: f64,
    pub center: Point,
    pub size: Point,
}

#[derive(Clone, Debug)]
pub struct Report {
    pub cell: f64,
    pub low: Point,
    pub size: Point,
    pub volume: f64,
    pub joints: Vec<Joint>,
    pub waist: Option<Waist>,
    pub bars: Vec<Bar>,
    pub thin: Vec<Thin>,
}

#[derive(Clone, Debug)]
pub struct Waist {
    pub width: f64,
    pub holds: f64,
    pub center: Point,
}

#[derive(Clone, Debug)]
pub struct Bar {
    pub sticks_out: f64,
    pub is_held_at_both_ends: bool,
    pub width: f64,
    pub length: f64,
    pub center: Point,
    pub path: Vec<Point>,
}

impl Joint {
    pub fn needed(&self) -> f64 {
        if self.is_neck { NECK.max(NECK_SHARE * self.holds) } else { FRAGILE }
    }

    pub fn path(&self) -> Vec<Point> {
        let mut path = vec![self.ends[0]];
        for point in [self.center, self.ends[1]] {
            if path.last().is_some_and(|last| away(*last, point) > 0.3) {
                path.push(point);
            }
        }
        path
    }

    fn badness(&self) -> f64 {
        self.width / self.needed()
    }

    pub fn risk(&self) -> Risk {
        if self.width < NOZZLE {
            Risk::NotPrinted
        } else if self.width < self.needed() {
            Risk::Fragile
        } else {
            Risk::Doubtful
        }
    }

    pub fn brace_width(&self) -> f64 {
        if self.is_neck { self.needed() + 0.6 } else { (1.4 * self.width).max(FRAGILE + 0.6) }
    }
}

impl Report {
    pub fn is_weak(&self) -> bool {
        self.joints.iter().any(|joint| joint.risk() < Risk::Doubtful)
    }
}

struct Finder<'a> {
    grid: &'a Grid,
    depths: Vec<f32>,
    regions: Regions,
    volume: f64,
}

fn away(first: Point, second: Point) -> f64 {
    (0..3).map(|axis| (first[axis] - second[axis]).powi(2)).sum::<f64>().sqrt()
}

impl Finder<'_> {
    fn width(&self, depth: f32) -> f64 {
        (2.0 * f64::from(depth) - 1.0).max(1.0) * self.grid.cell
    }

    fn uphill(&self, start: usize, region: u32, wanted: f64) -> Point {
        let steps = around(self.grid.count);
        let mut at = start;
        let from = self.grid.point(start);
        if self.regions.labels[start] != region {
            let near = steps.iter().filter_map(|step| start.checked_add_signed(*step));
            let near = near.filter(|cell| self.regions.labels.get(*cell) == Some(&region));
            at = near.max_by(|first, second| self.depths[*first].total_cmp(&self.depths[*second])).unwrap_or(start);
        }
        let least = FLAT_ENOUGH * self.depths[at];
        let mut seen = HashSet::from([at]);
        let mut waiting = VecDeque::from([at]);
        while let Some(cell) = waiting.pop_front() {
            if self.depths[cell] > self.depths[at] {
                at = cell;
            }
            if self.width(self.depths[at]) >= wanted {
                break;
            }
            for next in steps.iter().filter_map(|step| cell.checked_add_signed(*step)) {
                let is_own = self.regions.labels.get(next) == Some(&region) && self.depths[next] >= least;
                if is_own && away(self.grid.point(next), from) < LONGEST_BRACE && seen.insert(next) {
                    waiting.push_back(next);
                }
            }
        }
        self.grid.point(at)
    }

    fn held(&self, meeting: &Meeting) -> f64 {
        let cells: u64 = meeting.smaller.iter().filter_map(|region| self.regions.cells.get(region)).sum();
        cells as f64 * self.grid.cell.powi(3)
    }

    fn joint(&self, between: [u32; 2], cell: usize, meeting: &Meeting, section: f64) -> Option<Joint> {
        let is_small = |region: u32| meeting.smaller.contains(&region);
        let [first, second] = between;
        let [held, holder] = if is_small(first) { [first, second] } else { [second, first] };
        let held_volume = self.held(meeting);
        if held_volume < SMALLEST_PIECE.max(SMALLEST_SHARE * self.volume) {
            return None;
        }
        let center = self.grid.point(cell);
        let width = self.width(self.depths[cell]);
        let mut joint = Joint {
            width,
            section,
            center,
            ends: [center; 2],
            holds: self.width(meeting.peaks[0]),
            held_volume,
            is_neck: false,
            is_across_layers: false,
        };
        let ends = |wanted: f64| [holder, held].map(|region| self.uphill(cell, region, wanted));
        let far = ends(NECK.max(2.0 * width));
        let rise = far[1][2] - far[0][2];
        joint.is_across_layers = rise.abs() >= 0.6 * away(far[0], far[1]);
        let is_high = center[2] - self.grid.low[2] >= HIGH * self.grid.size[2];
        let (upper, is_upper_held) = (if rise > 0.0 { meeting.peaks[0] } else { meeting.peaks[1] }, rise > 0.0);
        let head = self.width(upper);
        let has_body = is_upper_held || held_volume >= LEAST_BODY * self.volume;
        if joint.is_across_layers && is_high && has_body && head >= HEAD && width < NECK.max(NECK_SHARE * head) {
            joint.is_neck = true;
            joint.holds = head;
            if !is_upper_held {
                joint.held_volume = (self.volume - held_volume).max(held_volume);
            }
        }
        let whole = 2.0 * (section / std::f64::consts::PI).sqrt();
        if whole >= WIDE_SEAM * joint.needed() || !joint.is_neck && width >= DOUBTFUL {
            return None;
        }
        joint.ends = ends(joint.brace_width());
        Some(joint)
    }

    fn waist(&self) -> Option<Waist> {
        let borders = self.regions.borders(&self.depths, self.grid.count);
        let mut best: Option<Waist> = None;
        for meeting in &self.regions.meetings {
            let (width, holds) = (self.width(meeting.depth), self.width(meeting.peaks[0]));
            if holds < WAIST_HOLDS || self.held(meeting) < WAIST_SHARE * self.volume {
                continue;
            }
            let own = borders.iter().filter(|(between, _)| meeting.is_between(**between)).flat_map(|(_, cells)| cells);
            let Some((_, cell)) = own.max_by(|first, second| first.0.total_cmp(&second.0)) else { continue };
            if best.as_ref().is_none_or(|known| width / holds < known.width / known.holds) {
                best = Some(Waist { width, holds, center: self.grid.point(*cell as usize) });
            }
        }
        best
    }

    fn joints(&self) -> Vec<Joint> {
        let borders = self.regions.borders(&self.depths, self.grid.count);
        let mut found = Vec::new();
        for meeting in &self.regions.meetings {
            let best = self.width(meeting.depth);
            if best >= NECK.max(NECK_SHARE * self.width(meeting.peaks[1])) {
                continue;
            }
            let own = borders.iter().filter(|(between, _)| meeting.is_between(**between));
            let mut cells: Vec<(f32, u32, [u32; 2])> =
                own.flat_map(|(between, cells)| cells.iter().map(|(depth, cell)| (*depth, *cell, *between))).collect();
            let mut faces: Vec<u32> = cells.iter().map(|(_, cell, _)| *cell).collect();
            faces.sort_unstable();
            faces.dedup();
            let section = faces.len() as f64 * self.grid.cell.powi(2);
            cells.sort_by(|first, second| second.0.total_cmp(&first.0));
            let mut centers: Vec<Point> = Vec::new();
            for (depth, cell, between) in cells {
                let (width, point) = (self.width(depth), self.grid.point(cell as usize));
                if width < CARRIES * best {
                    break;
                }
                if centers.iter().all(|center| away(*center, point) > 1.5 * best.max(2.0)) {
                    centers.push(point);
                    found.extend(self.joint(between, cell as usize, meeting, section));
                }
            }
        }
        found.sort_by(|first, second| first.badness().total_cmp(&second.badness()));
        let mut joints: Vec<Joint> = Vec::new();
        for joint in found {
            if joints.len() < MOST_JOINTS && joints.iter().all(|known| away(known.center, joint.center) > known.width.max(2.0)) {
                joints.push(joint);
            }
        }
        joints
    }

    fn slender(&self, limit: f64, smallest: f64, clear: f64, threads: usize, stop: &AtomicBool) -> Option<Vec<(Vec<usize>, (f64, usize))>> {
        let core = |depth: &f32| self.width(*depth) >= limit;
        let start = self.depths.iter().map(|depth| if core(depth) { 0.0 } else { FAR }).collect();
        let mut from_core = distances(start, self.grid.count, threads, stop)?;
        let reach = (0.5 * limit / self.grid.cell + 1.0) as f32;
        let is_slender = |at: usize, from_core: &[f32]| self.depths[at] > 0.0 && from_core[at] > reach;
        let steps = around(self.grid.count);
        let mut found = Vec::new();
        for start in 0..from_core.len() {
            if !is_slender(start, &from_core) {
                continue;
            }
            let mut cells = vec![start];
            let (mut farthest, mut tip) = (from_core[start], start);
            from_core[start] = 0.0;
            let mut done = 0;
            while let Some(at) = cells.get(done).copied() {
                done += 1;
                for next in steps.iter().filter_map(|step| at.checked_add_signed(*step)) {
                    if next < from_core.len() && is_slender(next, &from_core) {
                        if from_core[next] > farthest {
                            (farthest, tip) = (from_core[next], next);
                        }
                        from_core[next] = 0.0;
                        cells.push(next);
                    }
                }
            }
            let sticks_out = f64::from(farthest) * self.grid.cell - 0.5 * limit;
            if sticks_out >= clear && cells.len() as f64 * self.grid.cell.powi(3) >= smallest {
                found.push((cells, (sticks_out, tip)));
            }
        }
        Some(found)
    }

    fn bar(&self, cells: &[usize], (sticks_out, tip): (f64, usize)) -> Option<Bar> {
        let steps = around(self.grid.count);
        let own: HashSet<usize> = cells.iter().copied().collect();
        let near = |at: usize| steps.iter().filter_map(move |step| at.checked_add_signed(*step)).filter(|cell| *cell < self.depths.len());
        let mut waiting: HashSet<usize> =
            cells.iter().copied().filter(|cell| near(*cell).any(|next| self.depths[next] > 0.0 && !own.contains(&next))).collect();
        let mut contacts: Vec<Vec<usize>> = Vec::new();
        for start in cells {
            if !waiting.remove(start) {
                continue;
            }
            let mut contact = vec![*start];
            let mut done = 0;
            while let Some(at) = contact.get(done).copied() {
                done += 1;
                contact.extend(near(at).filter(|next| waiting.remove(next)));
            }
            if contact.len() as f64 * self.grid.cell.powi(2) >= SMALLEST_CONTACT {
                contacts.push(contact);
            }
        }
        contacts.sort_by_key(|contact| Reverse(contact.len()));
        let from = contacts.first()?;
        let is_held_at_both_ends = contacts.len() > 1;
        let to: HashSet<usize> = contacts.get(1).map_or_else(|| HashSet::from([tip]), |contact| contact.iter().copied().collect());
        let rank = |cell: usize| (self.depths[cell] * 64.0) as u32;
        let mut before: HashMap<usize, usize> = from.iter().map(|cell| (*cell, *cell)).collect();
        let mut front: BinaryHeap<(u32, usize)> = from.iter().map(|cell| (rank(*cell), *cell)).collect();
        let mut end = None;
        while let Some((_, at)) = front.pop() {
            if to.contains(&at) {
                end = Some(at);
                break;
            }
            for next in near(at).filter(|next| own.contains(next)) {
                if let Entry::Vacant(place) = before.entry(next) {
                    place.insert(at);
                    front.push((rank(next), next));
                }
            }
        }
        let mut steps = vec![end?];
        while let Some(before) = steps.last().and_then(|at| before.get(at)).filter(|before| Some(*before) != steps.last()) {
            steps.push(*before);
        }
        let points: Vec<Point> = steps.iter().map(|cell| self.grid.point(*cell)).collect();
        let length = points.windows(2).map(|pair| away(pair[0], pair[1])).sum();
        let mut path = vec![points[0]];
        for point in &points {
            if path.last().is_some_and(|last| away(*last, *point) >= PATH_STEP) {
                path.push(*point);
            }
        }
        let (width, center) = if is_held_at_both_ends {
            let narrowest = steps.iter().copied().min_by(|first, second| self.depths[*first].total_cmp(&self.depths[*second]))?;
            (self.width(self.depths[narrowest]), self.grid.point(narrowest))
        } else {
            let mut widths: Vec<f32> = steps.iter().map(|cell| self.depths[*cell]).collect();
            widths.sort_by(f32::total_cmp);
            (self.width(widths[widths.len() / 3]), points[points.len() / 2])
        };
        let volume = cells.len() as f64 * self.grid.cell.powi(3);
        if !is_held_at_both_ends && (sticks_out < ROD_STICKS_OUT || length < ROD_LENGTH || volume > ROD_SECTION * length) {
            return None;
        }
        Some(Bar { sticks_out, is_held_at_both_ends, width, length, center, path })
    }

    fn box_of(&self, cells: &[usize]) -> (Point, Point) {
        let (mut low, mut high) = ([f64::MAX; 3], [f64::MIN; 3]);
        for point in cells.iter().map(|cell| self.grid.point(*cell)) {
            for axis in 0..3 {
                (low[axis], high[axis]) = (low[axis].min(point[axis]), high[axis].max(point[axis]));
            }
        }
        (low, high)
    }

    fn bars(&self, threads: usize, stop: &AtomicBool) -> Option<Vec<Bar>> {
        let mut bars: Vec<Bar> = Vec::new();
        for limit in BARS {
            let slender = self.slender(limit, SMALLEST_BAR, BAR_STICKS_OUT, threads, stop)?;
            let mut found: Vec<Bar> = slender.iter().filter_map(|(cells, sticks_out)| self.bar(cells, *sticks_out)).collect();
            found.retain(|bar| {
                let is_new = bars.iter().all(|known| away(known.center, bar.center) > known.length.max(2.0));
                is_new && bar.width < limit && bar.width >= THINNEST_BAR && bar.length >= SHORTEST_BAR
            });
            bars.append(&mut found);
        }
        bars.sort_by(|first, second| second.sticks_out.total_cmp(&first.sticks_out));
        bars.truncate(MOST_BARS);
        Some(bars)
    }

    fn thin(&self, threads: usize, stop: &AtomicBool) -> Option<Vec<Thin>> {
        let describe = |cells: Vec<usize>| {
            let deepest = cells.iter().copied().max_by(|first, second| self.depths[*first].total_cmp(&self.depths[*second]))?;
            let (low, high) = self.box_of(&cells);
            let cell = self.grid.cell;
            let average = cells.iter().map(|cell| f64::from(self.depths[*cell])).sum::<f64>() / cells.len() as f64;
            let width = ((4.0 * average - 1.0).max(1.0) * cell).min(self.width(self.depths[deepest]));
            let size = std::array::from_fn(|axis| high[axis] - low[axis] + cell);
            Some(Thin { width, volume: cells.len() as f64 * cell.powi(3), center: self.grid.point(deepest), size })
        };
        let slender = self.slender(THIN, SMALLEST_THIN, SHEET_STICKS_OUT, threads, stop)?;
        let mut found: Vec<Thin> = slender.into_iter().filter_map(|(cells, _)| describe(cells)).collect();
        found.sort_by(|first, second| second.volume.total_cmp(&first.volume));
        found.truncate(MOST_THIN);
        Some(found)
    }
}

pub fn find(grid: &Grid, threads: usize, stop: &AtomicBool) -> Option<Report> {
    let start = grid.cells.iter().map(|is_full| if *is_full { FAR } else { 0.0 }).collect();
    let depths = distances(start, grid.count, threads, stop)?;
    let fewest = (SMALLEST_CORE / grid.cell.powi(3)).max(1.0) as u32;
    let regions = Regions::new(&depths, grid.count, fewest, stop)?;
    let volume = regions.cells.values().sum::<u64>() as f64 * grid.cell.powi(3);
    let finder = Finder { grid, depths, regions, volume };
    let joints = finder.joints();
    let waist = finder.waist();
    let bars = finder.bars(threads, stop)?;
    let thin = finder.thin(threads, stop)?;
    Some(Report { cell: grid.cell, low: grid.low.map(|low| low + grid.cell), size: grid.size, volume, joints, waist, bars, thin })
}
