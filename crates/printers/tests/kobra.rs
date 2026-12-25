mod common;

use std::time::Duration;

use common::kobra::{CODE, OnStart, Printer};
use common::{CLICK, Journal, Wants, Window, load, locked, pairs, red, setup};
use serde_json::json;
use slicer_printers::{Contact, Control, Event, Heard, JobState, Kind, Load, Model, PersonsClick, Phase, Reason, Seen, Setup, Stored, Wanted};

fn kobra() -> Setup {
    setup(Model::KobraX, None)
}

fn gcode() -> (Load, std::fs::File) {
    load(Kind::Gcode, 700_000, vec![red()])
}

fn job_is(state: JobState) -> impl Fn(&Seen) -> bool {
    move |seen| seen.job.as_ref().is_some_and(|job| job.is == state)
}

fn starts(printer: &Printer) -> usize {
    locked(&printer.machine).starts.len()
}

#[test]
fn a_print_from_the_click_to_the_end() {
    let (printer, journal) = (Printer::new(), Journal::new());
    let mut window = Window::open(&printer.sockets, kobra(), journal.file());
    let seen = window.ready();
    assert_eq!((&seen.official_program, seen.rolls.len()), (&None, 4));
    let load = gcode();
    window.upload(&load);
    let own = pairs(&load.0, &seen);
    assert_eq!(own[0].place, 0);
    window.following.start(&load.0.job, own.clone(), PersonsClick { plate_is_clear: false, rolls_are_right: true }).expect("sent");
    assert_eq!(window.refused("start"), Reason::NotConfirmed);
    window.following.start(&load.0.job, own.clone(), CLICK).expect("sent");
    window.following.start(&load.0.job, own.clone(), CLICK).expect("sent");
    assert!(matches!(window.refused("start"), Reason::AlreadyStarted | Reason::EarlierStartUnclear));
    let seen = window.until_seen("the print", job_is(JobState::Running));
    assert_eq!(seen.state.phase, Phase::Printing);
    let sent = locked(&printer.machine).starts[0].clone();
    assert_eq!((&sent["filename"], &sent["filepath"], &sent["filesize"]), (&json!(load.0.name), &json!("/"), &json!(700_000)));
    assert_eq!(sent["ams_settings"]["ams_box_mapping"], json!([{"paint_index": 0, "ams_index": 0, "paint_color": [225, 6, 0, 255], "ams_color": [225, 6, 0, 255], "material_type": "PLA"}]));
    window.until_seen("the progress", |seen| seen.state.percent == Some(12) && seen.state.minutes_left == Some(44));
    window.following.control(&load.0.job, Control::Resume).expect("sent");
    assert_eq!(window.refused("resume"), Reason::NothingToResume);
    window.following.control(&load.0.job, Control::Pause).expect("sent");
    window.until_seen("the pause", |seen| seen.state.phase == Phase::Paused);
    window.following.control(&load.0.job, Control::Resume).expect("sent");
    window.until_seen("the rest", |seen| seen.state.phase == Phase::Printing);
    printer.finish();
    window.until_seen("the end", job_is(JobState::Finished));
    window.following.start(&load.0.job, own, CLICK).expect("sent");
    assert_eq!(window.refused("start"), Reason::AlreadyStarted);
    assert_eq!(starts(&printer), 1);
    assert_eq!(locked(&printer.machine).controls, ["pause", "resume"]);
    let text = format!("{:?}{:?}{}", window.heard, window.seen, std::fs::read_to_string(&journal.0).expect("a journal"));
    assert!(![CODE, "upload-token", "0123456789abcdef", "PRIVATE KEY", "secret"].iter().any(|word| text.contains(word)));
    assert!(locked(&printer.sockets.asked).iter().all(|port| [18910, 9883].contains(port)));
}

