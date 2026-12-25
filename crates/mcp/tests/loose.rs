mod common;

use std::num::NonZeroU32;

use common::*;
use serde_json::json;
use slicer_editor::{Batch, Command, Editor, Origin, Problem, unit_report};
use slicer_mcp::{Control, FilamentUse, Outside, Refusal, SliceRequest, SliceResult, Slicing, open_project};
use slicer_model::{Document, MachineId, ObjectId, SlotIndex, Unit, UnitId, UnitMember};

struct TenEach;

impl Slicing for TenEach {
    fn slice(&self, request: &SliceRequest, _: &Control) -> Result<SliceResult, Refusal> {
        let plate = request.document.plates.iter().find(|plate| plate.id == request.plate).expect("plate");
        let grams: Vec<(ObjectId, f64)> = plate.placements.iter().map(|placement| (placement.object.clone(), 10.0)).collect();
        Ok(SliceResult {
            details: Default::default(),
            seconds: 3600,
            filaments: vec![FilamentUse { slot: SlotIndex(0), grams: grams.len() as f64 * 10.0, wasted_grams: 0.0 }],
            object_grams: grams, object_rolls: Vec::new(), waste_causes: Vec::new(),
            first_color: None,
            safe_to_print: true,
            warnings: Vec::new(),
        })
    }

    fn export(&self, _: &SliceRequest, _: &std::path::Path, _: &Control) -> Result<(), Refusal> {
        Err(Refusal::Cancelled)
    }
}

fn start() -> Document {
    let mut start = document(1, block([120.0, 120.0, 3.0]));
    start.plates[0].machine = Some(MachineId("kobra_x".into()));
    let member = |object: &str| UnitMember { object: ObjectId(object.into()), quantity: NonZeroU32::MIN };
    let unit = Unit { id: UnitId("set".into()), members: vec![member("keychain"), member("lid")], count: 1, full: None, loose: Default::default(), full_plates: Default::default() };
    start.units = [(unit.id.clone(), unit)].into();
    start
}

fn loose_lids(document: &Document) -> (u32, u32) {
    let reports = unit_report(document);
    let [report] = &reports[..] else { panic!("{reports:?}") };
    let lid = report.members.iter().find(|member| member.object.0 == "lid").expect("lid");
    assert!(report.members.iter().all(|member| member.missing == 0));
    (report.count, lid.loose)
}

