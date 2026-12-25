use serde_json::{Value, json};
use slicer_model::exchange::{Evidence, PROJECT_FORMAT};

use super::edits::fixture;
use super::generate::*;
use super::random::Random;
use super::simulate::*;
use crate::{Carried, Notice, reconcile};

fn value(file: &File) -> Value {
    serde_json::from_slice(&file.json).unwrap()
}

#[test]
fn field_names_are_fixed() {
    let saved = value(&save(&fixture(), &Carried::default(), Tokens::PerCopy));
    let names = |value: &Value| value.as_object().unwrap().keys().cloned().collect::<Vec<_>>().join(" ");
    let plate = &saved["plates"][1];
    for (value, expected) in [
        (
            &saved,
            "format version generator document_id save_id profiles objects plates unplaced detached shelf units written",
        ),
        (&saved["version"], "major minor"),
        (saved["profiles"].as_object().unwrap().values().next().unwrap(), "kind name source source_version values"),
        (&saved["objects"][0], "id name color colors_hash reserved_colors overrides parts"),
        (&saved["objects"][0]["parts"][0], "id name triangles color overrides paint"),
        (plate, "id label machine settings placements"),
        (&plate["settings"], "printer process plate_type palette purge"),
        (&plate["settings"]["process"], "profile changes"),
        (&plate["settings"]["palette"][0], "color name feeder_place profile changes"),
        (&plate["settings"]["purge"], "multiplier volumes into_infill into_objects into_support"),
        (&plate["placements"][0], "id object colors position"),
        (&saved["units"][0], "id members count"),
        (&saved["units"][0]["members"][0], "object quantity"),
        (&saved["written"], "filaments project plates objects"),
        (&saved["written"]["filaments"][0], "position color kind preset"),
        (&saved["written"]["plates"][0], "id index palette settings"),
        (&saved["written"]["objects"][0], "token object plate placements colors settings parts"),
    ] {
        assert_eq!(names(value), expected);
    }
    assert_eq!(saved["format"], PROJECT_FORMAT);
    assert_eq!(saved["version"], json!({ "major": 1, "minor": 0 }));
    assert_eq!(plate["placements"][0]["colors"], json!({ "1": 0, "2": 0, "3": 2 }));
    assert_eq!(plate["settings"]["palette"][0]["feeder_place"], 0);
    assert_eq!(saved["objects"][0]["parts"][0]["paint"], "4 8 0C");
}

#[test]
fn output_is_deterministic() {
    for seed in 0..200 {
        let write = || save(&document(&mut Random::new(seed)), &Carried::default(), Tokens::PerCopy).json;
        assert_eq!(write(), write());
    }
}

#[test]
fn unknown_fields_are_kept_with_their_owner() {
    let mut file = save(&fixture(), &Carried::default(), Tokens::PerCopy);
    let mut newer = value(&file);
    newer["version"]["minor"] = json!(7);
    newer["future"] = json!({ "a": [1, 2, { "b": null }] });
    newer["plates"][1]["tray"] = json!("left");
    newer["plates"][2]["settings"]["palette"][1]["spool"] = json!(3);
    newer["objects"][0]["parts"][0]["glow"] = json!(true);
    file.json = serde_json::to_vec(&newer).unwrap();
    let mut result = reopen(&file);
    assert_eq!(result.document, fixture());
    assert_eq!(result.notices, vec![]);
    result.document.plates.remove(0);
    let again = value(&save(&result.document, &result.carried, Tokens::PerCopy));
    assert_eq!(again["future"], newer["future"]);
    assert_eq!(again["plates"][0]["tray"], "left");
    assert_eq!(again["plates"][1].get("tray"), None);
    assert_eq!(again["plates"][1]["settings"]["palette"][1]["spool"], 3);
    assert_eq!(again["objects"][0]["parts"][0]["glow"], true);
    assert_eq!(again["version"]["minor"], 0);
}

#[test]
fn a_newer_major_version_is_kept_byte_for_byte() {
    let mut file = save(&fixture(), &Carried::default(), Tokens::PerCopy);
    file.json = format!("{{\"format\":\"{PROJECT_FORMAT}\", \"version\":{{\"major\":2,\"minor\":3}},\"x\":[]}}").into_bytes();
    let result = reopen(&file);
    assert_eq!(result.notices, vec![Notice::ProjectNewer { major: 2, minor: 3 }]);
    assert_eq!(result.carried.newer_project(), Some(file.json.as_slice()));
    assert_eq!(save(&result.document, &result.carried, Tokens::PerCopy).json, file.json);
}

