#[path = "../../mcp/tests/common/mod.rs"]
mod common;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use common::{Client, Folder, block, document, sheet, write};
use serde_json::{Value, json};
use slicer_links::Failure;

const PROGRAM: &str = env!("CARGO_BIN_EXE_slicer-app");
const SOFTWARE_DRIVER: &str = "/usr/share/vulkan/icd.d/lvp_icd.x86_64.json";

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = Command::new("kill").args(["--", &format!("-{}", self.0.id())]).stderr(Stdio::null()).status();
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Desktop {
    variables: Vec<(&'static str, PathBuf)>,
    _screen: Running,
    folder: Folder,
}

impl Drop for Desktop {
    fn drop(&mut self) {
        let wanted = format!("XDG_RUNTIME_DIR={}", self.folder.runtime().display());
        for process in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
            let variables = std::fs::read(process.path().join("environ")).unwrap_or_default();
            let is_ours = variables.split(|byte| *byte == 0).any(|entry| entry == wanted.as_bytes());
            if is_ours && process.file_name().to_string_lossy().bytes().all(|byte| byte.is_ascii_digit()) {
                let _ = Command::new("kill").arg(process.file_name()).stderr(Stdio::null()).status();
            }
        }
    }
}

impl Desktop {
    fn base(folder: &Folder) -> Vec<(&'static str, PathBuf)> {
        let home = folder.files();
        std::fs::create_dir_all(home.join("Downloads")).expect("a folder");
        std::fs::create_dir_all(folder.runtime()).expect("a folder");
        vec![
            ("HOME", home.clone()),
            ("XDG_CONFIG_HOME", home.join("config")),
            ("XDG_DATA_HOME", home.join("data")),
            ("XDG_CACHE_HOME", home.join("cache")),
            ("XDG_RUNTIME_DIR", folder.runtime()),
            ("VK_DRIVER_FILES", SOFTWARE_DRIVER.into()),
        ]
    }

