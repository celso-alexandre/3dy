mod common;

use std::collections::BTreeSet;
use std::num::NonZeroU32;

use common::*;
use serde_json::json;
use slicer_editor::{Batch, Command, Origin};
use slicer_mcp::*;
use slicer_model::*;

fn open(folder: &Folder, document: &Document) -> App {
    let path = folder.files().join("keychain.3mf");
    write_ours(document, &path);
    let app = App::new(folder, Outside::default(), quick());
    app.desk(move |desk| desk.open(path));
    while app.with(|workspace| workspace.active().is_none()) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    app
}

fn run(app: &App, commands: impl FnOnce(&mut Workspace, &str) -> Vec<Command> + Send + 'static) {
    app.with(move |workspace| {
        let tab = workspace.active().expect("a tab").id.clone();
        let commands = commands(workspace, &tab);
        workspace.run(&tab, Batch::new(Origin::Person, "step", commands)).expect("open").expect("accepted");
    });
}

fn split(app: &App) {
    run(app, |workspace, tab| {
        let plate = workspace.active().expect("a tab").editor.document().plates[0].id.clone();
        workspace.split_plate(tab, &plate).expect("separated")
    });
}

fn gather(app: &App) {
    run(app, |workspace, tab| {
        let document = workspace.active().expect("a tab").editor.document();
        let plates = separated_from(document, &document.plates[0].id);
        workspace.gather_plates(tab, &plates).expect("gathered")
    });
}

fn machine() -> Option<MachineId> {
    Some(default_machines()[0].id.clone())
}

fn kinds(plate: &Plate) -> BTreeSet<&str> {
    plate.placements.iter().map(|placement| placement.object.0.as_str()).collect()
}

fn printed(document: &Document) -> BTreeSet<(String, u8, String, [u8; 3])> {
    let of = |plate: &Plate| {
        let color = |slot: SlotIndex| plate.settings.palette[usize::from(slot.0)].color;
        let one = |placement: &Placement| placement.color_map.iter().map(|(id, slot)| (placement.id.0.clone(), id.0, placement.object.0.clone(), [color(*slot).red, color(*slot).green, color(*slot).blue])).collect::<Vec<_>>();
        plate.placements.iter().flat_map(one).collect::<Vec<_>>()
    };
    document.plates.iter().flat_map(of).collect()
}

#[test]
fn every_piece_gets_its_plate_with_only_its_rolls_and_undo_and_joining_bring_it_back() {
    let mut start = document(4, block([60.0, 40.0, 3.0]));
    start.plates[0].machine = machine();
    for (at, slot) in start.plates[0].settings.palette.iter_mut().enumerate() {
        slot.feeder_place = Some(at as u8);
    }
    let folder = Folder::new();
    let app = open(&folder, &start);
    run(&app, |workspace, _| {
        let document = workspace.active().expect("a tab").editor.document();
        let piece = document.plates[0].placements[1].clone();
        let mut transform = piece.transform.clone();
        transform.0[9] += 60.0;
        vec![Command::CopyPiece { name: None, piece: piece.id.into(), transforms: vec![transform] }]
    });
    let before = app.document();
    split(&app);
    let after = app.document();
    assert_eq!(after.plates.iter().map(|plate| (kinds(plate).len(), plate.placements.len())).collect::<Vec<_>>(), [(1, 1), (1, 2)]);
    assert_eq!((after.plates[0].label.as_str(), after.plates[1].label.as_str()), ("Keychains", "lid"));
    assert_eq!((after.plates[0].settings.palette.len(), after.plates[1].settings.palette.len()), (4, 1));
    assert_eq!(after.plates[1].settings.palette[0].feeder_place, Some(0));
    assert_eq!((&after.plates[1].settings.process, &after.plates[1].machine), (&before.plates[0].settings.process, &before.plates[0].machine));
    assert_eq!(after.plates[1].settings.purge.volumes.len(), 1);
    assert_eq!((printed(&after), &after.units), (printed(&before), &before.units));
    gather(&app);
    let together = app.document();
    assert_eq!((together.plates.len(), printed(&together), &together.units), (1, printed(&before), &before.units));
    app.with(|workspace| {
        let tab = workspace.active().expect("a tab").id.clone();
        let editor = &mut workspace.tab_mut(&tab).expect("a tab").editor;
        editor.undo(Origin::Person).expect("undo");
        editor.undo(Origin::Person).expect("undo");
    });
    assert!(app.document() == before);
}

