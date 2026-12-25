mod common;

use common::*;
use serde_json::{Value, json};
use slicer_mcp::*;

fn told(app: &App) -> Vec<Happening> {
    let events = app.with(Workspace::take_events).into_iter();
    events.filter_map(|event| if let WindowEvent::Claude(happening) = event { Some(happening) } else { None }).collect()
}

fn started(names: &[&str]) -> (Folder, App, Client, Value) {
    let folder = Folder::new();
    for (index, name) in names.iter().enumerate() {
        write(&document(2, block([60.0 - index as f32 * 12.0, 40.0, 3.0 + index as f32 * 4.0])), &folder.files().join(format!("{name}.3mf")));
    }
    let app = App::new(&folder, Outside::default(), quick());
    let mut claude = Client::new(&folder, true);
    let opened = claude.ok("open_document", json!({"path": names[0]}));
    told(&app);
    (folder, app, claude, opened["rev"].clone())
}

fn only(app: &App) -> Happening {
    let mut told = told(app);
    assert_eq!(told.len(), 1, "{told:?}");
    told.remove(0)
}

#[test]
fn every_change_says_where_it_happened() {
    let (_folder, app, mut claude, revision) = started(&["box"]);
    let first = |document: &slicer_model::Document| document.plates[0].clone();
    let plate = first(&app.document());
    let changed = claude.edit(&revision, json!([{"op": "settings", "on": ["p1"], "set": {"wall_loops": 4}}]));
    let setting = only(&app);
    assert_eq!((setting.settings, setting.plate, setting.pieces, setting.is_change), (vec!["wall_loops".to_owned()], Some(plate.id.clone()), Vec::new(), true));
    let changed = claude.edit(&changed["rev"], json!([{"op": "shape", "of": ["o1"], "scale": [1.1, 1.1, 1.1]}]));
    let shape = only(&app);
    let copies: Vec<_> = plate.placements.iter().filter(|own| own.object == plate.placements[0].object).map(|own| own.id.clone()).collect();
    assert_eq!((shape.pieces, shape.plate, shape.revision.0), (copies.clone(), Some(plate.id.clone()), changed["rev"].as_u64().expect("a revision")));
    let changed = claude.edit(&changed["rev"], json!([{"op": "plate", "plate": "p1", "colors": [{"hex": "#112233"}]}]));
    assert_eq!(only(&app).color.map(|slot| slot.0), Some(0));
    claude.ok("edit", json!({"label": "Draft", "base_rev": changed["rev"], "dry_run": true, "ops": [{"op": "shape", "of": ["o1"], "scale": [2, 2, 2]}]}));
    claude.error("edit", json!({"label": "Bad", "base_rev": changed["rev"], "ops": [{"op": "shape", "of": ["o99"], "scale": [2, 2, 2]}]}));
    assert!(told(&app).is_empty(), "a draft and a refusal change nothing");
    claude.ok("history", json!({"do": "undo"}));
    claude.ok("history", json!({"do": "undo"}));
    let undone = told(&app);
    assert_eq!((undone.len(), &undone[1].pieces), (2, &copies));
}

#[test]
fn claude_can_lead_the_person_without_changing_anything() {
    let (_folder, app, mut claude, revision) = started(&["box"]);
    let before = app.document();
    claude.ok("tabs", json!({"do": "show", "piece": "o1", "setting": "wall_loops", "layer": 7}));
    let place = only(&app);
    assert_eq!((place.is_change, place.layer, place.settings.as_slice()), (false, Some(7), ["wall_loops".to_owned()].as_slice()));
    assert_eq!(place.plate, Some(before.plates[0].id.clone()));
    assert!(!place.pieces.is_empty());
    claude.ok("tabs", json!({"do": "show", "piece": "s2"}));
    assert_eq!(only(&app).pieces.len(), 1);
    assert_eq!(claude.error("tabs", json!({"do": "show", "piece": "o77"}))["error"], "not_found");
    assert_eq!(claude.error("tabs", json!({"do": "show", "setting": "no_such_key"}))["error"], "unknown_setting");
    assert!(told(&app).is_empty());
    assert_eq!((app.document(), claude.ok("inspect", json!({}))["rev"].clone()), (before, revision));
}

