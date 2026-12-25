use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::container;
use crate::digest;

pub const KEEP_FREE: u64 = 7 << 30;
pub const KEEP_DISK_FREE: u64 = 40 << 30;

#[derive(Clone, Debug)]
pub struct Source {
    pub file: String,
    pub path: PathBuf,
    pub weight: u64,
}

#[derive(Clone, Debug)]
pub struct Job {
    pub file: String,
    pub arguments: Vec<String>,
    pub checks: Vec<String>,
    pub memory: u64,
    pub reserve: u64,
    pub seconds: u64,
}

pub struct Settings {
    pub budget: Duration,
    pub workers: usize,
    pub restart: bool,
    pub memory: u64,
    pub niceness: usize,
}

pub fn cache() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let base = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".cache"));
    base.join("slicer-novo/corpus")
}

fn tail(path: &Path) -> Option<Vec<container::CentralEntry>> {
    let mut file = File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    let mut size = length.min(1 << 18);
    loop {
        file.seek(SeekFrom::End(-(size as i64))).ok()?;
        let mut bytes = vec![0; (length - size) as usize];
        (&file).take(size).read_to_end(&mut bytes).ok()?;
        if let Some(entries) = container::central_directory(&bytes) {
            return Some(entries);
        }
        if size == length {
            return None;
        }
        size = length;
    }
}

pub fn catalog(list: &Path) -> Result<Vec<Source>, String> {
    let text = fs::read_to_string(list).map_err(|error| format!("list: {error}"))?;
    let paths: Vec<&str> = text.lines().filter_map(|line| line.split_once('\t').map_or(Some(line), |(_, path)| Some(path))).filter(|path| !path.is_empty()).collect();
    let store = cache().join("catalog.jsonl");
    let mut known: HashMap<String, (u64, u64, String, u64)> = HashMap::new();
    for line in fs::read_to_string(&store).unwrap_or_default().lines() {
        let Ok(value) = serde_json::from_str::<Value>(line) else { continue };
        if let (Some(path), Some(size), Some(modified), Some(file), Some(weight)) =
            (value["path"].as_str(), value["size"].as_u64(), value["modified"].as_u64(), value["file"].as_str(), value["weight"].as_u64())
        {
            known.insert(path.to_owned(), (size, modified, file.to_owned(), weight));
        }
    }
    let next = AtomicUsize::new(0);
    let found = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                while let Some(path) = paths.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let Ok(metadata) = fs::metadata(path) else { continue };
                    let modified = metadata.modified().ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok()).map_or(0, |time| time.as_secs());
                    let record = match known.get(*path) {
                        Some(record) if record.0 == metadata.len() && record.1 == modified => record.clone(),
                        _ => {
                            let Some(entries) = tail(Path::new(path)) else {
                                let file = digest::of(format!("unreadable {path}").as_bytes())[..16].to_owned();
                                found.lock().unwrap_or_else(PoisonError::into_inner).push((*path, (metadata.len(), modified, file, 0)));
                                continue;
                            };
                            let weight = entries.iter().map(|entry| entry.size).sum();
                            (metadata.len(), modified, container::identity(&entries), weight)
                        }
                    };
                    found.lock().unwrap_or_else(PoisonError::into_inner).push((*path, record));
                }
            });
        }
    });
    let mut found = found.into_inner().unwrap_or_else(PoisonError::into_inner);
    found.sort_by(|first, second| first.0.cmp(second.0));
    fs::create_dir_all(cache()).map_err(|error| error.to_string())?;
    let lines: String = found
        .iter()
        .map(|(path, record)| format!("{}\n", json!({"path": path, "size": record.0, "modified": record.1, "file": record.2, "weight": record.3})))
        .collect();
    fs::write(&store, lines).map_err(|error| error.to_string())?;
    let mut seen = BTreeSet::new();
    let mut sources: Vec<Source> = found
        .into_iter()
        .filter(|(_, record)| seen.insert(record.2.clone()))
        .map(|(path, record)| Source { file: record.2, path: PathBuf::from(path), weight: record.3 })
        .collect();
    sources.sort_by(|first, second| first.file.cmp(&second.file));
    Ok(sources)
}

