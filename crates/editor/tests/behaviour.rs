mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::*;
use slicer_editor::*;
use slicer_model::*;

fn claude(label: &str, commands: Vec<Command>) -> Batch {
    Batch::new(Origin::Claude, label, commands)
}

fn person(label: &str, commands: Vec<Command>) -> Batch {
    Batch::new(Origin::Person, label, commands)
}

fn rename(plate: &str, label: &str) -> Command {
    Command::RenamePlate { plate: plate_id(plate).into(), label: label.into() }
}

fn drag(piece: &str, x: f64) -> Command {
    Command::SetTransforms { transforms: vec![(piece_id(piece).into(), at(x))] }
}

fn set(plate: impl Into<PlateTarget>, key: &str, value: &str) -> Command {
    let set = Settings::from([(key.to_owned(), one(value))]);
    Command::ChangeSettings { plate: plate.into(), section: Section::Process, set, reset: Vec::new() }
}

fn recolor(plate: PlateTarget, slot: u8, color: Color) -> Command {
    let change = SlotChange { color: Some(color), ..SlotChange::default() };
    Command::ChangeColor { plate, slot: SlotIndex(slot), change }
}

fn machine(id: &str) -> Option<MachineId> {
    Some(MachineId(id.into()))
}

#[test]
fn three_plates_in_team_colors_are_one_step() {
    let mut editor = editor();
    let before = editor.document().clone();
    let duplicate = |name: &str| Command::DuplicatePlate {
        name: Some(name.into()),
        plate: plate_id("p1").into(),
        at: None,
        label: name.into(),
        with_pieces: true,
    };
    let outcome = editor
        .run(claude(
            "teams",
            vec![
                duplicate("green"),
                recolor(PlateTarget::New("green".into()), 0, color(0, 120, 40)),
                duplicate("black"),
                Command::SetTransforms { transforms: vec![(PieceTarget::New("black/s1".into()), at(9.0))] },
            ],
        ))
        .expect("accepted");
    assert_eq!(outcome.names["green"], Item::Plate(plate_id("p10")));
    assert_eq!(outcome.names["black"], Item::Plate(plate_id("p11")));
    assert_eq!(outcome.plates, [plate_id("p10"), plate_id("p11")]);
    assert_eq!(outcome.new_problems, [Problem::PurgeIncomplete { plate: plate_id("p10") }]);
    assert_eq!(find(editor.document(), "p1"), &before.plates[0]);
    assert_eq!(find(editor.document(), "p11").placements[0].transform, at(9.0));
    editor.undo(Origin::Claude).expect("own step");
    assert_eq!(*editor.document(), before);
}

#[test]
fn recoloring_blanks_only_the_purge_cells_of_that_color() {
    let mut editor = editor();
    editor.run(person("color", vec![recolor(plate_id("p1").into(), 1, color(9, 9, 9))])).expect("accepted");
    let cells = &find(editor.document(), "p1").settings.purge.volumes;
    assert_eq!((cells[1][0].as_str(), cells[0][1].as_str(), cells[1][1].as_str()), ("", "", "0"));
    assert_eq!(cells[2][3], volumes(4)[2][3]);
    let problem = Problem::PurgeIncomplete { plate: plate_id("p1") };
    assert_eq!(editor.fixes(&problem), [Fix::CalculatePurge { plate: plate_id("p1") }]);
    let change = PurgeChange { volumes: Some(volumes(4)), ..PurgeChange::default() };
    editor.run(person("purge", vec![Command::SetPurge { plate: plate_id("p1").into(), change }])).expect("accepted");
    assert!(!editor.problems().contains(&problem));
}

