mod common;

use std::collections::BTreeSet;
use std::num::NonZeroU32;

use common::*;
use slicer_editor::*;
use slicer_model::*;

fn person(commands: Vec<Command>) -> Batch {
    Batch::new(Origin::Person, "step", commands)
}

fn object_id(id: &str) -> ObjectId {
    ObjectId(id.into())
}

fn piece<'a>(document: &'a Document, id: &str) -> &'a Placement {
    all(document).find(|placement| placement.id.0 == id).expect("piece")
}

fn amount(value: u32) -> NonZeroU32 {
    NonZeroU32::new(value).expect("positive")
}

fn positions(object: &str, plate: Option<&str>, count: usize) -> MemberPositions {
    MemberPositions {
        object: object_id(object).into(),
        plate: plate.map(|plate| plate_id(plate).into()),
        transforms: (0..count).map(|index| at(index as f64 * 10.0)).collect(),
    }
}

fn set_count(object: &str, count: u32, positions: Vec<MemberPositions>) -> Command {
    let unit = UnitTarget::OfObject(object_id(object).into());
    Command::SetUnitCount { name: None, unit, count: amount(count), positions }
}

fn join(into: &str, other: &str, positions: Vec<MemberPositions>) -> Command {
    let unit = |object: &str| UnitTarget::OfObject(object_id(object).into());
    Command::JoinUnits { into: unit(into), units: vec![unit(other)], positions }
}

fn report(document: &Document, object: &str) -> UnitReport {
    let has = |report: &UnitReport| report.members.iter().any(|member| member.object.0 == object);
    unit_report(document).into_iter().find(has).expect("unit")
}

fn bounds(document: &Document, id: &str) -> ([f64; 3], [f64; 3]) {
    let placement = piece(document, id);
    let (mut low, mut high) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for part in &document.objects[&placement.object].parts {
        for vertex in &part.mesh.vertices {
            for axis in 0..3 {
                let matrix = &placement.transform.0;
                let value = (0..3).map(|row| f64::from(vertex[row]) * matrix[row * 3 + axis]).sum::<f64>();
                low[axis] = low[axis].min(value + matrix[9 + axis]);
                high[axis] = high[axis].max(value + matrix[9 + axis]);
            }
        }
    }
    (low, high)
}

fn near(first: f64, second: f64) -> bool {
    (first - second).abs() < 1e-9
}

#[test]
fn size_and_tilt_change_every_copy_around_its_own_resting_point() {
    let mut editor = editor();
    let turned = |x: f64, degrees: f64| {
        let mut transform = turn(&Transform::IDENTITY, degrees);
        transform.0[9] = x;
        transform.0[11] = 1.5;
        transform
    };
    let transforms = vec![(piece_id("s1").into(), turned(50.0, 0.0)), (piece_id("s3").into(), turned(120.0, 90.0))];
    editor.run(person(vec![Command::SetTransforms { transforms }])).expect("accepted");
    let before = editor.document().clone();
    let object = || ObjectTarget::OfPiece(piece_id("s3").into());
    let double = [2.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 2.0];
    let outcome = editor.run(person(vec![Command::Reshape { object: object(), change: double }])).expect("accepted");
    assert_eq!(outcome.plates, [plate_id("p1"), plate_id("p2")]);
    for id in ["s1", "s3"] {
        let ((low, high), (new_low, new_high)) = (bounds(&before, id), bounds(editor.document(), id));
        for axis in 0..2 {
            assert!(near(low[axis] + high[axis], new_low[axis] + new_high[axis]));
            assert!(near(2.0 * (high[axis] - low[axis]), new_high[axis] - new_low[axis]));
        }
        assert!(near(low[2], new_low[2]));
    }
    let (sine, cosine) = 30.0_f64.to_radians().sin_cos();
    let tilt = [1.0, 0.0, 0.0, 0.0, cosine, sine, 0.0, -sine, cosine];
    editor.run(person(vec![Command::Reshape { object: object(), change: tilt }])).expect("accepted");
    for id in ["s1", "s3"] {
        assert!(near(bounds(editor.document(), id).0[2], 1.5));
    }
    assert_linked(editor.document());
    assert_eq!(piece(editor.document(), "s2"), piece(&before, "s2"));
    editor.undo(Origin::Person).expect("undone");
    editor.undo(Origin::Person).expect("undone");
    assert_eq!(*editor.document(), before);
}

