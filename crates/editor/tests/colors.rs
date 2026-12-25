mod common;

use std::collections::BTreeSet;

use common::*;
use slicer_editor::*;
use slicer_model::*;

fn person(commands: Vec<Command>) -> Batch {
    Batch::new(Origin::Person, "step", commands)
}

fn go(piece: &str, to: Option<&str>) -> Command {
    Command::MovePiece {
        piece: piece_id(piece).into(),
        to: to.map(|plate| plate_id(plate).into()),
        transform: None,
        color_map: None,
    }
}

fn add(plate: Option<&str>, pairs: &[(u8, u8)]) -> Command {
    Command::AddPiece {
        name: None,
        plate: plate.map(|plate| plate_id(plate).into()),
        object: ObjectId("o2".into()).into(),
        transform: at(0.0),
        color_map: map(pairs),
    }
}

fn piece<'a>(document: &'a Document, id: &str) -> &'a Placement {
    all(document).find(|placement| placement.id.0 == id).expect("piece")
}

#[test]
fn colors_of_parts_that_do_not_print_are_never_demanded() {
    let mut editor = editor();
    let palette = vec![slot(COLORS[0]), slot(COLORS[6])];
    let commands = vec![Command::SetPalette { plate: plate_id("p3").into(), palette }, go("s4", Some("p3"))];
    editor.run(person(commands)).expect("the negative part and the blocker have unmapped colors");
    assert_eq!(piece(editor.document(), "s4").color_map, map(&[(1, 1), (3, 0)]));
    let blocker = Command::SetPartColor {
        object: ObjectId("o2".into()).into(),
        part: PartId("t5".into()).into(),
        color: Some(ColorId(9)),
    };
    editor.run(person(vec![blocker])).expect("does not print");
    let normal = |colors: &[u8]| Command::SetPartKind {
        object: ObjectId("o2".into()).into(),
        part: PartId("t5".into()).into(),
        kind: PartKind::Normal,
        colors: colors.iter().copied().map(ColorId).collect(),
    };
    assert_eq!(editor.run(person(vec![normal(&[])])).expect_err("prints now").kind.code(), "unmapped_colors");
}

#[test]
fn a_modifier_prints_its_own_color_only() {
    let mut editor = editor();
    let color = |color: Option<u8>| Command::SetPartColor {
        object: ObjectId("o2".into()).into(),
        part: PartId("t4".into()).into(),
        color: color.map(ColorId),
    };
    let error = editor.run(person(vec![color(Some(9))])).expect_err("the region prints in color 9");
    assert_eq!(error.kind.code(), "unmapped_colors");
    let assign =
        |piece: &str, slot: u8| Command::SetColorMap { piece: piece_id(piece).into(), colors: map(&[(9, slot)]) };
    editor.run(person(vec![assign("s4", 2), assign("s8", 1), color(Some(9))])).expect("mapped everywhere");
    editor.run(person(vec![color(None)])).expect("adds nothing");
}

#[test]
fn a_detached_plate_with_older_colors_does_not_shorten_the_list() {
    let mut editor = editor();
    let assign =
        |piece: &str, slot: u8| Command::SetColorMap { piece: piece_id(piece).into(), colors: map(&[(9, slot)]) };
    let color = Command::SetPartColor {
        object: ObjectId("o2".into()).into(),
        part: PartId("t4".into()).into(),
        color: Some(ColorId(9)),
    };
    editor.run(person(vec![assign("s4", 2), assign("s8", 1), color])).expect("mapped");
    let error = editor.run(person(vec![add(Some("p3"), &[(1, 0)])])).expect_err("color 9");
    assert_eq!(error.fixes, [Fix::MapColors { piece: None, colors: vec![ColorId(9)] }]);
    let attach = Command::ReattachPlate { plate: plate_id("p9"), at: None, with_pieces: true };
    let error = editor.run(person(vec![attach])).expect_err("color 9");
    let Some(Fix::Replace(commands)) = error.fixes.last() else { panic!("{error}") };
    editor.run(person(commands.clone())).expect("without its pieces");
}

