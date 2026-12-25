mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::*;
use slicer_editor::*;
use slicer_model::*;

fn person(commands: Vec<Command>) -> Batch {
    Batch::new(Origin::Person, "step", commands)
}

fn set(plate: &str, key: &str, value: &str) -> Command {
    let set = Settings::from([(key.to_owned(), one(value))]);
    Command::ChangeSettings { plate: plate_id(plate).into(), section: Section::Process, set, reset: Vec::new() }
}

fn number(editor: &Editor, plate: &str, key: &str) -> Option<SettingValue> {
    find(editor.document(), plate).settings.process.changes.get(key).cloned()
}

fn remove(plate: &str, slot: u8, replacement: Option<u8>) -> Command {
    Command::RemoveColor {
        plate: plate_id(plate).into(),
        slot: SlotIndex(slot),
        replacement: replacement.map(SlotIndex),
    }
}

#[test]
fn numbers_follow_their_filament() {
    let mut editor = editor();
    let before = editor.document().clone();
    let order = [3, 1, 0, 2].map(SlotIndex).to_vec();
    let reorder = Command::ReorderColors { plate: plate_id("p1").into(), order };
    editor.run(person(vec![set("p1", "support_filament", "4"), reorder])).expect("accepted");
    assert_eq!(number(&editor, "p1", "support_filament"), Some(one("1")));
    assert_eq!(number(&editor, "p1", "wall_filament"), None);
    let into = BTreeMap::from([(SlotIndex(0), SlotIndex(3))]);
    editor.run(person(vec![Command::MergeColors { plate: plate_id("p1").into(), into }])).expect("accepted");
    assert_eq!(number(&editor, "p1", "support_filament"), Some(one("3")));
    editor.undo(Origin::Person).expect("undone");
    editor.undo(Origin::Person).expect("undone");
    assert_eq!(*editor.document(), before);
}

#[test]
fn a_slot_that_only_a_setting_uses_is_refused_with_a_fix() {
    let mut editor = editor();
    editor.run(person(vec![set("p2", "support_filament", "3")])).expect("accepted");
    let error = editor.run(person(vec![remove("p2", 2, None)])).expect_err("in use");
    let ErrorKind::ColorInUse { pieces, settings, is_reserved, .. } = &*error.kind else { panic!("{error}") };
    assert_eq!((pieces.len(), settings.as_slice(), *is_reserved), (0, &["support_filament".to_owned()][..], false));
    let Some(Fix::Replace(commands)) = error.fixes.last() else { panic!("{error}") };
    let draft = editor.dry_run(&person(commands.clone())).expect("the fix works");
    assert_eq!(find(&draft.document, "p2").settings.process.changes, Settings::new());
    editor.run(person(vec![remove("p2", 2, Some(0))])).expect("replaced");
    assert_eq!(number(&editor, "p2", "support_filament"), Some(one("1")));
    editor.run(person(vec![set("p2", "support_filament", "3")])).expect("accepted");
    editor.run(person(vec![Command::RemoveUnusedColors { plate: plate_id("p2").into() }])).expect("accepted");
    let plate = find(editor.document(), "p2");
    assert_eq!((plate.settings.palette.len(), number(&editor, "p2", "support_filament")), (5, Some(one("2"))));
    let error = editor.run(person(vec![set("p2", "support_filament", "6")])).expect_err("only five");
    assert_eq!(error.kind.code(), "no_such_color");
}

#[test]
fn support_filament_counts_only_while_there_are_supports() {
    let mut editor = editor();
    let choose = || Command::SetMachine { plate: plate_id("p2").into(), machine: Some(MachineId("kobra_x".into())) };
    let supports = set("p2", "enable_support", "1");
    editor.run(person(vec![set("p2", "support_filament", "3")])).expect("accepted");
    editor.dry_run(&person(vec![choose()])).expect("four colors, no supports");
    let error = editor.run(person(vec![supports, choose()])).expect_err("five colors");
    let ErrorKind::TooManyColors { colors, .. } = *error.kind else { panic!("{error}") };
    assert_eq!(colors, 5);
}

#[test]
fn copied_numbers_name_the_same_filament_on_the_other_plate() {
    let mut editor = editor();
    let order = [1, 0].map(SlotIndex).to_vec();
    let copy = |what: Copied| Command::CopySettings {
        from: plate_id("p1").into(),
        to: vec![plate_id("p3").into()],
        what: vec![what],
    };
    let setup = vec![
        Command::ReorderColors { plate: plate_id("p3").into(), order },
        set("p1", "support_filament", "2"),
        copy(Copied::Settings { section: Section::Process, keys: vec!["support_filament".into()] }),
    ];
    editor.run(person(setup)).expect("black is on both");
    assert_eq!(number(&editor, "p3", "support_filament"), Some(one("1")));
    editor.run(person(vec![set("p1", "support_filament", "3")])).expect("accepted");
    let error = editor.run(person(vec![copy(Copied::ProcessProfile)])).expect_err("no red there");
    assert_eq!(error.kind.code(), "no_matching_filament");
    let [Fix::Insert(commands)] = &error.fixes[..] else { panic!("{error}") };
    let mut commands = commands.clone();
    commands.push(copy(Copied::ProcessProfile));
    editor.run(person(commands)).expect("the fix works");
    assert_eq!(number(&editor, "p3", "support_filament"), Some(one("3")));
}

#[test]
fn reserved_colors_and_slots_count_and_stay() {
    let mut editor = editor();
    let error = editor.run(person(vec![remove("p3", 1, None)])).expect_err("a layer change uses it");
    let ErrorKind::ColorInUse { is_reserved, .. } = *error.kind else { panic!("{error}") };
    assert!(is_reserved);
    let order = [1, 0].map(SlotIndex).to_vec();
    editor.run(person(vec![Command::ReorderColors { plate: plate_id("p3").into(), order }])).expect("accepted");
    assert_eq!(find(editor.document(), "p3").reserved_slots, BTreeSet::from([SlotIndex(0)]));
    let one_place = Command::SetMachine { plate: plate_id("p3").into(), machine: Some(MachineId("a1_mini".into())) };
    editor.run(person(vec![one_place])).expect("one color is used");

    let repaint = Command::SetPartColor {
        object: ObjectId("o3".into()).into(),
        part: PartId("t2".into()).into(),
        color: Some(ColorId(1)),
    };
    editor.run(person(vec![repaint])).expect("accepted");
    assert_eq!(find(editor.document(), "p1").placements[1].color_map.len(), 2);
}

#[test]
fn a_filament_setting_of_a_piece_needs_a_mapped_color() {
    let mut editor = editor();
    let walls = |set: &[(&str, &str)], reset: &[&str]| Command::ChangeOverrides {
        object: ObjectId("o1".into()).into(),
        part: None,
        set: set.iter().map(|(key, value)| ((*key).to_owned(), one(value))).collect(),
        reset: reset.iter().map(|key| (*key).to_owned()).collect(),
    };
    let error = editor.run(person(vec![walls(&[("wall_filament", "5")], &[])])).expect_err("color 5");
    assert_eq!(error.kind.code(), "unmapped_colors");
    let assign = |piece: &str| Command::SetColorMap { piece: piece_id(piece).into(), colors: map(&[(5, 0)]) };
    editor.run(person(vec![assign("s1"), assign("s3"), walls(&[("wall_filament", "5")], &[])])).expect("mapped");
    editor.run(person(vec![walls(&[], &["wall_filament"])])).expect("accepted");
    assert_eq!(find(editor.document(), "p1").placements[0].color_map.len(), 2);
}