#[test]
fn reordering_and_merging_keep_colors_and_purge_together() {
    let mut editor = editor();
    let before = appearance(editor.document(), find(editor.document(), "p1"));
    let order = [3, 1, 0, 2].map(SlotIndex).to_vec();
    editor
        .run(person("order", vec![Command::ReorderColors { plate: plate_id("p1").into(), order }]))
        .expect("accepted");
    let plate = find(editor.document(), "p1");
    assert_eq!(appearance(editor.document(), plate).1, before.1);
    assert_eq!(plate.settings.purge.volumes[0][3], volumes(4)[3][2]);
    let into = BTreeMap::from([(SlotIndex(0), SlotIndex(1))]);
    editor.run(person("merge", vec![Command::MergeColors { plate: plate_id("p1").into(), into }])).expect("accepted");
    let plate = find(editor.document(), "p1");
    assert_eq!(plate.settings.palette.len(), 3);
    assert_eq!(plate.placements[1].color_map, map(&[(1, 2), (2, 0)]));
    assert_eq!(plate.settings.purge.volumes[1][2], volumes(4)[0][2]);
}

#[test]
fn settings_for_another_nozzle_are_settings_of_another_printer() {
    let found = |nozzle: &str| {
        let mut document = document();
        let plate = document.plates.iter_mut().find(|plate| plate.machine == machine("kobra_x")).expect("a plate");
        plate.settings.printer.changes.insert("nozzle_diameter".into(), SettingValue::Many(vec![nozzle.into()]));
        let mut editor = Editor::new(document);
        editor.set_machines(machines());
        editor.problems().iter().filter(|problem| problem.code() == "printer_mismatch").count()
    };
    assert_eq!((found("0.4"), found("0.6")), (0, 1));
}

#[test]
fn too_many_colors_is_a_problem_but_choosing_a_small_machine_is_refused() {
    let mut editor = editor();
    let add = Command::AddColor { plate: plate_id("p1").into(), slot: slot(COLORS[7]) };
    let spare = editor.run(person("fifth color", vec![add])).expect("allowed").new_problems;
    let unused = Problem::UnusedColors {
        plate: plate_id("p1"),
        machine: MachineId("kobra_x".into()),
        slots: vec![SlotIndex(4)],
    };
    assert!(spare.contains(&unused));
    assert!(spare.iter().all(|problem| problem.code() != "too_many_colors"));
    let use_it = Command::SetColorMap { piece: piece_id("s1").into(), colors: map(&[(3, 4)]) };
    let outcome = editor.run(person("use it", vec![use_it])).expect("allowed");
    let problem = outcome.new_problems.iter().find(|problem| problem.code() == "too_many_colors").expect("reported");
    assert!(!editor.problems().contains(&unused));
    let fixes = editor.fixes(problem);
    assert_eq!(fixes.len(), 2);
    for fix in fixes {
        let Fix::Run(commands) = fix else { panic!("{fix:?}") };
        let draft = editor.dry_run(&person("fix", commands)).expect("the fix works");
        let left = find(&draft.document, "p1");
        assert!(left.machine == machine("kobra_x7") || left.settings.palette.len() <= 4);
    }

    let commands = vec![
        Command::DuplicatePlate {
            name: Some("q".into()),
            plate: plate_id("p2").into(),
            at: None,
            label: "4 colors".into(),
            with_pieces: true,
        },
        Command::SetMachine { plate: PlateTarget::New("q".into()), machine: machine("a1_mini") },
    ];
    let error = editor.run(claude("smaller", commands.clone())).expect_err("refused");
    assert_eq!((error.command, error.kind.code()), (Some(1), "too_many_colors"));
    assert_eq!(error.fixes.len(), 3);
    for fix in error.fixes {
        let mut commands = commands.clone();
        match fix {
            Fix::Append(more) => commands.extend(more),
            Fix::Replace(other) => drop(commands.splice(1..2, other)),
            other => panic!("{other:?}"),
        }
        editor.dry_run(&claude("smaller", commands)).expect("the fix works");
    }
}

