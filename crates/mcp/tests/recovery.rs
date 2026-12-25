mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::*;
use slicer_editor::{Batch, Command, Origin};
use slicer_mcp::{Outside, Recoverable, WindowEvent};

fn names(folder: &Path) -> Vec<String> {
    let files = std::fs::read_dir(folder).expect("the folder").flatten();
    let mut names: Vec<String> = files.map(|file| file.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

fn wait(what: &str, is_done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !is_done() {
        assert!(Instant::now() < deadline, "{what} did not come");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn start(folder: &Folder, store: &Path) -> App {
    let app = App::new(folder, Outside::default(), quick());
    let store = store.to_path_buf();
    app.with(move |workspace| workspace.keep_recovery(store).expect("the store opens"));
    app
}

fn label(app: &App, text: &'static str) {
    app.with(move |workspace| {
        let id = workspace.active().expect("tab").id.clone();
        let editor = &mut workspace.tab_mut(&id).expect("tab").editor;
        let plate = editor.document().plates[0].id.clone().into();
        editor.run(Batch::new(Origin::Person, text, vec![Command::RenamePlate { plate, label: text.into() }])).expect("renamed");
    });
}

fn open(app: &App, path: &Path) {
    let path = path.to_path_buf();
    app.desk(move |desk| desk.open(path));
    wait("the tab", || app.with(|workspace| workspace.active().is_some()));
}

fn found(app: &App) -> Vec<Recoverable> {
    app.with(|workspace| workspace.recoverable().to_vec())
}

fn has_index(store: &Path) -> bool {
    names(store).iter().any(|name| name.ends_with(".json"))
}

fn prepared() -> (Folder, PathBuf, PathBuf) {
    let folder = Folder::new();
    let (path, store) = (folder.files().join("box.3mf"), folder.files().join("store"));
    write(&document(2, block([60.0, 40.0, 3.0])), &path);
    (folder, path, store)
}

#[test]
fn unsaved_work_comes_back_and_the_original_is_not_touched() {
    let (folder, path, store) = prepared();
    let original = std::fs::read(&path).expect("the file");
    let app = start(&folder, &store);
    open(&app, &path);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(names(&store), Vec::<String>::new(), "nothing changed, nothing kept");
    label(&app, "Kept");
    wait("a copy", || has_index(&store));
    let before = app.document();
    drop(app);
    assert_eq!(names(&store).len(), 2);

    let next = Folder::new();
    let app = start(&next, &store);
    let entry = found(&app).remove(0);
    assert_eq!(entry.path.as_deref(), path.canonicalize().ok().as_deref());
    let id = entry.id.clone();
    app.desk(move |desk| desk.restore(&id));
    wait("the restored tab", || app.with(|workspace| workspace.active().is_some()));
    assert_eq!(app.document(), before);
    assert!(app.with(|workspace| workspace.active().expect("tab").is_unsaved()));
    assert_eq!((std::fs::read(&path).expect("the file"), found(&app).len()), (original, 0));
    assert!(has_index(&store), "still kept until it is saved");

    std::fs::write(&path, b"changed by another program").expect("written");
    let target = path.clone();
    app.desk(move |desk| {
        let id = desk.workspace().active().expect("tab").id.clone();
        desk.save(&id, Some(target), false);
    });
    wait("the question", || {
        app.with(|workspace| workspace.take_events().iter().any(|event| matches!(event, WindowEvent::SaveNeedsAnswer { .. })))
    });
    let copy = folder.files().join("copy.3mf");
    app.desk(move |desk| {
        let id = desk.workspace().active().expect("tab").id.clone();
        desk.save(&id, Some(copy), false);
    });
    wait("an empty store after saving", || names(&store).is_empty());
}

#[test]
fn closing_on_purpose_leaves_nothing_behind() {
    let (folder, path, store) = prepared();
    let app = start(&folder, &store);
    for round in 0..6_u64 {
        open(&app, &path);
        label(&app, "Dropped");
        std::thread::sleep(Duration::from_millis(850 + round * 45));
        app.with(|workspace| {
            let id = workspace.active().expect("tab").id.clone();
            workspace.close(&id);
        });
    }
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(names(&store), Vec::<String>::new());
}

#[test]
fn damaged_entries_are_ignored_and_cleaned() {
    let (folder, path, store) = prepared();
    std::fs::create_dir_all(&store).expect("a folder");
    let good = r#"{"snapshot":"a.1.3mf","path":"/x/a.3mf","is_own":false,"at":4000000000,"stamp":null}"#;
    std::fs::copy(&path, store.join("a.1.3mf")).expect("copied");
    for (name, text) in [
        ("a.json", good),
        ("b.json", "{"),
        ("c.json", r#"{"snapshot":"c.1.3mf","at":4000000000}"#),
        ("d.json", r#"{"snapshot":"../box.3mf","at":4000000000}"#),
        ("e.json", r#"{"snapshot":"a.1.3mf","at":4000000000}"#),
        ("f.2.3mf", "half"),
        ("g.partial", "x"),
    ] {
        std::fs::write(store.join(name), text).expect("written");
    }
    let app = start(&folder, &store);
    assert_eq!(found(&app).iter().map(|entry| entry.id.as_str()).collect::<Vec<_>>(), ["a"]);
    assert_eq!(names(&store), ["a.1.3mf", "a.json"]);
    app.with(|workspace| workspace.discard_recovery("a"));
    assert_eq!(names(&store), Vec::<String>::new());
    assert!(path.is_file());
}

#[test]
fn a_copy_is_offered_at_every_start_until_someone_answers() {
    let (folder, path, store) = prepared();
    let app = start(&folder, &store);
    open(&app, &path);
    label(&app, "Kept");
    wait("a copy", || has_index(&store));
    drop(app);
    for _ in 0..2 {
        let next = Folder::new();
        assert!(found(&start(&next, &store))[0].is_new(), "nobody answered yet");
    }
    let next = Folder::new();
    let app = start(&next, &store);
    let id = found(&app)[0].id.clone();
    app.with(move |workspace| workspace.put_off_recovery(&id));
    assert!(!found(&app)[0].is_new());
    drop(app);
    let last = Folder::new();
    let left = found(&start(&last, &store));
    assert_eq!((left.len(), left[0].is_new(), left[0].copy().is_file()), (1, false, true));
}
