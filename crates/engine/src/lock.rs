use std::fs::{File, OpenOptions, TryLockError};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::engine::{Cancel, Progress};
use crate::problem::{Problem, disk};
use crate::text::outside;
use crate::tickets::Ticket;

const OWN_NAME: &str = "3dy";
const GRAPHICS_NAME: &str = "3dy-graphics";
const PAUSE: Duration = Duration::from_millis(200);

#[derive(Clone, Debug)]
pub struct Locks {
    pub shared: PathBuf,
    pub others: Vec<PathBuf>,
}

pub struct Held(Vec<(File, bool)>);

impl Drop for Held {
    fn drop(&mut self) {
        for (file, is_written) in &self.0 {
            if *is_written {
                let _ = file.set_len(0);
            }
            let _ = file.unlock();
        }
    }
}

fn readable_once(homes: &Path, name: &str) -> Vec<PathBuf> {
    let homes = std::fs::read_dir(homes).into_iter().flatten().flatten().map(|entry| entry.path().join(name));
    let mut found: Vec<PathBuf> = homes.filter(|path| File::open(path).is_ok()).filter_map(|path| path.canonicalize().ok()).collect();
    found.sort();
    found.dedup();
    found
}

impl Locks {
    pub fn of_this_computer() -> Self {
        static KNOWN: OnceLock<Locks> = OnceLock::new();
        KNOWN.get_or_init(Self::found).clone()
    }

    pub fn of_the_graphics_card() -> Self {
        Self { shared: std::env::temp_dir().join(format!("{GRAPHICS_NAME}.lock")), others: Vec::new() }
    }

    pub fn prepared() -> Vec<PathBuf> {
        [Self::of_this_computer(), Self::of_the_graphics_card()].into_iter().flat_map(Self::prepare).collect()
    }

    fn prepare(self) -> Vec<PathBuf> {
        let queue = self.shared.with_extension("queue");
        let _ = open(&self.shared, true);
        drop(Ticket::take(&queue));
        [self.shared, queue].into_iter().chain(self.others).collect()
    }

    fn found() -> Self {
        let already_held = std::env::var_os(outside("family_tools.owner_variable")).is_some_and(|owner| !owner.is_empty());
        let mut others = Vec::new();
        if !already_held {
            others = readable_once(Path::new("/home"), outside("family_tools.lock_file"));
        }
        Self { shared: std::env::temp_dir().join(format!("{OWN_NAME}.lock")), others }
    }

    pub fn are_free(&self) -> bool {
        std::iter::once(&self.shared).chain(&self.others).all(|path| match File::open(path) {
            Ok(file) => !matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock)),
            Err(_) => true,
        })
    }

    pub fn take_now(&self) -> Option<Held> {
        self.take(Duration::ZERO, &Cancel::default(), &mut |_| ()).ok()
    }

    pub fn take(&self, wait: Duration, cancel: &Cancel, progress: &mut dyn FnMut(Progress)) -> Result<Held, Problem> {
        let started = Instant::now();
        let mut held = Held(Vec::new());
        let queue = self.shared.with_extension("queue");
        let mut ticket = if Ticket::is_anyone_waiting(&queue) { Ticket::take(&queue) } else { None };
        for (path, is_own) in std::iter::once((&self.shared, true)).chain(self.others.iter().map(|path| (path, false))) {
            let (mut file, can_write) = open(path, is_own)?;
            let mut told = None;
            loop {
                let before = ticket.as_ref().map_or(0, Ticket::ahead);
                let locked = if is_own && before > 0 { Err(TryLockError::WouldBlock) } else { file.try_lock() };
                match locked {
                    Ok(()) => break,
                    Err(TryLockError::WouldBlock) => {
                        cancel.check()?;
                        let other = holder(&mut file);
                        if started.elapsed() >= wait {
                            return Err(Problem::Busy { other, seconds: started.elapsed().as_secs() });
                        }
                        if is_own && ticket.is_none() {
                            ticket = Ticket::take(&queue);
                        }
                        let ahead = ticket.as_ref().filter(|_| is_own).map(|ticket| ticket.ahead() + 1);
                        let latest = (other, ahead);
                        if told.as_ref() != Some(&latest) {
                            progress(Progress::Waiting { other: latest.0.clone(), ahead });
                            told = Some(latest);
                        }
                        std::thread::sleep(PAUSE);
                    }
                    Err(TryLockError::Error(error)) => return Err(disk(error)),
                }
            }
            if can_write {
                let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());
                let _ = file.set_len(0);
                let _ = file.seek(SeekFrom::Start(0));
                let _ = writeln!(file, "{} {now} {OWN_NAME}", std::process::id());
            }
            held.0.push((file, can_write));
        }
        Ok(held)
    }
}

