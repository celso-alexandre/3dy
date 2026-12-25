use std::collections::{BTreeMap, BTreeSet};

use slicer_model::Color;
use slicer_model::exchange::{FileFilament, FilamentRecord};

use super::Context;

pub struct Filaments {
    pub saved: BTreeMap<FileFilament, FilamentRecord>,
    pub current: BTreeMap<FileFilament, FilamentRecord>,
    pub unclear: BTreeSet<FileFilament>,
    pub same_positions: bool,
    to_saved: BTreeMap<FileFilament, FileFilament>,
    to_current: BTreeMap<FileFilament, FileFilament>,
}

impl Filaments {
    pub fn to_saved(&self, current: FileFilament) -> Option<FileFilament> {
        self.to_saved.get(&current).copied()
    }

    pub fn to_current(&self, saved: FileFilament) -> Option<FileFilament> {
        self.to_current.get(&saved).copied()
    }

    fn join(&mut self, saved: FileFilament, current: FileFilament) {
        self.to_saved.insert(current, saved);
        self.to_current.insert(saved, current);
    }

    fn free_saved(&self) -> Vec<FileFilament> {
        self.saved.keys().filter(|position| !self.to_current.contains_key(position)).copied().collect()
    }

    fn free_current(&self) -> Vec<FileFilament> {
        self.current.keys().filter(|position| !self.to_saved.contains_key(position)).copied().collect()
    }
}

type Look = (u8, u8, u8, String);

pub fn same_look(first: Color, second: Color) -> bool {
    (first.red, first.green, first.blue) == (second.red, second.green, second.blue)
}

fn look(record: &FilamentRecord) -> Look {
    let Color { red, green, blue, .. } = record.color;
    (red, green, blue, record.kind.trim().to_uppercase())
}

pub fn match_filaments(context: &Context) -> Filaments {
    let mut filaments = Filaments {
        saved: context.saved.written.filaments.iter().map(|saved| (saved.position, saved.record())).collect(),
        current: context.evidence.filaments.iter().map(|record| (record.position, record.clone())).collect(),
        unclear: BTreeSet::new(),
        same_positions: true,
        to_saved: BTreeMap::new(),
        to_current: BTreeMap::new(),
    };
    let same_count = filaments.saved.len() == filaments.current.len();
    let is_kept = |position: &FileFilament| filaments.current.get(position).map(look) == filaments.saved.get(position).map(look);
    let kept: Vec<FileFilament> = filaments.saved.keys().filter(|position| is_kept(position)).copied().collect();
    let is_longer = filaments.current.len() > filaments.saved.len() && kept.len() * 2 > filaments.saved.len();
    if same_count || is_longer {
        kept.into_iter().for_each(|position| filaments.join(position, position));
    }
    match_by_look(&mut filaments, same_count);
    let kept_positions = filaments.to_saved.iter().all(|(current, saved)| current == saved);
    if kept_positions && filaments.current.len() >= filaments.saved.len() {
        let current: BTreeSet<_> = filaments.free_current().into_iter().collect();
        for position in filaments.free_saved().into_iter().filter(|position| current.contains(position)) {
            filaments.join(position, position);
        }
    }
    filaments.same_positions = same_count && filaments.to_saved.iter().all(|(current, saved)| current == saved);
    filaments
}

fn match_by_look(filaments: &mut Filaments, same_count: bool) {
    let mut groups: BTreeMap<Look, (Vec<FileFilament>, Vec<FileFilament>)> = BTreeMap::new();
    for position in filaments.free_saved() {
        groups.entry(look(&filaments.saved[&position])).or_default().0.push(position);
    }
    for position in filaments.free_current() {
        groups.entry(look(&filaments.current[&position])).or_default().1.push(position);
    }
    for (saved, current) in groups.into_values() {
        let clear = saved.len() == current.len() && (saved.len() == 1 || !same_count);
        for (saved, current) in saved.iter().zip(&current) {
            filaments.join(*saved, *current);
            if !clear {
                filaments.unclear.insert(*current);
            }
        }
    }
}
