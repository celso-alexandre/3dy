mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::*;
use serde_json::json;
use slicer_editor::{Batch, Command, Origin};
use slicer_mcp::*;
use slicer_model::{Color, SettingValue, SlotIndex};
use slicer_project::Notice;

fn wait_event(app: &App, wanted: impl Fn(&WindowEvent) -> bool + Send + Clone + 'static) -> WindowEvent {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let wanted = wanted.clone();
        if let Some(event) = app.with(move |workspace| workspace.take_events().into_iter().find(wanted)) {
            return event;
        }
        assert!(Instant::now() < deadline, "the event did not come");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn open(app: &App, path: &Path) -> String {
    let path = path.to_path_buf();
    app.desk(move |desk| desk.open(path));
    match wait_event(app, |event| matches!(event, WindowEvent::Opened { .. } | WindowEvent::OpenFailed { .. })) {
        WindowEvent::Opened { tab, by_person: true, .. } => tab,
        other => panic!("{other:?}"),
    }
}

fn save(app: &App, tab: &str, path: Option<PathBuf>, may_replace: bool) -> WindowEvent {
    let tab = tab.to_owned();
    app.desk(move |desk| desk.save(&tab, path, may_replace));
    let is_end = |event: &WindowEvent| {
        matches!(
            event,
            WindowEvent::Saved { .. } | WindowEvent::SaveFailed { .. } | WindowEvent::SaveNeedsAnswer { .. }
        )
    };
    wait_event(app, is_end)
}

fn label(app: &App, text: &'static str) {
    app.with(move |workspace| {
        let id = workspace.active().expect("tab").id.clone();
        let editor = &mut workspace.tab_mut(&id).expect("tab").editor;
        let plate = editor.document().plates[0].id.clone().into();
        let command = Command::RenamePlate { plate, label: text.into() };
        editor.run(Batch::new(Origin::Person, text, vec![command])).expect("renamed");
    });
}

fn is_unsaved(app: &App) -> bool {
    app.with(|workspace| workspace.active().expect("tab").is_unsaved())
}

fn undo(app: &App) {
    app.with(|workspace| {
        let id = workspace.active().expect("tab").id.clone();
        workspace.tab_mut(&id).expect("tab").editor.undo(Origin::Person).expect("undone");
    });
}

#[test]
fn opening_then_saving_without_an_edit_changes_nothing() {
    let folder = Folder::new();
    let path = folder.files().join("plain.3mf");
    write(&document(3, block([60.0, 40.0, 3.0])), &path);
    let opened = open_project(&path).expect("opened");
    assert!(!opened.has_project && !opened.editor.document().units.is_empty());
    let entries = |path: &Path| {
        let package = slicer_package::Package::read(path).expect("package");
        let names: Vec<String> = package.entries().map(str::to_owned).collect();
        names.into_iter().map(|name| (package.bytes(&name).expect("entry"), name)).collect::<Vec<_>>()
    };
    let app = App::new(&folder, Outside::default(), quick());
    let tab = open(&app, &path);
    let copy = folder.files().join("copy.3mf");
    assert!(matches!(save(&app, &tab, Some(copy.clone()), false), WindowEvent::Saved { .. }));
    assert_eq!(entries(&path), entries(&copy));
}

#[test]
fn the_window_and_claude_share_one_document_and_its_history() {
    let folder = Folder::new();
    let path = folder.files().join("shared.3mf");
    write(&document(1, block([60.0, 40.0, 3.0])), &path);
    let app = App::new(&folder, Outside::default(), quick());
    let tab = open(&app, &path);
    let mut claude = Client::new(&folder, true);
    let seen = claude.ok("open_document", json!({"path": "shared"}));
    assert_eq!((&seen["doc"], &seen["was_open"], &seen["unsaved"]), (&json!(tab), &json!(true), &json!(false)));
    claude.edit(&seen["rev"], json!([{"op": "plate", "plate": "p1", "label": "By Claude"}]));
    assert!(is_unsaved(&app));
    undo(&app);
    assert!(!is_unsaved(&app));
    assert_eq!(claude.ok("inspect", json!({}))["unsaved"], false);
    label(&app, "Kept");
    assert!(
        matches!(save(&app, &tab, None, false), WindowEvent::Saved { path, .. } if path != folder.files().join("shared.3mf"))
    );
    assert!(!is_unsaved(&app));
    label(&app, "More");
    undo(&app);
    assert!(!is_unsaved(&app));
    undo(&app);
    assert!(is_unsaved(&app));
    label(&app, "Another way");
    assert!(is_unsaved(&app));
}

#[test]
fn claude_is_reminded_to_save_its_own_changes_and_only_those() {
    let folder = Folder::new();
    write(&document(1, block([60.0, 40.0, 3.0])), &folder.files().join("cross.3mf"));
    let app = App::new(&folder, Outside::default(), quick());
    let mut claude = Client::new(&folder, true);
    let is_reminded = |answer: &serde_json::Value| answer["not_saved"].as_str().is_some_and(|text| text.contains("save_document {doc: d1}"));
    let opened = claude.ok("open_document", json!({"path": "cross", "machine": "kobra_x"}));
    assert!(is_reminded(&opened), "a printer set while opening is a change: {opened}");
    claude.ok("save_document", json!({}));
    let seen = claude.ok("inspect", json!({}));
    assert_eq!(seen["not_saved"], json!(null));
    let edited = claude.edit(&seen["rev"], json!([{"op": "plate", "plate": "p1", "label": "By Claude"}]));
    assert!(is_reminded(&edited), "{edited}");
    assert!(is_reminded(&claude.ok("inspect", json!({}))));
    let undone = claude.ok("history", json!({"do": "undo"}));
    assert_eq!(undone["not_saved"], json!(null));
    label(&app, "By the person");
    assert!(is_unsaved(&app));
    assert_eq!(claude.ok("inspect", json!({}))["not_saved"], json!(null));
}

#[test]
fn saving_asks_before_it_touches_a_file_of_someone_else() {
    let folder = Folder::new();
    let (path, other) = (folder.files().join("one.3mf"), folder.files().join("other.3mf"));
    write_ours(&document(1, block([60.0, 40.0, 3.0])), &path);
    write(&document(1, block([60.0, 40.0, 3.0])), &other);
    let app = App::new(&folder, Outside::default(), quick());
    let tab = open(&app, &path);
    label(&app, "First");
    assert!(matches!(save(&app, &tab, None, false), WindowEvent::Saved { path: saved, .. } if saved == path));
    let asked = save(&app, &tab, Some(other.clone()), false);
    let WindowEvent::SaveNeedsAnswer { question, free_name, .. } = asked else { panic!("{asked:?}") };
    assert_eq!(question, Question::ReplaceFile(other.clone()));
    assert!(!free_name.exists());
    std::thread::sleep(Duration::from_millis(20));
    write(&document(2, block([10.0, 10.0, 3.0])), &path);
    let foreign = std::fs::read(&path).expect("file");
    label(&app, "Second");
    let asked = save(&app, &tab, Some(path.clone()), false);
    let WindowEvent::SaveNeedsAnswer { question, .. } = asked else { panic!("{asked:?}") };
    assert_eq!(question, Question::ChangedOutside(path.clone()));
    let saved = save(&app, &tab, None, false);
    assert!(matches!(&saved, WindowEvent::Saved { path: saved, .. } if *saved != path), "{saved:?}");
    assert_eq!(std::fs::read(&path).expect("file"), foreign);
    open(&app, &other);
    let refused = save(&app, &tab, Some(other), true);
    assert!(matches!(refused, WindowEvent::SaveFailed { error: SaveFailure::OpenInOtherTab, .. }), "{refused:?}");
}

#[test]
fn failures_come_back_with_the_path_and_the_reason() {
    let folder = Folder::new();
    let app = App::new(&folder, Outside::default(), quick());
    let (missing, broken, text) =
        (folder.files().join("no.3mf"), folder.files().join("bad.3mf"), folder.files().join("a.txt"));
    std::fs::write(&broken, "this is not a package").expect("file");
    std::fs::write(&text, "text").expect("file");
    for (path, wanted) in [(missing, "Unreadable"), (broken, "Damaged"), (text, "NotAProject")] {
        let asked = path.clone();
        app.desk(move |desk| desk.open(asked));
        let event = wait_event(&app, |event| matches!(event, WindowEvent::OpenFailed { .. }));
        let WindowEvent::OpenFailed { path: failed, error } = event else { panic!("{event:?}") };
        assert_eq!(failed, path);
        assert!(format!("{error:?}").starts_with(wanted), "{error:?}");
    }
    assert!(app.with(|workspace| workspace.opening().is_empty() && workspace.tabs().is_empty()));
    let good = folder.files().join("good.3mf");
    write(&document(1, block([60.0, 40.0, 3.0])), &good);
    let tab = open(&app, &good);
    let closed = folder.files().join("closed");
    std::fs::create_dir(&closed).expect("folder");
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o500)).expect("permissions");
    let failed = save(&app, &tab, Some(closed.join("x.3mf")), false);
    assert!(matches!(failed, WindowEvent::SaveFailed { error: SaveFailure::File(_), .. }), "{failed:?}");
    assert!(app.with(|workspace| !workspace.active().expect("tab").is_saving()));
    let failed = save(&app, &tab, Some(folder.0.join("nowhere/x.3mf")), false);
    assert!(matches!(failed, WindowEvent::SaveFailed { error: SaveFailure::NoSuchFolder, .. }), "{failed:?}");
    let failed = save(&app, "d99", None, false);
    assert!(matches!(failed, WindowEvent::SaveFailed { error: SaveFailure::Closed, .. }), "{failed:?}");
}

