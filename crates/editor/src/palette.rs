use std::collections::BTreeSet;

use slicer_model::{Document, PaletteSlot, Plate, Purge, SlotIndex};

use crate::usage::{plate_needs, printed_by_settings};

pub(crate) fn position(slot: SlotIndex) -> usize {
    usize::from(slot.0)
}

pub(crate) fn slot_at(position: usize) -> SlotIndex {
    SlotIndex(u8::try_from(position).unwrap_or(u8::MAX))
}

fn piece_slots(plate: &Plate) -> impl Iterator<Item = SlotIndex> {
    let colors = plate.settings.palette.len();
    let mapped = plate.placements.iter().flat_map(|placement| placement.color_map.values().copied());
    mapped.chain(plate.reserved_slots.iter().copied()).filter(move |slot| position(*slot) < colors)
}

pub(crate) fn used_slots(document: &Document, plate: &Plate) -> BTreeSet<SlotIndex> {
    let colors = plate.settings.palette.len();
    let by_settings = printed_by_settings(document, plate).into_iter().filter(|slot| position(*slot) < colors);
    piece_slots(plate).chain(by_settings).collect()
}

pub(crate) fn kept_slots(document: &Document, plate: &Plate) -> BTreeSet<SlotIndex> {
    let colors = plate.settings.palette.len();
    let named = plate_needs(&document.profiles, &plate.settings.process).into_values();
    piece_slots(plate).chain(named.filter(|slot| position(*slot) < colors)).collect()
}

pub fn unused_colors(document: &Document, plate: &Plate) -> Vec<SlotIndex> {
    let kept = kept_slots(document, plate);
    (0..plate.settings.palette.len()).map(slot_at).filter(|slot| !kept.contains(slot)).collect()
}

pub(crate) fn same_filament(first: &PaletteSlot, second: &PaletteSlot) -> bool {
    first.color == second.color && first.filament == second.filament
}

pub(crate) fn has_same_purge(first: &PaletteSlot, second: &PaletteSlot) -> bool {
    let is_support = |slot: &PaletteSlot| slot.filament.changes.get("filament_is_support").cloned();
    first.color == second.color && first.filament.profile == second.filament.profile && is_support(first) == is_support(second)
}

pub(crate) fn rearrange_purge(purge: &Purge, sources: &[Option<usize>]) -> Purge {
    let mut result = purge.clone();
    let cell = |from: usize, to: usize| match (sources[from], sources[to]) {
        _ if from == to => "0".to_owned(),
        (Some(from), Some(to)) if from != to => {
            purge.volumes.get(from).and_then(|row| row.get(to)).cloned().unwrap_or_default()
        }
        _ => String::new(),
    };
    result.volumes = (0..sources.len()).map(|from| (0..sources.len()).map(|to| cell(from, to)).collect()).collect();
    result
}

pub(crate) fn purge_is_complete(plate: &Plate) -> bool {
    let colors = plate.settings.palette.len();
    let volumes = &plate.settings.purge.volumes;
    colors < 2
        || volumes.len() == colors
            && volumes.iter().enumerate().all(|(from, row)| {
                row.len() == colors && row.iter().enumerate().all(|(to, cell)| from == to || !cell.trim().is_empty())
            })
}
