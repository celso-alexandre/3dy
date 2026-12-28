use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use serde_json::{Value, json};
use slicer_editor::{Command, Item, PurgeChange, Section, SlotChange, effective};
use slicer_model::{
    Color, Document, Machine, MachineId, Object, PaletteSlot, Plate, PlateId, ProfileKind, ProfileUse, SettingValue,
    Settings, SlotIndex,
};

use super::compile::{Compiler, object_target, plate_target};
use super::{number, text, texts, whole};
use crate::aliases::Aliases;
use crate::answer::{Answer, fields};
use crate::knowledge::{Knowledge, KnownSetting, Owner};
use crate::messages::slot_number;
use crate::prices::{PriceFor, cents};
use crate::text::fail;

const PURGE_LEFT: &str = "purge amounts set by hand between colors that are now on different plates are gone, tell the person; joining the plates again calculates them, undo brings them back";
const PLATE_TYPE: &str = "curr_bed_type";
const MULTIPLIER: &str = "flush_multiplier";
type Notes = BTreeMap<(MachineId, &'static str), String>;

fn without_effect_note(machine: &MachineId, key: &str) -> Option<&'static str> {
    static NOTES: LazyLock<Notes> = LazyLock::new(|| {
        let machines = [slicer_profiles::KOBRA_X, slicer_profiles::KOBRA_X_ACE, slicer_profiles::A1_MINI].map(|name| MachineId(name.to_owned()));
        let of = |machine: MachineId| {
            slicer_profiles::settings_without_effect(&machine).into_iter().map(move |key| {
                let instead = match slicer_profiles::without_effect(&machine, key) {
                    Some(slicer_profiles::WithoutEffect::OtherSetting(other)) => format!(": use {other}"),
                    _ => String::new(),
                };
                ((machine.clone(), key), format!("{key} does nothing on this printer{instead}"))
            })
        };
        machines.into_iter().flat_map(of).collect()
    });
    let known = slicer_profiles::without_effect(machine, key).is_some();
    NOTES.iter().find(|((own, name), _)| known && own == machine && *name == key).map(|(_, note)| note.as_str())
}

const PURGE_SWITCHES: [&str; 3] = ["flush_into_infill", "flush_into_objects", "flush_into_support"];
const MOST_FOUND: usize = 12;
const MOST_CHANGES: usize = 60;
const LONGEST_VALUE: usize = 200;
const PLATE_TYPES: [&str; 7] = [
    "Cool Plate",
    "Textured Cool Plate",
    "Engineering Plate",
    "High Temp Plate",
    "Textured PEI Plate",
    "Supertack Plate",
    "Smooth PEI Plate",
];

pub fn machine_named(machines: &[Machine], name: &str) -> MachineId {
    let plain = |text: &str| text.to_lowercase().replace([' ', '-', '_'], "");
    let wanted = plain(name);
    let found = machines.iter().find(|machine| plain(&machine.id.0) == wanted || plain(&machine.name) == wanted);
    found.map_or_else(|| MachineId(name.to_owned()), |machine| machine.id.clone())
}

pub fn color_text(color: Color) -> String {
    let base = format!("#{:02X}{:02X}{:02X}", color.red, color.green, color.blue);
    if color.alpha == 255 { base } else { format!("{base}{:02X}", color.alpha) }
}

pub fn read_color(text: &str) -> Option<Color> {
    let digits = text.trim().trim_start_matches('#');
    if !digits.is_ascii() || !matches!(digits.len(), 6 | 8) {
        return None;
    }
    let byte = |index: usize| u8::from_str_radix(digits.get(index * 2..index * 2 + 2)?, 16).ok();
    let alpha = if digits.len() == 8 { byte(3)? } else { 255 };
    Some(Color { red: byte(0)?, green: byte(1)?, blue: byte(2)?, alpha })
}

