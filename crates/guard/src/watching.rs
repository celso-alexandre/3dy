use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::files::Chosen;
use crate::helper::{self, Errand};
use crate::kernel;
use crate::wire::Link;

pub const MOST_WATCHED: usize = 64;
const STEP: Duration = Duration::from_millis(500);
const RESTS: Duration = Duration::from_millis(1500);
const ZIP_TAIL: u64 = 66_000;
const STL_HEAD: u64 = 84;
const STL_TRIANGLE: u64 = 50;
const TEXT_TAIL: u64 = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Stamp {
    device: u64,
    file: u64,
    size: u64,
    seconds: i64,
    nanoseconds: i64,
}

impl Stamp {
    pub fn of(path: &Path) -> Option<Self> {
        Self::from_details(&std::fs::metadata(path).ok()?)
    }

    pub(crate) fn of_file(file: BorrowedFd) -> Option<Self> {
        Self::from_details(&File::from(file.try_clone_to_owned().ok()?).metadata().ok()?)
    }

    fn from_details(found: &std::fs::Metadata) -> Option<Self> {
        let is_plain = found.is_file();
        is_plain.then(|| Self { device: found.dev(), file: found.ino(), size: found.size(), seconds: found.mtime(), nanoseconds: found.mtime_nsec() })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Watched {
    pub path: PathBuf,
    pub stamp: Option<Stamp>,
}

impl Watched {
    pub fn is_current(&self) -> bool {
        self.stamp.is_some() && Stamp::of(&self.path) == self.stamp
    }
}

#[derive(Debug, Default)]
pub(crate) struct Known {
    opened: HashSet<PathBuf>,
    written: HashMap<PathBuf, Stamp>,
}

pub(crate) type Shared = Arc<Mutex<Known>>;

fn real(path: &Path) -> Option<PathBuf> {
    Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?))
}

pub(crate) fn note_opened(known: &Shared, path: &Path) {
    if let Some(path) = real(path) {
        known.lock().unwrap_or_else(PoisonError::into_inner).opened.insert(path);
    }
}

pub(crate) fn note_written(known: &Shared, path: &Path, stamp: Option<Stamp>) {
    let Some((path, stamp)) = real(path).zip(stamp) else { return };
    let mut known = known.lock().unwrap_or_else(PoisonError::into_inner);
    known.opened.insert(path.clone());
    known.written.insert(path, stamp);
}

fn ends_well(file: &mut File, kind: &str, size: u64) -> io::Result<bool> {
    let mut tail = |most: u64| -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        file.seek(SeekFrom::Start(size.saturating_sub(most)))?;
        file.by_ref().take(most).read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    Ok(match kind {
        "3mf" => {
            let bytes = tail(ZIP_TAIL)?;
            let ends = |at: usize| bytes.get(at + 20..at + 22).is_some_and(|length| at + 22 + usize::from(u16::from_le_bytes([length[0], length[1]])) == bytes.len());
            bytes.windows(4).enumerate().any(|(at, word)| word == b"PK\x05\x06" && ends(at))
        }
        "stl" if size >= STL_HEAD => {
            let end = tail(TEXT_TAIL)?;
            let mut head = [0; STL_HEAD as usize];
            file.seek(SeekFrom::Start(0))?;
            file.read_exact(&mut head)?;
            let count = u32::from_le_bytes([head[80], head[81], head[82], head[83]]);
            size == STL_HEAD + STL_TRIANGLE * u64::from(count) || head.starts_with(b"solid") && end.windows(8).any(|word| word == b"endsolid")
        }
        "png" => tail(8)?.starts_with(b"IEND"),
        _ => size > 0,
    })
}

struct Looked {
    told: Option<Stamp>,
    seen: Option<(Stamp, Instant)>,
}

#[derive(Default)]
struct Watcher {
    places: HashMap<PathBuf, Looked>,
}

impl Watcher {
    fn follow(&mut self, watched: Vec<Watched>) {
        let places = watched.into_iter().take(MOST_WATCHED).map(|Watched { path, stamp }| {
            let seen = self.places.remove(&path).and_then(|known| known.seen);
            (path, Looked { told: stamp, seen })
        });
        self.places = places.collect();
    }

