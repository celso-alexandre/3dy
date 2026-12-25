use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

use crate::driver::{Driver, Moved, News, Patience, Sending, Sign, View};
use crate::feed::Feed;
use crate::ftps::{self, Files};
use crate::job;
use crate::model::{Control, FileList, Identity, Kind, Load, MOST_FILES, Pair, Phase, Ports, Reason, Roll, Setup, State, Stored, shown};
use crate::mqtt::{Message, Session};
use crate::secret::Secret;
use crate::sockets::Sockets;
use crate::tls::{self, Failure};

const USER: &str = "bblp";
const SERIAL: usize = 15;
const FAMILY: &str = "030";
const NEEDS_SIGNATURE: u64 = 1 << 29;
const NOT_SIGNED: i64 = 84_033_543;
const MOST_FIELDS: usize = 4000;
const FOLDERS: [&str; 3] = ["/", "/cache/", "/model/"];
const NOZZLE: &str = "0.4";
const STATE_EVERY: Duration = Duration::from_secs(300);

pub struct Mini {
    session: Session,
    sockets: Arc<dyn Sockets>,
    ports: Ports,
    code: Secret,
    serial: String,
    certificate: String,
    known: Map<String, Value>,
    fields: usize,
    is_refused: bool,
    view: View,
    asked: Instant,
    number: u64,
    done: (Sender<News>, Receiver<News>),
}

pub fn connect(sockets: &Arc<dyn Sockets>, setup: &Setup) -> Result<Mini, Reason> {
    let code = setup.code.clone().ok_or(Reason::WrongCode)?;
    let ports = setup.model.ports();
    let socket = sockets.open(ports.talk).map_err(|_| Reason::NoAnswer)?;
    let known = setup.known.as_ref().map(|known| known.certificate.as_str());
    let (stream, certificate) = tls::connect(socket, known, None).map_err(|failure| match failure {
        Failure::WantsCertificate => Reason::NeedsVendorCertificate,
        other => other.into(),
    })?;
    let serial = certificate.name().filter(|name| name.len() == SERIAL && name.bytes().all(|byte| byte.is_ascii_digit() || byte.is_ascii_uppercase()));
    let serial = serial.ok_or(Reason::WrongModel)?;
    if setup.known.as_ref().is_some_and(|known| known.device != serial) {
        return Err(Reason::OtherPrinter);
    }
    if !serial.starts_with(FAMILY) {
        return Err(Reason::WrongModel);
    }
    let name = format!("3dy-{}", job::new_job().map_err(|_| Reason::CannotRemember)?);
    let session = Session::open(stream, &name, USER, code.open(), &format!("device/{serial}/report"))?;
    let mut mini = Mini {
        session,
        sockets: Arc::clone(sockets),
        ports,
        code,
        serial,
        certificate: certificate.fingerprint(),
        known: Map::new(),
        fields: 0,
        is_refused: false,
        view: View::new(),
        asked: Instant::now(),
        number: u64::from(u16::from_be_bytes(job::random::<2>().map_err(|_| Reason::CannotRemember)?)),
        done: channel(),
    };
    mini.view.official_program = Some(Reason::DeveloperModeUnknown);
    mini.ask_state()?;
    Ok(mini)
}

fn number(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_str()?.trim().parse().ok())
}

fn merge(into: &mut Map<String, Value>, from: &Map<String, Value>, count: &mut usize) {
    for (key, value) in from {
        match (into.get_mut(key), value) {
            (Some(Value::Object(own)), Value::Object(new)) => merge(own, new, count),
            (Some(own), new) => own.clone_from(new),
            (None, new) if *count < MOST_FIELDS => {
                *count += 1;
                into.insert(key.clone(), new.clone());
            }
            (None, _) => {}
        }
    }
}

fn phase(word: &str) -> Phase {
    match word {
        "IDLE" => Phase::Idle,
        "PREPARE" | "SLICING" | "INIT" => Phase::Preparing,
        "RUNNING" => Phase::Printing,
        "PAUSE" => Phase::Paused,
        "FINISH" => Phase::Finished,
        "FAILED" => Phase::Failed,
        "" => Phase::Unknown,
        _ => Phase::Busy,
    }
}

fn state_of(known: &Map<String, Value>) -> State {
    let word = |key: &str| known.get(key).and_then(Value::as_str);
    let count = |key: &str| known.get(key).and_then(number).and_then(|value| u32::try_from(value).ok());
    let file = ["gcode_file", "subtask_name"].iter().filter_map(|key| word(key)).find(|name| !name.is_empty()).and_then(shown);
    State {
        phase: word("gcode_state").map_or(Phase::Unknown, phase),
        file: ["gcode_file", "subtask_name"].iter().filter_map(|key| word(key)).find(|name| job::is_ours(name)).and_then(shown).or(file),
        percent: count("mc_percent").and_then(|percent| u8::try_from(percent.min(100)).ok()),
        layer: count("layer_num"),
        layers: count("total_layer_num"),
        minutes_left: count("mc_remaining_time"),
        code: known.get("print_error").and_then(number).filter(|code| *code != 0),
    }
}

