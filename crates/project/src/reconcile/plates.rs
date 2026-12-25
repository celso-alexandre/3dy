use std::collections::{BTreeMap, BTreeSet};

use slicer_model::{ObjectId, PlacementId, PlateId, Settings};

use super::Context;
use super::filaments::Filaments;
use super::links::Links;
use slicer_model::private::public_text;

const OBJECT_WEIGHT: f64 = 4.0;
const LABEL_WEIGHT: f64 = 2.0;
const INDEX_WEIGHT: f64 = 0.25;
const CLEAR_MARGIN: f64 = 1.0;

#[derive(Default)]
pub struct Doubts {
    pub label_only: bool,
    pub weak: bool,
    pub rival_saved: Vec<usize>,
    pub rival_current: Vec<usize>,
    pub label_of: Option<usize>,
    pub several_sources: Vec<usize>,
    pub unclear_pieces: BTreeSet<ObjectId>,
}

#[derive(Default)]
pub struct PlateMatch {
    pub saved: Option<usize>,
    pub copied_from: Option<usize>,
    pub doubts: Doubts,
}

impl PlateMatch {
    pub fn source(&self) -> Option<usize> {
        self.saved.or(self.copied_from)
    }
}

pub struct Matching {
    pub plates: Vec<PlateMatch>,
    pub written_home: Vec<Option<usize>>,
    pub saved_place: BTreeMap<PlacementId, (Option<usize>, usize)>,
}

struct Pieces {
    linked: BTreeMap<usize, u32>,
    unknown: BTreeSet<ObjectId>,
}

struct Candidate {
    score: f64,
    saved: usize,
    current: usize,
    shared: bool,
    both_empty: bool,
    same_label: bool,
}

pub fn match_plates(context: &Context, filaments: &Filaments, links: &Links) -> Matching {
    let saved_place = saved_places(context);
    let saved = saved_pieces(context, &saved_place);
    let current: Vec<Pieces> = context.loaded.plates.iter().map(|plate| current_pieces(plate, links)).collect();
    let written_home = written_homes(context, &saved_place);
    let count = current.len();
    let mut plates: Vec<PlateMatch> = (0..count).map(|_| PlateMatch::default()).collect();
    if untouched(context, filaments, links, &saved, &current) {
        for (index, plate) in plates.iter_mut().enumerate() {
            plate.saved = Some(index);
        }
        return Matching { plates, written_home, saved_place };
    }
    let mut candidates = candidates(context, &saved, &current);
    candidates.sort_by(|first, second| {
        let straight = |candidate: &Candidate| candidate.saved != candidate.current;
        second
            .score
            .total_cmp(&first.score)
            .then_with(|| straight(first).cmp(&straight(second)))
            .then_with(|| (first.saved, first.current).cmp(&(second.saved, second.current)))
    });
    let mut used = BTreeSet::new();
    for candidate in &candidates {
        if plates[candidate.current].saved.is_none() && used.insert(candidate.saved) {
            plates[candidate.current].saved = Some(candidate.saved);
            plates[candidate.current].doubts = doubts(context, candidate, &candidates);
        }
    }
    let was_emptied = saved.iter().enumerate().any(|(index, pieces)| {
        !used.contains(&index) && pieces.keys().any(|written| current.iter().any(|plate| plate.linked.contains_key(written)))
    });
    for (index, plate) in plates.iter_mut().enumerate() {
        let is_empty = current[index].linked.is_empty() && current[index].unknown.is_empty();
        if was_emptied && is_empty && plate.saved.is_some() {
            plate.doubts.label_only = true;
        }
        if plate.saved.is_none() {
            copy_source(plate, &current[index], &written_home);
        }
        let uncertain = context.loaded.plates[index]
            .placements
            .iter()
            .map(|placement| &placement.object)
            .filter(|object| {
                links.ambiguous.contains_key(object) || links.by_object.get(object).is_some_and(|link| !link.certain)
            });
        plate.doubts.unclear_pieces = uncertain.cloned().collect();
    }
    Matching { plates, written_home, saved_place }
}

fn saved_places(context: &Context) -> BTreeMap<PlacementId, (Option<usize>, usize)> {
    let mut places = BTreeMap::new();
    for (index, plate) in context.saved.plates.iter().enumerate() {
        for (order, placement) in plate.placements.iter().enumerate() {
            places.entry(placement.id.clone()).or_insert((Some(index), order));
        }
    }
    for (order, placement) in context.saved.unplaced.iter().enumerate() {
        places.entry(placement.id.clone()).or_insert((None, order));
    }
    places
}

fn saved_pieces(context: &Context, places: &BTreeMap<PlacementId, (Option<usize>, usize)>) -> Vec<BTreeMap<usize, u32>> {
    let mut pieces = vec![BTreeMap::new(); context.saved.plates.len()];
    for (index, written) in context.saved.written.objects.iter().enumerate() {
        for placement in &written.placements {
            if let Some((Some(plate), _)) = places.get(placement) {
                *pieces[*plate].entry(index).or_insert(0) += 1;
            }
        }
    }
    pieces
}

fn written_homes(context: &Context, places: &BTreeMap<PlacementId, (Option<usize>, usize)>) -> Vec<Option<usize>> {
    let indexes: BTreeMap<&PlateId, usize> =
        context.saved.plates.iter().enumerate().map(|(index, plate)| (&plate.id, index)).collect();
    let objects = context.saved.written.objects.iter();
    objects
        .map(|written| match &written.plate {
            Some(plate) => indexes.get(plate).copied(),
            None => written.placements.iter().find_map(|placement| places.get(placement)?.0),
        })
        .collect()
}