#[test]
fn a_joined_unit_stays_one_unit_and_survives_saving() {
    let mut start = document(3, block([60.0, 40.0, 3.0]));
    start.plates[0].machine = machine();
    let member = |object: &str| UnitMember { object: ObjectId(object.into()), quantity: NonZeroU32::MIN };
    let unit = Unit { id: UnitId("set".into()), members: vec![member("keychain"), member("lid")], count: 1, full: None, loose: Default::default(), full_plates: Default::default() };
    start.units = [(unit.id.clone(), unit)].into();
    let folder = Folder::new();
    let app = open(&folder, &start);
    let before = app.document();
    split(&app);
    let after = app.document();
    assert_eq!((after.plates.len(), &after.units), (2, &before.units));
    let path = folder.files().join("apart.3mf");
    write_ours(&after, &path);
    let again = open_project(&path).expect("opens").editor.document().clone();
    let shape = |document: &Document| document.plates.iter().map(|plate| (plate.label.clone(), kinds(plate).len(), plate.settings.palette.len())).collect::<Vec<_>>();
    assert_eq!((shape(&again), again.units.len()), (shape(&after), before.units.len()));
}

#[test]
fn a_full_plate_keeps_its_number_and_different_settings_are_refused() {
    let mut start = document(2, block([30.0, 20.0, 3.0]));
    start.plates[0].machine = machine();
    let folder = Folder::new();
    let app = open(&folder, &start);
    run(&app, |workspace, tab| {
        let unit = workspace.active().expect("a tab").editor.document().units.keys().next().expect("a unit").clone();
        let plate = workspace.active().expect("a tab").editor.document().plates[0].id.clone();
        workspace.fill_commands(tab, &unit, &plate).expect("room")
    });
    let before = app.document();
    let pieces = |document: &Document| document.plates.iter().map(|plate| plate.placements.len()).sum::<usize>();
    assert!(pieces(&before) > 4 && before.units.values().any(|unit| unit.full.is_some()));
    split(&app);
    let after = app.document();
    assert_eq!((after.plates.len(), pieces(&after)), (2, pieces(&before)));
    run(&app, |workspace, _| {
        let plate = workspace.active().expect("a tab").editor.document().plates[1].id.clone();
        let set = [("wall_loops".to_owned(), SettingValue::One("5".into()))].into();
        vec![Command::ChangeSettings { plate: plate.into(), section: slicer_editor::Section::Process, set, reset: Vec::new() }]
    });
    let refused = app.with(|workspace| {
        let tab = workspace.active().expect("a tab");
        let plates: Vec<PlateId> = tab.editor.document().plates.iter().map(|plate| plate.id.clone()).collect();
        workspace.gather_plates(&tab.id, &plates)
    });
    assert_eq!(refused.expect_err("different"), PlateRefusal::OtherSettings);
}

#[test]
fn claude_separates_and_gathers_with_one_flag() {
    let (_folder, app, mut claude) = prepared(3);
    let opened = claude.ok("open_document", json!({"path": "keychain"}));
    let apart = claude.edit(&opened["rev"], json!([{"op": "plate", "plate": "p1", "machine": "kobra_x"}, {"op": "plate", "plate": "p1", "split": true}]));
    assert_eq!(app.document().plates.len(), 2);
    let together = claude.edit(&apart["rev"], json!([{"op": "plate", "plate": "p1", "split": false}]));
    assert_eq!(app.document().plates.len(), 1);
    let refused = claude.refused(&together["rev"], json!([{"op": "plate", "plate": "p1", "split": false}]));
    assert_eq!(refused["error"], "plates_not_changed");
}

