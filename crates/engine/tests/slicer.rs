use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use slicer_engine::fake::{Fake, Print};
use slicer_engine::{
    Cache, Cancel, Energy, Family, Finding, Job, Journal, Limits, Locks, Pictures, NotNow, Original, Problem, Progress, Quiet, QuietDesk, Request, Side, Slicer, Stopped, cost, totals,
};
use slicer_model::{
    Color, ColorId, Document, DocumentId, MachineId, Mesh, Object, ObjectId, PaletteSlot, Part, PartId, PartKind,
    Placement, PlacementId, Plate, PlateId, PlateSettings, ProfileUse, Purge, SettingValue, Settings, SlotIndex, Transform,
};
use slicer_package::Package;
use slicer_profiles::{A1_MINI, Catalog, KOBRA_X, KOBRA_X_ACE, Target};

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("slicer-engine-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("folder");
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn catalog() -> Catalog {
    Catalog::installed().expect("these tests read the profiles of the installed OrcaSlicer")
}

fn cube(size: f32) -> Mesh {
    let corner = |index: u32| [0, 1, 2].map(|axis| if index >> axis & 1 == 1 { size } else { 0.0 });
    let triangles = vec![
        [0, 2, 1], [1, 2, 3], [4, 5, 6], [5, 7, 6], [0, 1, 4], [1, 5, 4], [2, 6, 3], [3, 6, 7], [0, 4, 2], [2, 4, 6], [1, 3, 5], [3, 7, 5],
    ];
    Mesh { vertices: (0..8).map(corner).collect(), triangles }
}

fn placement(id: &str, x: f64, y: f64, colors: &[(u8, u8)]) -> Placement {
    let mut transform = Transform::IDENTITY;
    (transform.0[9], transform.0[10]) = (x, y);
    let color_map = colors.iter().map(|(color, slot)| (ColorId(*color), SlotIndex(*slot))).collect();
    Placement { id: PlacementId(id.into()), object: ObjectId("piece".into()), transform, printable: true, color_map }
}

fn plate(id: &str, target: &Target, colors: usize, placements: Vec<Placement>) -> Plate {
    let printer = &target.printer;
    let used = |profile| ProfileUse { profile, changes: Settings::new() };
    let slot = |index: usize| PaletteSlot {
        color: Color { red: index as u8 * 30, green: 200 - index as u8 * 20, blue: 90, alpha: 255 },
        name: format!("roll {index}"),
        feeder_place: None,
        filament: used(printer.normal_filament().id.clone()),
    };
    let volume = |from: usize, to: usize| if from == to { "0".to_owned() } else { (100 + 137 * (from * 5 + to * 3) % 700).to_string() };
    Plate {
        id: PlateId(id.into()),
        label: format!("Plate {id}"),
        machine: Some(target.machine.id.clone()),
        settings: PlateSettings {
            printer: used(printer.installed.id.clone()),
            process: used(printer.normal_process().id.clone()),
            plate_type: target.plate_type.into(),
            palette: (0..colors).map(slot).collect(),
            purge: Purge {
                multiplier: "1".into(),
                volumes: (0..colors).map(|from| (0..colors).map(|to| volume(from, to)).collect()).collect(),
                into_infill: false,
                into_objects: false,
                into_support: false,
            },
        },
        reserved_slots: BTreeSet::new(),
        copied_from: Vec::new(),
        accepted: Vec::new(),
        placements,
    }
}

fn document(plates: Vec<Plate>, catalog: &Catalog) -> Document {
    let part = |number: usize| Part {
        id: PartId(format!("part {number}")),
        name: format!("part {number}"),
        kind: PartKind::Normal,
        mesh: Arc::new(cube(10.0)),
        paint: Arc::default(),
        transform: Transform([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, number as f64]),
        color: Some(ColorId(number as u8 + 1)),
        overrides: Settings::new(),
        source: None,
    };
    let count = plates.iter().flat_map(|plate| &plate.placements).flat_map(|placement| placement.color_map.keys()).map(|color| color.0).max();
    let object = Object {
        id: ObjectId("piece".into()),
        name: "Piece".into(),
        color: ColorId(1),
        parts: (0..usize::from(count.unwrap_or(1))).map(part).collect(),
        overrides: Settings::new(),
        reserved_colors: BTreeSet::new(),
        source: None,
    };
    let profiles = catalog.targets.iter().flat_map(|target| target.printer.profiles());
    Document {
        id: DocumentId("test".into()),
        objects: BTreeMap::from([(object.id.clone(), object)]),
        profiles: profiles.map(|installed| (installed.id.clone(), installed.profile.clone())).collect(),
        plates,
        unplaced: Vec::new(),
        detached: Vec::new(),
        shelf: Vec::new(),
        units: BTreeMap::new(),
    }
}

fn request<'a>(document: &'a Document, catalog: &'a Catalog, plate: usize) -> Request<'a> {
    let plate = &document.plates[plate];
    let target = catalog.target(plate.machine.as_ref().expect("machine")).expect("target");
    Request { document, original: Original::NeverSaved, plate: &plate.id, target }
}

fn slicer(folder: &Folder, engine: Arc<Fake>) -> Slicer {
    Slicer {
        engine: Box::new(engine),
        locks: Locks { shared: folder.0.join("lock"), others: Vec::new() },
        cache: Cache { folder: folder.0.join("cache"), limit: 1 << 30 },
        journal: Some(Journal { folder: folder.0.join("journal"), limit: 1 << 20 }),
        limits: Limits::default(),
        quiet: QuietDesk::at_any_moment(Some(|| Ok(()))),
    }
}

fn run(slicer: &Slicer, request: Request) -> Result<slicer_engine::Slice, Problem> {
    slicer.slice(request, &Pictures::default(), &Cancel::default(), &mut |_| ())
}

fn four_colors() -> Vec<(u8, u8)> {
    vec![(1, 0), (2, 1), (3, 2), (4, 3)]
}

fn target<'a>(catalog: &'a Catalog, id: &str) -> &'a Target {
    catalog.target(&MachineId(id.into())).expect("target")
}

fn square(x: f32, y: f32) -> ([f32; 2], [f32; 2]) {
    ([x, y], [x + 10.0, y + 10.0])
}

fn text(path: &Path, entry: &str) -> String {
    String::from_utf8(Package::read(path).expect("package").bytes(entry).expect(entry)).expect("text")
}

