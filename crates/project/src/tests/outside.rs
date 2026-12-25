use slicer_model::exchange::FileFilament;
use std::collections::BTreeSet;

use slicer_model::{Color, Document, Object, Plate, SettingValue, Settings, SlotIndex};

use super::generate::{COLORS, color, document, many, one};
use super::random::Random;
use super::simulate::*;
use crate::colors::Coloring;
use crate::{Carried, Importance, Notice};

const CASES: u64 = 3000;

pub fn noise(file: &mut File) {
    let convert = |settings: &mut Settings| {
        for (setting, value) in settings.iter_mut() {
            *value = match (setting.as_str(), &*value) {
                ("different_settings_to_system" | "bed_type" | "support_filament", value) => value.clone(),
                ("enable_arc_fitting", _) => one("enabled"),
                ("internal_solid_infill_pattern", _) => one("rectilinear"),
                ("travel_speed", SettingValue::One(text)) => SettingValue::Many(vec![format!("{text}.0"), text.clone()]),
                (_, SettingValue::One(text)) => many(&[text]),
                (_, SettingValue::Many(texts)) if texts.len() == 1 => one(&texts[0]),
                (_, value) => value.clone(),
            };
        }
    };
    convert(&mut file.project);
    file.project.insert("version".into(), one("02.08.01.55"));
    file.project.insert("some_new_setting".into(), one("3"));
    for object in &mut file.objects {
        convert(&mut object.settings);
        object.parts.iter_mut().for_each(|part| convert(&mut part.overrides));
    }
    for record in &mut file.filaments {
        record.preset = format!("{}(work.3mf)", record.preset);
    }
}

fn assert_same(expected: &Document, found: &Document, seed: u64) {
    assert_eq!(expected.profiles, found.profiles, "profiles, seed {seed}");
    assert_eq!(expected.objects, found.objects, "objects, seed {seed}");
    assert_eq!(expected.plates, found.plates, "plates, seed {seed}");
    assert_eq!(expected, found, "seed {seed}");
}

#[test]
fn nothing_changes_without_an_outside_edit() {
    for seed in 0..CASES {
        let original = document(&mut Random::new(seed));
        for tokens in [Tokens::PerCopy, Tokens::PerMaster] {
            let file = save(&original, &Carried::default(), tokens);
            let result = reopen(&file);
            if tokens == Tokens::PerMaster {
                let settings = |document: &Document| -> Vec<_> {
                    document.plates.iter().map(|plate| (plate.id.clone(), plate.settings.clone())).collect()
                };
                assert_eq!(settings(&original), settings(&result.document), "seed {seed}");
                let objects = |document: &Document| -> Vec<Object> {
                    let objects = document.objects.values().cloned();
                    objects.map(|object| Object { reserved_colors: BTreeSet::new(), ..object }).collect()
                };
                assert_eq!(objects(&original), objects(&result.document), "seed {seed}");
                for (plate, after) in file.plates.iter().zip(&result.document.plates) {
                    check_reserved(&file, plate, &result.document, after, &format!("seed {seed}"));
                }
                assert_eq!(shown_in_document(&result.document), shown_in_order(&file, &result.document), "seed {seed}");
            } else {
                assert_same(&original, &result.document, seed);
                assert_eq!(result.notices, vec![], "seed {seed}");
            }
        }
    }
}

#[test]
fn a_plain_save_elsewhere_changes_nothing() {
    for seed in 0..CASES {
        let original = document(&mut Random::new(seed));
        let mut file = save(&original, &Carried::default(), Tokens::PerCopy);
        noise(&mut file);
        let result = reopen(&file);
        let other = result.notices.iter().find(|notice| !matches!(notice, Notice::CheckPlate { .. }));
        assert_eq!(other, None, "seed {seed}");
        if result.notices.is_empty() {
            assert_same(&original, &result.document, seed);
        }
    }
}

#[test]
fn saving_twice_is_stable() {
    for seed in 0..CASES / 4 {
        let original = document(&mut Random::new(seed));
        let first = save(&original, &Carried::default(), Tokens::PerCopy);
        let again = reopen(&first);
        let second = save(&again.document, &again.carried, Tokens::PerCopy);
        assert_eq!(first.json, second.json, "seed {seed}");
    }
}

