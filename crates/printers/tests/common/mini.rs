use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use super::{Broker, Certificates, Local, Secure, certificates, locked, secured};

pub const SERIAL: &str = "030TEST00000001";
pub const CODE: &str = "87654321";
pub const DEVELOPER: &str = "3EC18FFF9CFF";
pub const CLOUD: &str = "3EC1AFFF9CFF";

pub struct Machine {
    pub features: Option<&'static str>,
    pub state: &'static str,
    pub file: String,
    pub material: &'static str,
    pub has_card: bool,
    pub error: i64,
    pub files: Vec<(String, String, u64)>,
    pub commands: Vec<Value>,
    pub pushes: usize,
    pub refuses_start: bool,
    pub ignores_start: bool,
    pub cut_store_at: Option<usize>,
    pub is_full: bool,
    pub forgets_last_answer: bool,
    pub slow_size: usize,
    pub stubborn: Option<String>,
    pub print_after_deletes: Option<usize>,
    pub deletes: Vec<String>,
    pub passive: Option<&'static str>,
    pub is_mute: bool,
    pub late: Duration,
}

pub struct Printer {
    pub machine: Mutex<Machine>,
    pub broker: Arc<Broker>,
    pub sockets: Arc<Local>,
    pub certificates: Arc<Certificates>,
    next_port: Mutex<u16>,
}

impl Printer {
    pub fn new() -> Arc<Self> {
        Self::named(SERIAL)
    }

    pub fn named(serial: &str) -> Arc<Self> {
        Self::at(serial, Local::default())
    }

    pub fn at(serial: &str, sockets: Local) -> Arc<Self> {
        let file = |folder: &str, name: &str, bytes| (folder.to_owned(), name.to_owned(), bytes);
        let machine = Machine {
            features: Some(DEVELOPER),
            state: "IDLE",
            file: String::new(),
            material: "PLA",
            has_card: true,
            error: 0,
            files: vec![file("/", "one.gcode.3mf", 5000), file("/", "notes.txt", 10), file("/cache/", "two.gcode.3mf", 7000), file("/timelapse/", "film.gcode", 9)],
            commands: Vec::new(),
            pushes: 0,
            refuses_start: false,
            ignores_start: false,
            cut_store_at: None,
            is_full: false,
            forgets_last_answer: false,
            slow_size: 0,
            stubborn: None,
            print_after_deletes: None,
            deletes: Vec::new(),
            passive: None,
            is_mute: false,
            late: Duration::ZERO,
        };
        let printer = Arc::new(Self { machine: Mutex::new(machine), broker: Arc::default(), sockets: Arc::new(sockets), certificates: Arc::new(certificates(serial)), next_port: Mutex::new(50000) });
        let own = Arc::clone(&printer);
        let hears = Arc::new(move |topic: &str, body: &Value| own.hear(topic, body));
        printer.broker.serve(printer.sockets.listen(8883), Arc::clone(&printer.certificates), "bblp".to_owned(), CODE.to_owned(), hears);
        let files = printer.sockets.listen(slicer_printers::Model::A1Mini.ports().files);
        let own = Arc::clone(&printer);
        std::thread::spawn(move || {
            for stream in files.incoming().flatten() {
                let own = Arc::clone(&own);
                std::thread::spawn(move || own.files(stream));
            }
        });
        printer
    }

    pub fn push(&self, body: &Value) {
        self.broker.say(&format!("device/{SERIAL}/report"), &json!({"print": body}));
    }

    pub fn push_all(&self) {
        let body = {
            let machine = locked(&self.machine);
            let mut body = json!({
                "command": "push_status", "msg": 0, "gcode_state": machine.state, "gcode_file": machine.file, "subtask_name": machine.file.trim_end_matches(".gcode.3mf"),
                "mc_percent": 40, "layer_num": 5, "total_layer_num": 50, "mc_remaining_time": 12, "print_error": machine.error, "hms": [], "sdcard": machine.has_card,
                "nozzle_diameter": "0.4", "ams": {"ams": []}, "vt_tray": {"tray_type": machine.material, "tray_color": "E10600FF"},
            });
            if let Some(features) = machine.features {
                body["fun"] = json!(features);
            }
            body
        };
        self.push(&body);
    }

    pub fn print(&self, name: &str) {
        {
            let mut machine = locked(&self.machine);
            (machine.state, machine.file) = ("RUNNING", name.to_owned());
        }
        self.push(&json!({"command": "push_status", "msg": 1, "gcode_state": "RUNNING", "gcode_file": name}));
    }

    fn hear(&self, topic: &str, body: &Value) {
        assert_eq!(topic, format!("device/{SERIAL}/request"));
        if locked(&self.machine).is_mute {
            return;
        }
        if body.get("pushing").is_some() {
            locked(&self.machine).pushes += 1;
            return self.push_all();
        }
        let late = locked(&self.machine).late;
        std::thread::sleep(late);
        let command = body["print"]["command"].as_str().expect("a command").to_owned();
        let (is_signed_only, refuses, ignores) = {
            let mut machine = locked(&self.machine);
            machine.commands.push(body["print"].clone());
            (machine.features != Some(DEVELOPER), machine.refuses_start, machine.ignores_start)
        };
        assert!(!is_signed_only, "a command in the cloud mode");
        match command.as_str() {
            "project_file" if ignores => {}
            "project_file" if refuses => self.push(&json!({"command": "project_file", "result": "fail", "reason": "mqtt message verify failed", "err_code": 84033543})),
            "project_file" => {
                self.push(&json!({"command": "project_file", "result": "success"}));
                let name = body["print"]["file"].as_str().expect("a name").to_owned();
                assert!(locked(&self.machine).files.iter().any(|(_, own, _)| *own == name));
                self.print(&name);
            }
            other => {
                let state = match other {
                    "pause" => "PAUSE",
                    "resume" => "RUNNING",
                    _ => "FAILED",
                };
                locked(&self.machine).state = state;
                self.push(&json!({"command": "push_status", "msg": 1, "gcode_state": state}));
            }
        }
    }