#[test]
fn a_stopped_job_and_a_job_of_somebody_else() {
    let (printer, journal) = (Printer::new(), Journal::new());
    let mut window = Window::open(&printer.sockets, kobra(), journal.file());
    let seen = window.ready();
    let load = gcode();
    window.upload(&load);
    window.following.start(&load.0.job, pairs(&load.0, &seen), CLICK).expect("sent");
    window.until_seen("the print", job_is(JobState::Running));
    window.following.control(&load.0.job, Control::Stop).expect("sent");
    window.until_seen("the stop", job_is(JobState::Stopped));
    printer.print("from the phone.gcode");
    window.until_seen("another job", |seen| seen.state.phase == Phase::Printing && seen.state.file.as_deref() == Some("from the phone.gcode"));
    window.following.control(&load.0.job, Control::Stop).expect("sent");
    assert_eq!(window.refused("stop"), Reason::NotOurJob);
    assert_eq!(window.upload_fails(&gcode()), Reason::OtherJobRunning);
    assert_eq!(locked(&printer.machine).controls, ["stop"]);
}

#[test]
fn a_job_that_begins_between_the_click_and_the_start_wins() {
    let (printer, journal) = (Printer::new(), Journal::new());
    let mut window = Window::open(&printer.sockets, kobra(), journal.file());
    let seen = window.ready();
    let load = gcode();
    window.upload(&load);
    {
        let mut machine = locked(&printer.machine);
        (machine.state, machine.project) = ("printing", Some("from the phone.gcode".to_owned()));
    }
    window.following.start(&load.0.job, pairs(&load.0, &seen), CLICK).expect("sent");
    assert_eq!(window.refused("start"), Reason::OtherJobRunning);
    assert_eq!(starts(&printer), 0);
}

#[test]
fn a_roll_that_changed_after_the_person_looked_stops_the_start() {
    for (slot, wanted) in [((4, "PLA", [225, 6, 0]), Reason::RollNotReady(0)), ((5, "PETG", [225, 6, 0]), Reason::RollWrongMaterial(0)), ((5, "PLA", [9, 9, 9]), Reason::RollChanged(0))] {
        let (printer, journal) = (Printer::new(), Journal::new());
        let mut window = Window::open(&printer.sockets, kobra(), journal.file());
        let seen = window.ready();
        let load = gcode();
        window.upload(&load);
        locked(&printer.machine).slots[0] = slot;
        window.following.start(&load.0.job, pairs(&load.0, &seen), CLICK).expect("sent");
        assert_eq!(window.refused("start"), wanted);
        assert_eq!(starts(&printer), 0);
    }
}

#[test]
fn an_unclear_start_is_never_repeated_and_only_a_person_closes_it() {
    for on_start in [OnStart::Silence, OnStart::OnlyReceipt, OnStart::LoseContact] {
        let (printer, journal) = (Printer::new(), Journal::new());
        locked(&printer.machine).on_start = on_start;
        let mut window = Window::open(&printer.sockets, kobra(), journal.file());
        let seen = window.ready();
        let load = gcode();
        window.upload(&load);
        window.following.start(&load.0.job, pairs(&load.0, &seen), CLICK).expect("sent");
        window.until_seen("the doubt", job_is(JobState::Unclear));
        window.until_seen("contact", |seen| seen.contact == Contact::Here && seen.state.phase.is_quiet());
        window.following.list_files().expect("sent");
        window.until("the files", |heard| matches!(heard, Heard::Files(_)).then_some(()));
        window.following.delete(vec![Stored { folder: "/".to_owned(), name: "vase.gcode".to_owned() }]).expect("sent");
        assert_eq!(window.refused("delete"), Reason::EarlierStartUnclear);
        let next = gcode();
        window.upload(&next);
        window.following.start(&next.0.job, pairs(&next.0, &seen), CLICK).expect("sent");
        assert_eq!(window.refused("start"), Reason::EarlierStartUnclear);
        assert_eq!(starts(&printer), 1, "{on_start:?}");
        locked(&printer.machine).on_start = OnStart::Print;
        window.following.it_did_not_start(&load.0.job).expect("sent");
        window.until_seen("the person's answer", job_is(JobState::NotStarted));
        window.following.start(&next.0.job, pairs(&next.0, &seen), CLICK).expect("sent");
        window.until_seen("the next print", |seen| seen.job.as_ref().is_some_and(|job| job.job == next.0.job && job.is == JobState::Running));
        assert_eq!(starts(&printer), 2);
    }
}

