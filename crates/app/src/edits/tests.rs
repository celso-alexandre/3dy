use slicer_view::arrange::Footprint;
use slicer_editor::{Batch, GestureId, Origin};
use slicer_model::{
    DocumentId, Mesh, Object, Paint, Part, PartId, PartKind, PlacementId, Plate, PlateId, PlateSettings, Profile, ProfileId, ProfileKind,
    ProfileUse, Purge, SettingValue, Settings,
};

use super::*;
use slicer_view::scene::Shapes;

const RED: Rgb = [200, 0, 0];
const BLUE: Rgb = [0, 0, 200];
const GREEN: Rgb = [0, 200, 0];

fn used(profile: &str) -> ProfileUse {
    ProfileUse { profile: ProfileId(profile.to_owned()), changes: Settings::new() }
}

fn profile(kind: ProfileKind, name: &str, values: &[(&str, &str)]) -> (ProfileId, Profile) {
    let value = |text: &str| SettingValue::One(text.to_owned());
    let values = values.iter().map(|(key, text)| ((*key).to_owned(), value(text))).collect();
    let profile = Profile { kind, name: name.to_owned(), source: "test".to_owned(), source_version: "1".to_owned(), values };
    (ProfileId(name.to_owned()), profile)
}

fn plate(name: &str, colors: &[Rgb], map: &[(u8, u8)]) -> Plate {
    let slot = |color: &Rgb| PaletteSlot { color: opaque(*color), name: String::new(), feeder_place: None, filament: used("filament") };
    let volumes = vec![vec![String::new(); colors.len()]; colors.len()];
    let purge = Purge { multiplier: "1".to_owned(), volumes, into_infill: false, into_objects: false, into_support: true };
    let settings = PlateSettings {
        printer: used("printer"),
        process: used("process"),
        plate_type: "Textured PEI Plate".to_owned(),
        palette: colors.iter().map(slot).collect(),
        purge,
    };
    let placement = Placement {
        id: PlacementId(format!("{name}-piece")),
        object: ObjectId("o1".to_owned()),
        transform: Transform([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 50.0, 50.0, 0.0]),
        printable: true,
        color_map: map.iter().map(|(color, slot)| (ColorId(*color), SlotIndex(*slot))).collect(),
    };
    Plate { id: PlateId(name.to_owned()), label: name.to_owned(), machine: None, settings, reserved_slots: Default::default(), copied_from: Vec::new(), accepted: Vec::new(), placements: vec![placement] }
}

fn box_mesh() -> Mesh {
    let vertices = (0..8).map(|i| [(i & 1) as f32 * 20.0, (i >> 1 & 1) as f32 * 20.0, (i >> 2) as f32 * 20.0]).collect();
    let quads = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
    let triangles = quads.iter().flat_map(|q: &[u32; 4]| [[q[0], q[1], q[2]], [q[0], q[2], q[3]]]).collect();
    Mesh { vertices, triangles }
}

fn document(plates: Vec<Plate>) -> Document {
    let mut paint = Paint::default();
    (2..6).for_each(|triangle| paint.set(triangle, "8"));
    let part = Part {
        id: PartId("p1".to_owned()),
        name: "box".to_owned(),
        kind: PartKind::Normal,
        mesh: Arc::new(box_mesh()),
        paint: Arc::new(PartPaint { color: paint, ..PartPaint::default() }),
        transform: Transform::IDENTITY,
        color: None,
        overrides: Settings::new(),
        source: None,
    };
    let object = Object {
        id: ObjectId("o1".to_owned()),
        name: "box".to_owned(),
        color: ColorId(1),
        parts: vec![part],
        overrides: Settings::new(),
        reserved_colors: Default::default(),
        source: None,
    };
    let printer = [("printer_model", "Bambu Lab A1"), ("printable_height", "256"), ("nozzle_volume", "100")];
    Document {
        id: DocumentId("d1".to_owned()),
        objects: BTreeMap::from([(object.id.clone(), object)]),
        profiles: BTreeMap::from([
            profile(ProfileKind::Printer, "printer", &printer),
            profile(ProfileKind::Process, "process", &[("layer_height", "0.2"), ("wall_loops", "2")]),
            profile(ProfileKind::Filament, "filament", &[("filament_type", "PLA")]),
        ]),
        plates,
        unplaced: Vec::new(),
        detached: Vec::new(),
        shelf: Vec::new(),
        units: BTreeMap::new(),
    }
}

