mod common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use serde_json::json;
use slicer_editor::{Batch, Command, Origin};
use slicer_mcp::{Control, FilamentUse, Outside, Refusal, SliceRequest, SliceResult, Slicing};
use slicer_model::*;

#[derive(Default)]
struct Slow {
    is_slicing: AtomicBool,
    may_end: AtomicBool,
    sliced: Mutex<Vec<Document>>,
}

impl Slicing for Slow {
    fn slice(&self, request: &SliceRequest, _: &Control) -> Result<SliceResult, Refusal> {
        self.sliced.lock().expect("free").push(request.document.clone());
        self.is_slicing.store(true, Ordering::Release);
        while !self.may_end.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(SliceResult {
            details: Default::default(),
            seconds: 3600,
            filaments: vec![FilamentUse { slot: SlotIndex(0), grams: 10.0, wasted_grams: 0.0 }],
            object_grams: Vec::new(), object_rolls: Vec::new(), waste_causes: Vec::new(),
            first_color: None,
            safe_to_print: true,
            warnings: Vec::new(),
        })
    }

    fn export(&self, _: &SliceRequest, _: &std::path::Path, _: &Control) -> Result<(), Refusal> {
        Err(Refusal::Cancelled)
    }
}

#[test]
fn a_slice_made_before_the_person_changed_the_piece_is_not_kept_as_current() {
    let mut start = document(1, block([60.0, 40.0, 3.0]));
    start.plates[0].machine = Some(MachineId("kobra_x".into()));
    start.plates[0].placements.truncate(1);
    start.objects.remove(&ObjectId("lid".into()));
    let folder = Folder::new();
    write_ours(&start, &folder.files().join("piece.3mf"));
    let slicing = Arc::new(Slow::default());
    let app = App::new(&folder, Outside { slicing: slicing.clone(), ..Outside::default() }, quick());
    let mut claude = Client::new(&folder, true);
    claude.ok("open_document", json!({"path": "piece"}));
    let fill = claude.start("fill_plate", json!({"max_hours": 20}));
    while !slicing.is_slicing.load(Ordering::Acquire) {
        claude.receive(Duration::from_millis(5));
    }
    app.with(|workspace| {
        let tab = workspace.active().expect("a tab").id.clone();
        let set = [("wall_loops".to_owned(), SettingValue::One("7".into()))].into();
        let change = Command::ChangeOverrides { object: ObjectId("keychain".into()).into(), part: None, set, reset: Vec::new() };
        workspace.run(&tab, Batch::new(Origin::Person, "walls", vec![change])).expect("open").expect("accepted");
    });
    slicing.may_end.store(true, Ordering::Release);
    let (answer, _) = claude.end(fill);
    let (now, is_fresh) = app.with(|workspace| {
        let tab = workspace.active().expect("a tab");
        let document = tab.editor.document().clone();
        let plate = document.plates[0].id.clone();
        (document, workspace.slice_of(&tab.id, &plate).is_some())
    });
    let sliced = slicing.sliced.lock().expect("free").last().cloned().expect("sliced");
    assert!(!is_fresh || sliced.objects == now.objects, "{answer}");
}

fn with_pause(path: &std::path::Path, start: &Document, height: Option<&str>) {
    write_ours(start, path);
    let mut package = slicer_package::Package::read(path).expect("written");
    if let Some(height) = height {
        let pause = format!("<custom_gcodes_per_layer><plate><plate_info id=\"1\"/><layer top_z=\"{height}\" type=\"1\" extruder=\"1\" color=\"\" extra=\"\" gcode=\"M400 U1\"/></plate></custom_gcodes_per_layer>");
        package.set("Metadata/custom_gcode_per_layer.xml", pause.into_bytes());
        package.write(path).expect("written");
    }
}

