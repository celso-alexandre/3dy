use std::collections::BTreeMap;

use slicer_model::exchange::FileFilament;
use slicer_model::*;

use super::generate::*;
use super::outside::noise;
use super::random::Random;
use super::simulate::*;
use crate::{Carried, Notice, UnlinkReason, custom_gcode, effective_for_object};

pub fn fixture() -> Document {
    let mut random = Random::new(7);
    let library = library(&mut random);
    let mut master = object(&mut random, 1, "cat");
    let mut paint = Paint::default();
    for (triangle, text) in [(0, "4"), (1, "8"), (2, "0C")] {
        paint.set(triangle, text);
    }
    master.color = ColorId(1);
    master.overrides = Settings::new();
    master.reserved_colors.clear();
    master.parts.truncate(1);
    master.parts[0].color = None;
    master.parts[0].overrides = Settings::new();
    master.parts[0].paint = std::sync::Arc::new(PartPaint { color: paint, ..PartPaint::default() });
    let plate = |random: &mut Random, number: usize, label: &str, height: &str, slots: [u8; 3]| {
        let mut settings = plate_settings(random, &library, 3);
        settings.process.changes = super::generate::settings(&[("layer_height", height)]);
        for (slot, entry) in settings.palette.iter_mut().enumerate() {
            entry.color = color(COLORS[(number * 3 + slot) % 8]);
            entry.feeder_place = Some(slot as u8);
        }
        let color_map = (1..=3).map(ColorId).zip(slots.map(SlotIndex)).collect::<BTreeMap<_, _>>();
        let placement = Placement {
            id: PlacementId(format!("piece-{number}")),
            object: master.id.clone(),
            transform: Transform::IDENTITY,
            printable: true,
            color_map,
        };
        Plate {
            id: PlateId(format!("plate-{number}")),
            label: label.into(),
            machine: Some(MachineId(format!("machine-{number}"))),
            settings,
            reserved_slots: Default::default(),
            copied_from: Vec::new(),
            accepted: Vec::new(),
            placements: vec![placement],
        }
    };
    Document {
        id: DocumentId("document".into()),
        plates: vec![
            plate(&mut random, 0, "Fine", "0.12", [0, 1, 2]),
            plate(&mut random, 1, "Draft", "0.24", [0, 0, 2]),
            plate(&mut random, 2, "Merged", "0.2", [1, 1, 1]),
        ],
        objects: BTreeMap::from([(master.id.clone(), master)]),
        profiles: library.profiles,
        unplaced: vec![],
        detached: vec![],
        shelf: vec![],
        units: BTreeMap::from([(UnitId("u1".into()), Unit::single(UnitId("u1".into()), ObjectId("object-1".into()), 3))]),
    }
}

fn saved(document: &Document) -> File {
    let mut file = save(document, &Carried::default(), Tokens::PerCopy);
    noise(&mut file);
    file
}

#[test]
fn a_project_wide_edit_is_offered_and_not_applied() {
    let original = fixture();
    let mut file = saved(&original);
    file.project.insert("layer_height".into(), one("0.16"));
    file.project.insert("different_settings_to_system".into(), many(&["layer_height", ""]));
    let result = reopen(&file);
    assert_eq!(result.document, original);
    let plates = original.plates.iter().map(|plate| plate.id.clone()).collect();
    let expected = Notice::ProjectSettingChanged {
        setting: "layer_height".into(),
        written: one("0.12"),
        found: one("0.16"),
        plates,
        deliberate: true,
    };
    assert_eq!(result.notices, vec![expected]);
}

#[test]
fn an_unexplained_project_difference_is_a_detail() {
    let mut file = saved(&fixture());
    file.project.insert("travel_speed".into(), one("650"));
    let result = reopen(&file);
    assert!(matches!(&result.notices[..], [Notice::ProjectSettingChanged { deliberate: false, .. }]));
}