fn official_program(known: &Map<String, Value>, is_refused: bool) -> Option<Reason> {
    let features = known.get("fun").and_then(|value| value.as_u64().or_else(|| u64::from_str_radix(value.as_str()?.trim_start_matches("0x"), 16).ok()));
    match features {
        _ if is_refused => Some(Reason::DeveloperModeOff),
        None => Some(Reason::DeveloperModeUnknown),
        Some(features) if features & NEEDS_SIGNATURE != 0 => Some(Reason::DeveloperModeOff),
        Some(_) => None,
    }
}

fn blocked(known: &Map<String, Value>) -> Option<Reason> {
    if let Some(code) = known.get("print_error").and_then(number).filter(|code| *code != 0) {
        return Some(Reason::PrinterProblem(code));
    }
    let serious = known.get("hms").and_then(Value::as_array).into_iter().flatten().filter_map(|entry| entry.get("code").and_then(number)).find(|code| matches!(code >> 16 & 0xFFFF, 1 | 2));
    if let Some(code) = serious {
        return Some(Reason::PrinterProblem(code));
    }
    let has_card = known.get("sdcard").is_some_and(|card| card.as_bool() == Some(true) || card.as_str().is_some_and(|word| word == "HAS_SDCARD_NORMAL"));
    if !has_card {
        return Some(Reason::NoCard);
    }
    let units = known.get("ams").and_then(|ams| ams.get("ams")).and_then(Value::as_array);
    if units.is_some_and(|units| !units.is_empty()) {
        return Some(Reason::RollUnitUnproven);
    }
    known.get("nozzle_diameter").and_then(|value| value.as_str().map(str::to_owned).or_else(|| Some(value.as_f64()?.to_string()))).filter(|size| size != NOZZLE).map(|_| Reason::WrongModel)
}

fn roll(known: &Map<String, Value>) -> Option<Roll> {
    let own = known.get("vt_tray")?;
    let color = own.get("tray_color").and_then(Value::as_str).filter(|color| color.len() >= 6 && color.is_ascii());
    let part = |color: &str, index: usize| u8::from_str_radix(&color[index * 2..index * 2 + 2], 16).ok();
    let color = color.and_then(|color| Some([part(color, 0)?, part(color, 1)?, part(color, 2)?]));
    let material = own.get("tray_type").and_then(Value::as_str).and_then(shown).filter(|name| name.len() <= 32);
    Some(Roll { place: 0, is_ready: material.is_some(), color, material })
}

fn plate(name: &str) -> Option<&'static str> {
    match name {
        "Textured PEI Plate" => Some("textured_plate"),
        "High Temp Plate" | "Smooth PEI Plate" => Some("hot_plate"),
        "Cool Plate" => Some("cool_plate"),
        "Engineering Plate" => Some("eng_plate"),
        "Supertack Plate" => Some("supertack_plate"),
        _ => None,
    }
}

impl Mini {
    fn say(&mut self, body: &Value) -> Result<(), Reason> {
        self.session.publish(&format!("device/{}/request", self.serial), body.to_string().as_bytes())
    }

    fn next_number(&mut self) -> String {
        self.number += 1;
        self.number.to_string()
    }

    fn hear(&mut self, message: &Message) -> Option<News> {
        if message.topic != format!("device/{}/report", self.serial) {
            return None;
        }
        let body: Value = serde_json::from_slice(&message.body).ok()?;
        let print = body.get("print")?.as_object()?;
        let command = print.get("command").and_then(Value::as_str).unwrap_or_default();
        if matches!(command, "project_file" | "pause" | "resume" | "stop") {
            let code = ["err_code", "print_error", "code"].iter().find_map(|key| print.get(*key).and_then(number)).filter(|code| *code != 0);
            let is_refused = print.get("result").and_then(Value::as_str).is_some_and(|result| !result.eq_ignore_ascii_case("success"));
            if code == Some(NOT_SIGNED) {
                self.is_refused = true;
                self.view.official_program = Some(Reason::DeveloperModeOff);
            }
            let is_failed = command == "project_file" && (is_refused || code.is_some());
            return is_failed.then(|| News::Sign { file: None, sign: Sign::Failed(code.unwrap_or(-1)) });
        }
        if !matches!(command, "push_status" | "") {
            return None;
        }
        merge(&mut self.known, print, &mut self.fields);
        self.view.state = state_of(&self.known);
        let is_whole = print.get("msg").and_then(number).is_none_or(|kind| kind == 0) && print.contains_key("gcode_state");
        if is_whole || print.contains_key("gcode_state") {
            self.view.state_at = Some(Instant::now());
        }
        self.view.official_program = official_program(&self.known, self.is_refused);
        self.view.blocked = blocked(&self.known);
        self.view.rolls = roll(&self.known).into_iter().collect();
        if is_whole {
            self.view.rolls_at = Some(Instant::now());
        }
        let sign = match self.view.state.phase {
            Phase::Preparing | Phase::Printing => Sign::Going,
            Phase::Paused => Sign::Paused,
            Phase::Finished => Sign::Finished,
            Phase::Failed => Sign::Failed(self.view.state.code.unwrap_or(-1)),
            _ => Sign::Only,
        };
        Some(News::Sign { file: Some(self.view.state.file.clone().unwrap_or_default()), sign })
    }

