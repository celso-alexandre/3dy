mod common;

use std::net::Ipv4Addr;
#[cfg(target_os = "linux")]
use std::path::Path;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use common::kobra::Printer;
use common::{Local, locked};
use slicer_guard::Link;
use slicer_printers::{Contact, Event, Following, Heard, Model};

const PROGRAM: &str = env!("CARGO_BIN_EXE_3dy-printer");
static PRINTER: LazyLock<Mutex<Arc<Printer>>> = LazyLock::new(|| Mutex::new(Printer::at(Local { fixed: Some(Ipv4Addr::LOCALHOST), ..Local::default() })));

fn program() -> PathBuf {
    let built = PathBuf::from(PROGRAM);
    if built.exists() { built } else { std::env::current_exe().expect("known").with_file_name("3dy-printer.exe") }
}

fn next(following: &mut Following, what: &str, find: impl Fn(&Event) -> bool) -> Event {
    for _ in 0..600 {
        if let Some(Heard::Event(event)) = following.next(Duration::from_millis(100))
            && find(&event)
        {
            return event;
        }
    }
    panic!("{what} never came");
}

#[cfg(target_os = "linux")]
mod on_linux {
    use std::os::fd::AsFd;
    use std::process::{Child, Command, Stdio};

    use super::common::{CLICK, Journal, load, red, setup};
    use super::*;
    use slicer_printers::{Doors, GATE, Identity, JobState, Kind, WORKER};

    fn start(role: &str) -> (Child, Link) {
        let (own, other) = Link::pair().expect("a pair");
        let child = Command::new(PROGRAM).arg(role).env_clear().stdin(Stdio::from(other.into_file())).spawn().expect("started");
        (child, own)
    }

    fn status(child: &Child, key: &str) -> String {
        let text = std::fs::read_to_string(Path::new("/proc").join(child.id().to_string()).join("status")).expect("a status");
        text.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix(':')).expect("a line").trim().to_owned()
    }

    #[test]
    fn both_programs_run_confined_and_reach_only_the_added_printer() {
        let printer = locked(&PRINTER);
        let address = Ipv4Addr::LOCALHOST;
        printer.finish();
        let before = locked(&printer.machine).starts.len();
        let journal = Journal::new();
        let (for_worker, for_gate) = Link::pair().expect("a pair");
        let (window, other) = Link::pair().expect("a pair");
        let (mut gate, gate_link) = start(GATE);
        gate_link.send(&Doors { address, model: Model::KobraX }, &[for_gate.as_fd()]).expect("sent");
        drop(for_gate);
        let (mut worker, link) = start(WORKER);
        link.send(&setup(Model::KobraX, None), &[other.as_fd(), for_worker.as_fd()]).expect("sent");
        link.send(&true, &[journal.file().as_fd()]).expect("sent");
        drop((other, for_worker));
        let mut following = Following::new(window);
        let event = next(&mut following, "a ready printer", |event| matches!(event, Event::Seen(seen) if seen.contact == Contact::Here && seen.state.phase.is_quiet() && !seen.rolls.is_empty()));
        let Event::Seen(seen) = event else { panic!("{event:?}") };
        let (identity, _) = link.receive::<Identity>().expect("heard").expect("an identity");
        assert_eq!(identity.device, common::kobra::DEVICE);
        for child in [&gate, &worker] {
            assert_eq!((status(child, "Seccomp"), status(child, "NoNewPrivs")), ("2".to_owned(), "1".to_owned()));
        }
        let load = load(Kind::Gcode, 300_000, vec![red()]);
        following.upload_raw(&load.0, &load.1).expect("sent");
        next(&mut following, "the upload", |event| matches!(event, Event::Uploaded { .. }));
        following.start(&load.0.job, common::pairs(&load.0, &seen), CLICK).expect("sent");
        next(&mut following, "the print", |event| matches!(event, Event::Seen(seen) if seen.job.as_ref().is_some_and(|job| job.is == JobState::Running)));
        assert_eq!(locked(&printer.machine).starts.len(), before + 1);
        drop(following);
        assert!(worker.wait().expect("ended").success() && gate.wait().expect("ended").success());
    }

    #[test]
    fn a_gate_refuses_addresses_outside_the_home() {
        let (for_worker, for_gate) = Link::pair().expect("a pair");
        let (mut gate, link) = start(GATE);
        link.send(&Doors { address: Ipv4Addr::new(8, 8, 8, 8), model: Model::KobraX }, &[for_gate.as_fd()]).expect("sent");
        drop((for_gate, for_worker));
        assert!(!gate.wait().expect("ended").success());
    }

    #[test]
    fn a_gate_opens_only_the_printers_ports() {
        let _printer = locked(&PRINTER);
        let address = Ipv4Addr::LOCALHOST;
        let other = std::net::TcpListener::bind((address, 9884)).expect("a port");
        let (own, for_gate) = Link::pair().expect("a pair");
        let (mut gate, link) = start(GATE);
        link.send(&Doors { address, model: Model::KobraX }, &[for_gate.as_fd()]).expect("sent");
        drop(for_gate);
        for (port, wanted) in [(9883_u16, true), (9884, false), (22, false), (0, false), (18910, true)] {
            own.send(&port, &[]).expect("sent");
            let (is_open, files) = own.receive::<bool>().expect("heard").expect("an answer");
            assert_eq!((is_open, files.len()), (wanted, usize::from(wanted)), "{port}");
        }
        drop((own, link, other));
        assert!(gate.wait().expect("ended").success());
    }
}

