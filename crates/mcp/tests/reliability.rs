mod common;

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use common::*;
use serde_json::{Value, json};
use slicer_editor::Item;
use slicer_mcp::*;

fn random(state: &AtomicU64) -> u64 {
    let mut value = state.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^ (value >> 31)
}

fn number(value: &Value) -> u64 {
    value.as_u64().expect("a number")
}

fn relabel(revision: u64, label: &str) -> Value {
    json!({"label": label, "base_rev": revision, "ops": [{"op": "plate", "plate": "p1", "label": label}]})
}

#[test]
fn both_protocol_versions_and_broken_messages() {
    let (_folder, _app, mut claude) = prepared(1);
    let id = claude.send("server/discover", json!({}));
    let found = claude.wait(id)["result"].clone();
    assert_eq!((&found["resultType"], &found["supportedVersions"][0]), (&json!("complete"), &json!("2026-07-28")));
    assert_eq!(found["_meta"]["io.modelcontextprotocol/serverInfo"]["name"], "slicer");
    let id = claude.send("tools/list", json!({}));
    let listed = claude.wait(id)["result"].clone();
    assert_eq!((listed["tools"].as_array().map(Vec::len), &listed["cacheScope"]), (Some(10), &json!("private")));
    let mut deep = b"{\"jsonrpc\":\"2.0\",\"id\":900,\"method\":\"tools/call\",\"params\":".to_vec();
    deep.extend(std::iter::repeat_n(b'[', 100_000));
    let broken: [&[u8]; 9] = [
        b"",
        b"{",
        b"[]",
        b"7",
        b"\xff\xfe",
        b"{\"jsonrpc\":\"2.0\",\"id\":null,\"method\":\"ping\"}",
        b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":\"x\"}}",
        b"{\"jsonrpc\":\"2.0\",\"id\":5000,\"result\":{}}",
        &deep,
    ];
    broken.into_iter().for_each(|line| claude.raw(line));
    let mut long = vec![b' '; 17 << 20];
    long[0] = b'{';
    claude.raw(&long);
    let id = claude.send("nothing/here", json!({}));
    assert_eq!(claude.wait(id)["error"]["code"], -32601);
    let wrong = json!({"jsonrpc": "2.0", "id": 901, "method": "ping", "params": {"_meta": {"io.modelcontextprotocol/protocolVersion": "1999-01-01"}}});
    claude.write(&wrong);
    assert_eq!(claude.wait(901)["error"]["code"], -32022);
    claude.write(&json!({"jsonrpc": "2.0", "id": 902, "method": "tools/call", "params": {"name": "fly"}}));
    assert_eq!(claude.wait(902)["error"]["code"], -32602);
    let refused = claude.notices.iter().filter(|notice| notice["error"]["code"].is_i64()).count();
    assert_eq!(refused, 7);
    assert_eq!(claude.error("inspect", json!({"what": "everything"}))["error"], "bad_arguments");
    claude.ok("inspect", json!({"what": ["printers"]}));
}

#[test]
fn requests_run_in_the_order_they_were_sent() {
    let (_folder, app, mut claude) = prepared(1);
    claude.ok("open_document", json!({"path": "keychain"}));
    let revision = number(&claude.ok("inspect", json!({}))["rev"]);
    let sent: Vec<u64> =
        (0..200).map(|step| claude.start("edit", relabel(revision + step, &format!("step {step}")))).collect();
    for id in sent {
        let (answer, failed) = claude.end(id);
        assert!(!failed, "{answer}");
    }
    assert_eq!(app.document().plates[0].label, "step 199");
}

#[test]
fn opening_and_editing_can_be_sent_together() {
    let (_folder, app, mut claude) = prepared(1);
    let open = claude.start("open_document", json!({"path": "keychain"}));
    let edit = claude.start("edit", relabel(1, "Together"));
    assert!(!claude.end(open).1);
    assert!(!claude.end(edit).1);
    assert_eq!(app.document().plates[0].label, "Together");
}

