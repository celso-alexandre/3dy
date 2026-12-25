use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

const STEPS: f32 = 8.0;
const RISES: f32 = 1.2;

pub struct Meeting {
    pub depth: f32,
    pub smaller: Vec<u32>,
    pub larger: Vec<u32>,
    pub peaks: [f32; 2],
}

impl Meeting {
    pub fn is_between(&self, [first, second]: [u32; 2]) -> bool {
        let is_split = |one: u32, other: u32| self.smaller.contains(&one) && self.larger.contains(&other);
        is_split(first, second) || is_split(second, first)
    }
}

struct Group {
    peak: f32,
    cells: u32,
    regions: Vec<u32>,
}

pub struct Regions {
    pub labels: Vec<u32>,
    pub meetings: Vec<Meeting>,
    pub cells: BTreeMap<u32, u64>,
}

fn root(parents: &mut [u32], mut at: u32) -> u32 {
    while parents[at as usize] != at {
        let above = parents[parents[at as usize] as usize];
        parents[at as usize] = above;
        at = above;
    }
    at
}

pub fn around([wide, deep, _]: [usize; 3]) -> [isize; 26] {
    let (row, layer) = (wide as isize, (wide * deep) as isize);
    let mut steps = [0; 26];
    let all = (-1..=1).flat_map(|z| (-1..=1).flat_map(move |y| (-1..=1).map(move |x| z * layer + y * row + x)));
    for (step, value) in steps.iter_mut().zip(all.filter(|step| *step != 0)) {
        *step = value;
    }
    steps
}

fn deepest_first(depths: &[f32]) -> Vec<u32> {
    let bucket = |depth: f32| (depth * STEPS) as usize;
    let most = depths.iter().fold(0.0_f32, |most, depth| most.max(*depth));
    let mut starts = vec![0_u32; bucket(most) + 2];
    for depth in depths.iter().filter(|depth| **depth > 0.0) {
        starts[bucket(most) - bucket(*depth) + 1] += 1;
    }
    for at in 1..starts.len() {
        starts[at] += starts[at - 1];
    }
    let mut order = vec![0; starts.last().map_or(0, |count| *count as usize)];
    for (cell, depth) in depths.iter().enumerate().filter(|(_, depth)| **depth > 0.0) {
        let next = &mut starts[bucket(most) - bucket(*depth)];
        order[*next as usize] = cell as u32;
        *next += 1;
    }
    order
}

impl Regions {
    pub fn new(depths: &[f32], count: [usize; 3], fewest: u32, stop: &AtomicBool) -> Option<Self> {
        let steps = around(count);
        let mut labels = vec![0_u32; depths.len()];
        let (mut owners, mut group_of) = (vec![0_u32], vec![0_u32]);
        let mut groups = vec![Group { peak: 0.0, cells: 0, regions: Vec::new() }];
        let mut meetings = Vec::new();
        for (done, cell) in deepest_first(depths).into_iter().enumerate() {
            if done % 65_536 == 0 && stop.load(Ordering::Relaxed) {
                return None;
            }
            let (cell, depth) = (cell as usize, depths[cell as usize]);
            let (mut best, mut near, mut found) = (None, [0_u32; 26], 0);
            for step in steps {
                let Some(label) = cell.checked_add_signed(step).and_then(|other| labels.get(other)).filter(|label| **label != 0) else {
                    continue;
                };
                let other = depths[cell.wrapping_add_signed(step)];
                if best.is_none_or(|(deepest, _)| other > deepest) {
                    best = Some((other, *label));
                }
                if !near[..found].contains(label) {
                    near[found] = *label;
                    found += 1;
                }
            }
            let Some((_, label)) = best else {
                let new = owners.len() as u32;
                (owners.push(new), group_of.push(new));
                groups.push(Group { peak: depth, cells: 1, regions: vec![new] });
                labels[cell] = new;
                continue;
            };
            let own = root(&mut owners, label);
            labels[cell] = own;
            let mut group = root(&mut group_of, own);
            groups[group as usize].cells += 1;
            for label in &near[..found] {
                let region = root(&mut owners, *label);
                let other = root(&mut group_of, region);
                if other == group {
                    continue;
                }
                let (small, large) = if groups[other as usize].peak <= groups[group as usize].peak { (other, group) } else { (group, other) };
                let taken = std::mem::replace(&mut groups[small as usize], Group { peak: 0.0, cells: 0, regions: Vec::new() });
                let kept = &mut groups[large as usize];
                let is_real = taken.peak > RISES * depth && taken.cells >= fewest;
                if is_real || taken.regions.len() > 1 {
                    let peaks = [taken.peak, kept.peak];
                    meetings.push(Meeting { depth, smaller: taken.regions.clone(), larger: kept.regions.clone(), peaks });
                    kept.regions.extend(taken.regions);
                } else {
                    let into = if small == group { region } else { root(&mut owners, own) };
                    taken.regions.iter().for_each(|region| owners[*region as usize] = into);
                }
                kept.cells += taken.cells;
                group_of[small as usize] = large;
                group = large;
            }
        }
        let mut cells = BTreeMap::new();
        for label in labels.iter_mut().filter(|label| **label != 0) {
            *label = root(&mut owners, *label);
            *cells.entry(*label).or_insert(0) += 1;
        }
        Some(Self { labels, meetings, cells })
    }

    pub fn borders(&self, depths: &[f32], [wide, deep, _]: [usize; 3]) -> BTreeMap<[u32; 2], Vec<(f32, u32)>> {
        let mut borders: BTreeMap<[u32; 2], Vec<(f32, u32)>> = BTreeMap::new();
        for (cell, label) in self.labels.iter().enumerate().filter(|(_, label)| **label != 0) {
            for step in [1, wide, wide * deep] {
                let Some(other) = self.labels.get(cell + step).filter(|other| **other != 0 && *other != label) else { continue };
                let between = [*label.min(other), *label.max(other)];
                borders.entry(between).or_default().push((depths[cell].min(depths[cell + step]), cell as u32));
            }
        }
        borders
    }
}
