mod common;

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::*;
use serde_json::{Value, json};
use slicer_editor::{Item, Origin};
use slicer_mcp::{Control, Desk, Generator, MakingNews, MakingStage, ModelWish, Outside, Refusal};
use slicer_model::PlateId;

fn glb(size: [f32; 3]) -> Vec<u8> {
    let mesh = block(size);
    let mut data: Vec<u8> = mesh.vertices.iter().flatten().flat_map(|value| value.to_le_bytes()).collect();
    data.extend(mesh.triangles.iter().flatten().flat_map(|value| value.to_le_bytes()));
    let count = mesh.triangles.len() * 3;
    let text = json!({
        "asset": {"version": "2.0"}, "scenes": [{"nodes": [0]}], "nodes": [{"mesh": 0}],
        "materials": [{"pbrMetallicRoughness": {"baseColorFactor": [1.0, 0.0, 0.0, 1.0]}}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "indices": 1, "material": 0}]}],
        "accessors": [{"bufferView": 0, "componentType": 5126, "count": 8, "type": "VEC3"}, {"bufferView": 1, "componentType": 5125, "count": count, "type": "SCALAR"}],
        "bufferViews": [{"byteLength": 96}, {"byteOffset": 96, "byteLength": count * 4}], "buffers": [{"byteLength": data.len()}]
    });
    let mut text = text.to_string().into_bytes();
    text.resize(text.len().next_multiple_of(4), b' ');
    let mut bytes = b"glTF\x02\0\0\0".to_vec();
    bytes.extend(((28 + text.len() + data.len()) as u32).to_le_bytes());
    for (kind, content) in [(b"JSON", &text), (b"BIN\0", &data)] {
        bytes.extend((content.len() as u32).to_le_bytes());
        bytes.extend(kind);
        bytes.extend(content);
    }
    bytes
}

#[derive(Default)]
struct Steps {
    allowed: AtomicUsize,
    running: AtomicUsize,
    most_running: AtomicUsize,
    is_stopped: AtomicBool,
    refusal: Mutex<Option<Refusal>>,
    failure: Mutex<Option<Refusal>>,
    lane: Mutex<()>,
}

