use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use slicer_editor::Revision;
use slicer_model::Document;
use slicer_project::Carried;
use slicer_threemf::Source;

use crate::project::Stamp;
use crate::workspace::Tab;

const QUIET: Duration = Duration::from_millis(900);
const LONGEST_WAIT: Duration = Duration::from_secs(4);
const LEAST_PAUSE: Duration = Duration::from_secs(2);
const COST_FACTOR: u32 = 15;
const AFTER_FAILURE: Duration = Duration::from_secs(60);
const LEAST_FREE: u64 = 1 << 30;
const LONGEST_KEPT: Duration = Duration::from_secs(30 * 24 * 3600);
const MOST_KEPT: usize = 20;

#[derive(Clone, Debug, PartialEq)]
pub struct Recoverable {
    pub id: String,
    pub path: Option<PathBuf>,
    pub at: SystemTime,
    pub(crate) snapshot: PathBuf,
    pub(crate) is_own: bool,
    pub(crate) stamp: Option<Stamp>,
    offered: Option<SystemTime>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unprotected {
    DiskFull,
    NotWritten,
}

#[derive(Debug)]
struct Watched {
    entry: String,
    written: Option<Revision>,
    seen: Revision,
    changed: Instant,
    waiting_since: Option<Instant>,
    not_before: Instant,
    is_writing: bool,
    number: u64,
    failed: Option<Unprotected>,
}

#[derive(Debug)]
pub struct Recovery {
    folder: PathBuf,
    alive: Arc<Mutex<BTreeSet<String>>>,
    watched: BTreeMap<String, Watched>,
    pub(crate) found: Vec<Recoverable>,
    removing: Vec<JoinHandle<()>>,
}

pub(crate) struct Job {
    pub tab: String,
    folder: PathBuf,
    entry: String,
    number: u64,
    alive: Arc<Mutex<BTreeSet<String>>>,
    document: Document,
    source: Option<Arc<Source>>,
    carried: Arc<Carried>,
    path: Option<PathBuf>,
    is_own: bool,
    stamp: Option<Stamp>,
}

fn lock(alive: &Mutex<BTreeSet<String>>) -> MutexGuard<'_, BTreeSet<String>> {
    alive.lock().unwrap_or_else(PoisonError::into_inner)
}

fn free_space(folder: &Path) -> io::Result<u64> {
    let known = rustix::fs::statvfs(folder)?;
    Ok(known.f_bavail.saturating_mul(known.f_frsize))
}

fn belongs(name: &str, entry: &str) -> bool {
    name.strip_prefix(entry).is_some_and(|rest| rest.starts_with('.'))
}

fn remove_files(folder: &Path, entry: &str, kept: &[&str]) {
    let files = fs::read_dir(folder).into_iter().flatten().flatten();
    for file in files.filter(|file| {
        let name = file.file_name().to_string_lossy().into_owned();
        belongs(&name, entry) && !kept.contains(&name.as_str())
    }) {
        let _ = fs::remove_file(file.path());
    }
}

fn remove_entry(folder: &Path, entry: &str) {
    let _ = fs::remove_file(folder.join(format!("{entry}.json")));
    remove_files(folder, entry, &[]);
}

fn write_index(folder: &Path, entry: &str, value: &Value, is_alive: impl FnOnce(&dyn Fn() -> io::Result<()>) -> io::Result<bool>) -> io::Result<bool> {
    let partial = folder.join(format!("{entry}.partial"));
    let mut file = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&partial)?;
    file.write_all(value.to_string().as_bytes())?;
    file.sync_all()?;
    let is_kept = is_alive(&|| fs::rename(&partial, folder.join(format!("{entry}.json"))))?;
    if is_kept {
        File::open(folder)?.sync_all()?;
    }
    Ok(is_kept)
}

