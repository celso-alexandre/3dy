use std::collections::BTreeSet;

use serde_json::{Map, Value};
use slicer_model::private::is_private_setting;
use slicer_model::{Document, Plate, ProfileUse, SettingValue, Settings};

use super::filaments::{Entry, FileFilaments};
use crate::error::{SaveError, Warning};
use crate::keys::{self, Class};
use crate::load::{PLATE_PROCESS_SETTINGS, TRANSMITTANCE};
use crate::purge::{self, PurgeFilament, fill_blank_purge, purge_filament, stored};
use crate::settings::{
    is_same_name,
    Layout, Position, Profiles, ProjectFile, changed_keys, color_text, effective, first, from_json, is_on, list,
    parse_color, to_json,
};
use crate::source::Source;

pub const NEW_VERSION: &str = "02.08.00.00";

const PRINTER_MULTIPLIER: &str = "printer_flush_multiplier";
const KOBRA_X_MULTIPLIER: f64 = 0.7;

fn is_anycubic(values: &Map<String, Value>) -> bool {
    ["printer_model", "printer_settings_id"]
        .iter()
        .filter_map(|key| values.get(*key).and_then(from_json))
        .any(|value| first(&value).to_ascii_lowercase().contains("anycubic"))
}

fn is_kobra_x(values: &Map<String, Value>) -> bool {
    ["printer_model", "printer_settings_id"]
        .iter()
        .filter_map(|key| values.get(*key).and_then(from_json))
        .any(|value| first(&value).to_ascii_lowercase().contains("kobra x"))
}

pub struct ProjectEdit<'a> {
    pub document: &'a Document,
    pub source: Option<&'a Source>,
    pub filaments: &'a FileFilaments,
    pub matches: &'a [Option<usize>],
    pub warnings: &'a mut Vec<Warning>,
}

fn one(text: impl Into<String>) -> SettingValue {
    SettingValue::One(text.into())
}

fn put(values: &mut Map<String, Value>, key: &str, wanted: &SettingValue) {
    if values.get(key).and_then(from_json).as_ref() != Some(wanted) {
        values.insert(key.to_string(), to_json(wanted));
    }
}

fn pick(texts: &[String], columns: &[usize]) -> Vec<String> {
    columns.iter().filter_map(|column| texts.get(*column).cloned()).collect()
}

pub fn effective_process(plate: &Plate, profiles: &Profiles) -> Result<Settings, SaveError> {
    let used = &plate.settings.process;
    let mut settings =
        effective(used, profiles).ok_or_else(|| SaveError::MissingProfile(used.profile.clone()))?;
    let purge = &plate.settings.purge;
    for (key, value) in keys::PURGE_TARGETS.into_iter().zip([purge.into_infill, purge.into_objects, purge.into_support])
    {
        settings.insert(key.into(), one(if value { "1" } else { "0" }));
    }
    Ok(settings)
}