#[test]
fn a_handled_notice_is_gone_for_claude_too() {
    let folder = Folder::new();
    let path = folder.files().join("noticed.3mf");
    write(&document(1, block([60.0, 40.0, 3.0])), &path);
    let app = App::new(&folder, Outside::default(), quick());
    open(&app, &path);
    let mut claude = Client::new(&folder, true);
    app.with(|workspace| {
        let id = workspace.active().expect("tab").id.clone();
        let tab = workspace.tab_mut(&id).expect("tab");
        tab.warnings.clear();
        let object = tab.editor.document().objects.keys().next().expect("piece").clone();
        let found = SettingValue::One("4".into());
        tab.notices = vec![Notice::OverrideChanged {
            object,
            part: None,
            plates: Vec::new(),
            setting: "wall_loops".into(),
            written: None,
            found,
        }];
    });
    let seen = claude.ok("inspect", json!({}));
    assert_eq!(
        (&seen["notices"][0]["notice"], &seen["notices"][0]["setting"]),
        (&json!("OverrideChanged"), &json!("wall_loops"))
    );
    app.with(|workspace| {
        let id = workspace.active().expect("tab").id.clone();
        workspace.tab_mut(&id).expect("tab").notices.remove(0);
    });
    assert_eq!(claude.ok("inspect", json!({})).get("notices"), None);
}