    fn look(&mut self, now: Instant, chosen: &Chosen, known: &Shared) -> Vec<Watched> {
        let mut changed = Vec::new();
        for (path, looked) in &mut self.places {
            let Some(stamp) = Stamp::of(path) else {
                looked.seen = None;
                continue;
            };
            let Some(own) = real(path) else { continue };
            let is_ours = {
                let known = known.lock().unwrap_or_else(PoisonError::into_inner);
                !known.opened.contains(&own) || known.written.get(&own) == Some(&stamp)
            };
            if looked.told == Some(stamp) || is_ours {
                looked.seen = None;
                continue;
            }
            let since = looked.seen.filter(|(seen, _)| *seen == stamp).map(|(_, since)| since);
            let Some(since) = since else {
                looked.seen = Some((stamp, now));
                continue;
            };
            if now.duration_since(since) >= RESTS && is_whole(chosen, path, stamp) {
                (looked.told, looked.seen) = (Some(stamp), None);
                changed.push(Watched { path: path.clone(), stamp: Some(stamp) });
            }
        }
        changed
    }
}

fn is_whole(chosen: &Chosen, path: &Path, stamp: Stamp) -> bool {
    let Ok(file) = chosen.open(path) else { return false };
    if Stamp::of_file(file.as_fd()) != Some(stamp) || kernel::is_being_written(file.as_fd()) {
        return false;
    }
    let kind = path.extension().map(|kind| kind.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    ends_well(&mut File::from(file), &kind, stamp.size).unwrap_or(false) && Stamp::of(path) == Some(stamp)
}

pub(crate) fn serve(link: &Link, chosen: &dyn Fn() -> Chosen, known: &Shared) -> io::Result<()> {
    let mut watcher = Watcher::default();
    loop {
        let step = if watcher.places.is_empty() { Duration::from_secs(3600) } else { STEP };
        if link.is_ready(step)? {
            let Some((watched, _)) = link.receive::<Vec<Watched>>()? else { return Ok(()) };
            watcher.follow(watched);
        }
        for changed in watcher.look(Instant::now(), &chosen(), known) {
            link.send(&changed, &[])?;
        }
    }
}

#[derive(Debug)]
pub struct Watching(Link);

impl Watching {
    pub fn start() -> io::Result<Self> {
        let helper = helper::helper().ok_or(io::ErrorKind::NotConnected)?;
        helper.ask(&Errand::Watch, None).map(Self)
    }

    pub fn follow(&self, files: &[Watched]) -> io::Result<()> {
        self.0.send(&files, &[])
    }

    pub fn next(&self) -> Option<Watched> {
        self.0.receive().ok().flatten().map(|(changed, _)| changed)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    struct Place {
        folder: PathBuf,
        chosen: Chosen,
        known: Shared,
        watcher: Watcher,
        now: Instant,
    }

    impl Place {
        fn new(name: &str) -> Self {
            let folder = std::env::temp_dir().canonicalize().expect("real").join(format!("guard-watch-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            std::fs::create_dir_all(&folder).expect("made");
            let mut chosen = Chosen::default();
            chosen.add(&folder.join("a.3mf"));
            Self { folder, chosen, known: Shared::default(), watcher: Watcher::default(), now: Instant::now() }
        }

        fn follow(&mut self, name: &str) -> PathBuf {
            let path = self.folder.join(name);
            note_opened(&self.known, &path);
            self.watcher.follow(vec![Watched { path: path.clone(), stamp: Stamp::of(&path) }]);
            path
        }

        fn later(&mut self, milliseconds: u64) -> Vec<Watched> {
            self.now += Duration::from_millis(milliseconds);
            self.watcher.look(self.now, &self.chosen, &self.known)
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }

    fn zip(text: &str) -> Vec<u8> {
        let mut bytes = text.as_bytes().to_vec();
        bytes.extend(b"PK\x05\x06");
        bytes.extend([0; 18]);
        bytes
    }

    #[test]
    fn a_change_is_told_once_and_only_after_it_rests() {
        let mut place = Place::new("once");
        std::fs::write(place.folder.join("a.3mf"), zip("one")).expect("written");
        let path = place.follow("a.3mf");
        assert!(place.later(0).is_empty() && place.later(5000).is_empty());
        std::fs::write(&path, zip("two two")).expect("written");
        assert!(place.later(500).is_empty() && place.later(1000).is_empty());
        std::fs::write(&path, zip("three three")).expect("written");
        assert!(place.later(1000).is_empty() && place.later(1000).is_empty());
        let told = place.later(1000);
        assert!(matches!(&told[..], [one] if one.path == path && one.is_current()), "{told:?}");
        assert!(place.later(5000).is_empty());
        std::fs::write(&path, zip("four")).expect("written");
        assert!(!told[0].is_current());
    }

    #[test]
    fn a_new_file_renamed_over_the_old_one_is_told_and_a_missing_one_is_waited_for() {
        let mut place = Place::new("rename");
        std::fs::write(place.folder.join("a.3mf"), zip("one")).expect("written");
        let path = place.follow("a.3mf");
        std::fs::remove_file(&path).expect("removed");
        assert!(place.later(500).is_empty() && place.later(5000).is_empty());
        std::fs::write(place.folder.join("part"), zip("one")).expect("written");
        std::fs::rename(place.folder.join("part"), &path).expect("renamed");
        assert!(place.later(500).is_empty());
        assert_eq!(place.later(1500).len(), 1);
    }

    #[test]
    fn a_half_file_or_an_open_one_is_never_told() {
        let mut place = Place::new("half");
        for name in ["a.3mf", "b.stl", "c.obj"] {
            std::fs::write(place.folder.join(name), "old").expect("written");
            let path = place.follow(name);
            let mut writer = File::create(&path).expect("opened");
            writer.write_all(b"PK\x03\x04 the first half of it, long enough for the head of a shape file in the binary form").expect("written");
            assert!(place.later(500).is_empty() && place.later(60_000).is_empty(), "{name}: still open");
            drop(writer);
            let told = (0..200).map(|_| place.later(500).len()).inspect(|_| std::thread::sleep(Duration::from_millis(2))).take_while(|told| *told == 0).count() < 200;
            assert_eq!(told, name == "c.obj", "{name}: closed");
        }
        let mut shape = vec![0; 84 + 100];
        shape[80] = 2;
        std::fs::write(place.folder.join("d.stl"), "old").expect("written");
        let path = place.follow("d.stl");
        std::fs::write(&path, &shape[..150]).expect("written");
        assert!(place.later(500).is_empty() && place.later(9000).is_empty());
        std::fs::write(&path, &shape).expect("written");
        assert!(place.later(500).is_empty());
        assert_eq!(place.later(2000).len(), 1);
    }

    #[test]
    fn own_saves_other_files_and_links_are_not_told() {
        let mut place = Place::new("own");
        std::fs::write(place.folder.join("a.3mf"), zip("one")).expect("written");
        let path = place.follow("a.3mf");
        std::fs::write(&path, zip("our own")).expect("written");
        note_written(&place.known, &path, Stamp::of(&path));
        assert!(place.later(500).is_empty() && place.later(5000).is_empty());
        std::fs::write(&path, zip("somebody else")).expect("written");
        assert!(place.later(500).is_empty());
        assert_eq!(place.later(2000).len(), 1);
        let other = place.folder.join("never-opened.3mf");
        std::fs::write(&other, zip("one")).expect("written");
        place.watcher.follow(vec![Watched { path: other.clone(), stamp: None }]);
        assert!(place.later(500).is_empty() && place.later(5000).is_empty());
        std::fs::write(place.folder.join("secret.txt"), "x").expect("written");
        std::fs::remove_file(&path).expect("removed");
        std::os::unix::fs::symlink(place.folder.join("secret.txt"), &path).expect("linked");
        place.watcher.follow(vec![Watched { path, stamp: None }]);
        assert!(place.later(500).is_empty() && place.later(5000).is_empty());
    }
}
