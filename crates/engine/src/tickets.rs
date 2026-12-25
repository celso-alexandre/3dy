use std::fs::{File, OpenOptions, TryLockError};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const MOST: usize = 256;
const NOT_YET: &str = ".";

pub struct Ticket {
    folder: PathBuf,
    name: String,
    file: File,
}

fn is_folder(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|found| found.is_dir())
}

fn no_link() -> i32 {
    rustix::fs::OFlags::NOFOLLOW.bits() as i32
}

impl Ticket {
    pub fn take(folder: &Path) -> Option<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        if std::fs::DirBuilder::new().mode(0o1777).create(folder).is_ok() {
            let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o1777));
        }
        if !is_folder(folder) {
            return None;
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_nanos();
        let name = format!("{now:030}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let own = folder.join(format!("{NOT_YET}{name}"));
        let file = OpenOptions::new().read(true).write(true).create_new(true).mode(0o644).custom_flags(no_link()).open(&own).ok()?;
        if file.try_lock().is_err() || std::fs::rename(&own, folder.join(&name)).is_err() {
            let _ = std::fs::remove_file(own);
            return None;
        }
        Some(Self { folder: folder.to_owned(), name, file })
    }

    pub fn ahead(&self) -> usize {
        waiting(&self.folder).filter(|name| *name < self.name && is_waiting(&self.folder.join(name))).count()
    }

    pub fn is_anyone_waiting(folder: &Path) -> bool {
        waiting(folder).any(|name| is_waiting(&folder.join(name)))
    }
}

fn waiting(folder: &Path) -> impl Iterator<Item = String> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten().take(MOST);
    entries.filter_map(|entry| entry.file_name().into_string().ok()).filter(|name| !name.starts_with(NOT_YET))
}

fn is_waiting(path: &Path) -> bool {
    let flags = no_link() | rustix::fs::OFlags::NONBLOCK.bits() as i32;
    let Ok(file) = OpenOptions::new().read(true).custom_flags(flags).open(path) else { return false };
    match file.try_lock_shared() {
        Err(TryLockError::WouldBlock) => true,
        Err(TryLockError::Error(_)) => false,
        Ok(()) => {
            let _ = std::fs::remove_file(path);
            false
        }
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.folder.join(&self.name));
        let _ = self.file.unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_follow_arrival_and_dead_tickets_do_not_count() {
        let folder = std::env::temp_dir().join(format!("3dy-tickets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let first = Ticket::take(&folder).expect("a ticket");
        std::fs::write(folder.join(format!("{:030}-1-0", 5)), "").expect("a dead ticket");
        let (second, third) = (Ticket::take(&folder).expect("a ticket"), Ticket::take(&folder).expect("a ticket"));
        assert_eq!([first.ahead(), second.ahead(), third.ahead()], [0, 1, 2]);
        drop(first);
        assert_eq!([second.ahead(), third.ahead()], [0, 1]);
        drop((second, third));
        assert_eq!(std::fs::read_dir(&folder).expect("the folder").count(), 0);
        std::fs::remove_dir_all(folder).expect("removed");
    }

    #[test]
    fn a_ticket_is_never_thrown_away_while_it_is_being_written() {
        let folder = std::env::temp_dir().join(format!("3dy-tickets-race-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let is_done = std::sync::atomic::AtomicBool::new(false);
        let lost = std::thread::scope(|scope| {
            for _ in 0..3 {
                scope.spawn(|| {
                    while !is_done.load(Ordering::Relaxed) {
                        Ticket::is_anyone_waiting(&folder);
                    }
                });
            }
            let takers: Vec<_> = (0..3)
                .map(|_| {
                    let folder = &folder;
                    scope.spawn(move || (0..1500).filter(|_| Ticket::take(folder).is_none_or(|own| !folder.join(&own.name).exists())).count())
                })
                .collect();
            let lost: usize = takers.into_iter().map(|taker| taker.join().expect("ended")).sum();
            is_done.store(true, Ordering::Relaxed);
            lost
        });
        assert_eq!(lost, 0);
        std::fs::remove_dir_all(folder).expect("removed");
    }

    #[test]
    fn a_link_in_place_of_the_folder_is_refused() {
        let base = std::env::temp_dir().join(format!("3dy-tickets-link-{}", std::process::id()));
        let _ = std::fs::remove_file(&base);
        std::os::unix::fs::symlink(std::env::temp_dir(), &base).expect("a link");
        assert!(Ticket::take(&base).is_none());
        std::fs::remove_file(base).expect("removed");
    }
}