#[test]
fn a_changed_temperature_names_only_the_plates_that_use_it() {
    let original = fixture();
    let mut file = saved(&original);
    let Some(SettingValue::Many(values)) = file.project.get_mut("nozzle_temperature") else { panic!() };
    values[0] = "199".into();
    file.project.insert("different_settings_to_system".into(), many(&["", "nozzle_temperature"]));
    let result = reopen(&file);
    assert_eq!(result.document, original);
    let [Notice::ProjectSettingChanged { plates, deliberate: true, .. }] = &result.notices[..] else { panic!() };
    assert_eq!(plates, &[PlateId("plate-0".into())]);
}

#[test]
fn a_changed_override_wins_for_that_copy_only() {
    let original = fixture();
    let mut file = saved(&original);
    file.objects[1].settings.insert("layer_height".into(), one("0.3"));
    let result = reopen(&file);
    let found = &result.document;
    let height = |plate: usize| {
        let object = &found.objects[&found.plates[plate].placements[0].object];
        effective_for_object(found, &found.plates[plate], object, "layer_height").cloned()
    };
    assert_eq!((height(0), height(1), height(2)), (Some(one("0.12")), Some(one("0.3")), Some(one("0.2"))));
    for (before, after) in original.plates.iter().zip(&found.plates) {
        assert_eq!(before.settings, after.settings);
    }
    assert_eq!(found.plates[0].placements[0].object, found.plates[2].placements[0].object);
    assert!(result.notices.iter().any(|notice| {
        matches!(notice, Notice::ObjectUnlinked { reason: UnlinkReason::SettingsChanged, .. })
    }));
    assert!(result.notices.iter().any(|notice| {
        matches!(notice, Notice::OverrideChanged { plates, found, .. } if plates == &[PlateId("plate-1".into())] && *found == one("0.3"))
    }));
}

#[test]
fn the_same_edit_on_every_copy_keeps_one_master() {
    let mut file = saved(&fixture());
    for object in &mut file.objects {
        object.settings.insert("seam_position".into(), one("back"));
    }
    let result = reopen(&file);
    assert_eq!(result.document.objects.len(), 1);
    let object = result.document.objects.values().next().unwrap();
    assert_eq!(object.overrides, settings(&[("seam_position", "back")]));
}

#[test]
fn a_removed_override_keeps_our_value() {
    let original = fixture();
    let mut file = saved(&original);
    file.objects[1].settings.clear();
    let result = reopen(&file);
    assert_eq!(result.document, original);
    assert!(!result.notices.is_empty());
    assert!(result.notices.iter().all(|notice| matches!(notice, Notice::OverrideRemoved { .. })));
}

#[test]
fn a_setting_the_other_program_does_not_know_is_kept_in_silence() {
    let original = fixture();
    let mut file = saved(&original);
    let dropped: Vec<String> = file.objects[1].settings.keys().filter(|setting| file.project.contains_key(*setting)).cloned().collect();
    assert!(!dropped.is_empty());
    for setting in &dropped {
        file.project.remove(setting);
        file.objects.iter_mut().for_each(|object| drop(object.settings.remove(setting)));
    }
    let result = reopen(&file);
    assert_eq!(result.document, original);
    assert_eq!(result.notices, []);
}

