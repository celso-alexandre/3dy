use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aes::cipher::{BlockModeEncrypt, KeyIvInit, block_padding::Pkcs7};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use md5::{Digest, Md5};
use serde_json::{Value, json};

use super::{Broker, Certificates, Local, certificates, locked};

pub const DEVICE: &str = "abc123device";
const TOKEN: &str = "0123456789abcdefFEDCBA9876543210";
const START: &str = "ivtoken";
pub const CODE: &str = "very-secret-word";
const BASE: &str = "anycubic/anycubicCloud/v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnStart {
    Print,
    Silence,
    OnlyReceipt,
    AbortSoon,
    LoseContact,
}

pub struct Machine {
    pub mode: &'static str,
    pub model: Value,
    pub device: String,
    pub slots: Vec<(i64, &'static str, [u8; 3])>,
    pub has_ace: bool,
    pub state: &'static str,
    pub project: Option<String>,
    pub files: Vec<String>,
    pub starts: Vec<Value>,
    pub controls: Vec<String>,
    pub deleted: Vec<String>,
    pub on_start: OnStart,
    pub upload_code: i64,
    pub cut_upload_at: Option<usize>,
    pub stubborn: Option<String>,
    pub silent_delete: Option<String>,
    pub print_after_deletes: Option<usize>,
    pub is_mute: bool,
    pub late: Duration,
    pub login_code: i64,
}

pub struct Printer {
    pub machine: Mutex<Machine>,
    pub broker: Arc<Broker>,
    pub sockets: Arc<Local>,
    pub certificates: Arc<Certificates>,
}

fn md5(bytes: &[u8]) -> String {
    Md5::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

impl Printer {
    pub fn new() -> Arc<Self> {
        Self::at(Local::default())
    }

    pub fn at(sockets: Local) -> Arc<Self> {
        let machine = Machine {
            mode: "lan",
            model: json!("20030"),
            device: DEVICE.to_owned(),
            slots: vec![(5, "PLA", [225, 6, 0]), (5, "PLA", [0, 0, 255]), (4, "PLA", [225, 6, 0]), (5, "PETG", [225, 6, 0])],
            has_ace: false,
            state: "free",
            project: None,
            files: vec!["old one.gcode".to_owned(), "vase.gcode".to_owned(), "box.gcode.3mf".to_owned()],
            starts: Vec::new(),
            controls: Vec::new(),
            deleted: Vec::new(),
            on_start: OnStart::Print,
            upload_code: 200,
            cut_upload_at: None,
            stubborn: None,
            silent_delete: None,
            print_after_deletes: None,
            is_mute: false,
            late: Duration::ZERO,
            login_code: 200,
        };
        let printer = Arc::new(Self { machine: Mutex::new(machine), broker: Arc::default(), sockets: Arc::new(sockets), certificates: Arc::new(certificates("printer")) });
        printer.serve();
        printer
    }

    fn serve(self: &Arc<Self>) {
        let web = self.sockets.listen(18910);
        let own = Arc::clone(self);
        std::thread::spawn(move || {
            for stream in web.incoming().flatten() {
                let own = Arc::clone(&own);
                std::thread::spawn(move || own.answer(stream));
            }
        });
        let talk = self.sockets.listen(9883);
        let own = Arc::clone(self);
        let hears = Arc::new(move |topic: &str, body: &Value| own.hear(topic, body));
        self.broker.serve(talk, Arc::clone(&self.certificates), "user".to_owned(), CODE.to_owned(), hears);
    }

    fn answer(&self, mut stream: TcpStream) -> Option<()> {
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        let mut reader = BufReader::new(stream.try_clone().ok()?);
        let mut first = String::new();
        reader.read_line(&mut first).ok()?;
        let mut length = 0;
        let mut boundary = String::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).ok()?;
            if line.trim().is_empty() {
                break;
            }
            let (name, value) = line.split_once(':')?;
            match name.to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().ok()?,
                "content-type" => boundary = value.split_once("boundary=").map(|(_, own)| own.trim().to_owned()).unwrap_or_default(),
                _ => {}
            }
        }
        let mut words = first.split(' ');
        let (method, path) = (words.next()?, words.next()?);
        let body = match (method, path.split('?').next()?) {
            ("GET", "/info") => {
                let machine = locked(&self.machine);
                json!({"ctrlType": machine.mode, "token": TOKEN, "modelId": machine.model, "ctrlInfoUrl": "http://6.6.6.6:18910/ctrl"})
            }
            ("POST", "/ctrl") => self.login(path)?,
            ("POST", "/gcode_upload") => {
                assert!(path.ends_with("?s=upload-token"), "{path}");
                let limit = locked(&self.machine).cut_upload_at;
                if let Some(limit) = limit {
                    let _ = reader.read_exact(&mut vec![0; limit.min(length)]);
                    return stream.shutdown(std::net::Shutdown::Both).ok();
                }
                let mut bytes = vec![0; length];
                reader.read_exact(&mut bytes).ok()?;
                self.store(&bytes, &boundary)
            }
            _ => panic!("{first}"),
        };
        let body = body.to_string();
        stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).ok()
    }

    fn login(&self, path: &str) -> Option<Value> {
        let value = |key: &str| path.split(['?', '&']).find_map(|part| part.strip_prefix(&format!("{key}=")));
        let (time, nonce, sign, did) = (value("ts")?, value("nonce")?, value("sign")?, value("did")?);
        assert_eq!(sign, md5(format!("{}{time}{nonce}", md5(&TOKEN.as_bytes()[..16])).as_bytes()));
        assert_eq!((nonce.len(), did.len()), (6, 32));
        let machine = locked(&self.machine);
        let (certificate, key) = &self.certificates.client;
        let info = json!({"broker": "mqtts://6.6.6.6:9883", "username": "user", "password": CODE, "deviceId": machine.device, "devicecrt": certificate, "devicepk": key}).to_string();
        let mut first = [0_u8; 16];
        first.iter_mut().zip(START.bytes()).for_each(|(own, given)| *own = given);
        let mut buffer = info.as_bytes().to_vec();
        let length = buffer.len();
        buffer.resize(length + 16, 0);
        let sealed = cbc::Encryptor::<aes::Aes128>::new_from_slices(&TOKEN.as_bytes()[16..], &first).ok()?.encrypt_padded::<Pkcs7>(&mut buffer, length).ok()?;
        Some(json!({"code": machine.login_code, "data": {"token": START, "info": STANDARD.encode(sealed)}}))
    }

    fn store(&self, body: &[u8], boundary: &str) -> Value {
        let mut machine = locked(&self.machine);
        if machine.upload_code != 200 {
            return json!({"code": machine.upload_code, "msg": "no"});
        }
        let text = String::from_utf8_lossy(body);
        let parts: Vec<&str> = text.split(&format!("--{boundary}")).collect();
        assert!(parts.len() == 4 && parts[0].is_empty() && parts[3] == "--\r\n");
        assert!(parts[1].contains("name=\"filename\"") && parts[2].contains("name=\"gcode\""));
        let name = parts[1].split("\r\n\r\n").nth(1).expect("a name").trim().to_owned();
        machine.files.push(name.clone());
        json!({"code": 200, "data": {"gcode": name}})
    }

    pub fn report(&self, kind: &str, body: &Value) {
        let device = locked(&self.machine).device.clone();
        self.broker.say(&format!("{BASE}/printer/public/20030/{device}/{kind}/report"), body);
    }

    pub fn tell_state(&self) {
        let body = {
            let machine = locked(&self.machine);
            let project = machine.project.as_ref().map(|name| json!({"filename": name, "progress": 12, "curr_layer": 3, "total_layers": 90, "remain_time": 44, "state": machine.state}));
            json!({"type": "info", "action": "query", "code": 200, "msgid": "their-own", "data": {
                "state": machine.state, "project": project,
                "urls": {"fileUploadurl": "http://6.6.6.6:18910/gcode_upload?s=upload-token", "rtspUrl": "http://6.6.6.6/secret"},
            }})
        };
        self.report("info", &body);
    }

    pub fn print(&self, name: &str) {
        {
            let mut machine = locked(&self.machine);
            (machine.state, machine.project) = ("printing", Some(name.to_owned()));
        }
        self.print_report("printing", 200);
    }

    pub fn print_report(&self, word: &str, code: i64) {
        self.report("print", &json!({"type": "print", "action": "start", "state": word, "code": code, "data": {"taskid": "-1"}}));
    }

    pub fn finish(&self) {
        {
            let mut machine = locked(&self.machine);
            (machine.state, machine.project) = ("free", None);
        }
        self.print_report("finished", 200);
    }

    fn hear(&self, topic: &str, body: &Value) {
        let kind = topic.rsplit('/').next().expect("a kind");
        assert!(topic.contains(&locked(&self.machine).device) && body["type"] == kind && body["msgid"].as_str().is_some_and(|id| id.len() == 36));
        if locked(&self.machine).is_mute {
            return;
        }
        let late = if kind == "print" { locked(&self.machine).late } else { Duration::ZERO };
        std::thread::sleep(late);
        match (kind, body["action"].as_str().expect("an action")) {
            ("info", "query") => self.tell_state(),
            ("multiColorBox", "getInfo") => {
                let body = {
                    let machine = locked(&self.machine);
                    let slots: Vec<Value> = machine.slots.iter().zip(0..).map(|((status, material, color), index)| json!({"index": index, "status": status, "edit_status": 0, "type": material, "color": color})).collect();
                    let mut boxes = vec![json!({"id": -1, "slots": slots})];
                    if machine.has_ace {
                        boxes.push(json!({"id": 0, "slots": []}));
                    }
                    json!({"type": "multiColorBox", "action": "getInfo", "code": 200, "data": {"multi_color_box": boxes}})
                };
                self.report("multiColorBox", &body);
            }
            ("print", "start") => self.start(&body["data"]),
            ("print", action) => {
                locked(&self.machine).controls.push(action.to_owned());
                let (state, word, code) = match action {
                    "pause" => ("paused", "paused", 10401),
                    "resume" => ("printing", "printing", 200),
                    _ => ("free", "stoped", 10601),
                };
                {
                    let mut machine = locked(&self.machine);
                    machine.state = state;
                    if state == "free" {
                        machine.project = None;
                    }
                }
                self.print_report(word, code);
            }
            ("file", "listLocal") => {
                let page = body["data"]["page_num"].as_u64().expect("a page") as usize;
                let size = body["data"]["page_size"].as_u64().expect("a size") as usize;
                assert_eq!(body["data"]["path"], "/");
                let records: Vec<Value> = {
                    let machine = locked(&self.machine);
                    let folder = json!({"filename": "test_model", "is_dir": true});
                    let system = json!({"filename": "printer.cfg", "is_dir": false, "size": 5});
                    let files = machine.files.iter().map(|name| json!({"filename": name, "is_dir": false, "size": 1000, "timestamp": 1_798_137_000_000_i64}));
                    [folder, system].into_iter().chain(files).skip((page - 1) * size).take(size).collect()
                };
                self.report("file", &json!({"type": "file", "action": "listLocal", "code": 200, "data": {"records": records}}));
            }
            ("file", "fileDetails") => {
                let name = &body["data"]["filename"];
                self.report("file", &json!({"type": "file", "action": "fileDetails", "code": 200, "data": {"filename": name, "root": "local", "file_details": {"thumbnail": STANDARD.encode(b"a picture")}}}));
            }
            ("file", "deleteBatch") => self.delete(&body["data"]),
            other => panic!("{other:?}"),
        }
    }

    fn delete(&self, data: &Value) {
        let files = data["files"].as_array().expect("files");
        assert!(files.len() == 1 && data["root"] == "local");
        let name = files[0]["filename"].as_str().expect("a name").to_owned();
        let (code, is_silent, prints) = {
            let mut machine = locked(&self.machine);
            assert!(machine.project.is_none(), "a file was touched while printing");
            machine.deleted.push(name.clone());
            let is_stubborn = machine.stubborn.as_ref() == Some(&name);
            let is_silent = machine.silent_delete.as_ref() == Some(&name);
            if !is_stubborn && !is_silent {
                machine.files.retain(|own| *own != name);
            }
            let prints = machine.print_after_deletes == Some(machine.deleted.len());
            (if is_stubborn { 10500 } else { 200 }, is_silent, prints)
        };
        if prints {
            self.print("from the phone.gcode");
        }
        if !is_silent {
            self.report("file", &json!({"type": "file", "action": "deleteBatch", "code": code, "data": null}));
        }
    }

    fn start(&self, data: &Value) {
        let name = data["filename"].as_str().expect("a name").to_owned();
        let on_start = {
            let mut machine = locked(&self.machine);
            machine.starts.push(data.clone());
            assert!(machine.project.is_none(), "a start while printing");
            assert!(machine.files.contains(&name));
            machine.on_start
        };
        match on_start {
            OnStart::Silence => {}
            OnStart::OnlyReceipt => self.print_report("checking", 200),
            OnStart::LoseContact => self.broker.cut(),
            OnStart::Print => {
                self.print(&name);
                self.print_report("printing", 200);
            }
            OnStart::AbortSoon => {
                self.print_report("printing", 200);
                std::thread::sleep(Duration::from_millis(900));
                self.print_report("stoped", 10111);
            }
        }
    }
}
