use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use slicer_model::{ProfileKind, SettingValue, Settings};

const DEEPEST: usize = 24;
const LARGEST_FILE: u64 = 64 << 20;
const BOOKKEEPING: [&str; 21] = [
    "base_id",
    "compatible_printers",
    "compatible_printers_condition",
    "compatible_prints",
    "compatible_prints_condition",
    "description",
    "filament_id",
    "filament_settings_id",
    "from",
    "include",
    "inherits",
    "instantiation",
    "is_custom_defined",
    "name",
    "print_settings_id",
    "printer_settings_id",
    "renamed_from",
    "setting_id",
    "type",
    "upward_compatible_machine",
    "version",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preset {
    pub name: String,
    pub inherits: String,
    pub includes: Vec<String>,
    pub is_visible: bool,
    pub filament: String,
    pub renamed_from: Vec<String>,
    pub values: Settings,
}

#[derive(Debug)]
pub enum VendorError {
    Unreadable { path: PathBuf, reason: String },
}

impl std::fmt::Display for VendorError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreadable { path, reason } => write!(formatter, "{}: {reason}", path.display()),
        }
    }
}

impl std::error::Error for VendorError {}

#[derive(Debug)]
enum Entry {
    Loaded(Box<Preset>),
    File(PathBuf),
}

#[derive(Debug)]
pub struct Vendor {
    pub source: String,
    pub version: String,
    entries: [BTreeMap<String, Entry>; 3],
    renamed: [BTreeMap<String, String>; 3],
    models: BTreeMap<String, PathBuf>,
}

fn index(kind: ProfileKind) -> usize {
    match kind {
        ProfileKind::Printer => 0,
        ProfileKind::Process => 1,
        ProfileKind::Filament => 2,
    }
}

impl Vendor {
    pub fn from_folder(profiles: &Path, name: &str, program: &str) -> Result<Self, VendorError> {
        let path = profiles.join(format!("{name}.json"));
        let list = read_json(&path)?;
        let version = text(&list, "version");
        let mut vendor = Self::empty(format!("{program}/{name}"), version);
        for (kind, key) in [
            (ProfileKind::Printer, "machine_list"),
            (ProfileKind::Process, "process_list"),
            (ProfileKind::Filament, "filament_list"),
        ] {
            for entry in list.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_object) {
                let relative = PathBuf::from(text(entry, "sub_path"));
                if stays_inside(&relative) {
                    vendor.entries[index(kind)]
                        .insert(text(entry, "name"), Entry::File(profiles.join(name).join(relative)));
                }
            }
        }
        for entry in list.get("machine_model_list").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_object) {
            let relative = PathBuf::from(text(entry, "sub_path"));
            if stays_inside(&relative) {
                vendor.models.insert(text(entry, "name"), profiles.join(name).join(relative));
            }
        }
        Ok(vendor)
    }

    pub fn models(&self) -> impl Iterator<Item = &str> {
        self.models.keys().map(String::as_str)
    }

    pub fn model_code(&self, model: &str) -> Option<String> {
        let code = text(&read_json(self.models.get(model)?).ok()?, "model_id");
        (!code.is_empty()).then_some(code)
    }

    pub fn from_presets(source: &str, version: &str, presets: Vec<(ProfileKind, Preset)>) -> Self {
        let mut vendor = Self::empty(source.to_owned(), version.to_owned());
        for (kind, preset) in presets {
            vendor.insert(kind, preset);
        }
        vendor
    }

    fn empty(source: String, version: String) -> Self {
        Self { source, version, entries: Default::default(), renamed: Default::default(), models: BTreeMap::new() }
    }

    fn insert(&mut self, kind: ProfileKind, preset: Preset) {
        for old in &preset.renamed_from {
            self.renamed[index(kind)].insert(old.clone(), preset.name.clone());
        }
        self.entries[index(kind)].insert(preset.name.clone(), Entry::Loaded(Box::new(preset)));
    }

    pub fn names(&self, kind: ProfileKind) -> impl Iterator<Item = &str> {
        self.entries[index(kind)].keys().map(String::as_str)
    }

    pub fn preset(&self, kind: ProfileKind, name: &str) -> Option<Preset> {
        let entries = &self.entries[index(kind)];
        let entry = entries.get(name).or_else(|| entries.get(self.renamed[index(kind)].get(name)?))?;
        match entry {
            Entry::Loaded(preset) => Some((**preset).clone()),
            Entry::File(path) => read_json(path).ok().map(|values| from_json(&values)),
        }
    }

    pub fn resolve(&self, kind: ProfileKind, name: &str) -> Option<Settings> {
        self.layers(kind, name, 0)
    }

    pub fn filament_id(&self, name: &str) -> Option<String> {
        let mut next = name.to_owned();
        for _ in 0..DEEPEST {
            let preset = self.preset(ProfileKind::Filament, &next)?;
            if !preset.filament.is_empty() {
                return Some(preset.filament);
            }
            next = preset.inherits;
        }
        None
    }

    fn layers(&self, kind: ProfileKind, name: &str, depth: usize) -> Option<Settings> {
        if depth > DEEPEST {
            return None;
        }
        let preset = self.preset(kind, name)?;
        let mut values =
            if preset.inherits.is_empty() { Settings::new() } else { self.layers(kind, &preset.inherits, depth + 1)? };
        for include in &preset.includes {
            values.extend(self.layers(kind, include, depth + 1)?);
        }
        values.extend(preset.values);
        Some(values)
    }
}

