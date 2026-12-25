use std::collections::BTreeSet;

use slicer_model::{Document, Profile, ProfileUse, SettingValue, Settings};

use crate::notice::{Notice, SettingPlace};
use slicer_model::private::is_gcode;

pub fn custom_gcode(document: &Document, known: &dyn Fn(&Profile) -> Option<Settings>) -> Vec<Notice> {
    let mut notices = Vec::new();
    visit(document, &mut |place, using| {
        let profile = document.profiles.get(&using.profile);
        let expected = profile.and_then(known).unwrap_or_default();
        let frozen = profile.map(|profile| &profile.values);
        let settings: BTreeSet<&String> = frozen.into_iter().flat_map(Settings::keys).chain(using.changes.keys()).collect();
        for setting in settings.into_iter().filter(|setting| is_gcode(setting)) {
            if let Some(value) = using.changes.get(setting).or_else(|| frozen?.get(setting)) {
                compare(&mut notices, &place, setting, value, expected.get(setting));
            }
        }
    });
    notices.extend(override_gcode(document));
    notices
}

pub fn changed_gcode(document: &Document) -> Vec<Notice> {
    let mut notices = Vec::new();
    visit(document, &mut |place, using| {
        let frozen = document.profiles.get(&using.profile).map(|profile| &profile.values);
        for (setting, value) in using.changes.iter().filter(|(setting, _)| is_gcode(setting)) {
            compare(&mut notices, &place, setting, value, frozen.and_then(|values| values.get(setting)));
        }
    });
    notices.extend(override_gcode(document));
    notices
}

fn override_gcode(document: &Document) -> Vec<Notice> {
    let mut notices = Vec::new();
    for object in document.objects.values() {
        let places = std::iter::once((None, &object.overrides))
            .chain(object.parts.iter().map(|part| (Some(part.id.clone()), &part.overrides)));
        for (part, overrides) in places {
            let place = SettingPlace::Object { object: object.id.clone(), part };
            for (setting, value) in overrides.iter().filter(|(setting, _)| is_gcode(setting)) {
                compare(&mut notices, &place, setting, value, None);
            }
        }
    }
    notices
}

fn visit(document: &Document, visitor: &mut dyn FnMut(SettingPlace, &ProfileUse)) {
    for plate in document.plates.iter().chain(&document.detached) {
        visitor(SettingPlace::Printer { plate: plate.id.clone() }, &plate.settings.printer);
        visitor(SettingPlace::Process { plate: plate.id.clone() }, &plate.settings.process);
        for (slot, entry) in plate.settings.palette.iter().enumerate() {
            visitor(SettingPlace::Slot { plate: plate.id.clone(), slot }, &entry.filament);
        }
    }
    for (slot, entry) in document.shelf.iter().enumerate() {
        visitor(SettingPlace::Shelf { slot }, &entry.filament);
    }
}

fn compare(
    notices: &mut Vec<Notice>,
    place: &SettingPlace,
    setting: &str,
    value: &SettingValue,
    known: Option<&SettingValue>,
) {
    let found = lines(value);
    let unchanged = match known {
        Some(known) => lines(known) == found,
        None => found.iter().all(String::is_empty),
    };
    if !unchanged {
        notices.push(Notice::CustomGcode {
            place: place.clone(),
            setting: setting.to_owned(),
            value: value.clone(),
            known: known.cloned(),
        });
    }
}

fn lines(value: &SettingValue) -> Vec<String> {
    let texts = match value {
        SettingValue::One(text) => std::slice::from_ref(text),
        SettingValue::Many(texts) => texts.as_slice(),
    };
    texts.iter().map(|text| text.replace("\r\n", "\n").trim().to_owned()).collect()
}