pub fn sample() -> Document {
    let piece = &[(1, 0), (2, 1)];
    document(vec![plate("a", &[RED, BLUE], piece), plate("b", &[RED, BLUE], piece)])
}

struct Open {
    editor: Editor,
    shapes: Shapes,
}

impl Open {
    fn new(document: Document) -> Self {
        let mut editor = Editor::new(document);
        editor.set_machines(slicer_mcp::default_machines());
        Self { editor, shapes: Shapes::default() }
    }
    fn views(&mut self) -> Vec<PlateView> {
        self.shapes.update(self.editor.document());
        let document = self.editor.document();
        document.plates.iter().map(|plate| PlateView::new(document, plate, &self.shapes, &slicer_mcp::default_machines(), |slot| slot.to_string())).collect()
    }
    fn run(&mut self, commands: Vec<Command>) {
        self.editor.run(Batch::new(Origin::Person, "test", commands)).expect("the batch is valid");
    }
    fn paint(&mut self, plate: usize, from: Rgb, slot: usize) {
        let views = self.views();
        let piece = &views[plate].pieces[0];
        let is_from = |region: &u32| piece.slot(*region).is_some_and(|slot| views[plate].rolls[slot].color == from);
        let region = (0..piece.shape.colors.0.len() as u32).find(is_from).expect("a region of that color");
        let regions = visible_region(&views[plate], 0, region);
        let commands = paint_region(self.editor.document(), plate, &views[plate], 0, &regions, slot).expect("paintable");
        self.run(commands);
    }
    fn colors(&mut self) -> Vec<Vec<Rgb>> {
        let shown = |view: &PlateView| {
            let mut colors: Vec<Rgb> = view.used.iter().map(|slot| view.rolls[*slot].color).collect();
            colors.sort_unstable();
            colors
        };
        self.views().iter().map(shown).collect()
    }
}

#[test]
fn recoloring_a_whole_color_changes_one_plate_only() {
    let mut open = Open::new(document(vec![plate("a", &[RED, BLUE, GREEN], &[(1, 0), (2, 1)]), plate("b", &[RED, BLUE], &[(1, 0), (2, 1)])]));
    open.paint(0, RED, 2);
    assert_eq!(open.colors(), [vec![BLUE, GREEN], vec![BLUE, RED]]);
    open.editor.undo(Origin::Person).expect("undo");
    assert_eq!(open.colors(), [vec![BLUE, RED], vec![BLUE, RED]]);
}

#[test]
fn painting_part_of_a_color_reaches_every_copy_that_has_the_filament() {
    let mut two_islands = document(vec![
        plate("a", &[RED, BLUE, GREEN], &[(1, 0), (2, 1)]),
        plate("b", &[RED, BLUE], &[(1, 0), (2, 1)]),
        plate("c", &[GREEN, RED, BLUE], &[(1, 1), (2, 2)]),
    ]);
    let object = two_islands.objects.values_mut().next().expect("one object");
    let mut paint = Paint::default();
    (4..12).for_each(|triangle| paint.set(triangle, "8"));
    object.parts[0].paint = Arc::new(PartPaint { color: paint, ..PartPaint::default() });
    let mut open = Open::new(two_islands);
    let before = open.views()[0].pieces[0].shape.colors.0.iter().filter(|color| **color == 1).count();
    assert!(before > 1);
    open.paint(0, RED, 2);
    assert_eq!(open.colors(), [vec![BLUE, GREEN, RED], vec![BLUE, RED], vec![BLUE, GREEN, RED]]);
}

#[test]
fn the_rest_of_a_color_follows_and_frees_its_place() {
    let mut open = Open::new(document(vec![plate("a", &[RED, BLUE, GREEN], &[(1, 0), (2, 1)])]));
    let commands = recolor_rest(open.editor.document(), 0, 1, 0);
    open.run(commands);
    assert_eq!(open.colors(), [vec![RED]]);
}

