#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use slicer_mcp::{
    Address, Claim, Desk, Folders, Options, Outside, Patience, Server, Workspace, claim, default_machines,
};
use slicer_model::*;

pub const PROGRAM: &str = match option_env!("CARGO_BIN_EXE_slicer-mcp") {
    Some(program) => program,
    None => "",
};

pub struct Folder(pub PathBuf);

impl Folder {
    pub fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{}-{number}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(path.join("files")).expect("folder");
        Self(path)
    }

    pub fn runtime(&self) -> PathBuf {
        self.0.join("run")
    }

    pub fn files(&self) -> PathBuf {
        self.0.join("files")
    }

    pub fn prices(&self) -> PathBuf {
        self.0.join("prices.tsv")
    }

    pub fn options(&self, outside: Outside) -> Options {
        let folders = Folders::new([self.files()]);
        Options { machines: default_machines(), prices: self.prices(), folders, outside }
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn one(value: &str) -> SettingValue {
    SettingValue::One(value.into())
}

fn many(values: &[&str]) -> SettingValue {
    SettingValue::Many(values.iter().map(|value| (*value).to_owned()).collect())
}

fn profile(kind: ProfileKind, name: &str, values: Vec<(&str, SettingValue)>) -> (ProfileId, Profile) {
    let values = values.into_iter().map(|(key, value)| (key.to_owned(), value)).collect();
    slicer_project::freeze(Profile {
        kind,
        name: name.into(),
        source: "test".into(),
        source_version: "1".into(),
        values,
    })
}

pub fn block(size: [f32; 3]) -> Arc<Mesh> {
    let corner =
        |index: u32| -> [f32; 3] { std::array::from_fn(|axis| if index >> axis & 1 == 1 { size[axis] } else { 0.0 }) };
    let sides = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
    let triangles = sides.into_iter().flat_map(|[a, b, c, d]| [[a, b, c], [a, c, d]]).collect();
    Arc::new(Mesh { vertices: (0..8).map(corner).collect(), triangles })
}

pub fn sheet(cells: u32) -> Arc<Mesh> {
    let line = cells + 1;
    let point = |index: u32| {
        let (x, y) = (index % line, index / line);
        [x as f32 * 60.0 / cells as f32, y as f32 * 60.0 / cells as f32, ((x * 7 + y * 13) % 10) as f32 / 5.0]
    };
    let cell = |index: u32| {
        let corner = index / cells * line + index % cells;
        [[corner, corner + 1, corner + line], [corner + 1, corner + line + 1, corner + line]]
    };
    Arc::new(Mesh {
        vertices: (0..line * line).map(point).collect(),
        triangles: (0..cells * cells).flat_map(cell).collect(),
    })
}

fn object(id: &str, mesh: Arc<Mesh>, painted: Option<&str>) -> Object {
    let mut paint = PartPaint::default();
    if let Some(text) = painted {
        paint.color.set(1, text);
        paint.color.set(3, text);
    }
    let part = Part {
        id: PartId(format!("{id}-part")),
        name: format!("{id} body"),
        kind: PartKind::Normal,
        mesh,
        paint: Arc::new(paint),
        transform: Transform::IDENTITY,
        color: None,
        overrides: Settings::new(),
        source: None,
    };
    Object {
        id: ObjectId(id.into()),
        name: id.into(),
        color: ColorId(1),
        parts: vec![part],
        overrides: Settings::new(),
        reserved_colors: Default::default(),
        source: None,
    }
}

fn at(id: &str, object: &str, [x, y]: [f64; 2], colors: &[(u8, u8)]) -> Placement {
    let mut transform = Transform::IDENTITY;
    transform.0[9] = x;
    transform.0[10] = y;
    let color_map = colors.iter().map(|(color, slot)| (ColorId(*color), SlotIndex(*slot))).collect();
    Placement { id: PlacementId(id.into()), object: ObjectId(object.into()), transform, printable: true, color_map }
}

pub fn document(colors: u8, body: Arc<Mesh>) -> Document {
    let (printer, printer_profile) = profile(
        ProfileKind::Printer,
        "Kobra",
        vec![
            ("printer_model", one("Anycubic Kobra X")),
            ("printable_area", many(&["0x0", "260x0", "260x260", "0x260"])),
            ("printable_height", one("260")),
            ("nozzle_diameter", many(&["0.4"])),
        ],
    );
    let (process, process_profile) = profile(
        ProfileKind::Process,
        "Standard",
        vec![
            ("layer_height", one("0.2")),
            ("wall_loops", one("2")),
            ("sparse_infill_density", one("15%")),
            ("brim_type", one("no_brim")),
            ("brim_width", one("5")),
            ("enable_support", one("0")),
            ("enable_prime_tower", one("0")),
            ("outer_wall_speed", many(&["200"])),
        ],
    );
    let (filament, filament_profile) = profile(
        ProfileKind::Filament,
        "Basic",
        vec![
            ("filament_type", many(&["PLA"])),
            ("nozzle_temperature", many(&["220"])),
            ("filament_density", many(&["1.24"])),
        ],
    );
    let used = |id: &ProfileId| ProfileUse { profile: id.clone(), changes: Settings::new() };
    let slot = |index: u8| PaletteSlot {
        color: Color { red: 30 * index, green: 255 - 35 * index, blue: 90 + 20 * index, alpha: 255 },
        name: format!("roll {index}"),
        feeder_place: None,
        filament: used(&filament),
    };
    let size = usize::from(colors);
    let volumes =
        (0..size).map(|from| (0..size).map(|to| if from == to { "0" } else { "280" }.to_owned()).collect()).collect();
    let mapped: Vec<(u8, u8)> = (0..colors).map(|index| (index + 1, index)).collect();
    let settings = PlateSettings {
        printer: used(&printer),
        process: used(&process),
        plate_type: "Textured PEI Plate".into(),
        palette: (0..colors).map(slot).collect(),
        purge: Purge { multiplier: "1".into(), volumes, into_infill: false, into_objects: false, into_support: true },
    };
    let mut painted = object("keychain", body, (colors > 1).then_some("8"));
    if colors > 2 {
        let paint = Arc::make_mut(&mut painted.parts[0].paint);
        let codes = ["0C", "1C", "2C", "3C", "4C"];
        (2..usize::from(colors)).for_each(|index| paint.color.set(index + 3, codes[index - 2]));
    }
    let mut document = Document {
        id: DocumentId("test".into()),
        objects: BTreeMap::new(),
        profiles: BTreeMap::from([
            (printer, printer_profile),
            (process, process_profile),
            (filament, filament_profile),
        ]),
        plates: vec![Plate {
            id: PlateId("only".into()),
            label: "Keychains".into(),
            machine: None,
            settings,
            reserved_slots: Default::default(),
            copied_from: Vec::new(),
            accepted: Vec::new(),
            placements: vec![at("a", "keychain", [20.0, 20.0], &mapped), at("b", "lid", [100.0, 100.0], &[(1, 0)])],
        }],
        unplaced: Vec::new(),
        detached: Vec::new(),
        shelf: Vec::new(),
        units: BTreeMap::new(),
    };
    for object in [painted, object("lid", block([30.0, 20.0, 4.0]), None)] {
        document.objects.insert(object.id.clone(), object);
    }
    document
}

pub fn write(document: &Document, path: &Path) {
    write_ours(document, path);
    let mut package = slicer_package::Package::read(path).expect("package");
    package.remove(slicer_model::exchange::PROJECT_ENTRY);
    package.write(path).expect("the test file is written");
}

pub fn write_ours(document: &Document, path: &Path) {
    let carried = slicer_project::Carried::default();
    let project = |compatibility: &_| slicer_project::write(document, compatibility, &carried);
    slicer_threemf::save(document, None, &project, path).expect("the test file is written");
}

type Request = Box<dyn FnOnce(&mut Desk) + Send>;

pub struct App {
    requests: Option<Sender<Request>>,
    thread: Option<JoinHandle<()>>,
    pub server: Server,
}

pub fn quick() -> Patience {
    Patience { running: Duration::from_secs(20), ..hasty() }
}

pub fn hasty() -> Patience {
    let short = Duration::from_millis(400);
    Patience { busy: short, running: short, heartbeat: Duration::from_millis(50) }
}

impl App {
    pub fn new(folder: &Folder, outside: Outside, patience: Patience) -> Self {
        let address = Address::inside(&folder.runtime()).expect("address");
        let Claim::First(owner) = claim(&address).expect("claimed") else { panic!("already running") };
        Self::owning(folder, outside, patience, owner, |_| {})
    }

    pub fn owning(folder: &Folder, outside: Outside, patience: Patience, owner: slicer_mcp::Owner, prepare: impl FnOnce(&mut Desk)) -> Self {
        let (requests, waiting) = channel::<Request>();
        let (server, inbox) = Server::new(Arc::new(|| {}));
        let workspace = Workspace::new(folder.options(outside)).expect("workspace");
        let mut desk = Desk::new(workspace, inbox, patience);
        prepare(&mut desk);
        server.listen(owner).expect("listening");
        let thread = std::thread::spawn(move || {
            loop {
                desk.turn(Instant::now());
                match waiting.recv_timeout(Duration::from_millis(1)) {
                    Ok(request) => request(&mut desk),
                    Err(RecvTimeoutError::Disconnected) => return,
                    Err(RecvTimeoutError::Timeout) => {}
                }
            }
        });
        Self { requests: Some(requests), thread: Some(thread), server }
    }

    pub fn with<Result: Send + 'static>(&self, work: impl FnOnce(&mut Workspace) -> Result + Send + 'static) -> Result {
        self.desk(|desk| work(desk.workspace_mut()))
    }

    pub fn desk<Result: Send + 'static>(&self, work: impl FnOnce(&mut Desk) -> Result + Send + 'static) -> Result {
        let (sender, answer) = channel();
        let request: Request = Box::new(move |desk| drop(sender.send(work(desk))));
        self.requests.as_ref().expect("running").send(request).expect("the app is alive");
        answer.recv().expect("the app answered")
    }

    pub fn document(&self) -> Document {
        self.with(|workspace| workspace.active().expect("a tab").editor.document().clone())
    }
}