#[test]
fn a_new_version_of_a_model_takes_the_place_of_the_old_one() {
    let (_folder, app, mut claude, revision) = started(&["box", "newer"]);
    let before = app.document();
    let operation = json!([{"op": "replace", "piece": "o1", "path": "newer.3mf"}]);
    let refused = claude.refused(&revision, operation.clone());
    let models = refused["models"].as_array().unwrap_or_else(|| panic!("{refused}"));
    assert!(models.len() > 1 && app.document() == before);
    let operation = json!([{"op": "replace", "piece": "o1", "path": "newer.3mf", "model": 1, "size": "new"}]);
    let draft = claude.ok("edit", json!({"label": "Troca", "base_rev": revision, "dry_run": true, "ops": operation}));
    assert!(draft["replaced"][0]["size_now_mm"].is_array(), "{draft}");
    assert!(app.document() == before && told(&app).is_empty());
    let replaced = claude.edit(&revision, operation);
    let after = app.document();
    let object = &before.plates[0].placements[0].object;
    let copies = |document: &slicer_model::Document| document.plates[0].placements.iter().filter(|own| own.object == *object).count();
    assert_eq!((copies(&after), &after.units), (copies(&before), &before.units), "{replaced}");
    let shown = |document: &slicer_model::Document| (document.objects[object].parts[0].mesh.clone(), document.plates[0].placements[0].transform.0.map(|value| (value * 100.0).round()));
    assert_ne!(shown(&after), shown(&before));
    assert_eq!(after.objects[object].overrides, before.objects[object].overrides);
    assert_eq!(only(&app).pieces.len(), copies(&before));
    claude.ok("history", json!({"do": "undo"}));
    assert_eq!(app.document(), before, "one step");
}