#[test]
fn seven_slots_with_four_used_fit_the_small_kobra() {
    let mut editor = editor();
    let target = || PlateTarget::from(plate_id("p2"));
    let choose = || Command::SetMachine { plate: target(), machine: machine("kobra_x") };
    let places = (0..7).map(|slot| (SlotIndex(slot), Some(slot))).collect();
    editor.run(person("places", vec![Command::SetFeederPlaces { plate: target(), places }])).expect("accepted");
    let outcome = editor.run(claude("smaller", vec![choose()])).expect("only slots 0, 4, 5 and 6 are used");
    let unused = Problem::UnusedColors {
        plate: plate_id("p2"),
        machine: MachineId("kobra_x".into()),
        slots: [1, 2, 3].map(SlotIndex).to_vec(),
    };
    assert_eq!(outcome.new_problems, std::slice::from_ref(&unused));
    let plate = find(editor.document(), "p2");
    assert_eq!(unused_colors(editor.document(), plate), [1, 2, 3].map(SlotIndex));
    let kept: Vec<Option<u8>> = plate.settings.palette.iter().map(|slot| slot.feeder_place).collect();
    assert_eq!(kept, [Some(0), Some(1), Some(2), None, None, None, None]);
    let [Fix::Run(commands)] = &editor.fixes(&unused)[..] else { panic!("one fix") };
    editor.run(person("clean", commands.clone())).expect("accepted");
    assert_eq!(find(editor.document(), "p2").settings.palette.len(), 4);
    assert!(!editor.problems().iter().any(|problem| problem.code() == "unused_colors"));
    editor.undo(Origin::Person).expect("undone");
    editor.undo(Origin::Claude).expect("undone");

    let fifth = Command::SetColorMap { piece: piece_id("s3").into(), colors: map(&[(3, 1)]) };
    editor.run(person("fifth", vec![fifth])).expect("accepted");
    let error = editor.run(claude("smaller", vec![choose()])).expect_err("five used");
    let ErrorKind::TooManyColors { colors, places, .. } = *error.kind else { panic!("{error}") };
    assert_eq!((colors, places), (5, 4));
    let into = BTreeMap::from([(SlotIndex(4), SlotIndex(0))]);
    let merge = Command::MergeColors { plate: target(), into };
    editor.run(claude("merge", vec![merge, choose()])).expect("merging is enough");
    let copy = Command::CopySettings { from: target(), to: vec![plate_id("p1").into()], what: vec![Copied::Machine] };
    editor.run(claude("copy", vec![copy])).expect("same machine");
}

#[test]
fn a_new_machine_keeps_only_places_with_the_same_name() {
    let mut editor = editor();
    let places = BTreeMap::from([(SlotIndex(0), Some(1)), (SlotIndex(1), Some(3))]);
    let target = || PlateTarget::from(plate_id("p1"));
    editor
        .run(person(
            "machine",
            vec![
                Command::SetFeederPlaces { plate: target(), places },
                Command::SetMachine { plate: target(), machine: machine("kobra_x7") },
            ],
        ))
        .expect("accepted");
    let palette = &find(editor.document(), "p1").settings.palette;
    assert_eq!((palette[0].feeder_place, palette[1].feeder_place), (Some(1), None));
    let places = BTreeMap::from([(SlotIndex(0), Some(7))]);
    let error = editor.run(person("place", vec![Command::SetFeederPlaces { plate: target(), places }]));
    assert_eq!(error.expect_err("refused").kind.code(), "no_such_place");
}

