mod facts;
mod file;
mod rows;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde_json::{Map, Value};
use slicer_engine::{Cache, Cancel, Family, Finding, Job, Limits, Locks, OfficialEngines, Original, Pictures, QuietDesk, Request, Slicer};
use slicer_model::MachineId;
use slicer_package::Package;
use slicer_profiles::{Catalog, Target, use_file_commands, use_normal_commands, without_effect, WithoutEffect};

use facts::Facts;
use file::{Edit, File, PROJECT, is_foreign, native_project, own};
use rows::{Change, rows};

pub type Failure = Box<dyn std::error::Error>;

const CALM: Edit = Edit::Setting("slow_down_for_layer_cooling", "0");
const SPEAKS_FOR_THE_FILE: [&str; 5] = ["different_settings_to_system", "from", "name", "version", "filename_format"];
const LEAST: f64 = 0.02;

struct Outcome {
    facts: Facts,
    findings: Vec<Finding>,
}

struct Bench<'a> {
    family: Family,
    target: &'a Target,
    slicer: Slicer,
    folder: PathBuf,
    projects: HashMap<usize, Map<String, Value>>,
    known: HashMap<String, Rc<Outcome>>,
    reset: BTreeMap<String, String>,
}

fn flat(value: &Value) -> Option<Vec<String>> {
    match value {
        Value::String(text) => Some(vec![text.clone()]),
        Value::Array(values) => values.iter().map(|value| value.as_str().map(str::to_owned)).collect(),
        _ => None,
    }
}

fn split(text: &str) -> Vec<String> {
    let parts: Vec<&str> = if text.contains(';') { text.split(';').collect() } else { text.split(',').collect() };
    parts.into_iter().map(|part| part.trim().trim_matches('"').to_owned()).collect()
}

fn is_same(wanted: &[String], found: &str) -> bool {
    let number = |text: &str| text.trim().trim_end_matches('%').parse::<f64>().ok();
    let is_equal = |first: &str, second: &str| {
        first.trim() == second.trim() || number(first).zip(number(second)).is_some_and(|(first, second)| (first - second).abs() < 1e-4)
    };
    let joined = wanted.join(",");
    if is_equal(&joined, found) || is_equal(&wanted.join(";"), found) {
        return true;
    }
    let (wanted, found) = (split(&joined), split(found));
    let longest = wanted.len().max(found.len());
    let at = |values: &[String], index: usize| values.get(index).or(values.last()).cloned().unwrap_or_default();
    (0..longest).all(|index| is_equal(&at(&wanted, index), &at(&found, index)))
}

impl Bench<'_> {
    fn project(&mut self, catalog: &Catalog, colors: usize) -> Result<Map<String, Value>, Failure> {
        if let Some(known) = self.projects.get(&colors) {
            return Ok(known.clone());
        }
        let made = native_project(catalog, self.target, colors, &self.folder)?;
        self.projects.insert(colors, made.clone());
        Ok(made)
    }

    fn slice(&mut self, catalog: &Catalog, file: &File) -> Result<Rc<Outcome>, Failure> {
        let project = self.project(catalog, file.colors)?;
        let path = self.folder.join("asked.3mf");
        file.write(Some(&project), &path)?;
        let opened = slicer_mcp::open_project(&path).map_err(|error| format!("{error:?}"))?;
        let document = opened.editor.document();
        let request = Request { document, original: Original::of(opened.source.as_ref()), plate: &document.plates[0].id, target: self.target };
        let sent = self.folder.join("sent");
        std::fs::create_dir_all(&sent)?;
        let mut job = Job::new(request)?;
        if file.is_approved {
            use_file_commands(&job.own_commands);
            job = Job::new(request)?;
        }
        let commands = job.own_commands.clone();
        let sent = job.write(request.original, &sent)?;
        let others = Locks { shared: self.folder.join("lock"), ..Locks::of_this_computer() };
        while !others.are_free() {
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        let slice = self.slicer.slice(request, &Pictures::default(), &Cancel::default(), &mut |_| ());
        use_normal_commands(&commands);
        let slice = slice?;
        slice.check_before_printing()?;
        let key = std::fs::canonicalize(&slice.gcode)?.display().to_string();
        if let Some(known) = self.known.get(&key) {
            return Ok(known.clone());
        }
        let facts = Facts::read(&std::fs::read_to_string(&slice.gcode)?)?;
        let sent: Map<String, Value> = serde_json::from_slice(&Package::read(&sent)?.bytes(PROJECT)?)?;
        for (key, value) in &sent {
            let Some(wanted) = flat(value) else { continue };
            if key.ends_with("_gcode") || SPEAKS_FOR_THE_FILE.contains(&key.as_str()) || wanted.iter().all(|value| value == "nil") {
                continue;
            }
            match facts.sliced.setting(key) {
                Some(found) if !is_same(&wanted, found) => {
                    self.reset.entry(key.clone()).or_insert_with(|| format!("sent {}, used {}", short(&wanted.join(",")), short(found)));
                }
                Some(_) => {}
                None => drop(self.reset.entry(key.clone()).or_insert_with(|| "not in the G-code".into())),
            }
        }
        let result = Rc::new(Outcome { facts, findings: slice.report.findings.clone() });
        self.known.insert(key, result.clone());
        Ok(result)
    }
}