impl ProjectEdit<'_> {
    pub fn run(mut self) -> Result<Map<String, Value>, SaveError> {
        let empty = ProjectFile::default();
        let original = self.source.and_then(|source| source.project.as_ref()).unwrap_or(&empty);
        let mut values = original.values.clone();
        if values.is_empty() {
            for (key, text) in [("from", "project"), ("name", "project_settings"), ("version", NEW_VERSION)] {
                values.insert(key.into(), text.into());
            }
        }
        let plate = self.document.plates.first().ok_or(SaveError::NoPlate)?;
        self.filament_columns(original, &mut values);
        self.main_profiles(original, plate, &mut values)?;
        self.purge(original, plate, &mut values);
        self.groups(original, plate, &mut values);
        self.transmittance(original, &mut values);
        self.towers(&mut values);
        Ok(values)
    }

    fn filament_columns(&mut self, original: &ProjectFile, values: &mut Map<String, Value>) {
        let entries = &self.filaments.entries;
        let is_renumbered = self.filaments.is_renumbered();
        let mut wanted: BTreeSet<&str> =
            entries.iter().flat_map(|entry| entry.settings.keys()).map(String::as_str).collect();
        wanted.remove("inherits");
        let existing: Vec<String> =
            values.keys().filter(|key| keys::class(key) == Class::Filament).cloned().collect();
        wanted.extend(existing.iter().map(String::as_str));
        for key in wanted {
            let raw = original.values.get(key);
            let layout = raw.map(|raw| original.layout(raw));
            if matches!(layout, Some(Layout::Unusable)) && original.filaments > 0 {
                if is_renumbered {
                    self.warnings.push(Warning::UnpreservedFilamentSetting { setting: key.to_string() });
                }
                continue;
            }
            let texts = raw.and_then(from_json).map(|value| list(&value).to_vec()).unwrap_or_default();
            if matches!(layout, Some(Layout::Empty)) && !entries.iter().any(|entry| entry.settings.contains_key(key)) {
                continue;
            }
            let columns: Vec<SettingValue> =
                entries.iter().map(|entry| column(entry, key, &texts, layout.as_ref(), entries)).collect();
            if !matches!(layout, Some(Layout::Columns(_)))
                && raw.is_some()
                && columns.iter().all(|column| raw.and_then(from_json).as_ref() == Some(column))
            {
                continue;
            }
            let is_raw = |(entry, wanted): (&Entry, &SettingValue)| match (&layout, entry.template) {
                (Some(Layout::Columns(columns)), Some(template)) => *list(wanted) == pick(&texts, &columns[template]),
                _ => false,
            };
            if !is_renumbered && entries.iter().zip(&columns).all(is_raw) {
                continue;
            }
            let joined = columns.iter().flat_map(|column| list(column).iter().cloned()).collect();
            put(values, key, &SettingValue::Many(joined));
        }

        let names = entries.iter().map(|entry| entry.name.clone()).collect();
        put(values, "filament_settings_id", &SettingValue::Many(names));
        let raw_colors = original.list("filament_colour");
        let color = |entry: &Entry| {
            let raw = entry.template.and_then(|template| raw_colors.get(template));
            raw.filter(|raw| parse_color(raw) == Some(entry.slot.color) || entry.is_original)
                .cloned()
                .unwrap_or_else(|| color_text(entry.slot.color))
        };
        put(values, "filament_colour", &SettingValue::Many(entries.iter().map(color).collect()));
        self.recolor(original, values);

        for (key, default) in [
            ("filament_map", "1"),
            ("filament_map_2", "0"),
            ("filament_volume_map", "0"),
            ("filament_nozzle_map", "0"),
            ("filament_diameter_map", "0"),
            ("filament_colour_info", ""),
            ("filament_dev_value_count", "1"),
        ] {
            if !is_renumbered {
                break;
            }
            let Some(raw) = original.values.get(key) else { continue };
            let Layout::Columns(columns) = original.layout(raw) else { continue };
            let texts = original.list(key);
            let width = columns.first().map_or(1, Vec::len);
            let own = |entry: &Entry| match entry.template {
                Some(template) => pick(&texts, &columns[template]),
                None => vec![default.to_string(); width],
            };
            put(values, key, &SettingValue::Many(entries.iter().flat_map(own).collect()));
        }
        if is_renumbered && values.contains_key("filament_self_index") {
            let width = |entry: &Entry| {
                entry.settings.get("filament_extruder_variant").map_or(1, |value| list(value).len().max(1))
            };
            let owners = entries
                .iter()
                .enumerate()
                .flat_map(|(position, entry)| std::iter::repeat_n((position + 1).to_string(), width(entry)))
                .collect();
            put(values, "filament_self_index", &SettingValue::Many(owners));
        }
    }

    fn recolor(&self, original: &ProjectFile, values: &mut Map<String, Value>) {
        let Some(SettingValue::Many(mut colors)) = values.get("filament_multi_colour").and_then(from_json) else {
            return;
        };
        let raw_colors = original.list("filament_colour");
        if colors.len() != self.filaments.entries.len() {
            return;
        }
        for (entry, color) in self.filaments.entries.iter().zip(&mut colors) {
            let previous = entry.template.and_then(|template| parse_color(raw_colors.get(template)?));
            if previous != Some(entry.slot.color) {
                *color = color_text(entry.slot.color);
            }
        }
        put(values, "filament_multi_colour", &SettingValue::Many(colors));
    }

    fn main_profiles(
        &mut self,
        original: &ProjectFile,
        plate: &Plate,
        values: &mut Map<String, Value>,
    ) -> Result<(), SaveError> {
        let profiles = &self.document.profiles;
        let name = |used: &ProfileUse| profiles.get(&used.profile).map(|profile| profile.name.clone());
        let missing = |used: &ProfileUse| SaveError::MissingProfile(used.profile.clone());
        let printer = effective(&plate.settings.printer, profiles).ok_or_else(|| missing(&plate.settings.printer))?;
        let process = effective_process(plate, profiles)?;
        for (key, used, class) in [
            ("printer_settings_id", &plate.settings.printer, Class::Printer),
            ("print_settings_id", &plate.settings.process, Class::Process),
        ] {
            let new = name(used).unwrap_or_default();
            if is_same_name(&original.text(key).unwrap_or_default(), &new) {
                continue;
            }
            let is_replaced = original.text(key).is_some_and(|old| !old.is_empty() && old != new);
            put(values, key, &one(new));
            if is_replaced && class == Class::Printer {
                values.retain(|key, value| {
                    keys::class(key) != class
                        || !keys::is_known(key)
                        || from_json(value).is_some_and(|value| is_private_setting(key, &value))
                        || printer.contains_key(key)
                });
            }
        }
        for (key, value) in printer.iter().chain(&process) {
            if key == "inherits" || keys::TOWER.contains(&key.as_str()) || keys::is_reference(key) {
                continue;
            }
            let is_special = keys::class(key) == Class::Special
                || PLATE_PROCESS_SETTINGS.contains(&key.as_str()) && original.values.contains_key(key);
            let raw = values.get(key).and_then(from_json);
            if keys::PURGE_TARGETS.contains(&key.as_str()) {
                let default = if key == "flush_into_support" { "1" } else { "0" };
                let current = raw.as_ref().map_or(default, first);
                if is_on(current) != is_on(first(value)) {
                    put(values, key, value);
                }
            } else if !is_special {
                put(values, key, value);
            }
        }
        for key in keys::REFERENCES {
            let Some(raw) = original.text(key) else { continue };
            let numbers: BTreeSet<u8> = (0..self.document.plates.len())
                .map(|position| self.reference(position, key).unwrap_or(0))
                .collect();
            let agreed = numbers.first().copied().filter(|_| numbers.len() == 1);
            let unused = raw.trim().parse::<usize>().ok().filter(|filament| *filament > 0);
            let number = match (agreed, unused) {
                _ if keys::REPLACED_BY_OBJECT.contains(&key) => continue,
                (Some(0), Some(filament)) => self.filaments.sources.get(filament - 1).copied().flatten().unwrap_or(0),
                (Some(number), _) => number,
                (None, _) => 0,
            };
            if raw.trim() != number.to_string() {
                put(values, key, &one(number.to_string()));
            }
        }
        let loaded_type = self.source.and_then(|source| source.loaded.plates.first()).map(|plate| &plate.settings.plate_type);
        let plate_type = &plate.settings.plate_type;
        if !plate_type.is_empty() && (original.text("curr_bed_type").is_none() || loaded_type != Some(plate_type)) {
            put(values, "curr_bed_type", &one(plate_type.clone()));
        }
        Ok(())
    }

    pub fn reference(&self, plate: usize, key: &str) -> Option<u8> {
        reference(self.document, self.filaments, plate, key)
    }

    fn groups(&self, original: &ProjectFile, plate: &Plate, values: &mut Map<String, Value>) {
        let profiles = &self.document.profiles;
        let process = self.changed(original, &plate.settings.process, Position::Process, values);
        let printer = self.changed(original, &plate.settings.printer, Position::Printer, values);
        let mut different = vec![process];
        different.extend(self.filaments.entries.iter().map(|entry| match entry.template {
            Some(template) => self.changed(original, &entry.slot.filament, Position::Filament(template), values),
            None => join(entry.slot.filament.changes.keys().map(String::as_str)),
        }));
        different.push(printer);
        self.put_groups(original, "different_settings_to_system", different, values);
        let parent = |used: &ProfileUse| {
            let own = profiles.get(&used.profile).and_then(|profile| profile.values.get("inherits"));
            own.map(|value| first(value).to_string()).unwrap_or_default()
        };
        let mut inherits = vec![parent(&plate.settings.process)];
        inherits.extend(self.filaments.entries.iter().map(|entry| parent(&entry.slot.filament)));
        inherits.push(parent(&plate.settings.printer));
        self.put_groups(original, "inherits_group", inherits, values);
        for (key, extra) in [("compatible_machine_expression_group", 1), ("compatible_process_expression_group", 0)] {
            let raw = original.list(key);
            if !self.filaments.is_renumbered() || raw.len() != original.filaments + 2 * extra || raw.is_empty() {
                continue;
            }
            let middle = self
                .filaments
                .entries
                .iter()
                .map(|entry| entry.template.and_then(|template| raw.get(template + extra)).cloned().unwrap_or_default());
            let texts = raw[..extra].iter().cloned().chain(middle).chain(raw[raw.len() - extra..].iter().cloned());
            put(values, key, &SettingValue::Many(texts.collect()));
        }
    }

    fn put_groups(&self, original: &ProjectFile, key: &str, wanted: Vec<String>, values: &mut Map<String, Value>) {
        let known = original.groups(key);
        let is_missing = !original.values.contains_key(key);
        let has_nothing = is_missing && wanted.iter().all(String::is_empty);
        if !has_nothing && (is_missing || self.filaments.is_renumbered() || known != wanted) {
            put(values, key, &SettingValue::Many(wanted));
        }
    }

    fn changed(
        &self,
        original: &ProjectFile,
        used: &ProfileUse,
        position: Position,
        values: &Map<String, Value>,
    ) -> String {
        let raw = original.group("different_settings_to_system", position);
        let class = match position {
            Position::Process => Class::Process,
            Position::Filament(_) => Class::Filament,
            Position::Printer => Class::Printer,
        };
        let mut wanted: BTreeSet<&str> = used
            .changes
            .keys()
            .map(String::as_str)
            .filter(|key| keys::class(key) == class && !keys::is_reference(key))
            .collect();
        if position == Position::Process {
            let is_edited = |key: &&str| values.get(*key) != original.values.get(*key);
            wanted.extend(keys::PURGE_TARGETS.iter().copied().filter(is_edited));
        }
        let own_multiplier = values.get(PRINTER_MULTIPLIER).and_then(from_json);
        if position == Position::Printer
            && (is_kobra_x(values) || is_anycubic(values))
            && own_multiplier.is_some_and(|value| first(&value).trim().parse() != Ok(if is_kobra_x(values) { KOBRA_X_MULTIPLIER } else { 1.0 }))
        {
            wanted.insert(PRINTER_MULTIPLIER);
        }
        let present: BTreeSet<&str> = changed_keys(&raw).collect();
        let is_kept = |key: &&str| {
            wanted.contains(key)
                || original.values.get(*key).and_then(from_json).is_some_and(|value| is_private_setting(key, &value))
                || keys::class(key) != class
                || keys::is_reference(key)
                || !original.values.contains_key(*key)
        };
        if wanted.is_subset(&present) && present.iter().all(is_kept) {
            return raw;
        }
        let kept: BTreeSet<&str> = present.iter().copied().filter(is_kept).chain(wanted.iter().copied()).collect();
        join(kept.into_iter())
    }

    fn purge(&mut self, original: &ProjectFile, plate: &Plate, values: &mut Map<String, Value>) {
        let amount = |text: &str| text.trim().parse::<f64>().ok().filter(|amount| amount.is_finite());
        let multipliers = || self.document.plates.iter().map(|plate| &plate.settings.purge.multiplier);
        let multiplier = multipliers()
            .filter(|text| amount(text).is_some())
            .reduce(|largest, text| if amount(text) > amount(largest) { text } else { largest })
            .unwrap_or(&plate.settings.purge.multiplier);
        let mut differs = multipliers().any(|text| amount(text) != amount(multiplier));
        let has_own_key = values.contains_key(PRINTER_MULTIPLIER);
        if (is_kobra_x(values) || is_anycubic(values)) && !has_own_key {
            put(values, PRINTER_MULTIPLIER, &one(multiplier.clone()));
        }
        if original.values.is_empty() || *multiplier != original.multiplier() {
            if has_own_key {
                put(values, PRINTER_MULTIPLIER, &one(multiplier.clone()));
            }
            let value = match values.get("flush_multiplier") {
                Some(Value::Array(items)) => SettingValue::Many(vec![multiplier.clone(); items.len().max(1)]),
                Some(_) => one(multiplier.clone()),
                None => SettingValue::Many(vec![multiplier.clone()]),
            };
            put(values, "flush_multiplier", &value);
        }
        let entries = &self.filaments.entries;
        let count = entries.len();
        let raw_rows = original.purge_rows();
        if count < 2 && original.filaments < 2 {
            if differs {
                self.warnings.push(Warning::PurgeDiffersBetweenPlates);
            }
            return;
        }
        let profiles = &self.document.profiles;
        let filled: Vec<_> = self
            .document
            .plates
            .iter()
            .map(|plate| {
                let mut settings = plate.settings.clone();
                fill_blank_purge(&mut settings, profiles);
                settings.purge.volumes
            })
            .collect();
        let blocks = raw_rows.as_ref().map_or(1, |rows| rows.len() / original.filaments.max(1)).max(1);
        let purge_filaments: Vec<PurgeFilament> = entries.iter().map(|entry| purge_entry(entry, profiles)).collect();
        let nozzle_volume = purge::nozzle_volume(&plate.settings, profiles);
        let factor = multiplier.trim().parse().unwrap_or(1.0);
        let mut slots_of = vec![Vec::new(); count];
        for (plate, slots) in self.filaments.slots.iter().enumerate() {
            for (slot, number) in slots.iter().enumerate() {
                if let Some(number) = number {
                    slots_of[usize::from(*number) - 1].push((plate, slot));
                }
            }
        }
        let mut cells = Vec::with_capacity(blocks * count * count);
        for block in 0..blocks {
            for from in 0..count {
                for to in 0..count {
                    if from == to {
                        cells.push("0".to_string());
                        continue;
                    }
                    let mut found: Option<String> = None;
                    for (plate, from_slot) in &slots_of[from] {
                        let Some((_, to_slot)) = slots_of[to].iter().find(|(other, _)| other == plate) else { continue };
                        let width = self.filaments.slots[*plate].len();
                        let cell = filled[*plate].get(block * width + from_slot).and_then(|row| row.get(*to_slot));
                        let Some(cell) = cell else { continue };
                        let number = |text: &str| text.trim().parse::<f64>().unwrap_or(0.0);
                        match &found {
                            Some(known) if number(known) != number(cell) => {
                                differs = true;
                                if number(cell) > number(known) {
                                    found = Some(cell.clone());
                                }
                            }
                            Some(_) => {}
                            None => found = Some(cell.clone()),
                        }
                    }
                    let copied = || {
                        let (first, second) = (&entries[from], &entries[to]);
                        let (row, column) = (first.template?, second.template?);
                        let is_original = first.is_original && second.is_original;
                        is_original.then(|| raw_rows.as_ref()?.get(block * original.filaments + row)?.get(column).cloned())?
                    };
                    cells.push(found.or_else(copied).unwrap_or_else(|| {
                        stored(purge::volume(purge_filaments[from], purge_filaments[to], nozzle_volume), factor)
                    }));
                }
            }
        }
        if differs {
            self.warnings.push(Warning::PurgeDiffersBetweenPlates);
        }
        let same = raw_rows.as_ref().is_some_and(|rows| {
            let raw: Vec<_> = rows.iter().flatten().map(|cell| cell.trim().parse::<f64>().ok()).collect();
            raw == cells.iter().map(|cell| cell.trim().parse::<f64>().ok()).collect::<Vec<_>>()
        });
        if !same {
            put(values, "flush_volumes_matrix", &SettingValue::Many(cells));
        }
        if !self.filaments.is_renumbered() {
            return;
        }
        let vector = original.list("flush_volumes_vector");
        if original.filaments > 0 && vector.len() == 2 * original.filaments {
            let texts = entries.iter().flat_map(|entry| match entry.template {
                Some(template) => vector[2 * template..2 * template + 2].to_vec(),
                None => vec!["140".to_string(); 2],
            });
            put(values, "flush_volumes_vector", &SettingValue::Many(texts.collect()));
        }
    }

    fn transmittance(&self, original: &ProjectFile, values: &mut Map<String, Value>) {
        let entries = &self.filaments.entries;
        let raw = original.list(TRANSMITTANCE);
        let is_usable = original.filaments > 0 && raw.len() == original.filaments * original.filaments;
        let tables: Vec<Option<&[String]>> = self
            .document
            .plates
            .iter()
            .map(|plate| {
                let table = list(plate.settings.process.changes.get(TRANSMITTANCE)?);
                (table.len() == plate.settings.palette.len().pow(2)).then_some(table)
            })
            .collect();
        if !is_usable && tables.iter().all(Option::is_none) {
            return;
        }
        let slot_of = |plate: usize, entry: usize| {
            self.filaments.slots[plate].iter().position(|number| number.is_some_and(|number| usize::from(number) == entry + 1))
        };
        let cell = |from: usize, to: usize| {
            let own = tables.iter().enumerate().find_map(|(plate, table)| {
                let width = self.filaments.slots[plate].len();
                table.as_ref()?.get(slot_of(plate, from)? * width + slot_of(plate, to)?).cloned()
            });
            let index = |entry: usize| entries[entry].template.unwrap_or(0);
            own.or_else(|| raw.get(index(from) * original.filaments + index(to)).filter(|_| is_usable).cloned())
                .unwrap_or_else(|| "0".into())
        };
        let count = entries.len();
        let cells = (0..count * count).map(|place| cell(place / count, place % count)).collect();
        put(values, TRANSMITTANCE, &SettingValue::Many(cells));
    }

    fn towers(&self, values: &mut Map<String, Value>) {
        for key in keys::TOWER {
            let raw = values.get(key).and_then(from_json).map(|value| list(&value).to_vec()).unwrap_or_default();
            let plates = &self.document.plates;
            let position = |index: usize| {
                let own = plates[index].settings.process.changes.get(key).map(|value| first(value).to_string());
                own.or_else(|| self.matches[index].and_then(|position| raw.get(position).cloned()))
                    .or_else(|| raw.first().cloned())
            };
            let Some(positions) = (0..plates.len()).map(position).collect::<Option<Vec<_>>>() else { continue };
            let in_app = |index: usize| raw.get(index).or_else(|| raw.first());
            let known = self.source.map(|source| source.plates.len());
            let already = plates.len() <= raw.len() || known == Some(plates.len());
            let is_same = positions.iter().enumerate().all(|(index, position)| in_app(index) == Some(position));
            if !(already && is_same) {
                put(values, key, &SettingValue::Many(positions));
            }
        }
    }
}