#[test]
fn units_fill_the_plate_without_touching_and_then_stop() {
    let mut open = Open::new(document(vec![plate("a", &[RED, BLUE], &[(1, 0), (2, 1)])]));
    let object = ObjectId("o1".to_owned());
    let views = open.views();
    let (commands, reached) = set_units(&open.editor, &views, &object, 12);
    assert_eq!(reached, 12);
    open.run(commands.unwrap_or_default());
    let views = open.views();
    assert_eq!((views[0].copies(0), unit_count(open.editor.document(), &object)), (12, 12));
    let footprints: Vec<Footprint> = views[0].footprints().into_values().collect();
    assert!(footprints.iter().enumerate().all(|(at, first)| footprints[at + 1..].iter().all(|second| first.is_clear_of(second))));
    let (commands, reached) = set_units(&open.editor, &views, &object, 1000);
    assert_eq!(reached, 121);
    open.run(commands.unwrap_or_default());
    assert_eq!(open.views()[0].copies(0), reached);
    let views = open.views();
    let (commands, _) = set_units(&open.editor, &views, &object, 2);
    open.run(commands.unwrap_or_default());
    assert_eq!(open.views()[0].copies(0), 2);
}

fn workspace(document: Document) -> (slicer_mcp::Workspace, String) {
    let options = slicer_mcp::Options {
        machines: slicer_mcp::default_machines(),
        prices: std::env::temp_dir().join("slicer-app-no-prices"),
        folders: slicer_mcp::Folders::new([]),
        outside: slicer_mcp::Outside::default(),
    };
    let mut workspace = slicer_mcp::Workspace::new(options).expect("a workspace");
    let tab = workspace.add_document(document);
    (workspace, tab)
}

fn by_claude(document: &Document, operations: serde_json::Value) -> (Document, slicer_mcp::Answer) {
    let (mut workspace, tab) = workspace(document.clone());
    let revision = workspace.active().expect("open").editor.revision().0;
    let arguments = serde_json::json!({"label": "test", "base_rev": revision, "ops": operations});
    let mut step = workspace.call("edit", &arguments);
    let answer = loop {
        step = match step {
            slicer_mcp::Step::Answer(answer) => break answer,
            slicer_mcp::Step::Work { run, .. } => run(&slicer_mcp::Control::default())(&mut workspace),
            _ => panic!("the edit waits for somebody"),
        };
    };
    (workspace.tab_mut(&tab).expect("open").editor.document().clone(), answer)
}

fn by_click(document: &Document, machine: &Machine) -> Result<Document, slicer_mcp::PrinterRefusal> {
    let (mut workspace, tab) = workspace(document.clone());
    let change = workspace.printer_change(&tab, &document.plates[0].id, &machine.id)?;
    let editor = &mut workspace.tab_mut(&tab).expect("open").editor;
    editor.run(Batch::new(Origin::Person, "test", change.commands)).expect("valid");
    Ok(editor.document().clone())
}

#[test]
fn a_click_and_claude_give_the_same_document() {
    let mut far = plate("a", &[RED, BLUE, GREEN], &[(1, 0), (2, 2)]);
    far.placements[0].transform.0[9] = 230.0;
    let document = document(vec![far, plate("b", &[RED, BLUE], &[(1, 0), (2, 1)])]);
    for machine in &slicer_mcp::default_machines()[..2] {
        let clicked = by_click(&document, machine).expect("fits");
        let (asked, answer) = by_claude(&document, serde_json::json!([{"op": "plate", "plate": "p1", "machine": machine.id.0}]));
        assert!(!answer.failed, "{:?}", answer.data);
        assert_eq!(clicked, asked);
        assert_eq!(clicked.plates[0].machine, Some(machine.id.clone()));
        assert_eq!(clicked.plates[1], document.plates[1]);
        let mut open = Open::new(clicked);
        let bounds = open.views()[0].pieces_bounds().expect("a piece");
        assert!(bounds.min.min_element() >= -1e-6 && bounds.max.x <= 260.0);
    }
}

