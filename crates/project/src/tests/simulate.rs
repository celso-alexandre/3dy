use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use slicer_model::exchange::*;
use slicer_model::*;

use super::generate::one;
use crate::colors::{Coloring, referenced, used_colors};
use crate::values::is_filament_reference;
use crate::{Carried, Reconciled, effective, reconcile, write};

const OBJECT_SETTINGS: [&str; 6] =
    ["enable_support", "internal_solid_infill_pattern", "layer_height", "outer_wall_speed", "sparse_infill_density", "wall_loops"];

#[derive(Clone)]
pub struct FileObject {
    pub home: Option<PlateId>,
    pub token: Option<ObjectToken>,
    pub name: String,
    pub color: u8,
    pub settings: Settings,
    pub parts: Vec<Part>,
    pub ranges: BTreeSet<u8>,
}

#[derive(Clone)]
pub struct Item {
    pub object: usize,
    pub transform: Transform,
    pub printable: bool,
}

#[derive(Clone)]
pub struct FilePlate {
    pub origin: Option<PlateId>,
    pub label: String,
    pub settings: Settings,
    pub changes: BTreeSet<u8>,
    pub items: Vec<Item>,
}

#[derive(Clone)]
pub struct File {
    pub filaments: Vec<FilamentRecord>,
    pub project: Settings,
    pub objects: Vec<FileObject>,
    pub plates: Vec<FilePlate>,
    pub outside: Vec<Item>,
    pub json: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tokens {
    PerCopy,
    PerMaster,
}

type CopyKey = (ObjectId, Option<usize>, BTreeMap<ColorId, FileFilament>);

fn to_file(map: &BTreeMap<ColorId, FileFilament>) -> BTreeMap<ColorId, ColorId> {
    map.iter().map(|(color, filament)| (*color, ColorId(filament.0))).collect()
}

fn renumbered_parts(object: &Object, map: &BTreeMap<ColorId, ColorId>) -> Vec<Part> {
    let coloring = Coloring::of(object).renumber(map).expect("every used color is mapped");
    let parts = object.parts.iter().zip(coloring.parts);
    parts
        .map(|(part, (_, paint))| Part {
            color: part.color.map(|color| map[&color]),
            paint: Arc::new(PartPaint { color: paint, finished: slicer_model::Paint::default(), texture: None, ..(*part.paint).clone() }),
            ..part.clone()
        })
        .collect()
}

fn renumbered_settings(settings: &Settings, map: &BTreeMap<ColorId, ColorId>) -> Settings {
    let convert = |(setting, value): (&String, &SettingValue)| {
        let number = is_filament_reference(setting).then(|| referenced(value)).flatten();
        let value = number.map_or(value.clone(), |number| one(&map[&ColorId(number)].0.to_string()));
        (setting.clone(), value)
    };
    settings.iter().map(convert).collect()
}

fn support_slot(document: &Document, plate: &Plate) -> Option<SlotIndex> {
    let value = effective(document, &plate.settings.process, "support_filament")?;
    referenced(value).map(|position| SlotIndex(position - 1))
}

pub fn save(document: &Document, carried: &Carried, tokens: Tokens) -> File {
    let mut filaments: Vec<(PaletteSlot, FilamentRecord)> = Vec::new();
    let mut compatibility = Compatibility::default();
    let mut file =
        File { filaments: vec![], project: Settings::new(), objects: vec![], plates: vec![], outside: vec![], json: vec![] };
    let mut copies: BTreeMap<CopyKey, usize> = BTreeMap::new();
    for (index, plate) in document.plates.iter().enumerate() {
        let mut used: BTreeSet<SlotIndex> =
            plate.placements.iter().flat_map(|placement| placement.color_map.values().copied()).collect();
        used.extend(&plate.reserved_slots);
        used.extend(support_slot(document, plate));
        let mut taken = BTreeSet::new();
        let palette = plate.settings.palette.iter().enumerate().map(|(slot, entry)| {
            if !used.contains(&SlotIndex(slot as u8)) {
                return FileFilament(0);
            }
            let same = |other: &PaletteSlot| other.color == entry.color && other.filament == entry.filament;
            let position =
                filaments.iter().enumerate().position(|(place, (other, _))| same(other) && !taken.contains(&place));
            let position = position.unwrap_or_else(|| {
                let profile = &document.profiles[&entry.filament.profile];
                let SettingValue::One(kind) = &profile.values["filament_type"] else { panic!() };
                let position = FileFilament(filaments.len() as u8 + 1);
                let record =
                    FilamentRecord { position, color: entry.color, kind: kind.clone(), preset: profile.name.clone() };
                filaments.push((entry.clone(), record));
                filaments.len() - 1
            });
            taken.insert(position);
            FileFilament(position as u8 + 1)
        });
        let palette: Vec<FileFilament> = palette.collect();
        let settings = Settings::from([("bed_type".to_string(), one(&plate.settings.plate_type))]);
        compatibility.plates.push(WrittenPlate {
            plate: plate.id.clone(),
            index: index as u32 + 1,
            palette,
            settings: settings.clone(),
        });
        file.plates.push(FilePlate {
            origin: Some(plate.id.clone()),
            label: plate.label.clone(),
            settings,
            changes: plate.reserved_slots.iter().map(|slot| compatibility.plates[index].palette[usize::from(slot.0)].0).collect(),
            items: vec![],
        });
    }
    if filaments.is_empty() {
        let color = super::generate::color(0);
        let record =
            FilamentRecord { position: FileFilament(1), color, kind: "PLA".into(), preset: "PLA Basic".into() };
        filaments.push((document.plates[0].settings.palette[0].clone(), record));
    }
    let count = filaments.len();
    let supports: Vec<u8> = document
        .plates
        .iter()
        .zip(&compatibility.plates)
        .map(|(plate, written)| support_slot(document, plate).map_or(0, |slot| written.palette[usize::from(slot.0)].0))
        .collect();
    let agreed = supports.iter().all(|support| *support == supports[0]);
    let placed = document
        .plates
        .iter()
        .enumerate()
        .flat_map(|(index, plate)| plate.placements.iter().map(move |placement| (Some(index), placement)));
    for (home, placement) in placed.chain(document.unplaced.iter().map(|placement| (None, placement))) {
        let object = &document.objects[&placement.object];
        let colors: BTreeMap<ColorId, FileFilament> = placement
            .color_map
            .iter()
            .map(|(color, slot)| match home {
                Some(home) => (*color, compatibility.plates[home].palette[usize::from(slot.0)]),
                None => (*color, FileFilament((usize::from(slot.0) % count) as u8 + 1)),
            })
            .collect();
        let copy = *copies.entry((object.id.clone(), home, colors.clone())).or_insert_with(|| {
            let map = to_file(&colors);
            let mut settings = Settings::new();
            if let Some(home) = home {
                for setting in OBJECT_SETTINGS {
                    if let Some(value) = effective(document, &document.plates[home].settings.process, setting) {
                        settings.insert(setting.into(), value.clone());
                    }
                }
            }
            if let Some(support) = home.map(|home| supports[home]).filter(|support| *support > 0 && !agreed) {
                settings.insert("support_filament".into(), one(&support.to_string()));
            }
            settings.extend(renumbered_settings(&object.overrides, &map));
            let mut parts = renumbered_parts(object, &map);
            for part in &mut parts {
                part.overrides = renumbered_settings(&part.overrides, &map);
            }
            let token = match tokens {
                Tokens::PerCopy => ObjectToken(format!("{TOKEN_PREFIX}{}", file.objects.len())),
                Tokens::PerMaster => ObjectToken(format!("{TOKEN_PREFIX}{}", object.id.0)),
            };
            compatibility.objects.push(WrittenObject {
                token: token.clone(),
                object: object.id.clone(),
                plate: home.map(|home| document.plates[home].id.clone()),
                placements: vec![],
                colors: colors.clone(),
                settings: settings.clone(),
                parts: parts.iter().map(|part| part.overrides.clone()).collect(),
            });
            let shown = object.parts.iter().filter_map(|part| part.color);
            let color = std::iter::once(object.color).chain(shown).find_map(|color| map.get(&color)).expect("a color").0;
            let home = home.map(|home| document.plates[home].id.clone());
            let name = object.name.clone();
            let ranges = object.reserved_colors.iter().map(|color| map[color].0).collect();
            file.objects.push(FileObject { home, token: Some(token), name, color, settings, parts, ranges });
            file.objects.len() - 1
        });
        compatibility.objects[copy].placements.push(placement.id.clone());
        let item = Item { object: copy, transform: placement.transform.clone(), printable: placement.printable };
        match home {
            Some(home) => file.plates[home].items.push(item),
            None => file.outside.push(item),
        }
    }
    let first = &document.plates[0].settings;
    for using in [&first.printer, &first.process] {
        file.project.extend(document.profiles[&using.profile].values.clone());
        file.project.extend(using.changes.clone());
    }
    let support = if agreed { supports[0] } else { 0 };
    file.project.insert("support_filament".into(), one(&support.to_string()));
    let temperatures = filaments.iter().map(|(slot, _)| {
        match effective(document, &slot.filament, "nozzle_temperature") {
            Some(SettingValue::One(text)) => text.clone(),
            _ => "0".into(),
        }
    });
    file.project.insert("nozzle_temperature".into(), SettingValue::Many(temperatures.collect()));
    file.project.insert("different_settings_to_system".into(), SettingValue::Many(vec![String::new(); count + 2]));
    file.filaments = filaments.into_iter().map(|(_, record)| record).collect();
    compatibility.filaments = file.filaments.clone();
    compatibility.project = file.project.clone();
    file.json = write(document, &compatibility, carried);
    file
}

pub fn load(file: &File) -> (Document, Evidence) {
    let mut evidence =
        Evidence { filaments: file.filaments.clone(), project: file.project.clone(), ..Evidence::default() };
    let mut objects = BTreeMap::new();
    let mut maps = Vec::new();
    for (index, object) in file.objects.iter().enumerate() {
        let id = ObjectId(format!("object-{}", index + 1));
        let raw = Object {
            id: id.clone(),
            name: object.name.clone(),
            color: ColorId(object.color),
            parts: object.parts.clone(),
            overrides: object.settings.clone(),
            reserved_colors: object.ranges.iter().map(|filament| ColorId(*filament)).collect(),
            source: None,
        };
        let to_private: BTreeMap<ColorId, ColorId> = used_colors(&raw).into_iter().zip((1..).map(ColorId)).collect();
        let mut parts = renumbered_parts(&raw, &to_private);
        for (place, part) in parts.iter_mut().enumerate() {
            part.id = PartId(format!("part-{}-{place}", index + 1));
            part.overrides = renumbered_settings(&part.overrides, &to_private);
        }
        evidence.objects.push(ObjectEvidence {
            object: id.clone(),
            token: object.token.clone(),
            name: object.name.clone(),
            universal_identifier: None,
            triangles: parts.iter().map(|part| part.mesh.triangles.len()).collect(),
            colors: to_private.iter().map(|(file, private)| (*private, FileFilament(file.0))).collect(),
            settings: object.settings.clone(),
            parts: object.parts.iter().map(|part| part.overrides.clone()).collect(),
        });
        let overrides = renumbered_settings(&object.settings, &to_private);
        let reserved_colors = raw.reserved_colors.iter().map(|color| to_private[color]).collect();
        objects.insert(id.clone(), Object { color: to_private[&raw.color], parts, overrides, reserved_colors, ..raw });
        maps.push((id, to_private));
    }
    let mut profiles = BTreeMap::new();
    let mut profile = |kind: ProfileKind, name: &str, values: Settings| {
        let id = ProfileId(format!("file:{kind:?}:{name}"));
        let entry = Profile { kind, name: name.into(), source: "file".into(), source_version: String::new(), values };
        profiles.insert(id.clone(), entry);
        ProfileUse { profile: id, changes: Settings::new() }
    };
    let printer = profile(ProfileKind::Printer, "project", file.project.clone());
    let process = profile(ProfileKind::Process, "project", file.project.clone());
    let mut slots: Vec<PaletteSlot> = Vec::new();
    for (index, record) in file.filaments.iter().enumerate() {
        let values = Settings::from([("filament_type".into(), one(&record.kind))]);
        slots.push(PaletteSlot {
            color: record.color,
            name: String::new(),
            feeder_place: None,
            filament: profile(ProfileKind::Filament, &index.to_string(), values),
        });
    }
    let mut number = 0;
    let mut placement = |item: &Item, slot_of: &dyn Fn(u8) -> u8| {
        number += 1;
        let (object, map) = &maps[item.object];
        Placement {
            id: PlacementId(format!("placement-{number}")),
            object: object.clone(),
            transform: item.transform.clone(),
            printable: item.printable,
            color_map: map.iter().map(|(file, private)| (*private, SlotIndex(slot_of(file.0)))).collect(),
        }
    };
    let mut shelf: BTreeSet<u8> = (1..=slots.len() as u8).collect();
    let mut plates = Vec::new();
    for (index, plate) in file.plates.iter().enumerate() {
        let support = file.project.get("support_filament").and_then(referenced);
        let mut used: BTreeSet<u8> =
            plate.items.iter().flat_map(|item| maps[item.object].1.keys().map(|file| file.0)).collect();
        used.extend(support.iter().chain(&plate.changes));
        shelf.retain(|filament| !used.contains(filament));
        let slot_of = |filament: u8| used.iter().position(|other| *other == filament).unwrap() as u8;
        let id = PlateId(format!("plate-{}", index + 1));
        let bed = plate.settings.get("bed_type").cloned().unwrap_or(one(""));
        let SettingValue::One(plate_type) = bed else { panic!() };
        let volume = |from: &u8, to: &u8| if from == to { "0".to_string() } else { "333".to_string() };
        let mut process = process.clone();
        if let Some(support) = support {
            process.changes.insert("support_filament".into(), one(&(slot_of(support) + 1).to_string()));
        }
        plates.push(Plate {
            id: id.clone(),
            label: plate.label.clone(),
            machine: None,
            settings: PlateSettings {
                printer: printer.clone(),
                process,
                plate_type,
                palette: used.iter().map(|filament| slots[usize::from(*filament) - 1].clone()).collect(),
                purge: Purge {
                    multiplier: "1".into(),
                    volumes: used.iter().map(|from| used.iter().map(|to| volume(from, to)).collect()).collect(),
                    into_infill: false,
                    into_objects: false,
                    into_support: true,
                },
            },
            copied_from: Vec::new(),
            accepted: Vec::new(),
            reserved_slots: plate.changes.iter().map(|filament| SlotIndex(slot_of(*filament))).collect(),
            placements: plate.items.iter().map(|item| placement(item, &slot_of)).collect(),
        });
        evidence.plates.push(PlateEvidence {
            plate: id,
            index: index as u32 + 1,
            label: plate.label.clone(),
            palette: used.iter().map(|filament| FileFilament(*filament)).collect(),
            objects: vec![],
            settings: plate.settings.clone(),
        });
    }
    let unplaced = file.outside.iter().map(|item| placement(item, &|filament| filament - 1)).collect();
    let document = Document {
        id: DocumentId("loaded".into()),
        objects,
        profiles,
        plates,
        unplaced,
        detached: vec![],
        shelf: shelf.iter().map(|filament| slots[usize::from(*filament) - 1].clone()).collect(),
        units: std::collections::BTreeMap::new(),
    };
    (document, evidence)
}

pub fn reopen(file: &File) -> Reconciled {
    let (document, evidence) = load(file);
    reconcile(document, &file.json, &evidence)
}

pub fn shown_in_file(file: &File) -> Vec<Vec<Coloring>> {
    let color = |filament: u8| file.filaments[usize::from(filament) - 1].color;
    let show = |item: &Item| {
        let object = &file.objects[item.object];
        let raw = Object {
            id: ObjectId(String::new()),
            name: String::new(),
            color: ColorId(object.color),
            parts: object.parts.clone(),
            overrides: Settings::new(),
            reserved_colors: Default::default(),
            source: None,
        };
        shown(&raw, &used_colors(&raw).into_iter().map(|used| (used, color(used.0))).collect())
    };
    file.plates.iter().map(|plate| plate.items.iter().map(show).collect()).collect()
}

pub fn shown_in_document(document: &Document) -> Vec<Vec<Coloring>> {
    let show_plate = |plate: &Plate| {
        let show = |placement: &Placement| {
            let object = &document.objects[&placement.object];
            let color = |slot: SlotIndex| plate.settings.palette[usize::from(slot.0)].color;
            shown(object, &placement.color_map.iter().map(|(private, slot)| (*private, color(*slot))).collect())
        };
        plate.placements.iter().map(show).collect()
    };
    document.plates.iter().map(show_plate).collect()
}

fn shown(object: &Object, colors: &BTreeMap<ColorId, Color>) -> Coloring {
    let table = super::generate::COLORS.map(super::generate::color);
    let number = |color: &Color| table.iter().position(|other| other == color).map(|place| ColorId(place as u8 + 1));
    let map = colors.iter().map(|(private, color)| (*private, number(color).expect("a known color"))).collect();
    let mut coloring = Coloring::of(object).renumber(&map).expect("every color is mapped");
    if !coloring.parts.is_empty() {
        coloring.color = ColorId(0);
    }
    coloring
}