impl Drop for App {
    fn drop(&mut self) {
        drop(self.requests.take());
        let _ = self.thread.take().map(JoinHandle::join);
    }
}

pub struct Client {
    pub child: Child,
    input: Option<ChildStdin>,
    lines: Receiver<Value>,
    pub answers: HashMap<u64, Value>,
    pub notices: Vec<Value>,
    next: u64,
    pub is_modern: bool,
    pub last_size: usize,
}

impl Client {
    pub fn new(folder: &Folder, is_modern: bool) -> Self {
        Self::with(&["mcp".as_ref(), "--runtime".as_ref(), folder.runtime().as_os_str()], is_modern)
    }

    pub fn with(arguments: &[&std::ffi::OsStr], is_modern: bool) -> Self {
        let mut command = Command::new(PROGRAM);
        command.args(arguments);
        Self::started(command, is_modern)
    }

    pub fn started(mut command: Command, is_modern: bool) -> Self {
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());
        let mut child = command.spawn().expect("the bridge starts");
        let output = BufReader::new(child.stdout.take().expect("output"));
        let (sender, lines) = channel();
        std::thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                let value = serde_json::from_str(&line).expect("the bridge writes only JSON");
                if sender.send(value).is_err() {
                    return;
                }
            }
        });
        let input = child.stdin.take();
        let (answers, notices) = (HashMap::new(), Vec::new());
        let mut client = Self { child, input, lines, answers, notices, next: 1, is_modern, last_size: 0 };
        if !is_modern {
            let hello = json!({"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}});
            let id = client.send("initialize", hello);
            assert_eq!(client.wait(id)["result"]["protocolVersion"], "2025-11-25");
            client.write(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        }
        client
    }

    pub fn raw(&mut self, line: &[u8]) {
        let input = self.input.as_mut().expect("open");
        input
            .write_all(line)
            .and_then(|()| input.write_all(b"\n"))
            .and_then(|()| input.flush())
            .expect("the bridge reads");
    }

    pub fn write(&mut self, value: &Value) {
        self.raw(&serde_json::to_vec(value).expect("JSON"));
    }

    pub fn send(&mut self, method: &str, mut parameters: Value) -> u64 {
        let id = self.next;
        self.next += 1;
        if self.is_modern {
            parameters["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {},
                "progressToken": id,
            });
        }
        self.write(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": parameters}));
        id
    }

    pub fn receive(&mut self, time: Duration) -> bool {
        let Ok(value) = self.lines.recv_timeout(time) else { return false };
        match value.get("id").and_then(Value::as_u64) {
            Some(id) => assert!(self.answers.insert(id, value).is_none(), "two answers for {id}"),
            None => self.notices.push(value),
        }
        true
    }

    pub fn wait(&mut self, id: u64) -> Value {
        let deadline = Instant::now() + Duration::from_secs(60);
        while Instant::now() < deadline {
            if let Some(value) = self.answers.remove(&id) {
                return value;
            }
            self.receive(Duration::from_millis(100));
        }
        panic!("no answer for {id}");
    }

    pub fn start(&mut self, tool: &str, arguments: Value) -> u64 {
        self.send("tools/call", json!({"name": tool, "arguments": arguments}))
    }

    pub fn end(&mut self, id: u64) -> (Value, bool) {
        let answer = self.wait(id);
        let result = answer.get("result").unwrap_or_else(|| panic!("{answer}"));
        assert_eq!(result.get("resultType").is_some(), self.is_modern);
        let text = result["content"][0]["text"].as_str().expect("text");
        self.last_size = text.len();
        (serde_json::from_str(text).expect("JSON"), result["isError"] == true)
    }

    pub fn call(&mut self, tool: &str, arguments: Value) -> (Value, bool) {
        let id = self.start(tool, arguments);
        self.end(id)
    }

    pub fn ok(&mut self, tool: &str, arguments: Value) -> Value {
        let (data, failed) = self.call(tool, arguments.clone());
        assert!(!failed, "{tool} {arguments}\n{data}");
        data
    }

    pub fn error(&mut self, tool: &str, arguments: Value) -> Value {
        let (data, failed) = self.call(tool, arguments.clone());
        assert!(failed, "{tool} {arguments} should fail\n{data}");
        data
    }

    pub fn edit(&mut self, revision: &Value, operations: Value) -> Value {
        self.ok("edit", json!({"label": "test", "base_rev": revision, "ops": operations}))
    }

    pub fn refused(&mut self, revision: &Value, operations: Value) -> Value {
        self.error("edit", json!({"label": "test", "base_rev": revision, "ops": operations}))
    }

    pub fn close(&mut self) {
        drop(self.input.take());
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.child.try_wait().expect("child").is_none() {
            assert!(Instant::now() < deadline, "the bridge does not stop");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn prepared(colors: u8) -> (Folder, App, Client) {
    let folder = Folder::new();
    write(&document(colors, block([60.0, 40.0, 3.0])), &folder.files().join("keychain.3mf"));
    let app = App::new(&folder, Outside::default(), quick());
    let client = Client::new(&folder, true);
    (folder, app, client)
}