#[test]
fn an_old_revision_is_refused_only_when_it_touches_newer_items() {
    let mut editor = editor();
    let base = editor.revision();
    editor.run(person("move", vec![drag("s1", 5.0)])).expect("accepted");
    editor
        .run(person("remove", vec![Command::RemovePieces { pieces: vec![piece_id("s2").into()] }]))
        .expect("accepted");
    let before = editor.document().clone();

    editor.run(claude("other plate", vec![set(plate_id("p2"), "brim_width", "5")]).based_on(base)).expect("unrelated");
    editor.run(claude("same plate", vec![set(plate_id("p1"), "brim_width", "5")]).based_on(base)).expect("unrelated");
    editor.undo(Origin::Claude).expect("own");
    editor.undo(Origin::Claude).expect("own");
    assert_eq!(*editor.document(), before);

    let moved = editor.run(claude("move", vec![drag("s1", 7.0)]).based_on(base)).expect_err("stale");
    let ErrorKind::Stale { conflicts, .. } = &*moved.kind else { panic!("{moved}") };
    assert_eq!(conflicts.len(), 1);
    assert_eq!((&conflicts[0].item, conflicts[0].origin), (&Item::Piece(piece_id("s1")), Origin::Person));
    assert_eq!(conflicts[0].label, "move");
    assert_eq!(moved.fixes, [Fix::ReadAgain { since: base }]);

    let removed = editor.run(claude("move", vec![drag("s2", 7.0)]).based_on(base)).expect_err("stale");
    assert_eq!(removed.kind.code(), "stale");
    assert_eq!(editor.run(claude("move", vec![drag("s2", 7.0)])).expect_err("gone").kind.code(), "not_found");

    let whole = claude("remove", vec![Command::RemovePlate { plate: plate_id("p1").into() }]).based_on(base);
    assert_eq!(editor.run(whole).expect_err("stale").kind.code(), "stale");

    let arrange = claude("arrange", vec![set(plate_id("p1"), "brim_width", "1")]).based_on(base);
    let arrange = arrange.depending_on([Item::Pieces(plate_id("p1"))]);
    assert_eq!(editor.run(arrange).expect_err("stale").kind.code(), "stale");
    assert_eq!(*editor.document(), before);
}

#[test]
fn claude_undo_stops_at_work_a_person_did_later() {
    let mut editor = editor();
    let original = editor.document().clone();
    let start = editor.revision();
    editor.run(claude("first", vec![rename("p1", "A")])).expect("accepted");
    editor.run(claude("second", vec![rename("p2", "B")])).expect("accepted");
    let after_first = editor.undo_steps().nth(1).expect("first").revision;
    editor.run(person("hers", vec![rename("p3", "C")])).expect("accepted");
    let before = editor.document().clone();

    let error = editor.undo(Origin::Claude).expect_err("blocked");
    let ErrorKind::ChangedSince { step, since } = &*error.kind else { panic!("{error}") };
    assert_eq!((step.label.as_str(), since.len(), since[0].label.as_str()), ("second", 1, "hers"));
    assert_eq!(error.fixes, [Fix::Restore { revision: after_first }]);
    assert_eq!(*editor.document(), before);

    let outcome = editor.restore(Origin::Claude, after_first).expect("told otherwise");
    assert_eq!(outcome.steps.len(), 2);
    assert_eq!(find(editor.document(), "p2").label, "p2");
    assert_eq!(find(editor.document(), "p1").label, "A");
    editor.restore(Origin::Claude, start).expect("all of it");
    assert_eq!(*editor.document(), original);
}

#[test]
fn claude_does_not_repeat_what_a_person_undid() {
    let mut editor = editor();
    editor.run(claude("first", vec![rename("p1", "A")])).expect("accepted");
    editor.run(claude("second", vec![rename("p2", "B")])).expect("accepted");
    editor.undo(Origin::Person).expect("latest, whoever made it");
    assert_eq!(editor.redo(Origin::Claude).expect_err("refused").kind.code(), "undone_by_person");
    assert_eq!(editor.undo(Origin::Claude).expect_err("already gone").kind.code(), "undone_by_person");
    assert_eq!(find(editor.document(), "p1").label, "A");
    editor.undo_latest(Origin::Claude).expect("told otherwise");
    assert_eq!(find(editor.document(), "p1").label, "p1");
    editor.redo(Origin::Claude).expect("its own undo");
    editor.redo(Origin::Person).expect("her own undo");
    assert_eq!(find(editor.document(), "p2").label, "B");
}