#[test]
fn tokens_without_a_project_are_reported() {
    let mut file = save(&fixture(), &Carried::default(), Tokens::PerCopy);
    file.json.clear();
    assert_eq!(reopen(&file).notices, vec![Notice::ProjectMissing]);
    file.objects.iter_mut().for_each(|object| object.token = None);
    assert_eq!(reopen(&file).notices, vec![]);
    let (document, _) = load(&file);
    assert!(reconcile(document, b"", &Evidence::default()).notices.is_empty());
}

#[test]
fn private_values_never_reach_the_json() {
    let mut original = fixture();
    let secrets = [
        ("print_host", "printer.local"),
        ("printhost_apikey", "abc"),
        ("post_process", "script"),
        ("bed_custom_model", "model.stl"),
        ("some_path", "/home/someone/file"),
        ("some_address", "192.168.7.7"),
        ("some_account", "someone@example.com"),
        ("printer_serial_number", "0309CA471800852"),
    ];
    original.plates[0].machine = Some(slicer_model::MachineId("0309CA471800852".into()));
    let settings = &mut original.plates[0].settings;
    settings.printer.changes.extend(super::generate::settings(&secrets));
    settings.palette[0].name = "C:\\Users\\someone\\red".into();
    let mut profile = original.profiles[&settings.printer.profile].clone();
    profile.values.extend(super::generate::settings(&secrets));
    let id = slicer_model::ProfileId("unfrozen".into());
    settings.printer.profile = id.clone();
    original.profiles.insert(id, profile);
    let file = save(&original, &Carried::default(), Tokens::PerCopy);
    let text = String::from_utf8(file.json.clone()).unwrap();
    for (setting, secret) in secrets {
        assert!(!text.contains(setting) && !text.contains(secret), "{setting}");
    }
    assert!(!text.contains("Users") && !text.contains("unfrozen"));
    assert_eq!(reopen(&file).notices, vec![]);
}

fn spools(json: &Value, plate: usize) -> Vec<Option<u64>> {
    let palette = json["plates"][plate]["settings"]["palette"].as_array().unwrap();
    palette.iter().map(|slot| slot.get("spool").and_then(Value::as_u64)).collect()
}

fn with_spools() -> crate::Reconciled {
    let mut file = save(&fixture(), &Carried::default(), Tokens::PerCopy);
    let mut newer = value(&file);
    for plate in 0..3 {
        for slot in 0..3 {
            newer["plates"][plate]["settings"]["palette"][slot]["spool"] = json!(plate * 10 + slot);
        }
    }
    file.json = serde_json::to_vec(&newer).unwrap();
    reopen(&file)
}

fn written_spools(change: impl Fn(&mut slicer_model::Plate)) -> Vec<Option<u64>> {
    let mut result = with_spools();
    change(&mut result.document.plates[0]);
    let json = value(&save(&result.document, &result.carried, Tokens::PerCopy));
    assert_eq!(spools(&json, 1), [Some(10), Some(11), Some(12)]);
    spools(&json, 0)
}

fn move_slots(plate: &mut slicer_model::Plate, order: &[usize]) {
    let old = plate.settings.palette.clone();
    plate.settings.palette = order.iter().map(|slot| old[*slot].clone()).collect();
    for placement in &mut plate.placements {
        placement.color_map = std::mem::take(&mut placement.color_map)
            .into_iter()
            .filter_map(|(color, slot)| {
                let new = order.iter().position(|old| *old == usize::from(slot.0))?;
                Some((color, slicer_model::SlotIndex(new as u8)))
            })
            .collect();
    }
}

#[test]
fn unknown_slot_fields_follow_their_slot() {
    use slicer_model::Plate;
    let warmer = |plate: &mut Plate, slot: usize| {
        plate.settings.palette[slot].filament.changes.insert("nozzle_temperature".into(), one("261"));
        plate.settings.palette[slot].color = color(0x123456);
    };
    let all = [Some(0), Some(1), Some(2)];
    assert_eq!(written_spools(|_| {}), all);
    assert_eq!(written_spools(|plate| (0..3).for_each(|slot| warmer(plate, slot))), all);
    assert_eq!(written_spools(|plate| move_slots(plate, &[2, 0, 1])), [Some(2), Some(0), Some(1)]);
    assert_eq!(
        written_spools(|plate| {
            move_slots(plate, &[1, 2, 0]);
            warmer(plate, 0);
            warmer(plate, 2);
        }),
        [Some(1), Some(2), Some(0)]
    );
    assert_eq!(
        written_spools(|plate| {
            plate.placements.clear();
            move_slots(plate, &[2, 1, 0]);
        }),
        [Some(2), Some(1), Some(0)]
    );
    assert_eq!(
        written_spools(|plate| {
            let new = plate.settings.palette[1].clone();
            plate.settings.palette.push(new);
            plate.settings.palette[3].color = color(0x654321);
        }),
        [Some(0), Some(1), Some(2), None]
    );
}