#[test]
fn the_keeper_starts_both_programs_learns_the_printer_and_lets_one_window_in() {
    use slicer_printers::{Added, AddProblem, Ask, Book, follow, printers, remove, serve};
    let _printer = locked(&PRINTER);
    let folder = std::env::temp_dir().join(format!("3dy-keeper-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).expect("made");
    let own = folder.clone();
    let door = move |details: serde_json::Value| {
        let (window, other) = Link::pair()?;
        let ask: Ask = serde_json::from_value(details)?;
        let folder = own.clone();
        std::thread::spawn(move || serve(ask, &other, &folder, &program()).inspect_err(|error| eprintln!("keeper: {error}")));
        Ok(window)
    };
    let far = Added { name: "far".to_owned(), model: Model::KobraX, address: "8.8.8.8".to_owned(), code: None };
    assert_eq!(slicer_printers::add(&door, far).expect("answered"), Err(AddProblem::NotAtHome));
    let near = Added { name: "near".to_owned(), model: Model::KobraX, address: "192.168.77.77".to_owned(), code: None };
    let id = slicer_printers::add(&door, near).expect("answered").expect("added");
    let book = folder.join("printers.json");
    let text = std::fs::read_to_string(&book).expect("a book").replace("192.168.77.77", "127.0.0.1");
    std::fs::write(&book, text).expect("written");
    let mut following = follow(&door, &id).expect("answered").expect("followed");
    next(&mut following, "a ready printer", |event| matches!(event, Event::Seen(seen) if seen.contact == Contact::Here && !seen.rolls.is_empty()));
    assert!(matches!(follow(&door, &id).expect("answered"), Err(slicer_printers::Reason::InUse)));
    let is_known = || printers(&door).expect("answered")[0].device.as_deref() == Some(common::kobra::DEVICE);
    assert!((0..50).any(|_| {
        std::thread::sleep(Duration::from_millis(100));
        is_known()
    }));
    drop(following);
    assert!((0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(100));
        Book::open(&folder).expect("a book").journal(&id).expect("opened").is_some()
    }));
    assert!(remove(&door, &id).expect("answered") && printers(&door).expect("answered").is_empty());
    std::fs::remove_dir_all(folder).expect("removed");
}

#[cfg(feature = "rehearsal")]
#[test]
fn an_a1_mini_is_followed_and_printed_on_through_the_confined_programs() {
    use common::{CLICK, load, mini, red};
    use slicer_printers::{Ask, JobState, Kind, follow, serve};
    let printer = mini::Printer::at(mini::SERIAL, Local { fixed: Some(Ipv4Addr::LOCALHOST), ..Local::default() });
    let folder = std::env::temp_dir().join(format!("3dy-mini-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).expect("made");
    let entry = serde_json::json!([{"id": "simulated", "name": "mini", "model": "A1Mini", "address": "127.0.0.1", "code": mini::CODE, "known": null}]);
    std::fs::write(folder.join("printers.json"), entry.to_string()).expect("written");
    let own = folder.clone();
    let door = move |details: serde_json::Value| {
        let (window, other) = Link::pair()?;
        let ask: Ask = serde_json::from_value(details)?;
        let folder = own.clone();
        std::thread::spawn(move || serve(ask, &other, &folder, &program()).inspect_err(|error| eprintln!("keeper: {error}")));
        Ok(window)
    };
    let mut following = follow(&door, "simulated").expect("answered").expect("followed");
    let event = next(&mut following, "a ready printer", |event| matches!(event, Event::Seen(seen) if seen.contact == Contact::Here && seen.state.phase.is_quiet() && !seen.rolls.is_empty()));
    let Event::Seen(seen) = event else { panic!("{event:?}") };
    let load = load(Kind::Package, 400_000, vec![red()]);
    following.upload_raw(&load.0, &load.1).expect("sent");
    let event = next(&mut following, "the end of the upload", |event| matches!(event, Event::Uploaded { .. } | Event::UploadFailed { .. }));
    assert!(matches!(event, Event::Uploaded { .. }), "{event:?}");
    following.start(&load.0.job, common::pairs(&load.0, &seen), CLICK).expect("sent");
    next(&mut following, "the print", |event| matches!(event, Event::Seen(seen) if seen.job.as_ref().is_some_and(|job| job.is == JobState::Running)));
    assert_eq!(locked(&printer.machine).commands.len(), 1);
    drop(following);
    std::fs::remove_dir_all(folder).expect("removed");
}