#[test]
fn prices_are_shared_kept_and_put_back_when_they_cannot_be_written() {
    let folder = Folder::new();
    let path = folder.files().join("priced.3mf");
    write(&document(1, block([60.0, 40.0, 3.0])), &path);
    let app = App::new(&folder, Outside::default(), quick());
    open(&app, &path);
    let mut claude = Client::new(&folder, true);
    let material = || PriceFor::Material("PLA".into());
    let seen_at_once = app.desk(move |desk| {
        (1..=50).for_each(|price| desk.set_price(material(), Some(price * 100)));
        desk.workspace().prices().normal("PLA")
    });
    assert_eq!(seen_at_once, Some(5_000));
    assert_eq!(claude.ok("inspect", json!({"what": ["prices"]}))["prices"]["normal_per_kg"]["PLA"], 50.0);
    let deadline = Instant::now() + Duration::from_secs(10);
    while Prices::load(&folder.prices()).expect("read").normal("PLA") != Some(5_000) {
        assert!(Instant::now() < deadline, "the last price is not in the file");
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(Prices::load(&folder.prices()).expect("read").normal("PLA"), Some(5_000));
    std::fs::remove_file(folder.prices()).expect("removed");
    std::fs::create_dir(folder.prices()).expect("a folder in the way");
    let color = Color { red: 1, green: 2, blue: 3, alpha: 255 };
    app.desk(move |desk| desk.set_price(PriceFor::Roll { material: "PLA".into(), color }, Some(700)));
    wait_event(&app, |event| matches!(event, WindowEvent::PricesNotSaved { .. }));
    assert_eq!(app.with(move |workspace| workspace.prices().own("PLA", color)), None);
    let operations =
        json!([{"op": "plate", "plate": "p1", "label": "Together"}, {"op": "price", "material": "PLA", "per_kg": 90}]);
    assert_eq!(claude.refused(&json!(1), operations)["error"], "prices_not_saved");
    assert_eq!(app.with(|workspace| workspace.prices().normal("PLA")), Some(5_000));
    assert_eq!(app.document().plates[0].label, "Keychains");
}

#[test]
fn the_window_thread_never_waits_for_files() {
    let folder = Folder::new();
    let path = folder.files().join("large.3mf");
    write(&document(2, sheet(200)), &path);
    let app = App::new(&folder, Outside::default(), quick());
    let slowest = {
        let mut slowest = Duration::ZERO;
        let mut check = |app: &App| {
            let started = Instant::now();
            app.with(|_| ());
            slowest = slowest.max(started.elapsed());
        };
        let asked = path.clone();
        app.desk(move |desk| desk.open(asked));
        while app.with(|workspace| workspace.tabs().is_empty()) {
            check(&app);
        }
        let mut claude = Client::new(&folder, true);
        claude.start("save_document", json!({"path": "large.3mf", "replace": true, "person_said_yes": true}));
        app.desk(|desk| desk.save("d1", None, false));
        for _ in 0..100 {
            check(&app);
        }
        slowest
    };
    assert!(slowest < Duration::from_millis(250), "{slowest:?}");
    wait_event(&app, |event| matches!(event, WindowEvent::Saved { .. }));
}

#[test]
fn a_file_changed_by_another_program_is_replaced_only_after_a_yes() {
    let folder = Folder::new();
    let path = folder.files().join("asked.3mf");
    write(&document(1, block([60.0, 40.0, 3.0])), &path);
    let _app = App::new(&folder, Outside::default(), quick());
    let mut claude = Client::new(&folder, true);
    let opened = claude.ok("open_document", json!({"path": "asked"}));
    let saved = claude.ok("save_document", json!({}));
    let own = PathBuf::from(saved["saved"].as_str().expect("path"));
    std::fs::write(&own, "written by another program").expect("written");
    claude.edit(&opened["rev"], json!([{"op": "plate", "plate": "p1", "label": "New"}]));
    assert_eq!(claude.error("save_document", json!({"replace": true}))["error"], "needs_yes");
    assert_eq!(std::fs::read(&own).expect("file"), b"written by another program");
    claude.ok("save_document", json!({"replace": true, "person_said_yes": true}));
    assert_ne!(std::fs::read(&own).expect("file"), b"written by another program");
}

#[test]
fn changing_colors_in_the_window_never_leaves_the_purge_blank() {
    let folder = Folder::new();
    let path = folder.files().join("colors.3mf");
    write(&document(4, block([20.0, 20.0, 20.0])), &path);
    let app = App::new(&folder, Outside::default(), quick());
    let tab = open(&app, &path);
    let is_blank = |document: &slicer_model::Document| {
        document.plates.iter().flat_map(|plate| plate.settings.purge.volumes.iter().flatten()).any(|cell| cell.trim().is_empty())
    };
    app.with(move |workspace| {
        let editor = |workspace: &Workspace| workspace.active().expect("tab").editor.document().clone();
        let start = editor(workspace);
        let plate = start.plates[0].id.clone();
        let mut slot = start.plates[0].settings.palette[0].clone();
        slot.color = Color { red: 250, green: 220, blue: 90, alpha: 255 };
        let recolor = slicer_editor::SlotChange { color: Some(slot.color), ..Default::default() };
        let merge = std::collections::BTreeMap::from([(SlotIndex(1), SlotIndex(0))]);
        let palette: Vec<_> = start.plates[0].settings.palette.iter().rev().cloned().collect();
        let bare = vec![Command::ChangeColor { plate: plate.clone().into(), slot: SlotIndex(1), change: recolor.clone() }];
        let draft = workspace.active().expect("tab").editor.dry_run(&Batch::new(Origin::Person, "bare", bare)).expect("valid");
        assert!(is_blank(&draft.document), "the editor alone leaves it blank");
        let steps = [
            vec![Command::ChangeColor { plate: plate.clone().into(), slot: SlotIndex(1), change: recolor.clone() }],
            vec![Command::AddColor { plate: plate.clone().into(), slot }],
            vec![Command::MergeColors { plate: plate.clone().into(), into: merge }],
            vec![Command::SetPalette { plate: plate.clone().into(), palette }],
            vec![
                Command::DuplicatePlate { name: Some("copy".into()), plate: plate.clone().into(), at: None, label: "copy".into(), with_pieces: true },
                Command::ChangeColor { plate: slicer_editor::Target::New("copy".into()), slot: SlotIndex(0), change: recolor },
            ],
        ];
        for commands in steps {
            let before = editor(workspace);
            let name = format!("{:?}", commands[0]);
            let count = commands.len();
            let result = workspace.run(&tab, Batch::new(Origin::Person, "color", commands)).expect("tab");
            let outcome = result.unwrap_or_else(|error| panic!("{name}: {error:?}"));
            assert_eq!(outcome.steps.len(), 1, "{name} {count}");
            assert!(!is_blank(&editor(workspace)), "{name}");
            workspace.tab_mut(&tab).expect("tab").editor.undo(Origin::Person).expect("undone");
            assert!(editor(workspace) == before, "{name}");
            workspace.tab_mut(&tab).expect("tab").editor.redo(Origin::Person).expect("redone");
            assert!(!is_blank(&editor(workspace)));
        }
    });
}
