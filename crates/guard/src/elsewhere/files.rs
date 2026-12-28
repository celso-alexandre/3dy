use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsHandle, BorrowedHandle, OwnedHandle};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::look::{Details, Listed, list_here};
use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE};

const READABLE: [&str; 10] = ["3mf", "stl", "obj", "glb", "mtl", "png", "jpg", "jpeg", "gcode", "ply"];
const WRITABLE: &str = "3mf";
const HIDDEN: &str = "AppData";
const MOST_LISTED: usize = 5000;
const NOT_IN_A_NAME: &[char] = &['/', '\\', ':', '*', '?', '"', '<', '>', '|'];

#[derive(Clone, Debug, Default)]
pub struct Chosen {
    folders: Vec<PathBuf>,
}

fn refused() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

fn is_on_a_disk(path: &Path) -> bool {
    let is_disk = matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)));
    is_disk && path.is_absolute()
}

fn is_plain(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.ends_with(['.', ' ']) && !name.contains(NOT_IN_A_NAME) && !name.chars().any(char::is_control)
}

fn has_kind(name: &str, kinds: &[&str]) -> bool {
    is_plain(name) && Path::new(name).extension().and_then(OsStr::to_str).is_some_and(|own| kinds.iter().any(|kind| own.eq_ignore_ascii_case(kind)))
}

fn is_same(one: &Path, other: &Path) -> bool {
    one.as_os_str().to_string_lossy().to_lowercase() == other.as_os_str().to_string_lossy().to_lowercase()
}

impl Chosen {
    pub fn add(&mut self, file: &Path) {
        if let Some(folder) = file.parent().and_then(|folder| folder.canonicalize().ok())
            && !self.folders.contains(&folder)
        {
            self.folders.push(folder);
        }
    }

    fn folder(&self, folder: &Path) -> io::Result<PathBuf> {
        let was_chosen = |folder: &Path| self.folders.iter().any(|known| is_same(known, folder));
        if !is_on_a_disk(folder) && !was_chosen(folder) {
            return Err(refused());
        }
        let folder = folder.canonicalize()?;
        let home = std::env::var_os("USERPROFILE").and_then(|home| Path::new(&home).canonicalize().ok());
        let inside = home.as_deref().and_then(|home| folder.strip_prefix(home).ok()).unwrap_or(&folder);
        let is_visible = is_on_a_disk(&folder)
            && inside.components().all(|part| match part {
                Component::Normal(name) => !name.as_encoded_bytes().starts_with(b".") && !name.eq_ignore_ascii_case(HIDDEN),
                Component::Prefix(_) | Component::RootDir => true,
                _ => false,
            });
        if is_visible || was_chosen(&folder) { Ok(folder) } else { Err(refused()) }
    }

    fn place(&self, path: &Path, kinds: &[&str]) -> io::Result<(PathBuf, OsString)> {
        let name = path.file_name().and_then(OsStr::to_str).filter(|name| has_kind(name, kinds)).ok_or_else(refused)?;
        Ok((self.folder(path.parent().ok_or_else(refused)?)?, name.into()))
    }

    pub fn look(&self, path: &Path) -> io::Result<Details> {
        let name = path.file_name().and_then(OsStr::to_str).filter(|name| is_plain(name)).ok_or_else(refused)?;
        let folder = self.folder(path.parent().ok_or_else(refused)?)?;
        let found = std::fs::symlink_metadata(folder.join(name))?;
        if found.is_symlink() { Err(refused()) } else { Ok(found.into()) }
    }

    pub fn list(&self, folder: &Path) -> io::Result<Vec<Listed>> {
        let mut found = list_here(&self.folder(folder)?)?;
        found.retain(|(name, details)| details.is_folder && is_plain(name) && !name.eq_ignore_ascii_case(HIDDEN) || details.is_file && has_kind(name, &READABLE));
        found.truncate(MOST_LISTED);
        Ok(found)
    }

    pub fn open(&self, path: &Path) -> io::Result<OwnedHandle> {
        let (folder, name) = self.place(path, &READABLE)?;
        let path = folder.join(name);
        if !std::fs::symlink_metadata(&path)?.is_file() {
            return Err(refused());
        }
        let file = File::open(&path)?;
        let is_there = path.canonicalize()?.parent().is_some_and(|real| is_same(real, &folder));
        if is_there && file.metadata()?.is_file() { Ok(file.into()) } else { Err(refused()) }
    }