#[test]
fn only_this_plate_goes_out_with_its_colors_from_one() {
    let (catalog, folder) = (catalog(), Folder::new("input"));
    let seven = target(&catalog, KOBRA_X_ACE);
    let mut first = plate("a", seven, 7, vec![placement("p1", 20.0, 20.0, &[(1, 5), (2, 2)])]);
    first.settings.process.changes.insert("layer_height".into(), SettingValue::One("0.12".into()));
    first.settings.process.changes.insert("enable_support".into(), SettingValue::One("1".into()));
    first.settings.process.changes.insert("support_interface_filament".into(), SettingValue::One("7".into()));
    let mut second = plate("b", seven, 3, vec![placement("p2", 50.0, 50.0, &[(1, 0), (2, 1)]), placement("p3", 90.0, 50.0, &[(1, 0), (2, 1)])]);
    second.settings.process.changes.insert("layer_height".into(), SettingValue::One("0.24".into()));
    let document = document(vec![first, second], &catalog);
    let job = Job::new(request(&document, &catalog, 0)).expect("job");
    assert_eq!(job.tools.iter().map(|tool| tool.slot.0).collect::<Vec<_>>(), [2, 5, 6]);
    let path = job.write(Original::NeverSaved, &folder.0).expect("written");

    let project: serde_json::Value = serde_json::from_str(&text(&path, "Metadata/project_settings.config")).expect("settings");
    assert_eq!(project["layer_height"], "0.12");
    assert_eq!(project["filament_colour"].as_array().map(Vec::len), Some(3));
    assert_eq!(project["flush_volumes_matrix"].as_array().map(Vec::len), Some(9));
    assert_eq!(project["flush_volumes_matrix"][1], document.plates[0].settings.purge.volumes[2][5]);
    assert_eq!(project["support_interface_filament"], "3");
    assert_eq!(project["filament_ids"].as_array().map(|codes| codes.iter().all(|code| code != "")), Some(true));
    let config = text(&path, "Metadata/model_settings.config");
    assert!(config.contains("key=\"plater_name\" value=\"\"") && !config.contains("Plate a") && !config.contains("Piece"), "{config}");

    let reopened = slicer_threemf::load(Package::read(&path).expect("package")).expect("loaded").document;
    assert_eq!(reopened.plates.len(), 1);
    assert_eq!(reopened.plates[0].placements.len(), 1);
    assert_eq!(reopened.plates[0].settings.palette.len(), 3);
    let entries = Package::read(&path).expect("package");
    assert!(entries.entries().all(|entry| !entry.starts_with("Auxiliaries/") && !entry.contains("plate_")));
}

#[test]
fn refuses_what_cannot_be_printed_before_starting() {
    let catalog = catalog();
    let (four, seven) = (target(&catalog, KOBRA_X), target(&catalog, KOBRA_X_ACE));
    let refused = |plate: Plate| {
        let document = document(vec![plate], &catalog);
        Job::new(request(&document, &catalog, 0)).map(|_| ()).expect_err("refused")
    };
    let mut blank = plate("a", four, 3, vec![placement("p", 20.0, 20.0, &[(1, 0), (2, 2)])]);
    blank.settings.purge.volumes[0][2] = String::new();
    assert_eq!(refused(blank.clone()), Problem::BlankPurge { from: 0, to: 1 });
    blank.settings.purge.volumes[0][2] = "300".into();
    blank.settings.purge.volumes[1][2] = String::new();
    let fine = document(vec![blank], &catalog);
    assert!(Job::new(request(&fine, &catalog, 0)).is_ok());

    let five: Vec<(u8, u8)> = (0..5).map(|color| (color + 1, color)).collect();
    assert_eq!(refused(plate("a", four, 7, vec![placement("p", 20.0, 20.0, &five)])), Problem::TooManyColors { colors: 5, places: 4 });
    assert_eq!(refused(plate("a", seven, 1, vec![placement("p", 255.0, 20.0, &[(1, 0)])])), Problem::OutsidePlate { pieces: vec!["Piece".into()] });
    assert_eq!(refused(plate("a", four, 1, Vec::new())), Problem::EmptyPlate);
    let mut hidden = placement("p", 20.0, 20.0, &[(1, 0)]);
    hidden.printable = false;
    assert_eq!(refused(plate("a", four, 1, vec![hidden])), Problem::EmptyPlate);

    let mut broken = document(vec![plate("a", four, 1, vec![placement("p", 20.0, 20.0, &[(1, 0)])])], &catalog);
    if let Some(object) = broken.objects.values_mut().next() {
        object.parts[0].mesh = Arc::new(Mesh { vertices: vec![[0.0; 3]], triangles: vec![[0, 1, 9]] });
    }
    assert_eq!(Job::new(request(&broken, &catalog, 0)).map(|_| ()), Err(Problem::BrokenMesh { piece: "Piece".into() }));

    let mut other = document(vec![plate("a", four, 1, vec![placement("p", 20.0, 20.0, &[(1, 0)])])], &catalog);
    other.plates[0].machine = Some(MachineId(A1_MINI.into()));
    assert!(matches!(Job::new(request(&other, &catalog, 0)).map(|_| ()), Err(Problem::OtherPrinter { .. })));

    let mut other_nozzle = fine.clone();
    other_nozzle.plates[0].settings.printer.changes.insert("nozzle_diameter".into(), slicer_model::SettingValue::Many(vec!["0.6".into()]));
    let refused = Job::new(request(&other_nozzle, &catalog, 0)).map(|_| ());
    assert!(matches!(&refused, Err(Problem::OtherPrinter { settings, .. }) if settings.ends_with(", 0.6 mm")), "{refused:?}");
}

#[test]
fn an_unchanged_plate_is_sliced_once_and_any_change_slices_again() {
    let (catalog, folder) = (catalog(), Folder::new("cache"));
    let mini = target(&catalog, A1_MINI);
    let mut document = document(vec![plate("a", mini, 1, vec![placement("p", 20.0, 20.0, &[(1, 0)])])], &catalog);
    let engine = Arc::new(Fake::new(Print { pieces: vec![square(20.0, 20.0)], layers: vec![vec![0]; 3], seconds: 600, height: 10.0, ..Print::default() }));
    let slicer = slicer(&folder, engine.clone());
    let first = run(&slicer, request(&document, &catalog, 0)).expect("sliced");
    assert!(!first.is_from_cache && first.report.grams() > 0.0);
    document.plates[0].label = "Other name".into();
    document.plates[0].settings.palette[0].feeder_place = Some(0);
    let again = run(&slicer, request(&document, &catalog, 0)).expect("cached");
    assert!(again.is_from_cache && again.label == "Other name");
    assert_eq!(again.report.tools[0].tool.feeder_place, Some(0));
    assert_eq!((engine.calls(), again.report.grams()), (1, first.report.grams()));
    assert!(slicer.find(request(&document, &catalog, 0), &Pictures::default()).expect("found").is_some());

    document.plates[0].settings.process.changes.insert("wall_loops".into(), SettingValue::One("5".into()));
    assert!(slicer.find(request(&document, &catalog, 0), &Pictures::default()).expect("looked").is_none());
    run(&slicer, request(&document, &catalog, 0)).expect("sliced");
    document.plates[0].placements[0].transform.0[9] += 1.0;
    run(&slicer, request(&document, &catalog, 0)).expect("sliced");
    document.plates[0].settings.palette[0].color.red ^= 1;
    let last = run(&slicer, request(&document, &catalog, 0)).expect("sliced");
    assert_eq!(engine.calls(), 4);
    let abandoned = folder.0.join("cache/work-4194999-0");
    std::fs::create_dir_all(&abandoned).expect("abandoned");
    std::fs::write(&last.gcode, "short").expect("damaged");
    let last = run(&slicer, request(&document, &catalog, 0)).expect("sliced");
    assert!(!last.is_from_cache);
    let size = std::fs::metadata(&last.gcode).expect("gcode").len();
    std::fs::write(&last.gcode, vec![0; size as usize]).expect("damaged with the same size");
    assert!(!run(&slicer, request(&document, &catalog, 0)).expect("sliced").is_from_cache);
    let left = std::fs::read_dir(folder.0.join("cache")).expect("cache").flatten();
    assert!(left.into_iter().all(|entry| !entry.file_name().to_string_lossy().starts_with("work-")));
}