#[test]
fn loose_pieces_need_a_yes_stay_apart_and_complete_units_later() {
    let folder = Folder::new();
    let path = folder.files().join("set.3mf");
    write_ours(&start(), &path);
    let app = App::new(&folder, Outside { slicing: std::sync::Arc::new(TenEach), ..Outside::default() }, quick());
    let mut claude = Client::new(&folder, true);
    let opened = claude.ok("open_document", json!({"path": "set"}));
    let filled = claude.ok("fill_plate", json!({}));
    let units = u32::try_from(filled["count"].as_u64().expect("count")).expect("small");
    let offer = filled["loose_that_fit"]["p1"].as_object().expect("an offer").clone();
    assert_eq!(offer.len(), 1, "{filled} {opened}");
    let (lid, most) = offer.iter().next().expect("lid");
    assert!(most.as_u64().is_some_and(|most| most >= 2), "{filled}");
    assert_eq!(loose_lids(&app.document()), (units, 0));

    let refused = claude.refused(&filled["rev"], json!([{"op": "loose", "add": {lid: 2}}]));
    assert_eq!(refused["error"], "needs_yes");
    let many = json!([{"op": "loose", "add": {lid: most.as_u64().expect("most") + 1}, "person_said_yes": true}]);
    assert_eq!(claude.refused(&filled["rev"], many)["error"], "does_not_fit");
    let added = claude.edit(&filled["rev"], json!([{"op": "loose", "add": {lid: 2}, "person_said_yes": true}]));
    assert_eq!(added.get("new_problems"), None, "{added}");
    let now = app.document();
    assert_eq!(loose_lids(&now), (units, 2));
    let shown = claude.ok("inspect", json!({}));
    assert_eq!((&shown["units"][0]["count"], &shown["units"][0]["pieces"][1]["loose"]), (&json!(units), &json!(2)));

    let priced = claude.edit(&added["rev"], json!([{"op": "price", "material": "PLA", "per_kg": 100}]));
    claude.ok("slice", json!({}));
    let cost = claude.ok("inspect", json!({"what": ["cost"]}))["cost"]["units"][0].clone();
    assert_eq!((&cost["units_made"], &cost["grams_each"], &cost["cost_each"]), (&json!(units), &json!(20.0), &json!(2.0)), "{cost} {priced}");
    assert_eq!((&cost["loose"][0]["count"], &cost["loose"][0]["grams"], &cost["loose"][0]["cost"]), (&json!(2), &json!(20.0), &json!(2.0)));

    let kept = folder.files().join("kept.3mf");
    write_ours(&now, &kept);
    let mut editor: Editor = open_project(&kept).expect("opens").editor;
    assert_eq!(loose_lids(editor.document()), (units, 2));
    assert!(!editor.problems().iter().any(|problem| matches!(problem, Problem::IncompleteUnits { .. })));

    let body = |document: &Document| document.plates[0].placements.iter().find(|own| own.object.0 == "keychain").expect("body").clone();
    let copy = body(editor.document());
    let add = Command::CopyPiece { name: None, piece: copy.id.into(), transforms: vec![copy.transform] };
    editor.run(Batch::new(Origin::Person, "x", vec![add])).expect("added");
    assert_eq!(loose_lids(editor.document()), (units + 1, 1));
    editor.undo(Origin::Person).expect("undone");
    assert_eq!(loose_lids(editor.document()), (units, 2));
    let plate = editor.document().plates[0].id.clone();
    let twice = Command::DuplicatePlate { name: None, plate: plate.into(), at: None, label: "again".into(), with_pieces: true };
    editor.run(Batch::new(Origin::Person, "x", vec![twice])).expect("copied");
    assert_eq!(loose_lids(editor.document()), (units * 2, 4));
    let fewer = Command::SetUnitCount { name: None, unit: UnitId("set".into()).into(), count: NonZeroU32::new(units * 2 - 1).expect("some"), positions: Vec::new() };
    if units > 1 {
        editor.run(Batch::new(Origin::Person, "x", vec![fewer])).expect("fewer");
        assert_eq!(loose_lids(editor.document()), (units * 2 - 1, 4));
    }

    claude.ok("history", json!({"do": "undo"}));
    assert_eq!(loose_lids(&app.document()), (units, 0));
}

#[test]
fn equal_pieces_of_other_apps_become_linked_copies_and_saving_keeps_them() {
    let mut start = document(1, block([30.0, 20.0, 3.0]));
    let placed = start.plates[0].placements.iter().find(|own| own.object.0 == "keychain").expect("piece").clone();
    let object = start.objects[&placed.object].clone();
    for (number, turn) in [(1, false), (2, true)] {
        let id = ObjectId(format!("again-{number}"));
        let mut transform = placed.transform.clone();
        transform.0[9] += 40.0 * f64::from(number);
        if turn {
            (transform.0[0], transform.0[1], transform.0[3], transform.0[4]) = (0.0, 1.0, -1.0, 0.0);
        }
        start.objects.insert(id.clone(), slicer_model::Object { id: id.clone(), name: format!("other {number}"), ..object.clone() });
        start.plates[0].placements.push(slicer_model::Placement { id: slicer_model::PlacementId(format!("p{number}")), object: id, transform, ..placed.clone() });
    }
    let wider = ObjectId("wider".into());
    let mut transform = placed.transform.clone();
    (transform.0[0], transform.0[10]) = (1.5, transform.0[10] + 60.0);
    start.objects.insert(wider.clone(), slicer_model::Object { id: wider.clone(), ..object });
    start.plates[0].placements.push(slicer_model::Placement { id: slicer_model::PlacementId("p3".into()), object: wider, transform, ..placed });
    start.units.clear();
    let folder = Folder::new();
    let path = folder.files().join("theirs.3mf");
    write(&start, &path);
    let copies = |document: &Document| {
        let mut counts: Vec<usize> = document.objects.keys().map(|id| document.plates.iter().flat_map(|plate| &plate.placements).filter(|own| own.object == *id).count()).collect();
        counts.sort_unstable();
        counts
    };
    let opened = open_project(&path).expect("opens");
    assert_eq!((opened.linked, copies(opened.editor.document())), (2, vec![1, 1, 3]));
    let again = folder.files().join("again.3mf");
    write(opened.editor.document(), &again);
    let reopened = open_project(&again).expect("opens");
    assert_eq!((reopened.linked, copies(reopened.editor.document())), (0, vec![1, 1, 3]));
}
