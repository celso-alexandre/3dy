use std::collections::BTreeSet;

use slicer_model::{Document, PartKind, Plate, SettingValue, SlotIndex};

use crate::effective::effective;

pub const ROLL_REFERENCES: [&str; 13] = [
    "wall_filament",
    "sparse_infill_filament",
    "solid_infill_filament",
    "outer_wall_filament_id",
    "inner_wall_filament_id",
    "sparse_infill_filament_id",
    "internal_solid_filament_id",
    "top_surface_filament_id",
    "bottom_surface_filament_id",
    "brim_filament_id",
    "support_filament",
    "support_interface_filament",
    "wipe_tower_filament",
];
pub const REPLACED_BY_PIECE: [&str; 3] = ["wall_filament", "sparse_infill_filament", "solid_infill_filament"];

fn first(value: &SettingValue) -> &str {
    match value {
        SettingValue::One(text) => text,
        SettingValue::Many(texts) => texts.first().map_or("", String::as_str),
    }
}

pub fn referred_slot(value: &SettingValue) -> Option<usize> {
    first(value).trim().parse::<usize>().ok()?.checked_sub(1)
}

pub fn used_slots(document: &Document, plate: &Plate) -> BTreeSet<usize> {
    let palette = plate.settings.palette.len();
    let printed = || plate.placements.iter().filter(|placement| placement.printable);
    let mapped = printed().flat_map(|placement| placement.color_map.values());
    let mut used: BTreeSet<usize> =
        mapped.chain(&plate.reserved_slots).map(|slot| usize::from(slot.0)).filter(|slot| *slot < palette).collect();
    let has_support = |key: &str| {
        let own = effective(document, &plate.settings.process, key).map_or("0", first);
        let pieces = printed().filter_map(|placement| document.objects.get(&placement.object));
        let by_piece = pieces.flat_map(|object| object.overrides.get(key)).map(first);
        std::iter::once(own).chain(by_piece).any(|value| !matches!(value.trim(), "" | "0" | "false"))
    };
    let prints_support = has_support("enable_support") || has_support("raft_layers");
    for key in ROLL_REFERENCES {
        let is_idle = key.starts_with("support") && !prints_support || key == "wipe_tower_filament" && used.len() < 2;
        if is_idle || REPLACED_BY_PIECE.contains(&key) {
            continue;
        }
        let value = effective(document, &plate.settings.process, key);
        used.extend(value.and_then(referred_slot).filter(|slot| *slot < palette));
    }
    used
}

pub fn roll_places(document: &Document, plate: &Plate, count: usize) -> Vec<Option<SlotIndex>> {
    let chosen: Vec<Option<u8>> = plate.settings.palette.iter().map(|slot| slot.feeder_place).collect();
    places(&chosen, &used_slots(document, plate), count)
}

pub fn places(chosen: &[Option<u8>], used: &BTreeSet<usize>, count: usize) -> Vec<Option<SlotIndex>> {
    let mut places: Vec<Option<usize>> = vec![None; count];
    let mut waiting = Vec::new();
    let is_used = |slot: &usize| used.contains(slot);
    let order: Vec<usize> = (0..chosen.len()).filter(is_used).chain((0..chosen.len()).filter(|slot| !is_used(slot))).collect();
    for slot in order {
        match chosen[slot].and_then(|place| places.get_mut(usize::from(place))).filter(|entry| entry.is_none()) {
            Some(entry) => *entry = Some(slot),
            None => waiting.push(slot),
        }
    }
    for slot in waiting {
        let empty = places.iter().position(Option::is_none);
        let lender = || places.iter().rposition(|known| known.is_some_and(|known| !used.contains(&known)));
        if let Some(place) = empty.or_else(|| if used.contains(&slot) { lender() } else { None }) {
            places[place] = Some(slot);
        }
    }
    places.into_iter().map(|slot| slot.and_then(|slot| u8::try_from(slot).ok()).map(SlotIndex)).collect()
}

pub fn has_colored_changers(document: &Document, plate: &Plate) -> bool {
    let objects = plate.placements.iter().filter_map(|placement| document.objects.get(&placement.object));
    objects.flat_map(|object| &object.parts).any(|part| part.kind != PartKind::Normal && part.color.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(chosen: &[Option<u8>], used: &[usize], count: usize) -> Vec<Option<u8>> {
        places(chosen, &used.iter().copied().collect(), count).into_iter().map(|slot| slot.map(|slot| slot.0)).collect()
    }

    #[test]
    fn a_used_roll_keeps_its_place_and_never_loses_it_to_an_unused_one() {
        assert_eq!(found(&[None, None], &[0, 1], 4), [Some(0), Some(1), None, None]);
        assert_eq!(found(&[None, None, None], &[1, 2], 4), [Some(1), Some(2), Some(0), None]);
        assert_eq!(found(&[Some(3), Some(1)], &[0, 1], 4), [None, Some(1), None, Some(0)]);
        assert_eq!(found(&[Some(1), Some(1)], &[1], 4), [Some(0), Some(1), None, None]);
        assert_eq!(found(&[Some(0), None], &[1], 1), [Some(1)]);
        assert_eq!(found(&[Some(9), Some(0)], &[0, 1], 2), [Some(1), Some(0)]);
        assert_eq!(found(&[None, None, None], &[0, 1, 2], 2), [Some(0), Some(1)]);
    }
}
