use slicer_model::{Document, PaletteSlot, Plate, ProfileId, ProfileUse, SettingValue, Settings};

use crate::error::{SaveError, Warning};
use crate::settings::{Profiles, UNKNOWN_COLOR, differs_only_by_private, effective, effective_value, is_same_name};
use crate::source::Source;

pub const MAXIMUM_FILE_FILAMENTS: usize = 32;

#[derive(Clone, Debug)]
pub struct Entry {
    pub slot: PaletteSlot,
    pub name: String,
    pub settings: Settings,
    pub template: Option<usize>,
    pub is_original: bool,
}

#[derive(Debug, Default)]
pub struct FileFilaments {
    pub entries: Vec<Entry>,
    pub slots: Vec<Vec<Option<u8>>>,
    pub shelf: Vec<Option<u8>>,
    pub sources: Vec<Option<u8>>,
}

impl Entry {
    fn new(slot: &PaletteSlot, profiles: &Profiles, template: Option<usize>) -> Result<Self, SaveError> {
        let missing = || SaveError::MissingProfile(slot.filament.profile.clone());
        Ok(Self {
            slot: slot.clone(),
            name: profiles.get(&slot.filament.profile).ok_or_else(missing)?.name.clone(),
            settings: effective(&slot.filament, profiles).ok_or_else(missing)?,
            template,
            is_original: template.is_some(),
        })
    }

    fn is_same(&self, other: &Self) -> bool {
        self.slot.color == other.slot.color
            && self.name == other.name
            && (self.slot.filament == other.slot.filament || self.settings == other.settings)
    }

    fn gives(&self, wanted: &Self) -> bool {
        self.is_same(wanted)
            || self.is_original
                && self.slot.color == wanted.slot.color
                && is_same_name(&self.name, &wanted.name)
                && differs_only_by_private(&self.settings, &wanted.settings)
    }
}

pub fn used_slots(plate: &Plate) -> Vec<bool> {
    let mut used = vec![false; plate.settings.palette.len()];
    let mapped = plate.placements.iter().flat_map(|placement| placement.color_map.values());
    for slot in mapped.chain(&plate.reserved_slots) {
        if let Some(used) = used.get_mut(usize::from(slot.0)) {
            *used = true;
        }
    }
    used
}

fn printer_model(document: &Document) -> Option<&SettingValue> {
    let printer = &document.plates.first()?.settings.printer;
    effective_value(printer, &document.profiles, "printer_model")
}

struct Pool {
    entries: Vec<Entry>,
    originals: usize,
    claimed: Vec<bool>,
    needed: Vec<bool>,
    stands_at: Vec<usize>,
}

impl Pool {
    fn find(&self, wanted: &Entry, taken: &[usize], preferred: &[usize]) -> Option<usize> {
        let same = |candidate: &usize| !taken.contains(candidate) && self.entries[*candidate].gives(wanted);
        preferred.iter().copied().find(same).or_else(|| (0..self.entries.len()).find(same))
    }

    fn add(&mut self, mut entry: Entry, previous: Option<usize>) -> usize {
        let by_name = || self.entries[..self.originals].iter().position(|original| original.name == entry.name);
        entry.template = previous.or_else(by_name);
        entry.is_original = false;
        let position = self.entries.len();
        let is_free = |previous: &usize| !self.claimed[*previous] && !self.stands_at.contains(previous);
        self.stands_at.push(previous.filter(is_free).unwrap_or(usize::MAX));
        self.entries.push(entry);
        self.claimed.push(true);
        self.needed.push(false);
        position
    }
}