pub fn is_bookkeeping(key: &str) -> bool {
    BOOKKEEPING.contains(&key)
}

fn stays_inside(relative: &Path) -> bool {
    relative.components().all(|part| matches!(part, std::path::Component::Normal(_)))
}

fn read_file(path: &Path) -> Result<Vec<u8>, VendorError> {
    let failed = |reason: String| VendorError::Unreadable { path: path.to_owned(), reason };
    let size = std::fs::metadata(path).map_err(|error| failed(error.to_string()))?.len();
    if size > LARGEST_FILE {
        return Err(failed("too large".to_owned()));
    }
    std::fs::read(path).map_err(|error| failed(error.to_string()))
}

fn read_json(path: &Path) -> Result<Map<String, Value>, VendorError> {
    let failed = |reason: String| VendorError::Unreadable { path: path.to_owned(), reason };
    match serde_json::from_slice(&read_file(path)?).map_err(|error| failed(error.to_string()))? {
        Value::Object(values) => Ok(values),
        _ => Err(failed("not a JSON object".to_owned())),
    }
}

fn text(values: &Map<String, Value>, key: &str) -> String {
    values.get(key).and_then(scalar).unwrap_or_default()
}

fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(if *flag { "1" } else { "0" }.to_owned()),
        _ => None,
    }
}

pub fn setting(value: &Value) -> Option<SettingValue> {
    match value {
        Value::Array(items) => items.iter().map(scalar).collect::<Option<_>>().map(SettingValue::Many),
        value => scalar(value).map(SettingValue::One),
    }
}

fn from_json(json: &Map<String, Value>) -> Preset {
    let list = |key: &str| match json.get(key).and_then(setting) {
        Some(SettingValue::Many(texts)) => texts,
        Some(SettingValue::One(text)) => text.split(';').filter(|text| !text.is_empty()).map(str::to_owned).collect(),
        None => Vec::new(),
    };
    Preset {
        name: text(json, "name"),
        inherits: text(json, "inherits"),
        includes: list("include"),
        is_visible: text(json, "instantiation") == "true",
        filament: text(json, "filament_id"),
        renamed_from: list("renamed_from"),
        values: json
            .iter()
            .filter(|(key, _)| !is_bookkeeping(key) || key.starts_with("compatible_") || key.ends_with("_settings_id"))
            .filter_map(|(key, value)| Some((key.clone(), setting(value)?)))
            .collect(),
    }
}