#[test]
fn moving_one_copy_cannot_change_its_size() {
    let mut editor = editor();
    let mut wanted = at(5.0);
    (0..9).for_each(|index| wanted.0[index] *= 3.0);
    let command = Command::SetTransforms { transforms: vec![(piece_id("s1").into(), wanted.clone())] };
    let error = editor.run(person(vec![command])).expect_err("refused");
    assert_eq!(error.kind.code(), "shape_differs");
    assert_eq!(error.fixes[0], Fix::UseTransform(at(5.0)));
    let Fix::Replace(commands) = &error.fixes[1] else { panic!("{error}") };
    editor.run(person(commands.clone())).expect("the fix works");
    assert_eq!(piece(editor.document(), "s1").transform, wanted);
    assert_linked(editor.document());
}

#[test]
fn one_keychain_on_three_team_plates() {
    let mut editor = editor();
    let copy = |name: &str| Command::DuplicatePlate {
        name: Some(name.into()),
        plate: plate_id("p1").into(),
        at: None,
        label: name.into(),
        with_pieces: true,
    };
    let team = |name: &str, color: Color| Command::ChangeColor {
        plate: PlateTarget::New(name.into()),
        slot: SlotIndex(0),
        change: SlotChange { color: Some(color), ..SlotChange::default() },
    };
    let commands = vec![copy("green"), team("green", COLORS[7]), copy("blue"), team("blue", COLORS[3])];
    editor.run(person(commands)).expect("accepted");
    let looks = |document: &Document| -> Vec<Appearance> {
        ["p1", "p10", "p11"].map(|id| appearance(document, find(document, id))).to_vec()
    };
    let before = looks(editor.document());
    assert_eq!((report(editor.document(), "o1").count, report(editor.document(), "o1").complete), (4, 4));
    let part = PartId("t1".into());
    let repaint = Command::ApplyPaint {
        object: object_id("o1").into(),
        part: part.clone().into(),
        paint: paint("4"),
        colors: BTreeSet::from([ColorId(1)]),
    };
    let base = editor.revision();
    let outcome = editor.run(person(vec![repaint])).expect("accepted");
    assert_eq!(outcome.plates, ["p1", "p2", "p10", "p11"].map(plate_id));
    assert!(outcome.plates.iter().all(|plate| editor.plate_revision(plate) == outcome.revision));
    assert_eq!(looks(editor.document()), before);

    let own = Command::SetPlateType { plate: plate_id("p11").into(), plate_type: "textured".into() };
    let batch = || Batch::new(Origin::Claude, "after looking", vec![own.clone()]).based_on(base);
    let looked = batch().depending_on([Item::Pieces(plate_id("p11"))]);
    assert_eq!(editor.run(looked).expect_err("the object changed").kind.code(), "stale");
    let remove = Command::RemovePlate { plate: plate_id("p11").into() };
    let error = editor.run(Batch::new(Origin::Claude, "remove", vec![remove]).based_on(base));
    assert_eq!(error.expect_err("the object changed").kind.code(), "stale");
    editor.run(batch()).expect("does not touch the piece");
}

#[test]
fn colors_of_a_piece_apply_to_its_copies_on_that_plate_only() {
    let mut editor = editor();
    let copy = Command::CopyPiece { name: None, piece: piece_id("s1").into(), transforms: vec![at(20.0)] };
    let colors = Command::SetColorMap { piece: piece_id("s1").into(), colors: map(&[(1, 3)]) };
    editor.run(person(vec![copy, colors])).expect("accepted");
    assert_eq!(piece(editor.document(), "s10").color_map, map(&[(1, 3), (2, 1)]));
    assert_eq!(piece(editor.document(), "s3").color_map, map(&[(1, 4), (2, 5)]));
}

