use std::collections::{BTreeMap, BTreeSet};

use slicer_editor::{Command, Section, effective};
use slicer_mcp::{Knowledge, KnownSetting, plain};
use slicer_model::{Document, Plate, PlateId, ProfileUse, SettingValue, Settings, SlotIndex};
use slicer_profiles::palette_references;

use crate::text::text;

const HIDDEN: [&str; 28] = [
    "bed_custom_model",
    "bed_custom_texture",
    "compatible_machine_expression_group",
    "compatible_printers",
    "compatible_printers_condition",
    "compatible_process_expression_group",
    "compatible_prints",
    "compatible_prints_condition",
    "curr_bed_type",
    "default_filament_profile",
    "default_print_profile",
    "different_settings_to_system",
    "filament_colour",
    "filament_ids",
    "filament_settings_id",
    "filament_type",
    "from",
    "inherits",
    "inherits_group",
    "name",
    "post_process",
    "print_compatible_printers",
    "print_settings_id",
    "printer_model",
    "printer_settings_id",
    "printer_variant",
    "setting_id",
    "version",
];

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub section: Section,
    pub key: String,
    pub name: String,
    pub value: SettingValue,
    pub is_changed: bool,
    pub can_reset: bool,
}

pub enum Editing {
    Switch(bool),
    Options(&'static [(&'static str, &'static str)]),
    Roll,
    Text,
    TooLong,
}

fn sections(plate: &Plate) -> impl Iterator<Item = (Section, &ProfileUse)> {
    let filaments = (0_u8..).map(|slot| Section::Filament(SlotIndex(slot))).zip(plate.settings.palette.iter().map(|slot| &slot.filament));
    [(Section::Process, &plate.settings.process), (Section::Printer, &plate.settings.printer)].into_iter().chain(filaments)
}

fn is_shown(key: &str) -> bool {
    !HIDDEN.contains(&key)
}

const PURGE_SWITCHES: [&str; 3] = ["flush_into_infill", "flush_into_objects", "flush_into_support"];

fn prints_own_purge(machine: Option<&slicer_model::MachineId>) -> bool {
    machine.is_some_and(|machine| machine.0.starts_with("kobra_x"))
}

pub fn no_effect(document: &Document, plate: usize, key: &str) -> Option<slicer_profiles::WithoutEffect> {
    slicer_profiles::without_effect(document.plates.get(plate)?.machine.as_ref()?, key)
}

pub fn entries(document: &Document, plate: usize) -> Vec<Entry> {
    let knowledge = Knowledge::standard();
    let mut entries = Vec::new();
    let Some(plate) = document.plates.get(plate) else { return entries };
    for (section, used) in sections(plate) {
        let normal = document.profiles.get(&used.profile).map(|profile| &profile.values);
        let changed = used.changes.keys();
        let others = normal.into_iter().flat_map(|values| values.keys()).filter(|key| !used.changes.contains_key(*key));
        for key in changed.chain(others).filter(|key| is_shown(key)) {
            let Some(value) = effective(&document.profiles, used, key) else { continue };
            entries.push(Entry {
                section,
                key: key.clone(),
                name: knowledge.get(key).map_or_else(|| key.clone(), |known| known.name.to_owned()),
                value: value.clone(),
                is_changed: used.changes.contains_key(key),
                can_reset: normal.is_some_and(|values| values.contains_key(key)),
            });
        }
    }
    if prints_own_purge(plate.machine.as_ref()) {
        let purge = &plate.settings.purge;
        let switches = [purge.into_infill, purge.into_objects, purge.into_support];
        entries.retain(|entry: &Entry| !PURGE_SWITCHES.contains(&entry.key.as_str()));
        entries.extend(PURGE_SWITCHES.iter().zip(switches).map(|(key, is_on)| Entry {
            section: Section::Process,
            key: (*key).to_owned(),
            name: knowledge.get(key).map_or_else(|| (*key).to_owned(), |known| known.name.to_owned()),
            value: SettingValue::One(if is_on { "1" } else { "0" }.to_owned()),
            is_changed: false,
            can_reset: false,
        }));
    }
    let mut seen: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for entry in &entries {
        seen.entry(entry.name.clone()).or_default().insert(entry.key.clone());
    }
    for entry in entries.iter_mut().filter(|entry| seen[&entry.name].len() > 1) {
        if let Some(known) = knowledge.get(&entry.key).filter(|known| !known.category.is_empty()) {
            entry.name = format!("{} ({})", entry.name, slicer_language::inside_a_sentence(known.category));
        }
    }
    entries.sort_by_cached_key(|entry| (!entry.is_changed, plain(&entry.name), entry.key.clone()));
    entries
}

pub fn changed_count(document: &Document, plate: usize) -> usize {
    let Some(plate) = document.plates.get(plate) else { return 0 };
    sections(plate).map(|(_, used)| used.changes.keys().filter(|key| is_shown(key)).count()).sum()
}

pub fn editing(entry: &Entry) -> Editing {
    let known = Knowledge::standard().get(&entry.key);
    let single = match &entry.value {
        SettingValue::One(value) => Some(value),
        SettingValue::Many(values) => values.first().filter(|first| values.iter().all(|value| value == *first)),
    };
    let is_long = |value: &String| value.contains(['\n', '\r']) || value.len() > 200;
    let has_long = match &entry.value {
        SettingValue::One(value) => is_long(value),
        SettingValue::Many(values) => values.iter().any(is_long),
    };
    match (known, single) {
        _ if has_long => Editing::TooLong,
        _ if palette_references().any(|key| key == entry.key) => Editing::Roll,
        (Some(known), Some(value)) if known.is_switch() => Editing::Switch(value == "1"),
        (Some(known), Some(_)) if !known.options.is_empty() => Editing::Options(&known.options),
        _ => Editing::Text,
    }
}

pub fn shown(entry: &Entry) -> String {
    let value = match &entry.value {
        SettingValue::One(value) => value.clone(),
        SettingValue::Many(values) if values.windows(2).all(|pair| pair[0] == pair[1]) => values.first().cloned().unwrap_or_default(),
        SettingValue::Many(values) => values.join(" ; "),
    };
    let known = Knowledge::standard().get(&entry.key);
    if let Some((_, name)) = known.and_then(|known| known.options.iter().find(|(option, _)| *option == value)) {
        return (*name).to_owned();
    }
    if known.is_some_and(KnownSetting::is_number) { slicer_language::decimal(&value) } else { value }
}

pub fn unit_words(entry: &Entry, value: &str) -> String {
    shown(&Entry { value: SettingValue::One(value.to_owned()), ..entry.clone() })
}

pub fn unit(entry: &Entry) -> &'static str {
    let known = Knowledge::standard().get(&entry.key).filter(|known| known.is_number());
    let value = slicer_view::scene::first(&entry.value);
    known.map(|known| known.unit).filter(|unit| unit.chars().count() <= 6 && value.parse::<f64>().is_ok()).unwrap_or_default()
}