    fn aside(&self, work: impl FnOnce(&mut Files) -> News + Send + 'static, failed: impl FnOnce(Reason) -> News + Send + 'static) {
        let (sockets, ports, code, certificate, told) = (Arc::clone(&self.sockets), self.ports, self.code.clone(), self.certificate.clone(), self.done.0.clone());
        std::thread::spawn(move || {
            let news = match Files::open(&*sockets, ports, &certificate, &code) {
                Ok(mut files) => {
                    let news = work(&mut files);
                    files.close();
                    news
                }
                Err(reason) => failed(reason),
            };
            let _ = told.send(news);
        });
    }
}

fn listed(files: &mut Files) -> Result<FileList, Reason> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());
    let mut list = FileList { files: Vec::new(), is_complete: true, free: None };
    let mut folders = vec![FOLDERS[0].to_owned()];
    let mut at = 0;
    while let Some(folder) = folders.get(at).cloned() {
        at += 1;
        for entry in files.list(&folder, now)? {
            let inside = format!("{folder}{}/", entry.name);
            if entry.is_folder && at == 1 && FOLDERS.contains(&inside.as_str()) {
                folders.push(inside);
            } else if !entry.is_folder && ftps::is_print_file(&entry.name) {
                if list.files.len() == MOST_FILES {
                    list.is_complete = false;
                    return Ok(list);
                }
                list.files.push(ftps::stored(&folder, entry));
            }
        }
    }
    Ok(list)
}

impl Driver for Mini {
    fn identity(&self) -> Identity {
        Identity { device: self.serial.clone(), certificate: self.certificate.clone() }
    }

    fn patience(&self) -> Patience {
        Patience { first: Duration::from_secs(60), watch: Duration::from_secs(6) }
    }

    fn poll(&mut self, time: Duration) -> Result<Vec<News>, Reason> {
        let mut news: Vec<News> = Vec::new();
        for message in self.session.poll(time)? {
            news.extend(self.hear(&message));
        }
        news.extend(self.done.1.try_iter());
        if self.asked.elapsed() > STATE_EVERY {
            self.ask_state()?;
        }
        Ok(news)
    }

    fn view(&self) -> &View {
        &self.view
    }

    fn ask_state(&mut self) -> Result<(), Reason> {
        self.asked = Instant::now();
        let number = self.next_number();
        self.say(&json!({"pushing": {"sequence_id": number, "command": "pushall", "version": 1, "push_target": 1}}))
    }

    fn ask_rolls(&mut self) -> Result<(), Reason> {
        self.ask_state()
    }

    fn is_free(&self) -> bool {
        self.view.state.phase.is_quiet()
    }

    fn why_not(&self, load: &Load) -> Option<Reason> {
        match load.tools.len() {
            _ if load.kind != Kind::Package => Some(Reason::FileChanged),
            0 => Some(Reason::WrongMapping),
            1 if load.tools[0].tool != 0 => Some(Reason::WrongMapping),
            1 => plate(&load.plate).is_none().then_some(Reason::WrongPlate),
            _ => Some(Reason::TooManyColors),
        }
    }

    fn upload(&mut self, load: &Load) -> Result<Sending, Reason> {
        let (sockets, ports, code, certificate, name) = (Arc::clone(&self.sockets), self.ports, self.code.clone(), self.certificate.clone(), load.name.clone());
        Ok(Box::new(move |mut feed: Feed, progress: &Sender<Moved>, _| {
            let bytes = feed.bytes();
            let result = Files::open(&*sockets, ports, &certificate, &code).and_then(|mut files| {
                files.store(&name, &mut |part| feed.next(part), bytes)?;
                files.close();
                Ok(name)
            });
            let _ = progress.send(Moved::Done(result));
        }))
    }