pub fn reference(document: &Document, filaments: &FileFilaments, plate: usize, key: &str) -> Option<u8> {
    let settings = &document.plates[plate].settings;
    let used = &settings.process;
    let value = used.changes.get(key).or_else(|| document.profiles.get(&used.profile)?.values.get(key))?;
    let slot: usize = first(value).trim().parse().ok().filter(|slot| *slot > 0)?;
    filaments.slots[plate].get(slot - 1).copied().flatten()
}

fn purge_entry(entry: &Entry, profiles: &Profiles) -> PurgeFilament {
    let is_support = entry.settings.get("filament_is_support").map(|value| is_on(first(value)));
    match is_support {
        Some(is_support) => PurgeFilament { color: Some(entry.slot.color), is_support },
        None => purge_filament(&entry.slot, profiles),
    }
}

fn join<'a>(keys: impl Iterator<Item = &'a str>) -> String {
    keys.collect::<Vec<_>>().join(";")
}

fn column(entry: &Entry, key: &str, texts: &[String], layout: Option<&Layout>, entries: &[Entry]) -> SettingValue {
    if let Some(value) = entry.settings.get(key) {
        return value.clone();
    }
    if key == "filament_ids" && !entry.is_original {
        return SettingValue::Many(vec![String::new()]);
    }
    let columns = match layout {
        Some(Layout::Columns(columns)) => Some(columns),
        Some(Layout::Shared) => return SettingValue::Many(texts.to_vec()),
        _ => None,
    };
    if let Some(columns) = columns.and_then(|columns| columns.get(entry.template.unwrap_or(0))) {
        return SettingValue::Many(pick(texts, columns));
    }
    let other = entries.iter().find_map(|entry| entry.settings.get(key));
    let is_optional = other.is_some_and(|value| first(value) == "nil");
    match other {
        Some(value) if !is_optional => value.clone(),
        _ => SettingValue::Many(vec!["nil".into()]),
    }
}