fn read_index(folder: &Path, file: &Path) -> Option<Recoverable> {
    let value: Value = serde_json::from_slice(&fs::read(file).ok()?).ok()?;
    let id = file.file_stem()?.to_str()?.to_owned();
    let name = value["snapshot"].as_str().filter(|name| belongs(name, &id) && !name.contains('/'))?;
    let snapshot = folder.join(name);
    snapshot.is_file().then(|| Recoverable {
        path: value["path"].as_str().map(PathBuf::from),
        at: UNIX_EPOCH + Duration::from_secs(value["at"].as_u64().unwrap_or(0)),
        is_own: value["is_own"].as_bool().unwrap_or(false),
        stamp: serde_json::from_value(value["stamp"].clone()).ok(),
        offered: value["offered"].as_u64().map(|at| UNIX_EPOCH + Duration::from_secs(at)),
        snapshot,
        id,
    })
}

fn mark_offered(folder: &Path, id: &str, now: SystemTime) -> Option<()> {
    let mut value: Value = serde_json::from_slice(&fs::read(folder.join(format!("{id}.json"))).ok()?).ok()?;
    value["offered"] = json!(now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs());
    write_index(folder, id, &value, |rename| rename().map(|()| true)).ok().map(|_| ())
}

impl Recoverable {
    pub fn copy(&self) -> &Path {
        &self.snapshot
    }

    pub fn is_new(&self) -> bool {
        self.offered.is_none()
    }
}

impl Job {
    pub fn run(&self) -> io::Result<()> {
        if free_space(&self.folder)? < LEAST_FREE {
            return Err(io::ErrorKind::StorageFull.into());
        }
        let name = format!("{}.{}.3mf", self.entry, self.number);
        let project = |compatibility: &_| slicer_project::write(&self.document, compatibility, &self.carried);
        slicer_threemf::save_copy(&self.document, self.source.as_deref(), &project, &self.folder.join(&name)).map_err(io::Error::other)?;
        let at = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        let path = self.path.as_ref().map(|path| path.to_string_lossy());
        let index = json!({"snapshot": name, "path": path, "is_own": self.is_own, "at": at, "stamp": self.stamp});
        let is_kept = write_index(&self.folder, &self.entry, &index, |rename| {
            let alive = lock(&self.alive);
            if alive.contains(&self.entry) { rename().map(|()| true) } else { Ok(false) }
        })?;
        if !is_kept {
            remove_files(&self.folder, &self.entry, &[]);
            return Ok(());
        }
        remove_files(&self.folder, &self.entry, &[&name, &format!("{}.json", self.entry)]);
        Ok(())
    }
}

impl Recovery {
    pub fn open(folder: PathBuf) -> io::Result<Self> {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(&folder)?;
        let now = SystemTime::now();
        let files: Vec<PathBuf> = fs::read_dir(&folder)?.flatten().map(|file| file.path()).collect();
        let indexes = files.iter().filter(|file| file.extension().is_some_and(|end| end == "json"));
        let mut found: Vec<Recoverable> = indexes.filter_map(|file| read_index(&folder, file)).collect();
        found.sort_by_key(|entry| std::cmp::Reverse(entry.at));
        let is_recent = |time: SystemTime| now.duration_since(time).map_or(true, |age| age < LONGEST_KEPT);
        let mut kept = 0;
        found.retain(|entry| {
            let stays = entry.offered.is_none_or(|offered| kept < MOST_KEPT && (is_recent(offered) || is_recent(entry.at)));
            kept += usize::from(stays && entry.offered.is_some());
            stays
        });
        for file in &files {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            let is_kept = found.iter().any(|entry| *file == entry.snapshot || *name == format!("{}.json", entry.id));
            if !is_kept && file.is_file() {
                let _ = fs::remove_file(file);
            }
        }
        Ok(Self { folder, alive: Arc::default(), watched: BTreeMap::new(), found, removing: Vec::new() })
    }

    fn watch(&mut self, tab: &Tab, now: Instant) -> &mut Watched {
        let revision = tab.editor.revision();
        self.watched.entry(tab.id.clone()).or_insert_with(|| {
            let started = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
            Watched {
                entry: format!("{started}-{}-{}", std::process::id(), tab.id),
                written: None,
                seen: revision,
                changed: now,
                waiting_since: Some(now),
                not_before: now,
                is_writing: false,
                number: 0,
                failed: None,
            }
        })
    }

