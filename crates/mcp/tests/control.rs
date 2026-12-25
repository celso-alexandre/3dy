mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use common::*;
use serde_json::{Value, json};
use slicer_mcp::*;

struct Endless {
    begun: AtomicUsize,
    cancelled: AtomicUsize,
}

impl Slicing for Endless {
    fn slice(&self, _: &SliceRequest, control: &Control) -> Result<SliceResult, Refusal> {
        self.begun.fetch_add(1, Ordering::Relaxed);
        control.report("halfway", Some(0.5));
        while !control.is_cancelled() {
            std::thread::sleep(Duration::from_millis(3));
        }
        self.cancelled.fetch_add(1, Ordering::Relaxed);
        Err(Refusal::Cancelled)
    }

    fn export(&self, _: &SliceRequest, _: &std::path::Path, _: &Control) -> Result<(), Refusal> {
        Err(Refusal::Cancelled)
    }
}

fn until(what: &str, mut is_done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !is_done() {
        assert!(started.elapsed() < Duration::from_secs(20), "{what} did not come");
        std::thread::sleep(Duration::from_millis(3));
    }
}

fn started(patience: Patience) -> (Folder, Arc<Endless>, App, Client, Value) {
    let folder = Folder::new();
    write(&document(2, block([60.0, 40.0, 3.0])), &folder.files().join("box.3mf"));
    let engine = Arc::new(Endless { begun: AtomicUsize::new(0), cancelled: AtomicUsize::new(0) });
    let app = App::new(&folder, Outside { slicing: engine.clone(), ..Outside::default() }, patience);
    let mut claude = Client::new(&folder, true);
    let opened = claude.ok("open_document", json!({"path": "box"}));
    let revision = opened["rev"].clone();
    (folder, engine, app, claude, revision)
}

fn events(app: &App) -> Vec<WindowEvent> {
    app.with(Workspace::take_events).into_iter().collect()
}

fn label(revision: &Value, label: &str) -> Value {
    json!({"label": label, "base_rev": revision, "ops": [{"op": "plate", "plate": "p1", "label": label}]})
}

#[test]
fn every_call_begins_and_ends_with_words_and_place() {
    let (_folder, _, app, mut claude, revision) = started(quick());
    let opening = events(&app);
    let began = |events: &[WindowEvent]| events.iter().filter_map(|event| if let WindowEvent::ClaudeBegan(call) = event { Some(call.clone()) } else { None }).collect::<Vec<_>>();
    let ended = |events: &[WindowEvent]| events.iter().filter_map(|event| if let WindowEvent::ClaudeEnded { id, .. } = event { Some(*id) } else { None }).collect::<Vec<_>>();
    let deeds = |events: &[WindowEvent]| events.iter().filter_map(|event| if let WindowEvent::ClaudeDid(deed) = event { Some(deed.clone()) } else { None }).collect::<Vec<_>>();
    assert_eq!(deeds(&opening)[0], Deed { claude: 1, tool: "open_document".into(), tab: Some("d1".into()), file: Some("box.3mf".into()), is_done: true });
    assert!(began(&opening)[0].moves_view);

    claude.ok("edit", label(&revision, "New name"));
    claude.ok("inspect", json!({}));
    claude.ok("tabs", json!({"do": "show", "piece": "s1"}));
    claude.error("edit", label(&json!(99), "Bad"));
    claude.ok("tabs", json!({"do": "close", "person_said_yes": true}));
    let events = events(&app);
    let began = began(&events);
    assert_eq!(began.iter().map(|call| call.id).collect::<Vec<_>>(), ended(&events));
    assert_eq!(began.iter().map(|call| (call.is_change, call.moves_view)).collect::<Vec<_>>(), [(true, false), (false, false), (false, true), (true, false), (true, false)]);
    assert_eq!((began[0].words.as_str(), began[0].tab.as_deref(), began[0].plate.is_some()), ("New name", Some("d1"), true));
    assert!(began[1].label.is_none() && !began[1].words.is_empty());
    assert_eq!(began[2].pieces.len(), 1);
    let deeds = deeds(&events);
    assert_eq!((deeds.len(), deeds[0].file.as_deref(), deeds[0].is_done), (1, Some("box.3mf"), true));
}

#[test]
fn two_chats_are_told_apart_and_each_leaving_is_told() {
    let (folder, _, app, mut claude, _) = started(quick());
    let mut second = Client::new(&folder, true);
    second.ok("inspect", json!({}));
    claude.ok("inspect", json!({}));
    let numbers: Vec<u32> = events(&app).iter().filter_map(|event| if let WindowEvent::ClaudeBegan(call) = event { Some(call.claude) } else { None }).collect();
    assert_eq!(numbers, [1, 2, 1]);
    assert!(app.desk(|desk| desk.claude_now().is_connected));
    second.close();
    let mut left = Vec::new();
    let mut leaving = |app: &App, count: usize| {
        until("the leaving", || {
            left.extend(events(app).into_iter().filter_map(|event| if let WindowEvent::ClaudeLeft { claude } = event { Some(claude) } else { None }));
            left.len() == count
        });
        left.clone()
    };
    assert_eq!(leaving(&app, 1), [2]);
    assert!(app.desk(|desk| desk.claude_now().is_connected));
    claude.close();
    assert_eq!(leaving(&app, 2), [2, 1]);
    assert!(!app.desk(|desk| desk.claude_now().is_connected));
}