#[test]
fn the_count_adds_with_positions_and_removes_the_newest() {
    let mut editor = editor();
    let error = editor.run(person(vec![set_count("o2", 4, Vec::new())])).expect_err("where?");
    let missing = vec![MissingPlacements { object: object_id("o2"), plate: Some(plate_id("p2")), placements: 3 }];
    assert_eq!(error.fixes, [Fix::ProvidePositions(missing)]);
    editor.run(person(vec![set_count("o2", 4, vec![positions("o2", None, 3)])])).expect("accepted");
    let ids = |document: &Document| -> Vec<String> {
        let on_plate = find(document, "p2").placements.iter().filter(|it| it.object.0 == "o2");
        on_plate.map(|placement| placement.id.0.clone()).collect()
    };
    assert_eq!(ids(editor.document()), ["s4", "s10", "s11", "s12"]);
    editor.run(person(vec![set_count("o2", 2, Vec::new())])).expect("accepted");
    assert_eq!(ids(editor.document()), ["s4", "s10"]);
    editor.run(person(vec![Command::RemovePieces { pieces: vec![piece_id("s4").into()] }])).expect("accepted");
    assert_eq!(report(editor.document(), "o2").count, 1);
}

#[test]
fn a_box_with_four_feet_across_plates_is_one_unit() {
    let mut editor = editor();
    let quantity = Command::SetMemberQuantity { object: object_id("o2").into(), quantity: amount(4) };
    let error = editor.run(person(vec![quantity.clone(), join("o3", "o2", Vec::new())])).expect_err("three missing");
    assert_eq!(error.kind.code(), "positions_needed");
    let feet = positions("o2", None, 3);
    editor.run(person(vec![quantity, join("o3", "o2", vec![feet])])).expect("accepted");
    assert_eq!(editor.document().units.len(), 2);
    let more = vec![positions("o2", None, 8), positions("o3", None, 2)];
    editor.run(person(vec![set_count("o2", 3, more)])).expect("accepted");
    let unit = report(editor.document(), "o3");
    assert_eq!((unit.count, unit.complete, unit.members[1].placed), (3, 3, 12));
    assert_eq!(unit.members[1].plates, [PlatePlacements { plate: plate_id("p2"), placed: 12, printable: 12, loose: 0, loose_printable: 0 }]);

    let foot = Command::RemovePieces { pieces: vec![piece_id("s4").into()] };
    let outcome = editor.run(person(vec![foot])).expect("accepted");
    let missing = vec![MissingPlacements { object: object_id("o2"), plate: Some(plate_id("p2")), placements: 1 }];
    let unit = report(editor.document(), "o3").unit;
    assert_eq!(outcome.new_problems, [Problem::IncompleteUnits { unit, count: 3, complete: 2, missing }]);
    editor.run(person(vec![set_count("o3", 3, vec![positions("o2", None, 1)])])).expect("filled");
    assert!(editor.problems().iter().all(|problem| problem.code() != "incomplete_units"));

    let leave = Command::LeaveUnit { name: Some("feet".into()), object: object_id("o2").into() };
    let outcome = editor.run(person(vec![leave])).expect("accepted");
    assert!(matches!(outcome.names["feet"], Item::Unit(_)));
    assert_eq!((report(editor.document(), "o2").count, report(editor.document(), "o3").count), (12, 3));
}

#[test]
fn separating_a_whole_copy_makes_one_new_unit() {
    let mut editor = editor();
    let all_of = vec![positions("o2", None, 1), positions("o3", None, 1)];
    editor.run(person(vec![join("o3", "o2", Vec::new()), set_count("o3", 2, all_of)])).expect("accepted");
    let newest = |object: &str| {
        let document = editor.document();
        all(document).filter(|it| it.object.0 == object && it.id.0.len() > 2).map(|it| it.id.clone()).next()
    };
    let placements = ["o2", "o3"].map(|object| newest(object).expect("copy").into()).to_vec();
    let before = editor.document().clone();
    editor.run(person(vec![Command::Separate { name: None, placements }])).expect("accepted");
    let unit = report(editor.document(), "o3");
    assert_eq!((unit.count, unit.members.len(), editor.document().units.len()), (1, 2, before.units.len() + 1));
    let separated = report(editor.document(), "o4");
    assert_eq!((separated.count, separated.complete, separated.members.len()), (1, 1, 2));
}