#[test]
fn kobra_files_keep_the_engine_moves_and_split_the_weight() {
    let (catalog, folder) = (catalog(), Folder::new("kobra"));
    let four = target(&catalog, KOBRA_X);
    let document = document(vec![plate("a", four, 4, vec![placement("p", 20.0, 20.0, &four_colors())])], &catalog);
    let layers = vec![vec![0, 1, 2, 3], vec![3, 2, 1, 0], vec![0, 2]];
    let print = Print { pieces: vec![square(20.0, 20.0)], layers, tower: Some(square(100.0, 100.0)), seconds: 600, height: 10.0, ..Print::default() };
    let engine = Arc::new(Fake::new(print));
    let slicer = slicer(&folder, engine.clone());
    let slice = run(&slicer, request(&document, &catalog, 0)).expect("sliced");
    let report = &slice.report;
    let shares = report.tools.iter().fold([0.0; 4], |sum, used| {
        let grams = used.grams;
        [sum[0] + grams.piece, sum[1] + grams.support, sum[2] + grams.purge, sum[3] + grams.tower]
    });
    assert!(shares[0] > 0.0 && shares[1] == 0.0 && shares[2] > 1.0 && shares[3] > 0.0, "{shares:?}");
    assert!((report.grams_by_piece[0].expect("known") - shares[0]).abs() < 1e-9);
    assert_eq!((report.seconds, report.layers, engine.calls()), (600.0, 3, 1));
    assert!(report.engine.starts_with("FakeSlicer 1.0"), "{}", report.engine);

    let gcode = std::fs::read_to_string(&slice.gcode).expect("gcode");
    assert_eq!(gcode.matches("; thumbnail begin ").count(), 2);
    let again = slice.toolpaths().expect("read again");
    assert_eq!((again.layers.len(), again.seconds), (3, Some(600.0)));
    assert!(text(&slice.package, "Metadata/slice_info.config").contains("Anycubic Kobra X"));

    let kept = slicer.keep_as_reference(&slice).expect("kept");
    for name in ["plate.3mf", "plate_1.gcode", "plate.gcode.3mf", "report.json"] {
        assert!(kept.join(name).is_file(), "{name}");
    }
}

#[test]
fn a_crash_is_tried_once_more_and_written_down_without_names() {
    let (catalog, folder) = (catalog(), Folder::new("crash"));
    let four = target(&catalog, KOBRA_X);
    let document = document(vec![plate("a", four, 1, vec![placement("p", 20.0, 20.0, &[(1, 0)])])], &catalog);
    let print = Print { pieces: vec![square(20.0, 20.0)], layers: vec![vec![0]; 3], seconds: 600, height: 10.0, ..Print::default() };
    let once = Arc::new(Fake { crashes: 1, ..Fake::new(print.clone()) });
    let mut steps = Vec::new();
    let result = slicer(&folder, once.clone()).slice(request(&document, &catalog, 0), &Pictures::default(), &Cancel::default(), &mut |step| steps.push(step));
    assert!(result.is_ok() && once.calls() == 2 && steps.contains(&Progress::Retrying));
    let twice = Folder::new("crash-twice");
    let always = Arc::new(Fake { crashes: 9, ..Fake::new(print) });
    assert!(matches!(run(&slicer(&twice, always.clone()), request(&document, &catalog, 0)), Err(Problem::Crashed { code: Some(139), .. })));
    assert_eq!(always.calls(), 2);
    let written = std::fs::read_to_string(twice.0.join("journal/engine-failures.jsonl")).expect("journal");
    let entries: Vec<serde_json::Value> = written.lines().map(|line| serde_json::from_str(line).expect("json")).collect();
    assert_eq!(entries.len(), 2);
    assert_eq!((&entries[1]["cause"], &entries[1]["code"], &entries[1]["retried"]), (&"crashed".into(), &139.into(), &true.into()));
    assert_eq!((&entries[0]["triangles"], &entries[0]["open_edges"], &entries[0]["settings"]["layer_height"]), (&12.into(), &0.into(), &"0.2".into()));
    assert!(!written.contains("Piece") && !written.contains("Plate a") && !written.contains("/home"));
}

#[test]
fn a_result_is_checked_even_when_the_engine_says_it_worked() {
    let catalog = catalog();
    let four = target(&catalog, KOBRA_X);
    let pieces = vec![placement("p1", 20.0, 20.0, &[(1, 0), (2, 1)]), placement("p2", 80.0, 20.0, &[(1, 0), (2, 1)])];
    let document = document(vec![plate("a", four, 2, pieces)], &catalog);
    let good = Print { pieces: vec![square(20.0, 20.0), square(80.0, 20.0)], layers: vec![vec![0, 1]; 55], seconds: 600, ..Print::default() };
    let slice = |name: &str, fake: Fake| {
        let folder = Folder::new(name);
        run(&slicer(&folder, Arc::new(fake)), request(&document, &catalog, 0)).map(|slice| slice.report.findings)
    };
    let findings = slice("good", Fake::new(good.clone())).expect("sliced");
    assert_eq!(findings, [Finding::DrawnPictures]);
    let noted = slice("noted", Fake { note: Some("object piece_1 floats".into()), ..Fake::new(good.clone()) }).expect("sliced");
    assert!(noted.contains(&Finding::EngineNote { text: "object Piece floats".into() }));
    let is_bad = |result: Result<Vec<Finding>, Problem>| matches!(result, Err(Problem::BadResult { .. }));
    assert!(is_bad(slice("early", Fake { ends_early: true, ..Fake::new(good.clone()) })));
    assert!(is_bad(slice("short", Fake::new(Print { layers: vec![vec![0, 1]; 30], ..good.clone() }))));
    assert!(is_bad(slice("missing", Fake::new(Print { pieces: vec![square(20.0, 20.0)], ..good.clone() }))));
    assert!(is_bad(slice("foreign", Fake::new(Print { layers: vec![vec![0, 5]; 55], ..good.clone() }))));
    let unused = slice("unused", Fake::new(Print { layers: vec![vec![0]; 55], ..good.clone() })).expect("sliced");
    assert!(unused.contains(&Finding::UnusedColor { places: vec![1] }));
    let ignored = slice("ignored", Fake { changes_settings: true, ..Fake::new(good) }).expect("sliced");
    assert!(ignored.contains(&Finding::SettingIgnored { settings: vec!["wall_loops".into()] }));
}

#[test]
fn mini_files_name_the_printer_and_have_every_file_they_point_to() {
    let (catalog, folder) = (catalog(), Folder::new("mini"));
    let mini = target(&catalog, A1_MINI);
    let document = document(vec![plate("a", mini, 1, vec![placement("p", 20.0, 20.0, &[(1, 0)])])], &catalog);
    let engine = Arc::new(Fake::new(Print { pieces: vec![square(20.0, 20.0)], layers: vec![vec![0]; 3], seconds: 600, height: 10.0, ..Print::default() }));
    let slice = run(&slicer(&folder, engine), request(&document, &catalog, 0)).expect("sliced");
    let path = folder.0.join("out.gcode.3mf");
    slice.export_package(&path).expect("exported");
    let information = text(&path, "Metadata/slice_info.config");
    assert!(information.contains("key=\"printer_model_id\" value=\"N1\""));
    let package = Package::read(&path).expect("package");
    for relation in text(&path, "_rels/.rels").split("Target=\"/").skip(1) {
        let target = relation.split('"').next().expect("target");
        assert!(package.contains(target), "{target}");
    }
    let config = text(&path, "Metadata/model_settings.config");
    assert!(config.contains("key=\"plater_name\" value=\"\""));
    for key in ["gcode_file", "thumbnail_file", "thumbnail_no_light_file", "top_file", "pick_file"] {
        let entry = config.split(&format!("key=\"{key}\" value=\"")).nth(1).and_then(|rest| rest.split('"').next());
        assert!(package.contains(entry.expect(key)), "{key}");
    }
    assert_eq!(package.bytes("Metadata/plate_1.gcode").expect("gcode"), std::fs::read(&slice.gcode).expect("gcode"));
    assert_eq!(text(&path, "Metadata/plate_1.gcode.md5").len(), 32);
    let project: serde_json::Value = serde_json::from_str(&text(&path, "Metadata/project_settings.config")).expect("settings");
    assert_eq!(project["filament_ids"], serde_json::json!(["GFL99"]));
}

