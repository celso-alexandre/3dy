use std::collections::{BTreeMap, BTreeSet};

use slicer_model::exchange::{FileFilament, ObjectEvidence};
use slicer_model::{ColorId, ObjectId, PlateId, SettingValue, Settings};

use super::Context;
use super::filaments::Filaments;
use crate::colors::{referenced, shown_colors};
use slicer_model::private::public_text;
use crate::schema::SavedWrittenObject;
use crate::values::{is_filament_reference, lookup, same_value};

pub struct Link {
    pub written: usize,
    pub certain: bool,
}

#[derive(Default)]
pub struct Links {
    pub by_object: BTreeMap<ObjectId, Link>,
    pub ambiguous: BTreeMap<ObjectId, BTreeSet<ObjectId>>,
}

const MAXIMUM_PAIRS: usize = 1_000_000;

pub fn link_objects(context: &Context, filaments: &Filaments) -> Links {
    let mut links = Links::default();
    let written = &context.saved.written.objects;
    let mut by_token: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (index, object) in written.iter().enumerate() {
        by_token.entry(&object.token.0).or_default().push(index);
    }
    let mut with_token: BTreeMap<&str, Vec<&ObjectEvidence>> = BTreeMap::new();
    let mut without_token = Vec::new();
    for object in &context.evidence.objects {
        match object.token.as_ref().filter(|token| by_token.contains_key(token.0.as_str())) {
            Some(token) => with_token.entry(&token.0).or_default().push(object),
            None => without_token.push(object),
        }
    }
    let mut claimed = BTreeSet::new();
    for (token, objects) in with_token {
        let candidates = &by_token[token];
        claimed.extend(candidates);
        for (object, link) in assign(context, filaments, &objects, candidates, true) {
            links.by_object.insert(object, link);
        }
    }
    link_by_name(context, filaments, &mut links, &claimed, without_token);
    links
}

fn link_by_name(
    context: &Context,
    filaments: &Filaments,
    links: &mut Links,
    claimed: &BTreeSet<usize>,
    objects: Vec<&ObjectEvidence>,
) {
    let saved: BTreeMap<_, _> = context.saved.objects.iter().map(|object| (&object.id, object)).collect();
    let mut records: BTreeMap<(String, Vec<usize>), Vec<usize>> = BTreeMap::new();
    for (index, written) in context.saved.written.objects.iter().enumerate() {
        if let Some(object) = saved.get(&written.object).filter(|_| !claimed.contains(&index)) {
            let triangles = object.parts.iter().map(|part| part.triangles).collect();
            records.entry((object.name.clone(), triangles)).or_default().push(index);
        }
    }
    let mut groups: BTreeMap<(String, Vec<usize>), Vec<&ObjectEvidence>> = BTreeMap::new();
    for object in objects {
        let name = public_text(&object.name);
        groups.entry((name, object.triangles.clone())).or_default().push(object);
    }
    for (key, objects) in groups {
        let Some(candidates) = records.get(&key) else {
            continue;
        };
        if let ([object], [candidate]) = (objects.as_slice(), candidates.as_slice()) {
            links.by_object.insert(object.object.clone(), Link { written: *candidate, certain: true });
            continue;
        }
        let assigned: BTreeMap<_, _> = assign(context, filaments, &objects, candidates, false).into_iter().collect();
        for object in objects {
            if !assigned.contains_key(&object.object) {
                let masters = candidates.iter().map(|index| context.saved.written.objects[*index].object.clone());
                links.ambiguous.insert(object.object.clone(), masters.collect());
            }
        }
        links.by_object.extend(assigned);
    }
}