pub fn available_memory() -> u64 {
    fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|text| text.lines().find_map(|line| line.strip_prefix("MemAvailable:")?.trim().trim_end_matches(" kB").parse::<u64>().ok()))
        .unwrap_or(0)
        * 1024
}

pub fn available_disk() -> u64 {
    let _ = fs::create_dir_all(cache());
    Command::new("df")
        .args(["--output=avail", "-B1"])
        .arg(cache())
        .output()
        .ok()
        .and_then(|output| String::from_utf8_lossy(&output.stdout).lines().last()?.trim().parse().ok())
        .unwrap_or(0)
}

fn spoiled(record: &Value) -> bool {
    record["kinds"].as_object().is_some_and(|kinds| kinds.keys().any(|kind| kind.contains("Io Os") || kind.contains("StorageFull")))
}

pub fn build() -> String {
    std::env::current_exe().and_then(fs::read).map_or_else(|_| "unknown".to_owned(), |bytes| digest::of(&bytes)[..12].to_owned())
}

pub fn results_path(build: &str) -> PathBuf {
    cache().join("runs").join(build).join("results.jsonl")
}

pub fn results(build: &str) -> Vec<Value> {
    fs::read_to_string(results_path(build)).unwrap_or_default().lines().filter_map(|line| serde_json::from_str(line).ok()).collect()
}

struct Memory {
    most: u64,
    reserved: Mutex<u64>,
    changed: Condvar,
}