#[test]
fn problems_of_the_engine_reach_the_caller_and_leave_nothing_behind() {
    let (catalog, folder) = (catalog(), Folder::new("problems"));
    let mini = target(&catalog, A1_MINI);
    let document = document(vec![plate("a", mini, 1, vec![placement("p", 20.0, 20.0, &[(1, 0)])])], &catalog);
    let print = Print { pieces: vec![square(20.0, 20.0)], layers: vec![vec![0]; 3], seconds: 600, height: 10.0, ..Print::default() };
    for problem in [Problem::Unreachable, Problem::OutOfMemory { limit: 1 }, Problem::EngineMissing { family: Family::Bambu }] {
        let engine = Fake { problem: Some(problem.clone()), ..Fake::new(print.clone()) };
        assert_eq!(run(&slicer(&folder, Arc::new(engine)), request(&document, &catalog, 0)).map(|_| ()), Err(problem));
    }
    let slow = Arc::new(Fake { delay: Duration::from_secs(30), ..Fake::new(print) });
    let mut hurried = slicer(&folder, slow.clone());
    hurried.limits.time = Duration::from_millis(50);
    assert!(matches!(run(&hurried, request(&document, &catalog, 0)), Err(Problem::TimedOut { .. })));
    let cancel = Cancel::default();
    let started = std::time::Instant::now();
    let stopped = slicer(&folder, slow).slice(request(&document, &catalog, 0), &Pictures::default(), &cancel, &mut |progress| {
        if matches!(progress, Progress::Slicing { .. }) {
            cancel.cancel();
        }
    });
    assert!(matches!(stopped, Err(Problem::Cancelled)) && started.elapsed() < Duration::from_secs(5));
    assert_eq!(std::fs::read_dir(folder.0.join("cache")).expect("cache").count(), 0);
}

#[test]
fn a_full_disk_stops_before_slicing_and_the_cache_stays_small() {
    let (catalog, folder) = (catalog(), Folder::new("disk"));
    let mini = target(&catalog, A1_MINI);
    let mut document = document(vec![plate("a", mini, 1, vec![placement("p", 20.0, 20.0, &[(1, 0)])])], &catalog);
    let engine = Arc::new(Fake::new(Print { pieces: vec![square(20.0, 20.0)], layers: vec![vec![0]; 3], seconds: 600, height: 10.0, ..Print::default() }));
    let mut slicer = slicer(&folder, engine.clone());
    slicer.limits.free_disk = u64::MAX;
    assert!(matches!(run(&slicer, request(&document, &catalog, 0)), Err(Problem::DiskFull { .. })));
    assert_eq!(engine.calls(), 0);
    slicer.limits.free_disk = 0;
    slicer.cache.limit = 1;
    for loops in ["2", "3", "4"] {
        document.plates[0].settings.process.changes.insert("wall_loops".into(), SettingValue::One(loops.into()));
        assert!(run(&slicer, request(&document, &catalog, 0)).expect("sliced").gcode.is_file());
    }
    assert_eq!(std::fs::read_dir(folder.0.join("cache")).expect("cache").count(), 1);
}

#[test]
fn finds_merged_pieces_and_tower_or_support_outside() {
    let (catalog, folder) = (catalog(), Folder::new("checks"));
    let four = target(&catalog, KOBRA_X);
    let pieces = vec![placement("p1", 20.0, 20.0, &[(1, 0)]), placement("p2", 30.4, 20.0, &[(1, 0)]), placement("p3", 60.0, 20.0, &[(1, 0)])];
    let document = document(vec![plate("a", four, 1, pieces)], &catalog);
    let print = Print {
        pieces: vec![square(60.0, 20.0), square(20.0, 20.0), square(30.4, 20.0)],
        layers: vec![vec![0]; 2],
        tower: Some(square(255.0, 100.0)),
        support: Some(square(-3.0, 40.0)),
        seconds: 600,
        height: 10.0,
    };
    let slice = run(&slicer(&folder, Arc::new(Fake::new(print.clone()))), request(&document, &catalog, 0)).expect("sliced");
    let merged: Vec<_> = slice.report.findings.iter().filter_map(|finding| match finding {
        Finding::MergedPieces { pieces, .. } => Some(pieces.clone()),
        _ => None,
    }).collect();
    assert_eq!(merged, [[(0, 1)]]);
    let beyond = |finding: &Finding| match finding {
        Finding::TowerOutside(beyond) => Some(("tower", beyond.side)),
        Finding::SupportOutside(beyond) => Some(("support", beyond.side)),
        Finding::PieceOutside(beyond) => Some(("piece", beyond.side)),
        _ => None,
    };
    let outside: Vec<_> = slice.report.findings.iter().filter_map(beyond).collect();
    assert_eq!(outside, [("tower", Side::Right), ("support", Side::Left)]);
    assert!(slice.report.stops_printing());
    for finding in &slice.report.findings {
        assert!(!finding.cause().contains(['{', '?']) && finding.advice().len() > 5, "{finding:?}");
    }

    let folder = Folder::new("apart");
    let apart = Print { pieces: vec![square(60.0, 20.0), square(20.0, 20.0), square(30.6, 20.0)], tower: None, support: None, ..print };
    let slice = run(&slicer(&folder, Arc::new(Fake::new(apart))), request(&document, &catalog, 0)).expect("sliced");
    assert!(!slice.report.stops_printing(), "{:?}", slice.report.findings);
}

#[test]
fn a_tower_or_a_piece_through_a_piece_stops_the_print_and_marks_the_place() {
    let catalog = catalog();
    let four = target(&catalog, KOBRA_X);
    let two = |x: f64, y: f64| document(vec![plate("a", four, 1, vec![placement("p1", 20.0, 20.0, &[(1, 0)]), placement("p2", x, y, &[(1, 0)])])], &catalog);
    let good = Print { pieces: vec![square(20.0, 20.0), square(60.0, 20.0)], layers: vec![vec![0]; 3], tower: Some(square(100.0, 100.0)), seconds: 600, height: 10.0, ..Print::default() };
    let findings = |name: &str, document: &Document, print: Print| {
        let folder = Folder::new(name);
        let slice = run(&slicer(&folder, Arc::new(Fake::new(print))), request(document, &catalog, 0)).expect("sliced");
        let again = Fake::new(good.clone());
        let kept = run(&slicer(&folder, Arc::new(again)), request(document, &catalog, 0)).expect("kept");
        assert!(kept.is_from_cache && kept.report.stops_printing() == slice.report.stops_printing());
        (slice.report.stops_printing(), slice.report.findings.clone())
    };
    assert!(!findings("cross-good", &two(60.0, 20.0), good.clone()).0);
    let (stops, found) = findings("cross-tower", &two(60.0, 20.0), Print { tower: Some(square(25.0, 24.0)), ..good.clone() });
    let tower = found.iter().find(|finding| finding.key() == "tower_crosses").expect("found");
    assert!(stops && tower.spots().len() == 1 && !tower.cause().contains(['{', '?']) && tower.advice().len() > 5, "{found:?}");
    let [x, y, z] = tower.spots()[0].place();
    assert!((19.0..36.0).contains(&x) && (19.0..36.0).contains(&y) && z > 0.0, "{x} {y} {z}");
    let (stops, found) = findings("cross-pieces", &two(26.0, 25.0), Print { pieces: vec![square(20.0, 20.0), square(26.0, 25.0)], ..good.clone() });
    assert!(stops && found.iter().any(|finding| finding.key() == "pieces_cross") && !found.iter().any(|finding| finding.key() == "merged_pieces"), "{found:?}");
}

