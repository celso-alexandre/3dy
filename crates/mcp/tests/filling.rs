mod common;

use std::num::NonZeroU32;

use common::*;
use serde_json::{Value, json};
use slicer_layout::{make_room, plates_of};
use slicer_editor::{Batch, Command, GestureId, Origin};
use slicer_mcp::{Outside, Workspace, default_machines};
use slicer_model::{Document, MachineId, ObjectId, Unit, UnitId, UnitMember};

fn single(size: [f32; 3]) -> Document {
    let mut start = document(1, block(size));
    start.plates[0].machine = Some(MachineId("kobra_x".into()));
    start.plates[0].placements.retain(|placement| placement.object.0 == "keychain");
    start.objects.retain(|id, _| id.0 == "keychain");
    start.units.clear();
    start
}

fn open(start: &Document) -> (Folder, App, Client, Value) {
    let folder = Folder::new();
    write_ours(start, &folder.files().join("set.3mf"));
    let app = App::new(&folder, Outside::default(), quick());
    let mut claude = Client::new(&folder, true);
    let opened = claude.ok("open_document", json!({"path": "set"}));
    (folder, app, claude, opened)
}

fn numbers(document: &Document) -> Vec<usize> {
    document.plates.iter().map(|plate| plate.placements.len()).collect()
}

#[test]
fn filling_a_copied_plate_leaves_the_original_alone() {
    let (_folder, app, mut claude, opened) = open(&single([60.0, 40.0, 5.0]));
    let two = claude.edit(&opened["rev"], json!([{"op": "unit", "of": ["o1"], "count": 2}, {"op": "duplicate_plate", "plate": "p1", "label": "copy"}]));
    assert_eq!(numbers(&app.document()), [2, 2]);
    let original = app.document().plates[0].clone();
    let filled = claude.ok("fill_plate", json!({"plate": "p2"}));
    let count = filled["count"].as_u64().expect("count") as usize;
    assert!(count > 10 && two.get("error").is_none(), "{filled}");
    assert_eq!(numbers(&app.document()), [2, count]);
    assert_eq!(app.document().plates[0], original);

    let smaller = claude.edit(&filled["rev"], json!([{"op": "shape", "of": ["o1"], "scale": [0.5, 0.5, 0.5]}]));
    let after = numbers(&app.document());
    assert!(after[0] == 2 && after[1] > count, "{after:?}");
    claude.ok("fill_plate", json!({"plate": "p1"}));
    assert_eq!(numbers(&app.document()), [after[1], after[1]]);
    let document = app.document();
    let unit = document.units.values().next().expect("a unit");
    assert!(document.plates.iter().all(|plate| unit.fills(&plate.id)));
    let _ = smaller;
}

#[test]
fn a_copy_of_a_full_plate_and_a_chosen_number_are_kept_apart() {
    let (_folder, app, mut claude, _) = open(&single([60.0, 40.0, 5.0]));
    let filled = claude.ok("fill_plate", json!({}));
    let copied = claude.edit(&filled["rev"], json!([{"op": "duplicate_plate", "plate": "p1", "label": "copy"}]));
    let fills = |document: &Document| {
        let unit = document.units.values().next().expect("a unit").clone();
        document.plates.iter().map(|plate| unit.fills(&plate.id)).collect::<Vec<_>>()
    };
    assert_eq!(fills(&app.document()), [true, true]);
    let last = app.document().plates[1].placements[0].id.0.clone();
    let _ = (copied, last);
    let removed = app.document().plates[1].placements.last().expect("a copy").id.clone();
    app.with(move |workspace| {
        let tab = workspace.active().expect("a tab").id.clone();
        let batch = slicer_editor::Batch::new(slicer_editor::Origin::Person, "x", vec![slicer_editor::Command::RemovePieces { pieces: vec![removed.into()] }]);
        workspace.run(&tab, batch).expect("open").expect("removed");
    });
    assert_eq!(fills(&app.document()), [true, false]);
}

#[test]
fn full_is_the_number_that_plus_reaches() {
    for size in [[118.0, 60.0, 4.0], [82.0, 78.0, 4.0], [63.0, 63.0, 4.0], [100.0, 45.0, 4.0], [122.0, 82.0, 4.0], [84.0, 40.0, 4.0]] {
        let (_folder, app, mut claude, _) = open(&single(size));
        let filled = claude.ok("fill_plate", json!({}));
        let document = app.document();
        let unit = document.units.values().next().expect("a unit");
        let missing = slicer_editor::MissingPlacements { object: unit.members[0].object.clone(), plate: Some(document.plates[0].id.clone()), placements: 1 };
        let one_more = make_room(&document, &default_machines(), &[missing], None, 0.0);
        assert!(one_more.is_err(), "{size:?}: {} is not full", filled["count"]);
    }
}