impl Memory {
    fn take(&self, amount: u64, deadline: Instant) -> bool {
        let mut reserved = self.reserved.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if Instant::now() >= deadline {
                return false;
            }
            if (*reserved == 0 || *reserved + amount <= self.most) && available_memory() > KEEP_FREE + amount + *reserved / 2 && (*reserved == 0 || *reserved + amount < available_memory()) {
                *reserved += amount;
                return true;
            }
            reserved = self.changed.wait_timeout(reserved, Duration::from_millis(300)).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    fn give(&self, amount: u64) {
        *self.reserved.lock().unwrap_or_else(PoisonError::into_inner) -= amount;
        self.changed.notify_all();
    }
}

pub fn work_folder() -> PathBuf {
    cache().join("work")
}

fn death(errors: &str, status: Option<std::process::ExitStatus>, timed_out: bool) -> String {
    use std::os::unix::process::ExitStatusExt;
    if timed_out {
        return "hang".to_owned();
    }
    if errors.contains("memory allocation of") || errors.contains("capacity overflow") {
        return "memory".to_owned();
    }
    if errors.contains("overflowed its stack") {
        return "stack overflow".to_owned();
    }
    if let Some(at) = errors.find("panicked at ") {
        let place = errors[at + 12..].split(['\n', ' ']).next().unwrap_or("").trim_end_matches(':');
        let place = place.find("crates/").or_else(|| place.find("registry/src/")).map_or(place, |at| &place[at..]);
        return format!("panic {place}");
    }
    match status {
        Some(status) if status.signal() == Some(24) || status.signal() == Some(9) => "hang".to_owned(),
        Some(status) => status.signal().map_or_else(|| format!("exit {}", status.code().unwrap_or(-1)), |signal| format!("signal {signal}")),
        None => "no status".to_owned(),
    }
}

fn supervise(job: &Job, settings: &Settings, record: &mut impl FnMut(Value)) {
    let mut waiting = job.checks.clone();
    let mut application = String::new();
    while !waiting.is_empty() {
        let Ok(program) = std::env::current_exe() else { return };
        let folder = work_folder().join(format!("{}-{:x}", std::process::id(), digest_number(&format!("{}{}", job.file, waiting.join(",")))));
        let _ = fs::create_dir_all(&folder);
        let child = Command::new("prlimit")
            .arg(format!("--as={}", job.memory))
            .arg(format!("--cpu={}", job.seconds * 3))
            .arg("--core=0")
            .args(["nice", "-n", &settings.niceness.to_string()])
            .arg(program)
            .arg("worker")
            .arg(waiting.join(","))
            .args(&job.arguments)
            .env("MALLOC_ARENA_MAX", "2")
            .env("RUST_BACKTRACE", "0")
            .env("SLICER_CORPUS_FOLDER", &folder)
            .env("TMPDIR", &folder)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let Ok(mut child) = child else { return };
        let (sender, receiver) = mpsc::channel();
        let (Some(output), Some(mut errors)) = (child.stdout.take(), child.stderr.take()) else { return };
        let reader = std::thread::spawn(move || BufReader::new(output).lines().map_while(Result::ok).for_each(|line| drop(sender.send(line))));
        let trouble = std::thread::spawn(move || {
            let mut text = Vec::new();
            let _ = (&mut errors).take(1 << 16).read_to_end(&mut text);
            let _ = std::io::copy(&mut errors, &mut std::io::sink());
            String::from_utf8_lossy(&text).into_owned()
        });
        let mut current: Option<String> = None;
        let mut timed_out = false;
        let mut stage = String::new();
        let mut started = Instant::now();
        loop {
            match receiver.recv_timeout((started + Duration::from_secs(job.seconds)).saturating_duration_since(Instant::now())) {
                Ok(line) => {
                    let Ok(mut value) = serde_json::from_str::<Value>(&line) else { continue };
                    if let Some(name) = value["stage"].as_str() {
                        stage = format!(" in {name}");
                    } else if let Some(name) = value["application"].as_str() {
                        application = name.to_owned();
                    } else if let Some(name) = value["start"].as_str() {
                        current = Some(name.to_owned());
                        started = Instant::now();
                        stage.clear();
                    } else if let Some(name) = value["check"].as_str().map(str::to_owned) {
                        waiting.retain(|check| *check != name);
                        current = None;
                        value["file"] = json!(job.file);
                        value["application"] = json!(application);
                        value["time"] = json!(UNIX_EPOCH.elapsed().map_or(0, |time| time.as_secs()));
                        record(value);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    timed_out = true;
                    let _ = child.kill();
                    break;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        let status = child.wait().ok();
        let _ = reader.join();
        let errors = trouble.join().unwrap_or_default();
        let _ = fs::remove_dir_all(&folder);
        if waiting.is_empty() {
            break;
        }
        let failed = current.unwrap_or_else(|| waiting[0].clone());
        waiting.retain(|check| *check != failed);
        let kind = format!("{}{stage}", death(&errors, status, timed_out));
        record(json!({"check": failed, "outcome": "crash", "kinds": {kind: 1}, "file": job.file, "application": application, "seconds": started.elapsed().as_secs_f64()}));
    }
}

fn digest_number(text: &str) -> u64 {
    u64::from_str_radix(&digest::of(text.as_bytes())[..12], 16).unwrap_or(0)
}

pub struct Progress {
    pub finished: usize,
    pub failed: usize,
    pub left: usize,
}

pub fn run(jobs: Vec<Job>, settings: &Settings) -> Result<Progress, String> {
    let build = build();
    let path = results_path(&build);
    fs::create_dir_all(path.parent().unwrap_or(Path::new("."))).map_err(|error| error.to_string())?;
    if settings.restart {
        let _ = fs::remove_file(&path);
    }
    let done: BTreeSet<(String, String)> =
        results(&build).iter().filter(|record| !spoiled(record)).filter_map(|value| Some((value["file"].as_str()?.to_owned(), value["check"].as_str()?.to_owned()))).collect();
    let jobs: Vec<Job> = jobs
        .into_iter()
        .filter_map(|mut job| {
            job.checks.retain(|check| !done.contains(&(job.file.clone(), check.clone())));
            (!job.checks.is_empty()).then_some(job)
        })
        .collect();
    let output = Mutex::new(OpenOptions::new().create(true).append(true).open(&path).map_err(|error| error.to_string())?);
    for entry in fs::read_dir(work_folder()).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.split_once('-').is_some_and(|(owner, _)| !Path::new("/proc").join(owner).exists()) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    let deadline = Instant::now() + settings.budget;
    let memory = Memory { most: settings.memory, reserved: Mutex::new(0), changed: Condvar::new() };
    let full = AtomicBool::new(false);
    let (next, finished, failed) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0));
    std::thread::scope(|scope| {
        for _ in 0..settings.workers {
            scope.spawn(|| {
                while Instant::now() < deadline {
                    if available_disk() < KEEP_DISK_FREE {
                        full.store(true, Ordering::Relaxed);
                        break;
                    }
                    let Some(job) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) else { break };
                    if !memory.take(job.reserve, deadline) {
                        break;
                    }
                    supervise(job, settings, &mut |value| {
                        if !matches!(value["outcome"].as_str(), Some("ok" | "refused" | "skipped")) {
                            failed.fetch_add(1, Ordering::Relaxed);
                        }
                        let mut output = output.lock().unwrap_or_else(PoisonError::into_inner);
                        let _ = writeln!(output, "{value}");
                    });
                    memory.give(job.reserve);
                    finished.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
    });
    if full.into_inner() {
        return Err(format!("stopped: less than {} GB of disk are free; results are kept, run again later", KEEP_DISK_FREE >> 30));
    }
    let finished = finished.into_inner();
    Ok(Progress { finished, failed: failed.into_inner(), left: jobs.len() - finished })
}

pub fn family(application: &str) -> &'static str {
    let version = application.rsplit('-').next().unwrap_or("");
    let digits = |text: &str| text.split('.').next().is_some_and(|first| first.len() == 1);
    match application.split(['-', ' ']).next().unwrap_or("") {
        "BambuStudio" if version.split('.').count() == 4 && digits(version) => "Anycubic",
        "BambuStudio" => "Bambu",
        "OrcaSlicer" => "Orca",
        "Creality" | "Creality_Print" | "CrealityPrint" => "Creality",
        "" => "unknown",
        _ => "other",
    }
}

type Tally = (usize, BTreeMap<&'static str, usize>, Vec<String>);

pub fn summary(records: &[Value], examples: usize) -> String {
    use std::fmt::Write as _;
    let mut outcomes: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut kinds: BTreeMap<(String, String), Tally> = BTreeMap::new();
    for record in records {
        let field = |name: &str| record[name].as_str().unwrap_or("").to_owned();
        let check = field("check");
        *outcomes.entry((check.split(':').next().unwrap_or("").to_owned(), field("outcome"))).or_default() += 1;
        if matches!(field("outcome").as_str(), "ok" | "skipped") || field("outcome") == "refused" && check.starts_with("hostile/") {
            continue;
        }
        for kind in record["kinds"].as_object().into_iter().flat_map(|kinds| kinds.keys()) {
            let entry = kinds.entry((check.clone(), kind.clone())).or_default();
            entry.0 += 1;
            *entry.1.entry(family(&field("application"))).or_default() += 1;
            if entry.2.len() < examples {
                entry.2.push(field("file"));
            }
        }
    }
    let mut text = String::new();
    for ((check, outcome), count) in &outcomes {
        let _ = writeln!(text, "{check}\t{outcome}\t{count}");
    }
    let mut kinds: Vec<_> = kinds.into_iter().collect();
    kinds.sort_by_key(|(_, (count, _, _))| std::cmp::Reverse(*count));
    for ((check, kind), (count, families, files)) in kinds {
        let families: Vec<String> = families.iter().map(|(name, count)| format!("{name} {count}")).collect();
        let _ = writeln!(text, "{count}\t{check}\t{kind}\t[{}]\t{}", families.join(", "), files.join(" "));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendors_are_told_apart_by_version_padding() {
        assert_eq!(family("BambuStudio-2.0.0.6"), "Anycubic");
        assert_eq!(family("BambuStudio-02.08.02.61"), "Bambu");
        assert_eq!(family(""), "unknown");
    }

    #[test]
    fn deaths_are_named() {
        assert_eq!(death("thread 'main' panicked at /home/x/crates/threemf/src/a.rs:3:4:\nboom", None, false), "panic crates/threemf/src/a.rs:3:4");
        assert_eq!(death("memory allocation of 99 bytes failed", None, false), "memory");
        assert_eq!(death("", None, true), "hang");
    }

    #[test]
    fn summary_counts_kinds_once_per_file() {
        let records = vec![
            json!({"check": "round-trip", "outcome": "failed", "kinds": {"geometry": 7}, "file": "a", "application": "BambuStudio-2.0.0.6"}),
            json!({"check": "round-trip", "outcome": "ok", "kinds": {}, "file": "b", "application": ""}),
        ];
        let text = summary(&records, 1);
        assert!(text.contains("1\tround-trip\tgeometry\t[Anycubic 1]\ta"), "{text}");
    }
}