    pub(crate) fn due(&mut self, tabs: &[Tab], now: Instant, is_urgent: bool) -> (Vec<Job>, Option<Instant>) {
        let (mut jobs, mut next) = (Vec::new(), None::<Instant>);
        for tab in tabs {
            let only_opened = tab.is_only_opened();
            if !tab.is_unsaved() || only_opened {
                self.forget(&tab.id);
                continue;
            }
            let revision = tab.editor.revision();
            let watched = self.watch(tab, now);
            if watched.seen != revision {
                (watched.seen, watched.changed) = (revision, now);
                watched.waiting_since.get_or_insert(now);
            }
            if watched.is_writing && !is_urgent || watched.written == Some(revision) {
                continue;
            }
            let since = *watched.waiting_since.get_or_insert(now);
            let at = (watched.changed + QUIET).min(since + LONGEST_WAIT).max(watched.not_before);
            if at > now && !is_urgent {
                next = Some(next.map_or(at, |next| next.min(at)));
                continue;
            }
            watched.is_writing = true;
            watched.waiting_since = None;
            watched.number += 1;
            let (entry, number) = (watched.entry.clone(), watched.number);
            lock(&self.alive).insert(entry.clone());
            jobs.push(Job {
                tab: tab.id.clone(),
                folder: self.folder.clone(),
                entry,
                number,
                alive: self.alive.clone(),
                document: tab.editor.document().clone(),
                source: tab.files().0,
                carried: tab.files().1,
                path: tab.path.clone(),
                is_own: tab.is_own_file,
                stamp: tab.known_stamp(),
            });
            if let Some(watched) = self.watched.get_mut(&tab.id) {
                watched.written = Some(revision);
            }
        }
        (jobs, next)
    }

    pub(crate) fn finished(&mut self, tab: &str, took: Duration, result: &io::Result<()>, now: Instant) {
        let Some(watched) = self.watched.get_mut(tab) else { return };
        watched.is_writing = false;
        watched.not_before = now + (took * COST_FACTOR).max(LEAST_PAUSE);
        watched.failed = result.as_ref().err().map(|error| match error.kind() {
            io::ErrorKind::StorageFull => Unprotected::DiskFull,
            _ => Unprotected::NotWritten,
        });
        if let Err(error) = result {
            eprintln!("recovery copy not written: {error}");
            watched.written = None;
            watched.not_before = now + AFTER_FAILURE;
        }
    }

    pub(crate) fn snapshot_of(&self, tab: &str) -> Option<PathBuf> {
        let entry = &self.watched.get(tab)?.entry;
        read_index(&self.folder, &self.folder.join(format!("{entry}.json"))).map(|found| found.snapshot)
    }

    pub(crate) fn unprotected(&self, tab: &str) -> Option<Unprotected> {
        self.watched.get(tab)?.failed
    }

    pub(crate) fn adopt(&mut self, tab: &Tab, id: &str, now: Instant) {
        let own = self.watch(tab, now);
        own.entry = id.to_owned();
        own.number = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
        own.written = Some(tab.editor.revision());
        lock(&self.alive).insert(id.to_owned());
        self.found.retain(|entry| entry.id != id);
    }

    pub(crate) fn forget(&mut self, tab: &str) {
        let Some(watched) = self.watched.remove(tab) else { return };
        lock(&self.alive).remove(&watched.entry);
        let folder = self.folder.clone();
        self.removing.retain(|work| !work.is_finished());
        self.removing.push(std::thread::spawn(move || remove_entry(&folder, &watched.entry)));
    }

    fn remove(&self, entry: &str) {
        lock(&self.alive).remove(entry);
        remove_entry(&self.folder, entry);
    }

    pub(crate) fn put_off(&mut self, id: &str) {
        let now = SystemTime::now();
        if let Some(entry) = self.found.iter_mut().find(|entry| entry.id == id && entry.offered.is_none()) {
            mark_offered(&self.folder, id, now);
            entry.offered = Some(now);
        }
    }

    pub(crate) fn discard(&mut self, id: &str) {
        if self.found.iter().any(|entry| entry.id == id) {
            self.remove(id);
            self.found.retain(|entry| entry.id != id);
        }
    }

    pub(crate) fn end(&mut self) {
        let tabs: Vec<String> = self.watched.keys().cloned().collect();
        tabs.iter().for_each(|tab| self.forget(tab));
        self.removing.drain(..).for_each(|work| {
            let _ = work.join();
        });
    }
}