#[test]
fn cost_uses_each_roll_and_totals_say_what_is_missing() {
    let (catalog, folder) = (catalog(), Folder::new("cost"));
    let four = target(&catalog, KOBRA_X);
    let document = document(vec![plate("a", four, 2, vec![placement("p", 20.0, 20.0, &[(1, 0), (2, 1)])])], &catalog);
    let print = Print { pieces: vec![square(20.0, 20.0)], layers: vec![vec![0, 1]; 9], seconds: 3600, height: 10.0, ..Print::default() };
    let slice = run(&slicer(&folder, Arc::new(Fake::new(print))), request(&document, &catalog, 0)).expect("sliced");
    let report = &slice.report;
    let second = report.tools[1].tool.color;
    let prices = |material: &str, color: Color| (material == "PLA").then_some(if color == second { 200.0 } else { 100.0 });
    let own = cost(report, &prices, Some(Energy { watts: 100.0, price_per_kilowatt_hour: 1.0 }));
    let filament = report.tools[0].grams.total() * 0.1 + report.tools[1].grams.total() * 0.2;
    assert!(own.is_complete() && (own.total - filament - 0.1 * report.seconds / 3600.0).abs() < 1e-9);
    let missing = cost(report, &|_, color| (color != second).then_some(100.0), None);
    assert_eq!((missing.is_complete(), missing.by_tool[1], missing.without_price.len()), (false, None, 1));

    let all = totals(&[Some(report), None, Some(report)], &prices, None);
    assert_eq!((all.not_sliced.as_slice(), all.is_complete()), (&[1][..], false));
    assert!((all.cost - 2.0 * filament).abs() < 1e-9 && (all.grams.total() - 2.0 * report.grams()).abs() < 1e-9);
    assert_eq!((all.seconds, all.by_filament.len()), (2.0 * report.seconds, 2));
}

#[test]
fn a_quiet_slice_can_be_taken_over_stopped_and_switched_off() {
    let (catalog, folder) = (catalog(), Folder::new("quiet"));
    let mini = target(&catalog, A1_MINI);
    let mut other = plate("b", mini, 1, vec![placement("q", 40.0, 40.0, &[(1, 0)])]);
    other.settings.process.changes.insert("wall_loops".into(), SettingValue::One("5".into()));
    let document = document(vec![plate("a", mini, 1, vec![placement("p", 20.0, 20.0, &[(1, 0)])]), other], &catalog);
    let print = Print { pieces: vec![square(20.0, 20.0)], layers: vec![vec![0]; 3], seconds: 600, height: 10.0, ..Print::default() };
    let engine = Arc::new(Fake { delay: Duration::from_millis(1200), ..Fake::new(print) });
    let slicer = slicer(&folder, engine.clone());
    let begin = |quiet: &Quiet| slicer.slice_quietly(request(&document, &catalog, 0), &Pictures::default(), quiet);

    let started = engine.calls();
    std::thread::scope(|scope| {
        let quiet = Quiet::default();
        let running = scope.spawn({
            let quiet = quiet.clone();
            move || begin(&quiet)
        });
        while engine.calls() == started {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(begin(&Quiet::default()), Err(Stopped::NotNow(NotNow::AlreadySlicing))));
        let slice = run(&slicer, request(&document, &catalog, 0)).expect("taken over");
        assert!(quiet.is_promoted() && slice.is_from_cache && engine.calls() == started + 1);
        assert!(running.join().expect("joined").is_ok());
    });
    assert!(begin(&Quiet::default()).expect("ready").is_from_cache);

    slicer.quiet.allow(false);
    let second = || request(&document, &catalog, 1);
    assert!(matches!(slicer.slice_quietly(second(), &Pictures::default(), &Quiet::default()), Err(Stopped::NotNow(NotNow::SwitchedOff))));
    slicer.quiet.allow(true);
    let unsupported = Slicer { quiet: QuietDesk::at_any_moment(Some(|| Err("no controller".into()))), ..self::slicer(&folder, engine.clone()) };
    let answer = unsupported.slice_quietly(second(), &Pictures::default(), &Quiet::default());
    assert!(matches!(answer, Err(Stopped::NotNow(NotNow::Unsupported { reason })) if reason == "no controller"));

    let calls = engine.calls();
    std::thread::scope(|scope| {
        let quiet = Quiet::default();
        let running = scope.spawn({
            let (slicer, quiet, second) = (&slicer, quiet.clone(), second());
            move || slicer.slice_quietly(second, &Pictures::default(), &quiet)
        });
        while engine.calls() == calls {
            std::thread::sleep(Duration::from_millis(5));
        }
        let lock = std::fs::File::create(folder.0.join("lock")).expect("lock");
        lock.lock().expect("locked");
        let answer = running.join().expect("joined");
        assert!(matches!(answer, Err(Stopped::NotNow(NotNow::HeavyTool))), "{answer:?}");
    });
}

const LAYERS: &str = "Metadata/custom_gcode_per_layer.xml";
const RANGES: &str = "Metadata/layer_config_ranges.xml";

fn at_layers(inside: &str) -> String {
    format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<custom_gcodes_per_layer>\n<plate>\n<plate_info id=\"1\"/>\n{inside}<mode value=\"MultiAsSingle\"/>\n</plate>\n</custom_gcodes_per_layer>\n")
}

fn opened(folder: &Folder, document: &Document, extra: Option<(&str, String)>) -> (Document, slicer_threemf::Source) {
    let path = folder.0.join("own.3mf");
    slicer_threemf::save(document, None, &|_| Vec::new(), &path).expect("saved");
    let mut package = Package::read(&path).expect("package");
    if let Some((entry, text)) = extra {
        package.set(entry, text.into_bytes());
    }
    let loaded = slicer_threemf::load(package).expect("loaded");
    let mut opened = slicer_project::adopt(loaded.document);
    opened.plates[0].machine.clone_from(&document.plates[0].machine);
    (opened, loaded.source)
}