#[test]
fn pauses_go_with_both_plates_and_survive_saving() {
    let mut start = document(2, block([60.0, 40.0, 30.0]));
    start.plates[0].machine = machine();
    let folder = Folder::new();
    let path = folder.files().join("keychain.3mf");
    write_ours(&start, &path);
    let mut package = slicer_package::Package::read(&path).expect("written");
    let pause = "<custom_gcodes_per_layer><plate><plate_info id=\"1\"/><layer top_z=\"2\" type=\"1\" extruder=\"1\" color=\"\" extra=\"\" gcode=\"M400 U1\"/></plate></custom_gcodes_per_layer>";
    package.set("Metadata/custom_gcode_per_layer.xml", pause.as_bytes().to_vec());
    package.write(&path).expect("written");
    let app = App::new(&folder, Outside::default(), quick());
    app.desk(move |desk| desk.open(path));
    while app.with(|workspace| workspace.active().is_none()) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    split(&app);
    let saved = folder.files().join("apart.3mf");
    let target = saved.clone();
    app.desk(move |desk| {
        let tab = desk.workspace().active().expect("a tab").id.clone();
        desk.save(&tab, Some(target), true);
    });
    while app.with(|workspace| workspace.active().expect("a tab").is_unsaved()) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let again = open_project(&saved).expect("opens");
    let source = again.source.clone().expect("a 3mf");
    assert_eq!(again.editor.document().plates.iter().map(|plate| source.pauses(plate)).collect::<Vec<_>>(), [1, 1]);
}

fn with_layer_changes(document: &Document, path: &std::path::Path, inside: &str) -> Opened {
    write_ours(document, path);
    let mut package = slicer_package::Package::read(path).expect("written");
    let text = format!("<custom_gcodes_per_layer>{inside}</custom_gcodes_per_layer>");
    package.set("Metadata/custom_gcode_per_layer.xml", text.into_bytes());
    package.write(path).expect("written");
    open_project(path).expect("opens")
}

#[test]
fn plates_with_other_colors_or_codes_at_a_layer_are_not_put_together() {
    let mut start = document(2, block([20.0, 20.0, 30.0]));
    start.plates[0].machine = machine();
    let mut second = start.plates[0].clone();
    second.id = PlateId("second".into());
    second.placements.iter_mut().for_each(|placement| placement.id = PlacementId(format!("{} again", placement.id.0)));
    start.plates.push(second);
    let layer = |plate: u32, kind: u32, code: &str| {
        format!("<plate><plate_info id=\"{plate}\"/><layer top_z=\"2\" type=\"{kind}\" extruder=\"2\" color=\"\" extra=\"{code}\" gcode=\"{code}\"/></plate>")
    };
    let gathered = |inside: &str| {
        let folder = Folder::new();
        let path = folder.files().join("layers.3mf");
        with_layer_changes(&start, &path, inside);
        let app = App::new(&folder, Outside::default(), quick());
        app.desk(move |desk| desk.open(path));
        while app.with(|workspace| workspace.active().is_none()) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        app.with(|workspace| {
            let tab = workspace.active().expect("a tab");
            let plates: Vec<PlateId> = tab.editor.document().plates.iter().map(|plate| plate.id.clone()).collect();
            workspace.gather_plates(&tab.id, &plates).map(|_| ())
        })
    };
    assert_eq!(gathered(""), Ok(()));
    for plate in [1, 2] {
        assert_eq!(gathered(&layer(plate, 2, "tool_change")), Err(PlateRefusal::OtherPauses), "color on {plate}");
        assert_eq!(gathered(&layer(plate, 4, "M117 x")), Err(PlateRefusal::OtherPauses), "code on {plate}");
    }
}

#[test]
fn putting_plates_together_again_works_after_a_tower_moved_and_keeps_typed_purge() {
    let folder = Folder::new();
    let mut start = document(4, block([30.0, 30.0, 3.0]));
    start.plates[0].machine = machine();
    let one = |text: &str| SettingValue::One(text.to_owned());
    let changes = [("enable_prime_tower", "1"), ("prime_tower_width", "35"), ("wipe_tower_x", "110"), ("wipe_tower_y", "110")];
    start.plates[0].settings.process.changes.extend(changes.map(|(key, value)| (key.to_owned(), one(value))));
    start.plates[0].placements[0].color_map = [(1, 1), (2, 2), (3, 3), (4, 1)].map(|(color, slot)| (ColorId(color), SlotIndex(slot))).into();
    start.plates[0].placements.reverse();
    start.plates[0].settings.purge.volumes[1][3] = "444".into();
    let app = open(&folder, &start);
    let purge = |app: &App| app.with(|workspace| {
        let plate = &workspace.active().expect("a tab").editor.document().plates[0].settings;
        let at = |color: Color| plate.palette.iter().position(|slot| slot.color == color).expect("the color");
        (plate.palette.iter().map(|slot| slot.color).collect::<Vec<_>>(), plate.purge.volumes.clone(), at(plate.palette[0].color))
    });
    let before = purge(&app);
    split(&app);
    run(&app, |workspace, _| {
        let plate = workspace.active().expect("a tab").editor.document().plates[1].id.clone();
        let set = [("wipe_tower_x".to_owned(), SettingValue::One("180".into()))].into();
        vec![Command::ChangeSettings { plate: plate.into(), section: slicer_editor::Section::Process, set, reset: Vec::new() }]
    });
    gather(&app);
    let after = purge(&app);
    let cell = |(colors, volumes, _): &(Vec<Color>, Vec<Vec<String>>, usize), from: usize, to: usize| {
        let at = |index: usize| colors.iter().position(|color| *color == before.0[index]).expect("the color");
        volumes[at(from)][at(to)].clone()
    };
    assert_eq!(cell(&after, 1, 3), "444");
}