fn repaint(part: &str, text: &str, colors: &[u8]) -> Command {
    Command::ApplyPaint {
        object: ObjectId("o1".into()).into(),
        part: PartId(part.into()).into(),
        paint: paint(text),
        colors: colors.iter().copied().map(ColorId).collect(),
    }
}

fn part_color(part: &str, color: u8) -> Command {
    Command::SetPartColor {
        object: ObjectId("o1".into()).into(),
        part: PartId(part.into()).into(),
        color: Some(ColorId(color)),
    }
}

#[test]
fn a_color_nothing_uses_any_more_leaves_every_copy() {
    let mut editor = editor();
    let before = editor.document().clone();
    editor.run(person(vec![repaint("t1", "8", &[1, 2])])).expect("accepted");
    editor.run(person(vec![part_color("t2", 1)])).expect("paint still uses 2");
    assert_eq!(piece(editor.document(), "s1").color_map.len(), 2);
    let outcome = editor.run(person(vec![repaint("t1", "4", &[1])])).expect("accepted");
    assert_eq!(outcome.plates, [plate_id("p1"), plate_id("p2")]);
    assert_eq!(piece(editor.document(), "s1").color_map, map(&[(1, 0)]));
    assert_eq!(piece(editor.document(), "s3").color_map, map(&[(1, 4)]));
    assert_eq!(piece(editor.document(), "s2"), piece(&before, "s2"));
    assert!(unused_colors(editor.document(), find(editor.document(), "p1")).contains(&SlotIndex(1)));
    (0..3).for_each(|_| drop(editor.undo(Origin::Person).expect("undone")));
    assert_eq!(*editor.document(), before);
    let remove = Command::RemovePart { object: ObjectId("o1".into()).into(), part: PartId("t2".into()).into() };
    editor.run(person(vec![remove])).expect("accepted");
    assert_eq!(piece(editor.document(), "s3").color_map, map(&[(1, 4)]));
}

#[test]
fn paint_with_a_color_the_caller_forgot_is_refused() {
    let mut editor = editor();
    let error = editor.run(person(vec![repaint("t1", "8", &[1])])).expect_err("2 is painted");
    assert_eq!(error.kind.code(), "colors_not_accounted");
    assert_eq!(error.fixes, [Fix::DeclareColors(vec![ColorId(1), ColorId(2)])]);
}

#[test]
fn colors_of_filament_settings_and_unreadable_paint_stay() {
    let one_of = |key: &str, value: &str| Settings::from([(key.to_owned(), one(value))]);
    let known = || BTreeSet::from(["wall_filament".to_owned(), "support_filament".to_owned()]);
    let mut on_object = editor();
    on_object.set_known_settings(known());
    let walls = Command::ChangeOverrides {
        object: ObjectId("o1".into()).into(),
        part: None,
        set: one_of("wall_filament", "2"),
        reset: Vec::new(),
    };
    on_object.run(person(vec![walls, part_color("t2", 1)])).expect("accepted");
    assert_eq!(piece(on_object.document(), "s1").color_map.len(), 2);

    let mut on_plate = editor();
    on_plate.set_known_settings(known());
    let support = Command::ChangeSettings {
        plate: plate_id("p1").into(),
        section: Section::Process,
        set: one_of("support_filament", "2"),
        reset: Vec::new(),
    };
    on_plate.run(person(vec![support, part_color("t2", 1)])).expect("accepted");
    assert_eq!(piece(on_plate.document(), "s1").color_map, map(&[(1, 0), (2, 1)]));
    assert_eq!(piece(on_plate.document(), "s3").color_map, map(&[(1, 4)]));

    let mut unreadable = editor();
    unreadable.run(person(vec![repaint("t1", "not paint", &[1]), part_color("t2", 1)])).expect("accepted");
    assert_eq!(piece(unreadable.document(), "s1").color_map.len(), 2);
}

