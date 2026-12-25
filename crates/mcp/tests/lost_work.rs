mod common;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::*;
use serde_json::json;
use slicer_editor::{Batch, Command, GestureId, Origin};
use slicer_mcp::*;
use slicer_model::*;

fn wait(what: &str, is_done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !is_done() {
        assert!(Instant::now() < deadline, "{what} did not come");
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn open(app: &App, path: &Path) -> String {
    let path = path.to_path_buf();
    app.desk(move |desk| desk.open(path));
    wait("tab", || app.with(|w| w.active().is_some()));
    app.with(|w| w.active().unwrap().id.clone())
}
fn label(app: &App, text: String, gesture: Option<u64>, origin: Origin) {
    app.with(move |w| {
        let id = w.active().unwrap().id.clone();
        let editor = &mut w.tab_mut(&id).unwrap().editor;
        let plate = editor.document().plates[0].id.clone().into();
        let mut batch = Batch::new(origin, "x", vec![Command::RenamePlate { plate, label: text }]);
        if let Some(g) = gesture { batch = batch.in_gesture(GestureId(g)); }
        editor.run(batch).unwrap();
    });
}
fn is_unsaved(app: &App) -> bool { app.with(|w| w.active().unwrap().is_unsaved()) }
fn names(folder: &Path) -> Vec<String> {
    std::fs::read_dir(folder).unwrap().flatten().map(|f| f.file_name().to_string_lossy().into_owned()).collect()
}
fn keep(app: &App, store: &Path) { let s = store.to_path_buf(); app.with(move |w| w.keep_recovery(s).unwrap()); }

struct Recorder(Arc<Mutex<Vec<Vec<Transform>>>>, bool);
fn spots(plate: &Plate) -> Vec<Transform> { plate.placements.iter().map(|p| p.transform.clone()).collect() }
impl Slicing for Recorder {
    fn slice(&self, r: &SliceRequest, _: &Control) -> Result<SliceResult, Refusal> {
        let plate = r.document.plates.iter().find(|p| p.id == r.plate).unwrap();
        let mut m = Measures::default();
        let grams: f64 = plate.placements.iter().map(|p| m.piece(&r.document.objects[&p.object], p).unwrap().size().iter().product::<f64>() / 1000.0).sum();
        self.0.lock().unwrap().push(spots(plate));
        Ok(SliceResult { details: Default::default(), seconds: 3600, filaments: vec![FilamentUse { slot: SlotIndex(0), grams, wasted_grams: 0.0 }], object_grams: vec![], object_rolls: Vec::new(), waste_causes: Vec::new(), first_color: None, safe_to_print: self.1, warnings: vec!["a warning".into()] })
    }
    fn export(&self, _: &SliceRequest, t: &Path, _: &Control) -> Result<(), Refusal> { std::fs::write(t, "new").unwrap(); Ok(()) }
}

#[test]
fn slice_kept_as_fresh_is_of_another_layout() {
    let mut wrong = Vec::new();
    for size in [[40.0, 40.0, 40.0], [60.0, 40.0, 30.0], [70.0, 25.0, 30.0], [33.0, 57.0, 40.0], [90.0, 35.0, 30.0], [110.0, 70.0, 20.0], [47.0, 29.0, 30.0], [85.0, 52.0, 25.0], [100.0, 45.0, 25.0], [62.0, 22.0, 30.0], [78.0, 41.0, 25.0], [54.0, 33.0, 30.0]] {
        for (arguments, is_control) in [(json!({"tighter": true}), false), (json!({"grams_each": 13}), false), (json!({"grams_each": 13}), true), (json!({"max_hours": 9}), false)] {
            let folder = Folder::new();
            write(&document(1, block(size)), &folder.files().join("cube.3mf"));
            let seen = Arc::new(Mutex::new(Vec::new()));
            let app = App::new(&folder, Outside { slicing: Arc::new(Recorder(seen.clone(), true)), ..Outside::default() }, quick());
            let mut claude = Client::new(&folder, true);
            let opened = claude.ok("open_document", json!({"path": "cube", "machine": "kobra_x"}));
            claude.edit(&opened["rev"], json!([{"op": "remove", "pieces": ["o2"]}]));
            if !is_control { claude.ok("fill_plate", json!({})); }
            claude.ok("fill_plate", arguments.clone());
            let now = spots(&app.document().plates[0]);
            let fresh = app.with(|w| { let t = w.active().unwrap(); let (id, p) = (t.id.clone(), t.editor.document().plates[0].id.clone()); w.slice_of(&id, &p).is_some() });
            let last = seen.lock().unwrap().last().cloned();
            if fresh && last.is_some_and(|sliced| sliced != now) {
                wrong.push((size, arguments, now.len()));
            }
        }
    }
    assert!(wrong.is_empty(), "shown as fresh but another layout was sliced: {wrong:?}");
}

#[test]
fn undo_past_forgotten_history_is_still_unsaved() {
    let folder = Folder::new();
    let path = folder.files().join("a.3mf");
    write(&document(1, block([40.0; 3])), &path);
    let app = App::new(&folder, Outside::default(), quick());
    open(&app, &path);
    let before = app.document();
    for n in 0..1100 { label(&app, format!("n{n}"), None, Origin::Person); }
    app.with(|w| { let id = w.active().unwrap().id.clone(); let e = &mut w.tab_mut(&id).unwrap().editor; while e.undo(Origin::Person).is_ok() {} });
    let after = app.document();
    assert!(after == before || is_unsaved(&app));
}


#[test]
fn a_drag_that_goes_on_after_a_save_is_unsaved() {
    let folder = Folder::new();
    let path = folder.files().join("a.3mf");
    write_ours(&document(1, block([40.0; 3])), &path);
    let app = App::new(&folder, Outside::default(), quick());
    let id = open(&app, &path);
    let shift = |app: &App, x: f64| app.with(move |w| {
        let id = w.active().unwrap().id.clone();
        let e = &mut w.tab_mut(&id).unwrap().editor;
        let p = e.document().plates[0].placements[0].clone();
        let mut t = p.transform.clone(); t.0[9] += x;
        e.run(Batch::new(Origin::Person, "move", vec![Command::SetTransforms { transforms: vec![(p.id.clone().into(), t)] }]).in_gesture(GestureId(7))).unwrap();
    });
    shift(&app, 1.0);
    label(&app, "by claude".into(), None, Origin::Claude);
    let own = id.clone(); let target = path.canonicalize().unwrap();
    app.desk(move |d| d.save(&own, Some(target), true));
    wait("saved", || !is_unsaved(&app));
    let saved = app.document();
    shift(&app, 50.0);
    assert!(app.document() == saved || is_unsaved(&app));
}

#[test]
fn many_colors_are_protected_too() {
    let folder = Folder::new();
    let (path, store) = (folder.files().join("a.3mf"), folder.0.join("store"));
    write(&document(4, block([40.0; 3])), &path);
    let app = App::new(&folder, Outside::default(), quick());
    keep(&app, &store);
    let id = open(&app, &path);
    app.with(move |w| {
        let e = &mut w.tab_mut(&id).unwrap().editor;
        for n in 0..9u8 {
            let plate = e.document().plates[0].id.clone().into();
            e.run(Batch::new(Origin::Person, "c", vec![Command::DuplicatePlate { name: None, plate, at: None, label: format!("p{n}"), with_pieces: true }])).unwrap();
            let last = e.document().plates.last().unwrap().clone();
            for slot in 0..4u8 {
                let c = Color { red: 10 * n + 3, green: 50 * slot, blue: 7 * n, alpha: 255 };
                e.run(Batch::new(Origin::Person, "c", vec![Command::ChangeColor { plate: last.id.clone().into(), slot: SlotIndex(slot), change: slicer_editor::SlotChange { color: Some(c), ..Default::default() } }])).unwrap();
            }
        }
    });
    std::thread::sleep(Duration::from_secs(6));
    assert!(names(&store).iter().any(|n| n.ends_with(".json")), "no recovery copy exists");
    let copy = names(&store).into_iter().find(|name| name.ends_with(".3mf")).unwrap();
    let colors = |document: &Document| document.plates.iter().map(|plate| plate.settings.palette.iter().map(|slot| slot.color).collect::<Vec<_>>()).collect::<Vec<_>>();
    assert_eq!(colors(open_project(&store.join(copy)).unwrap().editor.document()), colors(&app.document()));
}

#[test]
fn one_edit_after_undoing_the_purge_fix_is_protected() {
    let folder = Folder::new();
    let (path, store) = (folder.files().join("a.3mf"), folder.0.join("store"));
    let mut d = document(2, block([40.0; 3]));
    d.plates[0].settings.purge.multiplier = "0.7".into();
    write(&d, &path);
    let app = App::new(&folder, Outside::default(), quick());
    keep(&app, &store);
    open(&app, &path);
    app.with(|w| { let id = w.active().unwrap().id.clone(); w.tab_mut(&id).unwrap().editor.undo(Origin::Person).unwrap(); });
    label(&app, "precious".into(), None, Origin::Person);
    std::thread::sleep(Duration::from_secs(5));
    assert!(names(&store).iter().any(|n| n.ends_with(".json")));
}

#[test]
fn work_kept_while_the_clock_was_wrong_is_still_offered() {
    let folder = Folder::new();
    let store = folder.0.join("store");
    std::fs::create_dir_all(&store).unwrap();
    write(&document(1, block([40.0; 3])), &store.join("a.1.3mf"));
    std::fs::write(store.join("a.json"), r#"{"snapshot":"a.1.3mf","path":"/x/a.3mf","is_own":false,"at":1000,"stamp":null}"#).unwrap();
    let app = App::new(&folder, Outside::default(), quick());
    keep(&app, &store);
    assert_eq!(names(&store).len(), 2, "the only copy was deleted at start");
    assert_eq!(app.with(|w| w.recoverable().len()), 1);
}

#[test]
fn a_recovery_copy_goes_only_after_it_was_offered_and_is_old() {
    let folder = Folder::new();
    let store = folder.0.join("store");
    std::fs::create_dir_all(&store).unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let index = |name: &str, offered: serde_json::Value| {
        std::fs::write(store.join(format!("{name}.1.3mf")), "x").unwrap();
        let index = json!({"snapshot": format!("{name}.1.3mf"), "path": null, "is_own": false, "at": 1000, "stamp": null, "offered": offered});
        std::fs::write(store.join(format!("{name}.json")), index.to_string()).unwrap();
    };
    for number in 0..25 { index(&format!("new{number}"), serde_json::Value::Null); }
    index("lately", json!(now - 24 * 3600));
    index("long ago", json!(now - 40 * 24 * 3600));
    let app = App::new(&folder, Outside::default(), quick());
    keep(&app, &store);
    let left = names(&store);
    assert_eq!(left.iter().filter(|name| name.starts_with("new") && name.ends_with(".json")).count(), 25);
    assert!(!left.iter().any(|name| name.starts_with("long ago")), "{left:?}");
    assert!(left.contains(&"lately.json".to_owned()), "{left:?}");
}

#[test]
fn a_damaged_price_file_does_not_stop_the_app() {
    let folder = Folder::new();
    std::fs::write(folder.prices(), b"default\tPLA\t10,00\n\xff\xfe").unwrap();
    let made = Workspace::new(folder.options(Outside::default())).expect("opens");
    assert_eq!(made.prices().normal("PLA"), Some(1000));
    let kept = made.damaged_prices().expect("the damaged file is kept");
    assert!(std::fs::read(kept).unwrap().ends_with(b"\xff\xfe") && !folder.prices().exists());
}

#[test]
fn an_export_asks_before_it_replaces_a_file() {
    let folder = Folder::new();
    write(&document(1, block([40.0; 3])), &folder.files().join("a.3mf"));
    let old: PathBuf = folder.files().join("a 1.gcode.3mf");
    std::fs::write(&old, "old").unwrap();
    let _app = App::new(&folder, Outside { slicing: Arc::new(Recorder(Default::default(), true)), ..Outside::default() }, quick());
    let mut claude = Client::new(&folder, true);
    claude.ok("open_document", json!({"path": folder.files().join("a.3mf"), "machine": "kobra_x"}));
    claude.error("export", json!({"plate": "p1"}));
    assert_eq!(std::fs::read_to_string(&old).unwrap(), "old");
    let answer = claude.ok("export", json!({"plate": "p1", "person_said_yes": true}));
    assert_eq!((std::fs::read_to_string(&old).unwrap().as_str(), &answer["warnings"][0]), ("new", &json!("a warning")));
}

#[test]
fn a_plate_that_must_not_be_printed_is_not_exported() {
    let folder = Folder::new();
    write(&document(1, block([40.0; 3])), &folder.files().join("a.3mf"));
    let _app = App::new(&folder, Outside { slicing: Arc::new(Recorder(Default::default(), false)), ..Outside::default() }, quick());
    let mut claude = Client::new(&folder, true);
    claude.ok("open_document", json!({"path": folder.files().join("a.3mf"), "machine": "kobra_x"}));
    let answer = claude.error("export", json!({"plate": "p1"}));
    assert_eq!(answer["warnings"][0], "a warning");
    assert!(!folder.files().join("a 1.gcode.3mf").exists());
}

#[test]
fn two_tabs_saved_to_one_new_name_at_once() {
    let folder = Folder::new();
    for name in ["a", "b"] { write(&document(1, sheet(200)), &folder.files().join(format!("{name}.3mf"))); }
    let app = App::new(&folder, Outside::default(), quick());
    let mut claude = Client::new(&folder, true);
    claude.ok("open_document", json!({"path": folder.files().join("a.3mf")}));
    claude.ok("open_document", json!({"path": folder.files().join("b.3mf")}));
    let target = folder.files().join("same.3mf");
    let own = target.clone();
    let id = claude.start("save_document", json!({"doc": "d1", "path": target}));
    app.desk(move |d| d.save("d2", Some(own), false));
    let _ = claude.end(id);
    std::thread::sleep(Duration::from_secs(3));
    let state = app.with(|w| w.tabs().iter().map(|t| (t.path.clone(), t.is_unsaved())).collect::<Vec<_>>());
    assert!(state[0].0 != state[1].0, "{state:?}");
}
