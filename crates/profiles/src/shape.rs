use slicer_model::{SettingValue, Settings};

pub(crate) fn shaped_like(known: Option<&SettingValue>, value: SettingValue) -> SettingValue {
    let single = match &value {
        SettingValue::One(text) => Some(text.clone()),
        SettingValue::Many(texts) => texts.first().filter(|first| texts.iter().all(|text| text == *first)).cloned(),
    };
    match (known, single) {
        (Some(SettingValue::Many(known)), Some(text)) => SettingValue::Many(vec![text; known.len().max(1)]),
        (Some(SettingValue::One(_)), Some(text)) => SettingValue::One(text),
        _ => value,
    }
}

pub(crate) fn used_shape<'a>(frozen: &'a Settings, changes: &'a Settings, key: &str) -> Option<&'a SettingValue> {
    frozen.get(key).or_else(|| changes.get(key))
}