    pub fn write(&self, path: &Path) -> io::Result<Writing> {
        let (folder, name) = self.place(path, &[WRITABLE])?;
        let path = folder.join(name);
        match std::fs::symlink_metadata(&path) {
            Ok(found) if !found.is_file() || found.permissions().readonly() => return Err(refused()),
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let temporary = folder.join(format!(".3dy-{}-h{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let file = OpenOptions::new().write(true).create_new(true).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).open(&temporary)?;
        Ok(Writing { path, temporary, file, is_done: false })
    }
}

pub fn is_being_written(path: &Path, _: &File) -> bool {
    OpenOptions::new().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE).open(path).is_err()
}

#[derive(Debug)]
pub struct Writing {
    path: PathBuf,
    temporary: PathBuf,
    file: File,
    is_done: bool,
}

impl Writing {
    pub fn file(&self) -> BorrowedHandle<'_> {
        self.file.as_handle()
    }

    pub fn details(&self) -> &File {
        &self.file
    }

    pub fn finish(mut self) -> io::Result<()> {
        self.file.sync_all()?;
        std::fs::rename(&self.temporary, &self.path)?;
        self.is_done = true;
        Ok(())
    }
}

impl Drop for Writing {
    fn drop(&mut self) {
        if !self.is_done {
            let _ = std::fs::remove_file(&self.temporary);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("guard-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(folder.join(".hidden")).expect("made");
        folder
    }

    fn chosen(folder: &Path) -> Chosen {
        let mut chosen = Chosen::default();
        chosen.add(&folder.join("any.3mf"));
        chosen
    }

    #[test]
    fn only_plain_model_files_are_opened() {
        let folder = folder("open");
        let own = chosen(&folder);
        for name in ["a.3mf", "A.STL", "secret.txt", ".b.3mf", ".hidden/c.3mf"] {
            std::fs::write(folder.join(name), "x").expect("written");
        }
        std::fs::create_dir(folder.join("folder.3mf")).expect("made");
        assert!(own.open(&folder.join("a.3mf")).is_ok() && own.open(&folder.join("A.STL")).is_ok());
        for name in ["secret.txt", ".b.3mf", ".hidden/c.3mf", "folder.3mf", "none.3mf", "secret.txt:x.3mf", "a.3mf.", "a.3mf ", "secret.txt::$DATA"] {
            assert!(own.open(&folder.join(name)).is_err(), "{name}");
        }
        assert!(own.look(&folder.join("secret.txt")).is_ok_and(|found| found.is_file && found.size == 1));
        assert!(own.look(&folder.join("none.3mf")).is_err_and(|error| error.kind() == io::ErrorKind::NotFound));
        assert!(own.look(&folder.join("a.3mf:b")).is_err() && own.look(&folder.join(".hidden")).is_err() && own.list(&folder.join(".hidden")).is_err());
        let mut names: Vec<String> = own.list(&folder).expect("listed").into_iter().map(|(name, _)| name).collect();
        names.sort();
        assert_eq!(names, ["A.STL", "a.3mf", "folder.3mf"]);
        assert!(own.open(Path::new("a.3mf")).is_err() && Chosen::default().open(&folder.join("a.3mf")).is_err(), "AppData is hidden until chosen");
        std::fs::remove_dir_all(folder).expect("removed");
    }

    #[test]
    fn other_computers_and_devices_are_not_even_asked() {
        let since = std::time::Instant::now();
        for path in [r"\\203.0.113.7\share\a.3mf", r"\\?\UNC\203.0.113.7\share\a.3mf", r"\\.\pipe\a.3mf", r"\\.\C:\a.3mf", r"\\?\GLOBALROOT\Device\a.3mf", r"C:a.3mf"] {
            let own = Chosen::default();
            assert!(own.open(Path::new(path)).is_err_and(|error| error.raw_os_error().is_none()), "{path}");
            assert!(own.look(Path::new(path)).is_err_and(|error| error.raw_os_error().is_none()) && own.list(Path::new(path)).is_err(), "{path}");
            assert!(own.write(Path::new(path)).is_err_and(|error| error.raw_os_error().is_none()), "{path}");
        }
        assert!(since.elapsed() < std::time::Duration::from_millis(500), "a computer was asked");
    }

    #[test]
    fn a_file_is_replaced_whole_or_not_at_all() {
        let folder = folder("write");
        let own = chosen(&folder);
        let path = folder.join("a.3mf");
        std::fs::write(&path, "old").expect("written");
        let writing = own.write(&path).expect("allowed");
        (&writing.file).write_all(b"half").expect("written");
        drop(writing);
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "old");
        let writing = own.write(&path).expect("allowed");
        let given = writing.file.try_clone().expect("the window has it too");
        (&writing.file).write_all(b"new").expect("written");
        writing.finish().expect("replaced");
        drop(given);
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "new");
        assert_eq!(std::fs::read_dir(&folder).expect("listed").count(), 2);
        assert!(own.write(&folder.join("a.stl")).is_err() && own.write(&folder.join(".hidden/a.3mf")).is_err());
        let file = File::open(&path).expect("opened");
        assert!(!is_being_written(&path, &file));
        let writer = OpenOptions::new().append(true).open(&path).expect("opened");
        assert!(is_being_written(&path, &file));
        drop(writer);
        std::fs::remove_dir_all(folder).expect("removed");
    }
}