pub fn material(document: &Document, slot: &PaletteSlot) -> String {
    let kind = match effective(&document.profiles, &slot.filament, "filament_type") {
        Some(SettingValue::One(kind)) => kind.as_str(),
        Some(SettingValue::Many(kinds)) => kinds.first().map_or("", String::as_str),
        None => "",
    };
    if kind.is_empty() { "PLA".to_owned() } else { kind.to_owned() }
}

fn shown(value: &SettingValue) -> Value {
    let cut = |text: &str| {
        if text.chars().count() <= LONGEST_VALUE {
            return text.to_owned();
        }
        text.chars().take(LONGEST_VALUE).chain("...".chars()).collect()
    };
    match value {
        SettingValue::One(text) => json!(cut(text)),
        SettingValue::Many(texts) if texts.windows(2).all(|pair| pair[0] == pair[1]) => {
            json!(cut(texts.first().map_or("", String::as_str)))
        }
        SettingValue::Many(texts) => json!(texts.iter().take(16).map(|text| cut(text)).collect::<Vec<_>>()),
    }
}

fn plain(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Bool(is_on) => Some(if *is_on { "1" } else { "0" }.to_owned()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn limits(known: &KnownSetting) -> Value {
    if known.is_switch() {
        return json!([0, 1]);
    }
    if !known.options.is_empty() {
        return json!(known.options.iter().map(|(option, _)| option).collect::<Vec<_>>());
    }
    if known.least.is_none() && known.most.is_none() {
        Value::Null
    } else {
        json!({"min": known.least, "max": known.most})
    }
}

fn section(plate: &Plate, document: &Document, key: &str, knowledge: &Knowledge) -> Option<Owner> {
    let has = |used: &ProfileUse| effective(&document.profiles, used, key).is_some();
    if has(&plate.settings.process) {
        return Some(Owner::Process);
    }
    if has(&plate.settings.printer) {
        return Some(Owner::Printer);
    }
    if plate.settings.palette.iter().any(|slot| has(&slot.filament)) {
        return Some(Owner::Filament);
    }
    knowledge.get(key).map(|known| known.owner)
}

impl Compiler<'_> {
    fn unknown(&self, key: &str) -> Answer {
        let shown: String = key.chars().take(60).collect();
        let keys: Vec<String> = self.knowledge.keys().into_iter().collect();
        let closest: Vec<&String> =
            self.knowledge.search(&shown, keys.iter()).into_iter().take(5).map(|(_, key)| key).collect();
        fail!("unknown_setting", key = shown).with("fix", json!({"closest": closest})).with("op", self.operation)
    }

    fn value(&self, key: &str, wanted: &Value, current: Option<&SettingValue>) -> Result<SettingValue, Answer> {
        let known = self.knowledge.get(key);
        let refused = || {
            let answer = fail!("bad_value", key = key).with("op", self.operation);
            answer
                .with("allowed", known.map_or(Value::Null, limits))
                .with("current", current.map_or(Value::Null, shown))
        };
        let single = |value: &Value| {
            let mut text = plain(value).filter(|text| text.len() <= 20_000).ok_or_else(refused)?;
            let had_percent = matches!(current, Some(SettingValue::One(text)) if text.ends_with('%'));
            if known.is_some_and(|known| known.kind == "Percent" && !text.ends_with('%')) && had_percent {
                text.push('%');
            }
            if known.is_none_or(|known| known.accepts(&text)) { Ok(text) } else { Err(refused()) }
        };
        let is_list = match current {
            Some(current) => matches!(current, SettingValue::Many(_)),
            None => known.is_some_and(KnownSetting::is_list),
        };
        match (wanted, is_list) {
            (Value::Array(_), false) => Err(refused()),
            (Value::Array(items), true) => items.iter().map(single).collect::<Result<_, _>>().map(SettingValue::Many),
            (value, false) => single(value).map(SettingValue::One),
            (value, true) => {
                let count = if let Some(SettingValue::Many(texts)) = current { texts.len().max(1) } else { 1 };
                Ok(SettingValue::Many(vec![single(value)?; count]))
            }
        }
    }

    fn purge_setting(&mut self, plate: &PlateId, key: &str, wanted: &Value) -> Result<bool, Answer> {
        let mut change = PurgeChange::default();
        if key == PLATE_TYPE {
            let plate_type = wanted.as_str().filter(|wanted| PLATE_TYPES.contains(wanted));
            let refused =
                || fail!("bad_value", key = key).with("op", self.operation).with("allowed", json!(PLATE_TYPES));
            let plate_type = plate_type.ok_or_else(refused)?.to_owned();
            self.push(Command::SetPlateType { plate: plate_target(plate), plate_type });
            return Ok(true);
        }
        if key == MULTIPLIER {
            let refused = || {
                fail!("bad_value", key = key).with("op", self.operation).with("allowed", json!({"min": 0, "max": 3}))
            };
            let text = plain(wanted).filter(|text| text.parse::<f64>().is_ok_and(|value| (0.0..=3.0).contains(&value)));
            change.multiplier = Some(text.ok_or_else(refused)?);
        } else {
            let Some(position) = PURGE_SWITCHES.iter().position(|switch| *switch == key) else { return Ok(false) };
            let SettingValue::One(text) = self.value(key, wanted, Some(&SettingValue::One("0".into())))? else {
                return Ok(false);
            };
            let is_on = Some(text == "1");
            let state = self.state()?;
            let machine = state.document.plates.iter().find(|own| own.id == *plate).and_then(|own| own.machine.clone());
            if machine.is_some_and(|machine| slicer_profiles::purges_by_itself(&machine)) {
                self.notes.insert("flush_into_* does nothing on this printer: it purges by itself, outside the piece. The value is kept");
            }
            match position {
                0 => change.into_infill = is_on,
                1 => change.into_objects = is_on,
                _ => change.into_support = is_on,
            }
        }
        self.push(Command::SetPurge { plate: plate_target(plate), change });
        Ok(true)
    }

    pub fn settings(&mut self, operation: &Value) -> Result<(), Answer> {
        let set: Vec<(String, Value)> = operation
            .get("set")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        let reset = texts(operation, "reset");
        let color = whole(operation, "color");
        for name in texts(operation, "on") {
            if name == "all" {
                let plates: Vec<PlateId> = self.state()?.document.plates.iter().map(|plate| plate.id.clone()).collect();
                plates.iter().try_for_each(|plate| self.plate_settings(plate, &set, &reset, color))?;
                continue;
            }
            match self.find(&name)? {
                Item::Plate(plate) => self.plate_settings(&plate, &set, &reset, color)?,
                item => self.piece_settings(&name, &item, &set, &reset)?,
            }
        }
        Ok(())
    }

    fn plate_settings(
        &mut self,
        id: &PlateId,
        set: &[(String, Value)],
        reset: &[String],
        color: Option<u32>,
    ) -> Result<(), Answer> {
        let state = self.state()?;
        let plate = state.plate(id).ok_or_else(|| self.missing(""))?;
        let slots: Vec<SlotIndex> = match color {
            Some(number) => vec![self.slot(plate, number)?],
            None => {
                (0..plate.settings.palette.len()).filter_map(|slot| u8::try_from(slot).ok()).map(SlotIndex).collect()
            }
        };
        let mut wanted: Vec<(&String, Option<&Value>)> =
            set.iter().map(|(key, value)| (key, Some(value).filter(|value| !value.is_null()))).collect();
        wanted.extend(reset.iter().map(|key| (key, None)));
        let mut changes: Vec<(Section, Settings, Vec<String>)> = Vec::new();
        for (key, value) in wanted {
            let is_purge = key == PLATE_TYPE || key == MULTIPLIER || PURGE_SWITCHES.contains(&key.as_str());
            if is_purge {
                let Some(value) = value else {
                    return Err(fail!("no_normal_value", key = key).with("op", self.operation));
                };
                self.purge_setting(id, key, value)?;
                continue;
            }
            let owner = section(plate, &state.document, key, self.knowledge).ok_or_else(|| self.unknown(key))?;
            let sections: Vec<(Section, &ProfileUse)> = match owner {
                Owner::Printer => vec![(Section::Printer, &plate.settings.printer)],
                Owner::Process => vec![(Section::Process, &plate.settings.process)],
                Owner::Filament => {
                    let used = |slot: &SlotIndex| &plate.settings.palette[usize::from(slot.0)].filament;
                    slots.iter().map(|slot| (Section::Filament(*slot), used(slot))).collect()
                }
            };
            for (section, used) in sections {
                let position = changes.iter().position(|(known, ..)| *known == section).unwrap_or_else(|| {
                    changes.push((section, Settings::new(), Vec::new()));
                    changes.len() - 1
                });
                if let Some(note) = plate.machine.as_ref().and_then(|machine| without_effect_note(machine, key)) {
                    self.notes.insert(note);
                }
                match value {
                    Some(value) => {
                        let current = effective(&state.document.profiles, used, key);
                        let value = self.value(key, value, current)?;
                        changes[position].1.insert(key.clone(), value);
                    }
                    None => changes[position].2.push(key.clone()),
                }
            }
        }
        for (section, set, reset) in changes {
            self.push(Command::ChangeSettings { plate: plate_target(id), section, set, reset });
        }
        Ok(())
    }

    fn piece_settings(
        &mut self,
        name: &str,
        item: &Item,
        set: &[(String, Value)],
        reset: &[String],
    ) -> Result<(), Answer> {
        let state = self.state()?;
        let (objects, part) = match item {
            Item::Part(object, part) => (vec![object.clone()], Some(part.clone())),
            _ => (self.objects(&[name.to_owned()])?, None),
        };
        for id in objects {
            let plate = state.copies(&id).next().map(|(plate, _)| plate);
            let mut settings = Settings::new();
            let mut cleared = reset.to_vec();
            for (key, value) in set {
                if value.is_null() {
                    cleared.push(key.clone());
                    continue;
                }
                if !self.knowledge.get(key).is_some_and(|known| known.fits_pieces) {
                    let is_known = self.knowledge.get(key).is_some();
                    let answer = if is_known {
                        fail!("plate_only", key = key).with("op", self.operation)
                    } else {
                        self.unknown(key)
                    };
                    return Err(answer);
                }
                let current = plate.and_then(|plate| effective(&state.document.profiles, &plate.settings.process, key));
                let value = self.value(key, value, current)?;
                settings.insert(key.clone(), value);
            }
            self.push(Command::ChangeOverrides {
                object: object_target(&id),
                part: part.clone().map(Into::into),
                set: settings,
                reset: cleared,
            });
        }
        Ok(())
    }

    pub fn change_plate(&mut self, operation: &Value) -> Result<(), Answer> {
        let id = self.plate(text(operation, "plate").unwrap_or_default())?;
        if let Some(label) = text(operation, "label") {
            self.push(Command::RenamePlate { plate: plate_target(&id), label: label.to_owned() });
        }
        if let Some(name) = text(operation, "accept_warning") {
            let is_own = self.checks.iter().any(|open| open.id == name);
            if !is_own && !super::is_on(operation, "person_said_yes") {
                return Err(super::files::needs_yes(fail!("needs_yes.warning")).with("op", self.operation));
            }
            let own = self.checks.iter().find(|open| open.id == name).map(|open| (open.check.key().to_owned(), open.check.content()));
            let found = own.or_else(|| self.warnings.get(&id).and_then(|known| crate::outside::named_warning(known, name)).map(|found| (found.key.clone(), found.content.clone())));
            let state = self.state()?;
            let acceptance = found.zip(state.plate(&id)).and_then(|((key, content), plate)| plate.acceptance(&key, &content));
            let acceptance = acceptance.ok_or_else(|| fail!("not_found.warning").with("op", self.operation))?;
            self.push(Command::AcceptWarning { plate: plate_target(&id), acceptance, is_accepted: true });
        }
        if let Some(position) = whole(operation, "position") {
            let count = self.state()?.document.plates.len();
            let to = (position as usize - 1).min(count - 1);
            self.push(Command::MovePlate { plate: plate_target(&id), to });
        }
        if let Some(is_split) = operation.get("split").and_then(Value::as_bool) {
            let state = self.state()?;
            let commands = if is_split {
                crate::plates::split(&state.document, self.machines, self.measures, &id, &format!("split {} ", self.operation))
            } else {
                let source = self.tab.source();
                let plates = crate::plates::separated_from(&state.document, &id);
                crate::plates::gather(&state.document, self.machines, &plates, |plate| source.as_ref().map_or(0, |source| source.pauses(plate) + source.layer_codes(plate).len()))
            };
            let commands = commands.map_err(|refusal| fail!("plates_not_changed", reason = refusal.words()).with("op", self.operation))?;
            if is_split && crate::plates::own_purge_left(&state.document, self.machines, &id, &commands) > 0 {
                self.notes.insert(PURGE_LEFT);
            }
            commands.into_iter().for_each(|command| self.push(command));
        }
        if operation.get("remove_unused_colors") == Some(&Value::Bool(true)) {
            self.push(Command::RemoveUnusedColors { plate: plate_target(&id) });
        }
        if let Some(colors) = operation.get("colors").and_then(Value::as_array) {
            self.colors(&id, colors)?;
        }
        if let Some(machine) = text(operation, "machine") {
            let machine = machine_named(self.machines, machine);
            self.printer(&id, &machine)?;
        }
        Ok(())
    }

    fn colors(&mut self, id: &PlateId, colors: &[Value]) -> Result<(), Answer> {
        let state = self.state()?;
        let plate = state.plate(id).ok_or_else(|| self.missing(""))?;
        for (index, wanted) in colors.iter().enumerate() {
            let refused = || fail!("bad_color").with("op", self.operation).with("color", index + 1);
            let color = text(wanted, "hex").map(|hex| read_color(hex).ok_or_else(refused)).transpose()?;
            let existing = plate.settings.palette.get(index);
            let filament = match text(wanted, "material") {
                Some(kind) => Some(self.filament(&state.document, plate, existing, kind)?),
                None => None,
            };
            let name = text(wanted, "name").map(str::to_owned);
            match (existing, u8::try_from(index)) {
                (Some(_), Ok(slot)) => {
                    let name = name.or_else(|| color.map(|_| String::new()));
                    let change = SlotChange { color, name, filament };
                    if change != SlotChange::default() {
                        self.push(Command::ChangeColor { plate: plate_target(id), slot: SlotIndex(slot), change });
                    }
                }
                _ => {
                    let Some(color) = color else { return Err(refused()) };
                    let base = plate.settings.palette.first().map(|slot| slot.filament.clone());
                    let Some(filament) = filament.or(base) else {
                        return Err(fail!("unknown_material", material = "-"));
                    };
                    let slot = PaletteSlot { color, name: name.unwrap_or_default(), feeder_place: None, filament };
                    self.push(Command::AddColor { plate: plate_target(id), slot });
                }
            }
        }
        Ok(())
    }

    fn filament(
        &self,
        document: &Document,
        plate: &Plate,
        existing: Option<&PaletteSlot>,
        kind: &str,
    ) -> Result<ProfileUse, Answer> {
        let slots = existing.into_iter().chain(&plate.settings.palette);
        let slots =
            slots.chain(document.plates.iter().flat_map(|plate| &plate.settings.palette)).chain(&document.shelf);
        let mut known = BTreeSet::new();
        for slot in slots {
            let own = material(document, slot);
            if own.eq_ignore_ascii_case(kind.trim()) {
                return Ok(slot.filament.clone());
            }
            known.insert(own);
        }
        let profile = document.profiles.iter().find(|(_, profile)| {
            let own = profile.values.get("filament_type").map(shown);
            profile.kind == ProfileKind::Filament
                && own.as_ref().and_then(Value::as_str).is_some_and(|own| own.eq_ignore_ascii_case(kind))
        });
        if let Some((id, _)) = profile {
            return Ok(ProfileUse { profile: id.clone(), changes: Settings::new() });
        }
        Err(fail!("unknown_material", material = kind)
            .with("op", self.operation)
            .with("materials_in_this_file", json!(known)))
    }

    pub fn price(&mut self, operation: &Value) -> Result<(), Answer> {
        let price = match number(operation, "per_kg") {
            Some(price) => {
                Some(cents(price).ok_or_else(|| fail!("bad_value", key = "per_kg").with("op", self.operation))?)
            }
            None => None,
        };
        match (text(operation, "material"), text(operation, "plate"), whole(operation, "color")) {
            (Some(material), None, None) if !material.trim().is_empty() && material.len() <= 60 => {
                self.prices.push((PriceFor::Material(material.to_owned()), price));
            }
            (None, Some(plate), Some(number)) => {
                let id = self.plate(plate)?;
                let state = self.state()?;
                let plate = state.plate(&id).ok_or_else(|| self.missing(""))?;
                let slot = &plate.settings.palette[usize::from(self.slot(plate, number)?.0)];
                self.prices
                    .push((PriceFor::Roll { material: material(&state.document, slot), color: slot.color }, price));
            }
            _ => return Err(fail!("price_of_what").with("op", self.operation)),
        }
        Ok(())
    }
}

pub struct Asked<'a> {
    pub query: Option<&'a str>,
    pub color: Option<SlotIndex>,
    pub object: Option<&'a Object>,
}

