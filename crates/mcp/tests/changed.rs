mod common;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::*;
use serde_json::{Value, json};
use slicer_guard::Watched;
use slicer_mcp::*;

type Followed = Arc<Mutex<Vec<Watched>>>;

struct Place {
    folder: Folder,
    app: App,
    claude: Client,
    followed: Followed,
    report: Box<dyn Fn(Watched) + Send>,
}

fn place() -> Place {
    let folder = Folder::new();
    write_ours(&document(2, block([60.0, 40.0, 3.0])), &folder.files().join("own.3mf"));
    let app = App::new(&folder, Outside::default(), quick());
    let followed = Followed::default();
    let list = Arc::clone(&followed);
    let report = app.desk(move |desk| -> Box<dyn Fn(Watched) + Send> { Box::new(desk.watch(Box::new(move |files| *list.lock().expect("free") = files.to_vec()))) });
    let mut claude = Client::new(&folder, true);
    claude.ok("open_document", json!({"path": "own"}));
    Place { folder, app, claude, followed, report }
}

fn until(what: &str, mut is_done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !is_done() {
        assert!(started.elapsed() < Duration::from_secs(20), "{what} did not come");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn label(revision: &Value, label: &str) -> Value {
    json!({"label": label, "base_rev": revision, "ops": [{"op": "plate", "plate": "p1", "label": label}]})
}

impl Place {
    fn own(&self) -> PathBuf {
        self.folder.files().join("own.3mf").canonicalize().expect("real")
    }

    fn other_program_saves(&self, path: &Path, height: f32) -> Watched {
        let mut new = document(2, block([60.0, 40.0, height]));
        new.plates[0].label = format!("High {height}");
        write_ours(&new, path);
        Watched { path: path.to_owned(), stamp: Stamp::of(path) }
    }

    fn label(&self) -> String {
        self.app.document().plates[0].label.clone()
    }

    fn told(&self) -> Vec<bool> {
        let events = self.app.with(Workspace::take_events).into_iter();
        events.filter_map(|event| match event {
            WindowEvent::FileTaken { .. } => Some(true),
            WindowEvent::FileChanged { .. } => Some(false),
            _ => None,
        }).collect()
    }
}

#[test]
fn a_new_version_shows_at_once_as_one_step_that_undo_takes_back() {
    let mut place = place();
    let before = place.app.document();
    until("the list", || place.followed.lock().expect("free").iter().any(|own| own.path == place.own()));
    let news = place.other_program_saves(&place.own(), 9.0);
    (place.report)(news.clone());
    until("the new version", || place.label() == "High 9");
    assert_eq!(place.told(), [true]);
    assert!(place.app.with(|workspace| !workspace.active().expect("a tab").is_unsaved()));
    until("the new list", || *place.followed.lock().expect("free") == vec![news.clone()]);
    place.app.with(|workspace| {
        let id = workspace.active().expect("a tab").id.clone();
        workspace.tab_mut(&id).expect("a tab").editor.undo(slicer_editor::Origin::Person).expect("one step");
    });
    assert_eq!(place.app.document(), before);
    let theirs = std::fs::read(place.own()).expect("there");
    let refused = place.claude.error("save_document", json!({"replace": true}));
    assert_eq!(refused["error"], "needs_yes", "the other program's version is only on the disk now");
    let saved = place.claude.ok("save_document", json!({}));
    assert_ne!(saved["saved"], json!(place.own().to_string_lossy()));
    assert_eq!(std::fs::read(place.own()).expect("there"), theirs);
}

#[test]
fn unsaved_changes_and_the_new_version_are_both_kept_until_someone_chooses() {
    let mut place = place();
    let revision = place.claude.ok("inspect", json!({}))["rev"].clone();
    place.claude.ok("edit", label(&revision, "Mine"));
    place.app.with(Workspace::take_events);
    (place.report)(place.other_program_saves(&place.own(), 7.0));
    until("the news", || place.app.with(|workspace| workspace.has_newer("d1")));
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!((place.label().as_str(), place.told()), ("Mine", vec![false]));
    let theirs = std::fs::read(place.own()).expect("there");
    assert!(place.claude.ok("tabs", json!({}))["tabs"][0]["changed_on_disk"].is_string());
    assert_eq!(place.claude.error("save_document", json!({"replace": true}))["error"], "needs_yes");
    assert_eq!(std::fs::read(place.own()).expect("there"), theirs);
    assert_eq!(place.claude.error("tabs", json!({"do": "reload"}))["error"], "needs_yes");
    assert_eq!(place.label(), "Mine");
    place.claude.ok("tabs", json!({"do": "reload", "person_said_yes": true}));
    assert_eq!(place.label(), "High 7");
    place.claude.ok("history", json!({"do": "undo"}));
    assert_eq!(place.label(), "Mine");
    assert_eq!(place.claude.error("save_document", json!({"replace": true}))["error"], "needs_yes");
    assert_eq!(place.claude.error("tabs", json!({"do": "reload"}))["error"], "nothing_newer");
}

#[test]
fn news_wait_for_a_drag_and_a_file_that_changed_again_or_is_broken_is_not_taken() {
    let place = place();
    let hold = |is_held: bool| {
        place.app.with(move |workspace| {
            let id = workspace.active().expect("a tab").id.clone();
            let editor = &mut workspace.tab_mut(&id).expect("a tab").editor;
            let plate = editor.document().plates[0].id.clone();
            if is_held { editor.hold([slicer_editor::Item::Plate(plate)]) } else { editor.release() }
        });
    };
    hold(true);
    (place.report)(place.other_program_saves(&place.own(), 5.0));
    until("the news", || place.app.with(|workspace| workspace.has_newer("d1")));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(place.label(), "Keychains");
    hold(false);
    until("the new version", || place.label() == "High 5");
    let old = place.other_program_saves(&place.own(), 6.0);
    std::fs::write(place.own(), "half a file").expect("written");
    (place.report)(old);
    (place.report)(Watched { path: place.own(), stamp: Stamp::of(&place.own()) });
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(place.label(), "High 5");
}

#[test]
fn an_imported_model_follows_its_file() {
    let mut place = place();
    let path = place.folder.files().join("part.3mf");
    let single = |height: f32| {
        let mut new = document(1, block([20.0, 20.0, height]));
        let first = new.plates[0].placements[0].object.clone();
        new.plates.truncate(1);
        new.plates[0].placements.retain(|placement| placement.object == first);
        new.objects.retain(|id, _| *id == first);
        new.objects.get_mut(&first).expect("there").name = "Follower".into();
        new.units.clear();
        new.unplaced.clear();
        write(&new, &path);
        Watched { path: path.canonicalize().expect("real"), stamp: Stamp::of(&path) }
    };
    single(4.0);
    let revision = place.claude.ok("inspect", json!({}))["rev"].clone();
    place.claude.edit(&revision, json!([{"op": "import", "path": "part.3mf", "plate": "p1"}]));
    let height = |place: &Place| {
        let document = place.app.document();
        let object = document.objects.values().find(|object| object.name == "Follower").expect("imported").clone();
        let shape = document.plates.iter().flat_map(|plate| &plate.placements).find(|placement| placement.object == object.id).expect("placed").transform.0;
        let heights = object.parts[0].mesh.vertices.iter().map(|vertex| (0..3).map(|row| f64::from(vertex[row]) * shape[row * 3 + 2]).sum::<f64>());
        let [low, high] = heights.fold([f64::MAX, f64::MIN], |[low, high], own| [low.min(own), high.max(own)]);
        ((high - low) * 1000.0).round() / 1000.0
    };
    assert_eq!(height(&place), 4.0);
    let models = |place: &Place| {
        let events = place.app.with(Workspace::take_events).into_iter();
        events.filter_map(|event| if let WindowEvent::ModelChanged { is_taken, .. } = event { Some(is_taken) } else { None }).collect::<Vec<_>>()
    };
    models(&place);
    (place.report)(single(8.0));
    let mut told = Vec::new();
    until("the news", || {
        told.extend(models(&place));
        !told.is_empty()
    });
    assert_eq!((told, height(&place)), (vec![false], 4.0));
    assert!(place.claude.ok("tabs", json!({}))["tabs"][0]["models_changed_on_disk"][0]["piece"].is_string());
    place.claude.ok("save_document", json!({"replace": true}));
    (place.report)(single(12.0));
    until("the new shape", || height(&place) == 12.0);
    place.app.with(|workspace| {
        let tab = workspace.tab_mut("d1").expect("a tab");
        tab.editor.undo(slicer_editor::Origin::Person).expect("one step");
    });
    assert_eq!(height(&place), 4.0);
}

#[test]
fn the_person_can_keep_their_version_or_see_both() {
    let mut place = place();
    let revision = place.claude.ok("inspect", json!({}))["rev"].clone();
    place.claude.ok("edit", label(&revision, "Mine"));
    let news = place.other_program_saves(&place.own(), 7.0);
    (place.report)(news.clone());
    until("the news", || place.app.with(|workspace| workspace.has_newer("d1")));
    place.app.with(|workspace| workspace.keep_mine("d1"));
    (place.report)(news);
    std::thread::sleep(Duration::from_millis(200));
    assert!(!place.app.with(|workspace| workspace.has_newer("d1")) && place.label() == "Mine");
    assert_eq!(place.claude.error("save_document", json!({"replace": true}))["error"], "needs_yes");
    (place.report)(place.other_program_saves(&place.own(), 8.0));
    until("the next news", || place.app.with(|workspace| workspace.has_newer("d1")));
    let beside = place.app.with(|workspace| workspace.show_new_version("d1")).expect("a second tab");
    let labels = place.app.with(move |workspace| {
        let found = workspace.tabs().iter().map(|tab| (tab.id == beside, tab.editor.document().plates[0].label.clone(), tab.path.clone(), tab.is_unsaved()));
        found.collect::<Vec<_>>()
    });
    assert_eq!((labels[0].1.as_str(), labels[1].1.as_str(), labels[1].0), ("Mine", "High 8", true));
    assert!(labels[0].2 != labels[1].2 && labels[0].3 && labels[1].3);
}

#[test]
fn a_version_that_cannot_be_opened_is_tried_once() {
    let mut place = place();
    let mut broken = b"PK\x05\x06".to_vec();
    broken.extend([0; 18]);
    std::fs::write(place.own(), broken).expect("written");
    (place.report)(Watched { path: place.own(), stamp: Stamp::of(&place.own()) });
    let rest = place.claude.ok("job", json!({}));
    std::thread::sleep(Duration::from_millis(300));
    for _ in 0..40 {
        let running = place.claude.ok("job", json!({}))["running"].clone();
        assert_eq!(running, json!([]), "{rest}");
    }
    assert_eq!(place.label(), "Keychains");
}

#[test]
fn a_small_model_that_changes_on_disk_stays_in_millimeters() {
    let mut place = place();
    let path = place.folder.files().join("pin.stl");
    let write = |height: f32| {
        let mesh = block([2.0, 1.0, height]);
        let mut bytes = vec![0; 80];
        bytes.extend((mesh.triangles.len() as u32).to_le_bytes());
        for corners in &mesh.triangles {
            bytes.extend([0; 12]);
            corners.iter().flat_map(|corner| mesh.vertices[*corner as usize]).for_each(|value| bytes.extend(value.to_le_bytes()));
            bytes.extend([0; 2]);
        }
        std::fs::write(&path, bytes).expect("written");
        Watched { path: path.canonicalize().expect("real"), stamp: Stamp::of(&path) }
    };
    write(0.5);
    let revision = place.claude.ok("inspect", json!({}))["rev"].clone();
    place.claude.edit(&revision, json!([{"op": "import", "path": "pin.stl", "plate": "p1"}]));
    let size = |place: &Place| -> [f64; 3] {
        let document = place.app.document();
        let object = document.objects.values().find(|object| object.name.contains("pin")).expect("imported").clone();
        let shape = document.plates.iter().flat_map(|plate| &plate.placements).find(|placement| placement.object == object.id).expect("placed").transform.0;
        let along = |row: usize| object.parts[0].mesh.vertices.iter().map(move |vertex| (0..3).map(|own| f64::from(vertex[own]) * shape[own * 3 + row]).sum::<f64>());
        std::array::from_fn(|row| ((along(row).fold(f64::MIN, f64::max) - along(row).fold(f64::MAX, f64::min)) * 100.0).round() / 100.0)
    };
    let before = size(&place);
    assert_eq!(before, [2.0, 1.0, 0.5]);
    place.claude.ok("save_document", json!({"replace": true}));
    (place.report)(write(0.8));
    until("the new shape", || size(&place) != before);
    assert_eq!(size(&place), [2.0, 1.0, 0.8]);
}