fn until(what: &str, mut is_done: impl FnMut() -> bool) {
    let started = std::time::Instant::now();
    while !is_done() {
        assert!(started.elapsed() < Duration::from_secs(20), "{what} did not come");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn one_piece() -> Document {
    let mut start = document(1, block([60.0, 40.0, 3.0]));
    start.plates[0].machine = Some(MachineId("kobra_x".into()));
    start.plates[0].placements.truncate(1);
    start.objects.remove(&ObjectId("lid".into()));
    start
}

#[test]
fn a_slice_is_never_shown_for_a_plate_that_changed_after_it_started() {
    let folder = Folder::new();
    write_ours(&one_piece(), &folder.files().join("piece.3mf"));
    let slicing = Arc::new(Slow::default());
    let app = App::new(&folder, Outside { slicing: slicing.clone(), ..Outside::default() }, quick());
    let mut claude = Client::new(&folder, true);
    claude.ok("open_document", json!({"path": "piece"}));
    let place = app.with(|workspace| {
        let tab = workspace.active().expect("a tab");
        (tab.id.clone(), tab.editor.document().plates[0].id.clone())
    });
    let is_shown = |app: &App| {
        let (tab, plate) = place.clone();
        app.with(move |workspace| workspace.slice_of(&tab, &plate).is_some())
    };
    let slice = |app: &App| {
        let (tab, plate) = place.clone();
        slicing.is_slicing.store(false, Ordering::Release);
        slicing.may_end.store(false, Ordering::Release);
        app.desk(move |desk| desk.slice(&tab, &plate, Control::default()));
        until("the slice", || slicing.is_slicing.load(Ordering::Acquire));
    };
    let ended = |app: &App| {
        app.with(|workspace| drop(workspace.take_events()));
        slicing.may_end.store(true, Ordering::Release);
        until("the end", || app.with(|workspace| workspace.take_events().iter().any(|event| matches!(event, slicer_mcp::WindowEvent::Sliced { .. }))));
    };
    slice(&app);
    ended(&app);
    assert!(is_shown(&app));

    let changes: [fn(&Document) -> Command; 5] = [
        |document| {
            let object = document.objects.keys().next().expect("a piece").clone();
            let transforms = (1..3).map(|step| {
                let mut transform = document.plates[0].placements[0].transform.clone();
                transform.0[10] += f64::from(step) * 60.0;
                transform
            });
            let positions = vec![slicer_editor::MemberPositions { object: object.clone().into(), plate: None, transforms: transforms.collect() }];
            Command::SetUnitCount { name: None, unit: slicer_editor::UnitTarget::OfObject(object.into()), count: std::num::NonZeroU32::new(3).expect("three"), positions }
        },
        |document| {
            let placement = &document.plates[0].placements[0];
            let mut transform = placement.transform.clone();
            transform.0[9] += 5.0;
            Command::SetTransforms { transforms: vec![(placement.id.clone().into(), transform)] }
        },
        |document| Command::ChangeSettings { plate: document.plates[0].id.clone().into(), section: slicer_editor::Section::Process, set: [("wipe_tower_x".to_owned(), SettingValue::One("33".into()))].into(), reset: Default::default() },
        |document| Command::Reshape { object: document.objects.keys().next().expect("a piece").clone().into(), change: [1.2, 0.0, 0.0, 0.0, 1.2, 0.0, 0.0, 0.0, 1.2] },
        |document| Command::ChangeColor { plate: document.plates[0].id.clone().into(), slot: SlotIndex(0), change: slicer_editor::SlotChange { color: Some(Color { red: 1, green: 2, blue: 3, alpha: 255 }), ..Default::default() } },
    ];
    for (number, change) in changes.into_iter().enumerate() {
        slice(&app);
        let tab = place.0.clone();
        app.with(move |workspace| {
            let command = change(workspace.active().expect("a tab").editor.document());
            workspace.run(&tab, Batch::new(Origin::Person, "change", vec![command])).expect("open").expect("accepted");
        });
        assert!(!is_shown(&app), "{number}: the slice of before");
        ended(&app);
        assert!(!is_shown(&app), "{number}: the slice that started before");
        slice(&app);
        ended(&app);
        assert!(is_shown(&app), "{number}");
    }
}

#[test]
fn a_pause_added_by_another_program_makes_the_slice_old_and_undo_takes_the_pause_back() {
    let folder = Folder::new();
    let path = folder.files().canonicalize().expect("real").join("piece.3mf");
    with_pause(&path, &one_piece(), None);
    let slicing = Arc::new(Slow::default());
    slicing.may_end.store(true, Ordering::Release);
    let app = App::new(&folder, Outside { slicing: slicing.clone(), ..Outside::default() }, quick());
    let report = app.desk(|desk| -> Box<dyn Fn(slicer_guard::Watched) + Send> { Box::new(desk.watch(Box::new(|_| {}))) });
    let mut claude = Client::new(&folder, true);
    claude.ok("open_document", json!({"path": "piece"}));
    claude.ok("slice", json!({"targets": ["p1"]}));
    let known = || {
        app.with(|workspace| {
            let tab = workspace.active().expect("a tab");
            let plate = tab.editor.document().plates[0].clone();
            (tab.source().map_or(0, |source| source.pauses(&plate)), workspace.slice_of(&tab.id, &plate.id).is_some())
        })
    };
    assert_eq!(known(), (0, true));
    let mut other = one_piece();
    other.plates[0].label = "Other".to_owned();
    for (theirs, pauses) in [(&one_piece(), 1), (&other, 0), (&other, 1)] {
        with_pause(&path, theirs, (pauses > 0).then_some("2"));
        report(slicer_guard::Watched { path: path.clone(), stamp: slicer_mcp::Stamp::of(&path) });
        until("the new version", || known().0 == pauses);
        assert_eq!(known(), (pauses, false));
        claude.ok("slice", json!({"targets": ["p1"]}));
        assert_eq!(known(), (pauses, true));
    }
    app.with(|workspace| {
        let tab = workspace.active().expect("a tab").id.clone();
        workspace.tab_mut(&tab).expect("a tab").editor.undo(Origin::Person).expect("undone");
    });
    assert_eq!(known(), (1, false), "the version before the label had a pause");
}
