mod common;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use common::*;
use serde_json::{Value, json};
use slicer_editor::Item;
use slicer_mcp::*;

struct Endless(Arc<AtomicBool>);

impl Slicing for Endless {
    fn slice(&self, _: &SliceRequest, control: &Control) -> Result<SliceResult, Refusal> {
        self.0.store(true, Ordering::Relaxed);
        while !control.is_cancelled() {
            std::thread::sleep(Duration::from_millis(5));
        }
        Err(Refusal::Cancelled)
    }

    fn export(&self, _: &SliceRequest, _: &std::path::Path, _: &Control) -> Result<(), Refusal> {
        Err(Refusal::Cancelled)
    }
}

fn two_files(folder: &Folder) {
    write(&document(2, block([60.0, 40.0, 3.0])), &folder.files().join("first.3mf"));
    write(&document(2, block([50.0, 30.0, 4.0])), &folder.files().join("second.3mf"));
}

fn rename(doc: &str, revision: &Value, label: &str) -> Value {
    json!({"label": label, "doc": doc, "base_rev": revision, "ops": [{"op": "plate", "plate": "p1", "label": label}]})
}

#[test]
fn unsaved_changes_and_hidden_tabs_are_worked_on_as_they_are() {
    let folder = Folder::new();
    two_files(&folder);
    let app = App::new(&folder, Outside::default(), quick());
    let mut claude = Client::new(&folder, true);
    let first = claude.ok("open_document", json!({"path": "first"}));
    claude.ok("edit", rename("d1", &first["rev"], "Mine"));
    claude.ok("open_document", json!({"path": "second"}));
    let tabs = claude.ok("tabs", json!({}));
    assert_eq!(tabs["tabs"], json!([{"doc": "d1", "file": "first.3mf", "unsaved": true}, {"doc": "d2", "file": "second.3mf", "person_sees_it": true}]));
    let hidden = claude.ok("edit", rename("d1", &json!(2), "Still mine"));
    assert_eq!(hidden["plates"][0]["label"], "Still mine");
    assert_eq!(app.with(|workspace| workspace.active().map(|tab| tab.id.clone())), Some("d2".to_owned()));
    let shown = claude.ok("tabs", json!({"do": "show", "doc": "d1", "plate": "p1"}));
    assert_eq!(shown["tabs"][0]["person_sees_it"], true);
    let events = app.with(Workspace::take_events);
    assert!(events.iter().any(|event| matches!(event, WindowEvent::Shown { tab, plate: Some(_) } if tab == "d1")));
    let refused = claude.error("tabs", json!({"do": "close", "doc": "d1"}));
    assert_eq!(refused["error"], "needs_yes");
    assert_eq!(refused["fix"]["ask_in_the_chat_then_repeat_with"]["person_said_yes"], true);
    claude.ok("tabs", json!({"do": "close", "doc": "d2"}));
    let left = claude.ok("save_document", json!({"doc": "d1", "path": "named by claude.3mf"}));
    assert!(left["saved"].as_str().expect("path").ends_with("named by claude.3mf"));
    assert_eq!(claude.ok("tabs", json!({"do": "close", "doc": "d1"}))["tabs"], json!(null));
    assert!(app.with(|workspace| workspace.tabs().is_empty()));
}

#[test]
fn a_yes_in_the_chat_closes_a_tab_with_unsaved_changes() {
    let folder = Folder::new();
    two_files(&folder);
    let app = App::new(&folder, Outside::default(), quick());
    let mut claude = Client::new(&folder, false);
    let first = claude.ok("open_document", json!({"path": "first"}));
    claude.ok("edit", rename("d1", &first["rev"], "Mine"));
    assert_eq!(claude.error("tabs", json!({"do": "close"}))["error"], "needs_yes");
    claude.ok("tabs", json!({"do": "close", "person_said_yes": true}));
    assert!(app.with(|workspace| workspace.tabs().is_empty()));
}