#[test]
fn too_many_colors_change_nothing_until_they_are_merged() {
    let mut open = Open::new(document(vec![plate("a", &[RED, BLUE, [210, 10, 10]], &[(1, 0), (2, 2)])]));
    let mini = &slicer_mcp::default_machines()[2];
    let before = open.editor.document().clone();
    assert!(matches!(by_click(&before, mini), Err(slicer_mcp::PrinterRefusal::TooManyColors { colors: 2, places: 1 })));
    let (asked, answer) = by_claude(&before, serde_json::json!([{"op": "plate", "plate": "p1", "machine": "a1_mini"}]));
    assert!(answer.failed && asked == before);
    let merge = merge_for_printer(&open.editor, &before.plates[0].id, mini, &slicer_mcp::default_machines()).expect("a way out");
    assert_eq!(merge.into, BTreeMap::from([(SlotIndex(2), SlotIndex(0))]));
    open.run(merge.commands);
    let view = &open.views()[0];
    assert_eq!((view.machine, view.used.len()), (Some(2), 1));
    open.editor.undo(Origin::Person).expect("one step");
    assert_eq!(open.editor.document().plates, before.plates);
}

#[test]
fn every_step_of_the_slider_is_recognized_again() {
    let Ok(catalog) = slicer_mcp::printer_catalog() else { return };
    let mut open = Open::new(document(vec![plate("a", &[RED, BLUE], &[(1, 0), (2, 1)])]));
    let machine = &slicer_mcp::default_machines()[0];
    let changed = by_click(open.editor.document(), machine).expect("fits");
    let printer = &catalog.target(&machine.id).expect("a target").printer;
    open = Open::new(changed);
    for step in [4, 0, 3, 1, slicer_profiles::NORMAL_STEP] {
        let command = choose_step(open.editor.document(), 0, printer, step).expect("a step");
        open.run(vec![command]);
        assert_eq!(step_of(open.editor.document(), 0, printer), Some(step));
    }
}

fn try_every_step(workspace: &mut slicer_mcp::Workspace, tab: &str, plate: usize, printer: &Printer) -> Vec<String> {
    let mut failures = Vec::new();
    for step in [4, 0, 3, 1, 2, 0, 1, 2, 3, 4] {
        let editor = &mut workspace.tab_mut(tab).expect("open").editor;
        let command = choose_step(editor.document(), plate, printer, step).expect("a step");
        if let Err(error) = workspace.run(tab, Batch::new(Origin::Person, "test", vec![command]).in_gesture(GestureId(step as u64))).expect("open") {
            failures.push(format!("step {step}: {error}"));
            continue;
        }
        let document = workspace.tab_mut(tab).expect("open").editor.document();
        let reached = step_of(document, plate, printer);
        if reached != Some(step) {
            failures.push(format!("step {step} reads back as {reached:?}"));
        }
        let process = &document.plates[plate].settings.process;
        let frozen = &document.profiles[&process.profile].values;
        let length = |value: &SettingValue| if let SettingValue::Many(texts) = value { Some(texts.len().max(1)) } else { None };
        for key in printer.step_values(step).expect("a step").keys() {
            let shapes = [frozen.get(key), process.changes.get(key)].map(|value| value.map(length));
            if let [Some(known), Some(own)] = shapes && known != own {
                failures.push(format!("step {step}: {key} has another shape"));
            }
        }
    }
    failures
}

#[test]
fn every_step_works_on_the_real_files_given() {
    let Some(list) = std::env::var_os("THREEDY_REAL_FILES") else { return };
    let list = std::fs::read_to_string(list).expect("a list of files");
    let catalog = slicer_mcp::printer_catalog().expect("the official apps");
    let (mut files, mut tries, mut failures) = (0, 0, std::collections::BTreeSet::new());
    for path in list.lines() {
        let Ok(opened) = slicer_mcp::open_project(std::path::Path::new(path)) else { continue };
        files += 1;
        let document = opened.editor.document();
        for plate in 0..document.plates.len().min(8) {
            for machine in &slicer_mcp::default_machines() {
                let printer = &catalog.target(&machine.id).expect("a target").printer;
                for is_chosen in [false, true] {
                    let (mut workspace, tab) = workspace(document.clone());
                    if is_chosen {
                        let Ok(change) = workspace.printer_change(&tab, &document.plates[plate].id, &machine.id) else { continue };
                        workspace.run(&tab, Batch::new(Origin::Person, "test", change.commands)).expect("open").expect("valid");
                    }
                    let found = try_every_step(&mut workspace, &tab, plate, printer);
                    tries += 10;
                    failures.extend(found.into_iter().map(|failure| format!("{} chosen {is_chosen}: {failure}", machine.id.0)));
                }
            }
        }
    }
    println!("{files} files, {tries} steps, {} kinds of failure", failures.len());
    assert!(files > 0 && failures.is_empty(), "{failures:#?}");
}