#[test]
fn a_dropped_plate_type_keeps_ours() {
    let original = fixture();
    let mut file = saved(&original);
    file.plates[0].settings.clear();
    file.plates[1].settings.insert("bed_type".into(), one("High Temp Plate"));
    let result = reopen(&file);
    assert_eq!(result.document, original);
    let found: Vec<bool> = result
        .notices
        .iter()
        .map(|notice| match notice {
            Notice::PlateSettingChanged { setting, found, .. } if setting == "bed_type" => found.is_some(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(found, [false, true]);
}

#[test]
fn the_master_survives_when_only_merged_copies_remain() {
    let original = fixture();
    let mut file = saved(&original);
    file.plates.remove(0);
    let result = reopen(&file);
    assert_eq!(result.document.objects, original.objects);
    assert_eq!(result.document.plates, original.plates[1..]);
    assert_eq!(result.document.detached[0].settings, original.plates[0].settings);
    assert_eq!(result.document.detached[0].machine, original.plates[0].machine);
}

#[test]
fn painting_a_merged_copy_elsewhere_keeps_the_master() {
    let mut original = fixture();
    original.plates.remove(0);
    original.plates.remove(1);
    let mut file = saved(&original);
    let part = &mut file.objects[0].parts[0];
    std::sync::Arc::make_mut(&mut part.paint).color.set(0, "8");
    let result = reopen(&file);
    let master = &original.objects.values().next().unwrap().id;
    assert_eq!(result.document.objects.len(), 2);
    assert_eq!(result.document.objects[master], original.objects[master]);
    assert_ne!(&result.document.plates[0].placements[0].object, master);
    assert_eq!(shown_in_document(&result.document), shown_in_file(&file));
    assert!(result.notices.iter().any(|notice| {
        matches!(notice, Notice::ObjectUnlinked { reason: UnlinkReason::Repainted, .. })
    }));
}

#[test]
fn a_recolored_filament_changes_the_plates_that_use_it() {
    let original = fixture();
    let mut file = saved(&original);
    file.filaments[0].color = color(COLORS[7]);
    let result = reopen(&file);
    let mut expected = original;
    expected.plates[0].settings.palette[0].color = color(COLORS[7]);
    for (from, to) in [(0, 1), (0, 2), (1, 0), (2, 0)] {
        expected.plates[0].settings.purge.volumes[from][to] = "333".into();
    }
    assert_eq!(result.document, expected);
    assert!(matches!(&result.notices[..], [Notice::ColorChanged { slot: 0, .. }]));
}

#[test]
fn a_reordered_filament_list_keeps_every_slot() {
    let original = fixture();
    let mut file = saved(&original);
    let count = file.filaments.len() as u8;
    let turn = |position: u8| ColorId(count + 1 - position);
    file.filaments.reverse();
    for (index, record) in file.filaments.iter_mut().enumerate() {
        record.position = FileFilament(index as u8 + 1);
    }
    let map: BTreeMap<ColorId, ColorId> = (1..=count).map(|position| (ColorId(position), turn(position))).collect();
    for object in &mut file.objects {
        object.color = turn(object.color).0;
        for part in &mut object.parts {
            let coloring = crate::colors::Coloring { color: ColorId(1), parts: vec![(None, part.paint.color.clone())] };
            let paint = coloring.renumber(&map).unwrap().parts.remove(0).1;
            std::sync::Arc::make_mut(&mut part.paint).color = paint;
        }
    }
    let result = reopen(&file);
    assert_eq!(result.document, original);
}

#[test]
fn a_piece_moved_to_another_plate_takes_its_settings() {
    let original = fixture();
    let mut file = saved(&original);
    let item = file.plates[0].items.remove(0);
    file.plates[1].items.push(item);
    let result = reopen(&file);
    let found = &result.document;
    assert_eq!(found.plates[1].settings.process, original.plates[1].settings.process);
    assert_eq!(found.objects, original.objects);
    assert_eq!(found.plates[1].placements.len(), 2);
    assert_eq!(shown_in_document(found), shown_in_file(&file));
    assert_eq!(&found.plates[1].settings.palette[..3], &original.plates[1].settings.palette[..]);
    let added = &found.plates[1].settings.palette[3..];
    assert!(added.iter().all(|slot| slot.feeder_place.is_none()));
    assert!(added.iter().zip(&original.plates[0].settings.palette).all(|(new, old)| new.filament == old.filament));
    assert!(result.notices.iter().any(|notice| matches!(notice, Notice::PieceMoved { .. })));
}

#[test]
fn a_duplicated_plate_gets_the_settings_of_its_source() {
    let original = fixture();
    let mut file = saved(&original);
    let mut copy = file.plates[1].clone();
    copy.label = "Draft copy".into();
    file.objects.push(file.objects[1].clone());
    copy.items[0].object = file.objects.len() - 1;
    file.plates.push(copy);
    let result = reopen(&file);
    assert_eq!(&result.document.plates[..3], &original.plates[..]);
    assert_eq!(result.document.plates[3].settings, original.plates[1].settings);
    assert_eq!(result.document.objects, original.objects);
    let from = Some(original.plates[1].id.clone());
    let added = Notice::PlateAdded { plate: result.document.plates[3].id.clone(), settings_from: from };
    let count = Notice::UnitCountChanged { unit: UnitId("u1".into()), saved: 3, found: 4 };
    assert_eq!(result.notices, vec![added, count]);
}

#[test]
fn changed_gcode_is_always_reported() {
    let mut original = fixture();
    let printer = &mut original.plates[1].settings.printer;
    printer.changes.insert("machine_start_gcode".into(), one("G28\nM109 S300"));
    let result = reopen(&save(&original, &Carried::default(), Tokens::PerCopy));
    assert_eq!(result.document, original);
    assert!(matches!(&result.notices[..], [Notice::CustomGcode { known: Some(_), .. }]));
    let vendor = |profile: &Profile| Some(profile.values.clone());
    assert_eq!(custom_gcode(&result.document, &vendor).len(), 1);
    assert_eq!(custom_gcode(&result.document, &|_: &Profile| None).len(), 3);
    let other = |_: &Profile| Some(settings(&[("machine_start_gcode", "G29")]));
    assert_eq!(custom_gcode(&result.document, &other).len(), 3);
}

#[test]
fn colors_that_only_the_project_uses_are_kept_for_new_pieces() {
    let original = fixture();
    let file = saved(&original);
    let (mut loaded, mut evidence) = load(&file);
    let support = FileFilament(file.filaments.len() as u8);
    let extra = ColorId(support.0);
    let object = loaded.plates[0].placements[0].object.clone();
    evidence.objects[0].token = None;
    evidence.objects[0].name = "new".into();
    let slot = PaletteSlot { color: file.filaments[usize::from(support.0) - 1].color, ..loaded.shelf.first().cloned().unwrap_or(loaded.plates[0].settings.palette[0].clone()) };
    let plate = &mut loaded.plates[0];
    plate.settings.palette.push(slot.clone());
    evidence.plates[0].palette.push(support);
    plate.placements[0].color_map.insert(extra, SlotIndex(plate.settings.palette.len() as u8 - 1));
    let result = crate::reconcile(loaded, &file.json, &evidence);
    let plate = &result.document.plates[0];
    assert_eq!(evidence.objects[0].object, object);
    let found = plate.placements[0].color_map[&extra];
    assert_eq!(plate.settings.palette[usize::from(found.0)].color, slot.color);
    assert_eq!(plate.settings.process, original.plates[0].settings.process);
}

#[test]
fn a_support_color_that_is_not_mapped_adds_no_slot() {
    let original = fixture();
    let mut file = saved(&original);
    file.objects[1].settings.insert("support_filament".into(), one("1"));
    let (mut loaded, evidence) = load(&file);
    let placement = &mut loaded.plates[1].placements[0];
    let unused = evidence.objects[1].colors.iter().find(|(_, filament)| filament.0 == 1).map(|(color, _)| *color);
    placement.color_map.remove(&unused.unwrap());
    let result = crate::reconcile(loaded, &file.json, &evidence);
    assert_eq!(result.document.plates[1].settings, original.plates[1].settings);
    assert!(!result.notices.iter().any(|notice| matches!(notice, Notice::SlotAdded { .. })));
}

#[test]
fn a_part_color_moved_to_its_object_is_the_same_color() {
    let mut original = fixture();
    let master = original.objects.values_mut().next().unwrap();
    master.parts[0].color = Some(ColorId(2));
    original.plates.truncate(1);
    settle(&mut original);
    let mut file = saved(&original);
    let object = &mut file.objects[0];
    object.color = object.parts[0].color.take().unwrap().0;
    let result = reopen(&file);
    assert_eq!(result.document, original);
    assert_eq!(result.notices, vec![]);
}

#[test]
fn a_large_painted_piece_is_handled_quickly() {
    let mut original = fixture();
    let master = original.objects.values_mut().next().unwrap();
    let triangles = 300_000;
    master.parts[0].mesh = mesh(&mut Random::new(3), triangles);
    let mut paint = Paint::default();
    for triangle in 0..triangles {
        paint.set(triangle, ["4", "8", "0C", "844481", ""][triangle * 7 / 5 % 5]);
    }
    master.parts[0].paint = std::sync::Arc::new(PartPaint { color: paint, ..PartPaint::default() });
    let file = saved(&original);
    assert!(file.json.len() < 2_000_000, "{}", file.json.len());
    let (loaded, evidence) = load(&file);
    let start = std::time::Instant::now();
    let result = crate::reconcile(loaded, &file.json, &evidence);
    assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
    println!("{} bytes, {:?}", file.json.len(), start.elapsed());
    assert_eq!(result.document, original);
}

fn with_reserved() -> Document {
    let mut original = fixture();
    let master = original.objects.values_mut().next().unwrap();
    master.reserved_colors = [ColorId(2), ColorId(4)].into();
    for (index, plate) in original.plates.iter_mut().enumerate() {
        plate.placements[0].color_map.insert(ColorId(4), SlotIndex(1));
        plate.reserved_slots = [SlotIndex(2 - index as u8)].into();
        plate.settings.process.changes.insert("support_filament".into(), one(&(index + 1).to_string()));
    }
    original
}

fn turn_filaments(file: &mut File) {
    let count = file.filaments.len() as u8;
    let turn = |position: u8| count + 1 - position;
    file.filaments.reverse();
    for (index, record) in file.filaments.iter_mut().enumerate() {
        record.position = FileFilament(index as u8 + 1);
    }
    let map: BTreeMap<ColorId, ColorId> = (1..=count).map(|old| (ColorId(old), ColorId(turn(old)))).collect();
    let turn_setting = |settings: &mut Settings| {
        if let Some(SettingValue::One(text)) = settings.get_mut("support_filament")
            && text != "0"
        {
            *text = turn(text.parse().unwrap()).to_string();
        }
    };
    turn_setting(&mut file.project);
    for object in &mut file.objects {
        object.color = turn(object.color);
        object.ranges = object.ranges.iter().map(|filament| turn(*filament)).collect();
        turn_setting(&mut object.settings);
        for part in &mut object.parts {
            let coloring = crate::colors::Coloring { color: ColorId(1), parts: vec![(None, part.paint.color.clone())] };
            std::sync::Arc::make_mut(&mut part.paint).color = coloring.renumber(&map).unwrap().parts.remove(0).1;
        }
    }
    for plate in &mut file.plates {
        plate.changes = plate.changes.iter().map(|filament| turn(*filament)).collect();
    }
}

#[test]
fn reserved_colors_and_filament_settings_survive_a_reordered_list() {
    let mut original = with_reserved();
    for agreed in [false, true] {
        if agreed {
            for plate in &mut original.plates[1..] {
                plate.settings.process.changes.insert("support_filament".into(), one("0"));
            }
            original.plates.truncate(1);
            settle(&mut original);
        }
        let mut file = saved(&original);
        assert_eq!(reopen(&file).document, original);
        turn_filaments(&mut file);
        let result = reopen(&file);
        assert_eq!(result.document, original);
        assert_eq!(result.notices, vec![]);
    }
}

#[test]
fn a_changed_filament_setting_is_offered_only_where_it_differs() {
    let mut original = fixture();
    for (index, plate) in original.plates.iter_mut().enumerate() {
        plate.settings.process.changes.insert("support_filament".into(), one(if index == 0 { "2" } else { "0" }));
    }
    let mut file = saved(&original);
    file.project.insert("support_filament".into(), one("2"));
    let result = reopen(&file);
    assert_eq!(result.document, original);
    let [Notice::ProjectSettingChanged { plates, .. }] = &result.notices[..] else { panic!("{:?}", result.notices) };
    assert_eq!(plates, &[PlateId("plate-1".into()), PlateId("plate-2".into())]);
}

#[test]
fn joined_copies_unite_their_reserved_colors() {
    let mut original = with_reserved();
    original.objects.values_mut().next().unwrap().reserved_colors.clear();
    let mut file = saved(&original);
    let (first, last) = (file.objects[0].parts[0].paint.color.get(1).to_owned(), file.objects.len() - 1);
    assert_eq!(first, "8");
    file.objects[0].ranges = [2].into();
    let shared = file.filaments.len() as u8;
    file.objects[last].ranges = [file.objects[last].color].into();
    let result = reopen(&file);
    assert_eq!(result.document.objects.len(), 1);
    let master = result.document.objects.values().next().unwrap();
    assert_eq!(master.reserved_colors, [ColorId(1), ColorId(2)].into(), "{shared}");
}

#[test]
fn a_color_of_the_object_that_no_part_shows_is_not_added_to_the_piece() {
    let mut original = fixture();
    let master = original.objects.values_mut().next().expect("an object");
    master.parts[0].color = Some(ColorId(2));
    master.parts[0].paint = std::sync::Arc::new(PartPaint::default());
    let part = Part { id: PartId("second".into()), color: Some(ColorId(3)), ..master.parts[0].clone() };
    master.parts.push(part);
    for plate in &mut original.plates {
        plate.placements[0].color_map.remove(&ColorId(1));
    }
    let mut file = saved(&original);
    for object in &mut file.objects {
        object.color = object.parts[0].color.expect("a color").0;
    }
    let result = reopen(&file);
    let maps = |document: &Document| document.plates.iter().map(|plate| plate.placements[0].color_map.clone()).collect::<Vec<_>>();
    assert_eq!(maps(&result.document), maps(&original));
}

#[test]
fn a_new_layer_change_adds_its_color_to_the_plate() {
    let original = fixture();
    let mut file = saved(&original);
    let new = file.filaments.len() as u8;
    file.plates[0].changes = [new].into();
    let result = reopen(&file);
    let plate = &result.document.plates[0];
    let shown: Vec<Color> =
        plate.reserved_slots.iter().map(|slot| plate.settings.palette[usize::from(slot.0)].color).collect();
    assert_eq!(shown, [file.filaments[usize::from(new) - 1].color]);
    assert_eq!(plate.settings.process, original.plates[0].settings.process);
}

#[test]
fn a_roll_recolored_like_another_stays_itself_when_a_roll_is_added() {
    let original = fixture();
    let mut file = saved(&original);
    let (first, second) = (0, 1);
    assert_ne!(file.filaments[first].color, file.filaments[second].color);
    file.filaments[first].color = file.filaments[second].color;
    let new = slicer_model::exchange::FilamentRecord { position: FileFilament(file.filaments.len() as u8 + 1), color: color(0x010203), ..file.filaments[first].clone() };
    file.filaments.push(new);
    let result = reopen(&file);
    let wanted = file.filaments[first].color;
    let recolored = original.plates.iter().zip(&result.document.plates).flat_map(|(before, after)| before.settings.palette.iter().zip(&after.settings.palette)).filter(|(before, after)| before.color != after.color);
    let changes: Vec<_> = recolored.map(|(_, after)| after.color).collect();
    assert!(!changes.is_empty() && changes.iter().all(|color| *color == wanted), "{changes:?}");
    assert!(original.plates.iter().zip(&result.document.plates).all(|(before, after)| before.settings.palette.len() == after.settings.palette.len()), "{:?}", result.notices);
}