#[test]
fn a_repeated_request_is_applied_once() {
    let (_folder, app, mut claude) = prepared(1);
    let opened = claude.ok("open_document", json!({"path": "keychain"}));
    let request = json!({
        "label": "copy", "base_rev": opened["rev"], "request_id": "mine",
        "ops": [{"op": "duplicate_plate", "plate": "p1", "label": "Copy"}],
    });
    let together = [claude.start("edit", request.clone()), claude.start("edit", request.clone())];
    let answers = together.map(|id| claude.end(id).0);
    assert_eq!(answers[0], answers[1]);
    assert_eq!(claude.ok("edit", request.clone()), answers[0]);
    let mut other = Client::new(&_folder, false);
    assert_eq!(other.ok("edit", request.clone()), answers[0]);
    assert_eq!(app.document().plates.len(), 2);
    let mut changed = request;
    changed["label"] = json!("something else");
    assert_eq!(claude.error("edit", changed)["error"], "request_id_reused");
}

fn cut(real: &Path, listener: UnixListener, seed: u64, cuts: Arc<AtomicUsize>) {
    let real = real.to_path_buf();
    let state = Arc::new(AtomicU64::new(seed));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let (Ok(near), Ok(far)) = (stream, UnixStream::connect(&real)) else { return };
            let is_cut = cuts.load(Ordering::Relaxed) > 0;
            let budget = Arc::new(AtomicU64::new(if is_cut { 200 + random(&state) % 6000 } else { u64::MAX }));
            for (mut from, mut to) in [(near.try_clone(), far.try_clone()), (far.try_clone(), near.try_clone())]
                .map(|(from, to)| (from.expect("socket"), to.expect("socket")))
            {
                let (budget, cuts) = (budget.clone(), cuts.clone());
                std::thread::spawn(move || {
                    let mut bytes = [0; 512];
                    while let Ok(count @ 1..) = from.read(&mut bytes) {
                        let left = budget.load(Ordering::Relaxed);
                        let allowed = (count as u64).min(left) as usize;
                        budget.fetch_sub(allowed as u64, Ordering::Relaxed);
                        if to.write_all(&bytes[..allowed]).is_err() {
                            break;
                        }
                        if allowed < count {
                            let _ = cuts
                                .try_update(Ordering::Relaxed, Ordering::Relaxed, |cuts| Some(cuts.saturating_sub(1)));
                            break;
                        }
                    }
                    let _ = from.shutdown(std::net::Shutdown::Both);
                    let _ = to.shutdown(std::net::Shutdown::Both);
                });
            }
        }
    });
}

#[test]
fn connections_cut_at_random_points_lose_and_repeat_nothing() {
    for seed in 0..12 {
        let (folder, app, _direct) = prepared(1);
        let proxy = folder.0.join("proxy");
        let address = Address::inside(&proxy).expect("address");
        let listener = UnixListener::bind(address.socket()).expect("proxy");
        let cuts = Arc::new(AtomicUsize::new(12));
        cut(&folder.runtime().join("app.sock"), listener, seed, cuts.clone());
        let mut claude = Client::with(&["mcp".as_ref(), "--runtime".as_ref(), proxy.as_os_str()], seed % 2 == 0);
        claude.ok("open_document", json!({"path": "keychain"}));
        for step in 0..60 {
            let operations = json!([{"op": "add_plate", "label": format!("plate {step}")}]);
            let ids: Vec<u64> = (0..1 + step % 3)
                .map(|_| claude.start("edit", json!({"label": "add", "base_rev": 1, "ops": operations})))
                .collect();
            for id in ids {
                let (answer, failed) = claude.end(id);
                assert!(!failed, "seed {seed}, step {step}: {answer}");
            }
        }
        let expected: usize = (0..60).map(|step| 1 + step % 3).sum();
        assert_eq!(app.document().plates.len(), 1 + expected, "seed {seed}");
        assert!(cuts.load(Ordering::Relaxed) < 6, "the connection was not cut enough");
    }
}

fn serve(folder: &Folder, files: &[&Path]) -> Child {
    let mut command = Command::new(PROGRAM);
    command.arg("serve").arg("--runtime").arg(folder.runtime()).arg("--allow").arg(folder.files());
    command.arg("--prices").arg(folder.prices()).args(files).stderr(Stdio::null()).spawn().expect("the app starts")
}