fn is_tower_clear(document: &Document, plate: &PlateId) -> Result<(), String> {
    match slicer_layout::settle_tower(document, &slicer_mcp::default_machines(), plate) {
        Ok(None) => Ok(()),
        Err(slicer_layout::Problem::NoPlaceForTower(_)) => Err("no place".to_owned()),
        other => Err(format!("in the way: {other:?}")),
    }
}

#[test]
fn towers_stay_clear_on_the_real_files_given() {
    let Some(list) = std::env::var_os("THREEDY_REAL_FILES") else { return };
    let list = std::fs::read_to_string(list).expect("a list of files");
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut failures = Vec::new();
    let catalog = slicer_mcp::printer_catalog().expect("the official apps");
    let mut others: Vec<Document> = Vec::new();
    let mut spent: BTreeMap<&str, f64> = BTreeMap::new();
    for path in list.lines() {
        let Ok(opened) = slicer_mcp::open_project(std::path::Path::new(path)) else { continue };
        let original = opened.editor.document();
        if original.objects.len() == 1 && others.len() < 7 {
            others.push(original.clone());
        }
        for plate in original.plates.iter().take(4).map(|plate| plate.id.clone()) {
            for machine in &slicer_mcp::default_machines()[..2] {
                let (mut own, tab) = workspace(original.clone());
                let Ok(change) = own.printer_change(&tab, &plate, &machine.id) else { continue };
                own.run(&tab, Batch::new(Origin::Person, "printer", change.commands)).expect("open").expect("valid");
                let document = own.tab_mut(&tab).expect("open").editor.document().clone();
                if slicer_layout::towers(&document, document.plates.iter().find(|own| own.id == plate).expect("a plate")).is_none() {
                    continue;
                }
                *counts.entry("plates with a tower".to_owned()).or_default() += 1;
                let first = document.plates.iter().find(|own| own.id == plate).and_then(|own| own.placements.first()).cloned().expect("a piece");
                let unit = unit_of(&document, &first.object).expect("a unit").id.clone();
                let mut steps: Vec<(&str, Vec<Command>)> = Vec::new();
                if let Some(commands) = unit_commands(&own.tab_mut(&tab).expect("open").editor, &first.object, 2, &[]) {
                    steps.push(("plus", commands));
                }
                if let Ok(commands) = own.fill_commands(&tab, &unit, &plate) {
                    steps.push(("fill", commands));
                }
                let start = std::time::Instant::now();
                let loose = own.loose_that_fit(&tab, &unit, &plate).unwrap_or_default();
                if let Some(commands) = loose.first().and_then(|(object, _)| own.loose_commands(&tab, &unit, &plate, &[(object.clone(), 1)]).ok()) {
                    steps.push(("loose", commands));
                }
                *spent.entry("loose").or_default() += start.elapsed().as_secs_f64();
                let start = std::time::Instant::now();
                let turn = counts.values().sum::<usize>();
                if let Some(other) = others.get(turn % others.len().max(1)) {
                    let target = catalog.target(&machine.id);
                    let into = slicer_import::Into::Plate(plate.clone());
                    if let Ok(joined) = slicer_import::join(&document, other, &into, target, &slicer_mcp::default_machines()) {
                        steps.push(("import", joined.commands));
                    }
                    if let Ok(replaced) = slicer_import::replace_piece(&document, &first.object, other, None, &slicer_import::Replacing::default()) {
                        steps.push(("replace", replaced.commands));
                    }
                }
                *spent.entry("import and replace").or_default() += start.elapsed().as_secs_f64();
                let at = document.plates.iter().position(|own| own.id == plate).expect("a plate") + 1;
                let unit_at = document.units.keys().position(|own| *own == unit).expect("a unit") + 1;
                for (name, operations) in [
                    ("claude count", serde_json::json!([{"op": "unit", "of": [format!("u{unit_at}")], "count": 3}])),
                    ("claude thin layers", serde_json::json!([{"op": "settings", "on": [format!("p{at}")], "set": {"layer_height": "0.08"}}])),
                    ("claude wide tower", serde_json::json!([{"op": "settings", "on": [format!("p{at}")], "set": {"prime_volume": "200", "prime_tower_width": "60"}}])),
                    ("claude arrange", serde_json::json!([{"op": "arrange", "plate": format!("p{at}")}])),
                ] {
                    let start = std::time::Instant::now();
                    let (after, answer) = by_claude(&document, operations);
                    let seconds = start.elapsed().as_secs_f64();
                    if seconds > 5.0 {
                        println!("{path} {name}: {seconds:.0} s");
                    }
                    *spent.entry(name).or_default() += seconds;
                    let answer = answer.data.to_string();
                    if answer.contains("\"error\"") {
                        *counts.entry(format!("{name}: refused")).or_default() += 1;
                        continue;
                    }
                    let was_stuck = is_tower_clear(&document, &plate).is_err();
                    let kind = match is_tower_clear(&after, &plate) {
                        Ok(()) => "clear",
                        Err(words) if words == "no place" && (was_stuck || answer.contains("purge_tower_has_no_place")) => "no place, said",
                        Err(words) => {
                            failures.push(format!("{path} {} {name}: {words}: {answer}", machine.id.0));
                            "wrong"
                        }
                    };
                    *counts.entry(format!("{name}: {kind}")).or_default() += 1;
                }
                let mut onto = first.transform.clone();
                (onto.0[9], onto.0[10]) = (30.0, 225.0);
                steps.push(("drag", vec![Command::SetTransforms { transforms: vec![(first.id.clone().into(), onto)] }]));
                for (name, commands) in std::iter::once(("printer", Vec::new())).chain(steps) {
                    let (mut other, tab) = workspace(document.clone());
                    let start = std::time::Instant::now();
                    let bare = other.tab_mut(&tab).expect("open").editor.dry_run(&Batch::new(Origin::Person, name, commands.clone())).err();
                    if let Some(error) = bare {
                        *counts.entry(format!("{name}: refused without the tower too, {}", error.kind.code())).or_default() += 1;
                        println!("{path} {name}: {error}");
                        continue;
                    }
                    if !commands.is_empty() {
                        other.run(&tab, Batch::new(Origin::Person, name, commands)).expect("open").expect("valid");
                    }
                    let seconds = start.elapsed().as_secs_f64();
                    if seconds > 5.0 {
                        println!("{path} {name}: {seconds:.0} s");
                    }
                    *spent.entry(name).or_default() += seconds;
                    let found = is_tower_clear(other.tab_mut(&tab).expect("open").editor.document(), &plate);
                    let kind = match &found {
                        Ok(()) => "clear",
                        Err(words) if words == "no place" => "no place",
                        Err(words) => {
                            let plate = other.tab_mut(&tab).expect("open").editor.document().plates.iter().find(|own| own.id == plate).cloned().expect("a plate");
                            let at = ["wipe_tower_x", "wipe_tower_y"].map(|key| plate.settings.process.changes.get(key).cloned());
                            failures.push(format!("{path} {} {name}: {words}, now at {at:?}, {} pieces", machine.id.0, plate.placements.len()));
                            "in the way"
                        }
                    };
                    *counts.entry(format!("{name}: {kind}")).or_default() += 1;
                }
            }
        }
    }
    println!("{counts:#?}\nseconds {spent:#?}");
    assert!(failures.is_empty(), "{failures:#?}");
}