#[test]
fn a_drag_is_one_step_even_when_claude_works_elsewhere() {
    let mut editor = editor();
    let original = editor.document().clone();
    editor.hold([Item::Piece(piece_id("s1"))]);
    let frame = |editor: &mut Editor, x: f64| {
        editor.run(person("drag", vec![drag("s1", x)]).in_gesture(GestureId(4))).expect("accepted")
    };
    for x in 0..50 {
        frame(&mut editor, f64::from(x));
    }
    let memory = editor.history_memory();
    let base = editor.revision();
    editor.run(claude("elsewhere", vec![rename("p2", "B")])).expect("accepted");
    for x in 50..100 {
        frame(&mut editor, f64::from(x));
    }
    assert_eq!(editor.undo_steps().count(), 2);
    assert!(editor.history_memory() < 3 * memory);
    assert_eq!(editor.restore(Origin::Person, base).expect_err("inside the drag").kind.code(), "unknown_revision");

    let repaint = Command::ApplyPaint {
        object: ObjectTarget::OfPiece(piece_id("s1").into()),
        part: PartId("t1".into()).into(),
        paint: paint("4"),
        colors: BTreeSet::from([ColorId(1)]),
    };
    let remove = Command::RemovePlate { plate: plate_id("p1").into() };
    for command in [drag("s1", 0.0), repaint, remove] {
        let error = editor.run(claude("same piece", vec![command])).expect_err("busy");
        assert_eq!((error.kind.code(), error.fixes), ("person_busy", vec![Fix::RetryWhenReleased]));
    }
    editor.run(claude("neighbour", vec![drag("s2", 1.0)])).expect("not held");
    editor.release();
    editor.run(claude("after", vec![drag("s1", 0.0)])).expect("released");
    for _ in 0..4 {
        editor.undo(Origin::Person).expect("step");
    }
    assert_eq!(*editor.document(), original);
    assert_eq!(editor.undo(Origin::Person).expect_err("empty").kind.code(), "nothing_to_undo");
}

#[test]
fn a_released_gesture_does_not_grow() {
    let mut editor = editor();
    let typing = |label: &str| person("rename", vec![rename("p1", label)]).in_gesture(GestureId(1));
    editor.run(typing("K")).expect("accepted");
    editor.run(typing("Ke")).expect("accepted");
    assert_eq!(editor.undo_steps().count(), 1);
    editor.release();
    editor.run(typing("Ken")).expect("accepted");
    assert_eq!(editor.undo_steps().count(), 2);
}

#[test]
fn pausing_refuses_claude_and_not_the_person() {
    let mut editor = editor();
    editor.run(claude("before", vec![rename("p1", "A")])).expect("accepted");
    editor.pause_claude(true);
    assert_eq!(editor.run(claude("no", vec![rename("p1", "B")])).expect_err("paused").kind.code(), "claude_paused");
    assert_eq!(editor.undo(Origin::Claude).expect_err("paused").kind.code(), "claude_paused");
    editor.run(person("yes", vec![rename("p1", "C")])).expect("accepted");
}

#[test]
fn a_failed_batch_names_the_command_and_changes_nothing() {
    let mut editor = editor();
    let before = editor.document().clone();
    let error = editor
        .run(claude("half", vec![rename("p1", "A"), set(plate_id("p1"), "brim_widht", "5"), rename("p2", "B")]))
        .expect_err("refused");
    assert_eq!((error.command, error.kind.code()), (Some(1), "unknown_setting"));
    let Fix::UseSetting(keys) = &error.fixes[0] else { panic!("{error}") };
    assert_eq!(keys[0], "brim_width");
    assert_eq!(*editor.document(), before);
    assert_eq!((editor.revision(), editor.undo_steps().count()), (Revision(1), 0));
}

#[test]
fn copying_settings_reaches_only_the_chosen_plates() {
    let mut editor = editor();
    editor.run(person("layer", vec![set(plate_id("p1"), "layer_height", "0.16")])).expect("accepted");
    let what = vec![Copied::Settings { section: Section::Process, keys: vec!["layer_height".into()] }];
    let copy = Command::CopySettings { from: plate_id("p1").into(), to: vec![plate_id("p3").into()], what };
    editor.run(person("copy", vec![copy])).expect("accepted");
    let value = |id: &str| {
        let used = &find(editor.document(), id).settings.process;
        effective(&editor.document().profiles, used, "layer_height").cloned()
    };
    assert_eq!((value("p3"), value("p2")), (Some(one("0.16")), Some(one("0.2"))));
}