fn open(path: &Path, is_own: bool) -> Result<(File, bool), Problem> {
    let no_link = rustix::fs::OFlags::NOFOLLOW.bits() as i32;
    if is_own {
        let new = OpenOptions::new().read(true).write(true).create_new(true).mode(0o644).custom_flags(no_link).open(path);
        if let Ok(file) = new {
            return Ok((file, true));
        }
    }
    if let Ok(file) = OpenOptions::new().read(true).write(true).custom_flags(no_link).open(path) {
        return Ok((file, true));
    }
    OpenOptions::new().read(true).custom_flags(no_link).open(path).map(|file| (file, false)).map_err(disk)
}

fn holder(file: &mut File) -> String {
    let mut text = String::new();
    let _ = file.seek(SeekFrom::Start(0));
    let _ = file.take(200).read_to_string(&mut text);
    text.trim().splitn(3, ' ').nth(2).unwrap_or(OWN_NAME).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_to_arrive_goes_first_and_everyone_knows_their_place() {
        let folder = std::env::temp_dir().join(format!("3dy-turns-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("a folder");
        let locks = Locks { shared: folder.join("own.lock"), others: Vec::new() };
        let first = locks.take_now().expect("free");
        let order = std::sync::Mutex::new(Vec::new());
        let places = std::sync::Mutex::new([Vec::new(), Vec::new(), Vec::new()]);
        std::thread::scope(|scope| {
            for person in 0..3 {
                let (locks, order, places) = (&locks, &order, &places);
                scope.spawn(move || {
                    let mut tell = |progress| {
                        if let Progress::Waiting { ahead: Some(ahead), .. } = progress {
                            places.lock().expect("places")[person].push(ahead);
                        }
                    };
                    let held = locks.take(Duration::from_secs(20), &Cancel::default(), &mut tell).expect("a turn");
                    order.lock().expect("order").push(person);
                    std::thread::sleep(Duration::from_millis(500));
                    drop(held);
                });
                std::thread::sleep(Duration::from_millis(60));
            }
            std::thread::sleep(Duration::from_millis(300));
            drop(first);
        });
        assert_eq!(*order.lock().expect("order"), [0, 1, 2]);
        let places = places.lock().expect("places");
        assert_eq!((places[0].first(), places[1].first(), places[2].first()), (Some(&1), Some(&2), Some(&3)));
        assert!(places[2].windows(2).all(|pair| pair[1] < pair[0]) && places[2].last() == Some(&1), "{places:?}");
        std::fs::remove_dir_all(folder).expect("removed");
    }

    #[test]
    fn a_home_with_two_names_is_locked_once() {
        let homes = std::env::temp_dir().join(format!("slicer-homes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&homes);
        std::fs::create_dir_all(homes.join("one")).expect("a home");
        std::fs::write(homes.join("one/heavy.lock"), "").expect("a lock");
        std::os::unix::fs::symlink("one", homes.join("other")).expect("a link");
        let others = readable_once(&homes, "heavy.lock");
        assert_eq!(others.len(), 1);
        let locks = Locks { shared: homes.join("own.lock"), others };
        assert!(locks.take_now().is_some());
        std::fs::remove_dir_all(&homes).expect("cleaned");
    }

    #[test]
    fn a_second_slice_waits_and_says_for_whom() {
        let folder = std::env::temp_dir().join(format!("slicer-lock-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("folder");
        let other = folder.join("other.lock");
        std::fs::write(&other, "123 456 slice blue vase\n").expect("written");
        let family = File::open(&other).expect("opened");
        family.lock().expect("locked");
        let locks = Locks { shared: folder.join("own.lock"), others: vec![other.clone()] };
        let mut seen = Vec::new();
        let result = locks.take(Duration::from_millis(300), &Cancel::default(), &mut |progress| seen.push(progress));
        assert!(matches!(result, Err(Problem::Busy { other, .. }) if other == "slice blue vase"));
        assert_eq!(seen, [Progress::Waiting { other: "slice blue vase".into(), ahead: None }]);
        let cancel = Cancel::default();
        cancel.cancel();
        assert!(matches!(locks.take(Duration::from_secs(60), &cancel, &mut |_| ()), Err(Problem::Cancelled)));
        family.unlock().expect("unlocked");
        let held = locks.take(Duration::ZERO, &Cancel::default(), &mut |_| ()).expect("free now");
        assert!(std::fs::read_to_string(&other).expect("read").ends_with("3dy\n"));
        assert!(File::open(&other).expect("opened").try_lock().is_err());
        assert!(!locks.are_free() && locks.take_now().is_none());
        drop(held);
        assert!(locks.are_free() && locks.take_now().is_some());
        assert!(File::open(&other).expect("opened").try_lock().is_ok());
        std::fs::remove_dir_all(folder).expect("removed");
    }
}