#[test]
fn members_on_another_plate_are_told_before_they_change() {
    let mut start = document(1, block([60.0, 40.0, 5.0]));
    start.plates[0].machine = Some(MachineId("kobra_x".into()));
    let member = |object: &str| UnitMember { object: ObjectId(object.into()), quantity: NonZeroU32::MIN };
    let id = UnitId("set".into());
    let unit = Unit { id: id.clone(), members: vec![member("keychain"), member("lid")], count: 1, full: None, loose: Default::default(), full_plates: Default::default() };
    start.units = [(id.clone(), unit)].into();
    let mut lids = start.plates[0].clone();
    lids.id = slicer_model::PlateId("lids".into());
    lids.placements.retain(|placement| placement.object.0 == "lid");
    start.plates[0].placements.retain(|placement| placement.object.0 == "keychain");
    start.plates.push(lids);
    let plate = start.plates[0].id.clone();
    assert_eq!(plates_of(&start, &id, &plate).len(), 2);
    let (_folder, app, mut claude, _) = open(&start);
    let asked = claude.error("fill_plate", json!({"plate": "p1"}));
    assert_eq!((&asked["error"], &asked["plates_that_change_too"]), (&json!("needs_yes"), &json!(["p2"])));
    assert_eq!(numbers(&app.document()), [1, 1]);
    let filled = claude.ok("fill_plate", json!({"plate": "p1", "person_said_yes": true}));
    let count = filled["count"].as_u64().expect("count") as usize;
    assert!(count > 5);
    assert_eq!(numbers(&app.document()), [count, count]);
}

#[test]
fn naming_a_plate_with_one_kind_of_piece_is_enough() {
    let folder = Folder::new();
    write_ours(&document(2, block([60.0, 40.0, 3.0])), &folder.files().join("two.3mf"));
    let app = App::new(&folder, Outside::default(), quick());
    let mut claude = Client::new(&folder, true);
    let opened = claude.ok("open_document", json!({"path": "two"}));
    claude.edit(&opened["rev"], json!([{"op": "plate", "plate": "p1", "split": true}]));
    assert_eq!(claude.error("fill_plate", json!({}))["error"], "which_piece");
    let before = numbers(&app.document());
    let last = format!("p{}", before.len());
    let filled = claude.ok("fill_plate", json!({"plate": last}));
    let after = numbers(&app.document());
    assert!(after[..after.len() - 1] == before[..before.len() - 1] && after.last() > before.last(), "{filled} {before:?} {after:?}");
}

#[test]
fn fewer_units_on_a_full_plate_stand_farther_apart_and_moved_pieces_stay() {
    let (_folder, app, mut claude, opened) = open(&single([60.0, 40.0, 5.0]));
    let filled = claude.ok("fill_plate", json!({}));
    let full = filled["count"].as_u64().expect("count");
    let nearest = |document: &Document| slicer_layout::spacing(document, &default_machines(), slicer_layout::Outlines, &document.plates[0]).expect("spacing").nearest;
    let (start, before) = (nearest(&app.document()), app.document());
    let mut revision = filled["rev"].clone();
    for count in (full - 6..full).rev() {
        revision = claude.edit(&revision, json!([{"op": "unit", "of": ["o1"], "count": count}]))["rev"].clone();
        assert_eq!(numbers(&app.document()), [count as usize]);
    }
    assert!(nearest(&app.document()) > start + 1.0, "{start} {}", nearest(&app.document()));
    for _ in 0..6 {
        claude.ok("history", json!({"do": "undo"}));
    }
    assert_eq!(app.document().plates, before.plates, "each step is undone whole");
    app.with(|workspace| {
        let tab = workspace.active().expect("tab").id.clone();
        let placed = |workspace: &Workspace| workspace.active().expect("tab").editor.document().plates[0].placements.clone();
        let run = |workspace: &mut Workspace, command| workspace.run(&tab, Batch::new(Origin::Person, "x", vec![command]).in_gesture(GestureId(7))).expect("tab").expect("done");
        let take_one = |workspace: &mut Workspace| {
            let newest = placed(workspace).last().expect("piece").id.clone();
            run(workspace, Command::RemovePieces { pieces: vec![newest.into()] });
        };
        let all = placed(workspace);
        for left in [1, 2, 3] {
            take_one(workspace);
            assert_eq!(placed(workspace)[..], all[..all.len() - left], "nothing moves while the person is still clicking");
            assert!(workspace.waiting_to_organize().is_some(), "{left}");
        }
        let waiting = workspace.take_waiting().expect("due");
        assert_eq!((waiting.gesture, workspace.waiting_to_organize().is_none()), (Some(7), true));
        let mut transform = all[0].transform.clone();
        transform.0[9] += 0.7;
        take_one(workspace);
        run(workspace, Command::SetTransforms { transforms: vec![(all[0].id.clone().into(), transform)] });
        assert!(workspace.take_waiting().is_none(), "a piece was moved by hand meanwhile");
        take_one(workspace);
        assert!(workspace.waiting_to_organize().is_none(), "pieces moved by a person stay");
    });
    assert_ne!(opened["rev"], revision);
}

#[test]
fn nothing_is_organized_when_the_switch_is_off() {
    let (_folder, app, mut claude, _) = open(&single([60.0, 40.0, 5.0]));
    let filled = claude.ok("fill_plate", json!({}));
    app.with(|workspace| workspace.set_organizes(false));
    let before = app.document().plates[0].placements.clone();
    claude.edit(&filled["rev"], json!([{"op": "unit", "of": ["o1"], "count": before.len() - 3}]));
    assert_eq!(app.document().plates[0].placements[..], before[..before.len() - 3]);
}
