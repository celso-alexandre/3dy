use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use slicer_model::{
    ColorId, Document, Object, PartKind, PartPaint, Plate, Profile, ProfileId, ProfileUse, SettingValue, Settings,
    SlotIndex,
};
use slicer_package::paint;

use crate::settings::effective;

const PIECE_WINS: [&str; 3] = ["wall_filament", "sparse_infill_filament", "solid_infill_filament"];
const SUPPORT_KEYS: [&str; 2] = ["support_filament", "support_interface_filament"];
const SUPPORT_SWITCHES: [&str; 2] = ["enable_support", "raft_layers"];
const FILAMENT_KEYS: [&str; 13] = [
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

pub(crate) fn prints_paint(kind: &PartKind) -> bool {
    matches!(kind, PartKind::Normal | PartKind::Unknown(_))
}

pub(crate) fn printed_base(kind: &PartKind, own: Option<ColorId>, object: ColorId) -> Option<ColorId> {
    match kind {
        PartKind::Normal | PartKind::Unknown(_) => Some(own.unwrap_or(object)),
        PartKind::Modifier => own,
        PartKind::Negative | PartKind::SupportBlocker | PartKind::SupportEnforcer => None,
    }
}

fn number(value: &SettingValue) -> Option<u8> {
    let text = match value {
        SettingValue::One(text) => text,
        SettingValue::Many(texts) => texts.first()?,
    };
    text.trim().parse().ok().filter(|number| *number > 0)
}

fn mentioned(overrides: &Settings) -> impl Iterator<Item = ColorId> {
    FILAMENT_KEYS.iter().filter_map(|key| overrides.get(*key)).filter_map(number).map(ColorId)
}

type Profiles = BTreeMap<ProfileId, Profile>;

fn plate_number(profiles: &Profiles, process: &ProfileUse, key: &str) -> Option<u8> {
    if PIECE_WINS.contains(&key) {
        return process.changes.get(key).and_then(number);
    }
    effective(profiles, process, key).and_then(number)
}

pub(crate) fn plate_needs(profiles: &Profiles, process: &ProfileUse) -> BTreeMap<&'static str, SlotIndex> {
    let numbers = FILAMENT_KEYS.iter().filter_map(|key| Some((*key, plate_number(profiles, process, key)?)));
    numbers.map(|(key, number)| (key, SlotIndex(number - 1))).collect()
}

fn is_on(value: Option<&SettingValue>) -> bool {
    let text = match value {
        Some(SettingValue::One(text)) => text,
        Some(SettingValue::Many(texts)) => texts.first().map_or("", String::as_str),
        None => "",
    };
    text.trim().parse::<f64>().is_ok_and(|number| number > 0.0) || text.trim() == "true"
}

fn has_supports(document: &Document, plate: &Plate) -> bool {
    let process = &plate.settings.process;
    plate.placements.iter().any(|placement| {
        let object = document.objects.get(&placement.object);
        SUPPORT_SWITCHES.iter().any(|key| {
            let own = object.and_then(|object| object.overrides.get(*key));
            is_on(own.or_else(|| effective(&document.profiles, process, key)))
        })
    })
}

pub(crate) fn printed_by_settings(document: &Document, plate: &Plate) -> BTreeSet<SlotIndex> {
    let needs = plate_needs(&document.profiles, &plate.settings.process);
    if plate.placements.is_empty() || needs.is_empty() {
        return BTreeSet::new();
    }
    let supports = has_supports(document, plate);
    needs.into_iter().filter(|(key, _)| supports || !SUPPORT_KEYS.contains(key)).map(|(_, slot)| slot).collect()
}

fn with_number(value: Option<&SettingValue>, number: u8) -> SettingValue {
    match value {
        Some(SettingValue::Many(texts)) => SettingValue::Many(vec![number.to_string(); texts.len().max(1)]),
        _ => SettingValue::One(number.to_string()),
    }
}

pub(crate) fn renumbered(
    profiles: &Profiles,
    process: &ProfileUse,
    moved: impl Fn(SlotIndex) -> Option<SlotIndex>,
) -> ProfileUse {
    let mut result = process.clone();
    for (key, slot) in plate_needs(profiles, process) {
        let Some(new) = moved(slot).filter(|new| *new != slot) else { continue };
        let value = with_number(effective(profiles, process, key), new.0.saturating_add(1));
        let frozen = profiles.get(&process.profile).and_then(|profile| profile.values.get(key));
        if frozen == Some(&value) && !PIECE_WINS.contains(&key) {
            result.changes.remove(key);
        } else {
            result.changes.insert(key.to_owned(), value);
        }
    }
    result
}

pub(crate) fn same_as_piece(profiles: &Profiles, process: &ProfileUse, slot: SlotIndex) -> Settings {
    let needs = plate_needs(profiles, process).into_iter().filter(|(_, needed)| *needed == slot);
    needs.map(|(key, _)| (key.to_owned(), with_number(effective(profiles, process, key), 0))).collect()
}

pub(crate) fn names_filament(key: &str) -> bool {
    FILAMENT_KEYS.contains(&key)
}

pub(crate) fn print_references(set: &Settings) -> BTreeSet<ColorId> {
    mentioned(set).collect()
}

#[derive(Default)]
pub(crate) struct Usage {
    paints: HashMap<usize, (Arc<PartPaint>, Option<BTreeSet<ColorId>>)>,
}

pub(crate) struct Used {
    pub colors: BTreeSet<ColorId>,
    pub is_certain: bool,
}

impl Usage {
    pub fn painted(&mut self, paint: &Arc<PartPaint>) -> Option<&BTreeSet<ColorId>> {
        let read = || {
            let mut colors = BTreeSet::new();
            for text in paint.color.used_texts() {
                colors.extend(paint::states(text).ok()?.into_iter().filter(|state| *state > 0).map(ColorId));
            }
            Some(colors)
        };
        let entry = self.paints.entry(Arc::as_ptr(paint).addr());
        entry.or_insert_with(|| (Arc::clone(paint), read())).1.as_ref()
    }

    pub fn of(&mut self, object: &Object) -> Used {
        let mut used = Used { colors: mentioned(&object.overrides).collect(), is_certain: true };
        used.colors.extend(object.reserved_colors.iter().copied());
        for part in &object.parts {
            used.colors.extend(printed_base(&part.kind, part.color, object.color));
            used.colors.extend(mentioned(&part.overrides));
            if prints_paint(&part.kind) {
                match self.painted(&part.paint) {
                    Some(colors) => used.colors.extend(colors),
                    None => used.is_certain = false,
                }
            }
        }
        used
    }
}