    fn data(&self, listener: &TcpListener) -> std::io::Result<Secure> {
        let (stream, _) = listener.accept()?;
        secured(&self.certificates.plain, stream)
    }

    fn files(&self, stream: TcpStream) -> Option<()> {
        let mut reader = BufReader::new(secured(&self.certificates.plain, stream).ok()?);
        let mut listener = None;
        let mut has_code = false;
        reader.get_mut().write_all(b"220-hello\r\n220 ready\r\n").ok()?;
        loop {
            reader.get_mut().flush().ok()?;
            let mut line = String::new();
            if reader.read_line(&mut line).ok()? == 0 {
                return None;
            }
            let line = line.trim_end();
            let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
            assert!(has_code || matches!(command, "USER" | "PASS"), "{command}");
            let answer = match command {
                "USER" => "331 code".to_owned(),
                "PASS" => {
                    has_code = rest == CODE;
                    if has_code { "230 in" } else { "530 no" }.to_owned()
                }
                "PBSZ" | "PROT" | "TYPE" => "200 ok".to_owned(),
                "PASV" => {
                    let port = {
                        let mut next = locked(&self.next_port);
                        *next = if *next >= 50100 { 50000 } else { *next + 1 };
                        *next
                    };
                    listener = Some(self.sockets.listen(port));
                    let passive = locked(&self.machine).passive;
                    passive.map_or_else(|| format!("227 Entering Passive Mode (6,6,6,6,{},{}).", port >> 8, port & 255), str::to_owned)
                }
                "LIST" => {
                    reader.get_mut().write_all(b"150 here\r\n").ok()?;
                    reader.get_mut().flush().ok()?;
                    let text = {
                        let machine = locked(&self.machine);
                        let folders = ["cache", "timelapse", "logger"].iter().filter(|_| rest == "/").map(|name| format!("drwxr-xr-x 2 root root 4096 Dec 24 10:00 {name}\r\n"));
                        let own = machine.files.iter().filter(|(folder, _, _)| folder == rest).map(|(_, name, bytes)| format!("-rw-r--r-- 1 root root {bytes} Dec 24 10:00 {name}\r\n"));
                        folders.chain(own).collect::<String>()
                    };
                    let mut data = self.data(listener.as_ref()?).ok()?;
                    data.write_all(text.as_bytes()).ok()?;
                    data.flush().ok()?;
                    data.sock.shutdown(std::net::Shutdown::Both).ok()?;
                    "226 done".to_owned()
                }
                "STOR" => {
                    if locked(&self.machine).is_full {
                        "552 full".to_owned()
                    } else {
                        reader.get_mut().write_all(b"150 go\r\n").ok()?;
                        reader.get_mut().flush().ok()?;
                        let mut data = self.data(listener.as_ref()?).ok()?;
                        let limit = locked(&self.machine).cut_store_at;
                        if let Some(limit) = limit {
                            let _ = data.read_exact(&mut vec![0; limit]);
                            let _ = data.sock.shutdown(std::net::Shutdown::Both);
                            "426 cut".to_owned()
                        } else {
                            let mut all = Vec::new();
                            let _ = data.read_to_end(&mut all);
                            let mut machine = locked(&self.machine);
                            machine.files.push(("/".to_owned(), rest.to_owned(), all.len() as u64));
                            if machine.forgets_last_answer {
                                continue;
                            }
                            "226 done".to_owned()
                        }
                    }
                }
                "SIZE" => {
                    let mut machine = locked(&self.machine);
                    let bytes = machine.files.iter().find(|(_, name, _)| name == rest).map(|(_, _, bytes)| *bytes);
                    let shown = if machine.slow_size > 0 { Some(0) } else { bytes };
                    machine.slow_size = machine.slow_size.saturating_sub(1);
                    shown.map_or("550 none".to_owned(), |bytes| format!("213 {bytes}"))
                }
                "DELE" => self.delete(rest),
                "QUIT" => return None,
                other => panic!("{other}"),
            };
            reader.get_mut().write_all(format!("{answer}\r\n").as_bytes()).ok()?;
        }
    }

    fn delete(&self, path: &str) -> String {
        let prints = {
            let mut machine = locked(&self.machine);
            assert!(!matches!(machine.state, "RUNNING" | "PAUSE" | "PREPARE"), "a file was touched while printing");
            machine.deletes.push(path.to_owned());
            if machine.stubborn.as_deref() == Some(path) {
                return "550 no".to_owned();
            }
            machine.files.retain(|(folder, name, _)| format!("{folder}{name}") != path);
            machine.print_after_deletes == Some(machine.deletes.len())
        };
        if prints {
            self.print("from the phone.gcode.3mf");
            std::thread::sleep(Duration::from_millis(100));
        }
        "250 gone".to_owned()
    }
}

