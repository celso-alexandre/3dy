use slicer_model::{Document, Object, Plate, ProfileUse, SettingValue};

pub fn effective<'a>(document: &'a Document, using: &'a ProfileUse, setting: &str) -> Option<&'a SettingValue> {
    using
        .changes
        .get(setting)
        .or_else(|| document.profiles.get(&using.profile)?.values.get(setting))
}

pub fn effective_for_object<'a>(
    document: &'a Document,
    plate: &'a Plate,
    object: &'a Object,
    setting: &str,
) -> Option<&'a SettingValue> {
    object
        .overrides
        .get(setting)
        .or_else(|| effective(document, &plate.settings.process, setting))
}
