use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aes::cipher::{BlockModeDecrypt, KeyIvInit, block_padding::Pkcs7};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use md5::{Digest, Md5};
use serde_json::{Value, json};

use crate::driver::{Driver, Moved, News, Patience, Sending, Sign, View};
use crate::feed::Feed;
use crate::http;
use crate::job;
use crate::model::{Control, FileList, Identity, Kind, Load, MOST_FILES, Model, Pair, Phase, Reason, Roll, Setup, State, Stored, StoredFile, shown};
use crate::mqtt::{Message, Session};
use crate::sockets::Sockets;
use crate::tls::{self, Failure, OwnCertificate, hexadecimal};

const MODEL: &str = "20030";
const BASE: &str = "anycubic/anycubicCloud/v1";
const HEAD_BOX: i64 = -1;
const HEAD_PLACES: u8 = 4;
const READY: i64 = 5;
const BEING_EDITED: i64 = 2;
const STATE_EVERY: [Duration; 2] = [Duration::from_secs(5), Duration::from_secs(15)];
const ROLLS_EVERY: Duration = Duration::from_secs(15);
const PAGE: usize = 50;
const MOST_PAGES: usize = 20;
const LARGEST_PICTURE: usize = 2 << 20;
const UPLOAD_TIME: Duration = Duration::from_secs(120);
const PAUSED: i64 = 10401;
const STOPPED: i64 = 10601;
const TOO_MANY: i64 = 19002;
const NO_SPACE: i64 = 19010;
const LETTERS: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
const CAPITALS: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

fn strange(what: &str) -> Reason {
    Reason::StrangeAnswer(what.to_owned())
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str()
}

fn number(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_str()?.trim().parse().ok()).or_else(|| value.as_f64().filter(|number| number.abs() < 1e15).map(|number| number as i64))
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_millis() as u64)
}

fn md5(bytes: &[u8]) -> String {
    hexadecimal(&Md5::digest(bytes))
}

pub fn signature(token: &str, time: &str, nonce: &str) -> Option<String> {
    Some(md5(format!("{}{time}{nonce}", md5(token.as_bytes().get(..16)?)).as_bytes()))
}

fn opened(info: &str, key: &[u8], start: &str) -> Option<Value> {
    let mut bytes = STANDARD.decode(info.trim()).ok()?;
    let mut first = [0_u8; 16];
    first.iter_mut().zip(start.bytes()).for_each(|(own, given)| *own = given);
    let plain = cbc::Decryptor::<aes::Aes128>::new_from_slices(key, &first).ok()?.decrypt_padded::<Pkcs7>(&mut bytes).ok()?;
    serde_json::from_slice(plain).ok()
}

struct Login {
    device: String,
    user: String,
    code: String,
    own: Option<OwnCertificate>,
}