#[test]
fn everything_that_is_sent_decides_whether_a_slice_can_be_reused() {
    let (catalog, folder) = (catalog(), Folder::new("sent"));
    let four = target(&catalog, KOBRA_X);
    let base = document(vec![plate("a", four, 2, vec![placement("p", 20.0, 20.0, &[(1, 0), (2, 1)])])], &catalog);
    let print = Print { pieces: vec![square(20.0, 20.0)], layers: vec![vec![0, 1]; 3], seconds: 600, height: 11.0, ..Print::default() };
    let engine = Arc::new(Fake::new(print));
    let slicer = slicer(&folder, engine.clone());
    let is_new = |document: &Document, source: &slicer_threemf::Source| {
        let request = Request { original: Original::File(source), ..request(document, &catalog, 0) };
        let before = engine.calls();
        let quietly = slicer.slice_quietly(request, &Pictures::default(), &Quiet::default());
        assert!(quietly.is_ok(), "{quietly:?}");
        assert!(run(&slicer, request).expect("sliced").is_from_cache, "the click must find the quiet slice");
        engine.calls() > before
    };
    let (plain, plain_source) = opened(&folder, &base, None);
    assert!(is_new(&plain, &plain_source) && !is_new(&plain, &plain_source));
    let pause = "<layer top_z=\"2\" type=\"1\" extruder=\"1\" color=\"\" extra=\"\" gcode=\"M400 U1\"/>\n";
    let later = pause.replace("top_z=\"2\"", "top_z=\"4\"");
    let color = "<layer top_z=\"2\" type=\"2\" extruder=\"2\" color=\"#1EB45A\" extra=\"\" gcode=\"tool_change\"/>\n";
    let range = |height: &str| format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<objects>\n <object id=\"1\">\n  <range min_z=\"0\" max_z=\"4\">\n   <option opt_key=\"layer_height\">{height}</option>\n  </range>\n </object>\n</objects>\n");
    for (entry, text) in [
        (LAYERS, at_layers(pause)),
        (LAYERS, at_layers(&later)),
        (LAYERS, at_layers(color)),
        (RANGES, range("0.12")),
        (RANGES, range("0.28")),
    ] {
        let (document, source) = opened(&folder, &base, Some((entry, text.clone())));
        assert!(is_new(&document, &source), "{text}");
        assert!(!is_new(&document, &source), "{text}");
        let own = Request { original: Original::File(&source), ..request(&document, &catalog, 0) };
        let sent = Job::new(own).expect("job").write(own.original, &folder.0).expect("written");
        assert!(Package::read(&sent).expect("package").contains(entry), "{entry}");
    }
    let (document, source) = opened(&folder, &base, Some((LAYERS, at_layers(pause))));
    let forgetful = Slicer { cache: Cache { folder: folder.0.join("forgetful"), limit: 1 << 30 }, engine: Box::new(Fake { forgets_pauses: true, ..Fake::new(engine.print.clone()) }), ..self::slicer(&folder, engine.clone()) };
    let answer = run(&forgetful, Request { original: Original::File(&source), ..request(&document, &catalog, 0) });
    assert!(matches!(answer, Err(Problem::BadResult { reason }) if reason.contains("pauses")));

    type Change = fn(&mut Document);
    let changes: [Change; 9] = [
        |document| drop(document.plates[0].settings.process.changes.insert("wall_loops".into(), SettingValue::One("7".into()))),
        |document| drop(document.plates[0].settings.printer.changes.insert("machine_start_gcode".into(), SettingValue::One("G28".into()))),
        |document| drop(document.plates[0].settings.palette[0].filament.changes.insert("filament_flow_ratio".into(), SettingValue::Many(vec!["0.91".into()]))),
        |document| document.plates[0].settings.purge.volumes[0][1] = "555".into(),
        |document| document.plates[0].settings.purge.multiplier = "1.3".into(),
        |document| document.plates[0].settings.plate_type = "Cool Plate".into(),
        |document| document.objects.values_mut().for_each(|object| drop(object.overrides.insert("wall_loops".into(), SettingValue::One("4".into())))),
        |document| document.objects.values_mut().for_each(|object| drop(object.parts[0].overrides.insert("wall_loops".into(), SettingValue::One("5".into())))),
        |document| {
            for object in document.objects.values_mut() {
                let mut paint = (*object.parts[0].paint).clone();
                paint.color.set(3, "8");
                object.parts[0].paint = Arc::new(paint);
            }
        },
    ];
    for (number, change) in changes.into_iter().enumerate() {
        let mut document = plain.clone();
        change(&mut document);
        assert!(is_new(&document, &plain_source), "change {number}");
    }
    let mut renamed = plain.clone();
    renamed.id = DocumentId("other".into());
    renamed.plates[0].label = "Other".into();
    renamed.objects.values_mut().for_each(|object| object.name = "Other".into());
    assert!(!is_new(&renamed, &plain_source), "names are not printed");
}

#[test]
fn what_only_the_file_knows_about_a_plate_reaches_the_engine() {
    const CONFIG: &str = "Metadata/model_settings.config";
    const LAYERS: &str = "Metadata/custom_gcode_per_layer.xml";
    let (catalog, folder) = (catalog(), Folder::new("own-order"));
    let four = target(&catalog, KOBRA_X);
    let plates = ["a", "b"].map(|id| plate(id, four, 2, vec![placement(id, 50.0, 50.0, &[(1, 0), (2, 1)])]));
    let made = folder.0.join("made.3mf");
    slicer_threemf::save(&document(plates.to_vec(), &catalog), None, &|_| Vec::new(), &made).expect("saved");
    let order = "<metadata key=\"first_layer_print_sequence\" value=\"2 1\"/>";
    let pause = "<c><plate><plate_info id=\"2\"/><layer top_z=\"5\" type=\"1\" extruder=\"1\" gcode=\"M600\"/></plate></c>";
    for has_pause in [false, true] {
        let mut package = Package::read(&made).expect("read");
        let config = String::from_utf8(package.bytes(CONFIG).expect("config")).expect("text");
        let (first, second) = config.rsplit_once("<plate>").expect("two plates");
        package.set(CONFIG, format!("{first}<plate>{order}{second}").into_bytes());
        if has_pause {
            package.set(LAYERS, pause.into());
        }
        let mut loaded = slicer_threemf::load(package).expect("loads");
        for (index, plate) in loaded.document.plates.iter_mut().enumerate() {
            plate.id = PlateId(format!("saved before {index}"));
        }
        loaded.source.accept(&loaded.document);
        for plate in &loaded.document.plates {
            let request = Request { document: &loaded.document, original: Original::File(&loaded.source), plate: &plate.id, target: four };
            let own = folder.0.join(format!("{has_pause} {}", plate.id.0));
            std::fs::create_dir_all(&own).expect("folder");
            let input = Package::read(&Job::new(request).expect("a job").write(request.original, &own).expect("written")).expect("read");
            let is_second = *plate == loaded.document.plates[1];
            let config = String::from_utf8(input.bytes(CONFIG).expect("config")).expect("text");
            assert_eq!(config.contains(order), is_second, "{config}");
            let layers = String::from_utf8(input.bytes(LAYERS).unwrap_or_default()).expect("text");
            assert_eq!(layers.contains("M600"), is_second && has_pause);
        }
    }
}

#[test]
fn a_changed_temperature_reaches_every_nozzle_of_the_kobra() {
    let (catalog, folder) = (catalog(), Folder::new("nozzles"));
    let mut own = plate("a", target(&catalog, KOBRA_X), 2, vec![placement("p1", 20.0, 20.0, &[(1, 0), (2, 1)])]);
    own.settings.palette[1].filament.changes.insert("nozzle_temperature".into(), SettingValue::Many(vec!["207".into()]));
    let document = document(vec![own], &catalog);
    let path = Job::new(request(&document, &catalog, 0)).expect("job").write(Original::NeverSaved, &folder.0).expect("written");
    let values: serde_json::Value = serde_json::from_str(&text(&path, "Metadata/project_settings.config")).expect("settings");
    for key in ["nozzle_temperature", "nozzle_temperature_HS", "nozzle_temperature_BRASS"] {
        assert_eq!(values[key][1], "207", "{key}");
        assert_ne!(values[key][0], "207", "{key}");
    }
}

#[test]
fn settings_the_engine_does_not_know_are_told() {
    let (catalog, folder) = (catalog(), Folder::new("unknown"));
    let mut own = plate("a", target(&catalog, A1_MINI), 1, vec![placement("p1", 20.0, 20.0, &[(1, 0)])]);
    own.settings.process.changes.insert("wall_loops".into(), SettingValue::One("4".into()));
    let print = Print { pieces: vec![square(20.0, 20.0)], layers: vec![vec![0]; 50], seconds: 600, ..Print::default() };
    let told = |document: &Document, name: &str, fake: Fake| {
        let findings = run(&slicer(&Folder(folder.0.join(name)), Arc::new(fake)), request(document, &catalog, 0)).expect("sliced").report.findings;
        findings.into_iter().find(|finding| matches!(finding, Finding::SettingUnused { .. }))
    };
    let known = document(vec![own.clone()], &catalog);
    assert_eq!(told(&known, "known", Fake::new(print.clone())), None);
    own.settings.process.changes.insert("setting_of_tomorrow".into(), SettingValue::One("1".into()));
    let unknown = document(vec![own], &catalog);
    let forgets = Fake { forgets: Some("setting_of_tomorrow".into()), ..Fake::new(print) };
    let finding = told(&unknown, "unknown", forgets).expect("told");
    assert_eq!(finding, Finding::SettingUnused { settings: vec!["setting_of_tomorrow".into()] });
    assert!(!finding.stops_printing() && finding.cause_naming(&|_| "new thing".into()).contains("new thing"));
}

