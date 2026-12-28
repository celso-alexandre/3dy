use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use slicer_editor::{Command, PlateTarget, PurgeChange, Section, SlotChange};
use slicer_model::{
    Document, MachineId, ObjectId, PaletteSlot, Plate, PlateId, PlateSettings, Profile, ProfileId, ProfileUse,
    SettingValue, Settings, SlotIndex,
};
use slicer_project::same_value;
use slicer_threemf::{purge_filament, purge_table};

use crate::catalog::{Installed, Printer, Target, base_name, value};
use crate::intent::{Intent, TOWER_POSITION, always_kept, choices_with_one_normal, intent, palette_references};
use crate::number;
use crate::shape::shaped_like;

const AUTOMATIC: &str = "-1";
const MOST_PURGE: f64 = 1800.0;
const NOZZLE_VOLUME: f64 = 79.0;
const FALLBACK_HEIGHT: f64 = 0.2;
const HEIGHT_TOLERANCE: f64 = 1e-9;
const SPECIAL_PROCESS: &str = "High Quality";
const SUPPORT_SWITCHES: [&str; 2] = ["enable_support", "raft_layers"];
const FOLLOWS_NOZZLE: [&str; 4] = ["bottom_shell_layers", "initial_layer_print_height", "layer_height", "top_shell_layers"];
const NORMAL_SHARE_OF_NOZZLE: f64 = 0.5;
const THICKEST_SHARE_OF_NOZZLE: f64 = 0.8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RetargetError {
    UnknownPlate(PlateId),
    TooManyColors { colors: usize, places: usize },
}

impl fmt::Display for RetargetError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownPlate(plate) => write!(formatter, "plate {:?} does not exist", plate.0),
            Self::TooManyColors { colors, places } => {
                write!(formatter, "the plate uses {colors} colors and the machine has {places} places")
            }
        }
    }
}

