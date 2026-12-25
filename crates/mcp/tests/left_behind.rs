mod common;

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use common::*;
use serde_json::{Value, json};
use slicer_mcp::*;

struct Session(Child);

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn address(folder: &Folder) -> Address {
    Address::inside(&folder.runtime()).expect("an address")
}

fn command(folder: &Folder, role: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_slicer-mcp"));
    command.arg(role).arg("--runtime").arg(folder.runtime()).arg("--allow").arg(folder.files());
    command.arg("--prices").arg(folder.prices()).arg("--state").arg(folder.0.join("state"));
    command
}

fn until(what: &str, mut is_done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !is_done() {
        assert!(started.elapsed() < Duration::from_secs(40), "{what} did not come");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn session(folder: &Folder) -> (Session, Client) {
    let session = Session(command(folder, "serve").stdin(Stdio::null()).spawn().expect("it starts"));
    until("the session", || address(folder).connect().is_ok());
    let mut bridge = command(folder, "mcp");
    bridge.arg("--headless");
    (session, Client::started(bridge, true))
}

fn leave(folder: &Folder, mut session: Session) {
    assert_eq!(hand_over(&address(folder), &[], &[], None, true).expect("handed over"), Handed::TakeOver);
    until("the end of the session", || session.0.try_wait().expect("known").is_some());
}

fn window(folder: &Folder) -> App {
    let Claim::First(owner) = claim(&address(folder)).expect("claimed") else { panic!("somebody is there") };
    let state = folder.0.join("state");
    App::owning(folder, Outside::default(), quick(), owner, move |desk| {
        desk.workspace_mut().keep_recovery(state.join("recovery")).expect("a store");
        if let Err(error) = desk.workspace_mut().take_what_was_left(&state.join("left")) {
            eprintln!("not all was taken: {error}");
        }
        desk.window_is_open();
    })
}

fn edited(claude: &mut Client, file: &str, label: &str) -> Value {
    let opened = claude.ok("open_document", json!({"path": file}));
    claude.ok("edit", json!({"label": label, "doc": opened["doc"], "base_rev": opened["rev"], "ops": [{"op": "plate", "plate": "p1", "label": label}]}));
    opened["doc"].clone()
}

fn labels(app: &App) -> Vec<(String, bool, usize)> {
    app.with(|workspace| workspace.tabs().iter().map(|tab| (tab.editor.document().plates[0].label.clone(), tab.is_unsaved(), tab.editor.undo_steps().count())).collect())
}

fn prepared() -> Folder {
    let folder = Folder::new();
    for name in ["one", "two"] {
        write(&document(2, block([60.0, 40.0, 3.0])), &folder.files().join(format!("{name}.3mf")));
    }
    folder
}

#[test]
fn a_file_deleted_during_the_change_does_not_keep_the_others_away() {
    let folder = prepared();
    let (session, mut claude) = session(&folder);
    edited(&mut claude, "one", "Mine");
    claude.ok("open_document", json!({"path": "two"}));
    leave(&folder, session);
    std::fs::remove_file(folder.files().join("two.3mf")).expect("removed");
    let app = window(&folder);
    assert!(labels(&app).contains(&("Mine".to_owned(), true, 1)), "{:?}", labels(&app));
}

#[test]
fn a_file_changed_during_the_change_is_not_overwritten_and_the_work_stays() {
    let folder = prepared();
    let (session, mut claude) = session(&folder);
    let doc = edited(&mut claude, "one", "Mine");
    leave(&folder, session);
    let path = folder.files().join("one.3mf");
    let mut other = document(2, block([20.0, 20.0, 9.0]));
    other.plates[0].label = "Theirs".to_owned();
    write(&other, &path);
    let theirs = std::fs::read(&path).expect("read");
    let app = window(&folder);
    assert_eq!(labels(&app), [("Mine".to_owned(), true, 1)]);
    let answer = claude.call("save_document", json!({"doc": doc})).0;
    let now = std::fs::read(&path).expect("read");
    assert!(now == theirs, "{answer}");
}

#[test]
fn damaged_leftovers_still_leave_the_work_to_recover() {
    let folder = prepared();
    let (session, mut claude) = session(&folder);
    edited(&mut claude, "one", "First");
    edited(&mut claude, "two", "Second");
    leave(&folder, session);
    for file in std::fs::read_dir(folder.0.join("state/left")).expect("listed").flatten().filter(|file| file.file_name().to_string_lossy().starts_with("d1")) {
        std::fs::write(file.path(), "broken").expect("damaged");
    }
    let app = window(&folder);
    let taken = labels(&app).len();
    let left = app.with(|workspace| workspace.recoverable().len());
    assert_eq!(taken + left, 2, "{:?}", labels(&app));
}
