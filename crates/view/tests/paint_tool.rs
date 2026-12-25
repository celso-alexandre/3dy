use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Value, json};
use slicer_mcp::{Answer, Control, Folders, Options, Outside, Step, Workspace, default_machines};
use slicer_model::{
    Color, ColorId, Document, DocumentId, Mesh, Object, ObjectId, Paint, PaletteSlot, Part, PartId, PartKind, PartPaint, Placement, PlacementId, Plate,
    PlateId, PlateSettings, Profile, ProfileId, ProfileKind, ProfileUse, Purge, SettingValue, Settings, SlotIndex, Transform,
};
use slicer_view::picture::Painter;

const CELLS: u32 = 30;

fn wall() -> Mesh {
    let line = CELLS + 1;
    let point = |index: u32, y: f32| [(index % line) as f32, y, (index / line) as f32];
    let vertices = (0..line * line).map(|index| point(index, 0.0)).chain((0..line * line).map(|index| point(index, 5.0))).collect();
    let cells = || (0..CELLS).flat_map(|row| (0..CELLS).map(move |column| row * line + column));
    let front = cells().flat_map(|at| [[at, at + 1, at + line + 1], [at, at + line + 1, at + line]]);
    let back = cells().map(|at| at + line * line).flat_map(|at| [[at, at + line + 1, at + 1], [at, at + line, at + line + 1]]);
    Mesh { vertices, triangles: front.chain(back).collect() }
}

fn document() -> Document {
    let used = |name: &str| ProfileUse { profile: ProfileId(name.to_owned()), changes: Settings::new() };
    let slot = |[red, green, blue]: [u8; 3]| PaletteSlot { color: Color { red, green, blue, alpha: 255 }, name: String::new(), feeder_place: None, filament: used("filament") };
    let mut paint = Paint::default();
    let cell = 2 * (12 * CELLS + 8);
    [cell, cell + 1].into_iter().for_each(|triangle| paint.set(triangle as usize, "8"));
    let part = Part {
        id: PartId("t1".to_owned()),
        name: "face".to_owned(),
        kind: PartKind::Normal,
        mesh: Arc::new(wall()),
        paint: Arc::new(PartPaint { color: paint, ..PartPaint::default() }),
        transform: Transform::IDENTITY,
        color: None,
        overrides: Settings::new(),
        source: None,
    };
    let id = ObjectId("o1".to_owned());
    let object = Object { id: id.clone(), name: "face".to_owned(), color: ColorId(1), parts: vec![part], overrides: Settings::new(), reserved_colors: Default::default(), source: None };
    let profile = |kind, name: &str, values: &[(&str, &str)]| {
        let values = values.iter().map(|(key, value)| ((*key).to_owned(), SettingValue::One((*value).to_owned()))).collect();
        (ProfileId(name.to_owned()), Profile { kind, name: name.to_owned(), source: String::new(), source_version: String::new(), values })
    };
    let placement = Placement {
        id: PlacementId("s1".to_owned()),
        object: id.clone(),
        transform: Transform([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 100.0, 100.0, 0.0]),
        printable: true,
        color_map: BTreeMap::from([(ColorId(1), SlotIndex(0)), (ColorId(2), SlotIndex(1))]),
    };
    let settings = PlateSettings {
        printer: used("printer"),
        process: used("process"),
        plate_type: String::new(),
        palette: vec![slot([240, 240, 240]), slot([200, 0, 0]), slot([0, 90, 200])],
        purge: Purge { multiplier: "1".to_owned(), volumes: vec![vec![String::new(); 3]; 3], into_infill: false, into_objects: false, into_support: true },
    };
    let plate = Plate { id: PlateId("a".to_owned()), label: "a".to_owned(), machine: None, settings, reserved_slots: Default::default(), copied_from: Vec::new(), accepted: Vec::new(), placements: vec![placement] };
    Document {
        id: DocumentId("d".to_owned()),
        objects: BTreeMap::from([(id, object)]),
        profiles: BTreeMap::from([
            profile(ProfileKind::Printer, "printer", &[("printer_model", "Anycubic Kobra X")]),
            profile(ProfileKind::Process, "process", &[]),
            profile(ProfileKind::Filament, "filament", &[("filament_type", "PLA")]),
        ]),
        plates: vec![plate],
        unplaced: Vec::new(),
        detached: Vec::new(),
        shelf: Vec::new(),
        units: BTreeMap::new(),
    }
}