#[test]
fn everything_works_while_a_plate_is_being_sliced() {
    let folder = Folder::new();
    two_files(&folder);
    let started = Arc::new(AtomicBool::new(false));
    let outside = Outside { slicing: Arc::new(Endless(started.clone())), ..Outside::default() };
    let _app = App::new(&folder, outside, quick());
    let mut claude = Client::new(&folder, true);
    let first = claude.ok("open_document", json!({"path": "first", "machine": "kobra_x"}));
    let slicing = claude.start("slice", json!({"targets": ["p1"]}));
    while !started.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(2));
    }
    let start = Instant::now();
    claude.ok("edit", rename("d1", &first["rev"], "During"));
    claude.ok("open_document", json!({"path": "second"}));
    claude.ok("tabs", json!({"do": "show", "doc": "d1"}));
    claude.ok("save_document", json!({"doc": "d1"}));
    claude.ok("tabs", json!({"do": "close", "doc": "d2"}));
    assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    claude.write(&json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": slicing}}));
}

#[test]
fn only_the_piece_in_the_persons_hand_waits() {
    let folder = Folder::new();
    two_files(&folder);
    let app = App::new(&folder, Outside::default(), quick());
    let mut claude = Client::new(&folder, true);
    let first = claude.ok("open_document", json!({"path": "first"}));
    app.with(|workspace| {
        let editor = &mut workspace.tab_mut("d1").expect("tab").editor;
        let piece = editor.document().plates[0].placements[0].id.clone();
        editor.hold([Item::Piece(piece)]);
    });
    let shape = |object: &str, revision: &Value| json!({"label": "x", "base_rev": revision, "ops": [{"op": "shape", "of": [object], "scale": [1.1, 1.1, 1.1]}]});
    assert_eq!(claude.error("edit", shape("o1", &first["rev"]))["error"], "person_busy");
    let other = claude.ok("edit", shape("o2", &first["rev"]));
    claude.ok("open_document", json!({"path": "second"}));
    claude.ok("tabs", json!({"do": "show", "doc": "d1"}));
    app.with(|workspace| workspace.tab_mut("d1").expect("tab").editor.release());
    claude.ok("edit", shape("o1", &other["rev"]));
}

#[test]
fn a_large_file_opened_by_the_person_does_not_hold_claude_back() {
    let folder = Folder::new();
    two_files(&folder);
    let large = folder.files().join("large.3mf");
    write(&document(2, sheet(700)), &large);
    let app = App::new(&folder, Outside::default(), quick());
    let mut claude = Client::new(&folder, true);
    let first = claude.ok("open_document", json!({"path": "first"}));
    app.desk(move |desk| desk.open(large));
    let start = Instant::now();
    claude.ok("edit", rename("d1", &first["rev"], "Meanwhile"));
    claude.ok("tabs", json!({"do": "show", "doc": "d1"}));
    assert!(start.elapsed() < Duration::from_millis(500), "{:?}", start.elapsed());
}

fn old_app(listener: UnixListener) {
    let tools = json!([{"name": "inspect", "description": "Old", "inputSchema": {"type": "object"}}]);
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { return };
        let reader = BufReader::new(stream.try_clone().expect("stream"));
        for line in reader.lines().map_while(Result::ok) {
            let value: Value = serde_json::from_str(&line).expect("JSON");
            let answer = if value.get("hello").is_some() {
                json!({"welcome": {"instance": "old", "version": "0.0.1", "catalog": "an older list"}})
            } else if value.get("catalog").is_some() {
                json!({"catalog": tools})
            } else if let Some(call) = value.get("call") {
                json!({"answer": {"id": call["id"], "failed": false, "data": {"from": "the old version"}, "picture": null}})
            } else {
                continue;
            };
            stream.write_all(format!("{answer}\n").as_bytes()).expect("written");
        }
    }
}

#[test]
fn an_older_app_that_still_runs_after_an_update_keeps_working() {
    let folder = Folder::new();
    let address = Address::inside(&folder.runtime()).expect("address");
    let listener = UnixListener::bind(address.socket()).expect("bound");
    std::thread::spawn(move || old_app(listener));
    let mut claude = Client::new(&folder, true);
    let id = claude.send("tools/list", json!({}));
    let tools = claude.wait(id)["result"]["tools"].clone();
    assert_eq!((tools.as_array().map(Vec::len), &tools[0]["description"]), (Some(1), &json!("Old")));
    assert_eq!(claude.ok("inspect", json!({}))["from"], "the old version");
}