#[test]
fn a_change_to_one_plate_stays_there() {
    for seed in 0..CASES {
        let mut random = Random::new(seed);
        let original = document(&mut random);
        let mut edited = original.clone();
        let index = random.below(edited.plates.len());
        let settings = &mut edited.plates[index].settings;
        settings.process.changes.insert("layer_height".into(), one("0.31"));
        settings.process.changes.insert("brim_width".into(), one("9"));
        settings.plate_type = "Engineering Plate".into();
        settings.purge.multiplier = "3".into();
        settings.palette[0].filament.changes.insert("nozzle_temperature".into(), one("251"));
        settings.palette[0].color = color(*random.pick(&COLORS));
        let mut file = save(&edited, &Carried::default(), Tokens::PerCopy);
        if random.chance(50) {
            noise(&mut file);
        }
        let result = reopen(&file);
        if result.notices.iter().any(|notice| notice.importance() == Importance::Check) {
            continue;
        }
        for (place, (before, after)) in original.plates.iter().zip(&result.document.plates).enumerate() {
            let expected = if place == index { &edited.plates[place] } else { before };
            assert_eq!(expected, after, "seed {seed}");
        }
    }
}

fn duplicate(file: &mut File, object: usize) -> usize {
    file.objects.push(file.objects[object].clone());
    file.objects.len() - 1
}

fn edit(file: &mut File, random: &mut Random) -> &'static str {
    let plate = random.below(file.plates.len());
    let object = random.below(file.objects.len().max(1));
    match random.below(13) {
        0 if file.plates.len() > 1 => {
            let removed = file.plates.remove(plate);
            if random.chance(50) {
                file.outside.extend(removed.items);
            }
            "delete plate"
        }
        1 => {
            let moved = file.plates.remove(plate);
            let place = random.below(file.plates.len() + 1);
            file.plates.insert(place, moved);
            "reorder"
        }
        2 => {
            file.plates[plate].label = random.pick(&["Renamed", "Fine", ""]).to_string();
            "rename"
        }
        3 => {
            let place = random.below(file.plates.len() + 1);
            let new = FilePlate { origin: None, label: String::new(), settings: Settings::new(), changes: Default::default(), items: vec![] };
            file.plates.insert(place, new);
            "add plate"
        }
        4 => {
            let mut copy = file.plates[plate].clone();
            for item in &mut copy.items {
                item.object = duplicate(file, item.object);
            }
            copy.origin = None;
            file.plates.push(copy);
            "duplicate plate"
        }
        5 if !file.plates[plate].items.is_empty() => {
            let count = file.plates[plate].items.len();
            let item = file.plates[plate].items.remove(random.below(count));
            let target = random.below(file.plates.len());
            file.plates[target].items.push(item);
            "move piece"
        }
        6 if !file.plates[plate].items.is_empty() => {
            let mut item = random.pick(&file.plates[plate].items).clone();
            item.object = duplicate(file, item.object);
            item.transform.0[9] += 1.0 + file.objects.len() as f64;
            file.plates[plate].items.push(item);
            "duplicate piece"
        }
        7 => {
            file.project.insert("layer_height".into(), one("0.3"));
            file.project.insert("different_settings_to_system".into(), many(&["layer_height", "", ""]));
            "project setting"
        }
        8 => {
            file.objects[object].settings.insert("wall_loops".into(), one("9"));
            "override"
        }
        9 => {
            file.objects[object].settings.remove("layer_height");
            "remove override"
        }
        10 => {
            let filament = random.below(file.filaments.len());
            file.filaments[filament].color = color(*random.pick(&COLORS));
            "recolor"
        }
        11 => {
            let position = FileFilament(file.filaments.len() as u8 + 1);
            let mut record = file.filaments[0].clone();
            record.position = position;
            record.kind = "TPU".into();
            file.filaments.push(record);
            file.objects[object].color = position.0;
            for part in &mut file.objects[object].parts {
                part.color = Some(slicer_model::ColorId(position.0));
            }
            "new filament on a piece"
        }
        _ => {
            file.objects.iter_mut().for_each(|object| object.token = None);
            "strip tokens"
        }
    }
}