#[test]
fn commands_of_a_file_are_replaced_until_the_person_agrees_and_never_when_dangerous() {
    let (catalog, folder) = (catalog(), Folder::new("own-commands"));
    let four = target(&catalog, KOBRA_X);
    let engine = |heat: &str| {
        let mut document = document(vec![plate("a", four, 1, vec![placement("p", 20.0, 20.0, &[(1, 0)])])], &catalog);
        let code = format!("M117 a file of the test\n{heat}");
        document.plates[0].settings.printer.changes.insert("machine_start_gcode".into(), SettingValue::One(code));
        document
    };
    let start = |document: &Document, name: &str| {
        let own = folder.0.join(name);
        std::fs::create_dir_all(&own).expect("folder");
        let request = request(document, &catalog, 0);
        let job = Job::new(request).expect("a job");
        let input = Package::read(&job.write(request.original, &own).expect("written")).expect("read");
        let settings: serde_json::Value = serde_json::from_slice(&input.bytes("Metadata/project_settings.config").expect("settings")).expect("json");
        (settings["machine_start_gcode"].to_string(), job.own_commands)
    };
    let mild = engine("M104 S210");
    let (code, own) = start(&mild, "normal");
    assert!(!code.contains("a file of the test") && own.len() == 1 && own[0].danger.is_none());
    slicer_profiles::use_file_commands(&own);
    assert!(start(&mild, "approved").0.contains("a file of the test"));
    slicer_profiles::use_normal_commands(&own);
    assert!(!start(&mild, "normal again").0.contains("a file of the test"));

    let hot = engine("M104 S999");
    let own = start(&hot, "hot").1;
    assert!(own[0].danger.is_some());
    slicer_profiles::use_file_commands(&own);
    assert!(!start(&hot, "still normal").0.contains("S999"));
}

#[test]
fn a_color_or_a_command_lost_at_a_layer_stops_the_print() {
    let (catalog, folder) = (catalog(), Folder::new("lost-layers"));
    let four = target(&catalog, KOBRA_X);
    let base = document(vec![plate("a", four, 2, vec![placement("p", 20.0, 20.0, &[(1, 0), (2, 1)])])], &catalog);
    let layer = |kind: u8, height: &str, code: &str| format!("<layer top_z=\"{height}\" type=\"{kind}\" extruder=\"2\" color=\"\" extra=\"{code}\" gcode=\"{code}\"/>\n");
    let told = |name: &str, inside: &str, second_from: usize, forgets_codes: bool| {
        let own = Folder(folder.0.join(name));
        std::fs::create_dir_all(&own.0).expect("folder");
        let (document, source) = opened(&own, &base, Some((LAYERS, at_layers(inside))));
        let codes = slicer_profiles::own_commands(&document, &document.plates[0], &source.layer_codes(&document.plates[0]), four);
        slicer_profiles::use_file_commands(&codes);
        let layers = (0..55).map(|at| if at == 0 || at >= second_from { vec![0, 1] } else { vec![0] }).collect();
        let print = Print { pieces: vec![square(20.0, 20.0)], layers, seconds: 600, height: 11.0, ..Print::default() };
        let slicer = slicer(&own, Arc::new(Fake { forgets_codes, ..Fake::new(print) }));
        let request = Request { original: Original::File(&source), ..request(&document, &catalog, 0) };
        let slice = run(&slicer, request).expect("sliced");
        slice.report.findings.into_iter().find(|finding| matches!(finding, Finding::LayerChangeLost { .. }))
    };
    let color = layer(2, "4", "tool_change");
    assert_eq!(told("color", &color, 19, false), None);
    let lost = told("color lost", &color, 55, false).expect("told");
    assert_eq!(lost, Finding::LayerChangeLost { heights: vec!["4".into()] });
    assert!(lost.stops_printing() && lost.cause().contains("4 mm"));
    let code = layer(4, "6.2", "M117 hello&#10;; only a remark&#10;M117 {layer_num}");
    assert_eq!(told("code", &code, 55, false), None);
    assert_eq!(told("code lost", &code, 55, true), Some(Finding::LayerChangeLost { heights: vec!["6,2".into()] }));
    assert_eq!(told("above the print", &layer(4, "60", "M117 hello"), 55, true), None);
}

#[test]
fn settings_of_pieces_and_parts_are_all_in_the_file_for_the_engine() {
    let (catalog, folder) = (catalog(), Folder::new("piece-settings"));
    for (id, sequence) in [(KOBRA_X, "by layer"), (A1_MINI, "by object")] {
        let mut own = plate("a", target(&catalog, id), 1, vec![placement("p1", 20.0, 20.0, &[(1, 0)]), placement("p2", 60.0, 20.0, &[(1, 0)])]);
        own.settings.process.changes.insert("print_sequence".into(), SettingValue::One(sequence.into()));
        let mut document = document(vec![own], &catalog);
        for object in document.objects.values_mut() {
            object.overrides.insert("wall_loops".into(), SettingValue::One("7".into()));
            object.parts[0].overrides.insert("sparse_infill_density".into(), SettingValue::One("63%".into()));
            object.overrides.insert("note_of_the_file".into(), SettingValue::One("a & \"b\"".into()));
        }
        let path = Job::new(request(&document, &catalog, 0)).expect("job").write(Original::NeverSaved, &folder.0).expect("written");
        let config = text(&path, "Metadata/model_settings.config");
        assert!(config.contains("key=\"wall_loops\" value=\"7\"") && config.contains("key=\"sparse_infill_density\" value=\"63%\""), "{config}");
    }
}

#[test]
fn a_collision_without_a_purge_tower_is_between_pieces() {
    let (catalog, folder) = (catalog(), Folder::new("collision"));
    let four = target(&catalog, KOBRA_X);
    for (colors, wanted) in [(1, Problem::PiecesCollide), (2, Problem::TowerCollides)] {
        let map: &[(u8, u8)] = if colors == 1 { &[(1, 0)] } else { &[(1, 0), (2, 1)] };
        let document = document(vec![plate("a", four, colors, vec![placement("p", 20.0, 20.0, map)])], &catalog);
        let engine = Fake { problem: Some(Problem::TowerCollides), ..Fake::default() };
        let answer = run(&slicer(&folder, Arc::new(engine)), request(&document, &catalog, 0));
        assert_eq!(answer.err(), Some(wanted));
    }
}