struct Tools {
    folder: PathBuf,
    workspace: Workspace,
}

impl Drop for Tools {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

impl Tools {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("slicer-paint-tool-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("a folder");
        let document = document();
        let project = |compatibility: &_| slicer_project::write(&document, compatibility, &slicer_project::Carried::default());
        slicer_threemf::save(&document, None, &project, &folder.join("face.3mf")).expect("saved");
        let outside = Outside { pictures: Arc::new(Painter::new(default_machines())), ..Outside::default() };
        let options = Options { machines: default_machines(), prices: folder.join("prices.tsv"), folders: Folders::new([folder.clone()]), outside };
        let mut tools = Self { folder, workspace: Workspace::new(options).expect("a workspace") };
        tools.ok("open_document", json!({"path": "face"}));
        tools
    }

    fn call(&mut self, tool: &str, arguments: Value) -> Answer {
        let mut step = self.workspace.call(tool, &arguments);
        loop {
            step = match step {
                Step::Answer(answer) | Step::Busy(answer) => return answer,
                Step::Window => panic!("painting asked for a window"),
                Step::Work { run, .. } => run(&Control::default())(&mut self.workspace),
            };
        }
    }

    fn ok(&mut self, tool: &str, arguments: Value) -> Value {
        let answer = self.call(tool, arguments);
        assert!(!answer.failed, "{tool}: {}", answer.data);
        assert!(!matches!(tool, "view" | "paint") || answer.picture.is_some());
        answer.data
    }