fn short(text: &str) -> String {
    let text = text.replace('\n', " ");
    if text.chars().count() > 60 { text.chars().take(57).chain("...".chars()).collect() } else { text }
}

fn holds(change: Change, before: f64, after: f64) -> bool {
    match change {
        Change::Appears => before == 0.0 && after > 0.0,
        Change::Disappears => before > 0.0 && after == 0.0,
        Change::Grows => after > before + before.abs().max(1e-3) * LEAST,
        Change::Shrinks => after < before - before.abs().max(1e-3) * LEAST,
        Change::Becomes(value) => (after - value).abs() < 0.006 * value.max(1.0) && (before - value).abs() >= 0.006 * value.max(1.0),
        Change::OnlyListed => true,
        Change::Stays => before != 0.0 && (after - before).abs() <= before.abs() * 0.005,
        Change::StaysAway => before == 0.0 && after == 0.0,
    }
}

fn main() -> Result<(), Failure> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let (machine, folder, only) = match &arguments[..] {
        [machine, folder] => (machine, folder, None),
        [machine, folder, only] => (machine, folder, Some(only)),
        _ => return Err("usage: reaches MACHINE FOLDER [PART_OF_NAME]".into()),
    };
    let catalog = slicer_mcp::printer_catalog().map_err(|error| error.to_string())?;
    let target = catalog.target(&MachineId(machine.clone())).ok_or("unknown machine")?;
    let family = Family::of(target.printer.model()).ok_or("no engine")?;
    let folder = Path::new(folder).to_path_buf();
    std::fs::create_dir_all(&folder)?;
    let slicer = Slicer {
        engine: Box::new(OfficialEngines::installed()),
        locks: Locks { shared: folder.join("lock"), others: Vec::new() },
        cache: Cache { folder: folder.join("cache"), limit: 1 << 30 },
        journal: None,
        limits: Limits::default(),
        quiet: QuietDesk::at_any_moment(None),
    };
    let mut bench = Bench { family, target, slicer, folder, projects: HashMap::new(), known: HashMap::new(), reset: BTreeMap::new() };
    let mut failed = 0;
    for row in rows().into_iter().filter(|row| only.is_none_or(|only| row.name.contains(only.as_str()))) {
        if row.scene.colors > target.machine.places.len() {
            println!("{:<16} {}", "one color only", row.name);
            continue;
        }
        let mut before = row.scene.edited(&[CALM], bench.family);
        before = before.edited(&row.before, bench.family);
        let after = before.edited(&row.after, bench.family);
        let pair = bench.slice(catalog, &before).and_then(|before| Ok((before, bench.slice(catalog, &after)?)));
        let (plain, asked) = match pair {
            Ok(pair) => pair,
            Err(error) => {
                failed += 1;
                println!("STOPPED  {}: {error}", row.name);
                continue;
            }
        };
        let (from, to) = ((row.measure)(&plain.facts), (row.measure)(&asked.facts));
        let mut unlisted = Vec::new();
        let mut is_foreign_here = false;
        for edit in &row.after {
            let Edit::Setting(key, value) = edit else { continue };
            is_foreign_here |= is_foreign(key, bench.family) || is_foreign(value, bench.family);
            let (key, value) = (own(key, bench.family), own(value, bench.family));
            match asked.facts.sliced.setting(key) {
                Some(found) if is_same(&[value.to_owned()], found) => {}
                found => unlisted.push(format!("{key}={value} became {found:?}")),
            }
        }
        let is_reached = holds(row.change, from, to) && unlisted.is_empty() && !is_foreign_here;
        let is_told = asked.findings.iter().any(|finding| matches!(finding, Finding::SettingIgnored { .. } | Finding::SettingUnused { .. }));
        let keys = row.after.iter().filter_map(|edit| if let Edit::Setting(key, _) = edit { Some(own(key, bench.family)) } else { None });
        let off = keys.filter_map(|key| without_effect(&target.machine.id, key)).next();
        let word = match (is_reached, is_told, off) {
            (_, false, Some(WithoutEffect::PrinterPurges)) => "no effect, off",
            (true, _, Some(_)) => "WORKS BUT IS OFF",
            (true, true, None) => "OK BUT REFUSED",
            (true, false, None) => "ok",
            (false, true, _) => "no effect, told",
            (false, false, _) => "NO EFFECT",
        };
        failed += usize::from(word != "ok" && !word.starts_with("no effect"));
        println!("{word:<16} {:<40} {:?}: {from:.3} -> {to:.3} {}", row.name, row.change, unlisted.join("; "));
    }
    println!("\nsettings that came back different:");
    for (key, what) in &bench.reset {
        println!("  {key}: {what}");
    }
    println!("\n{failed} rows failed");
    if failed > 0 { Err("something a file asks for does not reach the G-code".into()) } else { Ok(()) }
}