fn entry(
    knowledge: &Knowledge,
    key: &str,
    value: Option<&SettingValue>,
    normal: Option<&SettingValue>,
    is_changed: bool,
    color: Option<SlotIndex>,
) -> Value {
    let known = knowledge.get(key);
    fields([
        ("key", json!(key)),
        ("name", json!(known.map(|known| known.name))),
        ("group", json!(known.map(|known| known.category).filter(|category| !category.is_empty()))),
        ("value", value.map_or(Value::Null, shown)),
        ("unit", json!(known.map(|known| known.unit).filter(|unit| !unit.is_empty()))),
        ("normal", if is_changed { normal.map_or(json!("not in the profile"), shown) } else { Value::Null }),
        ("changed", if is_changed { json!(true) } else { Value::Null }),
        ("allowed", known.map_or(Value::Null, limits)),
        ("color", json!(color.map(slot_number))),
    ])
}

fn purge_entries(plate: &Plate) -> Vec<(String, SettingValue)> {
    let purge = &plate.settings.purge;
    let switch = |is_on: bool| SettingValue::One(if is_on { "1" } else { "0" }.into());
    let mut entries = vec![
        (PLATE_TYPE.to_owned(), SettingValue::One(plate.settings.plate_type.clone())),
        (MULTIPLIER.to_owned(), SettingValue::One(purge.multiplier.clone())),
    ];
    let switches = [purge.into_infill, purge.into_objects, purge.into_support];
    entries.extend(PURGE_SWITCHES.iter().zip(switches).map(|(key, is_on)| ((*key).to_owned(), switch(is_on))));
    entries
}