pub fn typed(entry: &Entry, text: &str) -> Option<SettingValue> {
    let known = Knowledge::standard().get(&entry.key);
    let current = match &entry.value {
        SettingValue::One(value) => value.as_str(),
        SettingValue::Many(values) => values.first().map_or("", String::as_str),
    };
    let one = |text: &str| {
        let mut text = text.trim().to_owned();
        if known.is_some_and(KnownSetting::is_number) {
            text = slicer_language::plain_number(&text);
            if current.ends_with('%') && known.is_some_and(|known| known.kind.starts_with("Percent")) && !text.ends_with('%') {
                text.push('%');
            }
        }
        known.is_none_or(|known| known.accepts(&text)).then_some(text)
    };
    match &entry.value {
        SettingValue::One(_) => one(text).map(SettingValue::One),
        SettingValue::Many(values) => {
            let parts: Vec<&str> = text.split(';').collect();
            if parts.len() == 1 {
                return Some(SettingValue::Many(vec![one(text)?; values.len().max(1)]));
            }
            (parts.len() == values.len()).then(|| parts.into_iter().map(one).collect::<Option<_>>().map(SettingValue::Many))?
        }
    }
}

pub fn limits(key: &str) -> Option<(f64, f64)> {
    let known = Knowledge::standard().get(key)?;
    Some((known.least?, known.most?))
}