#[test]
fn unknown_fields_of_a_removed_slot_go_with_it() {
    let removed = written_spools(|plate| {
        plate.placements.clear();
        plate.settings.palette.remove(0);
    });
    assert_eq!(removed, [Some(1), Some(2)]);
}

#[test]
fn equal_slots_keep_their_own_unknown_fields() {
    let mut result = with_spools();
    let palette = &mut result.document.plates[0].settings.palette;
    palette[1] = palette[0].clone();
    palette[2] = palette[0].clone();
    let json = value(&save(&result.document, &result.carried, Tokens::PerCopy));
    assert_eq!(spools(&json, 0), [Some(0), Some(1), Some(2)]);
}

#[test]
fn a_detached_plate_keeps_its_unknown_fields() {
    let mut result = with_spools();
    let mut plate = result.document.plates.remove(0);
    plate.placements.clear();
    result.document.detached.push(plate);
    let json = value(&save(&result.document, &result.carried, Tokens::PerCopy));
    let palette = json["detached"][0]["settings"]["palette"].as_array().unwrap();
    assert_eq!(palette.iter().map(|slot| slot["spool"].as_u64()).collect::<Vec<_>>(), [Some(0), Some(1), Some(2)]);
}

#[test]
fn adopted_changes_are_as_clean_as_the_saved_ones() {
    let mut original = fixture();
    let secrets = settings(&[("bed_custom_model", "bed.stl"), ("notes", "ask someone@example.com"), ("wall_loops", "5")]);
    let plate = &mut original.plates[0].settings;
    for using in [&mut plate.printer, &mut plate.process, &mut plate.palette[0].filament] {
        using.changes.extend(secrets.clone());
    }
    original.shelf.push(plate.palette[0].clone());
    let adopted = crate::adopt(original);
    let changes = &adopted.plates[0].settings.printer.changes;
    assert_eq!(*changes, settings(&[("wall_loops", "5")]));
    let result = reopen(&save(&adopted, &Carried::default(), Tokens::PerCopy));
    assert_eq!(result.document, adopted);
    assert_eq!(result.notices, vec![]);
}

#[test]
fn a_private_override_stays_in_the_file_without_a_notice() {
    let mut original = fixture();
    let object = original.objects.values_mut().next().unwrap();
    object.overrides.insert("bed_custom_model".into(), one("bed.stl"));
    let file = save(&original, &Carried::default(), Tokens::PerCopy);
    assert!(!String::from_utf8(file.json.clone()).unwrap().contains("bed.stl"));
    let result = reopen(&file);
    assert_eq!((result.document, result.notices), (original, vec![]));
}

#[test]
fn accepted_warnings_come_back_and_older_files_have_none() {
    let mut original = fixture();
    original.plates[0].machine = Some(slicer_model::MachineId("machine-a".into()));
    let accepted = original.plates[0].acceptance("unused_color", "0123abcd").unwrap();
    original.plates[0].accepted.push(accepted.clone());
    let file = save(&original, &Carried::default(), Tokens::PerCopy);
    let json = value(&file);
    assert_eq!(json["plates"][0]["accepted"], json!([{ "warning": "unused_color", "content": "0123abcd", "machine": "machine-a" }]));
    assert!(json["plates"][1].get("accepted").is_none());
    let result = reopen(&file);
    assert_eq!((result.document, result.notices), (original.clone(), vec![]));

    let mut odd = json.clone();
    let entry = |warning: &str, content: &str| json!({ "warning": warning, "content": content, "machine": "machine-a" });
    let mut entries = vec![entry("../x", "1"), entry("", "1"), entry("a", "b c"), entry("a", &"9".repeat(65))];
    entries.extend((0..200).map(|number| entry("a", &number.to_string())));
    odd["plates"][0]["accepted"] = json!(entries);
    let changed = File { json: serde_json::to_vec(&odd).unwrap(), ..file };
    let read = reopen(&changed).document.plates[0].accepted.clone();
    assert_eq!((read.len(), read[0].content.as_str()), (64, "0"));
}