pub fn describe(
    document: &Document,
    plate: &Plate,
    knowledge: &Knowledge,
    aliases: &mut Aliases,
    asked: &Asked,
) -> Value {
    let mut sections: Vec<(Option<SlotIndex>, &ProfileUse)> =
        vec![(None, &plate.settings.process), (None, &plate.settings.printer)];
    for (index, slot) in plate.settings.palette.iter().enumerate() {
        let index = SlotIndex(u8::try_from(index).unwrap_or(u8::MAX));
        if asked.color.is_none_or(|color| color == index) {
            sections.push((Some(index), &slot.filament));
        }
    }
    let name = aliases.plate(&plate.id);
    if let Some(object) = asked.object {
        let exceptions = object.overrides.iter().map(|(key, value)| {
            let normal = effective(&document.profiles, &plate.settings.process, key);
            entry(knowledge, key, Some(value), normal, true, None)
        });
        return json!({"piece": aliases.object(&object.id), "exceptions": exceptions.collect::<Vec<_>>()});
    }
    let Some(query) = asked.query else {
        let mut changes = Vec::new();
        let mut total = 0;
        for (color, used) in &sections {
            let profile = document.profiles.get(&used.profile);
            for (key, value) in &used.changes {
                total += 1;
                if changes.len() < MOST_CHANGES {
                    let normal = profile.and_then(|profile| profile.values.get(key));
                    changes.push(fields([
                        ("key", json!(key)),
                        ("name", json!(knowledge.get(key).map(|known| known.name))),
                        ("value", shown(value)),
                        ("normal", normal.map_or(json!("not in the profile"), shown)),
                        ("color", json!(color.map(slot_number))),
                    ]));
                }
            }
        }
        let profile = |used: &ProfileUse| document.profiles.get(&used.profile).map(|profile| profile.name.clone());
        return json!({
            "plate": name,
            "profiles": {"process": profile(&plate.settings.process), "printer": profile(&plate.settings.printer)},
            "changes": total,
            "changed": changes,
        });
    };
    let purge = purge_entries(plate);
    let mut keys: BTreeSet<&String> = purge.iter().map(|(key, _)| key).collect();
    for (_, used) in &sections {
        keys.extend(used.changes.keys());
        keys.extend(document.profiles.get(&used.profile).into_iter().flat_map(|profile| profile.values.keys()));
    }
    let known_keys: Vec<String> = knowledge.keys().into_iter().collect();
    keys.extend(&known_keys);
    let ranked = knowledge.search(query, keys.into_iter());
    let total = ranked.len();
    let best = ranked.first().map_or(0, |(score, _)| *score);
    let mut found = Vec::new();
    for (score, key) in ranked {
        if found.len() >= MOST_FOUND || (best >= 1000 && score < 1000) {
            break;
        }
        if let Some((_, value)) = purge.iter().find(|(known, _)| known == key) {
            let allowed = if key == PLATE_TYPE { json!(PLATE_TYPES) } else { Value::Null };
            let mut entry = entry(knowledge, key, Some(value), None, false, None);
            if let (Some(entry), false) = (entry.as_object_mut(), allowed.is_null()) {
                entry.insert("allowed".into(), allowed);
            }
            found.push(entry);
            continue;
        }
        let owners: Vec<_> =
            sections.iter().filter(|(_, used)| effective(&document.profiles, used, key).is_some()).collect();
        if owners.is_empty() {
            found.push(entry(knowledge, key, None, None, false, None));
            continue;
        }
        let mut last: Option<Value> = None;
        for (color, used) in owners {
            let normal = document.profiles.get(&used.profile).and_then(|profile| profile.values.get(key));
            let is_changed = used.changes.contains_key(key);
            let described = entry(knowledge, key, effective(&document.profiles, used, key), normal, is_changed, *color);
            let mut without_color = described.clone();
            if let Some(fields) = without_color.as_object_mut() {
                fields.remove("color");
            }
            if last.as_ref() != Some(&without_color) {
                found.push(described);
                last = Some(without_color);
            }
        }
    }
    json!({"plate": name, "query": query, "matches": total, "settings": found})
}
