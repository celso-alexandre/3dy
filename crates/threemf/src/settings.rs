use std::collections::BTreeMap;

use serde_json::{Map, Value};
use slicer_model::exchange::{FilamentRecord, FileFilament};
use slicer_model::private::{is_private, is_private_setting};
use slicer_model::{Color, PaletteSlot, Profile, ProfileId, ProfileKind, ProfileUse, SettingValue, Settings};

use crate::identity::profile_identifier;
use crate::keys::{self, Class};

pub type Profiles = BTreeMap<ProfileId, Profile>;

pub const MAXIMUM_FILAMENTS: usize = 255;

pub fn parse_color(text: &str) -> Option<Color> {
    let digits = text.trim().trim_start_matches('#');
    if !matches!(digits.len(), 6 | 8) || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let channel =
        |start: usize| digits.get(start..start + 2).map_or(Some(255), |pair| u8::from_str_radix(pair, 16).ok());
    Some(Color { red: channel(0)?, green: channel(2)?, blue: channel(4)?, alpha: channel(6)? })
}

pub fn color_text(color: Color) -> String {
    let Color { red, green, blue, alpha } = color;
    let mut text = format!("#{red:02X}{green:02X}{blue:02X}");
    if alpha != 255 {
        text.push_str(&format!("{alpha:02X}"));
    }
    text
}

pub fn first(value: &SettingValue) -> &str {
    match value {
        SettingValue::One(text) => text,
        SettingValue::Many(texts) => texts.first().map_or("", String::as_str),
    }
}

pub fn list(value: &SettingValue) -> &[String] {
    match value {
        SettingValue::One(text) => std::slice::from_ref(text),
        SettingValue::Many(texts) => texts,
    }
}

pub fn is_on(text: &str) -> bool {
    matches!(text.trim(), "1" | "true" | "enabled")
}

pub fn joined(value: &SettingValue) -> String {
    list(value).join(",")
}

pub fn from_json(value: &Value) -> Option<SettingValue> {
    let scalar = |value: &Value| match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(if *flag { "1" } else { "0" }.to_string()),
        _ => None,
    };
    match value {
        Value::Array(items) => items.iter().map(scalar).collect::<Option<_>>().map(SettingValue::Many),
        value => scalar(value).map(SettingValue::One),
    }
}

pub fn to_json(value: &SettingValue) -> Value {
    match value {
        SettingValue::One(text) => Value::String(text.clone()),
        SettingValue::Many(texts) => texts.iter().cloned().map(Value::String).collect(),
    }
}

pub fn effective(used: &ProfileUse, profiles: &Profiles) -> Option<Settings> {
    let mut settings = profiles.get(&used.profile)?.values.clone();
    settings.extend(used.changes.iter().map(|(key, value)| (key.clone(), value.clone())));
    Some(settings)
}

pub fn effective_value<'a>(used: &'a ProfileUse, profiles: &'a Profiles, key: &str) -> Option<&'a SettingValue> {
    used.changes.get(key).or_else(|| profiles.get(&used.profile)?.values.get(key))
}

pub fn is_subset(all: &Settings, some: &Settings) -> bool {
    some.iter().all(|(key, value)| all.get(key) == Some(value))
}

pub fn differs_only_by_private(original: &Settings, found: &Settings) -> bool {
    is_subset(original, found)
        && original.iter().all(|(key, value)| found.contains_key(key) || is_private_setting(key, value))
}

pub fn is_same_name(original: &str, found: &str) -> bool {
    original == found || found.is_empty() && is_private(original)
}

