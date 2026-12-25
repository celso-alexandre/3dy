mod common;

use common::mini::{CLOUD, CODE, Printer};
use common::{CLICK, Journal, Window, load, locked, pairs, red, setup};
use serde_json::json;
use slicer_printers::{Contact, Control, Deleted, Event, Heard, JobState, Kind, Load, Model, Phase, Reason, Seen, Setup, Stored, Wanted};

fn mini() -> Setup {
    setup(Model::A1Mini, Some(CODE))
}

fn package() -> (Load, std::fs::File) {
    load(Kind::Package, 400_000, vec![red()])
}

fn job_is(state: JobState) -> impl Fn(&Seen) -> bool {
    move |seen| seen.job.as_ref().is_some_and(|job| job.is == state)
}

fn listed(window: &mut Window) -> Vec<Stored> {
    window.following.list_files().expect("sent");
    window.until("the files", |heard| if let Heard::Files(list) = heard { Some(list.files.iter().map(|file| file.file.clone()).collect()) } else { None })
}

fn deleted(window: &mut Window) -> Deleted {
    window.until("the end of the deletion", |heard| match heard {
        Heard::Deleted(deleted) => Some(deleted.clone()),
        Heard::Event(Event::Refused { why, .. }) => panic!("{why:?}"),
        _ => None,
    })
}

#[test]
fn a_print_from_the_click_to_the_end() {
    let (printer, journal) = (Printer::new(), Journal::new());
    locked(&printer.machine).slow_size = 2;
    let mut window = Window::open(&printer.sockets, mini(), journal.file());
    let seen = window.ready();
    assert_eq!((&seen.official_program, seen.rolls[0].color), (&None, Some([225, 6, 0])));
    let load = package();
    window.upload(&load);
    window.following.start(&load.0.job, pairs(&load.0, &seen), CLICK).expect("sent");
    window.until_seen("the print", job_is(JobState::Running));
    let sent = locked(&printer.machine).commands[0].clone();
    assert_eq!((&sent["url"], &sent["bed_type"], &sent["use_ams"]), (&json!(format!("file:///sdcard/{}", load.0.name)), &json!("textured_plate"), &json!(false)));
    window.following.control(&load.0.job, Control::Pause).expect("sent");
    window.until_seen("the pause", |seen| seen.state.phase == Phase::Paused);
    window.following.control(&load.0.job, Control::Stop).expect("sent");
    window.until_seen("the stop", |seen| seen.state.phase == Phase::Failed);
    let commands: Vec<String> = locked(&printer.machine).commands.iter().map(|command| command["command"].as_str().expect("a word").to_owned()).collect();
    assert_eq!(commands, ["project_file", "pause", "stop"]);
    let text = format!("{:?}{:?}{}", window.heard, window.seen, std::fs::read_to_string(&journal.0).expect("a journal"));
    assert!(!text.contains(CODE));
}

#[test]
fn in_the_cloud_it_is_read_and_its_files_are_managed_but_nothing_is_started() {
    for (features, wanted) in [(Some(CLOUD), Reason::DeveloperModeOff), (None, Reason::DeveloperModeUnknown)] {
        let (printer, journal) = (Printer::new(), Journal::new());
        locked(&printer.machine).features = features;
        let mut window = Window::open(&printer.sockets, mini(), journal.file());
        assert_eq!(window.ready().official_program, Some(wanted.clone()));
        assert_eq!(window.upload_fails(&package()), wanted);
        let files = listed(&mut window);
        assert_eq!(files.iter().map(|file| format!("{}{}", file.folder, file.name)).collect::<Vec<_>>(), ["/one.gcode.3mf", "/cache/two.gcode.3mf"]);
        window.following.picture(&files[0]).expect("sent");
        window.until("no picture", |heard| matches!(heard, Heard::Picture { picture: Err(Reason::NotOffered), .. }).then_some(()));
        window.following.delete(files).expect("sent");
        let done = deleted(&mut window);
        assert_eq!((done.gone.len(), done.ended), (2, None));
        let machine = locked(&printer.machine);
        assert_eq!((machine.commands.len(), machine.files.len()), (0, 2));
    }
}