    fn paint(&mut self, revision: &Value, strokes: Value) -> Answer {
        self.call("paint", json!({"label": "paint", "base_rev": revision, "piece": "o1", "strokes": strokes}))
    }
}

#[test]
fn look_paint_and_go_on_from_the_picture_in_the_answer() {
    let mut tools = Tools::new("go-on");
    let seen = tools.ok("view", json!({"of": "o1", "angles": ["front"], "mark": ["spots"], "grid": true}));
    let spot = &seen["spots"][0];
    assert_eq!((&spot["n"], &spot["color"], &spot["around"], &spot["mm2"]), (&json!(1), &json!(2), &json!(1), &json!(1.0)), "{seen}");
    assert!(spot["cell"].is_string() && spot["pixel"].is_array() && seen["grid"].is_string());
    let view = seen["view"].clone();
    let painted = tools.paint(&json!(1), json!([
        {"on": {"view": view, "spots": [1]}, "do": "blend_in"},
        {"on": {"view": view, "at": [336, 252], "mm": 3.0}, "do": "dot", "color": 3},
    ]));
    assert!(!painted.failed && painted.picture.is_some(), "{}", painted.data);
    let changed = painted.data["changed_mm2"].as_array().expect("sizes").clone();
    let size = |from: u64, to: u64| changed.iter().find(|entry| entry["from"] == from && entry["to"] == to).and_then(|entry| entry["mm2"].as_f64()).unwrap_or(0.0);
    assert!((size(2, 1) - 1.0).abs() < 0.02 && (size(1, 3) - 7.07).abs() < 0.3, "{changed:?}");
    let old = tools.paint(&json!(2), json!([{"on": {"view": view, "touching": [336, 252]}, "do": "color", "color": 2}]));
    assert_eq!((old.data["error"].as_str(), old.data["rev"].as_u64()), (Some("view_outdated"), Some(2)));
    let next = painted.data["view"].clone();
    let left = tools.paint(&json!(2), json!([{"on": {"view": next, "at": [224, 224], "mm": 2.0}, "do": "dot", "color": 2}]));
    assert_eq!(left.data["error"], "nothing_there", "the half with the old state cannot be painted");
    let again = tools.paint(&json!(2), json!([{"on": {"view": next, "touching": [672, 224]}, "do": "color", "color": 2}]));
    assert_eq!(again.data["changed_mm2"][0]["from"], 3, "{}", again.data);
    tools.ok("history", json!({"do": "undo"}));
    tools.ok("history", json!({"do": "undo"}));
    let back = tools.ok("view", json!({"of": "o1", "angles": ["front"], "mark": ["spots"]}));
    assert_eq!(back["spots"][0]["mm2"], 1.0);
}

#[test]
fn refusals_change_nothing_and_name_the_stroke() {
    let mut tools = Tools::new("refusals");
    let view = tools.ok("view", json!({"of": "o1", "angles": ["front"]}))["view"].clone();
    let refused = [
        (json!([{"on": {"view": view, "at": [3, 3], "mm": 2.0}, "do": "dot", "color": 2}]), "nothing_there"),
        (json!([{"on": {"view": "v77", "at": [336, 252], "mm": 2.0}, "do": "dot", "color": 2}]), "view_outdated"),
        (json!([{"on": {"view": view, "spots": [5]}, "do": "blend_in"}]), "no_such_spot"),
        (json!([{"on": {"view": view, "at": [336, 252], "mm": 2.0}, "do": "dot", "color": 1}]), "nothing_changed"),
        (json!([{"on": {"view": view, "at": [336, 252], "mm": 2.0}, "do": "blend_in"}]), "bad_arguments"),
        (json!([{"on": {"view": view, "line": [], "mm": 2.0}, "do": "erase"}]), "bad_arguments"),
        (json!([{"on": {"view": view, "at": [336, 252], "mm": 2.0}, "do": "copy"}]), "bad_arguments"),
        (json!([{"on": {"view": view, "at": [336, 252], "mm": 2.0}, "do": "dot", "color": 9}]), "no_such_color"),
    ];
    for (strokes, code) in refused {
        let good = json!({"on": {"view": view, "at": [336, 252], "mm": 1.0}, "do": "dot", "color": 2});
        let answer = tools.paint(&json!(1), strokes.clone());
        assert_eq!(answer.data["error"], code, "{strokes} {}", answer.data);
        assert_eq!(answer.data["rev"], 1, "{}", answer.data);
        if code == "nothing_there" {
            let both = tools.paint(&json!(1), json!([good, strokes[0]]));
            assert_eq!((&both.data["error"], &both.data["stroke"]), (&json!(code), &json!(1)));
        }
    }
    let draft = tools.call("paint", json!({"label": "x", "base_rev": 1, "piece": "o1", "dry_run": true, "strokes": [{"on": {"view": view, "at": [336, 252], "mm": 2.0}, "do": "dot", "color": 2}]}));
    assert!(draft.data["draft"].is_string() && draft.picture.is_some(), "{}", draft.data);
    assert_eq!(tools.ok("inspect", json!({}))["rev"], 1);
}

#[test]
fn parts_are_named_by_number_and_cleaning_is_only_a_preview() {
    let mut tools = Tools::new("parts");
    let seen = tools.ok("view", json!({"of": "o1", "angles": ["front", "back"], "parts": 4}));
    let parts = seen["parts"].as_array().expect("parts").clone();
    assert!(parts.len() >= 2 && parts[0]["n"] == 1 && parts[0]["color"] == 1, "{seen}");
    let view = seen["view"].clone();
    let first = tools.paint(&json!(1), json!([{"on": {"view": view, "parts": [1]}, "do": "color", "color": 3}]));
    assert!(!first.failed && first.picture.is_some(), "{}", first.data);
    let second = tools.paint(&json!(2), json!([{"on": {"view": view, "parts": [2]}, "do": "color", "color": 2}]));
    assert!(!second.failed, "part numbers outlive a repaint: {}", second.data);
    let clean = tools.paint(&json!(3), json!([{"on": {"view": second.data["view"], "all": true}, "do": "clean"}]));
    let is_preview = clean.data["draft"].is_string() && clean.data["next"].is_string();
    assert!(is_preview || clean.data["error"] == "nothing_changed", "{}", clean.data);
    assert_eq!(tools.ok("inspect", json!({}))["rev"], 3);
}
