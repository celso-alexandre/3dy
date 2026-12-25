mod common;

use std::collections::BTreeSet;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

use common::*;
use serde_json::{Value, json};
use slicer_editor::{Batch, Command, Editor, Item, Origin};
use slicer_mcp::*;
use slicer_model::{Document, ObjectId, SlotIndex};

fn plate<'a>(answer: &'a Value, id: &str) -> &'a Value {
    let mut plates = answer["plates"].as_array().expect("plates").iter();
    plates.find(|plate| plate["id"] == id).unwrap_or_else(|| panic!("{answer}"))
}

fn codes(problems: &Value) -> Vec<&str> {
    problems.as_array().into_iter().flatten().filter_map(|problem| problem["problem"].as_str()).collect()
}

fn object_named(document: &Document, start: &str) -> ObjectId {
    document.objects.values().find(|object| object.name.starts_with(start)).expect("piece").id.clone()
}

#[test]
fn three_plates_in_team_colors() {
    let (_folder, app, mut claude) = prepared(2);
    let opened = claude.ok("open_document", json!({"path": "keychain"}));
    assert_eq!(plate(&opened, "p1")["pieces"]["o1"]["size_mm"], json!([60.0, 40.0, 3.0]));
    let colors = |first: &str| json!([{"hex": first, "name": "team"}, {"hex": "#FFFFFF"}]);
    let operations = json!([
        {"op": "plate", "plate": "p1", "label": "Blue", "colors": colors("#1E4FA3")},
        {"op": "duplicate_plate", "plate": "p1", "as": "green", "label": "Green"},
        {"op": "plate", "plate": "green", "colors": colors("#0A7A2F")},
        {"op": "duplicate_plate", "plate": "p1", "as": "black", "label": "Black"},
        {"op": "plate", "plate": "black", "colors": colors("#111111")},
    ]);
    let answer = claude.edit(&opened["rev"], operations);
    assert_eq!(answer["new"], json!({"green": "p2", "black": "p3"}));
    assert_eq!(answer.get("new_problems"), None, "{answer}");
    assert_eq!(plate(&answer, "p3")["colors"][0], "1 #111111 PLA team");
    let document = app.document();
    assert_eq!((document.plates.len(), document.objects.len()), (3, 2));
    let looks: Vec<_> = document.plates.iter().map(|plate| plate.settings.palette[0].color).collect();
    assert!(looks[0] != looks[1] && looks[1] != looks[2]);
    let purge = document.plates.iter().flat_map(|plate| plate.settings.purge.volumes.iter().flatten());
    assert!(purge.into_iter().all(|cell| !cell.is_empty()));
    let undone = claude.ok("history", json!({"do": "undo"}));
    assert_eq!(undone["removed"], json!(["p2", "p3"]));
    assert_eq!(app.document().plates.len(), 1);
}

#[test]
fn smaller_and_as_many_as_fit() {
    let (folder, app, mut claude) = prepared(2);
    let found = claude.ok("find_files", json!({"query": "KEYch"}));
    assert_eq!(found["files"][0]["path"], json!(folder.files().join("keychain.3mf").to_string_lossy()));
    let opened = claude.ok("open_document", json!({"path": "keychain.3mf", "machine": "kobra_x"}));
    assert_eq!(plate(&opened, "p1")["machine"], "kobra_x");
    let size = json!({"axis": "longest", "mm": 30});
    let operations = json!([{"op": "remove", "pieces": ["o2"]}, {"op": "shape", "of": ["o1"], "size_mm": size}]);
    let smaller = claude.edit(&opened["rev"], operations);
    assert_eq!(plate(&smaller, "p1")["pieces"]["o1"]["size_mm"], json!([30.0, 20.0, 1.5]));
    let plan = claude.ok("fill_plate", json!({"dry_run": true}));
    let count = plan["count"].as_u64().expect("count");
    assert!(count >= 60, "{plan}");
    assert_eq!(app.document().plates[0].placements.len(), 1);
    let filled = claude.edit(&smaller["rev"], json!([{"op": "apply_draft", "draft": plan["draft"]}]));
    assert_eq!((&filled["units"][0]["count"], &filled["units"][0]["stays_full"]), (&json!(count), &json!(true)));
    assert_eq!(filled.get("new_problems"), None, "{filled}");
    let full = claude.refused(&filled["rev"], json!([{"op": "unit", "of": ["o1"], "count": 900}]));
    assert_eq!(full["error"], "does_not_fit");
    assert_eq!(claude.error("fill_plate", json!({"grams_each": 13}))["error"], "not_available");
}