fn two_objects() -> Document {
    let mut both = document(vec![plate("a", &[RED, BLUE], &[(1, 0), (2, 1)]), plate("b", &[RED, BLUE], &[(1, 0), (2, 1)])]);
    let mut other = both.objects.values().next().expect("one object").clone();
    other.id = ObjectId("o2".to_owned());
    other.parts[0].id = PartId("p2".to_owned());
    both.plates[1].placements[0].object = other.id.clone();
    both.objects.insert(other.id.clone(), other);
    both
}

fn pieces(open: &mut Open) -> Vec<usize> {
    open.views().iter().map(|view| view.items.len()).collect()
}

#[test]
fn joined_pieces_from_two_plates_are_counted_and_copied_together() {
    let mut open = Open::new(two_objects());
    let (first, second) = (ObjectId("o1".to_owned()), ObjectId("o2".to_owned()));
    let views = open.views();
    open.run(join(&open.editor, &views, &first, &second).expect("joined"));
    assert_eq!(members(open.editor.document(), &first), [(first.clone(), 1), (second.clone(), 1)]);
    let views = open.views();
    let (commands, reached) = set_units(&open.editor, &views, &second, 5);
    open.run(commands.expect("room"));
    assert_eq!((reached, pieces(&mut open)), (5, vec![5, 5]));
    let views = open.views();
    open.run(change_quantity(&open.editor, &views, &second, 3).expect("room"));
    assert_eq!((pieces(&mut open), unit_count(open.editor.document(), &first)), (vec![5, 15], 5));
    let views = open.views();
    open.run(change_quantity(&open.editor, &views, &second, 1).expect("fewer"));
    assert_eq!(pieces(&mut open), [5, 5]);
    open.run(vec![leave(&second)]);
    assert_eq!(members(open.editor.document(), &first).len(), 1);
    assert_eq!(pieces(&mut open), [5, 5]);
}

