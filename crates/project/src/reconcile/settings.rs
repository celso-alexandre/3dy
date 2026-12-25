use std::collections::BTreeSet;

use slicer_model::exchange::{Evidence, FileFilament};
use slicer_model::{Document, Plate, PlateId, SettingValue, Settings};

use super::Context;
use super::build::written_palette;
use super::filaments::Filaments;
use super::links::same_reference;
use super::plates::Matching;
use crate::colors::referenced;
use crate::effective::effective;
use crate::notice::Notice;
use crate::schema::SavedPlate;
use crate::values::{is_filament_reference, is_identity, is_plate_bookkeeping, lookup, same_value};

const CHANGED_LIST: &str = "different_settings_to_system";

pub fn project_notices(
    context: &Context,
    filaments: &Filaments,
    matching: &Matching,
    document: &Document,
    notices: &mut Vec<Notice>,
) {
    let written = &context.saved.written.project;
    let found = &context.evidence.project;
    let listed: Option<BTreeSet<String>> = match (written.get(CHANGED_LIST), found.get(CHANGED_LIST)) {
        (None, None) => None,
        (before, after) => Some(before.into_iter().chain(after).flat_map(changed_list).collect()),
    };
    for (setting, before) in written {
        let Some(after) = lookup(found, setting) else {
            continue;
        };
        let is_reference = is_filament_reference(setting);
        let same = if is_reference { same_reference(before, after, filaments) } else { same_value(setting, before, after) };
        if is_identity(setting) || same {
            continue;
        }
        let per_slot = setting.starts_with("filament_") || slot_setting(document, setting);
        let plates = if is_reference {
            plates_with_other_filament(context, filaments, matching, document, setting, after)
        } else if per_slot && filaments.same_positions {
            plates_with_changed_slots(context, matching, document, before, after)
        } else {
            plates_with_other_value(document, setting, after)
        };
        let known = document.plates.iter().any(|plate| plate_value(document, plate, setting).is_some());
        if known && !per_slot && plates.is_empty() {
            continue;
        }
        let explained = listed.as_ref().is_none_or(|listed| listed.contains(setting));
        notices.push(Notice::ProjectSettingChanged {
            setting: setting.clone(),
            written: before.clone(),
            found: after.clone(),
            deliberate: explained && !plates.is_empty() && (!per_slot || filaments.same_positions),
            plates,
        });
    }
}

fn changed_list(value: &SettingValue) -> Vec<String> {
    let texts = match value {
        SettingValue::One(text) => std::slice::from_ref(text),
        SettingValue::Many(texts) => texts,
    };
    let names = texts.iter().flat_map(|text| text.split(';')).map(|name| name.trim_matches(['"', ' ']).to_owned());
    names.filter(|name| !name.is_empty()).collect()
}

fn plate_value<'a>(document: &'a Document, plate: &'a Plate, setting: &str) -> Option<&'a SettingValue> {
    effective(document, &plate.settings.process, setting).or_else(|| effective(document, &plate.settings.printer, setting))
}

fn slot_setting(document: &Document, setting: &str) -> bool {
    let mut slots = document.plates.iter().flat_map(|plate| &plate.settings.palette);
    slots.any(|slot| effective(document, &slot.filament, setting).is_some())
}

fn plates_with_other_value(document: &Document, setting: &str, found: &SettingValue) -> Vec<PlateId> {
    let other = |plate: &&Plate| {
        plate_value(document, plate, setting).is_some_and(|value| !same_value(setting, value, found))
    };
    document.plates.iter().filter(other).map(|plate| plate.id.clone()).collect()
}