#[test]
fn an_unlinked_plate_shares_meshes_but_not_edits() {
    let mut editor = editor();
    let copy = Command::DuplicatePlateUnlinked {
        name: Some("own".into()),
        plate: plate_id("p1").into(),
        at: None,
        label: "own".into(),
    };
    let rename = Command::RenameObject {
        object: ObjectTarget::OfPiece(PieceTarget::New("own/s1".into())),
        name: "changed".into(),
    };
    let outcome = editor.run(person(vec![copy, rename])).expect("accepted");
    assert_eq!(outcome.plates, [plate_id("p10")]);
    let document = editor.document();
    let copied = &document.objects[&find(document, "p10").placements[0].object];
    let original = &document.objects[&object_id("o1")];
    assert!(std::sync::Arc::ptr_eq(&copied.parts[0].mesh, &original.parts[0].mesh));
    assert_eq!((copied.name.as_str(), original.name.as_str()), ("changed", "o1"));
    assert_eq!(report(document, "o1").count, 2);
}

#[test]
fn copies_loaded_with_other_sizes_keep_them_until_made_equal() {
    let mut document = document();
    let mut large = at(100.0);
    (0..9).for_each(|index| large.0[index] *= 1.5);
    document.plates[1].placements[0].transform = large;
    let mut editor = Editor::new(document);
    editor.set_machines(machines());
    let problem =
        Problem::CopiesDiffer { object: object_id("o1"), groups: vec![vec![piece_id("s1")], vec![piece_id("s3")]] };
    assert!(editor.problems().contains(&problem));
    let half = [0.5, 0.0, 0.0, 0.0, 0.5, 0.0, 0.0, 0.0, 0.5];
    editor.run(person(vec![Command::Reshape { object: object_id("o1").into(), change: half }])).expect("accepted");
    let sizes = |id: &str| piece(editor.document(), id).transform.0[0];
    assert_eq!((sizes("s1"), sizes("s3")), (0.5, 0.75));
    let fixes = editor.fixes(&problem);
    assert_eq!(fixes.len(), 3);
    for fix in fixes {
        let Fix::Run(commands) = fix else { panic!("{fix:?}") };
        editor.run(person(commands)).expect("the fix works");
        assert!(!editor.problems().contains(&problem));
        assert_linked(editor.document());
        editor.undo(Origin::Person).expect("undone");
        assert!(editor.problems().contains(&problem));
    }
}

fn set_on_plate(object: &str, plate: &str, count: u32, positions: Vec<MemberPositions>) -> Command {
    let unit = UnitTarget::OfObject(object_id(object).into());
    Command::SetPlateUnitCount { name: None, unit, plate: plate_id(plate).into(), count: amount(count), positions }
}

fn on_plate(document: &Document, plate: &str, object: &str) -> usize {
    find(document, plate).placements.iter().filter(|placement| placement.object.0 == object).count()
}

fn copied_plate(editor: &mut Editor, plate: &str) -> String {
    let copy = Command::DuplicatePlate { name: Some("copy".into()), plate: plate_id(plate).into(), at: None, label: "copy".into(), with_pieces: true };
    let outcome = editor.run(person(vec![copy])).expect("copied");
    let Item::Plate(id) = &outcome.names["copy"] else { panic!("a plate") };
    id.0.clone()
}