#[test]
fn claude_has_no_way_to_hide_close_or_quit_the_window() {
    let (_folder, app, mut claude, _) = started(&["box"]);
    let id = claude.send("tools/list", json!({}));
    let tools = claude.wait(id)["result"]["tools"].clone();
    let names: Vec<&str> = tools.as_array().expect("tools").iter().filter_map(|tool| tool["name"].as_str()).collect();
    let known = ["find_files", "open_document", "tabs", "inspect", "view", "edit", "paint", "fill_plate", "slice", "job", "history", "save_document", "export", "print"];
    assert!(names.len() > 8 && names.iter().all(|name| known.contains(name)), "{names:?}");
    let tabs = tools.as_array().expect("tools").iter().find(|tool| tool["name"] == "tabs").expect("tabs");
    assert_eq!(tabs["inputSchema"]["properties"]["do"]["enum"], json!(["list", "show", "close", "reload", "resume"]));
    for wanted in ["hide", "minimize", "lower", "quit"] {
        assert_eq!(claude.error("tabs", json!({"do": wanted}))["error"], "bad_arguments");
    }
    app.with(Workspace::take_events);
    claude.ok("tabs", json!({"do": "close", "doc": "d1"}));
    for event in app.with(Workspace::take_events) {
        match event {
            WindowEvent::Closed { .. } | WindowEvent::ClaudeBegan(_) | WindowEvent::ClaudeDid(_) | WindowEvent::ClaudeEnded { .. } | WindowEvent::Shown { .. } | WindowEvent::Claude(_) | WindowEvent::Opened { .. } => {}
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(claude.ok("tabs", json!({}))["tabs"], json!([]));
    claude.ok("open_document", json!({"path": "box"}));
}

#[test]
fn one_part_of_a_piece_is_replaced_and_the_rest_stays() {
    let (folder, app, mut claude, revision) = started(&["box"]);
    let added = claude.edit(&revision, json!([{"op": "add_part", "piece": "o1", "kind": "solid", "shape": "box", "size_mm": [5, 5, 5], "at_mm": [0, 0, 3], "name": "Knob"}]));
    let details = claude.ok("inspect", json!({"what": ["pieces"]}));
    let mut new = document(1, block([8.0, 8.0, 9.0]));
    let first = new.plates[0].placements[0].object.clone();
    new.plates[0].placements.retain(|placement| placement.object == first);
    new.objects.retain(|id, _| *id == first);
    new.plates.truncate(1);
    new.units.clear();
    new.unplaced.clear();
    write(&new, &folder.files().join("knob.3mf"));
    let before = app.document();
    let object = before.plates[0].placements[0].object.clone();
    let part = before.objects[&object].parts.iter().position(|part| part.name == "Knob").expect("the part");
    let name = (1..20).map(|number| format!("t{number}")).find(|name| {
        let place = claude.call("tabs", json!({"do": "show", "piece": name})).0;
        let told = told(&app);
        place["error"].is_null() && told.last().is_some_and(|told| told.parts == [(object.clone(), before.objects[&object].parts[part].id.clone())])
    });
    let name = name.unwrap_or_else(|| panic!("{details}"));
    let answer = claude.edit(&added["rev"], json!([{"op": "replace", "piece": name, "path": "knob.3mf", "size": "new"}]));
    let after = app.document();
    let (old, now) = (&before.objects[&object].parts, &after.objects[&object].parts);
    assert_eq!(old.len(), now.len(), "{answer}");
    for (index, (old, now)) in old.iter().zip(now).enumerate() {
        assert_eq!(old.mesh == now.mesh, index != part, "{answer}");
    }
    claude.ok("history", json!({"do": "undo"}));
    assert_eq!(app.document(), before);
}

#[test]
fn a_plate_made_again_by_another_tool_is_one_step_and_nothing_is_removed_in_silence() {
    let (folder, app, mut claude, _) = started(&["box"]);
    let before = app.document();
    let mut new = before.clone();
    let first = before.plates[0].placements[0].object.clone();
    for (id, object) in &mut new.objects {
        if *id == first {
            object.parts[0].mesh = block([60.0, 40.0, 3.4]);
        }
    }
    write(&new, &folder.files().join("again.3mf"));
    for wanted in ["p1", "all"] {
        let operation = json!([{"op": "replace", "piece": wanted, "path": "again.3mf"}]);
        let revision = claude.ok("inspect", json!({}))["rev"].clone();
        let answer = claude.edit(&revision, operation);
        let told = &answer["replaced"][0];
        assert_eq!(told["pieces"].as_array().map(Vec::len), Some(1), "{answer}");
        let after = app.document();
        assert_ne!(after.objects[&first].parts[0].mesh, before.objects[&first].parts[0].mesh);
        assert_eq!(after.plates[0].placements.len(), before.plates[0].placements.len());
        assert_eq!(only(&app).plate, Some(before.plates[0].id.clone()));
        claude.ok("history", json!({"do": "undo"}));
        self::told(&app);
        assert_eq!(app.document(), before, "one step");
    }
}

#[test]
fn a_picture_on_a_piece_is_replaced() {
    let folder = Folder::new();
    let png = |color: [u8; 3]| {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 8, 8);
        encoder.set_color(png::ColorType::Rgb);
        let pixels: Vec<u8> = (0..64).flat_map(|pixel| if pixel % 8 < 4 { color } else { [250, 250, 250] }).collect();
        encoder.write_header().and_then(|mut writer| writer.write_image_data(&pixels)).expect("a picture");
        bytes
    };
    let write = |name: &str, bytes: Vec<u8>| std::fs::write(folder.files().join(name), bytes).expect("written");
    write("old.png", png([200, 20, 20]));
    write("new.png", png([20, 20, 200]));
    write("broken.png", b"not a picture".to_vec());
    write("tile.mtl", b"newmtl skin\nmap_Kd old.png\n".to_vec());
    let corners = ["0 0 0", "40 0 0", "0 40 0", "40 40 0", "0 0 8", "40 0 8", "0 40 8", "40 40 8"];
    let mut text = String::from("mtllib tile.mtl\nusemtl skin\n");
    corners.iter().for_each(|corner| text += &format!("v {corner}\n"));
    text += "vt 0 0\nvt 1 0\nvt 0 1\nvt 1 1\n";
    for [a, b, c, d] in [[1, 3, 4, 2], [5, 6, 8, 7], [1, 2, 6, 5], [3, 7, 8, 4], [1, 5, 7, 3], [2, 4, 8, 6]] {
        text += &format!("f {a}/1 {b}/2 {c}/4\nf {a}/1 {c}/4 {d}/3\n");
    }
    write("tile.obj", text.into_bytes());
    let app = App::new(&folder, Outside::default(), quick());
    let mut claude = Client::new(&folder, true);
    let opened = claude.ok("open_document", json!({"path": folder.files().join("tile.obj")}));
    let revision = opened["rev"].clone();
    let before = app.document();
    let broken = claude.refused(&revision, json!([{"op": "replace", "piece": "o1", "path": "broken.png"}]));
    assert!(broken["message"].as_str().is_some_and(|text| text.contains("PNG")), "{broken}");
    let answer = claude.edit(&revision, json!([{"op": "replace", "piece": "o1", "path": "new.png"}]));
    assert!(answer["replaced"][0]["colors"].to_string().to_lowercase().contains("1414c8"), "{answer}");
    claude.ok("history", json!({"do": "undo"}));
    assert_eq!(app.document(), before);
}

#[test]
fn the_person_sees_only_the_tab_that_is_on_the_screen() {
    let (_folder, app, mut claude, _) = started(&["box", "other"]);
    claude.ok("open_document", json!({"path": "other"}));
    app.with(|workspace| workspace.note_on_screen(Some("d1")));
    let seen = |claude: &mut Client| {
        let tabs = claude.ok("tabs", json!({}))["tabs"].clone();
        [0, 1].map(|index| tabs[index]["person_sees_it"].clone())
    };
    assert_eq!(seen(&mut claude), [json!(true), json!("in a moment")]);
    assert_eq!(claude.ok("inspect", json!({}))["person_sees_it"], "in a moment");
    app.with(|workspace| workspace.note_on_screen(Some("d2")));
    assert_eq!(seen(&mut claude), [json!(null), json!(true)]);
    assert_eq!(claude.ok("inspect", json!({"doc": "d1"}))["person_sees_it"], false);
}

#[test]
fn a_figure_whose_own_color_has_no_roll_says_which_roll_the_new_one_gets() {
    let folder = Folder::new();
    let mut start = document(2, block([40.0, 30.0, 6.0]));
    let id = start.plates[0].placements[0].object.clone();
    let part = &mut start.objects.get_mut(&id).expect("there").parts[0];
    let count = part.mesh.triangles.len();
    let paint = std::sync::Arc::make_mut(&mut part.paint);
    (0..count).for_each(|triangle| paint.color.set(triangle, "8"));
    start.plates[0].placements[0].color_map.remove(&slicer_model::ColorId(1));
    let mut new = document(1, block([10.0, 12.0, 50.0]));
    new.plates[0].placements.truncate(1);
    new.objects.retain(|own, _| *own == new.plates[0].placements[0].object);
    write(&new, &folder.files().join("new.3mf"));
    let app = App::new(&folder, Outside::default(), quick());
    app.with(move |workspace| workspace.add_document(start));
    let mut claude = Client::new(&folder, true);
    let revision = claude.ok("inspect", json!({}))["rev"].clone();
    let answer = claude.edit(&revision, json!([{"op": "replace", "piece": "o1", "path": "new.3mf"}]));
    assert_eq!(answer["replaced"][0]["printed_with_roll"], json!([{"model_color": 1, "roll": 2}]), "{answer}");
}