fn is_plain(text: &str) -> bool {
    (1..=64).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn login(sockets: &dyn Sockets, setup: &Setup) -> Result<Login, Reason> {
    let ports = setup.model.ports();
    let silent = |_| Reason::NoAnswer;
    let info = http::ask(sockets.open(ports.files).map_err(silent)?, "GET", "/info").map_err(silent)?;
    let info: Value = serde_json::from_slice(&info.body).map_err(|_| strange("info"))?;
    let info = info.get("data").filter(|data| data.get("ctrlType").is_some()).unwrap_or(&info);
    match text(info, "ctrlType") {
        Some("lan") => {}
        Some("cloud") => return Err(Reason::CloudMode),
        _ => return Err(strange("info")),
    }
    if info.get("modelId").and_then(number) != MODEL.parse().ok() {
        return Err(Reason::WrongModel);
    }
    let token = text(info, "token").filter(|token| token.len() == 32 && token.is_ascii()).ok_or_else(|| strange("info"))?;
    let time = now().to_string();
    let random = |_| Reason::CannotRemember;
    let (nonce, did) = (job::letters::<6>(LETTERS).map_err(random)?, job::letters::<32>(CAPITALS).map_err(random)?);
    let sign = signature(token, &time, &nonce).ok_or_else(|| strange("info"))?;
    let path = format!("/ctrl?ts={time}&nonce={nonce}&sign={sign}&did={did}");
    let answer = http::ask(sockets.open(ports.files).map_err(silent)?, "POST", &path).map_err(silent)?;
    let answer: Value = serde_json::from_slice(&answer.body).map_err(|_| strange("login"))?;
    match answer.get("code").and_then(number) {
        Some(200) => {}
        Some(TOO_MANY) => return Err(Reason::TooManyConnections),
        _ => return Err(strange("login")),
    }
    let data = answer.get("data").ok_or_else(|| strange("login"))?;
    let (sealed, start) = text(data, "info").zip(text(data, "token")).ok_or_else(|| strange("login"))?;
    let found = opened(sealed, &token.as_bytes()[16..], start).ok_or_else(|| strange("login"))?;
    let port = text(&found, "broker").and_then(|broker| broker.trim_end_matches('/').rsplit(':').next()?.parse::<u16>().ok());
    if port.is_some_and(|port| port != ports.talk) {
        return Err(strange("port"));
    }
    let device = text(&found, "deviceId").filter(|device| is_plain(device)).ok_or_else(|| strange("login"))?;
    let (user, code) = text(&found, "username").zip(text(&found, "password")).ok_or_else(|| strange("login"))?;
    let own = text(&found, "devicecrt").zip(text(&found, "devicepk")).map(|(certificate, key)| OwnCertificate { certificate: certificate.to_owned(), key: key.to_owned() });
    Ok(Login { device: device.to_owned(), user: user.to_owned(), code: code.to_owned(), own })
}

pub struct Kobra {
    session: Session,
    model: Model,
    are_several_colors_proven: bool,
    sockets: Arc<dyn Sockets>,
    device: String,
    certificate: String,
    view: View,
    upload_token: Option<String>,
    has_ace: bool,
    asked_state: Instant,
    asked_rolls: Instant,
    page: usize,
    listed: Vec<StoredFile>,
}

pub fn connect(sockets: &Arc<dyn Sockets>, setup: &Setup) -> Result<Kobra, Reason> {
    let login = login(&**sockets, setup)?;
    if setup.known.as_ref().is_some_and(|known| known.device != login.device) {
        return Err(Reason::OtherPrinter);
    }
    let known = setup.known.as_ref().map(|known| known.certificate.as_str());
    let topic = format!("{BASE}/printer/public/{MODEL}/{}/#", login.device);
    let attempt = |own: Option<&OwnCertificate>| -> Result<(Session, String), Reason> {
        let socket = sockets.open(setup.model.ports().talk).map_err(|_| Reason::NoAnswer)?;
        let (stream, certificate) = tls::connect(socket, known, own).map_err(|failure| match failure {
            Failure::Lost => Reason::NoAnswer,
            other => other.into(),
        })?;
        let name = format!("3dy-{}", job::new_job().map_err(|_| Reason::CannotRemember)?);
        Ok((Session::open(stream, &name, &login.user, &login.code, &topic)?, certificate.fingerprint()))
    };
    let (session, certificate) = match (attempt(None), &login.own) {
        (Err(Reason::NeedsVendorCertificate), Some(own)) => attempt(Some(own))?,
        (result, _) => result?,
    };
    let long_ago = Instant::now().checked_sub(Duration::from_secs(3600)).unwrap_or_else(Instant::now);
    let mut kobra = Kobra {
        session,
        model: setup.model,
        are_several_colors_proven: setup.are_several_colors_proven,
        sockets: Arc::clone(sockets),
        device: login.device,
        certificate,
        view: View::new(),
        upload_token: None,
        has_ace: false,
        asked_state: long_ago,
        asked_rolls: long_ago,
        page: 0,
        listed: Vec::new(),
    };
    kobra.settle();
    kobra.ask_state()?;
    kobra.ask_rolls()?;
    Ok(kobra)
}

fn phase(word: &str) -> Phase {
    match word {
        "free" | "idle" => Phase::Idle,
        "printing" | "resuming" | "resumed" => Phase::Printing,
        "pausing" | "paused" => Phase::Paused,
        "finished" => Phase::Finished,
        "failed" | "stoped" | "stopped" => Phase::Failed,
        "checking" | "init" | "updated" | "downloading" | "preheating" | "hotbed_heating" | "nozzle_heating" | "auto_leveling" | "z_offset_calibrating" | "frequency_sweeping"
        | "nozzle_purging" | "nozzle_wiping" => Phase::Preparing,
        "" => Phase::Unknown,
        _ => Phase::Busy,
    }
}

fn sign(word: &str, code: i64) -> Sign {
    match (word, code) {
        ("stoped" | "stopped", STOPPED) => Sign::Stopped,
        ("stoped" | "stopped" | "failed", code) => Sign::Failed(code),
        ("paused" | "pausing", _) => Sign::Paused,
        ("finished", _) => Sign::Finished,
        (_, code) if !matches!(code, 0 | 200 | PAUSED | STOPPED) => Sign::Failed(code),
        ("" | "checking" | "init" | "updated" | "free" | "stopping", _) => Sign::Only,
        _ => Sign::Going,
    }
}

fn state_of(data: &Value) -> State {
    let project = data.get("project").filter(|project| project.as_object().is_some_and(|project| !project.is_empty()));
    let own = text(data, "state").map_or(Phase::Unknown, phase);
    let Some(project) = project else { return State { phase: own, ..State::default() } };
    let word = ["state", "print_state", "status"].iter().find_map(|key| text(project, key)).map(phase);
    let count = |key: &str| project.get(key).and_then(number).and_then(|value| u32::try_from(value).ok());
    let phase = match (own, word) {
        (_, Some(word)) if word != Phase::Unknown && word != Phase::Busy => word,
        (Phase::Idle | Phase::Unknown, _) => Phase::Busy,
        (own, _) => own,
    };
    State {
        phase,
        file: text(project, "filename").and_then(shown),
        percent: count("progress").and_then(|percent| u8::try_from(percent.min(100)).ok()),
        layer: count("curr_layer"),
        layers: count("total_layers"),
        minutes_left: count("remain_time"),
        code: None,
    }
}

fn roll(slot: &Value, place: u8) -> Roll {
    let color = slot.get("color").and_then(Value::as_array).and_then(|parts| {
        let parts: Vec<u8> = parts.iter().take(3).filter_map(|part| u8::try_from(number(part)?).ok()).collect();
        <[u8; 3]>::try_from(parts).ok()
    });
    let is_ready = slot.get("status").and_then(number) == Some(READY) && slot.get("edit_status").and_then(number) != Some(BEING_EDITED);
    Roll { place, is_ready, color, material: text(slot, "type").and_then(shown).filter(|name| name.len() <= 32) }
}

fn rolls_of(data: &Value) -> Option<(Vec<Roll>, bool)> {
    let boxes = data.get("multi_color_box").or_else(|| data.get("multiColorBox"))?.as_array()?;
    let number_of = |own: &Value| own.get("id").and_then(number);
    let has_ace = boxes.iter().any(|own| number_of(own) != Some(HEAD_BOX));
    let head = boxes.iter().find(|own| number_of(own) == Some(HEAD_BOX))?;
    let mut rolls: Vec<Roll> = Vec::new();
    for slot in head.get("slots")?.as_array()?.iter().take(16) {
        let Some(place) = slot.get("index").and_then(number).and_then(|place| u8::try_from(place).ok()).filter(|place| *place < HEAD_PLACES) else { continue };
        if rolls.iter().any(|roll| roll.place == place) {
            return None;
        }
        rolls.push(roll(slot, place));
    }
    rolls.sort_by_key(|roll| roll.place);
    Some((rolls, has_ace))
}

fn file_of(record: &Value) -> Option<StoredFile> {
    let is_folder = record.get("is_dir").is_some_and(|value| value.as_bool().unwrap_or_else(|| number(value) != Some(0)));
    let name = text(record, "filename").and_then(shown).filter(|name| crate::ftps::is_safe(name))?;
    if is_folder || !crate::ftps::is_print_file(&name) {
        return None;
    }
    let positive = |key: &str| record.get(key).and_then(number).and_then(|value| u64::try_from(value).ok());
    let is_ours = job::is_ours(&name);
    Some(StoredFile { file: Stored { folder: "/".to_owned(), name }, bytes: positive("size"), changed: positive("timestamp").map(|time| time / 1000), is_ours })
}

impl Kobra {
    fn ask(&mut self, topic: &str, kind: &str, action: &str, data: &Value) -> Result<(), Reason> {
        let id = random_id()?;
        let body = json!({"type": kind, "action": action, "msgid": id, "timestamp": now(), "data": data});
        let topic = format!("{BASE}/{topic}/printer/{MODEL}/{}/{kind}", self.device);
        self.session.publish(&topic, body.to_string().as_bytes())
    }

    fn settle(&mut self) {
        self.view.official_program = (self.has_ace || self.model == Model::KobraXAce).then_some(Reason::AceUnproven);
    }

    fn ask_page(&mut self) -> Result<(), Reason> {
        self.ask("web", "file", "listLocal", &json!({"path": "/", "keyword": "", "page_num": self.page, "page_size": PAGE}))
    }

    fn page(&mut self, code: i64, data: &Value) -> Result<Option<News>, Reason> {
        if self.page == 0 {
            return Ok(None);
        }
        let records = data.get("records").and_then(Value::as_array).filter(|_| matches!(code, 0 | 200));
        let Some(records) = records else {
            self.page = 0;
            return Ok(Some(News::Files(Err(Reason::FileRefused(code)))));
        };
        let before = self.listed.len();
        for file in records.iter().take(4 * PAGE).filter_map(file_of) {
            if self.listed.len() < MOST_FILES && !self.listed.iter().any(|known| known.file == file.file) {
                self.listed.push(file);
            }
        }
        let is_complete = records.len() < PAGE;
        let is_stuck = self.listed.len() == before && self.page > 1;
        if is_complete || is_stuck || self.page >= MOST_PAGES || self.listed.len() >= MOST_FILES {
            self.page = 0;
            return Ok(Some(News::Files(Ok(FileList { files: std::mem::take(&mut self.listed), is_complete, free: None }))));
        }
        self.page += 1;
        self.ask_page()?;
        Ok(None)
    }

    fn hear(&mut self, message: &Message) -> Result<Option<News>, Reason> {
        let Some(kind) = message.topic.strip_suffix("/report").and_then(|rest| rest.rsplit('/').next()) else { return Ok(None) };
        let Ok(body) = serde_json::from_slice::<Value>(&message.body) else { return Ok(None) };
        if text(&body, "type") != Some(kind) {
            return Ok(None);
        }
        let action = text(&body, "action").unwrap_or_default();
        let code = body.get("code").and_then(number).unwrap_or(0);
        let data = body.get("data").unwrap_or(&Value::Null);
        match kind {
            "info" if data.is_object() => {
                self.view.state = State { code: self.view.state.code, ..state_of(data) };
                self.view.state_at = Some(Instant::now());
                let address = data.get("urls").and_then(|urls| text(urls, "fileUploadurl"));
                let token = address.and_then(|address| address.split_once('?')?.1.split('&').find_map(|part| part.strip_prefix("s=")));
                self.upload_token = token.filter(|token| (1..=256).contains(&token.len()) && token.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-_.~%=+".contains(&byte))).map(str::to_owned);
                Ok(None)
            }
            "multiColorBox" => {
                if let Some((rolls, has_ace)) = rolls_of(data) {
                    (self.view.rolls, self.has_ace, self.view.rolls_at) = (rolls, has_ace, Some(Instant::now()));
                    self.settle();
                }
                Ok(None)
            }
            "print" => {
                let word = text(&body, "state").or_else(|| text(data, "state")).unwrap_or_default();
                let file = ["filename", "gcode", "file_name"].iter().find_map(|key| text(data, key)).and_then(shown);
                let sign = sign(word, code);
                if !word.is_empty() {
                    let phase = phase(word);
                    self.view.state.phase = if phase == Phase::Unknown { self.view.state.phase } else { phase };
                }
                self.view.state.code = Some(code).filter(|code| !matches!(*code, 0 | 200 | PAUSED | STOPPED));
                Ok(Some(News::Sign { file, sign }))
            }
            "file" if action == "listLocal" => self.page(code, data),
            "file" if action == "fileDetails" => {
                let Some(name) = text(data, "filename").and_then(shown) else { return Ok(None) };
                let details = data.get("file_details").unwrap_or(&Value::Null);
                let picture = ["thumbnail", "png_image"].iter().find_map(|key| text(details, key).filter(|text| !text.is_empty() && text.len() <= LARGEST_PICTURE));
                let picture = picture.map(|text| text.rsplit("base64,").next().unwrap_or(text)).and_then(|text| STANDARD.decode(text.trim()).ok());
                Ok(Some(News::Picture { file: Stored { folder: "/".to_owned(), name }, picture: picture.ok_or(Reason::NotOffered) }))
            }
            "file" if action.starts_with("delete") => {
                let result = if matches!(code, 0 | 200) { Ok(()) } else { Err(Reason::FileRefused(code)) };
                Ok(Some(News::Deleted { file: Stored { folder: String::new(), name: String::new() }, result }))
            }
            _ => Ok(None),
        }
    }
}

fn random_id() -> Result<String, Reason> {
    let bytes = job::random::<16>().map_err(|_| Reason::CannotRemember)?;
    let text = hexadecimal(&bytes);
    Ok(format!("{}-{}-4{}-a{}-{}", &text[..8], &text[8..12], &text[13..16], &text[17..20], &text[20..32]))
}

fn send(sockets: &dyn Sockets, port: u16, token: &str, name: &str, feed: &mut Feed) -> Result<String, Reason> {
    let boundary = format!("3dy{}", hexadecimal(&job::random::<12>().map_err(|_| Reason::CannotRemember)?));
    let first = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"filename\"\r\n\r\n{name}\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"gcode\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
    );
    let last = format!("\r\n--{boundary}--\r\n");
    let length = first.len() as u64 + feed.bytes() + last.len() as u64;
    let mut stream = sockets.open(port).map_err(|_| Reason::NoAnswer)?;
    let host = stream.peer_addr().map_err(|_| Reason::NoAnswer)?;
    stream.set_write_timeout(Some(Duration::from_secs(60))).and_then(|()| stream.set_read_timeout(Some(UPLOAD_TIME))).map_err(|_| Reason::NoAnswer)?;
    let head = format!(
        "POST /gcode_upload?s={token} HTTP/1.1\r\nHost: {host}\r\nX-File-Length: {}\r\nContent-Length: {length}\r\nContent-Type: multipart/form-data; boundary={boundary}\r\nConnection: close\r\n\r\n{first}",
        feed.bytes()
    );
    let mut is_cut = stream.write_all(head.as_bytes()).is_err();
    let mut part = vec![0; 64 << 10];
    while !is_cut {
        let count = feed.next(&mut part)?;
        if count == 0 {
            is_cut = stream.write_all(last.as_bytes()).is_err();
            break;
        }
        is_cut = stream.write_all(&part[..count]).is_err();
    }
    if is_cut {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    }
    let answer = http::answer(&mut Read::by_ref(&mut stream)).map_err(|_| Reason::UploadCut)?;
    let answer_body: Value = serde_json::from_slice(&answer.body).map_err(|_| Reason::UploadCut)?;
    let code = answer_body.get("code").and_then(number);
    match (answer.status, code) {
        (_, Some(NO_SPACE)) => return Err(Reason::StorageFull),
        (200, Some(200)) if !is_cut => {}
        (200, Some(200)) => return Err(Reason::UploadCut),
        (status, code) => return Err(Reason::UploadRefused(code.unwrap_or(status.into()))),
    }
    let kept = answer_body.get("data").and_then(|data| text(data, "gcode")).and_then(|kept| kept.rsplit('/').next()).unwrap_or(name);
    if job::job_in(kept).is_none() || job::job_in(kept) != job::job_in(name) || !crate::ftps::is_safe(kept) {
        return Err(strange("name"));
    }
    Ok(kept.to_owned())
}

impl Driver for Kobra {
    fn identity(&self) -> Identity {
        Identity { device: self.device.clone(), certificate: self.certificate.clone() }
    }

    fn patience(&self) -> Patience {
        Patience { first: Duration::from_secs(15), watch: Duration::from_secs(6) }
    }

    fn poll(&mut self, time: Duration) -> Result<Vec<News>, Reason> {
        let mut news = Vec::new();
        for message in self.session.poll(time)? {
            news.extend(self.hear(&message)?);
        }
        let is_working = !self.view.state.phase.is_quiet();
        if self.asked_state.elapsed() > STATE_EVERY[usize::from(!is_working)] {
            self.ask_state()?;
        }
        if self.asked_rolls.elapsed() > ROLLS_EVERY {
            self.ask_rolls()?;
        }
        Ok(news)
    }

    fn view(&self) -> &View {
        &self.view
    }

    fn ask_state(&mut self) -> Result<(), Reason> {
        self.asked_state = Instant::now();
        self.ask("web", "info", "query", &json!({}))
    }

    fn ask_rolls(&mut self) -> Result<(), Reason> {
        self.asked_rolls = Instant::now();
        self.ask("web", "multiColorBox", "getInfo", &json!({}))
    }

    fn is_free(&self) -> bool {
        self.view.state.phase == Phase::Idle
    }

    fn why_not(&self, load: &Load) -> Option<Reason> {
        match load.tools.len() {
            _ if load.kind != Kind::Gcode => Some(Reason::FileChanged),
            0 => Some(Reason::WrongMapping),
            count if count > usize::from(HEAD_PLACES) => Some(Reason::TooManyColors),
            count if count > 1 && !self.are_several_colors_proven => Some(Reason::SeveralColorsUnproven),
            _ => None,
        }
    }

    fn upload(&mut self, load: &Load) -> Result<Sending, Reason> {
        let token = self.upload_token.clone().ok_or(Reason::StateUnknown)?;
        let (sockets, port, name) = (Arc::clone(&self.sockets), self.model.ports().files, load.name.clone());
        Ok(Box::new(move |mut feed: Feed, progress: &Sender<Moved>, _| {
            let _ = progress.send(Moved::Done(send(&*sockets, port, &token, &name, &mut feed)));
        }))
    }

    fn start(&mut self, load: &Load, name: &str, pairs: &[Pair]) -> Result<(), Reason> {
        let color = |color: [u8; 3]| json!([color[0], color[1], color[2], 255]);
        let mapping: Vec<Value> = pairs
            .iter()
            .map(|pair| {
                json!({
                    "paint_index": pair.tool,
                    "ams_index": pair.place,
                    "paint_color": color(pair.color),
                    "ams_color": color(pair.roll_color.unwrap_or(pair.color)),
                    "material_type": pair.material,
                })
            })
            .collect();
        let data = json!({
            "taskid": "-1", "url": "", "filename": name, "md5": "", "filepath": "/",
            "filetype": 1, "project_type": 1, "filesize": load.bytes,
            "ams_settings": {"use_ams": true, "ams_box_mapping": mapping},
            "task_settings": {
                "auto_leveling": 1, "vibration_compensation": 0, "flow_calibration": 0, "dry_mode": 0,
                "ai_settings": {"status": 0, "count": 0, "type": 1},
                "timelapse": {"status": 0, "count": 0, "type": 64},
                "drying_settings": {"status": 0, "target_temp": 0, "duration": 0, "remain_time": 0},
                "model_objects_skip_parts": [],
            },
        });
        self.ask("slicer", "print", "start", &data)
    }

    fn control(&mut self, control: Control) -> Result<(), Reason> {
        let action = match control {
            Control::Pause => "pause",
            Control::Resume => "resume",
            Control::Stop => "stop",
        };
        self.ask("slicer", "print", action, &json!({"taskid": "-1"}))
    }

    fn ask_files(&mut self) -> Result<(), Reason> {
        (self.page, self.listed) = (1, Vec::new());
        self.ask_page()
    }

    fn ask_picture(&mut self, file: &Stored) -> Result<(), Reason> {
        self.ask("web", "file", "fileDetails", &json!({"root": "local", "filename": file.name}))
    }

    fn delete(&mut self, file: &Stored) -> Result<(), Reason> {
        self.ask("web", "file", "deleteBatch", &json!({"root": "local", "files": [{"path": "/", "filename": file.name}]}))
    }

    fn close(self: Box<Self>) {
        self.session.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_signature_uses_both_digests() {
        let first = md5(b"0123456789abcdef");
        assert_eq!(signature("0123456789abcdefFEDCBA9876543210", "1", "abc"), Some(md5(format!("{first}1abc").as_bytes())));
        assert_eq!(md5(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(signature("short", "1", "a"), None);
    }

    #[test]
    fn a_free_printer_with_a_project_is_not_idle() {
        assert_eq!(state_of(&json!({"state": "free"})).phase, Phase::Idle);
        assert_eq!(state_of(&json!({"state": "free", "project": null})).phase, Phase::Idle);
        assert_eq!(state_of(&json!({"state": "free", "project": {"filename": "a"}})).phase, Phase::Busy);
        assert_eq!(state_of(&json!({"state": "busy", "project": {"state": "paused", "progress": 400}})).percent, Some(100));
        assert_eq!(state_of(&json!({})).phase, Phase::Unknown);
        assert_eq!(state_of(&json!({"state": "something new"})).phase, Phase::Busy);
    }

    #[test]
    fn an_old_color_in_an_empty_place_is_not_ready() {
        let slot = |index: i64, status: i64, edit: i64| json!({"index": index, "status": status, "edit_status": edit, "type": "PLA", "color": [1, 2, 3]});
        let data = json!({"multi_color_box": [{"id": -1, "slots": [slot(1, 5, 0), slot(0, 4, 0), slot(2, 5, 2), slot(3, 5, 1), slot(9, 5, 0)]}]});
        let (rolls, has_ace) = rolls_of(&data).expect("rolls");
        assert_eq!(rolls.iter().map(|roll| (roll.place, roll.is_ready)).collect::<Vec<_>>(), [(0, false), (1, true), (2, false), (3, true)]);
        assert!(!has_ace);
        assert!(rolls_of(&json!({"multi_color_box": [{"id": -1, "slots": []}, {"id": 0, "slots": []}]})).expect("rolls").1);
        assert!(rolls_of(&json!({"multi_color_box": [{"id": -1, "slots": [slot(1, 5, 0), slot(1, 5, 0)]}]})).is_none());
    }

    #[test]
    fn only_print_files_are_listed() {
        assert!(file_of(&json!({"filename": "a.gcode", "is_dir": false, "size": 5, "timestamp": 1_798_137_000_123_i64})).is_some_and(|file| file.changed == Some(1_798_137_000)));
        for record in [json!({"filename": "test_model", "is_dir": true}), json!({"filename": "a.gcode", "is_dir": 1}), json!({"filename": "../a.gcode"}), json!({"filename": "printer.cfg"}), json!({}), json!(5)] {
            assert!(file_of(&record).is_none(), "{record}");
        }
    }
}