fn wait_until(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !check() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn is_ready(folder: &Folder) -> bool {
    Address::inside(&folder.runtime()).is_ok_and(|address| address.connect().is_ok())
}

#[test]
fn a_killed_app_is_reported_and_a_new_one_takes_over() {
    let folder = Folder::new();
    write(&document(1, block([60.0, 40.0, 3.0])), &folder.files().join("keychain.3mf"));
    let mut app = serve(&folder, &[]);
    wait_until("the app listens", || is_ready(&folder));
    let mut claude = Client::new(&folder, true);
    let revision = number(&claude.ok("open_document", json!({"path": "keychain"}))["rev"]);
    let ids: Vec<u64> =
        (0..300).map(|step| claude.start("edit", relabel(revision + step, &format!("step {step}")))).collect();
    let _ = claude.end(ids[0]);
    app.kill().expect("killed");
    app.wait().expect("ended");
    let mut closed = 0;
    for id in ids.into_iter().skip(1) {
        let (answer, failed) = claude.end(id);
        assert!(
            !failed || ["app_closed", "app_restarted", "app_not_available"].contains(&answer["error"].as_str().expect("code")),
            "{answer}"
        );
        closed += usize::from(failed);
    }
    assert!(closed > 0);
    assert_eq!(claude.error("inspect", json!({}))["error"], "app_not_available");
    let mut app = serve(&folder, &[]);
    wait_until("the new app listens", || is_ready(&folder));
    assert_eq!(claude.ok("inspect", json!({}))["open_files"], 0);
    claude.ok("open_document", json!({"path": "keychain"}));
    app.kill().expect("killed");
    app.wait().expect("ended");
}

#[test]
fn a_killed_bridge_leaves_whole_steps_and_a_working_app() {
    let (folder, app, mut claude) = prepared(1);
    claude.ok("open_document", json!({"path": "keychain"}));
    let operations = json!([
        {"op": "add_plate", "label": "first"}, {"op": "add_plate", "label": "second"}, {"op": "add_plate", "label": "third"},
    ]);
    for round in 0..10 {
        let mut bridge = Client::new(&folder, true);
        for _ in 0..20 {
            bridge.start("edit", json!({"label": "three", "base_rev": 1, "ops": operations}));
        }
        std::thread::sleep(Duration::from_millis(round));
        bridge.child.kill().expect("killed");
    }
    claude.ok("inspect", json!({}));
    let document = app.document();
    assert_eq!((document.plates.len() - 1) % 3, 0);
    assert!(document.plates[1..].chunks(3).all(|three| three[0].label == "first" && three[2].label == "third"));
}

#[test]
fn there_is_only_one_app_and_it_receives_the_files() {
    let folder = Folder::new();
    let paths = ["one.3mf", "two.3mf", "three.3mf"].map(|name| folder.files().join(name));
    paths.iter().for_each(|path| write(&document(1, block([60.0, 40.0, 3.0])), path));
    let mut dead = serve(&folder, &[]);
    wait_until("the first app listens", || is_ready(&folder));
    dead.kill().expect("killed");
    dead.wait().expect("ended");
    assert!(folder.runtime().join("app.sock").exists());
    let mut apps: Vec<Child> = paths.iter().map(|path| serve(&folder, &[path.as_path()])).collect();
    let mut claude = Client::new(&folder, true);
    wait_until("one app has every file", || {
        let (seen, failed) = claude.call("inspect", json!({}));
        !failed && seen["other_tabs"].as_array().is_some_and(|tabs| tabs.len() == 2)
    });
    wait_until("the others left", || {
        apps.retain_mut(|app| app.try_wait().expect("app").is_none());
        apps.len() == 1
    });
    let open = |path: &Path| {
        Command::new(PROGRAM).args(["open", "--runtime"]).arg(folder.runtime()).arg(path).output().expect("runs")
    };
    assert!(open(&paths[0]).status.success());
    wait_until("the file is shown", || claude.ok("inspect", json!({}))["file"] == "one.3mf");
    assert!(!open(Path::new("/etc/passwd")).status.success());
    apps[0].kill().expect("killed");
    apps[0].wait().expect("ended");
}

#[test]
fn the_folder_must_be_private() {
    let folder = Folder::new();
    std::fs::create_dir(folder.runtime()).expect("folder");
    std::fs::set_permissions(folder.runtime(), std::fs::Permissions::from_mode(0o755)).expect("permissions");
    assert!(Address::inside(&folder.runtime()).is_err());
    std::fs::set_permissions(folder.runtime(), std::fs::Permissions::from_mode(0o700)).expect("permissions");
    let address = Address::inside(&folder.runtime()).expect("private");
    let Claim::First(_owner) = claim(&address).expect("claimed") else { panic!("already running") };
    let mode = std::fs::metadata(address.socket()).expect("socket").permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    assert!(matches!(claim(&address).expect("asked"), Claim::AlreadyRunning));
}

#[test]
fn the_persons_hand_wins_and_a_pause_stops_changes() {
    let (_folder, app, mut claude) = prepared(1);
    let opened = claude.ok("open_document", json!({"path": "keychain"}));
    let hold = |workspace: &mut Workspace| {
        let id = workspace.active().expect("tab").id.clone();
        let editor = &mut workspace.tab_mut(&id).expect("tab").editor;
        let pieces: Vec<Item> =
            editor.document().plates[0].placements.iter().map(|piece| Item::Piece(piece.id.clone())).collect();
        editor.hold(pieces);
    };
    let release = |workspace: &mut Workspace| {
        let id = workspace.active().expect("tab").id.clone();
        workspace.tab_mut(&id).expect("tab").editor.release();
    };
    app.with(hold);
    let rename = json!([{"op": "rename", "piece": "o1", "name": "held"}]);
    let started = Instant::now();
    assert_eq!(claude.refused(&opened["rev"], rename.clone())["error"], "person_busy");
    assert!(started.elapsed() >= Duration::from_millis(400));
    let waiting = claude.start("edit", json!({"label": "x", "base_rev": opened["rev"], "ops": rename}));
    std::thread::sleep(Duration::from_millis(100));
    app.with(release);
    assert!(!claude.end(waiting).1);
    app.with(|workspace| {
        let id = workspace.active().expect("tab").id.clone();
        workspace.tab_mut(&id).expect("tab").editor.pause_claude(true);
    });
    let refused = claude.refused(&json!(2), json!([{"op": "plate", "plate": "p1", "label": "no"}]));
    assert_eq!(refused["error"], "claude_paused");
    assert_eq!(claude.ok("inspect", json!({}))["claude_paused"], true);
}

struct Slow;

impl Slicing for Slow {
    fn slice(&self, request: &SliceRequest, control: &Control) -> Result<SliceResult, Refusal> {
        let label = &request.document.plates.iter().find(|plate| plate.id == request.plate).expect("plate").label;
        assert_ne!(label, "panic");
        let end = Instant::now() + Duration::from_millis(if label == "forever" { 60_000 } else { 900 });
        while Instant::now() < end {
            if control.is_cancelled() {
                return Err(Refusal::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let warnings = Vec::new();
        Ok(SliceResult {
            details: Default::default(),
            seconds: 60,
            filaments: Vec::new(),
            object_grams: Vec::new(), object_rolls: Vec::new(), waste_causes: Vec::new(),
            first_color: None,
            safe_to_print: true,
            warnings,
        })
    }

    fn export(&self, _: &SliceRequest, _: &Path, _: &Control) -> Result<(), Refusal> {
        Err(Refusal::NotAvailable(Feature::Slicing))
    }
}

#[test]
fn slow_work_becomes_a_job_and_can_be_cancelled() {
    let folder = Folder::new();
    write(&document(1, block([60.0, 40.0, 3.0])), &folder.files().join("keychain.3mf"));
    let _app = App::new(&folder, Outside { slicing: Arc::new(Slow), ..Outside::default() }, hasty());
    let mut patient = Client::new(&folder, true);
    patient.ok("open_document", json!({"path": "keychain"}));
    let whole = patient.ok("slice", json!({}));
    assert_eq!((whole.get("status"), &whole["slices"][0]["plate_minutes"]), (None, &json!(1)));
    assert!(patient.notices.iter().any(|notice| notice["method"] == "notifications/progress"));
    let mut claude = Client::new(&folder, false);
    let opened = claude.ok("open_document", json!({"path": "keychain"}));
    let opened = claude.edit(&opened["rev"], json!([{"op": "plate", "plate": "p1", "label": "again"}]));
    let slice = claude.start("slice", json!({}));
    let asked = Instant::now();
    claude.ok("inspect", json!({}));
    assert!(asked.elapsed() < Duration::from_millis(300));
    let running = claude.end(slice).0;
    assert_eq!(running["status"], "running");
    let job = running["job"].clone();
    let mut waited = claude.ok("job", json!({"id": job}));
    while waited["status"] == "running" {
        waited = claude.ok("job", json!({"id": job}));
    }
    assert_eq!(waited["slices"][0]["plate_minutes"], 1);
    assert_eq!(claude.ok("slice", json!({}))["slices"][0]["plate_minutes"], 1);
    let label = |label: &str| json!([{"op": "plate", "plate": "p1", "label": label}]);
    assert_eq!(claude.ok("inspect", json!({}))["plates"][0]["plate_minutes"], 1);
    let edited = claude.edit(&opened["rev"], label("forever"));
    assert_eq!(claude.ok("inspect", json!({}))["plates"][0].get("plate_minutes"), None);
    let running = claude.ok("slice", json!({}));
    let queued = claude.start("slice", json!({}));
    let listed = claude.ok("job", json!({}));
    assert_eq!(listed["running"].as_array().map(Vec::len), Some(2));
    assert_eq!(claude.error("job", json!({"id": running["job"], "cancel": true}))["error"], "cancelled");
    claude.write(&json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": queued}}));
    wait_until("the queue is empty", || claude.ok("job", json!({}))["running"] == json!([]));
    assert!(!claude.answers.contains_key(&queued));
    claude.edit(&edited["rev"], label("panic"));
    assert_eq!(claude.error("slice", json!({}))["error"], "internal_error");
    claude.ok("inspect", json!({}));
}

#[test]
fn headless_works_without_an_app() {
    let folder = Folder::new();
    write(&document(1, block([60.0, 40.0, 3.0])), &folder.files().join("keychain.3mf"));
    let (files, prices, runtime) = (folder.files(), folder.prices(), folder.runtime());
    let arguments = [
        "mcp".as_ref(),
        "--headless".as_ref(),
        "--runtime".as_ref(),
        runtime.as_os_str(),
        "--allow".as_ref(),
        files.as_os_str(),
        "--prices".as_ref(),
        prices.as_os_str(),
    ];
    let mut claude = Client::with(&arguments, true);
    let opened = claude.ok("open_document", json!({"path": "keychain"}));
    claude.edit(&opened["rev"], json!([{"op": "plate", "plate": "p1", "label": "Night"}]));
    let last = claude.start("save_document", json!({}));
    claude.close();
    assert!(!claude.end(last).1);
    assert!(folder.files().join("keychain_editado.3mf").exists());
}

struct Pipe(std::sync::mpsc::Sender<Vec<u8>>);

impl Write for Pipe {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.send(bytes.to_vec()).map_err(|_| std::io::ErrorKind::BrokenPipe)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_silent_app_and_a_newer_one() {
    let folder = Folder::new();
    let address = Address::inside(&folder.runtime()).expect("address");
    let listener = UnixListener::bind(address.socket()).expect("socket");
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("the bridge connects");
        let tools = json!([{"name": "inspect", "description": "newer", "inputSchema": {"type": "object"}}]);
        let welcome = json!({"welcome": {"instance": "other", "version": "9", "catalog": "newer"}});
        writeln!(stream, "not JSON\n{welcome}\n{}", json!({"catalog": tools})).expect("written");
        let _ = stream.read_to_end(&mut Vec::new());
    });
    let (mut input, reader) = UnixStream::pair().expect("pipe");
    let (sender, output) = std::sync::mpsc::channel();
    let waiting = Waiting { start: Duration::from_secs(1), silence: Duration::from_millis(700), ..Waiting::default() };
    let bridge = Bridge { address, starter: None };
    std::thread::spawn(move || bridge.run(reader, Pipe(sender), waiting));
    let hello = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}});
    let call =
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "inspect", "arguments": {}}});
    writeln!(input, "{hello}\n{call}").expect("written");
    let next = || -> Value {
        let line = output.recv_timeout(Duration::from_secs(10)).expect("a message");
        serde_json::from_slice(&line).expect("JSON")
    };
    assert_eq!(next()["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(next()["method"], "notifications/tools/list_changed");
    let silent = next();
    let text = silent["result"]["content"][0]["text"].as_str().expect("text");
    assert!(silent["result"]["isError"] == true && text.contains("app_not_answering"), "{silent}");
    writeln!(input, "{}", json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"})).expect("written");
    assert_eq!(next()["result"]["tools"][0]["description"], "newer");
}

#[test]
fn an_endless_line_is_refused_and_ends_the_bridge() {
    let folder = Folder::new();
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_slicer-mcp"))
        .args(["mcp", "--headless", "--runtime"])
        .arg(folder.runtime())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("started");
    let mut input = child.stdin.take().expect("input");
    let endless = std::thread::spawn(move || std::io::copy(&mut std::io::repeat(b'x'), &mut input).is_err());
    let mut said = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take().expect("output"), &mut said).expect("text");
    assert!(said.contains("the message is too long"), "{said}");
    child.wait().expect("ended");
    assert!(endless.join().expect("the writer"));
}