#[test]
fn one_box_and_four_feet_become_one_unit_without_new_pieces() {
    let mut open = Open::new(two_objects());
    let (cover, foot) = (ObjectId("o1".to_owned()), ObjectId("o2".to_owned()));
    let views = open.views();
    let (commands, _) = set_units(&open.editor, &views, &foot, 4);
    open.run(commands.expect("room"));
    let views = open.views();
    open.run(join(&open.editor, &views, &cover, &foot).expect("joined"));
    assert_eq!(members(open.editor.document(), &cover), [(cover.clone(), 1), (foot.clone(), 4)]);
    assert_eq!((pieces(&mut open), unit_count(open.editor.document(), &cover)), (vec![1, 4], 1));
    let piece = open.views()[1].items[0].clone();
    open.run(vec![Command::RemovePieces { pieces: vec![piece.into()] }]);
    assert_eq!(missing_pieces(open.editor.document(), &cover), 1);
    let views = open.views();
    open.run(complete_units(&open.editor, &views, &cover).expect("room"));
    assert_eq!((pieces(&mut open), missing_pieces(open.editor.document(), &cover)), (vec![1, 4], 0));
}

#[test]
fn a_full_plate_is_rearranged_in_one_step_that_undo_restores() {
    let mut scattered = plate("a", &[RED, BLUE], &[(1, 0), (2, 1)]);
    scattered.machine = Some(slicer_mcp::default_machines()[2].id.clone());
    scattered.placements[0].transform = Transform([3.0, 0.0, 0.0, 0.0, 3.0, 0.0, 0.0, 0.0, 3.0, 57.0, 57.0, 0.0]);
    let mut open = Open::new(document(vec![scattered]));
    let before = open.views()[0].footprints();
    let object = ObjectId("o1".to_owned());
    let views = open.views();
    let (commands, reached) = set_units(&open.editor, &views, &object, 4);
    assert_eq!(reached, 4);
    let steps = open.editor.undo_steps().count();
    open.run(commands.expect("room"));
    assert_eq!(open.editor.undo_steps().count(), steps + 1);
    let after: Vec<Footprint> = open.views()[0].footprints().into_values().collect();
    assert!(after.iter().enumerate().all(|(at, first)| after[at + 1..].iter().all(|second| first.is_clear_of(second))));
    let views = open.views();
    assert!((4..50).contains(&set_units(&open.editor, &views, &object, 50).1));
    open.editor.undo(Origin::Person).expect("undo");
    assert_eq!(open.views()[0].footprints(), before);
}

#[test]
fn units_change_only_on_the_plate_in_view_and_never_below_one() {
    let shared = || vec![plate("a", &[RED, BLUE], &[(1, 0), (2, 1)]), plate("b", &[RED, BLUE], &[(1, 0), (2, 1)])];
    let mut open = Open::new(document(shared()));
    let object = ObjectId("o1".to_owned());
    let plates: Vec<PlateId> = open.views().iter().map(|view| view.id.clone()).collect();
    let (commands, reached) = set_units_on_plate(&open.editor, &object, &plates[0], 3);
    open.run(commands.expect("room"));
    let counts = |open: &Open| plates.iter().map(|plate| count_on_plate(open.editor.document(), &object, plate)).collect::<Vec<_>>();
    assert_eq!((reached, counts(&open)), (3, vec![3, 1]));
    let (commands, _) = set_units_on_plate(&open.editor, &object, &plates[1], 0);
    assert!(commands.is_none());
}