    fn start(&mut self, load: &Load, name: &str, _: &[Pair]) -> Result<(), Reason> {
        let bed = plate(&load.plate).ok_or(Reason::WrongPlate)?;
        let number = self.next_number();
        self.say(&json!({"print": {
            "sequence_id": number, "command": "project_file", "param": "Metadata/plate_1.gcode",
            "url": format!("file:///sdcard/{name}"), "file": name, "subtask_name": name.trim_end_matches(".gcode.3mf"),
            "md5": load.gcode_md5, "project_id": "0", "profile_id": "0", "task_id": "0", "subtask_id": "0",
            "bed_type": bed, "timelapse": false, "bed_leveling": true, "auto_bed_leveling": 1,
            "flow_cali": false, "extrude_cali_flag": 0, "vibration_cali": true, "layer_inspect": false, "nozzle_offset_cali": 0,
            "use_ams": false, "ams_mapping": [-1], "ams_mapping2": [{"ams_id": 255, "slot_id": 0}],
        }}))
    }

    fn control(&mut self, control: Control) -> Result<(), Reason> {
        let command = match control {
            Control::Pause => "pause",
            Control::Resume => "resume",
            Control::Stop => "stop",
        };
        let number = self.next_number();
        self.say(&json!({"print": {"sequence_id": number, "command": command, "param": ""}}))
    }

    fn ask_files(&mut self) -> Result<(), Reason> {
        self.aside(|files| News::Files(listed(files)), |reason| News::Files(Err(reason)));
        Ok(())
    }

    fn ask_picture(&mut self, _: &Stored) -> Result<(), Reason> {
        Err(Reason::NotOffered)
    }

    fn delete(&mut self, file: &Stored) -> Result<(), Reason> {
        if !FOLDERS.contains(&file.folder.as_str()) || !ftps::is_safe(&file.name) || !ftps::is_print_file(&file.name) {
            return Err(Reason::NotListed);
        }
        let (own, other, path) = (file.clone(), file.clone(), format!("{}{}", file.folder, file.name));
        self.aside(move |files| News::Deleted { result: files.delete(&path), file: own }, move |reason| News::Deleted { file: other, result: Err(reason) });
        Ok(())
    }

    fn close(self: Box<Self>) {
        self.session.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known(value: &Value) -> Map<String, Value> {
        value.as_object().expect("an object").clone()
    }

    #[test]
    fn direct_printing_is_offered_only_when_the_printer_says_so() {
        for (value, wanted) in [
            (json!({}), Some(Reason::DeveloperModeUnknown)),
            (json!({"fun": "x"}), Some(Reason::DeveloperModeUnknown)),
            (json!({"fun": "3EC1AFFF9CFF"}), Some(Reason::DeveloperModeOff)),
            (json!({"fun": "3EC18FFF9CFF"}), None),
            (json!({"fun": 0}), None),
        ] {
            assert_eq!(official_program(&known(&value), false), wanted, "{value}");
        }
        assert_eq!(official_program(&known(&json!({"fun": 0})), true), Some(Reason::DeveloperModeOff));
    }

    #[test]
    fn partial_news_are_joined_and_never_grow_without_end() {
        let (mut all, mut count) = (Map::new(), 0);
        merge(&mut all, &known(&json!({"gcode_state": "RUNNING", "a": {"b": 1, "c": 2}})), &mut count);
        merge(&mut all, &known(&json!({"mc_percent": 5, "a": {"b": 3}})), &mut count);
        assert_eq!((&all["a"]["b"], &all["a"]["c"], state_of(&all).percent), (&json!(3), &json!(2), Some(5)));
        for number in 0..3 * MOST_FIELDS {
            merge(&mut all, &known(&json!({number.to_string(): 1})), &mut count);
        }
        assert!(all.len() <= MOST_FIELDS + 5);
    }

    #[test]
    fn a_problem_a_missing_card_or_a_roll_unit_stops_a_start() {
        let good = json!({"sdcard": true, "nozzle_diameter": "0.4", "print_error": 0, "hms": [{"code": 0x0003_0001}], "ams": {"ams": []}});
        assert_eq!(blocked(&known(&good)), None);
        for (key, value, wanted) in [
            ("print_error", json!(5), Reason::PrinterProblem(5)),
            ("hms", json!([{"code": 0x0002_0001}]), Reason::PrinterProblem(0x0002_0001)),
            ("sdcard", json!(false), Reason::NoCard),
            ("ams", json!({"ams": [{}]}), Reason::RollUnitUnproven),
            ("nozzle_diameter", json!("0.6"), Reason::WrongModel),
        ] {
            let mut other = known(&good);
            other.insert(key.to_owned(), value);
            assert_eq!(blocked(&other), Some(wanted));
        }
    }
}