#[test]
fn a_long_job_is_shown_until_it_ends_and_the_person_stops_it() {
    let (_folder, engine, app, mut claude, revision) = started(hasty());
    let slicing = claude.start("slice", json!({"targets": ["p1"]}));
    until("Claude's slice", || engine.begun.load(Ordering::Relaxed) == 1);
    std::thread::sleep(Duration::from_millis(700));
    let now = app.desk(|desk| desk.claude_now());
    assert_eq!((now.calls.len(), now.calls[0].tool.as_str(), now.calls[0].share, now.calls[0].is_running, now.calls[0].plate.is_some()), (1, "slice", Some(0.5), true, true));
    let plate = app.document().plates[0].id.clone();
    let own = Control::default();
    let given = own.clone();
    app.desk(move |desk| desk.slice("d1", &plate, given));
    std::thread::sleep(Duration::from_millis(50));
    let before = app.document();

    app.desk(Desk::person_takes_over);
    until("the end of Claude's slice", || engine.cancelled.load(Ordering::Relaxed) == 1);
    until("no calls", || app.desk(|desk| desk.claude_now().calls.is_empty()));
    assert!(!own.is_cancelled(), "the person's own slice goes on");
    assert_eq!(claude.end(slicing).0["error"], "person_took_over");
    let told = claude.ok("inspect", json!({}));
    assert_eq!(told["person_took_over"], true);
    let mut change = label(&revision, "After stop");
    change["request_id"] = json!("same");
    for (tool, arguments) in [
        ("edit", change.clone()),
        ("slice", json!({"targets": ["p1"]})),
        ("history", json!({"do": "undo"})),
        ("tabs", json!({"do": "show"})),
        ("tabs", json!({"do": "close"})),
        ("open_document", json!({"path": "box"})),
        ("save_document", json!({})),
        ("fill_plate", json!({})),
    ] {
        let refused = claude.error(tool, arguments);
        assert!(refused["error"] == "person_took_over" && refused["next"].as_str().is_some_and(|next| next.contains("ask in the chat")), "{refused}");
    }
    claude.ok("tabs", json!({}));
    claude.ok("find_files", json!({}));
    assert_eq!(app.document(), before);
    assert_eq!(claude.error("tabs", json!({"do": "resume"}))["error"], "person_took_over");
    assert!(app.desk(|desk| desk.is_taken_over()));
    claude.ok("tabs", json!({"do": "resume", "person_said_yes": true}));
    assert!(!app.desk(|desk| desk.is_taken_over()));
    claude.ok("edit", change);
    assert_eq!(app.document().plates[0].label, "After stop", "the refusal is not remembered for that request");
    own.cancel();
}

#[test]
fn stopping_in_the_middle_of_many_changes_keeps_whole_steps_and_no_later_ones() {
    let (_folder, _, app, mut claude, revision) = started(quick());
    let first = revision.as_u64().expect("a revision");
    let asked: Vec<u64> = (0..200).map(|step| claude.start("edit", label(&json!(first + step), &format!("n{step}")))).collect();
    std::thread::sleep(Duration::from_millis(30));
    app.desk(Desk::person_takes_over);
    let stopped = app.document();
    let answers: Vec<(Value, bool)> = asked.into_iter().map(|id| claude.end(id)).collect();
    let done = answers.iter().take_while(|(_, failed)| !failed).count();
    assert!(answers[done..].iter().all(|(answer, failed)| *failed && answer["error"] == "person_took_over"));
    assert_eq!(app.document(), stopped);
    let steps = app.with(|workspace| workspace.active().expect("a tab").editor.undo_steps().count());
    assert_eq!(steps, done);
    app.with(|workspace| {
        let tab = workspace.active().expect("a tab").id.clone();
        workspace.tab_mut(&tab).expect("a tab").editor.undo(slicer_editor::Origin::Person).map(drop)
    }).ok();
}

#[test]
fn a_change_that_was_being_prepared_is_not_made_after_the_stop() {
    let (folder, _, app, mut claude, revision) = started(quick());
    write(&document(2, sheet(500)), &folder.files().join("large.3mf"));
    for round in 0..6 {
        let asked = claude.start("edit", json!({"label": "Import", "base_rev": revision, "ops": [{"op": "import", "path": "large.3mf", "plate": "new"}]}));
        until("the work", || app.desk(|desk| desk.claude_now().calls.iter().any(|call| call.is_running)));
        std::thread::sleep(Duration::from_millis(round * 15));
        app.desk(Desk::person_takes_over);
        let before = app.document();
        let (answer, failed) = claude.end(asked);
        assert_eq!(app.document(), before);
        assert_eq!(failed, app.document().plates.len() == 1, "{answer}");
        app.desk(Desk::person_gives_back);
        if !failed {
            break;
        }
        assert_eq!(answer["error"], "person_took_over");
    }
}