#[test]
fn a_start_that_the_printer_refuses_turns_direct_printing_off() {
    let (printer, journal) = (Printer::new(), Journal::new());
    locked(&printer.machine).refuses_start = true;
    let mut window = Window::open(&printer.sockets, mini(), journal.file());
    let seen = window.ready();
    let load = package();
    window.upload(&load);
    window.following.start(&load.0.job, pairs(&load.0, &seen), CLICK).expect("sent");
    let seen = window.until_seen("the refusal", job_is(JobState::Refused(84_033_543)));
    assert_eq!(seen.official_program, Some(Reason::DeveloperModeOff));
    assert_eq!(window.upload_fails(&package()), Reason::DeveloperModeOff);
}

#[test]
fn an_ignored_start_that_runs_later_is_found_again_and_never_repeated() {
    let (printer, journal) = (Printer::new(), Journal::new());
    locked(&printer.machine).ignores_start = true;
    let mut window = Window::open(&printer.sockets, mini(), journal.file());
    let seen = window.ready();
    let load = package();
    window.upload(&load);
    window.following.start(&load.0.job, pairs(&load.0, &seen), CLICK).expect("sent");
    window.until_seen("the sending", job_is(JobState::Sending));
    while locked(&printer.machine).commands.is_empty() {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    printer.broker.cut();
    window.until_seen("the doubt", job_is(JobState::Unclear));
    window.until_seen("contact", |seen| seen.contact == Contact::Here && seen.state.phase == Phase::Idle);
    printer.print(&load.0.name);
    window.until_seen("the late print", job_is(JobState::Running));
    assert_eq!(locked(&printer.machine).commands.len(), 1);
}

#[test]
fn uploads_that_go_wrong_print_nothing_and_a_missing_last_answer_is_fine() {
    let (printer, journal) = (Printer::new(), Journal::new());
    let mut window = Window::open(&printer.sockets, mini(), journal.file());
    window.ready();
    locked(&printer.machine).is_full = true;
    assert_eq!(window.upload_fails(&package()), Reason::StorageFull);
    locked(&printer.machine).is_full = false;
    locked(&printer.machine).cut_store_at = Some(100_000);
    assert!(matches!(window.upload_fails(&package()), Reason::UploadCut | Reason::UploadRefused(426)));
    locked(&printer.machine).cut_store_at = None;
    for passive in ["227 (127,0,0,1,0,22)", "227 (127,0,0,1,34,179)", "227 nothing"] {
        locked(&printer.machine).passive = Some(passive);
        assert!(matches!(window.upload_fails(&package()), Reason::StrangeAnswer(_)));
    }
    locked(&printer.machine).passive = None;
    locked(&printer.machine).forgets_last_answer = true;
    window.upload(&package());
    assert!(locked(&printer.machine).commands.is_empty());
    let allowed = |port: &u16| [8883, Model::A1Mini.ports().files].contains(port) || (50000..=50100).contains(port);
    assert!(locked(&printer.sockets.asked).iter().all(allowed));
}

#[test]
fn what_stops_a_start_is_said_before_the_upload() {
    let cases: [(fn(&Printer), Reason); 3] = [
        (|printer| locked(&printer.machine).has_card = false, Reason::NoCard),
        (|printer| locked(&printer.machine).error = 77, Reason::PrinterProblem(77)),
        (|printer| locked(&printer.machine).state = "RUNNING", Reason::OtherJobRunning),
    ];
    for (change, wanted) in cases {
        let (printer, journal) = (Printer::new(), Journal::new());
        change(&printer);
        let mut window = Window::open(&printer.sockets, mini(), journal.file());
        window.until_seen("the state", |seen| seen.contact == Contact::Here && seen.state.phase != Phase::Unknown);
        assert_eq!(window.upload_fails(&package()), wanted);
    }
    let (printer, journal) = (Printer::new(), Journal::new());
    let mut window = Window::open(&printer.sockets, mini(), journal.file());
    let seen = window.ready();
    assert_eq!(window.upload_fails(&load(Kind::Package, 1000, vec![red(), Wanted { tool: 1, ..red() }])), Reason::TooManyColors);
    let mut other = package();
    other.0.plate = "Some new plate".to_owned();
    assert_eq!(window.upload_fails(&other), Reason::WrongPlate);
    let load = package();
    window.upload(&load);
    locked(&printer.machine).material = "PETG";
    window.following.start(&load.0.job, pairs(&load.0, &seen), CLICK).expect("sent");
    assert_eq!(window.refused("start"), Reason::RollWrongMaterial(0));
    assert!(locked(&printer.machine).commands.is_empty());
}

#[test]
fn a_wrong_code_or_another_printer_ends_at_once() {
    let (printer, journal) = (Printer::new(), Journal::new());
    let mut window = Window::open(&printer.sockets, setup(Model::A1Mini, Some("11111111")), journal.file());
    window.until_seen("the refusal", |seen| seen.contact == Contact::Lost(Reason::WrongCode));
    window.wait(std::time::Duration::from_secs(4));
    assert_eq!(printer.broker.logins.load(std::sync::atomic::Ordering::Acquire), 1);
    for name in ["01S00TEST000001", "printer"] {
        let (printer, journal) = (Printer::named(name), Journal::new());
        let mut window = Window::open(&printer.sockets, mini(), journal.file());
        window.until_seen("the refusal", |seen| seen.contact == Contact::Lost(Reason::WrongModel));
        assert_eq!(printer.broker.logins.load(std::sync::atomic::Ordering::Acquire), 0);
    }
}

#[test]
fn a_print_from_the_phone_stops_delete_all_and_a_stubborn_file_stays() {
    let (printer, journal) = (Printer::new(), Journal::new());
    {
        let mut machine = locked(&printer.machine);
        machine.files = (0..9).map(|number| ("/".to_owned(), format!("f{number}.gcode.3mf"), 100)).collect();
        (machine.stubborn, machine.print_after_deletes) = (Some("/f0.gcode.3mf".to_owned()), Some(3));
    }
    let mut window = Window::open(&printer.sockets, mini(), journal.file());
    window.ready();
    let files = listed(&mut window);
    let before = locked(&printer.machine).pushes;
    window.following.delete(files).expect("sent");
    let done = deleted(&mut window);
    assert_eq!((done.gone.len(), done.kept.len(), done.ended), (2, 7, Some(Reason::Printing)));
    assert!(done.kept.iter().any(|file| file.name == "f0.gcode.3mf"));
    let machine = locked(&printer.machine);
    assert_eq!(machine.deletes.len(), 3);
    assert!(machine.pushes >= before + 3, "the state was not read before every deletion");
}

#[test]
fn the_person_can_stop_a_deletion() {
    let (printer, journal) = (Printer::new(), Journal::new());
    locked(&printer.machine).files = (0..60).map(|number| ("/".to_owned(), format!("f{number}.gcode.3mf"), 100)).collect();
    let mut window = Window::open(&printer.sockets, mini(), journal.file());
    window.ready();
    let files = listed(&mut window);
    window.following.delete(files).expect("sent");
    window.until("two files", |heard| matches!(heard, Heard::Event(Event::Deleting { done: 2, .. })).then_some(()));
    window.following.stop_deleting().expect("sent");
    let done = deleted(&mut window);
    assert!(done.ended == Some(Reason::Cancelled) && done.gone.len() < 10 && done.gone.len() + done.kept.len() == 60);
}
