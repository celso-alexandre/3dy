mod common;

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use common::*;
use serde_json::{Value, json};
use slicer_mcp::*;

const PROGRAM: &str = env!("CARGO_BIN_EXE_slicer-mcp");

struct Session(Child);

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn until(what: &str, mut is_done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !is_done() {
        assert!(started.elapsed() < Duration::from_secs(40), "{what} did not come");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn prepared() -> Folder {
    let folder = Folder::new();
    write(&document(2, block([60.0, 40.0, 3.0])), &folder.files().join("box.3mf"));
    folder
}

fn command(folder: &Folder, role: &str) -> Command {
    let mut command = Command::new(PROGRAM);
    command.arg(role).arg("--runtime").arg(folder.runtime()).arg("--allow").arg(folder.files());
    command.arg("--prices").arg(folder.prices()).arg("--state").arg(folder.0.join("state"));
    command.env_remove("WAYLAND_DISPLAY").env_remove("DISPLAY");
    command
}

fn address(folder: &Folder) -> Address {
    Address::inside(&folder.runtime()).expect("an address")
}

fn serve(folder: &Folder) -> Session {
    let session = Session(command(folder, "serve").stdin(Stdio::null()).spawn().expect("it starts"));
    until("the session", || address(folder).connect().is_ok());
    session
}

fn claude(folder: &Folder) -> Client {
    let mut command = command(folder, "mcp");
    command.arg("--headless");
    Client::started(command, true)
}

fn window(folder: &Folder) -> App {
    let address = address(folder);
    let mut owner = None;
    until("the claim", || {
        if let Claim::First(own) = claim(&address).expect("claimed") {
            owner = Some(own);
        }
        owner.is_some()
    });
    let state = folder.0.join("state");
    App::owning(folder, Outside::default(), quick(), owner.expect("owned"), move |desk| {
        desk.workspace_mut().keep_recovery(state.join("recovery")).expect("a store");
        desk.workspace_mut().take_what_was_left(&state.join("left")).expect("read");
        desk.window_is_open();
    })
}

fn label(revision: &Value, label: &str) -> Value {
    json!({"label": label, "base_rev": revision, "ops": [{"op": "plate", "plate": "p1", "label": label}]})
}

fn processes(folder: &Folder) -> usize {
    let wanted = folder.runtime();
    let wanted = wanted.as_os_str().as_encoded_bytes();
    let all = std::fs::read_dir("/proc").expect("processes").flatten();
    let lines = all.filter_map(|process| std::fs::read(process.path().join("cmdline")).ok());
    lines.filter(|line| line.split(|byte| *byte == 0).any(|word| word == wanted) && line.split(|byte| *byte == 0).any(|word| word == b"serve")).count()
}

fn ask_for_window(folder: &Folder) -> Handed {
    hand_over(&address(folder), &[], &[], None, true).expect("handed over")
}

#[test]
fn history_and_drafts_move_to_a_window_elsewhere_and_the_connection_stays() {
    let folder = prepared();
    let session = serve(&folder);
    let mut claude = claude(&folder);
    let opened = claude.ok("open_document", json!({"path": "box"}));
    let first = claude.ok("edit", label(&opened["rev"], "First"));
    let second = claude.ok("edit", label(&first["rev"], "Second"));
    let mut wanted = label(&second["rev"], "Drafted");
    wanted["dry_run"] = json!(true);
    let draft = claude.ok("edit", wanted)["draft"].clone();
    assert_eq!(claude.error("tabs", json!({"do": "show"}))["error"], "no_window");
    assert_eq!(ask_for_window(&folder), Handed::TakeOver);
    let app = window(&folder);
    assert_eq!(app.document().plates[0].label, "Second");
    let applied = claude.ok("edit", json!({"label": "Drafted", "base_rev": second["rev"], "ops": [{"op": "apply_draft", "draft": draft}]}));
    assert_eq!(applied["plates"][0]["label"], "Drafted");
    for expected in ["Second", "First"] {
        claude.ok("history", json!({"do": "undo"}));
        assert_eq!(app.document().plates[0].label, expected);
    }
    claude.ok("history", json!({"do": "undo"}));
    assert!(app.with(|workspace| !workspace.active().expect("a tab").is_unsaved()), "back at the saved file");
    assert!(app.with(|workspace| workspace.recoverable().is_empty()));
    assert_eq!(claude.ok("tabs", json!({"do": "show"}))["tabs"][0]["doc"], "d1");
    drop(session);
}

#[test]
fn everything_is_there_when_the_window_dies_before_it_took_over() {
    let folder = prepared();
    let _session = serve(&folder);
    let mut claude = claude(&folder);
    let opened = claude.ok("open_document", json!({"path": "box"}));
    claude.ok("edit", label(&opened["rev"], "Kept"));
    assert_eq!(ask_for_window(&folder), Handed::TakeOver);
    let lost = claim(&address(&folder));
    drop(lost);
    let app = window(&folder);
    assert_eq!(app.document().plates[0].label, "Kept");
    assert_eq!(app.with(|workspace| workspace.active().expect("a tab").editor.undo_steps().count()), 1);
}

#[test]
fn calls_made_during_the_change_are_answered_once_by_the_new_window() {
    let folder = prepared();
    let _session = serve(&folder);
    let mut claude = claude(&folder);
    let first = claude.ok("open_document", json!({"path": "box"}))["rev"].as_u64().expect("a revision");
    let mut asked = Vec::new();
    for number in 0..10 {
        asked.push(claude.start("edit", label(&json!(first + number), &format!("n{number}"))));
    }
    assert_eq!(ask_for_window(&folder), Handed::TakeOver);
    for number in 10..20 {
        asked.push(claude.start("edit", label(&json!(first + number), &format!("n{number}"))));
    }
    let app = window(&folder);
    for id in asked {
        let (answer, failed) = claude.end(id);
        assert!(!failed, "{answer}");
    }
    assert_eq!(app.document().plates[0].label, "n19");
    assert_eq!(app.with(|workspace| workspace.active().expect("a tab").editor.undo_steps().count()), 20);
}

#[test]
fn starts_at_the_same_moment_give_one_instance_for_all() {
    let folder = prepared();
    let mut first = claude(&folder);
    let mut second = claude(&folder);
    let starts: Vec<Session> = (0..4).map(|_| Session(command(&folder, "serve").stdin(Stdio::null()).spawn().expect("it starts"))).collect();
    let asked = first.start("open_document", json!({"path": "box"}));
    second.ok("tabs", json!({}));
    let (opened, failed) = first.end(asked);
    assert!(!failed, "{opened}");
    second.ok("edit", label(&opened["rev"], "Both"));
    assert_eq!(first.ok("inspect", json!({}))["plates"][0]["label"], "Both");
    until("the others to end", || processes(&folder) == 1);
    let address = address(&folder);
    assert!(matches!(claim(&address).expect("asked"), Claim::AlreadyRunning));
    drop(starts);
    drop((first, second));
    until("the idle session to end", || processes(&folder) == 0);
}

#[test]
fn a_killed_owner_leaves_nothing_in_the_way() {
    let folder = prepared();
    let session = serve(&folder);
    let mut client = claude(&folder);
    let opened = client.ok("open_document", json!({"path": "box"}));
    client.ok("edit", label(&opened["rev"], "Mine"));
    let recovery = folder.0.join("state/recovery");
    until("a copy", || std::fs::read_dir(&recovery).is_ok_and(|files| files.flatten().any(|file| file.path().extension().is_some_and(|end| end == "json"))));
    drop(session);
    assert!(address(&folder).socket().exists());
    let app = window(&folder);
    assert_eq!(app.with(|workspace| workspace.recoverable().len()), 1);
    client.ok("tabs", json!({}));
}

#[test]
fn a_session_does_not_come_back_unseen_after_the_window_was_closed() {
    let folder = prepared();
    let mut claude = claude(&folder);
    let window = Session(command(&folder, "serve").arg("--as-window").stdin(Stdio::null()).spawn().expect("it starts"));
    until("the window", || address(&folder).connect().is_ok());
    claude.ok("open_document", json!({"path": "box"}));
    drop(window);
    let answer = claude.error("tabs", json!({}));
    assert_eq!(answer["error"], "window_closed", "{answer}");
    for (tool, arguments) in [("inspect", json!({})), ("tabs", json!({"do": "list"})), ("find_files", json!({})), ("edit", label(&json!(1), "Late"))] {
        assert_eq!(claude.error(tool, arguments)["error"], "window_closed");
    }
    assert_eq!(processes(&folder), 0);
}

#[test]
fn a_file_opens_at_the_first_try_when_the_window_was_closed_a_while_ago() {
    let folder = prepared();
    let mut claude = claude(&folder);
    let window = Session(command(&folder, "serve").arg("--as-window").stdin(Stdio::null()).spawn().expect("it starts"));
    until("the window", || address(&folder).connect().is_ok());
    claude.ok("open_document", json!({"path": "box"}));
    drop(window);
    until("the end of the window", || processes(&folder) == 0);
    std::thread::sleep(Duration::from_secs(16));
    let asked = claude.start("open_document", json!({"path": "box"}));
    std::thread::sleep(Duration::from_millis(300));
    let _window = Session(command(&folder, "serve").arg("--as-window").stdin(Stdio::null()).spawn().expect("it starts"));
    let (opened, failed) = claude.end(asked);
    assert!(!failed && opened["doc"] == "d1", "{opened}");
}

#[test]
fn without_a_window_nobody_is_said_to_see_the_work() {
    let folder = prepared();
    let mut claude = claude(&folder);
    let opened = claude.ok("open_document", json!({"path": "box"}));
    assert_eq!(opened["person_sees_it"], false);
    assert_eq!(claude.ok("inspect", json!({}))["person_sees_it"], false);
    let tabs = claude.ok("tabs", json!({}));
    assert_eq!((&tabs["tabs"][0]["active"], &tabs["tabs"][0]["person_sees_it"]), (&json!(true), &json!(null)));
}

#[test]
fn each_person_has_an_instance_of_their_own() {
    let (one, other) = (prepared(), prepared());
    let (_first, _second) = (serve(&one), serve(&other));
    let (mut claude_one, mut claude_other) = (claude(&one), claude(&other));
    claude_one.ok("open_document", json!({"path": "box"}));
    assert_eq!(claude_other.ok("tabs", json!({}))["tabs"], json!([]));
    assert_eq!((processes(&one), processes(&other)), (1, 1));
}

#[test]
fn a_question_asked_as_the_owner_dies_is_asked_again_and_a_change_is_not() {
    let folder = prepared();
    let session = serve(&folder);
    let mut client = claude(&folder);
    let opened = client.ok("open_document", json!({"path": "box"}));
    let stopped = Command::new("kill").args(["-STOP", &session.0.id().to_string()]).status().expect("stopped");
    assert!(stopped.success());
    let question = client.start("tabs", json!({}));
    let change = client.start("edit", label(&opened["rev"], "Late"));
    std::thread::sleep(Duration::from_millis(300));
    drop(session);
    let _app = window(&folder);
    let (tabs, failed) = client.end(question);
    assert!(!failed && tabs["tabs"].is_array(), "{tabs}");
    let (answer, failed) = client.end(change);
    assert!(failed && answer["error"] == "app_closed", "{answer}");
}

#[test]
fn a_call_with_ids_of_the_owner_that_died_never_reaches_another_file() {
    let folder = prepared();
    write(&document(1, block([20.0, 20.0, 5.0])), &folder.files().join("other.3mf"));
    let session = serve(&folder);
    let mut client = claude(&folder);
    let opened = client.ok("open_document", json!({"path": "box"}));
    drop(session);
    let app = window(&folder);
    let mut second = claude(&folder);
    second.ok("open_document", json!({"path": "other"}));
    let before = app.document();
    let refused = client.error("edit", label(&opened["rev"], "Wrong file"));
    assert!(refused["error"] == "app_restarted" || refused["error"] == "app_closed", "{refused}");
    assert_eq!(app.document(), before);
    assert_eq!(client.ok("inspect", json!({}))["file"], "other.3mf");
    client.ok("edit", label(&json!(1), "Now on purpose"));
}