fn plates_with_other_filament(
    context: &Context,
    filaments: &Filaments,
    matching: &Matching,
    document: &Document,
    setting: &str,
    found: &SettingValue,
) -> Vec<PlateId> {
    let found = referenced(found).map(FileFilament);
    let own = |plate: &Plate, source: Option<usize>, loaded: &Plate| {
        let slot = referenced(plate_value(document, plate, setting)?).map(|position| usize::from(position) - 1);
        let filament = slot.and_then(|slot| match source {
            Some(source) => filaments.to_current(*written_palette(context, &context.saved.plates[source]).get(slot)?),
            None => {
                let evidence = context.evidence.plates.iter().find(|evidence| evidence.plate == loaded.id)?;
                evidence.palette.get(slot).copied()
            }
        });
        Some(filament)
    };
    let plates = document.plates.iter().zip(&matching.plates).zip(&context.loaded.plates);
    plates
        .filter(|((plate, matched), loaded)| own(plate, matched.source(), loaded).is_some_and(|own| own != found))
        .map(|((plate, _), _)| plate.id.clone())
        .collect()
}

fn plates_with_changed_slots(
    context: &Context,
    matching: &Matching,
    document: &Document,
    before: &SettingValue,
    after: &SettingValue,
) -> Vec<PlateId> {
    let element = |value: &SettingValue, position: usize| match value {
        SettingValue::One(text) => Some(text.clone()),
        SettingValue::Many(texts) => texts.get(position).cloned(),
    };
    let affected = |saved: &SavedPlate| {
        let written = context.saved.written.plates.iter().find(|written| written.id == saved.id);
        written.is_some_and(|written| {
            written.palette.iter().filter(|filament| filament.0 > 0).any(|filament| {
                let position = usize::from(filament.0) - 1;
                element(before, position) != element(after, position)
            })
        })
    };
    let plates = document.plates.iter().zip(&matching.plates);
    plates
        .filter(|(_, matched)| matched.saved.is_some_and(|saved| affected(&context.saved.plates[saved])))
        .map(|(plate, _)| plate.id.clone())
        .collect()
}

pub fn plate_notices(
    context: &Context,
    filaments: &Filaments,
    saved: &SavedPlate,
    document: &Document,
    plate: &Plate,
    loaded: &PlateId,
    notices: &mut Vec<Notice>,
) {
    let nothing = Settings::new();
    let written = context.saved.written.plates.iter().find(|written| written.id == saved.id);
    let written = written.map_or(&nothing, |written| &written.settings);
    let found = plate_settings(context.evidence, loaded).unwrap_or(&nothing);
    let mut push = |setting: &str, written: Option<&SettingValue>, found: Option<&SettingValue>| {
        notices.push(Notice::PlateSettingChanged {
            plate: plate.id.clone(),
            setting: setting.to_owned(),
            written: written.cloned(),
            found: found.cloned(),
        });
    };
    for (setting, before) in written.iter().filter(|(setting, _)| !is_plate_bookkeeping(setting)) {
        let after = found.get(setting);
        let after_reorder = after.map(|after| in_saved_numbers(filaments, setting, after));
        if after_reorder.is_none_or(|after| !same_value(setting, before, &after)) {
            push(setting, Some(before), after);
        }
    }
    for (setting, after) in found {
        let ours = if setting == "bed_type" {
            Some(SettingValue::One(plate.settings.plate_type.clone()))
        } else {
            plate_value(document, plate, setting).cloned()
        };
        let harmless = ours.is_some_and(|ours| same_value(setting, &ours, after));
        if !written.contains_key(setting) && !is_plate_bookkeeping(setting) && !harmless {
            push(setting, None, Some(after));
        }
    }
}

fn in_saved_numbers(filaments: &Filaments, setting: &str, value: &SettingValue) -> SettingValue {
    let SettingValue::One(text) = value else {
        return value.clone();
    };
    if !setting.ends_with("_print_sequence") {
        return value.clone();
    }
    let saved = |word: &str| {
        let position = word.parse().ok().and_then(|number| filaments.to_saved(FileFilament(number)));
        position.map_or_else(|| word.to_owned(), |position| position.0.to_string())
    };
    SettingValue::One(text.split_whitespace().map(saved).collect::<Vec<_>>().join(" "))
}

fn plate_settings<'a>(evidence: &'a Evidence, plate: &PlateId) -> Option<&'a Settings> {
    evidence.plates.iter().find(|found| found.plate == *plate).map(|found| &found.settings)
}