#[test]
fn settings_end_on_the_right_plate_or_are_doubted() {
    let (mut plates, mut doubted) = (0, 0);
    for seed in (0..CASES * 4).chain([42471]) {
        let mut random = Random::new(seed);
        let original = document(&mut random);
        let mut file = save(&original, &Carried::default(), Tokens::PerCopy);
        noise(&mut file);
        let edits: Vec<&str> = (0..1 + random.below(3)).map(|_| edit(&mut file, &mut random)).collect();
        let result = reopen(&file);
        let context = format!("seed {seed}, {edits:?}");
        let found = &result.document;
        assert_eq!(found.plates.len(), file.plates.len(), "{context}");
        assert_eq!(shown_in_document(found), shown_in_order(&file, found), "{context}");
        for (index, plate) in file.plates.iter().enumerate() {
            let after = &found.plates[index];
            assert_eq!(after.label, plate.label, "{context}");
            check_reserved(&file, plate, found, after, &context);
            let notices = &result.notices;
            plates += 1;
            if notices.iter().any(|notice| matches!(notice, Notice::CheckPlate { plate, .. } if *plate == after.id)) {
                doubted += 1;
                continue;
            }
            let Some(origin) = &plate.origin else {
                continue;
            };
            let before = original.plates.iter().find(|before| before.id == *origin).unwrap();
            if after.id != *origin {
                let added =
                    notices.iter().any(|notice| matches!(notice, Notice::PlateAdded { plate, .. } if *plate == after.id));
                let followed = plate.items.iter().any(|item| file.objects[item.object].home.as_ref() == Some(&after.id));
                assert!(added || followed, "{context}: {origin:?} became {:?}", after.id);
                continue;
            }
            let before = original.plates.iter().find(|before| before.id == after.id).unwrap_or(before);
            assert_eq!(after.settings.process, before.settings.process, "{context}");
            assert_eq!(after.settings.printer, before.settings.printer, "{context}");
            assert_eq!(after.settings.plate_type, before.settings.plate_type, "{context}");
            assert_eq!(after.machine, before.machine, "{context}");
            for (before, after) in before.settings.palette.iter().zip(&after.settings.palette) {
                assert_eq!((&before.filament, before.feeder_place), (&after.filament, after.feeder_place), "{context}");
            }
        }
        for plate in &original.plates {
            let kept = found.plates.iter().chain(&found.detached).filter(|found| found.id == plate.id).count();
            assert_eq!(kept, 1, "{context}: {:?}", plate.id);
        }
        super::units::check(&original, &result, &context);
        for using in found.plates.iter().map(|plate| &plate.settings.process) {
            assert!(found.profiles.contains_key(&using.profile), "{context}");
        }
    }
    println!("{doubted} of {plates} plates doubted");
    assert!(doubted * 2 < plates, "{doubted} of {plates} plates doubted");
}

fn check_reserved(file: &File, plate: &FilePlate, document: &Document, after: &Plate, context: &str) {
    let written = |filaments: &BTreeSet<u8>| -> BTreeSet<Color> {
        filaments.iter().map(|filament| file.filaments[usize::from(*filament) - 1].color).collect()
    };
    let shown = |slot: &SlotIndex| after.settings.palette[usize::from(slot.0)].color;
    assert_eq!(after.reserved_slots.iter().map(shown).collect::<BTreeSet<_>>(), written(&plate.changes), "{context}");
    for placement in &after.placements {
        let object = &document.objects[&placement.object];
        let item = plate.items.iter().find(|item| {
            let same = file.objects[item.object].parts.len() == object.parts.len();
            item.transform == placement.transform && same
        });
        let ranges = written(&file.objects[item.expect("the piece is kept").object].ranges);
        let reserved: BTreeSet<Color> =
            object.reserved_colors.iter().filter_map(|color| placement.color_map.get(color)).map(shown).collect();
        assert!(ranges.is_subset(&reserved), "{context}: {ranges:?} {reserved:?}");
    }
}

fn shown_in_order(file: &File, found: &Document) -> Vec<Vec<Coloring>> {
    let shown = shown_in_file(file);
    let on_plate = |place: usize| {
        let mut items: Vec<_> = file.plates[place].items.iter().zip(shown[place].iter().cloned()).collect();
        let mut ordered = Vec::new();
        for placement in &found.plates[place].placements {
            let next = items.iter().position(|(item, _)| item.transform == placement.transform);
            ordered.push(items.remove(next.expect("the piece is kept")).1);
        }
        ordered
    };
    (0..file.plates.len()).map(on_plate).collect()
}

#[test]
fn one_edit_on_a_labelled_file_is_never_doubted_for_the_other_plates() {
    let mut checked = 0;
    for seed in 0..CASES {
        let mut random = Random::new(seed);
        let mut original = document(&mut random);
        for (index, plate) in original.plates.iter_mut().enumerate() {
            plate.label = format!("Plate {index}");
        }
        let mut file = save(&original, &Carried::default(), Tokens::PerCopy);
        noise(&mut file);
        let removed = random.below(file.plates.len());
        if file.plates.len() > 1 {
            file.plates.remove(removed);
        }
        file.plates.reverse();
        let result = reopen(&file);
        let doubted = result.notices.iter().find(|notice| matches!(notice, Notice::CheckPlate { .. }));
        assert_eq!(doubted, None, "seed {seed}");
        for (plate, after) in file.plates.iter().zip(&result.document.plates) {
            let before = original.plates.iter().find(|before| Some(&before.id) == plate.origin.as_ref()).unwrap();
            assert_eq!(before.settings, after.settings, "seed {seed}");
            assert_eq!(before.id, after.id, "seed {seed}");
            checked += 1;
        }
    }
    assert!(checked > 5000, "{checked}");
}