#[test]
fn moving_a_piece_matches_equal_filaments_or_asks_for_a_map() {
    let mut editor = editor();
    let go = |piece: &str, to: &str, color_map| Command::MovePiece {
        piece: piece_id(piece).into(),
        to: Some(plate_id(to).into()),
        transform: None,
        color_map,
    };
    editor.run(person("fits", vec![go("s1", "p3", None)])).expect("white and black exist");
    let error = editor.run(person("does not", vec![go("s2", "p3", None)])).expect_err("no red or blue");
    assert_eq!(error.kind.code(), "no_matching_color");
    editor.run(person("mapped", vec![go("s2", "p3", Some(map(&[(1, 1), (2, 1)])))])).expect("accepted");
    assert_eq!(find(editor.document(), "p3").placements.len(), 2);
}

#[test]
fn a_new_paint_color_must_be_mapped_wherever_the_object_is() {
    let mut editor = editor();
    let object = || ObjectTarget::OfPiece(piece_id("s1").into());
    let apply = || Command::ApplyPaint {
        object: object(),
        part: PartId("t1".into()).into(),
        paint: paint("0C"),
        colors: BTreeSet::from([ColorId(3)]),
    };
    let error = editor.run(claude("paint", vec![apply()])).expect_err("unmapped");
    let mapped = Fix::MapColors { piece: Some(piece_id("s1")), colors: vec![ColorId(3)] };
    assert_eq!((error.kind.code(), error.fixes), ("unmapped_colors", vec![mapped]));
    let separate = Command::Separate { name: Some("alone".into()), placements: vec![piece_id("s1").into()] };
    let colors = Command::SetColorMap { piece: piece_id("s1").into(), colors: map(&[(3, 3)]) };
    let outcome = editor.run(claude("paint one", vec![separate, colors, apply()])).expect("accepted");
    assert_eq!(outcome.plates, [plate_id("p1")]);
    let shared = &editor.document().objects[&ObjectId("o1".into())];
    assert!(shared.parts[0].paint.color.is_empty());
}

#[test]
fn imported_objects_get_new_ids_and_no_link_to_the_open_file() {
    let mut editor = editor();
    let imported = Command::AddObject {
        name: Some("logo".into()),
        object: Box::new(object("o1", vec![part("t1", 2.0, None)])),
        colors: BTreeSet::from([ColorId(1)]),
    };
    let error = editor.run(claude("import", vec![imported.clone()])).expect_err("nowhere");
    assert_eq!(error.kind.code(), "object_not_placed");
    let place = Command::AddPiece {
        name: None,
        plate: Some(plate_id("p3").into()),
        object: ObjectTarget::New("logo".into()),
        transform: at(3.0),
        color_map: map(&[(1, 0)]),
    };
    let outcome = editor.run(claude("import", vec![imported, place])).expect("accepted");
    let Item::Object(id) = &outcome.names["logo"] else { panic!("{outcome:?}") };
    let object = &editor.document().objects[id];
    assert_ne!(object.id, ObjectId("o1".into()));
    assert_eq!((object.parts[0].id.0.as_str(), &object.parts[0].source), ("t8", &None));
    let remove = Command::RemovePieces { pieces: vec![piece_id("s10").into()] };
    editor.run(person("remove", vec![remove])).expect("accepted");
    assert!(!editor.document().objects.contains_key(id));
}

