use std::collections::HashMap;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use slicer_model::PlateId;

use crate::knowledge::plain;
use crate::prices::amount;
use crate::tools::cost::plate_cost;
use crate::tools::round;
use crate::tools::settings::{color_text, material};
use crate::workspace::Workspace;

const FILE: &str = "prints.jsonl";
const MOST_SHOWN: usize = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrintState {
    Sending,
    NotSent,
    Printing,
    Finished,
    Failed,
    Stopped,
    EndedUnknownHow,
    Unclear,
    NotStarted,
    OpenedInOfficialProgram,
}

impl PrintState {
    pub fn is_over(self) -> bool {
        matches!(self, Self::Finished | Self::Failed | Self::Stopped | Self::EndedUnknownHow)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PrintedPiece {
    pub name: String,
    pub count: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PrintedFilament {
    pub material: String,
    pub hex: String,
    pub grams: f64,
    pub purge_grams: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Print {
    pub id: String,
    pub sent: u64,
    pub printer: String,
    pub file: Option<String>,
    pub plate: String,
    pub pieces: Vec<PrintedPiece>,
    pub filaments: Vec<PrintedFilament>,
    pub grams: f64,
    pub purge_grams: f64,
    pub cents: Option<u64>,
    pub sliced_seconds: u64,
    pub state: PrintState,
    #[serde(default)]
    pub ended: Option<u64>,
    #[serde(default)]
    pub percent: Option<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Change {
    id: String,
    state: PrintState,
    ended: Option<u64>,
    percent: Option<u8>,
}

#[derive(Clone, Debug)]
pub struct PrintLog {
    path: PathBuf,
}

#[derive(Clone, Debug, Default)]
pub struct Asked {
    pub query: String,
    pub since: Option<String>,
    pub until: Option<String>,
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs())
}

pub fn is_day(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 10 && bytes.iter().enumerate().all(|(place, byte)| if matches!(place, 4 | 7) { *byte == b'-' } else { byte.is_ascii_digit() })
}

impl PrintLog {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn standard() -> Option<Self> {
        let own = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|path| path.is_absolute());
        let base = own.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/share")))?;
        Some(Self::new(base.join("3dy").join(FILE)))
    }

    fn append(&self, line: &impl Serialize) -> io::Result<()> {
        let folder = self.path.parent().unwrap_or(Path::new("."));
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
        let is_cut = std::fs::read(&self.path).is_ok_and(|bytes| bytes.last().is_some_and(|last| *last != b'\n'));
        let mut file = std::fs::File::options().create(true).append(true).mode(0o600).open(&self.path)?;
        let start = if is_cut { "\n" } else { "" };
        file.write_all(format!("{start}{}\n", serde_json::to_string(line)?).as_bytes())?;
        file.sync_data()
    }

    pub fn add(&self, print: &Print) -> io::Result<()> {
        self.append(print)
    }

    pub fn change(&self, id: &str, state: PrintState, is_seen_ending: bool, percent: Option<u8>) -> io::Result<()> {
        let known = self.read()?.into_iter().find(|print| print.id == id);
        if known.is_none_or(|print| print.state == state || print.state.is_over()) {
            return Ok(());
        }
        let ended = (state.is_over() && is_seen_ending).then(now);
        let percent = percent.filter(|_| matches!(state, PrintState::Stopped | PrintState::Failed));
        self.append(&Change { id: id.to_owned(), state, ended, percent })
    }

    pub fn read(&self) -> io::Result<Vec<Print>> {
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut prints: Vec<Print> = Vec::new();
        let mut places: HashMap<String, usize> = HashMap::new();
        for line in String::from_utf8_lossy(&bytes).lines() {
            if let Ok(print) = serde_json::from_str::<Print>(line) {
                places.insert(print.id.clone(), prints.len());
                prints.push(print);
            } else if let Ok(change) = serde_json::from_str::<Change>(line)
                && let Some(print) = places.get(&change.id).and_then(|place| prints.get_mut(*place))
            {
                (print.state, print.ended, print.percent) = (change.state, change.ended, change.percent);
            }
        }
        Ok(prints)
    }
}

fn local(seconds: u64) -> String {
    slicer_guard::local_time(seconds).unwrap_or_else(|| format!("unix {seconds}"))
}

fn is_wanted(print: &Print, asked: &Asked) -> bool {
    let day: String = local(print.sent).chars().take(10).collect();
    if asked.since.as_ref().is_some_and(|since| day < *since) || asked.until.as_ref().is_some_and(|until| day > *until) {
        return false;
    }
    let pieces = print.pieces.iter().map(|piece| piece.name.as_str());
    let materials = print.filaments.iter().map(|used| used.material.as_str());
    let words = [print.printer.as_str(), print.plate.as_str(), print.file.as_deref().unwrap_or_default()];
    let own = plain(&words.into_iter().chain(pieces).chain(materials).collect::<Vec<_>>().join(" "));
    plain(&asked.query).split_whitespace().all(|word| own.contains(word))
}

fn shown(print: &Print) -> Value {
    let filaments: Vec<Value> = print.filaments.iter().map(|used| json!({"material": used.material, "hex": used.hex, "grams": round(used.grams), "purge_grams": round(used.purge_grams)})).collect();
    let mut told = json!({
        "sent": local(print.sent), "state": print.state, "printer": print.printer, "file": print.file, "plate": print.plate, "pieces": print.pieces,
        "grams": round(print.grams), "purge_grams": round(print.purge_grams), "filaments": filaments, "cost": print.cents.map(amount),
        "expected_minutes": print.sliced_seconds.div_ceil(60), "ended": print.ended.map(local), "stopped_at_percent": print.percent,
    });
    if let Some(fields) = told.as_object_mut() {
        fields.retain(|_, value| !value.is_null());
    }
    told
}

pub fn report(prints: &[Print], asked: &Asked) -> Value {
    let wanted: Vec<&Print> = prints.iter().filter(|print| is_wanted(print, asked)).collect();
    let mut totals = serde_json::Map::new();
    let mut states: Vec<PrintState> = Vec::new();
    wanted.iter().for_each(|print| if !states.contains(&print.state) { states.push(print.state) });
    for state in states {
        let own: Vec<&&Print> = wanted.iter().filter(|print| print.state == state).collect();
        let unpriced = own.iter().filter(|print| print.cents.is_none()).count();
        let mut total = json!({"prints": own.len(), "grams": round(own.iter().map(|print| print.grams).sum()), "cost": amount(own.iter().filter_map(|print| print.cents).sum())});
        if unpriced > 0 {
            total["prints_without_price"] = json!(unpriced);
        }
        if let Some(name) = json!(state).as_str() {
            totals.insert(name.to_owned(), total);
        }
    }
    let recent: Vec<Value> = wanted.iter().rev().take(MOST_SHOWN).map(|print| shown(print)).collect();
    let mut told = json!({
        "now": local(now()), "matching": wanted.len(), "totals_by_state": totals, "newest_first": recent,
        "limits": "grams, cost and minutes are what the slice expected, with the prices of that day; a stopped or failed print used less. opened_in_official_program: 3dy does not know if it was printed. Prints started outside 3dy are not here",
    });
    if wanted.len() > MOST_SHOWN {
        told["older_not_shown"] = json!(wanted.len() - MOST_SHOWN);
    }
    told
}

impl Workspace {
    pub fn note_print(&self, id: &str, tab: &str, plate: &PlateId, label: &str, printer: &str, state: PrintState) {
        let Some(log) = &self.prints else { return };
        let Some(open) = self.tabs.iter().find(|open| open.id == tab) else { return };
        let document = open.editor.document();
        let (Some(own), Some(result)) = (document.plates.iter().find(|known| known.id == *plate), self.fresh_slice(open, plate)) else { return };
        let cost = plate_cost(document, own, result, &self.prices);
        let mut pieces: Vec<PrintedPiece> = Vec::new();
        for placement in own.placements.iter().filter(|placement| placement.printable) {
            let name = document.objects.get(&placement.object).map_or("", |object| object.name.as_str());
            match pieces.iter_mut().find(|piece| piece.name == name) {
                Some(piece) => piece.count += 1,
                None => pieces.push(PrintedPiece { name: name.to_owned(), count: 1 }),
            }
        }
        let filaments = result.filaments.iter().filter(|used| used.grams > 0.0).filter_map(|used| {
            let slot = own.settings.palette.get(usize::from(used.slot.0))?;
            Some(PrintedFilament { material: material(document, slot), hex: color_text(slot.color), grams: used.grams, purge_grams: used.wasted_grams })
        });
        let print = Print {
            id: id.to_owned(),
            sent: now(),
            printer: printer.to_owned(),
            file: open.path.as_ref().map(|path| path.to_string_lossy().into_owned()),
            plate: label.to_owned(),
            pieces,
            filaments: filaments.collect(),
            grams: cost.grams,
            purge_grams: cost.purge_grams,
            cents: cost.unpriced.is_empty().then(|| cost.cents.round().max(0.0) as u64),
            sliced_seconds: cost.seconds,
            state,
            ended: None,
            percent: None,
        };
        if let Err(error) = log.add(&print) {
            eprintln!("the print was not noted: {error}");
        }
    }

    pub fn note_print_state(&self, id: &str, state: PrintState, is_seen_ending: bool, percent: Option<u8>) {
        if let Some(Err(error)) = self.prints.as_ref().map(|log| log.change(id, state, is_seen_ending, percent)) {
            eprintln!("the end of the print was not noted: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn print(id: &str, sent: u64, cents: Option<u64>) -> Print {
        Print {
            id: id.to_owned(),
            sent,
            printer: "A1 mini".to_owned(),
            file: Some("/files/Dog.3mf".to_owned()),
            plate: "1".to_owned(),
            pieces: vec![PrintedPiece { name: "Dog".to_owned(), count: 4 }],
            filaments: vec![PrintedFilament { material: "PLA".to_owned(), hex: "#FFFFFF".to_owned(), grams: 40.0, purge_grams: 2.0 }],
            grams: 40.0,
            purge_grams: 2.0,
            cents,
            sliced_seconds: 3601,
            state: PrintState::Sending,
            ended: None,
            percent: None,
        }
    }

    fn log(name: &str) -> PrintLog {
        let folder = std::env::temp_dir().join(format!("3dy-prints-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        PrintLog::new(folder.join(FILE))
    }

    #[test]
    fn a_print_keeps_its_numbers_and_gets_its_end() {
        let log = log("end");
        assert!(log.read().expect("no file yet").is_empty());
        log.add(&print("a", 1_798_000_000, Some(520))).expect("added");
        log.add(&print("b", 1_798_100_000, None)).expect("added");
        log.change("a", PrintState::Printing, false, Some(1)).expect("changed");
        log.change("a", PrintState::Stopped, true, Some(35)).expect("changed");
        log.change("a", PrintState::Finished, true, None).expect("an end is final");
        log.change("other", PrintState::Finished, true, None).expect("unknown prints are left out");
        log.change("b", PrintState::Finished, false, Some(100)).expect("changed");
        let known = log.read().expect("read");
        assert_eq!((known.len(), known[0].state, known[0].percent, known[0].ended.is_some()), (2, PrintState::Stopped, Some(35), true));
        assert_eq!((known[1].state, known[1].percent, known[1].ended), (PrintState::Finished, None, None));
        let told = report(&known, &Asked::default());
        assert_eq!(told["totals_by_state"]["finished"], json!({"prints": 1, "grams": 40.0, "cost": 0.0, "prints_without_price": 1}));
        assert_eq!((&told["newest_first"][1]["cost"], &told["newest_first"][1]["expected_minutes"]), (&json!(5.2), &json!(61)));
        std::fs::remove_dir_all(log.path.parent().expect("a folder")).expect("cleaned");
    }

    #[test]
    fn a_line_cut_by_a_power_loss_costs_only_that_line() {
        let log = log("cut");
        log.add(&print("a", 1, None)).expect("added");
        let mut text = std::fs::read(&log.path).expect("read");
        text.extend_from_slice(b"{\"id\":\"b\",\"se");
        std::fs::write(&log.path, text).expect("written");
        log.add(&print("c", 2, None)).expect("added");
        let known: Vec<String> = log.read().expect("read").into_iter().map(|print| print.id).collect();
        assert_eq!(known, ["a", "c"]);
        std::fs::remove_dir_all(log.path.parent().expect("a folder")).expect("cleaned");
    }

    #[test]
    fn words_and_days_narrow_the_list() {
        let prints = [print("a", 1_798_000_000, None), print("b", 1_799_000_000, None)];
        let matching = |query: &str, since: Option<&str>, until: Option<&str>| {
            let asked = Asked { query: query.to_owned(), since: since.map(str::to_owned), until: until.map(str::to_owned) };
            report(&prints, &asked)["matching"].as_u64()
        };
        assert_eq!((matching("dog pla", None, None), matching("cat", None, None)), (Some(2), Some(0)));
        assert_eq!((matching("", Some("2026-12-28"), None), matching("", None, Some("2026-12-28"))), (Some(1), Some(1)));
        assert!(is_day("2026-12-28") && !is_day("28/12/2026") && !is_day("yesterday"));
    }
}