#[test]
fn a_piece_moved_to_a_crowded_plate_does_not_land_on_another() {
    let folder = Folder::new();
    let mut start = document(1, block([80.0, 80.0, 3.0]));
    start.plates[0].machine = machine();
    let at = |id: &str, object: &str, x: f64, y: f64| {
        let mut placement = start.plates[0].placements[0].clone();
        (placement.id, placement.object) = (PlacementId(id.into()), ObjectId(object.into()));
        (placement.transform.0[9], placement.transform.0[10]) = (x, y);
        placement
    };
    let mut crowded = start.plates[0].clone();
    (crowded.id, crowded.label) = (PlateId("crowded".into()), "Crowded".into());
    let many = (0..6).map(|index| at(&format!("m{index}"), "keychain", 50.0 + f64::from(index % 2) * 85.0, 5.0 + f64::from(index / 2) * 85.0));
    crowded.placements = many.collect();
    let moved = at("moved", "keychain", 90.0, 90.0);
    start.plates[0].placements = vec![moved, start.plates[0].placements[1].clone()];
    start.plates.push(crowded);
    let app = open(&folder, &start);
    let mut claude = Client::new(&folder, true);
    let seen = claude.ok("inspect", json!({"what": ["pieces"]}));
    claude.edit(&seen["rev"], json!([{"op": "place", "pieces": ["s1"], "to_plate": "p2"}]));
    app.with(|workspace| {
        let document = workspace.active().expect("a tab").editor.document().clone();
        let places: Vec<[f64; 2]> = document.plates[1].placements.iter().map(|own| [own.transform.0[9], own.transform.0[10]]).collect();
        assert_eq!(places.len(), 7);
        for (index, first) in places.iter().enumerate() {
            for second in &places[index + 1..] {
                assert!((first[0] - second[0]).abs() > 79.9 || (first[1] - second[1]).abs() > 79.9, "{places:?}");
            }
        }
    });
}

#[test]
fn separating_says_when_typed_purge_between_the_new_plates_is_gone() {
    for (cell, is_told) in [((0, 2), true), ((1, 3), false), ((9, 9), false)] {
        let folder = Folder::new();
        let mut start = document(4, block([30.0, 30.0, 3.0]));
        start.plates[0].machine = machine();
        start.plates[0].placements[0].color_map = [(1, 1), (2, 2), (3, 3), (4, 1)].map(|(color, slot)| (ColorId(color), SlotIndex(slot))).into();
        let mut settings = start.plates[0].settings.clone();
        settings.purge.volumes = Vec::new();
        slicer_threemf::fill_blank_purge(&mut settings, &start.profiles);
        start.plates[0].settings = settings;
        if let Some(typed) = start.plates[0].settings.purge.volumes.get_mut(cell.0).and_then(|row| row.get_mut(cell.1)) {
            *typed = "777".into();
        }
        let _app = open(&folder, &start);
        let mut claude = Client::new(&folder, true);
        let revision = claude.ok("inspect", json!({}))["rev"].clone();
        let answer = claude.edit(&revision, json!([{"op": "plate", "plate": "p1", "split": true}]));
        assert_eq!(answer["also_did"].to_string().contains("set by hand"), is_told, "{cell:?} {answer}");
    }
}