fn assign(
    context: &Context,
    filaments: &Filaments,
    objects: &[&ObjectEvidence],
    candidates: &[usize],
    trusted: bool,
) -> Vec<(ObjectId, Link)> {
    if let ([only], true) = (candidates, trusted) {
        let link = |object: &&ObjectEvidence| (object.object.clone(), Link { written: *only, certain: true });
        return objects.iter().map(link).collect();
    }
    if objects.len().saturating_mul(candidates.len()) > MAXIMUM_PAIRS {
        let in_order = objects.iter().zip(candidates.iter().cycle()).filter(|_| trusted);
        return in_order
            .map(|(object, written)| (object.object.clone(), Link { written: *written, certain: false }))
            .collect();
    }
    let homes = Homes::new(context);
    let mut pairs: Vec<(Fit, usize, usize)> = Vec::new();
    for (place, object) in objects.iter().enumerate() {
        let loaded = context.loaded.objects.get(&object.object);
        let shown: BTreeSet<ColorId> =
            loaded.into_iter().flat_map(|loaded| shown_colors(loaded).into_iter().chain(loaded.reserved_colors.clone())).collect();
        let shown: BTreeSet<Option<FileFilament>> =
            shown.iter().filter_map(|color| Some(filaments.to_saved(*object.colors.get(color)?))).collect();
        let fits = candidates.iter().map(|candidate| (homes.fit(context, filaments, object, &shown, *candidate), place, *candidate));
        pairs.extend(fits);
    }
    let mut by_place: BTreeMap<usize, [usize; 16]> = BTreeMap::new();
    let mut by_candidate: BTreeMap<usize, [usize; 16]> = BTreeMap::new();
    for (fit, place, candidate) in &pairs {
        by_place.entry(*place).or_default()[fit.strength()] += 1;
        by_candidate.entry(*candidate).or_default()[fit.strength()] += 1;
    }
    let alone = |counts: &[usize; 16], fit: Fit| counts[fit.strength()..].iter().sum::<usize>() == 1;
    pairs.sort_by_key(|(fit, place, candidate)| (std::cmp::Reverse(*fit), *place, *candidate));
    let mut assigned: BTreeMap<usize, Link> = BTreeMap::new();
    let mut used = BTreeSet::new();
    for (fit, place, candidate) in &pairs {
        if assigned.contains_key(place) || used.contains(candidate) {
            continue;
        }
        let clear = alone(&by_place[place], *fit) && alone(&by_candidate[candidate], *fit);
        if trusted || clear && fit.settings && fit.colors {
            assigned.insert(*place, Link { written: *candidate, certain: trusted && clear });
            used.insert(*candidate);
        }
    }
    if trusted {
        for (_, place, candidate) in &pairs {
            assigned.entry(*place).or_insert(Link { written: *candidate, certain: false });
        }
    }
    assigned.into_iter().map(|(place, link)| (objects[place].object.clone(), link)).collect()
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Fit {
    settings: bool,
    colors: bool,
    same_colors: bool,
    label: bool,
    index: bool,
}

impl Fit {
    fn strength(self) -> usize {
        [self.settings, self.colors, self.same_colors, self.label].iter().fold(0, |strength, fits| strength * 2 + usize::from(*fits))
    }
}

struct Homes<'a> {
    current: BTreeMap<&'a ObjectId, usize>,
    saved: BTreeMap<&'a PlateId, usize>,
}

impl<'a> Homes<'a> {
    fn new(context: &Context<'a>) -> Self {
        let mut current = BTreeMap::new();
        for (index, plate) in context.loaded.plates.iter().enumerate() {
            for placement in &plate.placements {
                current.entry(&placement.object).or_insert(index);
            }
        }
        let saved = context.saved.plates.iter().enumerate().map(|(index, plate)| (&plate.id, index)).collect();
        Self { current, saved }
    }

    fn fit(
        &self,
        context: &Context,
        filaments: &Filaments,
        object: &ObjectEvidence,
        shown: &BTreeSet<Option<FileFilament>>,
        candidate: usize,
    ) -> Fit {
        let written = &context.saved.written.objects[candidate];
        let written_colors: BTreeSet<Option<FileFilament>> = written.colors.values().copied().map(Some).collect();
        let current = self.current.get(&object.object).copied();
        let saved = written.plate.as_ref().and_then(|plate| self.saved.get(plate)).copied();
        let label = current.zip(saved).is_some_and(|(current, saved)| {
            let label = &context.saved.plates[saved].label;
            !label.is_empty() && *label == public_text(&context.loaded.plates[current].label)
        });
        Fit {
            settings: settings_written(written, object, filaments),
            colors: shown.is_subset(&written_colors),
            same_colors: *shown == written_colors,
            label,
            index: current == saved,
        }
    }
}

fn settings_written(written: &SavedWrittenObject, object: &ObjectEvidence, filaments: &Filaments) -> bool {
    agree(&written.settings, &object.settings, filaments)
        && written.parts.len() == object.parts.len()
        && written.parts.iter().zip(&object.parts).all(|(written, found)| agree(written, found, filaments))
}

fn agree(written: &Settings, found: &Settings, filaments: &Filaments) -> bool {
    written.iter().all(|(setting, value)| {
        lookup(found, setting).is_some_and(|found| match is_filament_reference(setting) {
            true => same_reference(value, found, filaments),
            false => same_value(setting, value, found),
        })
    })
}

pub fn same_reference(written: &SettingValue, found: &SettingValue, filaments: &Filaments) -> bool {
    let found = referenced(found).map(|position| filaments.to_saved(FileFilament(position)));
    referenced(written).map(|position| Some(FileFilament(position))) == found
}