#[test]
fn painting_says_what_it_can_do_today() {
    let (_folder, app, mut claude) = prepared(2);
    let opened = claude.ok("open_document", json!({"path": "keychain"}));
    let stroke = |on: Value, action: &str| {
        let strokes = json!([{"on": on, "do": action, "color": 1}]);
        json!({"label": "paint", "base_rev": opened["rev"], "piece": "o1", "strokes": strokes})
    };
    let refused = claude.error("paint", stroke(json!({"spots": [1], "view": "v1"}), "blend_in"));
    assert_eq!((&refused["error"], &refused["feature"]), (&json!("not_available"), &json!("pictures")));
    assert_eq!(claude.error("view", json!({"of": "o1"}))["error"], "not_available");
    let painted = |document: &Document| {
        let object = &document.objects[&object_named(document, "keychain")];
        object.parts[0].paint.color.painted().map(|(_, text)| text.to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(painted(&app.document()), ["8", "8"]);
    claude.ok("paint", stroke(json!({"color": 2}), "color"));
    assert_eq!(painted(&app.document()), ["4", "4"]);
}

#[test]
fn seven_colors_on_the_four_color_machine() {
    let (_folder, app, mut claude) = prepared(7);
    let opened = claude.ok("open_document", json!({"path": "keychain", "machine": "kobra_x"}));
    let refused = &opened["machine_refused"];
    assert_eq!(refused["error"], "too_many_colors");
    assert_eq!(refused["fix"]["machines_that_fit"], json!(["kobra_x7"]));
    let suggested = refused["fix"]["merge_colors"].clone();
    assert_eq!(suggested.as_object().map(serde_json::Map::len), Some(3));
    let operations = json!([
        {"op": "duplicate_plate", "plate": "p1", "as": "four", "label": "Four colors"},
        {"op": "merge_colors", "plate": "four", "into": suggested},
        {"op": "plate", "plate": "four", "machine": "kobra_x"},
    ]);
    let draft =
        claude.ok("edit", json!({"label": "Four", "base_rev": opened["rev"], "dry_run": true, "ops": operations}));
    assert_eq!(app.document().plates.len(), 1);
    assert_eq!(claude.error("slice", json!({"targets": ["p1", draft["draft"]]}))["error"], "not_available");
    let applied = claude.edit(&opened["rev"], json!([{"op": "apply_draft", "draft": draft["draft"]}]));
    assert_eq!(applied["new"]["four"], draft["new"]["four"]);
    let document = app.document();
    let used = |plate: usize| {
        let slots = document.plates[plate].placements.iter().flat_map(|placement| placement.color_map.values());
        slots.collect::<BTreeSet<_>>().len()
    };
    assert_eq!((used(0), used(1)), (7, 4));
}

fn rename_as_person(app: &App, label: &'static str, name: &'static str) {
    app.with(move |workspace| {
        let id = workspace.active().expect("tab").id.clone();
        let editor = &mut workspace.tab_mut(&id).expect("tab").editor;
        let object = object_named(editor.document(), "lid");
        let command = Command::RenameObject { object: object.into(), name: name.into() };
        editor.run(Batch::new(Origin::Person, label, vec![command])).expect("the person renames");
    });
}

#[test]
fn both_edit_and_then_undo() {
    let (_folder, app, mut claude) = prepared(2);
    let opened = claude.ok("open_document", json!({"path": "keychain"}));
    rename_as_person(&app, "Rename", "lid two");
    let stale = claude.refused(&opened["rev"], json!([{"op": "rename", "piece": "o2", "name": "cover"}]));
    assert_eq!((&stale["error"], &stale["changed"][0]["by"]), (&json!("stale"), &json!("person")));
    let changes = claude.ok("inspect", json!({"since_rev": opened["rev"]}));
    let change = &changes["changes"][0];
    assert_eq!((&change["item"], &change["change"]), (&json!("o2"), &json!("Rename")));
    let set = json!({"enable_support": true, "support_type": "tree(auto)"});
    let operations = json!([{"op": "arrange", "plate": "p1"}, {"op": "settings", "on": ["p1"], "set": set}]);
    let edited = claude.edit(&changes["rev"], operations);
    assert!(!app.document().plates[0].settings.process.changes.is_empty());
    claude.ok("history", json!({"do": "undo"}));
    assert!(app.document().plates[0].settings.process.changes.is_empty());
    let again = claude.refused(&edited["rev"], json!([{"op": "arrange", "plate": "p1"}]));
    assert_eq!(again["error"], "stale");
    let labelled = claude.edit(&edited["rev"], json!([{"op": "plate", "plate": "p1", "label": "Mine"}]));
    rename_as_person(&app, "Rename again", "lid three");
    let refused = claude.error("history", json!({"do": "undo"}));
    assert_eq!((&refused["error"], &refused["since"][0]["change"]), (&json!("changed_since"), &json!("Rename again")));
    let to = refused["fix"]["restore"]["to_rev"].clone();
    assert!(to.as_u64() < labelled["rev"].as_u64());
    claude.ok("history", json!({"do": "restore", "to_rev": to}));
    assert_eq!(app.document().plates[0].label, "Keychains");
}

fn find_process(words: [&str; 2]) -> Option<i32> {
    let processes = std::fs::read_dir("/proc").expect("proc").flatten();
    let mut ids = processes.filter_map(|entry| entry.file_name().to_str()?.parse::<i32>().ok());
    ids.find(|id| {
        let line = std::fs::read(format!("/proc/{id}/cmdline")).unwrap_or_default();
        let line = String::from_utf8_lossy(&line);
        words.iter().all(|word| line.contains(word))
    })
}

#[test]
fn the_app_starts_by_itself_and_the_original_is_safe() {
    let folder = Folder::new();
    let original = folder.files().join("stand.3mf");
    write(&document(1, block([60.0, 40.0, 3.0])), &original);
    let script = folder.0.join("app.sh");
    let (runtime, files, prices) = (folder.runtime(), folder.files(), folder.prices());
    let [runtime, files, prices] = [&runtime, &files, &prices].map(|path| path.to_str().expect("path"));
    let line = format!("#!/bin/sh\nexec {PROGRAM} serve --runtime {runtime} --allow {files} --prices {prices}\n");
    std::fs::write(&script, line).expect("script");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).expect("script");
    let mut claude = Client::with(
        &["mcp".as_ref(), "--runtime".as_ref(), runtime.as_ref(), "--app".as_ref(), script.as_os_str()],
        false,
    );
    let before = std::fs::read(&original).expect("file");
    let opened = claude.ok("open_document", json!({"path": "stand", "machine": "a1_mini"}));
    let expected: &[&str] = if printer_catalog().is_ok() { &[] } else { &["printer_mismatch"] };
    assert_eq!(codes(&opened["problems"]), expected);
    let found = claude.ok("inspect", json!({"what": ["settings"], "query": "brim width"}));
    assert_eq!(found["settings"][0]["settings"][0]["key"], "brim_width");
    let operations = json!([
        {"op": "settings", "on": ["p1"], "set": {"brim_type": "outer_only", "brim_width": 8}},
        {"op": "unit", "of": ["o1", "o2"], "count": 3},
    ]);
    let edited = claude.edit(&opened["rev"], operations);
    assert_eq!(edited["units"][0]["count"], 3);
    let refused = claude.error("save_document", json!({"path": "stand.3mf"}));
    assert_eq!((&refused["error"], &refused["fix"]["save_as"]), (&json!("file_exists"), &json!("stand_editado.3mf")));
    assert_eq!(claude.error("save_document", json!({"path": "stand.3mf", "replace": true}))["error"], "needs_yes");
    let saved = claude.ok("save_document", json!({}));
    assert_eq!(saved["saved"], json!(folder.files().join("stand_editado.3mf").to_string_lossy()));
    claude.edit(&edited["rev"], json!([{"op": "plate", "plate": "p1", "label": "Stands"}]));
    assert_eq!(claude.ok("save_document", json!({}))["saved"], saved["saved"]);
    assert_eq!(std::fs::read(&original).expect("file"), before);
    assert_eq!(claude.error("print", json!({"plate": "p1"}))["error"], "not_available");
    claude.close();
    let mut second = Client::new(&folder, true);
    let still = second.ok("inspect", json!({}));
    assert_eq!((&plate(&still, "p1")["label"], &still["unsaved"]), (&json!("Stands"), &json!(false)));
    let app = find_process(["serve", runtime]).expect("the app outlives the chat");
    assert!(std::process::Command::new("kill").arg(app.to_string()).status().expect("kill").success());
}

struct Weights;

impl Slicing for Weights {
    fn slice(&self, request: &SliceRequest, _: &Control) -> Result<SliceResult, Refusal> {
        let plate = request.document.plates.iter().find(|plate| plate.id == request.plate).expect("plate");
        let grams: Vec<(ObjectId, f64)> =
            plate.placements.iter().map(|placement| (placement.object.clone(), 10.0)).collect();
        let filaments = vec![FilamentUse { slot: SlotIndex(0), grams: grams.len() as f64 * 10.0, wasted_grams: 1.0 }];
        let first_color = Some(SlotIndex(0));
        Ok(SliceResult {
            details: Default::default(),
            seconds: 3600,
            filaments,
            object_grams: grams, object_rolls: Vec::new(), waste_causes: Vec::new(),
            first_color,
            safe_to_print: true,
            warnings: Vec::new(),
        })
    }

    fn export(&self, _: &SliceRequest, _: &std::path::Path, _: &Control) -> Result<(), Refusal> {
        Err(Refusal::NotAvailable(Feature::Slicing))
    }
}

#[test]
fn six_with_the_lid_in_two_calls_and_what_one_costs() {
    let folder = Folder::new();
    write(&document(1, block([40.0, 30.0, 3.0])), &folder.files().join("box.3mf"));
    let app = App::new(&folder, Outside { slicing: Arc::new(Weights), ..Outside::default() }, quick());
    let mut claude = Client::new(&folder, true);
    claude.ok("open_document", json!({"path": "box", "machine": "a1_mini"}));
    app.with(|workspace| {
        let id = workspace.active().expect("tab").id.clone();
        let tab = workspace.tab_mut(&id).expect("tab");
        tab.selected = vec![Item::Object(object_named(tab.editor.document(), "keychain"))];
    });
    let seen = claude.ok("inspect", json!({}));
    assert_eq!(seen["selected"], json!(["o1"]));
    let made = claude.edit(&seen["rev"], json!([{"op": "unit", "of": ["o1", "o2"], "count": 6}]));
    let pieces = json!([{"id": "o1", "name": "keychain"}, {"id": "o2", "name": "lid"}]);
    assert_eq!(made["units"], json!([{"id": "u1", "count": 6, "pieces": pieces}]));
    assert_eq!(made.get("new_problems"), None);
    let sliced = claude.ok("slice", json!({}));
    let slice = &sliced["slices"][0];
    assert_eq!((&slice["without_price"][0]["material"], slice.get("plate_cost")), (&json!("PLA"), None));
    assert_eq!(sliced["units"][0]["no_cost_each_because"], "a filament has no price");
    let priced = claude.edit(&made["rev"], json!([{"op": "price", "material": "PLA", "per_kg": 100}]));
    assert_eq!((&priced["rev"], &priced["prices"][0]["now"]), (&made["rev"], &json!(100.0)));
    let cost = claude.ok("inspect", json!({"what": ["cost"]}));
    assert_eq!(cost["cost"]["whole_file"], json!({"minutes": 60, "grams": 120.0, "cost": 12.0, "purge_cost": 0.1}));
    assert_eq!(cost["cost"]["units"][0], json!({"unit": "u1", "pieces": ["keychain", "lid"], "cost_each": 2.0, "grams_each": 20.0, "grams_each_without_purge": 19.8, "purge_cost_each": 0.02, "purge_cost_fixed": 0.1, "units_made": 6}));
    claude.edit(&made["rev"], json!([{"op": "price", "plate": "p1", "color": 1, "per_kg": 200.5}]));
    let own = claude.ok("inspect", json!({"what": ["cost", "prices"]}));
    assert_eq!(own["cost"]["whole_file"]["cost"], json!(24.06));
    assert_eq!(own["prices"]["own_price"][0]["per_kg"], json!(200.5));
    claude.edit(&made["rev"], json!([{"op": "duplicate_plate", "plate": "p1", "label": "Second"}]));
    let partial = claude.ok("inspect", json!({"what": ["cost"]}));
    assert_eq!((&partial["cost"]["not_sliced"], partial["cost"].get("whole_file")), (&json!(["p2"]), None));
    assert!(partial["cost"]["units"][0]["no_cost_each_because"].as_str().is_some_and(|text| text.contains("p2 are not sliced") && text.contains("not the price of a unit")));
}

#[test]
fn units_with_several_of_one_piece_and_separate_copies() {
    let (_folder, app, mut claude) = prepared(1);
    let opened = claude.ok("open_document", json!({"path": "keychain", "machine": "kobra_x7"}));
    let operations = json!([
        {"op": "shape", "of": ["o2"], "size_mm": {"axis": "x", "mm": 15}},
        {"op": "unit", "of": ["o1", "o2"], "each": {"o2": 4}, "count": 3},
    ]);
    let made = claude.edit(&opened["rev"], operations);
    let pieces = &plate(&made, "p1")["pieces"];
    assert_eq!((&pieces["o1"]["copies"], &pieces["o2"]["copies"]), (&json!(3), &json!(12)));
    let fewer = claude.edit(&made["rev"], json!([{"op": "unit", "of": ["u1"], "count": 2}]));
    assert_eq!(plate(&fewer, "p1")["pieces"]["o2"]["copies"], 8);
    let operations = json!([
        {"op": "separate", "pieces": ["o1"], "amount": 1, "as": "special"},
        {"op": "shape", "of": ["special"], "scale": [1, 1, 3]},
    ]);
    let apart = claude.edit(&fewer["rev"], operations);
    let special = apart["new"]["special"].as_str().expect("a name");
    assert_eq!(plate(&apart, "p1")["pieces"][special]["size_mm"], json!([60.0, 40.0, 9.0]));
    assert_eq!(plate(&apart, "p1")["pieces"]["o1"]["size_mm"], json!([60.0, 40.0, 3.0]));
    let left = claude.edit(&apart["rev"], json!([{"op": "leave_unit", "piece": "o2"}]));
    assert_eq!(left["units"].as_array().map(Vec::len), Some(3), "{left}");
    let document = app.document();
    assert_eq!(Editor::new(document.clone()).document().units, document.units);
}

#[test]
fn any_setting_can_be_found_changed_and_put_back() {
    let (_folder, app, mut claude) = prepared(2);
    let opened = claude.ok("open_document", json!({"path": "keychain"}));
    let two = claude.edit(&opened["rev"], json!([{"op": "duplicate_plate", "plate": "p1", "as": "b", "label": "B"}]));
    let set = json!({
        "wall_loops": 4, "sparse_infill_density": 25, "outer_wall_speed": 120, "nozzle_temperature": 215,
        "flush_into_infill": true, "curr_bed_type": "Cool Plate",
    });
    let changed = claude.edit(&two["rev"], json!([{"op": "settings", "on": ["p2"], "set": set, "color": 2}]));
    let document = app.document();
    let [first, second] = &document.plates[..] else { panic!("two plates") };
    assert!(first.settings.process.changes.is_empty() && !first.settings.purge.into_infill);
    let value = |key: &str| serde_json::to_value(&second.settings.process.changes[key]).expect("JSON");
    assert_eq!((value("wall_loops"), value("sparse_infill_density")), (json!("4"), json!("25%")));
    assert_eq!(value("outer_wall_speed"), json!(["120"]));
    assert!(second.settings.palette[0].filament.changes.is_empty());
    assert_eq!(second.settings.palette[1].filament.changes.len(), 1);
    assert_eq!((second.settings.plate_type.as_str(), second.settings.purge.into_infill), ("Cool Plate", true));
    let listed = claude.ok("inspect", json!({"what": ["settings"], "plate": "p2"}));
    assert_eq!(listed["settings"][0]["changes"], 4);
    let found = claude.ok("inspect", json!({"what": ["settings"], "plate": "p2", "query": "wall_loops"}));
    let wall = &found["settings"][0]["settings"][0];
    assert_eq!((&wall["value"], &wall["normal"], &wall["changed"]), (&json!("4"), &json!("2"), &json!(true)));
    let on = |plate: &str, set: Value| json!([{"op": "settings", "on": [plate], "set": set}]);
    let refused = claude.refused(&changed["rev"], on("p2", json!({"wall_loops": -1})));
    assert_eq!(refused["allowed"], json!({"min": 0.0, "max": 1000.0}));
    assert_eq!(claude.refused(&changed["rev"], on("p2", json!({"brim_type": "round"})))["error"], "bad_value");
    let unknown = claude.refused(&changed["rev"], on("p2", json!({"wall_loop": 3})));
    assert!(unknown["fix"]["closest"].as_array().is_some_and(|keys| keys.contains(&json!("wall_loops"))), "{unknown}");
    let operations = json!([
        {"op": "settings", "on": ["o1"], "set": {"wall_loops": 6}},
        {"op": "settings", "on": ["all"], "reset": ["wall_loops"]},
    ]);
    let piece = claude.edit(&changed["rev"], operations);
    assert!(!app.document().plates[1].settings.process.changes.contains_key("wall_loops"));
    let exceptions = claude.ok("inspect", json!({"what": ["settings"], "piece": "o1"}));
    assert_eq!(exceptions["settings"][0]["exceptions"][0]["value"], "6");
    assert_eq!(claude.refused(&piece["rev"], on("o1", json!({"nozzle_temperature": 200})))["error"], "plate_only");
}

#[test]
fn parts_places_and_imports() {
    let (folder, app, mut claude) = prepared(2);
    write(&document(3, block([20.0, 20.0, 5.0])), &folder.files().join("other.3mf"));
    let opened = claude.ok("open_document", json!({"path": "keychain", "machine": "kobra_x7"}));
    let operations = json!([
        {"op": "add_part", "piece": "o1", "kind": "negative", "shape": "cylinder", "size_mm": [5, 5, 10], "at_mm": [20, 0, -1], "as": "hole"},
        {"op": "add_part", "piece": "o1", "kind": "solid", "shape": "box", "size_mm": [10, 10, 8], "color": 2},
        {"op": "place", "pieces": ["o1"], "to_mm": [130, 130], "turn_deg": 90},
    ]);
    let edited = claude.edit(&opened["rev"], operations);
    let details = claude.ok("inspect", json!({"what": ["pieces"]}));
    let body =
        details["piece_details"].as_array().expect("pieces").iter().find(|piece| piece["id"] == "o1").expect("o1");
    assert_eq!(
        (&body["size_mm"], &body["copies"][0]["center_mm"]),
        (&json!([40.0, 60.0, 8.0]), &json!([130.0, 130.0]))
    );
    assert_eq!(body["parts"].as_array().map(Vec::len), Some(3));
    let hole = edited["new"]["hole"].clone();
    let operations =
        json!([{"op": "import", "path": "other", "plate": "p1", "as": "extra"}, {"op": "remove_part", "part": hole}]);
    let imported = claude.edit(&edited["rev"], operations);
    assert_eq!(imported.get("new_problems"), None, "{imported}");
    assert_eq!(app.document().objects.len(), 4);
    let gone = claude.refused(&imported["rev"], json!([{"op": "rename", "piece": hole, "name": "x"}]));
    assert_eq!(gone["error"], "not_found");
    let outside = claude.edit(&imported["rev"], json!([{"op": "place", "pieces": ["o2"], "move_mm": [500, 0]}]));
    assert_eq!(codes(&outside["new_problems"]), ["outside_bed"]);
    for path in ["/etc/passwd", "../../secret.3mf", folder.prices().to_str().expect("path")] {
        let refused = claude.error("open_document", json!({"path": path}));
        assert!(["outside_folder", "not_found"].contains(&refused["error"].as_str().expect("code")), "{refused}");
    }
    assert_eq!(claude.error("save_document", json!({"path": "/tmp/stolen.3mf"}))["error"], "outside_folder");
}

#[test]
fn replacing_a_file_asks_the_person() {
    let folder = Folder::new();
    let path = folder.files().join("keychain.3mf");
    write(&document(1, block([60.0, 40.0, 3.0])), &path);
    let _app = App::new(&folder, Outside::default(), quick());
    let mut claude = Client::new(&folder, true);
    let opened = claude.ok("open_document", json!({"path": "keychain"}));
    claude.edit(&opened["rev"], json!([{"op": "plate", "plate": "p1", "label": "New"}]));
    let before = std::fs::read(&path).expect("file");
    assert_eq!(opened["problems"][0]["problem"], "no_machine_chosen");
    let replace = json!({"replace": true});
    assert_eq!(claude.error("save_document", replace.clone())["error"], "needs_yes");
    assert_eq!(std::fs::read(&path).expect("file"), before);
    claude.ok("save_document", json!({"replace": true, "person_said_yes": true}));
    assert_ne!(std::fs::read(&path).expect("file"), before);
    assert_eq!(claude.ok("inspect", json!({}))["unsaved"], false);
}

#[test]
fn answers_stay_small() {
    let (_folder, _app, mut claude) = prepared(4);
    let most = |name: &str, claude: &Client, bytes: usize| {
        println!("{name}: {} bytes, about {} tokens", claude.last_size, claude.last_size.div_ceil(3));
        assert!(claude.last_size <= bytes, "{name} has {} bytes", claude.last_size);
    };
    let opened = claude.ok("open_document", json!({"path": "keychain", "machine": "kobra_x"}));
    most("open one plate", &claude, 900);
    let made = claude.edit(&opened["rev"], json!([{"op": "unit", "of": ["o1", "o2"], "count": 12}]));
    most("twelve with the lid", &claude, 600);
    let copy = |label: &str| json!({"op": "duplicate_plate", "plate": "p1", "label": label});
    claude.edit(&made["rev"], json!([copy("Two"), copy("Three")]));
    most("two more plates", &claude, 1200);
    claude.ok("inspect", json!({}));
    most("summary of three plates", &claude, 1500);
    claude.ok("inspect", json!({"what": ["settings"], "query": "brim width"}));
    most("one setting", &claude, 1800);
    claude.refused(&made["rev"], json!([{"op": "unit", "of": ["o9"], "count": 2}]));
    most("an error", &claude, 400);
}

#[test]
fn units_move_pieces_closer_when_they_are_in_the_way() {
    let folder = Folder::new();
    let mut spread = document(1, block([44.0, 45.0, 7.0]));
    let lid = object_named(&spread, "lid");
    spread.objects.get_mut(&lid).expect("lid").parts[0].mesh = block([44.0, 44.0, 16.0]);
    spread.plates[0].label = String::new();
    write(&spread, &folder.files().join("box.3mf"));
    let app = App::new(&folder, Outside::default(), quick());
    let mut claude = Client::new(&folder, true);
    let opened = claude.ok("open_document", json!({"path": "box", "machine": "Kobra X"}));
    assert_eq!(plate(&opened, "p1")["machine"], "kobra_x");
    let made = claude.edit(&opened["rev"], json!([{"op": "unit", "of": ["o1", "o2"], "count": 12}]));
    assert_eq!((&made["units"][0]["count"], made.get("new_problems")), (&json!(12), None), "{made}");
    assert_eq!(app.document().plates[0].placements.len(), 24);
    let before = app.document();
    let refused = claude.refused(&made["rev"], json!([{"op": "unit", "of": ["u1"], "count": 20}]));
    assert_eq!(refused["error"], "does_not_fit");
    assert!(refused["message"].as_str().is_some_and(|text| text.contains(" 1.")), "{refused}");
    assert_eq!(app.document(), before);
}

#[test]
fn tools_that_do_not_work_yet_are_not_offered() {
    let names = |claude: &mut Client| {
        let id = claude.send("tools/list", json!({}));
        let tools = claude.wait(id)["result"]["tools"].as_array().expect("tools").clone();
        tools.iter().map(|tool| tool["name"].as_str().expect("name").to_owned()).collect::<Vec<_>>()
    };
    let folder = Folder::new();
    let mut alone = Client::new(&folder, false);
    assert_eq!(names(&mut alone).len(), 14);
    let _app = App::new(&folder, Outside { slicing: Arc::new(Weights), ..Outside::default() }, quick());
    let mut claude = Client::new(&folder, true);
    let offered = names(&mut claude);
    assert!(offered.contains(&"slice".to_owned()) && !offered.contains(&"view".to_owned()));
    assert_eq!(names(&mut alone).len(), offered.len());
}

#[test]
fn the_purge_tower_leaves_the_middle_only_when_needed() {
    let folder = Folder::new();
    let mut spread = document(2, block([44.0, 45.0, 7.0]));
    let settings =
        [("enable_prime_tower", "1"), ("prime_tower_width", "35"), ("wipe_tower_x", "80"), ("wipe_tower_y", "80")];
    for (key, value) in settings {
        let value = slicer_model::SettingValue::One(value.into());
        spread.plates[0].settings.process.changes.insert(key.into(), value);
    }
    write_ours(&spread, &folder.files().join("tower.3mf"));
    let app = App::new(&folder, Outside::default(), quick());
    let mut claude = Client::new(&folder, true);
    let opened = claude.ok("open_document", json!({"path": "tower", "machine": "kobra_x"}));
    let removed = claude.edit(&opened["rev"], json!([{"op": "remove", "pieces": ["o2"]}]));
    let few = claude.edit(&removed["rev"], json!([{"op": "unit", "of": ["o1"], "count": 5}]));
    assert_eq!(few.get("also_did"), None, "{few}");
    let many = claude.edit(&few["rev"], json!([{"op": "unit", "of": ["o1"], "count": 24}]));
    assert_eq!(many["also_did"].as_array().map(Vec::len), Some(2), "{many}");
    let process = &app.document().plates[0].settings.process.changes;
    let slicer_model::SettingValue::One(left) = &process["wipe_tower_x"] else { panic!("{process:?}") };
    let left: f64 = left.parse().expect("a number");
    assert!((180.0..=225.0).contains(&left), "at the edge and on the plate: {left}");
}

#[test]
fn a_tower_without_a_place_is_a_problem_at_once_and_stops_the_slice() {
    let folder = Folder::new();
    let mut full = document(2, block([90.0, 60.0, 7.0]));
    let settings = [("enable_prime_tower", "1"), ("prime_tower_width", "35"), ("wipe_tower_x", "15"), ("wipe_tower_y", "205")];
    for (key, value) in settings {
        full.plates[0].settings.process.changes.insert(key.into(), slicer_model::SettingValue::One(value.into()));
    }
    write_ours(&full, &folder.files().join("full.3mf"));
    let app = App::new(&folder, Outside { slicing: Arc::new(Weights), ..Outside::default() }, quick());
    let mut claude = Client::new(&folder, true);
    let opened = claude.ok("open_document", json!({"path": "full", "machine": "kobra_x"}));
    assert!(!opened.to_string().contains("purge_tower_has_no_place"), "{opened}");
    let pieces = json!([{"op": "shape", "of": ["o1"], "scale": [2.7, 3.8, 1.0]}, {"op": "place", "pieces": ["o1"], "to_mm": [130, 130]}]);
    let grown = claude.edit(&opened["rev"], pieces);
    assert!(grown["new_problems"].to_string().contains("purge_tower_has_no_place"), "{grown}");
    let seen = claude.ok("inspect", json!({}));
    assert!(seen["problems"].to_string().contains("purge_tower_has_no_place"), "{seen}");
    let refused = claude.error("slice", json!({}));
    assert_eq!(refused["error"], "tower_without_place", "{refused}");
    assert_eq!(app.document().plates[0].placements.len(), 2);
}

#[test]
fn claude_and_the_window_change_a_printer_in_the_same_way() {
    let Ok(catalog) = printer_catalog() else { return };
    let folder = Folder::new();
    let mut foreign = document(4, block([60.0, 40.0, 3.0]));
    let changes = &mut foreign.plates[0].settings.process.changes;
    for (key, value) in [("wall_loops", "5"), ("layer_height", "0.16"), ("outer_wall_acceleration", "4321")] {
        changes.insert(key.into(), slicer_model::SettingValue::One(value.into()));
    }
    foreign.plates[0].placements[1].transform.0[9] = 240.0;
    let path = folder.files().join("foreign.3mf");
    write(&foreign, &path);
    let app = App::new(&folder, Outside::default(), quick());
    let mut claude = Client::new(&folder, true);
    let machines = catalog.targets.iter().map(|target| target.machine.id.0.clone()).chain(["kobra_x".to_owned()]);
    let mut is_first = true;
    for machine in machines.filter(|machine| machine != "a1_mini") {
        claude.ok("open_document", json!({"path": "foreign"}));
        let revision = claude.ok("inspect", json!({}))["rev"].clone();
        let chosen = slicer_model::MachineId(machine.clone());
        let by_window = app.with(move |workspace| {
            let tab = workspace.active().expect("tab").id.clone();
            let plate = workspace.active().expect("tab").editor.document().plates[0].id.clone();
            let change = workspace.printer_change(&tab, &plate, &chosen).expect("possible");
            let editor = &mut workspace.tab_mut(&tab).expect("tab").editor;
            let draft = editor.dry_run(&Batch::new(Origin::Person, "Printer", change.commands)).expect("accepted");
            draft.document
        });
        let changed = claude.edit(&revision, json!([{"op": "plate", "plate": "p1", "machine": machine}]));
        assert_eq!(app.document(), by_window, "{machine}");
        let told = &changed["printer_changes"][0];
        assert_eq!((&told["plate"], &told["kept_from_file"]["wall_loops"]), (&json!("p1"), &json!("5")), "{changed}");
        assert_eq!(told["moved_into_the_bed"], if std::mem::take(&mut is_first) { json!(true) } else { json!(null) });
        assert!(claude.last_size < 1500, "{changed}");
    }
    let revision = claude.ok("inspect", json!({}))["rev"].clone();
    let refused = claude.refused(&revision, json!([{"op": "plate", "plate": "p1", "machine": "A1 mini"}]));
    assert_eq!((&refused["error"], &refused["fix"]["machines_that_fit"]), (&json!("too_many_colors"), &json!(["kobra_x", "kobra_x7"])));
}

#[test]
fn no_text_sends_anyone_to_close_or_save_something() {
    let answers = include_str!("../text/pt-BR.toml").to_lowercase();
    let told: Vec<&str> = include_str!("../text/unwanted.toml").split('"').skip(1).step_by(2).collect();
    assert!(told.len() > 5);
    let found: Vec<&str> = answers.lines().filter(|line| told.iter().any(|word| line.contains(word))).collect();
    assert_eq!(found, Vec::<&str>::new());
    let shown = format!("{} {}", catalog(), instructions()).to_lowercase();
    for phrase in ["ask the person to close", "ask the person to save", "must be closed", "close the app", "close the slicer"] {
        assert!(!shown.contains(phrase), "{phrase}");
    }
    let tabs = catalog().as_array().expect("tools").iter().find(|tool| tool["name"] == "tabs").expect("tabs").to_string();
    assert!(shown.contains("never ask anyone to close, save or reopen the slicer") && tabs.contains("slicer window"));
}

fn count(answer: &Value) -> u64 {
    answer["units"][0]["count"].as_u64().unwrap_or_else(|| panic!("{answer}"))
}

#[test]
fn a_full_plate_stays_full_until_someone_chooses_a_number() {
    let (_folder, app, mut claude) = prepared(1);
    let opened = claude.ok("open_document", json!({"path": "keychain", "machine": "kobra_x"}));
    let together = claude.ok("fill_plate", json!({"dry_run": true}));
    assert!(count(&together) >= 10, "two different pieces are one unit: {together}");
    claude.edit(&opened["rev"], json!([{"op": "leave_unit", "piece": "o2"}]));
    let which = claude.error("fill_plate", json!({}));
    assert_eq!((&which["error"], which["units"].as_array().map(Vec::len)), (&json!("which_piece"), Some(2)));
    let filled = claude.ok("fill_plate", json!({"piece": "o1"}));
    let first = count(&filled);
    assert!(first >= 15, "{filled}");
    let shape = |factor: f64| json!([{"op": "shape", "of": ["o1"], "scale": [factor, factor, factor]}]);
    let steps = app.with(|workspace| workspace.active().expect("tab").editor.undo_steps().count());
    let smaller = claude.edit(&filled["rev"], shape(0.5));
    assert!(count(&smaller) > 2 * first, "{smaller}");
    assert_eq!(app.with(|workspace| workspace.active().expect("tab").editor.undo_steps().count()), steps + 1);
    let upright = claude.edit(&smaller["rev"], json!([{"op": "shape", "of": ["o1"], "tilt_deg": [90, 0]}]));
    assert!(count(&upright) > count(&smaller) && upright["units"][0]["stays_full"] == true, "{upright}");
    let smaller = claude.ok("history", json!({"do": "undo"}));
    let brim = json!([{"op": "settings", "on": ["p1"], "set": {"brim_type": "outer_only", "brim_width": 6}}]);
    let with_brim = claude.edit(&smaller["rev"], brim);
    assert!(count(&with_brim) < count(&smaller));
    let mini = claude.edit(&with_brim["rev"], json!([{"op": "plate", "plate": "p1", "machine": "a1_mini"}]));
    assert!(count(&mini) < count(&with_brim));
    let undone = claude.ok("history", json!({"do": "undo"}));
    assert_eq!(count(&undone), count(&with_brim));
    let chosen = claude.edit(&undone["rev"], json!([{"op": "unit", "of": ["o1"], "count": 3}]));
    assert_eq!((count(&chosen), &chosen["units"][0]["stays_full"]), (3, &json!(null)));
    let grown = claude.edit(&chosen["rev"], shape(1.1));
    assert!(grown.get("units").is_none() || count(&grown) == 3, "{grown}");
    let seven = claude.ok("fill_plate", json!({"piece": "o1", "units": 7}));
    assert_eq!((count(&seven), &seven["units"][0]["stays_full"]), (7, &json!(null)));
    assert_eq!(claude.error("fill_plate", json!({"piece": "o1", "units": 400}))["error"], "fewer_fit");
    assert_ne!(opened["rev"], seven["rev"]);
}

struct Volume;

impl Slicing for Volume {
    fn slice(&self, request: &SliceRequest, _: &Control) -> Result<SliceResult, Refusal> {
        let plate = request.document.plates.iter().find(|plate| plate.id == request.plate).expect("plate");
        let size = |placement: &slicer_model::Placement| {
            let mut measures = Measures::default();
            let size = measures.piece(&request.document.objects[&placement.object], placement).expect("bounds").size();
            size.iter().product::<f64>() / 1000.0
        };
        let grams: f64 = plate.placements.iter().map(size).sum::<f64>() + 5.0;
        let nearest = plate.placements.iter().enumerate().flat_map(|(index, first)| {
            let others = plate.placements[index + 1..].iter();
            others.map(move |second| (0..2).map(|axis| (first.transform.0[9 + axis] - second.transform.0[9 + axis]).abs()).fold(0.0, f64::max))
        });
        let nearest = nearest.fold(f64::INFINITY, f64::min);
        let widest = plate.placements.first().map_or(0.0, |placement| {
            let mut measures = Measures::default();
            let size = measures.piece(&request.document.objects[&placement.object], placement).expect("bounds").size();
            size[0].min(size[1])
        });
        Ok(SliceResult {
            details: Default::default(),
            seconds: 3600 + 600 * plate.placements.len() as u64,
            filaments: vec![FilamentUse { slot: SlotIndex(0), grams, wasted_grams: 5.0 }],
            object_grams: Vec::new(), object_rolls: Vec::new(), waste_causes: Vec::new(),
            first_color: None,
            safe_to_print: nearest > widest + 6.0,
            warnings: Vec::new(),
        })
    }

    fn export(&self, _: &SliceRequest, _: &std::path::Path, _: &Control) -> Result<(), Refusal> {
        Err(Refusal::NotAvailable(Feature::Slicing))
    }
}

#[test]
fn filling_by_grams_and_by_hours_uses_real_slices() {
    let folder = Folder::new();
    write(&document(1, block([40.0, 40.0, 40.0])), &folder.files().join("cube.3mf"));
    let app = App::new(&folder, Outside { slicing: Arc::new(Volume), ..Outside::default() }, quick());
    let mut claude = Client::new(&folder, true);
    let opened = claude.ok("open_document", json!({"path": "cube", "machine": "kobra_x"}));
    claude.edit(&opened["rev"], json!([{"op": "remove", "pieces": ["o2"]}]));
    let light = claude.ok("fill_plate", json!({"grams_each": 13}));
    let sliced = &light["sliced"];
    let grams = sliced["grams_each"].as_f64().expect("grams");
    assert!((11.9..=13.05).contains(&grams) && sliced["safe_to_print"] == true, "{light}");
    assert!(light["extra_gap_mm"].as_f64().expect("gap") >= 3.0 && light["units"][0]["stays_full"] == true, "{light}");
    let extra = app.document().units.values().find_map(|unit| unit.full).expect("full").extra_gap_tenths;
    assert!(extra >= 30);
    let known = claude.ok("inspect", json!({"what": ["cost"]}));
    assert_eq!(known["cost"].get("not_sliced"), None, "{known}");
    let short = claude.ok("fill_plate", json!({"max_hours": 3}));
    let hours = short["sliced"]["hours"].as_f64().expect("hours");
    assert!(hours <= 3.0 && count(&short) == 12, "{short}");
    assert_eq!(claude.error("fill_plate", json!({"max_hours": 0.5}))["error"], "too_long");
}

#[test]
fn slicing_finds_room_for_more_and_never_for_fewer() {
    let folder = Folder::new();
    write(&document(1, block([40.0, 40.0, 40.0])), &folder.files().join("cube.3mf"));
    let app = App::new(&folder, Outside { slicing: Arc::new(Touching(3.4)), ..Outside::default() }, quick());
    let mut claude = Client::new(&folder, true);
    let opened = claude.ok("open_document", json!({"path": "cube", "machine": "kobra_x"}));
    let alone = claude.edit(&opened["rev"], json!([{"op": "remove", "pieces": ["o2"]}]));
    let densest = claude.ok("fill_plate", json!({}));
    assert_eq!((count(&densest), &densest["spacing"]), (36, &json!("tight")), "{densest}");
    claude.ok("history", json!({"do": "undo"}));
    let roomy = claude.ok("fill_plate", json!({"gap_mm": 4}));
    assert_eq!((count(&roomy), &roomy["spacing"]), (25, &json!("roomy")), "{roomy}");
    let small = json!([{"op": "shape", "of": ["o1"], "scale": [0.55, 0.55, 0.55]}]);
    let small = claude.edit(&roomy["rev"], small);
    let tight = claude.ok("fill_plate", json!({"tighter": true}));
    assert!(count(&tight) > count(&small), "{tight}");
    assert_eq!((&tight["spacing"], &tight["extra_gap_mm"], &tight["sliced"]["safe_to_print"]), (&json!("tight"), &json!(1.5), &json!(true)));
    let kept = claude.ok("fill_plate", json!({"gap_mm": 4}));
    assert_eq!(kept["count"], json!(count(&tight)), "a denser plate that is already there is kept: {kept}");
    let denser = app.desk(|desk| {
        let unit = desk.workspace().active().expect("tab").editor.document().units.keys().next().expect("unit").clone();
        let plate = desk.workspace().active().expect("a tab").editor.document().plates[0].id.clone();
        desk.find_denser("d1", (&unit, &plate), false, Control::default());
        unit
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let found = loop {
        let events = app.with(Workspace::take_events);
        if let Some(found) = events.into_iter().find_map(|event| match event {
            WindowEvent::DenserFound { unit, count, .. } if unit == denser => Some(count),
            _ => None,
        }) {
            break found;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    assert_eq!(found, None, "nothing denser is safe");
    assert_ne!(alone["rev"], kept["rev"]);
}

struct Touching(f64);

impl Slicing for Touching {
    fn slice(&self, request: &SliceRequest, control: &Control) -> Result<SliceResult, Refusal> {
        let plate = request.document.plates.iter().find(|plate| plate.id == request.plate).expect("plate");
        let mut measures = Measures::default();
        let bounds: Vec<Bounds> = plate.placements.iter().map(|placement| measures.piece(&request.document.objects[&placement.object], placement).expect("bounds")).collect();
        let apart = |first: &Bounds, second: &Bounds| (0..2).map(|axis| (first.low[axis] - second.high[axis]).max(second.low[axis] - first.high[axis])).fold(f64::NEG_INFINITY, f64::max);
        let joined = bounds.iter().enumerate().any(|(index, first)| bounds[index + 1..].iter().any(|second| apart(first, second) < self.0));
        Ok(SliceResult { safe_to_print: !joined, ..Volume.slice(request, control)? })
    }

    fn export(&self, _: &SliceRequest, _: &std::path::Path, _: &Control) -> Result<(), Refusal> {
        Err(Refusal::NotAvailable(Feature::Slicing))
    }
}

struct Comparing;

impl slicer_mcp::Slicing for Comparing {
    fn slice(&self, _: &slicer_mcp::SliceRequest, _: &slicer_mcp::Control) -> Result<slicer_mcp::SliceResult, slicer_mcp::Refusal> {
        Err(slicer_mcp::Refusal::Cancelled)
    }

    fn export(&self, _: &slicer_mcp::SliceRequest, _: &std::path::Path, _: &slicer_mcp::Control) -> Result<(), slicer_mcp::Refusal> {
        Err(slicer_mcp::Refusal::Cancelled)
    }

    fn compare(&self, ours: &slicer_mcp::Sliced, theirs: &std::path::Path, _: &slicer_mcp::Control) -> Result<Vec<String>, slicer_mcp::Refusal> {
        let ours = match ours {
            slicer_mcp::Sliced::File(path) => path.file_name().expect("name").to_string_lossy().into_owned(),
            slicer_mcp::Sliced::Plate(request) => request.plate.0.clone(),
        };
        Ok(vec![format!("{ours} {}", theirs.file_name().expect("name").to_string_lossy())])
    }
}

#[test]
fn files_join_and_pieces_are_cut_and_laid_flat() {
    let (folder, app, mut claude) = prepared(2);
    write(&document(3, block([20.0, 20.0, 5.0])), &folder.files().join("other.3mf"));
    let opened = claude.ok("open_document", json!({"path": "keychain", "machine": "kobra_x7"}));
    let before = app.document();
    let whole = json!({"op": "import", "path": "other", "plate": "new"});
    let joined = claude.edit(&opened["rev"], json!([whole, whole]));
    let after = app.document();
    assert_eq!(after.plates.len(), before.plates.len() + 2);
    assert_eq!(after.plates.iter().rev().take(2).map(|plate| plate.placements.len()).collect::<Vec<_>>(), [2, 2]);

    let copies = |document: &slicer_model::Document| document.plates[0].placements.len();
    let size = |claude: &mut Client, piece: &str| {
        let details = claude.ok("inspect", json!({"what": ["pieces"], "plate": "p1"}));
        let pieces = details["piece_details"].as_array().expect("pieces").clone();
        pieces.iter().find(|own| own["id"] == piece).unwrap_or(&pieces[0])["size_mm"].clone()
    };
    let old = size(&mut claude, "o1");
    let stood = claude.edit(&joined["rev"], json!([{"op": "shape", "of": ["o1"], "tilt_deg": [90, 0]}]));
    assert_ne!(size(&mut claude, "o1")[2], old[2]);
    let laid = claude.edit(&stood["rev"], json!([{"op": "shape", "of": ["o1"], "flat": true}]));
    assert_eq!(size(&mut claude, "o1")[2], old[2]);

    let count = copies(&app.document());
    let shape = json!({"op": "cut", "piece": "o1", "axis": "z", "at_mm": 1, "keep": "high"});
    let cut = claude.edit(&laid["rev"], json!([shape]));
    assert_eq!(copies(&app.document()), count);
    let new = cut["plates"][0]["pieces"].as_object().expect("pieces").iter().find(|(_, own)| own["size_mm"][0] == old[0]).expect("piece").0.clone();
    let piece = new.as_str();
    assert_eq!(size(&mut claude, piece)[2], json!(old[2].as_f64().expect("height") - 1.0));
    let missed = claude.refused(&cut["rev"], json!([{"op": "cut", "piece": piece, "axis": "z", "at_mm": 900}]));
    assert_eq!(missed["error"], "cut_misses");
    let pieces = |document: &slicer_model::Document| document.plates.iter().map(|plate| plate.placements.len()).sum::<usize>();
    let whole = pieces(&app.document());
    claude.edit(&cut["rev"], json!([{"op": "cut", "piece": piece, "axis": "x", "at_mm": 0}]));
    let own = cut["plates"][0]["pieces"][piece]["copies"].as_u64().expect("copies") as usize;
    assert_eq!(pieces(&app.document()), whole + own);
}

#[test]
fn sliced_files_and_plates_are_compared() {
    let folder = Folder::new();
    write(&document(1, block([60.0, 40.0, 3.0])), &folder.files().join("keychain.3mf"));
    std::fs::write(folder.files().join("theirs.gcode"), "G1\n").expect("written");
    let _app = App::new(&folder, Outside { slicing: std::sync::Arc::new(Comparing), ..Outside::default() }, quick());
    let mut claude = Client::new(&folder, true);
    let files = claude.ok("inspect", json!({"compare": ["keychain.3mf", "theirs.gcode"]}));
    assert_eq!(files["differences"], json!(["keychain.3mf theirs.gcode"]));
    claude.ok("open_document", json!({"path": "keychain"}));
    let plate = claude.ok("inspect", json!({"compare": ["p1", "theirs.gcode"]}));
    assert!(plate["differences"][0].as_str().is_some_and(|line| line.ends_with(" theirs.gcode")), "{plate}");
    assert_eq!(claude.error("inspect", json!({"compare": ["/etc/passwd", "theirs.gcode"]}))["error"], "outside_folder");
}

#[test]
fn a_printer_change_says_only_what_that_printer_can_do() {
    if slicer_mcp::printer_catalog().is_err() {
        return;
    }
    let folder = Folder::new();
    for (name, is_on) in [("off", false), ("on", true)] {
        let mut start = document(2, block([30.0, 20.0, 5.0]));
        start.plates[0].settings.purge.into_infill = is_on;
        start.plates[0].settings.purge.into_support = false;
        write_ours(&start, &folder.files().join(format!("{name}.3mf")));
    }
    let app = App::new(&folder, Outside::default(), quick());
    let mut claude = Client::new(&folder, true);
    for (name, is_on) in [("off", false), ("on", true)] {
        for machine in ["kobra_x", "kobra_x7"] {
            let opened = claude.ok("open_document", json!({"path": name}));
            let changed = claude.edit(&opened["rev"], json!([{"op": "plate", "plate": "p1", "machine": machine}]));
            let also = changed["printer_changes"][0]["also"].to_string();
            assert!(!also.contains("goes into") && also.contains("does nothing here: this printer purges by itself") == is_on, "{also}");
            assert_eq!(app.document().plates[0].settings.purge.into_infill, is_on, "the value of the file stays");
            claude.ok("tabs", json!({"do": "close", "person_said_yes": true}));
        }
    }
    let mut single = document(1, block([30.0, 20.0, 5.0]));
    single.plates[0].settings.purge.into_support = false;
    write_ours(&single, &folder.files().join("single.3mf"));
    let opened = claude.ok("open_document", json!({"path": "single"}));
    let changed = claude.edit(&opened["rev"], json!([{"op": "plate", "plate": "p1", "machine": "a1_mini"}]));
    let also = changed["printer_changes"][0]["also"].to_string();
    assert!(!also.contains("infill") && !also.contains("does nothing here"), "{also}");
}