#[test]
fn an_abort_right_after_a_good_answer_is_a_refusal() {
    let (printer, journal) = (Printer::new(), Journal::new());
    locked(&printer.machine).on_start = OnStart::AbortSoon;
    let mut window = Window::open(&printer.sockets, kobra(), journal.file());
    let seen = window.ready();
    let load = gcode();
    window.upload(&load);
    window.following.start(&load.0.job, pairs(&load.0, &seen), CLICK).expect("sent");
    window.until_seen("the refusal", job_is(JobState::Refused(10111)));
    window.wait(Duration::from_secs(7));
    assert!(window.seen.as_ref().is_some_and(job_is(JobState::Refused(10111))));
}

#[test]
fn a_restart_during_a_start_finds_the_job_again_and_sends_nothing() {
    let (printer, journal) = (Printer::new(), Journal::new());
    locked(&printer.machine).on_start = OnStart::Silence;
    let mut window = Window::open(&printer.sockets, kobra(), journal.file());
    let seen = window.ready();
    let load = gcode();
    window.upload(&load);
    window.following.start(&load.0.job, pairs(&load.0, &seen), CLICK).expect("sent");
    window.until_seen("the sending", job_is(JobState::Sending));
    while starts(&printer) == 0 {
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(window);
    let mut window = Window::open(&printer.sockets, kobra(), journal.file());
    window.until_seen("the doubt", |seen| job_is(JobState::Unclear)(seen) && seen.contact == Contact::Here);
    printer.print(&load.0.name);
    window.until_seen("the same job", job_is(JobState::Running));
    window.following.control(&load.0.job, Control::Pause).expect("sent");
    window.until_seen("the pause", |seen| seen.state.phase == Phase::Paused);
    assert_eq!(starts(&printer), 1);
}

#[test]
fn a_lost_connection_during_a_print_sends_nothing_again() {
    let (printer, journal) = (Printer::new(), Journal::new());
    let mut window = Window::open(&printer.sockets, kobra(), journal.file());
    let seen = window.ready();
    let load = gcode();
    window.upload(&load);
    window.following.start(&load.0.job, pairs(&load.0, &seen), CLICK).expect("sent");
    window.until_seen("the print", job_is(JobState::Running));
    printer.broker.cut();
    window.until_seen("the loss", |seen| matches!(seen.contact, Contact::Lost(_)));
    window.following.control(&load.0.job, Control::Stop).expect("sent");
    assert_eq!(window.refused("stop"), Reason::ConnectionLost);
    window.until_seen("contact", |seen| seen.contact == Contact::Here && seen.state.phase == Phase::Printing);
    window.wait(Duration::from_secs(2));
    assert!(window.seen.as_ref().is_some_and(job_is(JobState::Running)));
    assert_eq!((starts(&printer), locked(&printer.machine).controls.len()), (1, 0));
}

#[test]
fn uploads_that_are_cut_refused_or_changed_print_nothing() {
    let (printer, journal) = (Printer::new(), Journal::new());
    let mut window = Window::open(&printer.sockets, kobra(), journal.file());
    let seen = window.ready();
    locked(&printer.machine).cut_upload_at = Some(300_000);
    let load = gcode();
    assert_eq!(window.upload_fails(&load), Reason::UploadCut);
    window.following.start(&load.0.job, pairs(&load.0, &seen), CLICK).expect("sent");
    assert_eq!(window.refused("start"), Reason::NotUploaded);
    locked(&printer.machine).cut_upload_at = None;
    for (code, wanted) in [(19010, Reason::StorageFull), (19005, Reason::UploadRefused(19005))] {
        locked(&printer.machine).upload_code = code;
        assert_eq!(window.upload_fails(&gcode()), wanted);
    }
    locked(&printer.machine).upload_code = 200;
    let mut changed = gcode();
    changed.0.sha256 = "0".repeat(64);
    assert_eq!(window.upload_fails(&changed), Reason::FileChanged);
    assert_eq!(starts(&printer), 0);
    assert_eq!(locked(&printer.machine).files.len(), 3);
}

#[test]
fn what_is_not_proven_goes_to_the_official_program() {
    let blue = Wanted { tool: 1, color: [0, 0, 255], material: "PLA".to_owned() };
    let (printer, journal) = (Printer::new(), Journal::new());
    let mut window = Window::open(&printer.sockets, kobra(), journal.file());
    window.ready();
    let two = load(Kind::Gcode, 1000, vec![red(), blue.clone()]);
    assert_eq!(window.upload_fails(&two), Reason::SeveralColorsUnproven);
    let five = load(Kind::Gcode, 1000, (0..5).map(|tool| Wanted { tool, ..red() }).collect());
    assert_eq!(window.upload_fails(&five), Reason::TooManyColors);
    drop(window);
    let mut window = Window::open(&printer.sockets, Setup { are_several_colors_proven: true, ..kobra() }, journal.file());
    let seen = window.ready();
    window.upload(&two);
    window.following.start(&two.0.job, pairs(&two.0, &seen), CLICK).expect("sent");
    window.until_seen("the print", job_is(JobState::Running));
    let sent = locked(&printer.machine).starts[0]["ams_settings"]["ams_box_mapping"].clone();
    assert_eq!((&sent[0]["ams_index"], &sent[1]["ams_index"], &sent[1]["paint_index"]), (&json!(0), &json!(1), &json!(1)));
    for (model, has_ace) in [(Model::KobraX, true), (Model::KobraXAce, true), (Model::KobraXAce, false)] {
        let (printer, journal) = (Printer::new(), Journal::new());
        locked(&printer.machine).has_ace = has_ace;
        let mut window = Window::open(&printer.sockets, setup(model, None), journal.file());
        assert_eq!(window.ready().official_program, Some(Reason::AceUnproven));
        assert_eq!(window.upload_fails(&gcode()), Reason::AceUnproven);
    }
}

#[test]
fn a_printer_that_does_not_offer_direct_printing_says_why() {
    let cases: [(&str, fn(&Printer), Reason); 4] = [
        ("cloud", |printer| locked(&printer.machine).mode = "cloud", Reason::CloudMode),
        ("model", |printer| locked(&printer.machine).model = json!(20024), Reason::WrongModel),
        ("busy", |printer| locked(&printer.machine).login_code = 19002, Reason::TooManyConnections),
        ("vendor", |printer| *locked(&printer.broker.wants) = Some(Wants::Vendor), Reason::NeedsVendorCertificate),
    ];
    for (name, change, wanted) in cases {
        let (printer, journal) = (Printer::new(), Journal::new());
        change(&printer);
        let mut window = Window::open(&printer.sockets, kobra(), journal.file());
        let seen = window.until_seen(name, |seen| matches!(seen.contact, Contact::Lost(_)));
        assert_eq!(seen.contact, Contact::Lost(wanted.clone()), "{name}");
        assert_eq!(seen.official_program.is_some(), wanted.is_for_official_program());
    }
}

#[test]
fn the_printers_own_certificate_is_used_when_it_asks_for_one() {
    let (printer, journal) = (Printer::new(), Journal::new());
    *locked(&printer.broker.wants) = Some(Wants::Own);
    let mut window = Window::open(&printer.sockets, kobra(), journal.file());
    window.ready();
}

#[test]
fn another_printer_at_the_same_address_is_noticed() {
    let (printer, journal) = (Printer::new(), Journal::new());
    let mut window = Window::open(&printer.sockets, kobra(), journal.file());
    let known = window.until("the identity", |heard| if let Heard::Event(Event::Identity(identity)) = heard { Some(identity.clone()) } else { None });
    drop(window);
    let mut other = known.clone();
    other.certificate = "00".repeat(32);
    for (known, wanted) in [(slicer_printers::Identity { device: "another".to_owned(), ..known }, Reason::OtherPrinter), (other, Reason::CertificateChanged)] {
        let logins = printer.broker.logins.load(std::sync::atomic::Ordering::Acquire);
        let mut window = Window::open(&printer.sockets, Setup { known: Some(known), ..kobra() }, journal.file());
        let seen = window.until_seen("the difference", |seen| matches!(seen.contact, Contact::Lost(_)));
        assert_eq!(seen.contact, Contact::Lost(wanted));
        assert_eq!(printer.broker.logins.load(std::sync::atomic::Ordering::Acquire), logins, "the login was sent to another printer");
    }
}

#[test]
fn hostile_messages_change_nothing_and_never_end_the_program() {
    let (printer, journal) = (Printer::new(), Journal::new());
    let mut window = Window::open(&printer.sockets, kobra(), journal.file());
    let before = window.ready();
    let deep = format!("{}1{}", "[".repeat(100_000), "]".repeat(100_000));
    let topic = format!("anycubic/anycubicCloud/v1/printer/public/20030/{}/info/report", common::kobra::DEVICE);
    for body in ["", "{", "null", "5", "[]", deep.as_str(), "{\"type\":\"\"}", "{\"type\":\"info\",\"data\":5}", "{\"type\":\"info\",\"data\":[]}"] {
        let mut packet = (topic.len() as u16).to_be_bytes().to_vec();
        packet.extend(topic.as_bytes());
        packet.extend(body.as_bytes());
        printer.broker.raw(&common::packet(0x30, &packet));
    }
    for (kind, data) in [
        ("print", json!({"type": "print", "state": 5, "code": "x", "data": null})),
        ("print", json!({"type": "print", "state": "word nobody knows", "data": {"filename": "\u{202e}x"}})),
        ("multiColorBox", json!({"type": "multiColorBox", "data": {"multi_color_box": [{"id": -1, "slots": [{"index": 0, "status": 5, "type": "PLA".repeat(1000), "color": [1e300, "x", -5]}]}]}})),
        ("file", json!({"type": "file", "action": "deleteBatch", "code": 200})),
        ("file", json!({"type": "file", "action": "listLocal", "code": 200, "data": {"records": [{"filename": "never asked.gcode"}]}})),
        ("file", json!({"type": "file", "action": "fileDetails", "data": {"filename": "never listed.gcode"}})),
    ] {
        printer.report(kind, &data);
        printer.report(kind, &data);
    }
    window.following.refresh().expect("sent");
    window.until_seen("the same state again", |seen| seen.state.phase == Phase::Idle && seen.rolls == before.rolls && seen.contact == Contact::Here);
    assert!(!window.heard.iter().any(|heard| matches!(heard, Heard::Files(_) | Heard::Deleted(_) | Heard::Picture { .. })));
    printer.broker.raw(&[0x30, 0xFF, 0xFF, 0xFF, 0x7F]);
    window.until_seen("the loss", |seen| matches!(seen.contact, Contact::Lost(_)));
    window.ready();
}

fn listed(window: &mut Window) -> slicer_printers::FileList {
    window.following.list_files().expect("sent");
    window.until("the files", |heard| if let Heard::Files(list) = heard { Some(list.clone()) } else { None })
}

fn deleted(window: &mut Window) -> slicer_printers::Deleted {
    window.until("the end of the deletion", |heard| match heard {
        Heard::Deleted(deleted) => Some(deleted.clone()),
        Heard::Event(Event::Refused { why, .. }) => panic!("{why:?}"),
        _ => None,
    })
}

fn names(files: &[Stored]) -> Vec<&str> {
    files.iter().map(|file| file.name.as_str()).collect()
}

#[test]
fn files_are_listed_shown_and_deleted_only_when_chosen() {
    let (printer, journal) = (Printer::new(), Journal::new());
    let mut window = Window::open(&printer.sockets, kobra(), journal.file());
    window.ready();
    window.following.delete(vec![Stored { folder: "/".to_owned(), name: "vase.gcode".to_owned() }]).expect("sent");
    assert_eq!(window.refused("delete"), Reason::NotListed);
    let list = listed(&mut window);
    assert!(list.is_complete && list.free.is_none());
    let files: Vec<Stored> = list.files.iter().map(|file| file.file.clone()).collect();
    assert_eq!(names(&files), ["old one.gcode", "vase.gcode", "box.gcode.3mf"]);
    assert_eq!((list.files[0].bytes, list.files[0].changed, list.files[0].is_ours), (Some(1000), Some(1_798_137_000), false));
    window.following.picture(&files[1]).expect("sent");
    let mut picture = window.until("the picture", |heard| if let Heard::Picture { picture: Ok(file), .. } = heard { file.try_clone().ok() } else { None });
    let mut bytes = Vec::new();
    std::io::Seek::rewind(&mut picture).expect("back");
    std::io::Read::read_to_end(&mut picture, &mut bytes).expect("read");
    assert_eq!(bytes, b"a picture");
    window.following.delete(vec![Stored { folder: "/".to_owned(), name: "printer.cfg".to_owned() }]).expect("sent");
    assert_eq!(window.refused("delete"), Reason::NotListed);
    window.following.delete(vec![files[1].clone()]).expect("sent");
    let done = deleted(&mut window);
    assert_eq!((names(&done.gone), names(&done.kept), done.ended), (vec!["vase.gcode"], vec![], None));
    assert_eq!(locked(&printer.machine).deleted, ["vase.gcode"]);
}

#[test]
fn a_print_from_the_phone_stops_delete_all_at_once() {
    let (printer, journal) = (Printer::new(), Journal::new());
    {
        let mut machine = locked(&printer.machine);
        machine.files = (0..120).map(|number| format!("file {number:03}.gcode")).collect();
        machine.print_after_deletes = Some(3);
    }
    let mut window = Window::open(&printer.sockets, kobra(), journal.file());
    window.ready();
    let list = listed(&mut window);
    assert_eq!((list.files.len(), list.is_complete), (120, true));
    window.following.delete(list.files.into_iter().map(|file| file.file).collect()).expect("sent");
    let done = deleted(&mut window);
    assert_eq!((done.gone.len(), done.kept.len(), done.unknown.len(), done.ended), (3, 117, 0, Some(Reason::Printing)));
    window.following.delete(done.kept).expect("sent");
    assert_eq!(window.refused("delete"), Reason::Printing);
    assert_eq!(locked(&printer.machine).deleted.len(), 3);
}

#[test]
fn a_file_that_refuses_to_go_is_reported_and_the_rest_goes() {
    let (printer, journal) = (Printer::new(), Journal::new());
    locked(&printer.machine).stubborn = Some("old one.gcode".to_owned());
    let mut window = Window::open(&printer.sockets, kobra(), journal.file());
    window.ready();
    let list = listed(&mut window);
    window.following.delete(list.files.into_iter().map(|file| file.file).collect()).expect("sent");
    let done = deleted(&mut window);
    assert_eq!((names(&done.kept), done.gone.len(), done.ended), (vec!["old one.gcode"], 2, None));
}

#[test]
fn an_unclear_deletion_ends_the_run() {
    let (printer, journal) = (Printer::new(), Journal::new());
    {
        let mut machine = locked(&printer.machine);
        machine.silent_delete = Some("a.gcode".to_owned());
        machine.files = vec!["a.gcode".to_owned(), "b.gcode".to_owned(), "c.gcode".to_owned()];
    }
    let mut window = Window::open(&printer.sockets, kobra(), journal.file());
    window.ready();
    let list = listed(&mut window);
    window.following.delete(list.files.into_iter().map(|file| file.file).collect()).expect("sent");
    let done = deleted(&mut window);
    assert_eq!((done.gone.len(), names(&done.kept), done.ended), (0, vec!["a.gcode", "b.gcode", "c.gcode"], Some(Reason::Unclear)));
    assert_eq!(locked(&printer.machine).deleted, ["a.gcode"]);
}

#[test]
fn a_silent_printer_gets_no_start_and_loses_no_file() {
    let (printer, journal) = (Printer::new(), Journal::new());
    let mut window = Window::open(&printer.sockets, kobra(), journal.file());
    let seen = window.ready();
    let load = gcode();
    window.upload(&load);
    let list = listed(&mut window);
    locked(&printer.machine).is_mute = true;
    window.following.start(&load.0.job, pairs(&load.0, &seen), CLICK).expect("sent");
    assert_eq!(window.refused("start"), Reason::StateUnknown);
    window.following.delete(vec![list.files[0].file.clone()]).expect("sent");
    window.wait(Duration::from_secs(9));
    locked(&printer.machine).is_mute = false;
    let done = deleted(&mut window);
    assert_eq!((done.gone.len(), done.ended), (0, Some(Reason::StateUnknown)));
    assert_eq!((starts(&printer), locked(&printer.machine).deleted.len()), (0, 0));
}