    fn clean(program: &str, variables: &[(&'static str, PathBuf)]) -> Command {
        let mut command = Command::new(program);
        for name in ["WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DISPLAY", "XAUTHORITY", "DBUS_SESSION_BUS_ADDRESS", "XDG_ACTIVATION_TOKEN"] {
            command.env_remove(name);
        }
        command.envs(variables.iter().cloned()).process_group(0);
        command
    }

    fn private_x11() -> Self {
        let folder = Folder::new();
        let mut variables = Self::base(&folder);
        let mut command = Self::clean("Xvfb", &variables);
        command.args(["-displayfd", "1", "-screen", "0", "1600x1000x24", "-nolisten", "tcp"]);
        let mut screen = command.stdout(Stdio::piped()).stderr(Stdio::null()).spawn().expect("Xvfb is installed");
        let mut number = String::new();
        BufReader::new(screen.stdout.take().expect("output")).read_line(&mut number).expect("a display");
        variables.push(("DISPLAY", format!(":{}", number.trim()).into()));
        Self { variables, _screen: Running(screen), folder }
    }

    fn private_wayland() -> Self {
        let folder = Folder::new();
        let mut variables = Self::base(&folder);
        let mut command = Self::clean("dbus-run-session", &variables);
        command.args(["kwin_wayland", "--virtual", "--width", "1600", "--height", "1000"]);
        command.args(["--no-lockscreen", "--no-global-shortcuts", "--no-kactivities", "--socket", "wayland-7"]);
        let screen = command.stdout(Stdio::null()).stderr(Stdio::null()).spawn().expect("KWin is installed");
        let screen = Running(screen);
        until("the Wayland screen", || folder.runtime().join("wayland-7").exists());
        variables.push(("WAYLAND_DISPLAY", "wayland-7".into()));
        Self { variables, _screen: screen, folder }
    }

    fn private_plasma() -> (Self, Running) {
        let folder = Folder::new();
        let mut variables = Self::base(&folder);
        let mut bus = Self::clean("dbus-daemon", &variables);
        let mut bus = bus.args(["--session", "--nofork", "--print-address"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().expect("D-Bus is installed");
        let mut address = String::new();
        BufReader::new(bus.stdout.take().expect("output")).read_line(&mut address).expect("an address");
        variables.push(("DBUS_SESSION_BUS_ADDRESS", address.trim().into()));
        let mut command = Self::clean("kwin_wayland", &variables);
        command.args(["--virtual", "--width", "1600", "--height", "1000", "--no-lockscreen", "--no-global-shortcuts", "--no-kactivities", "--socket", "wayland-7"]);
        let screen = Running(command.stdout(Stdio::null()).stderr(Stdio::null()).spawn().expect("KWin is installed"));
        until("the Wayland screen", || folder.runtime().join("wayland-7").exists());
        variables.push(("WAYLAND_DISPLAY", "wayland-7".into()));
        (Self { variables, _screen: screen, folder }, Running(bus))
    }

    fn ask_kwin(&self, place: &str, method: &str, words: &[&str]) -> String {
        let mut command = Self::clean("gdbus", &self.variables);
        command.args(["call", "--session", "--dest", "org.kde.KWin", "--object-path", place, "--method", method]).args(words);
        String::from_utf8_lossy(&command.output().expect("gdbus is installed").stdout).into_owned()
    }

    fn is_minimized(&self) -> bool {
        let found = self.ask_kwin("/WindowsRunner", "org.kde.krunner1.Match", &["3dy"]);
        let window = found.split("'0_").nth(1).and_then(|rest| rest.split('\'').next()).unwrap_or_else(|| panic!("no window: {found}"));
        let about = self.ask_kwin("/KWin", "org.kde.KWin.getWindowInfo", &[window]);
        assert!(about.contains("'minimized'"), "{about}");
        about.contains("'minimized': <true>")
    }

    fn file(&self, name: &str) -> PathBuf {
        self.folder.files().join("Downloads").join(name)
    }

    fn quits_when_closed(&self) {
        let folder = self.folder.files().join("config/3dy");
        std::fs::create_dir_all(&folder).expect("a folder");
        let known = std::fs::read_to_string(folder.join("preferences.tsv")).unwrap_or_default();
        std::fs::write(folder.join("preferences.tsv"), format!("{known}stay_when_closed\toff\n")).expect("written");
    }

    fn claude(&self) -> Client {
        let mut command = Self::clean(PROGRAM, &self.variables);
        command.arg("mcp");
        Client::started(command, true)
    }

    fn mouse(&self, arguments: &[&str]) -> String {
        let output = Self::clean("xdotool", &self.variables).args(arguments).output().expect("xdotool is installed");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn window(&self, files: &[&Path]) -> Window {
        let mut command = Self::clean(PROGRAM, &self.variables);
        command.arg("--commands").args(files).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = command.spawn().expect("the app starts");
        let output = BufReader::new(child.stdout.take().expect("output"));
        let (sender, lines) = channel();
        std::thread::spawn(move || output.lines().map_while(Result::ok).try_for_each(|line| sender.send(line)));
        let mut window = Window { child: Running(child), lines };
        let count = files.len();
        window.wait("the files", |state| state.contains(&format!("tabs={count} ")) && state.contains("opening=0"));
        window
    }
}

struct Window {
    child: Running,
    lines: Receiver<String>,
}

fn until(what: &str, mut is_done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !is_done() {
        assert!(Instant::now() < deadline, "{what} did not come");
        std::thread::sleep(Duration::from_millis(50));
    }
}

impl Window {
    fn started(mut command: Command) -> Self {
        let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().expect("the app starts");
        let output = BufReader::new(child.stdout.take().expect("output"));
        let (sender, lines) = channel();
        std::thread::spawn(move || output.lines().map_while(Result::ok).try_for_each(|line| sender.send(line)));
        Self { child: Running(child), lines }
    }

    fn control(&mut self, start: &str) -> String {
        self.say("controls");
        let mut found = None;
        loop {
            let line = self.lines.recv_timeout(Duration::from_secs(40)).expect("the window answers");
            if line == "controls end" {
                return found.unwrap_or_else(|| panic!("no control {start}"));
            }
            let own = line.trim_start_matches("control ").split('|').next().unwrap_or_default();
            if own.starts_with(start) {
                found = Some(own.to_owned());
            }
        }
    }

    fn say(&mut self, line: &str) {
        let input = self.child.0.stdin.as_mut().expect("input");
        writeln!(input, "{line}").and_then(|()| input.flush()).expect("the window reads");
    }

    fn ask(&mut self, line: &str, start: &str) -> String {
        self.say(line);
        loop {
            let answer = self.lines.recv_timeout(Duration::from_secs(40)).expect("the window answers");
            if answer.starts_with(start) {
                return answer;
            }
        }
    }

    fn state(&mut self) -> String {
        self.ask("state", "state")
    }

    fn place(&mut self, name: &str) -> [i32; 2] {
        self.say("controls");
        let mut found = None;
        loop {
            let line = self.lines.recv_timeout(Duration::from_secs(40)).expect("the window answers");
            if line == "controls end" {
                return found.unwrap_or_else(|| panic!("no control {name}"));
            }
            let parts: Vec<&str> = line.trim_start_matches("control ").rsplitn(4, '|').collect();
            if let [_, y, x, own] = parts[..] && own == name {
                found = Some([x.parse().expect("a number"), y.parse().expect("a number")]);
            }
        }
    }

    fn click(&mut self, desktop: &Desktop, name: &str) {
        let [x, y] = self.place(name);
        desktop.mouse(&["mousemove", &x.to_string(), &y.to_string()]);
        std::thread::sleep(Duration::from_millis(150));
        desktop.mouse(&["click", "1"]);
        std::thread::sleep(Duration::from_millis(400));
    }

    fn wait(&mut self, what: &str, wanted: impl Fn(&str) -> bool) -> String {
        let deadline = Instant::now() + Duration::from_secs(40);
        loop {
            let state = self.state();
            if wanted(&state) {
                return state;
            }
            assert!(Instant::now() < deadline, "{what}: {state}");
            std::thread::sleep(Duration::from_millis(60));
        }
    }
}

fn rename(doc: &str, revision: &Value, label: &str) -> Value {
    json!({"label": label, "doc": doc, "base_rev": revision, "ops": [{"op": "plate", "plate": "p1", "label": label}]})
}

fn grow(revision: &Value) -> Value {
    json!({"label": "Maior", "doc": "d1", "base_rev": revision, "ops": [{"op": "shape", "of": ["o1"], "scale": [1.2, 1.2, 1.2]}]})
}

#[test]
#[ignore = "opens the real window on a private virtual screen; needs Xvfb"]
fn claude_starts_the_closed_app() {
    let desktop = Desktop::private_x11();
    write(&document(2, block([60.0, 40.0, 3.0])), &desktop.file("first.3mf"));
    let mut claude = desktop.claude();
    let opened = claude.ok("open_document", json!({"path": "first"}));
    claude.ok("edit", rename("d1", &opened["rev"], "Hello"));
    assert!(!desktop.mouse(&["search", "--class", "threedy"]).trim().is_empty());
    let mut second = desktop.claude();
    assert_eq!(second.ok("tabs", json!({}))["tabs"][0]["unsaved"], true);
}

#[test]
#[ignore = "opens the real window on a private virtual screen; needs KWin"]
fn the_app_starts_even_when_claude_passes_no_display() {
    let mut desktop = Desktop::private_wayland();
    write(&document(2, block([60.0, 40.0, 3.0])), &desktop.file("first.3mf"));
    desktop.variables.retain(|(name, _)| *name != "WAYLAND_DISPLAY");
    let mut claude = desktop.claude();
    let opened = claude.ok("open_document", json!({"path": "first"}));
    claude.ok("edit", rename("d1", &opened["rev"], "Hello"));
}

#[test]
#[ignore = "opens the real window on a private virtual screen; needs Xvfb and xdotool"]
fn claude_works_in_the_window_the_person_is_using() {
    let desktop = Desktop::private_x11();
    let (first, second, large) = (desktop.file("first.3mf"), desktop.file("second.3mf"), desktop.file("large.3mf"));
    write(&document(2, block([160.0, 140.0, 3.0])), &first);
    write(&document(2, block([50.0, 30.0, 4.0])), &second);
    write(&document(2, sheet(1200)), &large);
    let mut window = desktop.window(&[&first, &second]);
    let mut claude = desktop.claude();
    let tabs = claude.ok("tabs", json!({}));
    assert_eq!(tabs["tabs"].as_array().map(Vec::len), Some(2));

    claude.ok("tabs", json!({"do": "show", "doc": "d1", "plate": "p1"}));
    window.wait("the first tab", |state| state.contains("active=1 "));

    let hovers = |window: &mut Window, x: i32, y: i32| {
        desktop.mouse(&["mousemove", &x.to_string(), &y.to_string()]);
        std::thread::sleep(Duration::from_millis(250));
        window.state().contains("hover=Some")
    };
    let places = (3..9).flat_map(|row| (4..12).map(move |column| (column * 100, row * 90)));
    let (x, y) = places.into_iter().find(|(x, y)| hovers(&mut window, *x, *y)).expect("a piece under the mouse");
    desktop.mouse(&["mousedown", "1"]);
    for step in 1..6 {
        desktop.mouse(&["mousemove", &(x + step * 8).to_string(), &(y + step * 4).to_string()]);
        std::thread::sleep(Duration::from_millis(60));
    }
    window.wait("the person's change", |state| state.contains("changed=true"));
    let revision = claude.ok("inspect", json!({"doc": "d1"}))["rev"].clone();
    assert_eq!(claude.error("edit", grow(&revision))["error"], "person_busy");
    let other = claude.ok("inspect", json!({"doc": "d2"}))["rev"].clone();
    claude.ok("edit", rename("d2", &other, "While dragging"));
    claude.ok("tabs", json!({"do": "show", "doc": "d2"}));
    assert!(window.state().contains("active=1 "), "the drag is not interrupted");
    desktop.mouse(&["mouseup", "1"]);
    window.wait("the second tab after the drag", |state| state.contains("active=2 ") && state.contains("While dragging"));
    let revision = claude.ok("inspect", json!({"doc": "d1"}))["rev"].clone();
    let grown = claude.ok("edit", grow(&revision));
    assert_eq!(claude.ok("tabs", json!({}))["tabs"][0]["unsaved"], true, "{grown}");

    claude.ok("tabs", json!({"do": "show", "doc": "d1"}));
    window.wait("the first tab", |state| state.contains("active=1 "));
    window.say("popup");
    window.wait("an open question", |state| !state.contains("popup=none"));
    let revision = claude.ok("inspect", json!({"doc": "d1"}))["rev"].clone();
    claude.ok("edit", rename("d1", &revision, "Behind the question"));
    window.wait("the change behind the question", |state| state.contains("Behind the question"));
    claude.ok("tabs", json!({"do": "show", "doc": "d2"}));
    window.wait("the tab shown past the question", |state| state.contains("active=2 ") && state.contains("popup=none"));

    window.say(&format!("open {}", large.display()));
    let revision = claude.ok("inspect", json!({"doc": "d1"}))["rev"].clone();
    let start = Instant::now();
    claude.ok("edit", rename("d1", &revision, "While opening"));
    assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
    window.wait("the large file", |state| state.contains("tabs=3 ") && state.contains("opening=0"));

    let saved = claude.ok("save_document", json!({"doc": "d1", "path": "named by claude"}));
    assert!(Path::new(saved["saved"].as_str().expect("path")).is_file());
    assert_eq!(claude.error("tabs", json!({"do": "close", "doc": "d2"}))["error"], "needs_yes");
    claude.ok("tabs", json!({"do": "close", "doc": "d2", "person_said_yes": true}));
    window.wait("two tabs", |state| state.contains("tabs=2 "));
    claude.ok("tabs", json!({"do": "close", "doc": "d1"}));
    claude.ok("tabs", json!({"do": "close", "doc": "d3"}));
    window.wait("no tabs", |state| state.contains("tabs=0 "));
    claude.ok("open_document", json!({"path": "second"}));
    window.wait("a tab again", |state| state.contains("tabs=1 ") && state.contains("opening=0"));
}

#[test]
#[ignore = "opens the real window on a private virtual screen; needs KWin"]
fn claude_works_while_the_window_is_minimized() {
    let desktop = Desktop::private_wayland();
    let (first, second) = (desktop.file("first.3mf"), desktop.file("second.3mf"));
    write(&document(2, block([60.0, 40.0, 3.0])), &first);
    write(&document(2, block([50.0, 30.0, 4.0])), &second);
    let mut window = desktop.window(&[&first]);
    let mut claude = desktop.claude();
    claude.ok("tabs", json!({}));
    window.say("minimize");
    std::thread::sleep(Duration::from_secs(2));
    let revision = claude.ok("inspect", json!({}))["rev"].clone();
    for (index, label) in ["One", "Two", "Three"].iter().enumerate() {
        let start = Instant::now();
        claude.ok("edit", rename("d1", &json!(revision.as_u64().expect("rev") + index as u64), label));
        println!("edit while minimized: {:?}", start.elapsed());
        assert!(start.elapsed() < Duration::from_secs(1), "{:?}", start.elapsed());
    }
    claude.ok("open_document", json!({"path": "second"}));
    claude.ok("save_document", json!({"doc": "d1"}));
    window.say("restore");
    window.wait("both tabs", |state| state.contains("tabs=2 ") && state.contains("active=2 "));
    claude.ok("tabs", json!({"do": "show", "doc": "d1"}));
    window.wait("Claude's work", |state| state.contains("Three") && state.contains("changed=false"));
}

#[test]
#[ignore = "opens the real window on a private virtual screen; needs KWin"]
fn a_minimized_window_asks_before_it_closes_with_unsaved_work() {
    let desktop = Desktop::private_wayland();
    let first = desktop.file("first.3mf");
    write(&document(2, block([60.0, 40.0, 3.0])), &first);
    let mut window = desktop.window(&[&first]);
    let mut claude = desktop.claude();
    let revision = claude.ok("inspect", json!({}))["rev"].clone();
    window.say("minimize");
    std::thread::sleep(Duration::from_secs(2));
    claude.ok("edit", rename("d1", &revision, "Unsaved"));
    window.say("close");
    let state = window.wait("the question", |state| state.contains("popup=quit"));
    assert!(state.contains("changed=true"), "{state}");
    std::thread::sleep(Duration::from_secs(1));
    assert!(window.child.0.try_wait().expect("asked").is_none());
    claude.ok("save_document", json!({"doc": "d1"}));
    window.say("close");
    until("the end", || window.child.0.try_wait().expect("asked").is_some());
}

#[test]
#[ignore = "opens the real window on a private virtual screen; needs KWin"]
fn closing_leaves_the_window_in_the_taskbar_and_the_shortcut_brings_it_back() {
    let (desktop, _bus) = Desktop::private_plasma();
    let (first, second) = (desktop.file("first.3mf"), desktop.file("second.3mf"));
    write(&document(2, block([60.0, 40.0, 3.0])), &first);
    write(&document(2, block([50.0, 30.0, 4.0])), &second);
    let mut window = desktop.window(&[&first]);
    let mut claude = desktop.claude();
    let revision = claude.ok("inspect", json!({}))["rev"].clone();
    claude.ok("edit", rename("d1", &revision, "Unsaved"));

    window.say("close");
    until("the window in the taskbar", || desktop.is_minimized());
    let state = window.state();
    assert!(state.contains("popup=none") && state.contains("changed=true") && state.contains("tabs=1 "), "{state}");

    let again = Desktop::clean(PROGRAM, &desktop.variables).stdout(Stdio::null()).stderr(Stdio::null()).status();
    assert!(again.expect("the shortcut runs").success(), "the second start hands over and ends");
    until("the window back", || !desktop.is_minimized());
    let state = window.state();
    assert!(state.contains("changed=true") && state.contains("tabs=1 "), "{state}");

    std::thread::sleep(Duration::from_millis(500));
    window.say("close");
    until("the window in the taskbar again", || desktop.is_minimized());
    claude.ok("open_document", json!({"path": "second"}));
    until("the window Claude works in", || !desktop.is_minimized());

    claude.ok("save_document", json!({"doc": "d1"}));
    std::thread::sleep(Duration::from_millis(500));
    window.say("close");
    until("the window in the taskbar once more", || desktop.is_minimized());
    window.say("close");
    until("the end", || window.child.0.try_wait().expect("asked").is_some());
}

#[test]
#[ignore = "opens the real window on a private virtual screen; needs KWin and dbus-test-tool"]
fn closing_ends_the_app_when_the_session_ends_or_the_person_chose_so() {
    let (desktop, _bus) = Desktop::private_plasma();
    let first = desktop.file("first.3mf");
    write(&document(2, block([60.0, 40.0, 3.0])), &first);
    let mut window = desktop.window(&[&first]);
    let ending = Desktop::clean("dbus-test-tool", &desktop.variables).args(["black-hole", "--name=org.kde.Shutdown"]).spawn().expect("dbus-test-tool is installed");
    let ending = Running(ending);
    std::thread::sleep(Duration::from_millis(500));
    window.say("close");
    until("the end with the session", || window.child.0.try_wait().expect("asked").is_some());
    drop(ending);

    desktop.quits_when_closed();
    let mut window = desktop.window(&[&first]);
    window.say("close");
    until("the end as chosen", || window.child.0.try_wait().expect("asked").is_some());
}

#[test]
#[ignore = "opens the real window on a private virtual screen; needs Xvfb, xdotool and the printer programs"]
fn the_camera_modes_stay_free_after_slicing() {
    let mut desktop = Desktop::private_x11();
    desktop.variables.push(("SLICER_FAKE_ENGINE", "1".into()));
    let first = desktop.file("first.3mf");
    write(&document(2, block([60.0, 40.0, 3.0])), &first);
    let mut window = desktop.window(&[&first]);
    let mut claude = desktop.claude();
    let revision = claude.ok("inspect", json!({}))["rev"].clone();
    claude.ok("edit", json!({"label": "Printer", "base_rev": revision, "ops": [{"op": "plate", "plate": "p1", "machine": "kobra_x"}]}));
    claude.ok("slice", json!({"targets": ["p1"]}));
    window.wait("the slice", |state| state.contains("slicing=None") && !state.contains("sliced=0"));
    for (control, mode) in [("camera move", "mode=Move/"), ("camera select", "mode=Select/")] {
        window.click(&desktop, control);
        window.wait(control, |state| state.contains(mode));
    }
}

#[test]
#[ignore = "opens the real window on a private virtual screen; needs Xvfb and the printer programs"]
fn claude_works_while_the_window_slices() {
    let mut desktop = Desktop::private_x11();
    desktop.variables.push(("SLICER_FAKE_ENGINE", "1".into()));
    let first = desktop.file("first.3mf");
    write(&document(2, block([60.0, 40.0, 3.0])), &first);
    let mut window = desktop.window(&[&first]);
    let mut claude = desktop.claude();
    let revision = claude.ok("inspect", json!({}))["rev"].clone();
    let chosen = json!({"label": "Printer", "base_rev": revision, "ops": [{"op": "plate", "plate": "p1", "machine": "kobra_x"}]});
    claude.ok("edit", chosen);
    window.say("slice");
    window.wait("a running slice", |state| !state.contains("slicing=None"));
    let revision = claude.ok("inspect", json!({}))["rev"].clone();
    let start = Instant::now();
    let labelled = claude.ok("edit", rename("d1", &revision, "During the slice"));
    assert!(start.elapsed() < Duration::from_secs(1), "{labelled}");
    let done = window.wait("the end of the slice", |state| state.contains("slicing=None"));
    assert!(done.contains("During the slice") && !done.contains("sliced=0"), "the changed plate is sliced again by itself: {done}");
    let sliced = claude.ok("slice", json!({"targets": ["p1"]}));
    assert!(sliced["slices"][0]["plate_grams"].as_f64().is_some_and(|grams| grams > 0.0), "{sliced}");
    window.wait("Claude's slice in the window", |state| !state.contains("sliced=0"));
}

#[test]
#[ignore = "opens the real window on a private virtual screen; needs Xvfb and xdotool"]
fn discard_closes_the_file_it_asked_about() {
    let desktop = Desktop::private_x11();
    let paths = ["a", "b", "c"].map(|name| desktop.file(&format!("{name}.3mf")));
    paths.iter().for_each(|path| write(&document(1, block([60.0, 40.0, 3.0])), path));
    let mut window = desktop.window(&[&paths[0], &paths[1], &paths[2]]);
    let mut claude = desktop.claude();
    let tabs = claude.ok("tabs", json!({}))["tabs"].clone();
    let named = |file: &str| tabs.as_array().expect("tabs").iter().find(|tab| tab["file"] == file).expect("open")["doc"].as_str().expect("an id").to_owned();
    let [first, second, third] = ["a.3mf", "b.3mf", "c.3mf"].map(named);
    for doc in [&second, &third] {
        let revision = claude.ok("inspect", json!({"doc": doc}))["rev"].clone();
        claude.ok("edit", rename(doc, &revision, "Hello"));
    }
    let at = tabs.as_array().expect("tabs").iter().position(|tab| tab["doc"] == *second).expect("open") + 1;
    window.click(&desktop, &format!("tab {at}"));
    window.click(&desktop, &format!("close tab {at}"));
    window.wait("the question", |state| state.contains("popup=close"));
    claude.ok("tabs", json!({"do": "close", "doc": first}));
    window.wait("the other file closed", |state| state.contains("tabs=2 "));
    window.click(&desktop, "discard");
    window.wait("the answer", |state| state.contains("tabs=1 "));
    let left = claude.ok("tabs", json!({}))["tabs"].clone();
    assert_eq!((left[0]["doc"].as_str(), &left[0]["unsaved"]), (Some(&*third), &json!(true)));
}

#[test]
#[ignore = "opens the real window on a private virtual screen; needs Xvfb and xdotool"]
fn a_stroke_survives_leaving_the_painting_screen() {
    let desktop = Desktop::private_x11();
    let path = desktop.file("a.3mf");
    write(&document(3, block([60.0, 40.0, 30.0])), &path);
    let mut window = desktop.window(&[&path]);
    window.click(&desktop, "paint");
    window.wait("the piece", |state| state.contains("ready=true"));
    window.click(&desktop, "paint roll 2");
    let steps = |state: &str| state.split("steps=").nth(1).and_then(|rest| rest.split(' ').next()?.parse::<usize>().ok()).expect("a number");
    let before = steps(&window.state());
    desktop.mouse(&["mousemove", "690", "420", "mousedown", "1", "mousemove", "720", "425", "mousemove", "760", "430", "mousemove", "790", "435", "mouseup", "1"]);
    let [x, y] = window.place("paint done");
    desktop.mouse(&["mousemove", &x.to_string(), &y.to_string(), "click", "1"]);
    let state = window.wait("the plate", |state| state.contains("painting=None"));
    assert_eq!(steps(&state), before + 1);
}

fn processes_with(word: &str, runtime: &Path) -> usize {
    let wanted = runtime.display().to_string();
    let entries = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    let line = |entry: &std::fs::DirEntry, name: &str| std::fs::read(entry.path().join(name)).unwrap_or_default();
    let is_ours = |entry: &std::fs::DirEntry| {
        let parent = std::fs::read_to_string(entry.path().join("stat")).ok().and_then(|text| text.rsplit(')').next()?.split_whitespace().nth(1).map(str::to_owned));
        let environment = parent.map(|parent| std::fs::read(format!("/proc/{parent}/environ")).unwrap_or_default()).unwrap_or_default();
        String::from_utf8_lossy(&environment).contains(&wanted)
    };
    entries.filter(|entry| line(entry, "cmdline").split(|byte| *byte == 0).nth(1) == Some(word.as_bytes()) && is_ours(entry)).count()
}

const SITE: &str = "THREEDY_TEST_SITE";
const SITE_NAMES: [&str; 3] = ["makerworld.bblmw.com", "public-cdn.bblmw.com", "or-cloud-makerlab-prod.s3-accelerate.amazonaws.com"];

fn shown(failure: Failure) -> String {
    failure.message().replace(' ', "_")
}

fn answer(folder: &Path, path: &str, stream: &mut dyn Write) -> std::io::Result<()> {
    let good = std::fs::read(folder.join("good.3mf"))?;
    let head = |stream: &mut dyn Write, length: usize| write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n");
    let moved = |stream: &mut dyn Write, to: &str| write!(stream, "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    match path {
        "/good.3mf" => head(stream, good.len()).and_then(|()| stream.write_all(&good)),
        "/moved.3mf" => moved(stream, "https://public-cdn.bblmw.com/good.3mf"),
        "/away.3mf" => moved(stream, "https://example.com/good.3mf"),
        "/inside.3mf" => moved(stream, "https://127.0.0.1/good.3mf"),
        "/cut.3mf" => head(stream, good.len()).and_then(|()| stream.write_all(&good[..good.len() / 2])),
        "/longer.3mf" => head(stream, good.len() + 10).and_then(|()| stream.write_all(&good)),
        "/shorter.3mf" => head(stream, good.len() - 10).and_then(|()| stream.write_all(&good)),
        "/huge.3mf" => head(stream, 1 << 40).and_then(|()| stream.write_all(b"PK")),
        "/page.3mf" => head(stream, 6).and_then(|()| stream.write_all(b"<html>")),
        "/zip.3mf" => head(stream, 19).and_then(|()| stream.write_all(b"PK\x03\x04 not a project!")),
        "/slow.3mf" => {
            head(stream, 1 << 20)?;
            stream.write_all(b"PK")?;
            while stream.write_all(&[7; 100]).and_then(|()| stream.flush()).is_ok() {
                std::thread::sleep(Duration::from_millis(100));
            }
            Ok(())
        }
        _ => write!(stream, "HTTP/1.1 404 No\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
    }
}

#[test]
#[ignore = "only a helper of the download test"]
#[expect(deprecated)]
fn stand_in_site() {
    let Some(folder) = std::env::var_os(SITE).map(PathBuf::from) else { return };
    let certificate = rustls::pki_types::CertificateDer::from(std::fs::read(folder.join("certificate")).expect("made"));
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(std::fs::read(folder.join("key")).expect("made"));
    let settings = rustls::ServerConfig::builder_with_provider(rustls::crypto::ring::default_provider().into()).with_safe_default_protocol_versions().expect("versions");
    let settings = std::sync::Arc::new(settings.with_no_client_auth().with_single_cert(vec![certificate], key.into()).expect("a certificate"));
    let listener = std::net::TcpListener::bind("127.0.0.1:443").expect("the port");
    std::fs::write(folder.join("ready"), "").expect("written");
    for stream in listener.incoming().map_while(Result::ok) {
        let (settings, folder) = (settings.clone(), folder.clone());
        std::thread::spawn(move || {
            let mut stream = rustls::StreamOwned::new(rustls::ServerConnection::new(settings).expect("a connection"), stream);
            let mut request = String::new();
            let mut reader = BufReader::new(&mut stream);
            while !request.ends_with("\r\n\r\n") {
                if reader.read_line(&mut request).unwrap_or(0) == 0 {
                    return;
                }
            }
            let path = request.split(' ').nth(1).unwrap_or_default().to_owned();
            let _ = answer(&folder, &path, &mut stream);
            stream.conn.send_close_notify();
            let _ = stream.flush();
        });
    }
}

#[test]
#[ignore = "opens a real window; needs Xvfb, xdotool and bwrap"]
fn a_link_goes_through_the_confined_download_whole_or_not_at_all() {
    let desktop = Desktop::private_x11();
    let folder = desktop.folder.files().join("site");
    std::fs::create_dir_all(folder.join("pki/tls/certs")).expect("a folder");
    write(&document(2, block([60.0, 40.0, 3.0])), &folder.join("good.3mf"));
    let made = rcgen::generate_simple_self_signed(SITE_NAMES.map(str::to_owned)).expect("a certificate");
    std::fs::write(folder.join("certificate"), made.cert.der()).expect("written");
    std::fs::write(folder.join("key"), made.signing_key.serialize_der()).expect("written");
    for name in ["tls/cert.pem", "tls/certs/ca-bundle.crt"] {
        std::fs::write(folder.join("pki").join(name), made.cert.pem()).expect("written");
    }
    std::fs::write(folder.join("hosts"), format!("127.0.0.1 {} example.com\n", SITE_NAMES.join(" "))).expect("written");
    let mut command = Desktop::clean("bwrap", &desktop.variables);
    command.args(["--dev-bind", "/", "/", "--unshare-net", "--die-with-parent", "--uid", "0", "--unshare-user", "--cap-add", "CAP_NET_BIND_SERVICE"]);
    for (name, over) in [("pki", "/etc/pki"), ("pki/tls", "/etc/ssl"), ("hosts", "/etc/hosts")] {
        command.arg("--ro-bind").arg(folder.join(name)).arg(over);
    }
    let start = "\"$1\" --ignored --exact stand_in_site >/dev/null & while [ ! -e \"$2/ready\" ]; do sleep 0.05; done; exec \"$3\" --commands";
    command.args(["/bin/sh", "-c", start, "sh"]).arg(std::env::current_exe().expect("a path")).arg(&folder).arg(PROGRAM).env(SITE, &folder);
    let mut window = Window::started(command);
    window.wait("the start", |state| state.contains("tabs=0"));
    let downloads = desktop.folder.files().join("Downloads");
    let names = || {
        let mut names: Vec<String> = std::fs::read_dir(&downloads).expect("the folder").flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    };
    let click = |path: &str, name: &str| {
        let link = format!("bambustudio://open?file=https://{}/{path}.3mf%26name%3D{name}.3mf", SITE_NAMES[0]);
        assert!(Desktop::clean(PROGRAM, &desktop.variables).arg(link).status().expect("started").success());
    };
    let is_over = || processes_with("download", &desktop.folder.runtime()) == 0;
    for (path, failure) in [
        ("away", Failure::SentElsewhere),
        ("inside", Failure::SentElsewhere),
        ("cut", Failure::CutOff),
        ("longer", Failure::CutOff),
        ("shorter", Failure::NotAProject),
        ("huge", Failure::TooLarge),
        ("page", Failure::NotAProject),
        ("zip", Failure::NotAProject),
        ("none", Failure::Expired),
    ] {
        click(path, path);
        window.wait(path, |state| state.contains(&format!("{path}.3mf:")) && state.contains(&shown(failure)));
        until("the end of the download", is_over);
        assert_eq!(names(), Vec::<String>::new(), "{path}");
        let close = window.control("close download");
        window.click(&desktop, &close);
        window.wait("the card gone", |state| state.contains("links=[]"));
    }
    click("slow", "slow");
    window.wait("some of it", |state| state.contains("slow.3mf:") && !state.contains("slow.3mf:0/"));
    assert!(!is_over());
    let close = window.control("close download");
    window.click(&desktop, &close);
    window.wait("the card gone", |state| state.contains("links=[]"));
    until("the end of the download", is_over);
    until("the part gone", || names().is_empty());
    let state = window.state();
    assert!(state.contains("tabs=0"), "{state}");
    for (count, (path, name)) in [("good", "Vase"), ("moved", "Lamp")].into_iter().enumerate() {
        click(path, name);
        let state = window.wait(path, |state| state.contains(&format!("tabs={} ", count + 1)) && state.contains("opening=0"));
        assert!(state.contains(&format!("{name}.3mf")) && state.contains("links=[]"), "{state}");
        assert_eq!(std::fs::read(downloads.join(format!("{name}.3mf"))).expect("saved"), std::fs::read(folder.join("good.3mf")).expect("made"));
    }
    until("the end of the download", is_over);
    assert_eq!(names(), ["Lamp.3mf", "Vase.3mf"]);
    window.say("quit");
}

#[test]
#[ignore = "opens a real window; needs Xvfb and bwrap"]
fn a_link_is_downloaded_by_a_process_of_its_own_that_ends() {
    let desktop = Desktop::private_x11();
    let mut command = Desktop::clean("bwrap", &desktop.variables);
    command.args(["--dev-bind", "/", "/", "--unshare-net", "--die-with-parent", PROGRAM, "--commands"]);
    command.arg("bambustudio://open?file=https%3A%2F%2Fmakerworld.bblmw.com%2Fvase.3mf");
    let mut window = Window::started(command);
    let state = window.wait("the failed download", |state| state.contains(&format!("links=[vase.3mf:0/0:{}]", shown(Failure::NoConnection))));
    assert!(state.contains("tabs=0"), "{state}");
    until("the end of the download", || processes_with("download", &desktop.folder.runtime()) == 0);
    assert_eq!(processes_with("helper", &desktop.folder.runtime()), 1);
    let left = std::fs::read_dir(desktop.folder.files().join("Downloads")).expect("the folder").count();
    assert_eq!(left, 0);
    window.say("quit");
}

#[test]
#[ignore = "opens the real window on a private virtual screen; needs Xvfb and xdotool"]
fn every_undo_counts_even_while_a_big_piece_is_drawn_again() {
    let desktop = Desktop::private_x11();
    let first = desktop.file("first.3mf");
    write(&document(2, sheet(1200)), &first);
    let mut window = desktop.window(&[&first]);
    let mut claude = desktop.claude();
    for round in 0..4 {
        for label in ["One", "Two", "Three"] {
            let revision = claude.ok("inspect", json!({}))["rev"].clone();
            claude.ok("edit", rename("d1", &revision, label));
        }
        let revision = claude.ok("inspect", json!({}))["rev"].clone();
        claude.ok("edit", json!({"label": "Remove", "doc": "d1", "base_rev": revision, "ops": [{"op": "remove", "pieces": ["o1"]}]}));
        let state = window.wait("the edits", |state| state.contains("steps=4") && state.contains("items=1 "));
        assert!(state.contains("changed=true"), "{state}");
        claude.ok("view", json!({"of": "p1"}));
        let id = desktop.mouse(&["search", "--class", "threedy"]);
        desktop.mouse(&["windowfocus", id.lines().next().unwrap_or_default().trim()]);
        claude.ok("history", json!({"do": "undo"}));
        desktop.mouse(&["key", "--delay", "30", "ctrl+z", "ctrl+z", "ctrl+z"]);
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut state = window.ask("state", "state");
        while Instant::now() < deadline && !(state.contains("steps=0") && state.contains("changed=false")) {
            std::thread::sleep(Duration::from_millis(100));
            state = window.ask("state", "state");
        }
        assert!(state.contains("steps=0") && state.contains("changed=false"), "round {round}: {state}");
    }
}

#[test]
#[ignore = "opens the real window on a private virtual screen; needs Xvfb and xdotool"]
fn claude_closing_the_file_being_painted_does_not_end_the_app() {
    let desktop = Desktop::private_x11();
    let paths = ["a", "b"].map(|name| desktop.file(&format!("{name}.3mf")));
    paths.iter().for_each(|path| write(&document(3, block([60.0, 40.0, 30.0])), path));
    let mut window = desktop.window(&[&paths[0], &paths[1]]);
    let mut claude = desktop.claude();
    let shown = claude.ok("tabs", json!({}))["tabs"].as_array().expect("tabs").iter().find(|tab| tab["file"] == "b.3mf").expect("open")["doc"].clone();
    window.click(&desktop, "tab 2");
    window.click(&desktop, "paint");
    window.wait("the piece", |state| state.contains("ready=true"));
    claude.ok("tabs", json!({"do": "close", "doc": shown}));
    let state = window.wait("the other file", |state| state.contains("tabs=1 ") && state.contains("painting=None"));
    assert!(state.contains("a.3mf"), "{state}");
}

impl Desktop {
    fn unseen_claude(&self) -> Client {
        let mut command = Self::clean(PROGRAM, &self.variables);
        command.args(["mcp", "--headless"]).env("SLICER_FAKE_ENGINE", "1");
        Client::started(command, true)
    }

    fn windows(&self) -> usize {
        self.mouse(&["search", "--onlyvisible", "--class", "threedy"]).split_whitespace().count()
    }

    fn instances(&self) -> Vec<(u32, Vec<String>)> {
        let wanted = format!("XDG_RUNTIME_DIR={}", self.folder.runtime().display());
        let mut found = Vec::new();
        for process in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
            let Some(number) = process.file_name().to_str().and_then(|name| name.parse().ok()) else { continue };
            let read = |name: &str| std::fs::read(process.path().join(name)).unwrap_or_default();
            let is_ours = read("environ").split(|byte| *byte == 0).any(|entry| entry == wanted.as_bytes());
            let words: Vec<String> = read("cmdline").split(|byte| *byte == 0).map(|word| String::from_utf8_lossy(word).into_owned()).filter(|word| !word.is_empty()).collect();
            let is_app = words.first().is_some_and(|word| word == PROGRAM) && !words.get(1).is_some_and(|word| word == "mcp" || word == "helper");
            if is_ours && is_app {
                found.push((number, words));
            }
        }
        found
    }

    fn start_by_person(&self, files: &[&Path]) -> Running {
        let mut command = Self::clean(PROGRAM, &self.variables);
        Running(command.args(files).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().expect("it starts"))
    }
}

fn undo_everything(claude: &mut Client, labels: &[&str]) {
    for label in labels {
        claude.ok("history", json!({"do": "undo", "doc": "d1"}));
        assert_eq!(claude.ok("inspect", json!({"doc": "d1"}))["plates"][0]["label"].as_str().unwrap_or_default(), *label);
    }
}

#[test]
#[ignore = "opens the real window on a private virtual screen; needs Xvfb and xdotool"]
fn a_session_becomes_the_window_with_everything_it_has() {
    let desktop = Desktop::private_x11();
    write(&document(2, block([60.0, 40.0, 3.0])), &desktop.file("first.3mf"));
    let mut claude = desktop.unseen_claude();
    let opened = claude.ok("open_document", json!({"path": "first", "machine": "kobra_x"}));
    let one = claude.ok("edit", rename("d1", &opened["rev"], "One"));
    let two = claude.ok("edit", rename("d1", &one["rev"], "Two"));
    let mut drafted = rename("d1", &two["rev"], "Drafted");
    drafted["dry_run"] = json!(true);
    let draft = claude.ok("edit", drafted)["draft"].clone();
    let before = desktop.instances();
    assert_eq!((desktop.windows(), before.len()), (0, 1));
    let slicing = claude.start("slice", json!({"targets": ["p1"]}));
    let shown = claude.ok("tabs", json!({"do": "show"}));
    assert_eq!(shown["tabs"][0]["unsaved"], true);
    until("the window", || desktop.windows() == 1);
    let (sliced, failed) = claude.end(slicing);
    assert!(!failed, "{sliced}");
    assert_eq!(desktop.instances(), before, "the same process");
    claude.ok("edit", json!({"label": "Drafted", "base_rev": two["rev"], "ops": [{"op": "apply_draft", "draft": draft}]}));
    undo_everything(&mut claude, &["Two", "One"]);
    let mut second = desktop.unseen_claude();
    assert_eq!(second.ok("inspect", json!({}))["plates"][0]["label"], "One");
    assert_eq!(desktop.instances(), before, "no session beside the window");
}

#[test]
#[ignore = "opens the real window on a private virtual screen; needs Xvfb and xdotool"]
fn opening_the_app_shows_the_running_session() {
    let desktop = Desktop::private_x11();
    let second = desktop.file("second.3mf");
    write(&document(2, block([60.0, 40.0, 3.0])), &desktop.file("first.3mf"));
    write(&document(2, block([50.0, 30.0, 4.0])), &second);
    let mut claude = desktop.unseen_claude();
    let opened = claude.ok("open_document", json!({"path": "first"}));
    claude.ok("edit", rename("d1", &opened["rev"], "One"));
    let mut starts = [desktop.start_by_person(&[]), desktop.start_by_person(&[&second])];
    until("the starts to end", || starts.iter_mut().all(|start| start.0.try_wait().expect("asked").is_some()));
    until("the second file", || claude.ok("tabs", json!({}))["tabs"].as_array().map(Vec::len) == Some(2));
    assert_eq!((desktop.windows(), desktop.instances().len()), (1, 1));
    claude.ok("tabs", json!({"do": "show", "doc": "d1"}));
    undo_everything(&mut claude, &["Keychains"]);
}

#[test]
#[ignore = "opens the real window on private virtual screens; needs Xvfb and xdotool"]
fn a_start_on_another_screen_takes_the_session_there() {
    let mut desktop = Desktop::private_x11();
    write(&document(2, block([60.0, 40.0, 3.0])), &desktop.file("first.3mf"));
    let screen = desktop.variables.iter().position(|(name, _)| *name == "DISPLAY").expect("a screen");
    let real = std::mem::replace(&mut desktop.variables[screen].1, ":9999".into());
    let mut claude = desktop.unseen_claude();
    let opened = claude.ok("open_document", json!({"path": "first"}));
    claude.ok("edit", rename("d1", &opened["rev"], "One"));
    let refused = claude.error("tabs", json!({"do": "show"}));
    assert_eq!(refused["error"], "no_window");
    assert_eq!(claude.ok("inspect", json!({}))["plates"][0]["label"], "One");
    desktop.variables[screen].1 = real;
    let _window = desktop.start_by_person(&[]);
    until("the window", || desktop.windows() == 1);
    assert_eq!(claude.ok("inspect", json!({}))["plates"][0]["label"], "One");
    undo_everything(&mut claude, &["Keychains"]);
    until("the session to end", || desktop.instances().len() == 1);
}

#[test]
#[ignore = "opens the real window on a private virtual screen; needs Xvfb and xdotool"]
fn a_window_that_fails_loses_nothing() {
    let mut desktop = Desktop::private_x11();
    write(&document(2, block([60.0, 40.0, 3.0])), &desktop.file("first.3mf"));
    let driver = desktop.variables.iter().position(|(name, _)| *name == "VK_DRIVER_FILES").expect("a driver");
    desktop.variables[driver].1 = "/nonexistent.json".into();
    desktop.variables.push(("WGPU_BACKEND", "vulkan".into()));
    let mut claude = desktop.unseen_claude();
    let opened = claude.ok("open_document", json!({"path": "first"}));
    let one = claude.ok("edit", rename("d1", &opened["rev"], "One"));
    for _ in 0..2 {
        assert_eq!(claude.error("tabs", json!({"do": "show"}))["error"], "no_window");
    }
    claude.ok("edit", rename("d1", &one["rev"], "Two"));
    undo_everything(&mut claude, &["One", "Keychains"]);
    assert_eq!((desktop.windows(), desktop.instances().len()), (0, 1));
}

#[test]
#[ignore = "opens the real window on a private virtual screen; needs Xvfb and xdotool"]
fn a_session_killed_while_it_becomes_the_window_loses_no_change() {
    let desktop = Desktop::private_x11();
    write(&document(2, block([60.0, 40.0, 3.0])), &desktop.file("first.3mf"));
    let mut claude = desktop.unseen_claude();
    let opened = claude.ok("open_document", json!({"path": "first"}));
    claude.ok("edit", rename("d1", &opened["rev"], "One"));
    let recovery = desktop.folder.files().join("data/3dy/recovery");
    let copies = || std::fs::read_dir(&recovery).map_or(0, |files| files.flatten().filter(|file| file.path().extension().is_some_and(|end| end == "json")).count());
    until("a copy", || copies() == 1);
    let shown = claude.start("tabs", json!({"do": "show"}));
    std::thread::sleep(Duration::from_millis(60));
    for (process, _) in desktop.instances() {
        Command::new("kill").args(["-9", &process.to_string()]).status().expect("killed");
    }
    let (answer, _) = claude.end(shown);
    assert_eq!(copies(), 1, "{answer}");
    until("one instance again", || {
        claude.start("tabs", json!({}));
        desktop.instances().len() == 1
    });
    assert_eq!(copies(), 1);
}

#[test]
#[ignore = "opens the real window on a private virtual screen; needs Xvfb, xdotool and metacity"]
fn after_the_person_closes_the_window_claude_opens_it_again_and_is_never_unseen() {
    let desktop = Desktop::private_x11();
    desktop.quits_when_closed();
    write(&document(2, block([60.0, 40.0, 3.0])), &desktop.file("first.3mf"));
    let manager = Desktop::clean("metacity", &desktop.variables).arg("--sm-disable").stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    let _manager = Running(manager.expect("a window manager is installed"));
    let mut claude = desktop.unseen_claude();
    claude.ok("open_document", json!({"path": "first"}));
    claude.ok("tabs", json!({"do": "show"}));
    until("the window", || desktop.windows() == 1);
    claude.ok("tabs", json!({"do": "close", "doc": "d1"}));
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(desktop.windows(), 1, "the window stays without tabs");
    let window = desktop.mouse(&["search", "--onlyvisible", "--class", "threedy"]);
    desktop.mouse(&["windowquit", window.trim()]);
    until("the end", || desktop.instances().is_empty());
    for (tool, arguments) in [("open_document", json!({"path": "first"})), ("inspect", json!({})), ("tabs", json!({}))] {
        let refused = claude.error(tool, arguments);
        let is_told = refused["next"].as_str().is_some_and(|next| next.contains("the person closed the window"));
        assert!(is_told, "work from before the closing, and reading, open nothing: {refused}");
    }
    std::thread::sleep(Duration::from_millis(500));
    assert!(desktop.instances().is_empty());
    claude.ok("open_document", json!({"path": "first"}));
    until("the window again", || desktop.windows() == 1);
    assert!(desktop.instances().iter().all(|(_, words)| !words.iter().any(|word| word == "serve")));
}

#[test]
#[ignore = "opens the real window on a private virtual screen; needs Xvfb and xdotool"]
fn a_stroke_that_ends_as_the_new_shape_arrives_is_kept() {
    use std::os::unix::fs::PermissionsExt;
    let mut desktop = Desktop::private_x11();
    let path = desktop.file("a.3mf");
    let mut single = document(3, sheet(200));
    single.objects.retain(|id, _| id.0 == "keychain");
    single.plates[0].placements.retain(|placement| placement.object.0 == "keychain");
    let new = desktop.file("new.3mf");
    write(&single, &new);
    write(&single, &path);
    let tools = desktop.folder.files().join("tools");
    std::fs::create_dir_all(&tools).expect("a folder");
    std::fs::write(tools.join("kdialog"), format!("#!/bin/sh\nsleep 7\necho '{}'\n", new.display())).expect("written");
    std::fs::set_permissions(tools.join("kdialog"), std::fs::Permissions::from_mode(0o755)).expect("runs");
    desktop.variables.push(("PATH", format!("{}:{}", tools.display(), std::env::var("PATH").unwrap_or_default()).into()));
    let mut window = desktop.window(&[&path]);
    window.click(&desktop, "piece menu");
    window.click(&desktop, "menu replace");
    window.click(&desktop, "paint");
    let state = window.wait("the piece", |state| state.contains("ready=true"));
    assert!(state.contains("steps=0"), "{state}");
    window.click(&desktop, "paint roll 2");
    let [x, y] = (250..900).step_by(50).flat_map(|y| [650, 750].map(|x| [x, y])).find(|[x, y]| {
        desktop.mouse(&["mousemove", &x.to_string(), &y.to_string()]);
        std::thread::sleep(Duration::from_millis(60));
        window.state().contains("cursor=Crosshair")
    }).expect("the piece is on the screen");
    let [near, far, y] = [x + 15, x + 40, y + 20].map(|value| value.to_string());
    desktop.mouse(&["mousedown", "1", "mousemove", &near, &y, "mousemove", &far, &y]);
    let state = window.wait("the new shape", |state| state.contains("replacing=false/Some"));
    desktop.mouse(&["mouseup", "1"]);
    let steps = |state: &str| state.split("steps=").nth(1).and_then(|rest| rest.split(' ').next()?.parse::<usize>().ok()).expect("a number");
    assert_eq!(steps(&state), 2, "{state}");
    let paint = |window: &mut Window, name: &str| {
        let kept = desktop.file(name);
        window.say(&format!("save-as {}", kept.display()));
        window.wait("the copy", |state| state.contains(name) && state.contains("changed=false") && state.contains("saving=false"));
        let opened = slicer_mcp::open_project(&kept).expect("a project");
        let document = opened.editor.document();
        let part = &document.objects.values().next().expect("the piece").parts[0];
        (0..part.mesh.triangles.len()).map(|triangle| part.paint.color.get(triangle).to_owned()).collect::<Vec<String>>()
    };
    let after = paint(&mut window, "after.3mf");
    window.click(&desktop, "undo");
    window.wait("the old shape", |state| state.contains("steps=1"));
    let before = paint(&mut window, "before.3mf");
    window.click(&desktop, "undo");
    window.wait("no stroke", |state| state.contains("steps=0"));
    let plain = paint(&mut window, "plain.3mf");
    assert!(before != plain, "the stroke did nothing");
    let is_painted = |paint: &[String]| paint.iter().filter(|code| !code.is_empty()).count();
    let differing = after.iter().zip(&before).filter(|(after, before)| after != before).count();
    assert_eq!((differing, is_painted(&after)), (0, is_painted(&before)), "of {} without the stroke {}: the stroke is not on the new shape", before.len(), is_painted(&plain));
}

#[test]
#[ignore = "opens the real window on a private virtual screen; needs Xvfb"]
fn a_file_another_program_saves_again_shows_its_new_version() {
    let desktop = Desktop::private_x11();
    let path = desktop.file("first.3mf");
    write(&document(2, block([60.0, 40.0, 3.0])), &path);
    let mut claude = desktop.unseen_claude();
    claude.ok("open_document", json!({"path": "first"}));
    let label = |claude: &mut Client| claude.ok("inspect", json!({}))["plates"][0]["label"].as_str().unwrap_or_default().to_owned();
    for (is_shown, name) in [(false, "Unseen"), (true, "Seen")] {
        if is_shown {
            claude.ok("tabs", json!({"do": "show"}));
            until("the window", || desktop.windows() == 1);
        }
        let mut new = document(2, block([60.0, 40.0, 9.0]));
        new.plates[0].label = name.into();
        let fresh = desktop.file("fresh.3mf");
        write(&new, &fresh);
        std::fs::rename(&fresh, &path).expect("saved like other programs do");
        until("the new version", || label(&mut claude) == name);
    }
}

fn engine_words(section: &str, key: &str) -> &'static str {
    let all = include_str!("../../engine/text/pt-BR.toml");
    let (_, own) = all.split_once(&format!("[{section}]\n")).expect("the section");
    let line = own.lines().take_while(|line| !line.starts_with('[')).find_map(|line| line.strip_prefix(key)?.strip_prefix(" = \""));
    line.and_then(|line| line.split(['{', '"']).next()).filter(|words| !words.is_empty()).expect("the text")
}

#[test]
#[ignore = "opens the real window on a private virtual screen; needs Xvfb and the printer programs"]
fn a_tower_through_a_piece_blocks_the_print_and_is_marked() {
    let mut desktop = Desktop::private_x11();
    for (name, value) in [("SLICER_FAKE_ENGINE", "1"), ("SLICER_FAKE_DELAY", "100"), ("SLICER_FAKE_TOWER", "45,35")] {
        desktop.variables.push((name, value.into()));
    }
    let path = desktop.file("a.3mf");
    write(&document(2, block([60.0, 40.0, 30.0])), &path);
    let mut window = desktop.window(&[&path]);
    let mut claude = desktop.claude();
    let revision = claude.ok("inspect", json!({}))["rev"].clone();
    claude.ok("edit", json!({"label": "Printer", "base_rev": revision, "ops": [{"op": "plate", "plate": "p1", "machine": "kobra_x"}]}));
    let answer = claude.call("slice", json!({"targets": ["p1"]})).0;
    assert!(answer["slices"][0]["safe_to_print"] == false && answer.to_string().contains(engine_words("finding.tower_crosses", "cause")), "{answer}");
    window.say("slice");
    let state = window.wait("the check", |state| state.contains("issues=1") && state.contains("slicing=None"));
    assert!(state.contains("checking=true") || state.contains("sliced="), "{state}");
    if state.contains("checking=false") {
        window.click(&desktop, "check");
    }
    window.wait("the check panel", |state| state.contains("checking=true"));
    window.control("fix");
    if let Some(folder) = std::env::var_os("SHOTS").map(PathBuf::from) {
        std::thread::sleep(Duration::from_secs(1));
        let own = desktop.folder.files().join("cache/3dy/tower.ppm");
        window.ask(&format!("shot {}", own.display()), "shot");
        std::fs::copy(own, folder.join("tower.ppm")).expect("the picture");
    }
    window.say("controls");
    let mut names = Vec::new();
    while let Ok(line) = window.lines.recv_timeout(Duration::from_secs(10)) {
        if line == "controls end" {
            break;
        }
        names.push(line);
    }
    assert!(!names.iter().any(|name| name.starts_with("control print|") || name.starts_with("control pass issue")), "{names:?}");
}

#[test]
#[ignore = "opens the real window on a private virtual screen; needs Xvfb, xdotool and the printer programs"]
fn slicing_without_a_printer_asks_for_one_beside_the_button_and_then_slices() {
    let mut desktop = Desktop::private_x11();
    desktop.variables.push(("SLICER_FAKE_ENGINE", "1".into()));
    let path = desktop.file("a.3mf");
    let mut foreign = document(1, block([60.0, 40.0, 30.0]));
    foreign.plates[0].settings.printer.changes.insert("printer_model".into(), common::one("Bambu Lab X1 Carbon"));
    write(&foreign, &path);
    let mut window = desktop.window(&[&path]);
    assert!(window.state().contains("machine=None"));
    window.click(&desktop, "slice");
    window.wait("the printers beside the button", |state| state.contains("popup=which_printer") && state.contains("slicing=None"));
    let picture = |window: &mut Window, name: &str| {
        if let Some(folder) = std::env::var_os("SHOTS").map(PathBuf::from) {
            std::thread::sleep(Duration::from_millis(600));
            let own = desktop.folder.files().join("cache/3dy/shot.ppm");
            window.ask(&format!("shot {}", own.display()), "shot");
            std::fs::copy(own, folder.join(name)).expect("the picture");
        }
    };
    picture(&mut window, "which.ppm");
    let [x, y] = window.place("slice on printer 1");
    let [button_x, button_y] = window.place("slice");
    assert!((x - button_x).abs() < 200 && y < button_y, "the choice is above the button: {x},{y} and {button_x},{button_y}");
    window.click(&desktop, "slice on printer 1");
    let done = window.wait("the slice", |state| !state.contains("sliced=0") && state.contains("slicing=None"));
    assert!(done.contains("popup=none"), "{done}");
    picture(&mut window, "sliced.ppm");
}

#[test]
#[ignore = "opens the real window on a private virtual screen; needs Xvfb and xdotool"]
fn fewer_units_get_wider_gaps_after_the_person_stops_clicking() {
    let desktop = Desktop::private_x11();
    let first = desktop.file("first.3mf");
    write(&document(1, block([60.0, 40.0, 3.0])), &first);
    let mut window = desktop.window(&[&first]);
    let mut claude = desktop.claude();
    let revision = claude.ok("inspect", json!({}))["rev"].clone();
    claude.ok("edit", json!({"label": "x", "doc": "d1", "base_rev": revision, "ops": [{"op": "leave_unit", "piece": "o2"}, {"op": "remove", "pieces": ["o2"]}, {"op": "plate", "plate": "p1", "machine": "kobra_x"}]}));
    claude.ok("fill_plate", json!({}));
    let mut saves = 0;
    let mut look = |claude: &mut Client| {
        saves += 1;
        let saved = claude.ok("save_document", json!({"doc": "d1", "path": format!("look {saves}")}));
        let project = slicer_mcp::open_project(Path::new(saved["saved"].as_str().expect("path"))).expect("opens");
        let document = project.editor.document();
        let plate = &document.plates[0];
        let gap = slicer_layout::spacing(document, &slicer_mcp::default_machines(), slicer_layout::Outlines, plate).expect("spacing").nearest;
        (plate.placements.iter().map(|own| (own.transform.0[9], own.transform.0[10])).collect::<Vec<_>>(), gap)
    };
    let shot = |name: &str| {
        if let Some(folder) = std::env::var_os("THREEDY_SHOTS") {
            std::thread::sleep(Duration::from_millis(300));
            let _ = Desktop::clean("import", &desktop.variables).args(["-window", "root"]).arg(Path::new(&folder).join(name)).status();
        }
    };
    let (full, full_gap) = look(&mut claude);
    let hovers = |window: &mut Window, x: i32, y: i32| {
        desktop.mouse(&["mousemove", &x.to_string(), &y.to_string()]);
        std::thread::sleep(Duration::from_millis(250));
        window.state().contains("hover=Some")
    };
    let spots = (3..9).flat_map(|row| (4..12).map(move |column| (column * 100, row * 90)));
    spots.into_iter().find(|(x, y)| hovers(&mut window, *x, *y)).expect("a piece under the mouse");
    desktop.mouse(&["click", "1"]);
    std::thread::sleep(Duration::from_millis(600));
    shot("1-full.png");

    let [x, y] = window.place("fewer");
    desktop.mouse(&["mousemove", &x.to_string(), &y.to_string()]);
    for _ in 0..7 {
        desktop.mouse(&["click", "1"]);
        std::thread::sleep(Duration::from_millis(500));
    }
    let (clicking, _) = look(&mut claude);
    assert_eq!(clicking.len(), full.len() - 7);
    assert!(clicking.iter().all(|place| full.contains(place)), "nothing moves between clicks, though they took more than two seconds");
    shot("2-clicking.png");
    std::thread::sleep(Duration::from_secs(4));
    let (spread, gap) = look(&mut claude);
    shot("3-organized.png");
    assert_eq!(spread.len(), clicking.len());
    assert!(gap > full_gap + 1.0, "{full_gap} {gap}");

    window.click(&desktop, "undo");
    std::thread::sleep(Duration::from_secs(3));
    let (undone, _) = look(&mut claude);
    assert_eq!(undone.len(), full.len() - 6, "one undo takes back the last click and the wider gaps");
    assert!(undone.iter().all(|place| full.contains(place)));

    window.click(&desktop, "redo");
    let (redone, redone_gap) = look(&mut claude);
    assert_eq!((redone.len(), redone_gap), (full.len() - 7, gap), "redo brings both back");
    for left in (0..7).rev() {
        window.click(&desktop, "undo");
        let (now, _) = look(&mut claude);
        assert_eq!(now.len(), full.len() - left, "each undo brings back one unit");
        assert!(now.iter().all(|place| full.contains(place)));
    }
    for _ in 0..6 {
        window.click(&desktop, "redo");
    }

    window.click(&desktop, "file menu");
    shot("4-switch.png");
    window.click(&desktop, "organize switch");
    desktop.mouse(&["key", "Escape"]);
    std::thread::sleep(Duration::from_millis(400));
    window.click(&desktop, "fewer");
    std::thread::sleep(Duration::from_secs(4));
    let (off, _) = look(&mut claude);
    assert_eq!(off.len(), full.len() - 7);
    assert!(off.iter().all(|place| full.contains(place)), "the switch is off");
    let menu = window.control("plate menu");
    window.click(&desktop, &menu);
    shot("5-menu.png");
    window.click(&desktop, "menu organize");
    std::thread::sleep(Duration::from_secs(1));
    assert!(look(&mut claude).1 > full_gap + 1.0, "asked for by hand");
}