pub fn is_same_use(original: (&ProfileUse, &Profiles), found: (&ProfileUse, &Profiles)) -> bool {
    if original.0 == found.0 {
        return true;
    }
    if !differs_only_by_private(&original.0.changes, &found.0.changes) {
        return false;
    }
    match (original.1.get(&original.0.profile), found.1.get(&found.0.profile)) {
        (Some(original), Some(found)) => {
            original.kind == found.kind
                && is_same_name(&original.name, &found.name)
                && differs_only_by_private(&original.values, &found.values)
        }
        _ => false,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Layout {
    Empty,
    Shared,
    Columns(Vec<Vec<usize>>),
    Unusable,
}

#[derive(Clone, Debug, Default)]
pub struct ProjectFile {
    pub values: Map<String, Value>,
    pub filaments: usize,
    owners: Option<Vec<usize>>,
}

impl ProjectFile {
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        let value: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
        let Value::Object(values) = value else { return Err("it is not a JSON object".into()) };
        Ok(Self::new(values))
    }

    pub fn new(values: Map<String, Value>) -> Self {
        let length = |key: &str| values.get(key).and_then(Value::as_array).map_or(0, Vec::len);
        let filaments = match length("filament_settings_id") {
            0 => length("filament_colour"),
            count => count,
        };
        let filaments = filaments.min(MAXIMUM_FILAMENTS);
        let owners = values.get("filament_self_index").and_then(from_json).and_then(|value| {
            let owners = list(&value)
                .iter()
                .map(|text| text.parse::<usize>().ok().filter(|owner| (1..=filaments).contains(owner)))
                .map(|owner| owner.map(|owner| owner - 1))
                .collect::<Option<Vec<_>>>()?;
            (0..filaments).all(|filament| owners.contains(&filament)).then_some(owners)
        });
        Self { values, filaments, owners }
    }

    pub fn get(&self, key: &str) -> Option<SettingValue> {
        self.values.get(key).and_then(from_json)
    }

    pub fn text(&self, key: &str) -> Option<String> {
        self.get(key).map(|value| first(&value).to_string())
    }

    pub fn list(&self, key: &str) -> Vec<String> {
        self.get(key).map(|value| list(&value).to_vec()).unwrap_or_default()
    }

    pub fn settings(&self) -> Settings {
        self.values.iter().filter_map(|(key, value)| Some((key.clone(), from_json(value)?))).collect()
    }

    pub fn layout(&self, value: &Value) -> Layout {
        let count = self.filaments;
        let Value::Array(items) = value else { return Layout::Shared };
        if count == 0 {
            return Layout::Unusable;
        }
        match items.len() {
            0 => Layout::Empty,
            length if length == count => Layout::Columns((0..count).map(|column| vec![column]).collect()),
            length if self.owners.as_ref().is_some_and(|owners| owners.len() == length) => {
                let mut columns = vec![Vec::new(); count];
                for (column, owner) in self.owners.iter().flatten().enumerate() {
                    columns[*owner].push(column);
                }
                Layout::Columns(columns)
            }
            1 => Layout::Shared,
            length if length % count == 0 => {
                let width = length / count;
                Layout::Columns((0..count).map(|owner| (owner * width..(owner + 1) * width).collect()).collect())
            }
            length if length < count => {
                Layout::Columns((0..count).map(|column| vec![if column < length { column } else { 0 }]).collect())
            }
            _ => Layout::Unusable,
        }
    }

    pub fn is_filament_key(&self, key: &str, value: &Value) -> bool {
        keys::class(key) == Class::Filament
            && !matches!(self.layout(value), Layout::Unusable | Layout::Empty)
            && from_json(value).is_some()
    }

    pub fn filament_settings(&self, filament: usize) -> Settings {
        let mut settings = Settings::new();
        for (key, value) in &self.values {
            if !self.is_filament_key(key, value) {
                continue;
            }
            let Some(all) = from_json(value) else { continue };
            let own = match (&all, self.layout(value)) {
                (SettingValue::Many(texts), Layout::Columns(columns)) => match columns.get(filament) {
                    Some(columns) => SettingValue::Many(columns.iter().map(|column| texts[*column].clone()).collect()),
                    None => continue,
                },
                _ => all,
            };
            settings.insert(key.clone(), own);
        }
        settings
    }

    pub fn group(&self, key: &str, position: Position) -> String {
        let texts = self.list(key);
        let has_every_filament = texts.len() >= self.filaments + 2;
        let text = match position {
            Position::Process => texts.first(),
            Position::Filament(filament) => texts.get(filament + 1).filter(|_| has_every_filament),
            Position::Printer => texts.last().filter(|_| has_every_filament),
        };
        text.cloned().unwrap_or_default()
    }

    pub fn groups(&self, key: &str) -> Vec<String> {
        let filaments = (0..self.filaments).map(Position::Filament);
        let positions = [Position::Process].into_iter().chain(filaments).chain([Position::Printer]);
        positions.map(|position| self.group(key, position)).collect()
    }

    pub fn records(&self) -> Vec<FilamentRecord> {
        let (colors, kinds, presets) =
            (self.list("filament_colour"), self.list("filament_type"), self.list("filament_settings_id"));
        (0..self.filaments)
            .map(|filament| FilamentRecord {
                position: FileFilament(filament as u8 + 1),
                color: colors.get(filament).and_then(|text| parse_color(text)).unwrap_or(UNKNOWN_COLOR),
                kind: kinds.get(filament).cloned().unwrap_or_default(),
                preset: presets.get(filament).cloned().unwrap_or_default(),
            })
            .collect()
    }

    pub fn purge_rows(&self) -> Option<Vec<Vec<String>>> {
        let count = self.filaments;
        let cells = self.list("flush_volumes_matrix");
        if count == 0 || cells.is_empty() || !cells.len().is_multiple_of(count * count) {
            return None;
        }
        let numbers = cells.iter().map(|cell| cell.trim().parse::<f64>().ok()).collect::<Option<Vec<_>>>()?;
        let is_valid = numbers.iter().enumerate().all(|(index, number)| {
            let cell = index % (count * count);
            number.is_finite() && *number >= 0.0 && (cell / count != cell % count || number.abs() < 1e-9)
        });
        is_valid.then(|| cells.chunks(count).map(<[String]>::to_vec).collect())
    }

    pub fn multiplier(&self) -> String {
        self.text("printer_flush_multiplier")
            .or_else(|| self.text("flush_multiplier"))
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| "1".into())
    }
}