#[test]
fn each_plate_has_its_own_number() {
    let mut editor = editor();
    let copy = copied_plate(&mut editor, "p1");
    let count = |editor: &Editor, plate: &str| units_on_plate(editor.document(), &object_id("o1"), &plate_id(plate));
    let start = count(&editor, "p1");
    assert_eq!(count(&editor, &copy), start);
    let error = editor.run(person(vec![set_on_plate("o1", &copy, start + 2, Vec::new())])).expect_err("where?");
    let missing = vec![MissingPlacements { object: object_id("o1"), plate: Some(plate_id(&copy)), placements: 2 }];
    assert_eq!(error.fixes, [Fix::ProvidePositions(missing)]);
    let others = |editor: &Editor| editor.document().plates.iter().filter(|plate| plate.id.0 != copy).cloned().collect::<Vec<_>>();
    let before = others(&editor);
    editor.run(person(vec![set_on_plate("o1", &copy, start + 2, vec![positions("o1", Some(&copy), 2)])])).expect("accepted");
    assert_eq!((count(&editor, &copy), others(&editor) == before), (start + 2, true));
    editor.run(person(vec![set_on_plate("o1", &copy, 1, Vec::new())])).expect("accepted");
    assert_eq!((count(&editor, &copy), others(&editor) == before), (1, true));
    assert_eq!(units_on_plate(editor.document(), &object_id("o1"), &plate_id("nowhere")), 0);
}

#[test]
fn fewer_units_never_empty_a_plate() {
    let mut editor = editor();
    let copy = copied_plate(&mut editor, "p2");
    let more = positions("o2", Some("p2"), 2);
    editor.run(person(vec![set_on_plate("o2", "p2", 3, vec![more])])).expect("accepted");
    editor.run(person(vec![set_count("o2", 2, Vec::new())])).expect("one on each plate is left");
    assert_eq!((on_plate(editor.document(), "p2", "o2"), on_plate(editor.document(), &copy, "o2")), (1, 1));
    let before = editor.document().clone();
    let error = editor.run(person(vec![set_count("o2", 1, Vec::new())])).expect_err("one plate would lose it");
    assert_eq!(error.kind.code(), "would_empty_plate");
    assert_eq!(*editor.document(), before);
}

#[test]
fn a_kit_on_a_copied_plate_grows_and_shrinks_there() {
    let mut editor = editor();
    let alone = Command::RemovePieces { pieces: vec![piece_id("s3").into()] };
    editor.run(person(vec![alone, join("o3", "o1", Vec::new())])).expect("accepted");
    let copy = copied_plate(&mut editor, "p1");
    let more = vec![positions("o1", Some(&copy), 1), positions("o3", Some(&copy), 1)];
    editor.run(person(vec![set_on_plate("o3", &copy, 2, more)])).expect("accepted");
    let own = |editor: &Editor, plate: &str| ["o1", "o3"].map(|object| on_plate(editor.document(), plate, object));
    assert_eq!((own(&editor, "p1"), own(&editor, &copy)), ([1, 1], [2, 2]));
    editor.run(person(vec![set_on_plate("o1", &copy, 1, Vec::new())])).expect("accepted");
    assert_eq!((own(&editor, "p1"), own(&editor, &copy)), ([1, 1], [1, 1]));
}

#[test]
fn a_unit_over_two_plates_grows_on_both() {
    let mut editor = editor();
    editor.run(person(vec![join("o3", "o2", Vec::new())])).expect("accepted");
    let error = editor.run(person(vec![set_on_plate("o3", "p1", 2, Vec::new())])).expect_err("positions");
    let ErrorKind::PositionsNeeded { missing, .. } = &*error.kind else { panic!("{error}") };
    let given = missing.iter().map(|need| positions(&need.object.0, need.plate.as_ref().map(|plate| plate.0.as_str()), need.placements as usize));
    editor.run(person(vec![set_on_plate("o3", "p1", 2, given.collect())])).expect("accepted");
    let own = |editor: &Editor| (on_plate(editor.document(), "p1", "o3"), on_plate(editor.document(), "p2", "o2"));
    assert_eq!(own(&editor), (2, 2));
    editor.run(person(vec![set_on_plate("o3", "p1", 1, Vec::new())])).expect("accepted");
    assert_eq!(own(&editor), (1, 1));
}