impl std::error::Error for RetargetError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropReason {
    MachineDependent,
    Automatic,
    TowerPosition,
    CustomGcode,
    ShopRule,
    MissingColor,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Machine { from: Option<MachineId>, to: MachineId },
    PlateType { from: String, to: String },
    Profile { section: Section, from: String, to: String },
    MaterialGuessed { slot: SlotIndex, from: String, to: String },
    Dropped { section: Section, key: String, value: SettingValue, normal: Option<SettingValue>, reason: DropReason },
    ShopRule { key: String, value: SettingValue, normal: Option<SettingValue> },
    Limited { key: String, from: String, to: String },
    Purge { cells: usize, kept_larger: usize },
    PurgeIntoInfill { on: bool },
    FeederPlace { slot: SlotIndex, from: Option<u8>, to: Option<u8> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kept {
    pub section: Section,
    pub key: String,
    pub value: SettingValue,
    pub normal: Option<SettingValue>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PieceSetting {
    pub object: ObjectId,
    pub key: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Retargeted {
    pub machine: MachineId,
    pub settings: PlateSettings,
    pub shelf: Option<Vec<PaletteSlot>>,
    pub profiles: BTreeMap<ProfileId, Profile>,
    pub changes: Vec<Change>,
    pub kept: Vec<Kept>,
    pub piece_settings: Vec<PieceSetting>,
}

impl Retargeted {
    pub fn commands(&self, plate: &PlateId) -> Vec<Command> {
        let plate = || PlateTarget::from(plate.clone());
        let profile = |section, profile: &ProfileUse| Command::SetProfile { plate: plate(), section, profile: profile.clone() };
        let purge = &self.settings.purge;
        let profiles = self.profiles.iter().map(|(id, profile)| (id.clone(), profile.clone())).collect();
        let slots = || (0_u8..).map(SlotIndex).zip(&self.settings.palette);
        let mut commands = vec![
            Command::AddProfiles { profiles },
            Command::SetFeederPlaces { plate: plate(), places: slots().map(|(slot, _)| (slot, None)).collect() },
            Command::SetMachine { plate: plate(), machine: Some(self.machine.clone()) },
            profile(Section::Printer, &self.settings.printer),
            profile(Section::Process, &self.settings.process),
            Command::SetPlateType { plate: plate(), plate_type: self.settings.plate_type.clone() },
        ];
        commands.extend(slots().map(|(slot, wanted)| Command::ChangeColor {
            plate: plate(),
            slot,
            change: SlotChange { color: None, name: Some(wanted.name.clone()), filament: Some(wanted.filament.clone()) },
        }));
        commands.push(Command::SetFeederPlaces {
            plate: plate(),
            places: slots().map(|(slot, wanted)| (slot, wanted.feeder_place)).collect(),
        });
        commands.push(Command::SetPurge {
            plate: plate(),
            change: PurgeChange {
                multiplier: Some(purge.multiplier.clone()),
                volumes: is_calculated(&purge.volumes).then(|| purge.volumes.clone()),
                into_infill: Some(purge.into_infill),
                into_objects: Some(purge.into_objects),
                into_support: Some(purge.into_support),
            },
        });
        commands.extend(self.shelf.clone().map(|shelf| Command::SetShelf { shelf }));
        commands
    }
}

pub fn retarget(document: &Document, plate: &PlateId, target: &Target) -> Result<Retargeted, RetargetError> {
    let plate = document
        .plates
        .iter()
        .chain(&document.detached)
        .find(|candidate| candidate.id == *plate)
        .ok_or_else(|| RetargetError::UnknownPlate(plate.clone()))?;
    let used = used_slots(document, plate);
    if used.len() > target.machine.places.len() {
        return Err(RetargetError::TooManyColors { colors: used.len(), places: target.machine.places.len() });
    }
    Ok(Work::new(document, plate, target).run(&used))
}

fn used_slots(document: &Document, plate: &Plate) -> BTreeSet<SlotIndex> {
    let process = &plate.settings.process;
    let is_on = |value: Option<&SettingValue>| value.map(first).and_then(number::parse).is_some_and(|number| number > 0.0);
    let has_supports = plate.placements.iter().any(|placement| {
        let object = document.objects.get(&placement.object);
        SUPPORT_SWITCHES.iter().any(|key| {
            let own = object.and_then(|object| object.overrides.get(*key));
            is_on(own.or_else(|| effective(document, process, key)))
        })
    });
    let by_settings = palette_references()
        .filter(|key| has_supports || !key.starts_with("support_"))
        .filter_map(|key| effective(document, process, key).map(first)?.trim().parse::<u8>().ok()?.checked_sub(1))
        .filter(|slot| !plate.placements.is_empty() && usize::from(*slot) < plate.settings.palette.len())
        .map(SlotIndex);
    let by_pieces = plate.placements.iter().flat_map(|placement| placement.color_map.values().copied());
    by_pieces.chain(plate.reserved_slots.iter().copied()).chain(by_settings).collect()
}

struct Work<'a> {
    document: &'a Document,
    plate: &'a Plate,
    target: &'a Target,
    printer: &'a Printer,
    is_same_printer: bool,
    wider: Option<f64>,
    changes: Vec<Change>,
    kept: Vec<Kept>,
}

impl<'a> Work<'a> {
    fn new(document: &'a Document, plate: &'a Plate, target: &'a Target) -> Self {
        let printer = &*target.printer;
        let model = effective(document, &plate.settings.printer, "printer_model").map(first);
        let nozzle = effective(document, &plate.settings.printer, "nozzle_diameter").map(first).and_then(number::parse);
        let wanted = value(&printer.installed.profile.values, "nozzle_diameter").and_then(number::parse);
        let is_same_printer = model == Some(printer.model()) && nozzle == wanted;
        let wider = nozzle.zip(wanted).filter(|(old, new)| *old > 0.0 && (old - new).abs() > HEIGHT_TOLERANCE).map(|(old, new)| new / old);
        Self { document, plate, target, printer, is_same_printer, wider, changes: Vec::new(), kept: Vec::new() }
    }

    fn run(mut self, used: &BTreeSet<SlotIndex>) -> Retargeted {
        let old = &self.plate.settings;
        if self.plate.machine.as_ref() != Some(&self.target.machine.id) {
            let (from, to) = (self.plate.machine.clone(), self.target.machine.id.clone());
            self.changes.push(Change::Machine { from, to });
        }
        let is_ours = self.printer.owns(&old.printer.profile);
        let printer = self.printer_use(is_ours);
        let process = self.process();
        let plate_type = if is_ours && self.plate.machine.as_ref() == Some(&self.target.machine.id) {
            old.plate_type.clone()
        } else {
            self.target.plate_type.to_owned()
        };
        if plate_type != old.plate_type {
            self.changes.push(Change::PlateType { from: old.plate_type.clone(), to: plate_type.clone() });
        }
        let mut palette: Vec<PaletteSlot> =
            (0_u8..).map(SlotIndex).zip(&old.palette).map(|(slot, old)| self.filament(slot, old)).collect();
        self.feeder_places(&mut palette, used);
        let mut settings = PlateSettings { printer, process, plate_type, palette, purge: old.purge.clone() };
        let same_filaments =
            settings.palette.iter().zip(&old.palette).all(|(new, old)| new.filament.profile == old.filament.profile);
        if !is_ours || !same_filaments {
            self.purge(&mut settings, is_ours);
        }
        let shelf = self.shelf();
        let mut profiles = BTreeMap::new();
        let slots = settings.palette.iter().chain(shelf.iter().flatten()).map(|slot| &slot.filament);
        for used in [&settings.printer, &settings.process].into_iter().chain(slots) {
            if let Some(found) = self.printer.profiles().find(|installed| installed.id == used.profile) {
                profiles.insert(found.id.clone(), found.profile.clone());
            }
        }
        let piece_settings = if self.is_same_printer { Vec::new() } else { self.piece_settings() };
        Retargeted {
            machine: self.target.machine.id.clone(),
            settings,
            shelf,
            profiles,
            changes: self.changes,
            kept: self.kept,
            piece_settings,
        }
    }

    fn name(&self, used: &ProfileUse) -> String {
        self.document.profiles.get(&used.profile).map(|profile| profile.name.clone()).unwrap_or_default()
    }

    fn replace(&mut self, section: Section, old: &ProfileUse, new: &Installed) {
        if old.profile != new.id {
            self.changes.push(Change::Profile { section, from: self.name(old), to: new.profile.name.clone() });
        }
    }

    fn drop(&mut self, section: Section, normal: &Settings, (key, value): (&String, &SettingValue), reason: DropReason) {
        let normal = normal.get(key);
        if !normal.is_some_and(|normal| same_value(key, normal, value)) {
            let (key, value, normal) = (key.clone(), value.clone(), normal.cloned());
            self.changes.push(Change::Dropped { section, key, value, normal, reason });
        }
    }

    fn keep(&mut self, section: Section, normal: &Settings, key: &str, value: &SettingValue, changes: &mut Settings) {
        let known = normal.get(key);
        if known.is_some_and(|known| same_value(key, known, value)) {
            return;
        }
        let value = shaped_like(known, value.clone());
        self.kept.push(Kept { section, key: key.to_owned(), value: value.clone(), normal: known.cloned() });
        changes.insert(key.to_owned(), value);
    }

    fn printer_use(&mut self, is_ours: bool) -> ProfileUse {
        let old = &self.plate.settings.printer;
        let printer = self.printer;
        let normal = &printer.installed.profile.values;
        self.replace(Section::Printer, old, &printer.installed);
        let mut changes = Settings::new();
        for entry @ (key, value) in &old.changes {
            if is_ours {
                self.keep(Section::Printer, normal, key, value, &mut changes);
            } else if key.ends_with("_gcode") {
                self.drop(Section::Printer, normal, entry, DropReason::CustomGcode);
            } else if self.is_same_printer && normal.contains_key(key) {
                self.keep(Section::Printer, normal, key, value, &mut changes);
            } else {
                self.drop(Section::Printer, normal, entry, DropReason::MachineDependent);
            }
        }
        ProfileUse { profile: printer.installed.id.clone(), changes }
    }

    fn process(&mut self) -> ProfileUse {
        let old = &self.plate.settings.process;
        let printer = self.printer;
        let wanted_height = effective(self.document, old, "layer_height").map(first).and_then(number::parse).map(|height| height * self.wider.unwrap_or(1.0));
        let named = [self.name(old), parent(self.document, old)]
            .into_iter()
            .filter(|_| self.is_same_printer)
            .find_map(|name| printer.processes.iter().find(|installed| installed.profile.name == name.trim()));
        let owned = printer.processes.iter().find(|installed| installed.id == old.profile);
        let new_nozzle = value(&printer.installed.profile.values, "nozzle_diameter").and_then(number::parse).unwrap_or(0.0);
        let usual = effective(self.document, &self.plate.settings.printer, "default_print_profile").map(first).unwrap_or_default();
        let is_usual = !usual.is_empty() && [self.name(old), parent(self.document, old)].iter().any(|name| name.trim() == usual) && !old.changes.contains_key("layer_height");
        let is_normal = |height: f64| is_usual || (height - new_nozzle * NORMAL_SHARE_OF_NOZZLE).abs() < HEIGHT_TOLERANCE;
        let normal = self.wider.and(wanted_height).filter(|height| is_normal(*height)).map(|_| printer.normal_process());
        let chosen = owned.or(named).or(normal).unwrap_or_else(|| closest(printer, wanted_height.unwrap_or(FALLBACK_HEIGHT)));
        self.replace(Section::Process, old, chosen);
        let normal = &chosen.profile.values;
        let mut changes = Settings::new();
        let rules = if self.is_same_printer { Settings::new() } else { self.shop_rules(old) };
        for (key, value) in &rules {
            let known = normal.get(key);
            if !known.is_some_and(|known| same_value(key, known, value)) {
                let (key, value) = (key.clone(), value.clone());
                self.changes.push(Change::ShopRule { key: key.clone(), value: value.clone(), normal: known.cloned() });
                changes.insert(key, value);
            }
        }

        for key in always_kept().filter(|key| !rules.contains_key(*key)) {
            let Some(value) = effective(self.document, old, key) else { continue };
            if first(value) == AUTOMATIC && owned.is_none() {
                self.drop(Section::Process, normal, (&key.to_owned(), value), DropReason::Automatic);
            } else if self.wider.is_some() && (FOLLOWS_NOZZLE.contains(&key) || !old.changes.contains_key(key)) {
                self.drop(Section::Process, normal, (&key.to_owned(), value), DropReason::MachineDependent);
            } else if key == "layer_height" {
                let value = self.within_limits(value);
                self.keep(Section::Process, normal, key, &value, &mut changes);
            } else {
                self.keep(Section::Process, normal, key, value, &mut changes);
            }
        }
        let unlisted = if owned.is_some() { Settings::new() } else { self.unlisted_choices(old, normal) };
        for entry @ (key, value) in old.changes.iter().chain(&unlisted) {
            let reason = match intent(key) {
                Intent::Always => continue,
                _ if rules.contains_key(key) => Some(DropReason::ShopRule),
                Intent::Palette if names_a_color(value, self.plate.settings.palette.len()) => None,
                Intent::Palette => Some(DropReason::MissingColor),
                _ if first(value) == AUTOMATIC && owned.is_none() => Some(DropReason::Automatic),
                _ if self.is_same_printer => None,
                Intent::WhenChanged if printer.keeps_other_choices => None,
                Intent::WhenChanged => Some(DropReason::ShopRule),
                _ if TOWER_POSITION.contains(&key.as_str()) => Some(DropReason::TowerPosition),
                _ => Some(DropReason::MachineDependent),
            };
            match reason {
                None => self.keep(Section::Process, normal, key, value, &mut changes),
                Some(reason) => self.drop(Section::Process, normal, entry, reason),
            }
        }
        ProfileUse { profile: chosen.id.clone(), changes }
    }

    fn unlisted_choices(&self, old: &ProfileUse, normal: &Settings) -> Settings {
        let Some(profile) = self.document.profiles.get(&old.profile) else { return Settings::new() };
        let own = choices_with_one_normal().filter(|key| !old.changes.contains_key(*key));
        let differing = own.filter_map(|key| Some((key, profile.values.get(key)?, normal.get(key)?)));
        differing.filter(|(key, value, normal)| !same_value(key, normal, value)).map(|(key, value, _)| (key.to_owned(), value.clone())).collect()
    }

    fn shop_rules(&self, old: &ProfileUse) -> Settings {
        let mut rules = self.printer.house_rules.clone();
        let brim = effective(self.document, old, "brim_type").map(first).unwrap_or_default();
        if !matches!(brim, "" | "auto_brim") {
            rules.remove("brim_type");
        }
        rules
    }

    fn within_limits(&mut self, height: &SettingValue) -> SettingValue {
        let limits = &self.printer.installed.profile.values;
        let limit = |key: &str| value(limits, key).and_then(number::parse).filter(|limit| *limit > 0.0);
        let (Some(wanted), Some(nozzle), Some(most)) =
            (number::parse(first(height)), limit("nozzle_diameter"), limit("max_layer_height"))
        else {
            return height.clone();
        };
        if wanted <= nozzle * THICKEST_SHARE_OF_NOZZLE + HEIGHT_TOLERANCE {
            return height.clone();
        }
        let to = number::text(most);
        self.changes.push(Change::Limited { key: "layer_height".into(), from: first(height).to_owned(), to: to.clone() });
        SettingValue::One(to)
    }

    fn filament(&mut self, slot: SlotIndex, old: &PaletteSlot) -> PaletteSlot {
        let section = Section::Filament(slot);
        let name = self.name(&old.filament);
        let kind = effective(self.document, &old.filament, "filament_type").map(first).unwrap_or_default();
        let owned = self.printer.filaments.iter().find(|installed| installed.id == old.filament.profile);
        let (chosen, is_exact) = match owned {
            Some(owned) => (owned, true),
            None => material(self.printer, &name, &parent(self.document, &old.filament), kind),
        };
        self.replace(section, &old.filament, chosen);
        if !is_exact {
            self.changes.push(Change::MaterialGuessed { slot, from: name.clone(), to: chosen.profile.name.clone() });
        }
        let normal = &chosen.profile.values;
        let mut changes = Settings::new();
        for entry @ (key, value) in &old.filament.changes {
            if owned.is_some() || (self.is_same_printer && normal.contains_key(key) && first(value) != AUTOMATIC) {
                self.keep(section, normal, key, value, &mut changes);
            } else {
                self.drop(section, normal, entry, DropReason::MachineDependent);
            }
        }
        PaletteSlot {
            color: old.color,
            name: if old.name == name { chosen.profile.name.clone() } else { old.name.clone() },
            feeder_place: old.feeder_place,
            filament: ProfileUse { profile: chosen.id.clone(), changes },
        }
    }

    fn shelf(&self) -> Option<Vec<PaletteSlot>> {
        let is_ours = |plate: &Plate| {
            let model = effective(self.document, &plate.settings.printer, "printer_model").map(first);
            plate.id == self.plate.id || model == Some(self.printer.model())
        };
        if !self.document.plates.iter().all(is_ours) {
            return None;
        }
        let mut quiet = Work::new(self.document, self.plate, self.target);
        let shelf: Vec<_> = self.document.shelf.iter().map(|slot| quiet.filament(SlotIndex(0), slot)).collect();
        (shelf != self.document.shelf).then_some(shelf)
    }

    fn feeder_places(&mut self, palette: &mut [PaletteSlot], used: &BTreeSet<SlotIndex>) {
        let places = self.target.machine.places.len();
        let order = (0..palette.len()).filter(|index| is_used(used, *index)).chain((0..palette.len()).filter(|index| !is_used(used, *index)));
        let order: Vec<usize> = order.collect();
        let mut taken = BTreeSet::new();
        let mut wanted = vec![None; palette.len()];
        for index in &order {
            wanted[*index] = palette[*index].feeder_place.filter(|place| usize::from(*place) < places && taken.insert(*place));
        }
        for index in order.into_iter().filter(|index| is_used(used, *index)) {
            if wanted[index].is_none() {
                wanted[index] = (0_u8..).take(places).find(|place| taken.insert(*place)).or_else(|| {
                    let lender = (0..wanted.len()).find(|other| !is_used(used, *other) && wanted[*other].is_some())?;
                    wanted[lender].take()
                });
            }
        }
        for (index, (slot, to)) in palette.iter_mut().zip(wanted).enumerate() {
            if slot.feeder_place != to {
                let changed = Change::FeederPlace { slot: SlotIndex(index as u8), from: slot.feeder_place, to };
                self.changes.push(changed);
                slot.feeder_place = to;
            }
        }
    }

    fn purge(&mut self, settings: &mut PlateSettings, is_ours: bool) {
        let count = settings.palette.len();
        let old = settings.purge.clone();
        let profiles: BTreeMap<ProfileId, Profile> =
            self.printer.profiles().map(|installed| (installed.id.clone(), installed.profile.clone())).collect();
        let filaments: Vec<_> = settings.palette.iter().map(|slot| purge_filament(slot, &profiles)).collect();
        let nozzle = value(&self.printer.installed.profile.values, "nozzle_volume")
            .and_then(number::parse)
            .filter(|volume| *volume > 0.0)
            .unwrap_or(NOZZLE_VOLUME);
        let (volumes, kept_larger) = raised_table(purge_table(&filaments, nozzle), &old.volumes);
        let multiplier = number::parse(&old.multiplier).unwrap_or(1.0);
        settings.purge.multiplier = "1".to_owned();
        settings.purge.volumes = volumes.iter().map(|row| row.iter().map(u32::to_string).collect()).collect();
        let effective = |row: usize, column: usize| {
            old.volumes.get(row).and_then(|row| row.get(column)).and_then(|cell| number::parse(cell)).map(|cell| cell * multiplier)
        };
        let cells = (0..count)
            .flat_map(|row| (0..count).map(move |column| (row, column)))
            .filter(|(row, column)| effective(*row, *column) != Some(f64::from(volumes[*row][*column])))
            .count();
        if cells > 0 {
            self.changes.push(Change::Purge { cells, kept_larger });
        }
        if count > 1 && !is_ours && crate::without_effect(&self.target.machine.id, "flush_into_infill").is_none() {
            let infill = settings.process.changes.get("sparse_infill_density").map(first).or_else(|| {
                let process = profiles.get(&settings.process.profile)?;
                value(&process.values, "sparse_infill_density")
            });
            let on = infill.and_then(number::parse).is_none_or(|density| density > 0.0);
            if settings.purge.into_infill != on {
                settings.purge.into_infill = on;
                self.changes.push(Change::PurgeIntoInfill { on });
            }
        }
    }

    fn piece_settings(&self) -> Vec<PieceSetting> {
        let placed: BTreeSet<&ObjectId> = self.plate.placements.iter().map(|placement| &placement.object).collect();
        let mut found = Vec::new();
        for object in placed.into_iter().filter_map(|id| self.document.objects.get(id)) {
            let keys: BTreeSet<&String> = object
                .overrides
                .keys()
                .chain(object.parts.iter().flat_map(|part| part.overrides.keys()))
                .filter(|key| intent(key) == Intent::Machine)
                .collect();
            found.extend(keys.into_iter().map(|key| PieceSetting { object: object.id.clone(), key: key.clone() }));
        }
        found
    }
}

fn raised_table(mut rule: Vec<Vec<u32>>, old: &[Vec<String>]) -> (Vec<Vec<u32>>, usize) {
    let mut kept_larger = 0;
    if let Some(known) = valid_table(old, rule.len()) {
        for (cell, known) in rule.iter_mut().flatten().zip(known) {
            let known = known.map(f64::round);
            if let Some(known) = known.filter(|known| *known > f64::from(*cell) && *known <= MOST_PURGE) {
                *cell = known as u32;
                kept_larger += 1;
            }
        }
    }
    (rule, kept_larger)
}

pub fn raise_low_purge(document: &Document, plate: &Plate) -> Option<Command> {
    const FAMILY: &str = "Kobra X";
    let settings = &plate.settings;
    let count = settings.palette.len();
    let model = effective(document, &settings.printer, "printer_model").map(first)?;
    if !model.contains(FAMILY) || count < 2 {
        return None;
    }
    let filaments: Vec<_> = settings.palette.iter().map(|slot| purge_filament(slot, &document.profiles)).collect();
    let nozzle = effective(document, &settings.printer, "nozzle_volume").map(first).and_then(number::parse);
    let mut rule = purge_table(&filaments, nozzle.filter(|volume| *volume > 0.0).unwrap_or(NOZZLE_VOLUME));
    let multiplier = number::parse(&settings.purge.multiplier);
    let known = valid_table(&settings.purge.volumes, count);
    let used = used_slots(document, plate);
    if known.as_ref().is_some_and(|known| known.iter().all(Option::is_some)) && !used.is_empty() {
        for (from, row) in rule.iter_mut().enumerate() {
            for (_, cell) in row.iter_mut().enumerate().filter(|(to, _)| !is_used(&used, from) || !is_used(&used, *to)) {
                *cell = 0;
            }
        }
    }
    let is_low = known.as_ref().is_none_or(|known| {
        rule.iter().flatten().zip(known).any(|(rule, known)| known.is_some_and(|known| known * multiplier.unwrap_or(0.0) + 0.5 < f64::from(*rule)))
    });
    if !is_low && multiplier.is_some_and(|multiplier| multiplier >= 1.0) {
        return None;
    }
    let (volumes, _) = raised_table(rule, &settings.purge.volumes);
    let change = PurgeChange {
        multiplier: Some("1".to_owned()),
        volumes: Some(volumes.iter().map(|row| row.iter().map(u32::to_string).collect()).collect()),
        ..PurgeChange::default()
    };
    Some(Command::SetPurge { plate: plate.id.clone().into(), change })
}

fn names_a_color(value: &SettingValue, colors: usize) -> bool {
    first(value).trim().parse::<usize>().is_ok_and(|number| number <= colors)
}

fn is_used(used: &BTreeSet<SlotIndex>, index: usize) -> bool {
    u8::try_from(index).is_ok_and(|index| used.contains(&SlotIndex(index)))
}

fn is_calculated(volumes: &[Vec<String>]) -> bool {
    volumes.iter().flatten().all(|cell| number::parse(cell).is_some())
}

fn valid_table(volumes: &[Vec<String>], count: usize) -> Option<Vec<Option<f64>>> {
    let rows = volumes.get(..count)?;
    let mut cells = Vec::with_capacity(count * count);
    for (index, row) in rows.iter().enumerate() {
        if row.len() != count {
            return None;
        }
        for (column, cell) in row.iter().enumerate() {
            let volume = number::parse(cell);
            if index == column && volume.is_some_and(|volume| volume != 0.0) {
                return None;
            }
            cells.push(volume);
        }
    }
    Some(cells)
}

pub(crate) fn first(value: &SettingValue) -> &str {
    match value {
        SettingValue::One(text) => text,
        SettingValue::Many(texts) => texts.first().map_or("", String::as_str),
    }
}

fn effective<'a>(document: &'a Document, used: &'a ProfileUse, key: &str) -> Option<&'a SettingValue> {
    used.changes.get(key).or_else(|| document.profiles.get(&used.profile)?.values.get(key))
}

fn parent(document: &Document, used: &ProfileUse) -> String {
    document
        .profiles
        .get(&used.profile)
        .and_then(|profile| value(&profile.values, "inherits"))
        .unwrap_or_default()
        .to_owned()
}

fn closest(printer: &Printer, height: f64) -> &Installed {
    let rank = |installed: &Installed| {
        let own = value(&installed.profile.values, "layer_height").and_then(number::parse).unwrap_or(f64::MAX);
        (((own - height).abs() / HEIGHT_TOLERANCE).round(), installed.profile.name.contains(SPECIAL_PROCESS))
    };
    printer
        .processes
        .iter()
        .filter(|installed| Printer::is_general(installed))
        .min_by(|left, right| {
            let (left, right) = (rank(left), rank(right));
            left.0.total_cmp(&right.0).then(left.1.cmp(&right.1))
        })
        .unwrap_or_else(|| printer.normal_process())
}

fn material<'a>(printer: &'a Printer, name: &str, parent: &str, kind: &str) -> (&'a Installed, bool) {
    let by_name = |name: &str| printer.filaments.iter().find(|installed| installed.profile.name == name.trim());
    if let Some(found) = by_name(name).or_else(|| by_name(parent)) {
        return (found, true);
    }
    let by_base = |base: &str| printer.filaments.iter().find(|installed| base_name(&installed.profile.name) == base);
    if printer.shares_filament_names {
        let known = [name, parent].into_iter().map(base_name).filter(|base| !base.is_empty()).find_map(by_base);
        if let Some(found) = known {
            return (found, true);
        }
    }
    let described = format!("{} {}", base_name(name), kind).to_lowercase();
    let matching = || printer.materials.iter().filter(|(word, _)| described.contains(word)).map(|(_, base)| by_base(base));
    if let Some(found) = matching().flatten().next() {
        return (found, matching().next().is_some_and(|best| best.is_some()));
    }
    let is_plain = matching().next().is_none() && (kind.eq_ignore_ascii_case("PLA") || kind.is_empty());
    (printer.normal_filament(), is_plain)
}