pub const UNKNOWN_COLOR: Color = Color { red: 0xC8, green: 0xC8, blue: 0xC8, alpha: 255 };

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Position {
    Process,
    Filament(usize),
    Printer,
}

pub fn changed_keys(text: &str) -> impl Iterator<Item = &str> {
    text.split(';').map(str::trim).filter(|key| !key.is_empty())
}

#[derive(Clone, Debug)]
pub struct ProjectProfiles {
    pub printer: ProfileUse,
    pub process: ProfileUse,
    pub slots: Vec<PaletteSlot>,
}

#[derive(Clone, Debug, Default)]
pub struct Origin {
    pub source: String,
    pub version: String,
}

fn freeze(
    (kind, name): (ProfileKind, &str),
    origin: &Origin,
    mut values: Settings,
    changed: &str,
    inherits: String,
    profiles: &mut Profiles,
) -> ProfileUse {
    let mut changes = Settings::new();
    for key in changed_keys(changed) {
        if let Some((key, value)) = values.remove_entry(key) {
            changes.insert(key, value);
        }
    }
    if !inherits.is_empty() {
        values.insert("inherits".into(), SettingValue::One(inherits));
    }
    let profile = Profile {
        kind,
        name: name.to_string(),
        source: origin.source.clone(),
        source_version: origin.version.clone(),
        values,
    };
    let identifier = profile_identifier(&profile);
    profiles.entry(identifier.clone()).or_insert(profile);
    ProfileUse { profile: identifier, changes }
}