pub fn plan(
    document: &Document,
    source: Option<&Source>,
    matches: &[Option<usize>],
    limit: usize,
    is_in_order: bool,
    warnings: &mut Vec<Warning>,
) -> Result<FileFilaments, SaveError> {
    let mut originals = Vec::new();
    if let Some(source) = source {
        for (position, slot) in source.slots.iter().enumerate() {
            originals.push(Entry::new(slot, &source.loaded.profiles, Some(position))?);
        }
    }
    let count = originals.len();
    let mut pool = Pool {
        entries: originals,
        originals: count,
        claimed: vec![false; count],
        needed: vec![false; count],
        stands_at: (0..count).collect(),
    };
    let mut order: Vec<usize> = (0..document.plates.len()).collect();
    if count == 0 {
        order.sort_by_key(|plate| std::cmp::Reverse(document.plates[*plate].settings.palette.len()));
    }
    let own = |plate: usize| -> Vec<usize> {
        let found = matches[plate].zip(source);
        found.map_or_else(Vec::new, |(position, source)| {
            source.plates[position].filaments.iter().map(|filament| usize::from(*filament) - 1).collect()
        })
    };
    let mut places: Vec<Vec<Option<usize>>> =
        document.plates.iter().map(|plate| vec![None; plate.settings.palette.len()]).collect();
    for plate in order.iter().copied() {
        let preferred = own(plate);
        let mut taken = Vec::new();
        for (slot, wanted) in document.plates[plate].settings.palette.iter().enumerate() {
            let wanted = Entry::new(wanted, &document.profiles, None)?;
            if let Some(found) = pool.find(&wanted, &taken, &preferred) {
                pool.claimed[found] = true;
                taken.push(found);
                places[plate][slot] = Some(found);
            }
        }
    }
    let mut is_used_outside = vec![false; document.shelf.len()];
    for slot in document.unplaced.iter().flat_map(|placement| placement.color_map.values()) {
        if let Some(used) = is_used_outside.get_mut(usize::from(slot.0)) {
            *used = true;
        }
    }
    let is_converted = source.is_some_and(|source| printer_model(document) != printer_model(&source.loaded));
    let mut shelf: Vec<Option<usize>> = vec![None; document.shelf.len()];
    for used in [false, true] {
        for (slot, wanted) in document.shelf.iter().enumerate().filter(|(slot, _)| is_used_outside[*slot] == used) {
            let wanted = Entry::new(wanted, &document.profiles, None)?;
            let is_free = |candidate: &usize| !pool.claimed[*candidate] && pool.entries[*candidate].gives(&wanted);
            shelf[slot] = (0..count).find(is_free).filter(|_| used || !is_converted);
            if let Some(found) = shelf[slot] {
                pool.claimed[found] = true;
            }
        }
    }
    pool.stands_at.clear();
    pool.stands_at.extend((0..count).map(|position| if pool.claimed[position] { position } else { usize::MAX }));
    for plate in order {
        let previous = own(plate);
        let mut taken: Vec<usize> = places[plate].iter().flatten().copied().collect();
        for (slot, wanted) in document.plates[plate].settings.palette.iter().enumerate() {
            if places[plate][slot].is_some() {
                continue;
            }
            let wanted = Entry::new(wanted, &document.profiles, None)?;
            let found = (count..pool.entries.len())
                .find(|candidate| !taken.contains(candidate) && pool.entries[*candidate].is_same(&wanted));
            let position = found.unwrap_or_else(|| pool.add(wanted, previous.get(slot).copied()));
            taken.push(position);
            places[plate][slot] = Some(position);
        }
    }
    for (plate, slots) in document.plates.iter().zip(&places) {
        for (place, used) in slots.iter().zip(used_slots(plate)) {
            if let (Some(place), true) = (place, used) {
                pool.needed[*place] = true;
            }
        }
    }
    for (slot, place) in shelf.iter_mut().enumerate() {
        if place.is_none() && (is_used_outside[slot] || count == 0) {
            let wanted = Entry::new(&document.shelf[slot], &document.profiles, None)?;
            let original = source.filter(|source| source.shelf.len() == document.shelf.len()).map(|source| usize::from(source.shelf[slot]) - 1);
            let shared = pool.find(&wanted, &[], original.as_slice()).filter(|found| is_used_outside[slot] && pool.claimed[*found]);
            *place = Some(shared.unwrap_or_else(|| pool.add(wanted, None)));
        }
        if let (Some(place), true) = (*place, is_used_outside[slot]) {
            pool.needed[place] = true;
        }
    }

    let total = pool.claimed.iter().filter(|claimed| **claimed).count();
    let is_as_before = total == count && pool.entries.len() == count;
    if total > limit && !is_as_before {
        let needed = pool.needed.iter().filter(|needed| **needed).count();
        if needed > limit {
            return Err(SaveError::TooManyFilaments { needed, limit });
        }
        warnings.push(Warning::ShelfNotWritten { filaments: total - needed });
        pool.claimed.clone_from(&pool.needed);
    }
    if !pool.claimed.contains(&true) {
        if pool.entries.is_empty() {
            let filament = ProfileUse { profile: ProfileId(String::new()), changes: Settings::new() };
            let slot = PaletteSlot { color: UNKNOWN_COLOR, name: String::new(), feeder_place: None, filament };
            let settings = Settings::new();
            pool.entries.push(Entry { slot, name: String::new(), settings, template: None, is_original: false });
            pool.claimed.push(true);
            pool.stands_at.push(usize::MAX);
        } else {
            pool.claimed[0] = true;
            pool.stands_at[0] = 0;
        }
    }

    let mut written: Vec<usize> = (0..pool.entries.len()).filter(|position| pool.claimed[*position]).collect();
    written.sort_by_key(|position| (pool.stands_at[*position], *position));
    if let Some(first) = places.first().filter(|_| is_in_order) {
        written.sort_by_key(|position| first.iter().position(|place| *place == Some(*position)).unwrap_or(usize::MAX));
    }
    let mut numbers = vec![None; pool.entries.len()];
    for (number, position) in written.iter().enumerate() {
        numbers[*position] = u8::try_from(number + 1).ok();
    }
    Ok(FileFilaments {
        entries: written.iter().map(|position| pool.entries[*position].clone()).collect(),
        slots: places
            .iter()
            .map(|slots| slots.iter().map(|place| place.and_then(|place| numbers[place])).collect())
            .collect(),
        shelf: shelf.iter().map(|place| place.and_then(|place| numbers[place])).collect(),
        sources: numbers[..count].to_vec(),
    })
}

impl FileFilaments {
    pub fn is_renumbered(&self) -> bool {
        self.entries.len() != self.sources.len()
            || self.sources.iter().enumerate().any(|(position, number)| *number != Some(position as u8 + 1))
    }

    pub fn count(&self) -> u8 {
        self.entries.len() as u8
    }
}