impl Steps {
    fn wait(&self, step: usize, control: &Control) -> Result<(), Refusal> {
        while self.allowed.load(Ordering::Acquire) < step {
            if control.is_cancelled() {
                self.is_stopped.store(true, Ordering::Release);
                return Err(Refusal::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }

    fn allow(&self, step: usize) {
        self.allowed.store(step, Ordering::Release);
    }
}

struct StandIn(Arc<Steps>);

struct Turn<'a>(&'a Steps);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.0.running.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Generator for StandIn {
    fn ready(&self) -> Result<Duration, Refusal> {
        self.0.refusal.lock().expect("whole").clone().map_or(Ok(Duration::from_secs(100)), Err)
    }

    fn make(&self, picture: &[u8], control: &Control, told: &mut dyn FnMut(MakingNews)) -> Result<Vec<u8>, Refusal> {
        assert!(picture.starts_with(b"\x89PNG"));
        told(MakingNews::Waiting { behind: "another".to_owned() });
        let _lane = self.0.lane.lock().expect("whole");
        self.0.most_running.fetch_max(self.0.running.fetch_add(1, Ordering::AcqRel) + 1, Ordering::AcqRel);
        let _turn = Turn(&self.0);
        told(MakingNews::Stage { stage: MakingStage::Finding, left: Some(Duration::from_secs(80)) });
        self.0.wait(1, control)?;
        told(MakingNews::Shape(glb([1.0, 2.0, 1.0])));
        told(MakingNews::Shape(b"broken".to_vec()));
        self.0.wait(2, control)?;
        told(MakingNews::Stage { stage: MakingStage::Coloring, left: Some(Duration::from_secs(20)) });
        self.0.wait(3, control)?;
        self.0.failure.lock().expect("whole").clone().map_or_else(|| Ok(glb([1.0, 2.0, 1.0])), Err)
    }
}

fn draw(path: &Path) {
    let mut encoder = png::Encoder::new(std::fs::File::create(path).expect("made"), 8, 8);
    encoder.set_color(png::ColorType::Rgb);
    encoder.write_header().expect("header").write_image_data(&[120; 192]).expect("drawn");
}

fn started() -> (Folder, App, Client, Arc<Steps>, Value) {
    let folder = Folder::new();
    write(&document(2, block([60.0, 40.0, 3.0])), &folder.files().join("keychain.3mf"));
    draw(&folder.files().join("fox.png"));
    let steps = Arc::new(Steps::default());
    let app = App::new(&folder, Outside { generator: Arc::new(StandIn(steps.clone())), ..Outside::default() }, hasty());
    let mut claude = Client::new(&folder, false);
    claude.call("open_document", json!({"path": "keychain", "machine": "kobra_x"}));
    until("the file is open", || app.with(|workspace| workspace.active().is_some()));
    let revision = claude.ok("inspect", json!({}))["rev"].clone();
    (folder, app, claude, steps, revision)
}

fn asked(revision: &Value) -> Value {
    json!({"label": "Raposa da foto", "base_rev": revision, "ops": [{"op": "import", "path": "fox.png", "plate": "p1", "size_mm": 80}]})
}

fn until(what: &str, mut is_so: impl FnMut() -> bool) {
    let limit = Instant::now() + Duration::from_secs(20);
    while !is_so() {
        assert!(Instant::now() < limit, "{what}");
        std::thread::sleep(Duration::from_millis(3));
    }
}

fn pieces(app: &App) -> usize {
    app.document().plates.iter().map(|plate| plate.placements.len()).sum()
}

fn wish(folder: &Folder, name: &str) -> impl FnOnce(&mut Desk) + Send + 'static {
    let (path, name) = (folder.files().join("fox.png"), name.to_owned());
    move |desk| {
        let tab = desk.workspace().active().expect("a tab");
        let (tab, plate) = (tab.id.clone(), tab.editor.document().plates[0].id.clone());
        desk.make_model(ModelWish { tab, plate, name, longest_side: 40.0, origin: Origin::Person, label: "Modelo da foto".to_owned() }, &path);
    }
}

#[test]
fn claude_makes_a_piece_from_a_photo_and_follows_it() {
    let (_folder, app, mut claude, steps, revision) = started();
    let before = app.document();
    let is_unsaved = |app: &App| app.with(|workspace| workspace.active().expect("a tab").is_unsaved());
    let was_unsaved = is_unsaved(&app);
    let running = claude.ok("edit", asked(&revision));
    assert_eq!(running["status"], "running");
    until("the first stage", || app.with(|workspace| workspace.makings()[0].look().stage == MakingStage::Finding));
    assert_eq!(app.document(), before);
    assert_eq!(is_unsaved(&app), was_unsaved);
    claude.ok("inspect", json!({}));
    let shape = |app: &App| app.with(|workspace| workspace.makings()[0].look().shape);
    assert!(shape(&app).is_none());
    steps.allow(1);
    until("the blocks", || shape(&app).is_some());
    let high = shape(&app).expect("blocks").vertices.iter().map(|vertex| vertex[2]).fold(0.0, f32::max);
    assert!((high - 80.0).abs() < 1e-3);
    let center = app.with(|workspace| workspace.makings()[0].center);
    assert!(center.iter().all(|side| (20.0..=240.0).contains(side)), "{center:?}");
    let listed = claude.ok("job", json!({}));
    assert_eq!(listed["running"][0]["stage"], "Achando o volume");
    assert!(listed["running"][0]["done"].as_f64().is_some_and(|done| (0.0..1.0).contains(&done)));
    steps.allow(3);
    let mut done = claude.ok("job", json!({"id": running["job"]}));
    while done["status"] == "running" {
        done = claude.ok("job", json!({"id": running["job"]}));
    }
    assert_eq!(done["size_mm"], json!([40.0, 40.0, 80.0]));
    let after = app.document();
    assert_eq!((pieces(&app), after.objects.len()), (3, before.objects.len() + 1));
    let piece = after.plates[0].placements.last().expect("the piece");
    let own = &after.objects[&piece.object];
    assert_eq!(own.name, "fox");
    assert_eq!([piece.transform.0[9], piece.transform.0[10]], center);
    let color = after.plates[0].settings.palette[usize::from(piece.color_map[&own.color].0)].color;
    assert_eq!([color.red, color.green, color.blue], [255, 0, 0]);
    assert!(after.units.values().any(|unit| unit.count == 1 && unit.members.iter().any(|member| member.object == piece.object)));
    assert!(done["problems"].as_array().is_none_or(|problems| problems.iter().all(|problem| problem["problem"] != "may_touch" && problem["problem"] != "outside_bed")), "{done}");
    let made = app.with(|workspace| (workspace.makings().len(), workspace.take_made()));
    assert_eq!((made.0, made.1.len(), made.1[0].pieces.clone()), (0, 1, vec![piece.id.clone()]));
    claude.ok("history", json!({"do": "undo"}));
    assert_eq!(app.document(), before);
}

#[test]
fn a_photo_opened_alone_gets_a_project_of_its_own() {
    let (folder, app, mut claude, steps, _) = started();
    let keychain = app.document();
    let running = claude.ok("open_document", json!({"path": "fox.png", "size_mm": 80}));
    assert_eq!(running["status"], "running");
    until("it runs", || app.with(|workspace| workspace.makings().iter().any(|making| making.look().stage == MakingStage::Finding)));
    let shown = |app: &App| app.with(|workspace| workspace.active().map(|tab| (tab.id.clone(), tab.file_name(), tab.is_unsaved())));
    assert_eq!(shown(&app), Some(("d2".to_owned(), Some("fox.3mf".to_owned()), false)));
    assert_eq!((pieces(&app), app.document().plates.len()), (0, 1));
    let center = app.with(|workspace| workspace.makings()[0].center);
    assert!(center.iter().all(|side| (120.0..=140.0).contains(side)), "{center:?}");
    assert_eq!(app.document().plates[0].machine, keychain.plates[0].machine);
    let again = claude.ok("open_document", json!({"path": "fox.png"}));
    assert_eq!((again["was_open"].clone(), app.with(|workspace| (workspace.tabs().len(), workspace.makings().len()))), (json!(true), (2, 1)));
    steps.allow(3);
    until("the piece is there", || pieces(&app) == 1);
    let made = app.document();
    let place = made.plates[0].placements[0].transform.0;
    assert_eq!([place[9], place[10]], center);
    let palette: Vec<[u8; 3]> = made.plates[0].settings.palette.iter().map(|slot| [slot.color.red, slot.color.green, slot.color.blue]).collect();
    assert_eq!(palette, [[255, 0, 0]]);
    assert_eq!(app.with(|workspace| workspace.tabs()[0].editor.document().clone()), keychain);
    claude.ok("save_document", json!({"doc": "d2"}));
    assert!(folder.files().join("fox.3mf").is_file());
    let path = folder.files().join("fox.png");
    app.desk(move |desk| desk.open(path));
    until("the person's own", || app.with(|workspace| workspace.tabs().len()) == 3);
    assert_ne!(shown(&app).and_then(|shown| shown.1), Some("fox.3mf".to_owned()));
}

#[test]
fn a_photo_that_cannot_be_made_leaves_no_tab() {
    let (folder, app, mut claude, steps, _) = started();
    std::fs::write(folder.files().join("text.png"), "no picture").expect("written");
    assert_eq!(claude.error("open_document", json!({"path": "text.png"}))["error"], "making");
    assert_eq!(claude.error("open_document", json!({"path": "fox.png", "size_mm": 900}))["error"], "making");
    *steps.refusal.lock().expect("whole") = Some(Refusal::Failed { code: "computer_busy".into(), message: "Há um jogo aberto.".into() });
    let path = folder.files().join("fox.png");
    app.desk(move |desk| desk.open(path));
    until("the person is told", || app.with(|workspace| workspace.take_never_begun()) == ["Há um jogo aberto."]);
    assert_eq!(app.with(|workspace| (workspace.tabs().len(), workspace.makings().len())), (1, 0));
}

#[test]
fn claude_shows_accepts_and_the_person_fixes_a_doubt() {
    let (folder, app, mut claude, _steps, _) = started();
    write(&document(1, block([4.0, 4.0, 80.0])), &folder.files().join("pole.3mf"));
    let opened = claude.ok("open_document", json!({"path": "pole", "machine": "kobra_x"}));
    assert_eq!(app.with(|workspace| workspace.checks("d2").len()), 0);
    app.with(|workspace| workspace.check_pieces("d2"));
    let found = app.with(|workspace| workspace.checks("d2"));
    let falls = found.iter().find(|open| open.check.key() == "model_falls").expect("a pole falls").clone();
    assert!(!falls.is_accepted);
    assert_eq!(claude.error("tabs", json!({"do": "show", "doc": "d2", "check": "k999"}))["error"], "not_found");
    claude.ok("tabs", json!({"do": "show", "doc": "d2", "check": falls.id}));
    let plate = opened["plates"][0]["id"].clone();
    let accept = |revision: &Value, name: &str| json!({"doc": "d2", "label": "Conferido", "base_rev": revision, "ops": [{"op": "plate", "plate": plate, "accept_warning": name}]});
    let revision = claude.ok("inspect", json!({"doc": "d2"}))["rev"].clone();
    assert!(claude.error("edit", accept(&revision, "k999"))["error"].is_string());
    claude.ok("edit", accept(&revision, &falls.id));
    let is_open = |app: &App| app.with(|workspace| workspace.checks("d2").iter().any(|open| open.check.key() == "model_falls" && !open.is_accepted));
    assert!(!is_open(&app));
    claude.ok("history", json!({"doc": "d2", "do": "undo"}));
    assert!(is_open(&app));
    let own = falls.clone();
    let commands = app.with(move |workspace| workspace.fix_of("d2", &own)).expect("a brim");
    app.with(move |workspace| {
        let batch = slicer_editor::Batch::new(Origin::Person, "Aba", commands);
        workspace.tab_mut("d2").expect("a tab").editor.run(batch).expect("runs");
    });
    assert!(!is_open(&app));
}

#[test]
fn a_stopped_model_leaves_nothing_behind() {
    let (_folder, app, mut claude, steps, revision) = started();
    let before = app.document();
    let running = claude.ok("edit", asked(&revision));
    steps.allow(1);
    let stopped = claude.error("job", json!({"id": running["job"], "cancel": true}));
    assert_eq!(stopped["error"], "cancelled");
    assert!(steps.is_stopped.load(Ordering::Acquire));
    assert_eq!((app.document() == before, app.with(|workspace| workspace.makings().len())), (true, 0));
    let mut again = asked(&revision);
    again["label"] = json!("De novo");
    steps.is_stopped.store(false, Ordering::Release);
    claude.ok("edit", again);
    until("it starts", || app.with(|workspace| workspace.makings().iter().any(|making| making.look().shape.is_some())));
    app.desk(Desk::person_takes_over);
    until("the generator stops", || steps.is_stopped.load(Ordering::Acquire));
    until("the placeholder goes", || app.with(|workspace| workspace.makings().is_empty()));
    assert_eq!(app.document(), before);
}

#[test]
fn the_person_can_stop_close_and_work_meanwhile() {
    let (folder, app, _claude, steps, _) = started();
    app.desk(wish(&folder, "first"));
    until("the first runs", || app.with(|workspace| workspace.makings().iter().any(|making| making.look().stage == MakingStage::Finding)));
    app.desk(wish(&folder, "second"));
    until("both wait", || app.with(|workspace| workspace.makings().len()) == 2);
    let centers = app.with(|workspace| workspace.makings().iter().map(|making| making.center).collect::<Vec<_>>());
    assert!((centers[0][0] - centers[1][0]).abs().max((centers[0][1] - centers[1][1]).abs()) >= 24.0, "{centers:?}");
    let first = app.with(|workspace| workspace.makings()[0].id.clone());
    app.with(move |workspace| workspace.stop_making(&first));
    until("the next one runs", || app.with(|workspace| workspace.makings().len() == 1 && workspace.makings()[0].look().stage == MakingStage::Finding));
    app.with(|workspace| {
        let editor = &mut workspace.tab_mut("d1").expect("a tab").editor;
        let piece = editor.document().plates[0].placements[0].id.clone();
        editor.hold([Item::Piece(piece)]);
    });
    steps.allow(3);
    until("the piece is there", || pieces(&app) == 3);
    let history = app.with(|workspace| workspace.take_made());
    assert_eq!((history.len(), history[0].name.as_str()), (1, "second"));
    assert_eq!(steps.most_running.load(Ordering::Acquire), 1);
    steps.allow(0);
    steps.is_stopped.store(false, Ordering::Release);
    app.desk(wish(&folder, "third"));
    until("it runs", || app.with(|workspace| workspace.makings().iter().any(|making| making.look().stage == MakingStage::Finding)));
    app.with(|workspace| drop(workspace.close("d1")));
    until("the generator stops", || steps.is_stopped.load(Ordering::Acquire));
    assert!(app.with(|workspace| workspace.makings().is_empty()));
}

#[test]
fn a_failure_stays_on_the_plate_and_can_be_tried_again() {
    let (folder, app, _claude, steps, _) = started();
    steps.allow(3);
    *steps.failure.lock().expect("whole") = Some(Refusal::Failed { code: "making".into(), message: "Faltou memória.".into() });
    app.desk(wish(&folder, "fox"));
    until("it fails", || app.with(|workspace| workspace.makings().iter().any(|making| making.look().failure.is_some())));
    assert_eq!((app.with(|workspace| workspace.makings()[0].look().failure), pieces(&app)), (Some("Faltou memória.".to_owned()), 2));
    assert!(app.with(|workspace| workspace.take_never_begun()).is_empty());
    *steps.failure.lock().expect("whole") = None;
    let id = app.with(|workspace| workspace.makings()[0].id.clone());
    app.desk(move |desk| desk.make_again(&id));
    until("the piece is there", || pieces(&app) == 3);
    assert!(app.with(|workspace| workspace.makings().is_empty()));
}

#[test]
fn a_removed_or_filled_plate_does_not_lose_the_model() {
    let (folder, app, mut claude, steps, revision) = started();
    let changed = claude.ok("edit", json!({"label": "x", "base_rev": revision, "ops": [{"op": "duplicate_plate", "plate": "p1", "label": "Other"}]}));
    app.desk(wish(&folder, "fox"));
    until("it runs", || app.with(|workspace| workspace.makings().len()) == 1);
    let left = claude.ok("edit", json!({"label": "x", "base_rev": changed["rev"], "ops": [{"op": "remove_plate", "plate": "p1"}]}));
    claude.ok("edit", json!({"label": "x", "base_rev": left["rev"], "ops": [{"op": "shape", "of": ["o1"], "size_mm": {"axis": "x", "mm": 250}}, {"op": "shape", "of": ["o2"], "size_mm": {"axis": "x", "mm": 250}}]}));
    let before = pieces(&app);
    steps.allow(3);
    until("the piece is there", || pieces(&app) == before + 1);
    let plates = app.document().plates;
    assert!(plates.iter().all(|plate| plate.id != PlateId("only".into())));
}

#[test]
fn what_cannot_work_is_refused_before_anything_starts() {
    let (folder, app, mut claude, steps, revision) = started();
    let before = app.document();
    let change = |field: &str, value: Value| {
        let mut asked = asked(&revision);
        asked["ops"][0][field] = value;
        asked
    };
    std::fs::write(folder.files().join("text.png"), "no picture").expect("written");
    let codes: Vec<Value> = [
        change("size_mm", json!(900)),
        change("path", json!("text.png")),
        change("path", json!("none.png")),
        change("plate", json!("p9")),
        change("plate", json!("new")),
        change("size_mm", json!(2)),
    ]
    .into_iter()
    .map(|asked| claude.error("edit", asked)["error"].clone())
    .collect();
    assert_eq!(codes, ["making", "making", "not_found", "not_found", "not_found", "bad_arguments"]);
    let mut two = asked(&revision);
    two["ops"].as_array_mut().expect("ops").push(json!({"op": "rename", "piece": "o1", "name": "x"}));
    assert_eq!(claude.error("edit", two)["error"], "making");
    *steps.refusal.lock().expect("whole") = Some(Refusal::Failed { code: "computer_busy".into(), message: "Há um jogo aberto.".into() });
    assert_eq!(claude.error("edit", asked(&revision))["error"], "computer_busy");
    app.desk(wish(&folder, "fox"));
    until("the person is told", || app.with(|workspace| workspace.take_never_begun()) == ["Há um jogo aberto."]);
    assert_eq!((app.document() == before, app.with(|workspace| workspace.makings().len())), (true, 0));
}