#[test]
fn broken_files_are_repaired_or_reported_and_never_panic() {
    let mut document = document();
    document.plates[1].id = plate_id("p1");
    document.plates[1].placements[0].id = piece_id("s1");
    document.plates[0].placements[0].object = ObjectId("gone".into());
    document.plates[0].placements[1].color_map = map(&[(1, 200)]);
    document.plates[2].settings.process.profile = ProfileId("gone".into());
    let mut editor = Editor::new(document);
    assert_eq!(editor.repaired().len(), 2);
    let codes: BTreeSet<&str> = editor.problems().iter().map(Problem::code).collect();
    assert_eq!(codes, BTreeSet::from(["broken_reference", "unknown_machine", "unmapped_colors"]));
    assert!(editor.run(person("setting", vec![set(plate_id("p3"), "brim_width", "1")])).is_err());
    editor.run(person("remove", vec![Command::RemovePlate { plate: plate_id("p1").into() }])).expect("accepted");
    editor.undo(Origin::Person).expect("undone");
}

#[test]
fn a_typed_purge_stays_when_only_a_temperature_changes() {
    let mut editor = editor();
    let plate = editor.document().plates[0].id.clone();
    let count = editor.document().plates[0].settings.palette.len();
    let typed: Vec<Vec<String>> = (0..count).map(|from| (0..count).map(|to| if from == to { "0" } else { "555" }.to_owned()).collect()).collect();
    let purge = PurgeChange { volumes: Some(typed.clone()), ..PurgeChange::default() };
    editor.run(Batch::new(Origin::Person, "purge", vec![Command::SetPurge { plate: plate.clone().into(), change: purge }])).expect("typed");
    let hotter = |key: &str, value: &str| Command::ChangeSettings {
        plate: plate.clone().into(),
        section: Section::Filament(SlotIndex(1)),
        set: [(key.to_owned(), SettingValue::Many(vec![value.to_owned()]))].into(),
        reset: Vec::new(),
    };
    editor.set_known_settings(["nozzle_temperature".to_owned(), "filament_is_support".to_owned()].into());
    editor.run(Batch::new(Origin::Person, "hotter", vec![hotter("nozzle_temperature", "225")])).expect("hotter");
    assert_eq!(editor.document().plates[0].settings.purge.volumes, typed);
    editor.run(Batch::new(Origin::Person, "support", vec![hotter("filament_is_support", "1")])).expect("support");
    assert_eq!(editor.document().plates[0].settings.purge.volumes[0][1], "");
}

#[test]
fn an_accepted_warning_belongs_to_one_plate_and_never_touches_its_print() {
    let mut editor = editor();
    let plate = editor.document().plates.iter().find(|plate| plate.machine.is_some()).expect("a plate with a printer").clone();
    let acceptance = plate.acceptance("unused_color", "abc").expect("it has a printer");
    let accept = |is_accepted| Command::AcceptWarning { plate: plate.id.clone().into(), acceptance: acceptance.clone(), is_accepted };
    let revision = editor.plate_revision(&plate.id);
    editor.run(person("accept", vec![accept(true), accept(true)])).expect("accepted");
    let own = |editor: &Editor, id: &PlateId| editor.document().plates.iter().find(|own| own.id == *id).expect("a plate").clone();
    let accepted = own(&editor, &plate.id);
    assert_eq!((accepted.accepted.len(), editor.plate_revision(&plate.id)), (1, revision));
    assert!(accepted.has_accepted("unused_color", "abc"));
    assert!(!accepted.has_accepted("unused_color", "abd") && !accepted.has_accepted("setting_unused", "abc"));
    let elsewhere = Plate { machine: machine("another"), ..accepted };
    assert!(!elsewhere.has_accepted("unused_color", "abc"));

    let copy = Command::DuplicatePlate { name: None, plate: plate.id.clone().into(), at: None, label: "copy".into(), with_pieces: true };
    editor.run(person("copy", vec![copy])).expect("copied");
    assert!(editor.document().plates.last().expect("the copy").accepted.is_empty());
    editor.undo(Origin::Person).expect("no copy");
    editor.undo(Origin::Person).expect("not accepted");
    assert!(own(&editor, &plate.id).accepted.is_empty());
    editor.redo(Origin::Person).expect("accepted again");
    editor.run(person("ask again", vec![accept(false)])).expect("taken back");
    assert!(own(&editor, &plate.id).accepted.is_empty());
}