fn current_pieces(plate: &slicer_model::Plate, links: &Links) -> Pieces {
    let mut pieces = Pieces { linked: BTreeMap::new(), unknown: BTreeSet::new() };
    for placement in &plate.placements {
        match links.by_object.get(&placement.object) {
            Some(link) => *pieces.linked.entry(link.written).or_insert(0) += 1,
            None => {
                pieces.unknown.insert(placement.object.clone());
            }
        }
    }
    pieces
}

fn candidates(context: &Context, saved: &[BTreeMap<usize, u32>], current: &[Pieces]) -> Vec<Candidate> {
    let mut found = Vec::new();
    for (saved_index, saved_pieces) in saved.iter().enumerate() {
        for (current_index, pieces) in current.iter().enumerate() {
            let shared: Vec<usize> =
                saved_pieces.keys().filter(|written| pieces.linked.contains_key(written)).copied().collect();
            let union = saved_pieces.len() + pieces.linked.len() + pieces.unknown.len() - shared.len();
            let kept: u32 = shared.iter().map(|written| saved_pieces[written].min(pieces.linked[written])).sum();
            let total: u32 = saved_pieces.values().sum();
            let label = &context.saved.plates[saved_index].label;
            let same_label = !label.is_empty() && *label == public_text(&context.loaded.plates[current_index].label);
            let same_index = saved_index == current_index;
            let both_empty = union == 0;
            if shared.is_empty() && !same_label && !(both_empty && same_index) {
                continue;
            }
            let part = |share: f64, whole: f64| share / whole.max(1.0);
            let score = OBJECT_WEIGHT * part(shared.len() as f64, union as f64)
                + part(f64::from(kept), f64::from(total))
                + if same_label { LABEL_WEIGHT } else { 0.0 }
                + if same_index { INDEX_WEIGHT } else { 0.0 };
            found.push(Candidate {
                score,
                saved: saved_index,
                current: current_index,
                shared: !shared.is_empty(),
                both_empty,
                same_label,
            });
        }
    }
    found
}

fn doubts(context: &Context, chosen: &Candidate, candidates: &[Candidate]) -> Doubts {
    let close = || candidates.iter().filter(|rival| chosen.score - rival.score < CLEAR_MARGIN);
    let label = public_text(&context.loaded.plates[chosen.current].label);
    let repeated = context.saved.plates.iter().filter(|plate| plate.label == label).count() > 1;
    let other = |(index, plate): &(usize, &crate::schema::SavedPlate)| *index != chosen.saved && plate.label == label;
    Doubts {
        label_only: !chosen.shared && (!chosen.both_empty || chosen.same_label && repeated),
        weak: chosen.score < CLEAR_MARGIN,
        rival_saved: close()
            .filter(|rival| rival.current == chosen.current && rival.saved != chosen.saved)
            .map(|rival| rival.saved)
            .collect(),
        rival_current: close()
            .filter(|rival| rival.saved == chosen.saved && rival.current != chosen.current)
            .map(|rival| rival.current)
            .collect(),
        label_of: context
            .saved
            .plates
            .iter()
            .enumerate()
            .find(|plate| !chosen.same_label && !label.is_empty() && other(plate))
            .map(|(index, _)| index),
        ..Doubts::default()
    }
}

fn copy_source(plate: &mut PlateMatch, pieces: &Pieces, homes: &[Option<usize>]) {
    let mut sources: BTreeMap<usize, u32> = BTreeMap::new();
    for (written, count) in &pieces.linked {
        if let Some(home) = homes[*written] {
            *sources.entry(home).or_insert(0) += count;
        }
    }
    let best = sources.iter().max_by_key(|(source, count)| (**count, std::cmp::Reverse(**source)));
    plate.copied_from = best.map(|(source, _)| *source);
    if sources.len() > 1 {
        plate.doubts.several_sources = sources.into_keys().collect();
    }
}

fn untouched(
    context: &Context,
    filaments: &Filaments,
    links: &Links,
    saved: &[BTreeMap<usize, u32>],
    current: &[Pieces],
) -> bool {
    let written = &context.saved.written;
    let kept = |written: &Settings, found: &Settings| {
        written.iter().all(|(setting, value)| found.get(setting) == Some(value))
    };
    let same_plates = saved.len() == current.len()
        && saved.iter().zip(current).enumerate().all(|(index, (saved, current))| {
            let label = public_text(&context.loaded.plates[index].label);
            current.unknown.is_empty() && *saved == current.linked && context.saved.plates[index].label == label
        });
    let same_plate_settings = context.saved.plates.iter().zip(&context.loaded.plates).all(|(saved, loaded)| {
        let written = written.plates.iter().find(|written| written.id == saved.id);
        let found = context.evidence.plates.iter().find(|found| found.plate == loaded.id);
        written.is_none_or(|written| found.is_some_and(|found| kept(&written.settings, &found.settings)))
    });
    let same_objects = context.evidence.objects.len() == written.objects.len()
        && context.evidence.objects.iter().all(|object| {
            links.by_object.get(&object.object).is_some_and(|link| {
                let written = &written.objects[link.written];
                written.settings == slicer_model::private::public_settings(&object.settings)
            })
        });
    filaments.saved == filaments.current
        && kept(&written.project, &context.evidence.project)
        && same_plates
        && same_plate_settings
        && same_objects
}