pub fn project_profiles(project: &ProjectFile, origin: &Origin, profiles: &mut Profiles) -> ProjectProfiles {
    let (mut printer, mut process) = (Settings::new(), Settings::new());
    for (key, value) in &project.values {
        let Some(value) = from_json(value) else { continue };
        match keys::class(key) {
            Class::Printer => printer.insert(key.clone(), value),
            Class::Process if keys::is_reference(key) => process.insert(key.clone(), SettingValue::One("0".into())),
            Class::Process => process.insert(key.clone(), value),
            Class::Special | Class::Filament => None,
        };
    }
    let mut make = |kind, name: &str, values, position| {
        let changed = project.group("different_settings_to_system", position);
        let inherits = project.group("inherits_group", position);
        freeze((kind, name), origin, values, &changed, inherits, profiles)
    };
    let printer_name = project.text("printer_settings_id").unwrap_or_default();
    let process_name = project.text("print_settings_id").unwrap_or_default();
    let printer = make(ProfileKind::Printer, &printer_name, printer, Position::Printer);
    let process = make(ProfileKind::Process, &process_name, process, Position::Process);
    let slots = project
        .records()
        .into_iter()
        .enumerate()
        .map(|(filament, record)| PaletteSlot {
            color: record.color,
            name: record.preset.clone(),
            feeder_place: None,
            filament: make(
                ProfileKind::Filament,
                &record.preset,
                project.filament_settings(filament),
                Position::Filament(filament),
            ),
        })
        .collect();
    ProjectProfiles { printer, process, slots }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(text: &str) -> ProjectFile {
        ProjectFile::parse(text.as_bytes()).unwrap()
    }

    #[test]
    fn colors_are_read_and_written() {
        for (text, expected) in [("#00AE42", "#00AE42"), ("ffFFff00", "#FFFFFF00"), ("#010203FF", "#010203")] {
            assert_eq!(color_text(parse_color(text).unwrap()), expected);
        }
        for text in ["", "#12345", "#GGGGGG", "#12é456", "#1234567"] {
            assert!(parse_color(text).is_none(), "{text}");
        }
    }

    #[test]
    fn variant_columns_follow_their_owner() {
        let file = project(
            r##"{"filament_settings_id":["a","b"],"filament_colour":["#111111","#222222"],
            "filament_self_index":["1","1","2"],"nozzle_temperature":["1","2","3"],"filament_type":["PLA","PETG"],
            "filament_dev_ams_drying_time":["1","2","3","4"],"filament_flow_ratio":["9"],"filament_notes":"n",
            "filament_cost":["1","2","3","4","5"]}"##,
        );
        let settings = file.filament_settings(0);
        let many = |texts: &[&str]| SettingValue::Many(texts.iter().map(ToString::to_string).collect());
        assert_eq!(settings["nozzle_temperature"], many(&["1", "2"]));
        assert_eq!(file.filament_settings(1)["nozzle_temperature"], many(&["3"]));
        assert_eq!(file.filament_settings(1)["filament_dev_ams_drying_time"], many(&["3", "4"]));
        assert_eq!(settings["filament_flow_ratio"], many(&["9"]));
        assert_eq!(settings["filament_notes"], SettingValue::One("n".into()));
        assert!(!settings.contains_key("filament_cost"));
    }

    #[test]
    fn changed_settings_leave_the_frozen_profile() {
        let file = project(
            r##"{"filament_settings_id":["a"],"filament_colour":["#111111"],"layer_height":"0.12","wall_loops":"2",
            "print_settings_id":"fine","printer_settings_id":"machine","nozzle_diameter":["0.4"],"brand_new":"7",
            "nozzle_temperature":["230"],"support_filament":"1",
            "different_settings_to_system":["layer_height;missing","nozzle_temperature",""],
            "inherits_group":["","base",""]}"##,
        );
        let mut profiles = Profiles::new();
        let origin = Origin { source: "s".into(), version: "1".into() };
        let made = project_profiles(&file, &origin, &mut profiles);
        assert_eq!(made.process.changes.keys().collect::<Vec<_>>(), ["layer_height"]);
        let process = &profiles[&made.process.profile];
        assert_eq!((process.name.as_str(), first(&process.values["brand_new"])), ("fine", "7"));
        assert!(!process.values.contains_key("layer_height"));
        assert_eq!(first(&process.values["support_filament"]), "0");
        assert_eq!(first(&effective(&made.process, &profiles).unwrap()["layer_height"]), "0.12");
        assert_eq!(first(&made.slots[0].filament.changes["nozzle_temperature"]), "230");
        assert_eq!(first(&profiles[&made.slots[0].filament.profile].values["inherits"]), "base");
    }

    #[test]
    fn damaged_purge_tables_are_refused() {
        let with = |cells: &str| {
            project(&format!(r##"{{"filament_settings_id":["a","b"],"flush_volumes_matrix":[{cells}]}}"##)).purge_rows()
        };
        assert_eq!(with(r#""0","5","6","0""#).unwrap(), [["0", "5"], ["6", "0"]]);
        assert_eq!(with(r#""0","5","6","0","0","1","2","0""#).unwrap().len(), 4);
        for cells in [r#""0","5","6""#, r#""1","5","6","0""#, r#""0","x","6","0""#, r#""0","NaN","6","0""#, ""] {
            assert!(with(cells).is_none(), "{cells}");
        }
    }
}