#[test]
fn a_new_copy_maps_exactly_the_colors_of_the_others() {
    let mut editor = editor();
    let missing = editor.run(person(vec![add(Some("p3"), &[(1, 0)])])).expect_err("color 3");
    assert_eq!(missing.fixes, [Fix::MapColors { piece: None, colors: vec![ColorId(3)] }]);
    let extra = editor.run(person(vec![add(Some("p3"), &[(1, 0), (3, 1), (7, 1)])])).expect_err("color 7");
    assert_eq!(extra.kind.code(), "unknown_colors");
    assert_eq!(extra.fixes, [Fix::MapColors { piece: None, colors: vec![ColorId(1), ColorId(3)] }]);
    editor.run(person(vec![add(Some("p3"), &[(1, 0), (3, 1)])])).expect("exact");
    let error = editor.run(person(vec![add(None, &[(1, 0), (3, 2)])])).expect_err("the shelf has two");
    assert_eq!(error.kind.code(), "no_such_shelf_filament");
}

#[test]
fn a_new_object_declares_its_colors() {
    let mut editor = editor();
    let import = |colors: &[u8]| Command::AddObject {
        name: Some("new".into()),
        object: Box::new(object("x", vec![part("x", 1.0, None)])),
        colors: colors.iter().copied().map(ColorId).collect(),
    };
    let place = Command::AddPiece {
        name: None,
        plate: Some(plate_id("p3").into()),
        object: ObjectTarget::New("new".into()),
        transform: at(0.0),
        color_map: map(&[(2, 1)]),
    };
    let error = editor.run(person(vec![import(&[]), place.clone()])).expect_err("unknown");
    assert_eq!(error.kind.code(), "colors_not_declared");
    editor.run(person(vec![import(&[2]), place])).expect("color 1 is painted over");
}

#[test]
fn an_unplaced_piece_brings_its_filaments_from_the_shelf_and_back() {
    let mut editor = editor();
    let before = editor.document().clone();
    let outcome = editor.run(person(vec![go("s8", Some("p3"))])).expect("accepted");
    let document = editor.document();
    let plate = find(document, "p3");
    let colors: Vec<Color> = plate.settings.palette.iter().map(|slot| slot.color).collect();
    assert_eq!(colors, [COLORS[0], COLORS[1], COLORS[2], COLORS[7]]);
    assert_eq!(piece(document, "s8").color_map, map(&[(1, 2), (3, 3)]));
    assert!(document.shelf.is_empty());
    assert!(outcome.new_problems.contains(&Problem::PurgeIncomplete { plate: plate_id("p3") }));
    editor.run(person(vec![go("s8", None)])).expect("accepted");
    assert_eq!(piece(editor.document(), "s8").color_map, map(&[(1, 0), (3, 1)]));
    assert_eq!(editor.document().shelf, [slot(COLORS[2]), slot(COLORS[7])]);
    editor.undo(Origin::Person).expect("undone");
    editor.undo(Origin::Person).expect("undone");
    assert_eq!(*editor.document(), before);
}

#[test]
fn a_shelf_filament_stays_while_another_piece_uses_it() {
    let mut editor = editor();
    let copy = Command::CopyPiece { name: None, piece: piece_id("s8").into(), transforms: vec![at(9.0)] };
    editor.run(person(vec![copy, go("s8", Some("p3"))])).expect("accepted");
    assert_eq!(editor.document().shelf.len(), 2);
    let shorter = |keep: usize| Command::SetShelf { shelf: vec![editor.document().shelf[keep].clone()] };
    let error = editor.dry_run(&person(vec![shorter(0)])).expect_err("in use");
    assert_eq!(error.kind.code(), "shelf_in_use");
    let used = BTreeSet::from([ColorId(1), ColorId(3)]);
    assert!(piece(editor.document(), "s10").color_map.keys().eq(used.iter()));
}