pub fn change(plate: &PlateId, document: &Document, section: Section, values: Vec<(String, SettingValue)>) -> Option<Command> {
    let own = document.plates.iter().find(|known| known.id == *plate)?;
    let (_, used) = sections(own).find(|(known, _)| *known == section)?;
    let normal = document.profiles.get(&used.profile).map(|profile| &profile.values);
    let (mut set, mut reset) = (Settings::new(), Vec::new());
    for (key, value) in values {
        if normal.and_then(|values| values.get(&key)) != Some(&value) {
            set.insert(key, value);
        } else if used.changes.contains_key(&key) {
            reset.push(key);
        }
    }
    (!set.is_empty() || !reset.is_empty()).then(|| Command::ChangeSettings { plate: plate.clone().into(), section, set, reset })
}

pub fn put_back(plate: &PlateId, entries: &[Entry]) -> (Vec<Command>, usize) {
    let mut commands: Vec<Command> = Vec::new();
    let changed = || entries.iter().filter(|entry| entry.is_changed);
    for entry in changed().filter(|entry| entry.can_reset) {
        let same = commands.iter_mut().find_map(|command| match command {
            Command::ChangeSettings { section, reset, .. } if *section == entry.section => Some(reset),
            _ => None,
        });
        match same {
            Some(reset) => reset.push(entry.key.clone()),
            None => commands.push(Command::ChangeSettings {
                plate: plate.clone().into(),
                section: entry.section,
                set: Settings::new(),
                reset: vec![entry.key.clone()],
            }),
        }
    }
    (commands, changed().filter(|entry| !entry.can_reset).count())
}

pub fn process_value(document: &Document, plate: usize, key: &str) -> Option<String> {
    let process = &document.plates.get(plate)?.settings.process;
    effective(&document.profiles, process, key).map(|value| slicer_view::scene::first(value).to_owned())
}