#[test]
fn the_number_of_a_color_in_the_package_is_its_place_in_the_printer() {
    let (catalog, folder) = (catalog(), Folder::new("places"));
    let seven = target(&catalog, KOBRA_X_ACE);
    let written = |color: Color| format!("#{:02X}{:02X}{:02X}", color.red, color.green, color.blue);
    let cases: [(&[usize], &[Option<u8>]); 7] = [
        (&[0, 1], &[None; 7]),
        (&[2, 5, 6], &[None; 7]),
        (&[0, 1], &[Some(1), Some(0)]),
        (&[0, 1, 2], &[Some(6), Some(2), Some(3)]),
        (&[4], &[None, None, Some(1), None, Some(2)]),
        (&[0, 1, 2, 3], &[Some(3), Some(2), Some(1), Some(0)]),
        (&[0, 1, 2, 3, 4, 5, 6], &[Some(6), None, Some(0), None, Some(3), None, Some(1)]),
    ];
    for (number, (used, chosen)) in cases.into_iter().enumerate() {
        let map: Vec<(u8, u8)> = (1_u8..).zip(used).map(|(color, slot)| (color, *slot as u8)).collect();
        let mut own = plate("a", seven, 7, vec![placement("p1", 20.0, 20.0, &map)]);
        own.settings.palette.iter_mut().zip(chosen).for_each(|(slot, place)| slot.feeder_place = *place);
        let whole = document(vec![own], &catalog);
        let made = folder.0.join(format!("made {number}.3mf"));
        slicer_threemf::save(&whole, None, &|_| Vec::new(), &made).expect("saved");
        let mut package = Package::read(&made).expect("read");
        let pause = "<c><plate><plate_info id=\"1\"/><layer top_z=\"5\" type=\"1\" extruder=\"1\" gcode=\"M600\"/></plate></c>";
        package.set("Metadata/custom_gcode_per_layer.xml", pause.into());
        let mut loaded = slicer_threemf::load(package).expect("loads");
        for (slot, before) in loaded.document.plates[0].settings.palette.iter_mut().zip(&whole.plates[0].settings.palette) {
            slot.feeder_place = before.feeder_place;
        }
        loaded.source.accept(&loaded.document);
        for (document, original) in [(&whole, Original::NeverSaved), (&loaded.document, Original::File(&loaded.source))] {
            let plate = &document.plates[0];
            let used: BTreeSet<usize> = plate.placements[0].color_map.values().map(|slot| usize::from(slot.0)).collect();
            let places = slicer_project::roll_places(document, plate, 7);
            let job = Job::new(Request { document, original, plate: &plate.id, target: seven }).expect("job");
            let own = folder.0.join(format!("{number} {}", matches!(original, Original::NeverSaved)));
            std::fs::create_dir_all(&own).expect("folder");
            let path = job.write(original, &own).expect("written");
            let values: serde_json::Value = serde_json::from_str(&text(&path, "Metadata/project_settings.config")).expect("settings");
            let reopened = slicer_threemf::load(Package::read(&path).expect("package")).expect("loaded").document;
            let count = values["filament_colour"].as_array().expect("colors").len();
            for slot in &used {
                let place = places.iter().position(|known| known.is_some_and(|known| usize::from(known.0) == *slot)).expect("a place");
                let color = plate.settings.palette[*slot].color;
                assert!(values["filament_colour"][place].as_str().expect("a color").starts_with(&written(color)), "case {number}");
                assert_eq!((usize::from(job.tools[place].slot.0), job.tools[place].is_used), (*slot, true), "case {number}");
                for other in used.iter().filter(|other| *other != slot) {
                    let to = places.iter().position(|known| known.is_some_and(|known| usize::from(known.0) == *other)).expect("a place");
                    assert_eq!(values["flush_volumes_matrix"][place * count + to], plate.settings.purge.volumes[*slot][*other], "case {number}");
                }
            }
            assert_eq!(job.tools.iter().filter(|tool| tool.is_used).count(), used.len());
            let colors = |document: &Document| {
                let plate = &document.plates[0];
                let placement = &plate.placements[0];
                let object = &document.objects[&placement.object];
                let slots = object.parts.iter().map(|part| part.color.unwrap_or(object.color)).filter_map(|color| placement.color_map.get(&color));
                slots.map(|slot| written(plate.settings.palette[usize::from(slot.0)].color)).collect::<Vec<_>>()
            };
            assert_eq!(colors(&reopened), colors(document), "case {number}");
        }
    }
}

#[test]
fn another_color_starts_the_first_layer_when_it_can() {
    let (catalog, folder) = (catalog(), Folder::new("first-layer"));
    let order = |id: &str, is_flat: bool, name: &str| {
        let mut document = document(vec![plate("a", target(&catalog, id), 3, vec![placement("p1", 20.0, 20.0, &[(1, 0), (2, 1), (3, 2)])])], &catalog);
        if is_flat {
            document.objects.values_mut().flat_map(|object| &mut object.parts).for_each(|part| part.transform.0[11] = 0.0);
        }
        let own = folder.0.join(name);
        std::fs::create_dir_all(&own).expect("folder");
        let target = target(&catalog, id);
        let job = Job::new(Request { document: &document, original: Original::NeverSaved, plate: &document.plates[0].id, target }).expect("job");
        assert_eq!(job.tools.iter().map(|tool| tool.slot.0).collect::<Vec<_>>(), [0, 1, 2]);
        let config = text(&job.write(Original::NeverSaved, &own).expect("written"), "Metadata/model_settings.config");
        config.lines().find(|line| line.contains("first_layer_print_sequence")).map(|line| line.trim().to_owned())
    };
    let wanted = "<metadata key=\"first_layer_print_sequence\" value=\"2 3 1\"/>";
    assert_eq!(order(KOBRA_X, true, "flat").as_deref(), Some(wanted));
    assert_eq!(order(KOBRA_X, false, "tower"), None);
}

#[test]
fn a_first_color_the_official_window_leaves_out_is_told() {
    let (catalog, folder) = (catalog(), Folder::new("first-roll"));
    let document = document(vec![plate("a", target(&catalog, KOBRA_X), 2, vec![placement("p1", 20.0, 20.0, &[(1, 0), (2, 1)])])], &catalog);
    let told = |name: &str, layers: Vec<Vec<u8>>| {
        let print = Print { pieces: vec![square(20.0, 20.0)], layers, seconds: 600, ..Print::default() };
        let slice = run(&slicer(&Folder(folder.0.join(name)), Arc::new(Fake::new(print))), request(&document, &catalog, 0)).expect("sliced");
        slice.report.findings.into_iter().find(|finding| matches!(finding, Finding::RollNotListed { .. }))
    };
    let split = |first: u8, second: u8| [vec![vec![first]; 20], vec![vec![second]; 35]].concat();
    let finding = told("lost", split(0, 1)).expect("told");
    assert!(!finding.stops_printing() && !finding.cause().contains('{'), "{finding:?}");
    assert_eq!(told("other first", split(1, 0)), None);
    assert_eq!(told("comes back", vec![vec![0, 1]; 55]), None);
}

#[test]
fn a_warning_is_another_one_when_its_place_or_color_changes() {
    let tool = |red: u8| slicer_engine::ToolUse {
        tool: slicer_engine::Tool { slot: SlotIndex(0), color: Color { red, green: 0, blue: 0, alpha: 255 }, material: "PLA".into(), name: String::new(), feeder_place: None, is_used: true },
        grams: Default::default(),
    };
    let unused = |place: usize| Finding::UnusedColor { places: vec![place] };
    let known = unused(1).content(&[tool(1), tool(2)]);
    assert_eq!((known.len(), &known), (32, &unused(1).content(&[tool(9), tool(2)])), "another roll does not matter");
    let others = [unused(0).content(&[tool(1), tool(2)]), unused(1).content(&[tool(1), tool(3)]), Finding::RollNotListed { place: 1 }.content(&[tool(1), tool(2)])];
    assert!(!others.contains(&known));
    assert!(Finding::RollNotListed { place: 0 }.is_asked_at_every_print() && !unused(1).is_asked_at_every_print());
}