pub fn section_words(document: &Document, plate: usize, section: Section) -> Option<String> {
    match section {
        Section::Process => None,
        Section::Printer => Some(text("settings.of_printer").to_owned()),
        Section::Filament(slot) => {
            let slot = document.plates.get(plate)?.settings.palette.get(usize::from(slot.0))?;
            Some(crate::color::name(slicer_view::scene::rgb(slot.color)).to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(text: &str) -> SettingValue {
        SettingValue::One(text.to_owned())
    }

    fn sample() -> Document {
        let mut document = crate::edits::tests::sample();
        let process = document.plates[0].settings.process.profile.clone();
        let values = &mut document.profiles.get_mut(&process).expect("a process").values;
        for (key, value) in [("wall_loops", "2"), ("sparse_infill_density", "15%"), ("enable_support", "0"), ("brim_type", "no_brim")] {
            values.insert(key.to_owned(), one(value));
        }
        let changes = &mut document.plates[0].settings.process.changes;
        changes.clear();
        changes.insert("wall_loops".to_owned(), one("4"));
        changes.insert("seam_gap".to_owned(), one("5%"));
        document
    }

    fn entry(document: &Document, key: &str) -> Entry {
        entries(document, 0).into_iter().find(|entry| entry.key == key).expect("the setting is listed")
    }

    #[test]
    fn purging_into_the_piece_is_switched_off_only_on_the_kobra() {
        let mut document = sample();
        for (machine, is_off) in [("kobra_x", true), ("kobra_x7", true), ("a1_mini", false)] {
            document.plates[0].machine = Some(slicer_model::MachineId(machine.to_owned()));
            let listed = entries(&document, 0).iter().filter(|entry| PURGE_SWITCHES.contains(&entry.key.as_str())).count();
            assert_eq!((listed, no_effect(&document, 0, "flush_into_infill").is_some()), (if is_off { 3 } else { 0 }, is_off), "{machine}");
        }
        assert!(no_effect(&document, 0, "wall_loops").is_none());
        let process = document.plates[0].settings.process.profile.clone();
        document.profiles.get_mut(&process).expect("a process").values.insert("flush_into_infill".to_owned(), one("0"));
        document.plates[0].machine = Some(slicer_model::MachineId("kobra_x".to_owned()));
        assert_eq!(entries(&document, 0).iter().filter(|entry| entry.key == "flush_into_infill").count(), 1);
    }

    #[test]
    fn changed_settings_come_first_and_only_known_ones_can_go_back() {
        let document = sample();
        let entries = entries(&document, 0);
        assert_eq!(changed_count(&document, 0), entries.iter().filter(|entry| entry.is_changed).count());
        assert!(entries[0].is_changed && entries[1].is_changed && !entries[2].is_changed);
        assert!(entry(&document, "wall_loops").can_reset && !entry(&document, "seam_gap").can_reset);
        let (commands, left) = put_back(&document.plates[0].id, &entries);
        assert_eq!((commands.len(), left), (1, 1));
        let mut editor = slicer_editor::Editor::new(document);
        editor.run(slicer_editor::Batch::new(slicer_editor::Origin::Person, "test", commands)).expect("put back");
        let changes = &editor.document().plates[0].settings.process.changes;
        assert_eq!(changes.keys().collect::<Vec<_>>(), ["seam_gap"]);
    }

    #[test]
    fn search_ignores_accents_and_finds_keys() {
        let entries = entries(&sample(), 0);
        let keys: Vec<&str> = entries.iter().map(|entry| entry.key.as_str()).collect();
        let rows = |query: &str| Knowledge::standard().rows(query, &keys, "Textured PEI Plate").rows;
        let first = |query: &str| rows(query).first().map(|row| row.key.clone());
        assert_eq!(first("wall_loops").as_deref(), Some("wall_loops"));
        let name = &entry(&sample(), "sparse_infill_density").name;
        assert_eq!(first(&plain(name).to_uppercase()).as_deref(), Some("sparse_infill_density"));
        assert_eq!(first("infill_den").as_deref(), Some("sparse_infill_density"));
        assert!(rows("qqqqq").is_empty());
    }

    #[test]
    fn typed_values_follow_the_rules_of_the_setting() {
        let document = sample();
        let density = entry(&document, "sparse_infill_density");
        assert_eq!(typed(&density, "20"), Some(one("20%")));
        assert_eq!(typed(&density, "12,5 %"), Some(one("12.5%")));
        assert_eq!(typed(&density, "many"), None);
        let walls = entry(&document, "wall_loops");
        assert_eq!((typed(&walls, " 3 "), typed(&walls, "-1")), (Some(one("3")), None));
        let list = Entry { value: SettingValue::Many(vec!["200".to_owned(), "150".to_owned()]), key: "outer_wall_speed".to_owned(), ..walls };
        assert_eq!(typed(&list, "100"), Some(SettingValue::Many(vec!["100".to_owned(); 2])));
        assert_eq!(typed(&list, "100 ; 90,5"), Some(SettingValue::Many(vec!["100".to_owned(), "90.5".to_owned()])));
        assert_eq!(typed(&list, "1;2;3"), None);
    }

    #[test]
    fn choosing_the_normal_value_removes_the_change() {
        let document = sample();
        let plate = document.plates[0].id.clone();
        let change = |value: &str| change(&plate, &document, Section::Process, vec![("wall_loops".to_owned(), one(value))]);
        assert!(matches!(change("2"), Some(Command::ChangeSettings { set, reset, .. }) if set.is_empty() && reset == ["wall_loops"]));
        assert!(matches!(change("3"), Some(Command::ChangeSettings { set, reset, .. }) if set.len() == 1 && reset.is_empty()));
    }
}
