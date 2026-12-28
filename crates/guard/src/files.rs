use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rustix::fs::{CWD, FileType, Mode, OFlags, RenameFlags, ResolveFlags, fchmod, fstat, openat2, renameat_with, statat, unlinkat, AtFlags};
use serde::{Deserialize, Serialize};

const READABLE: [&str; 10] = ["3mf", "stl", "obj", "glb", "mtl", "png", "jpg", "jpeg", "gcode", "ply"];
const WRITABLE: &str = "3mf";

#[derive(Clone, Debug, Default)]
pub struct Chosen {
    folders: Vec<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Use {
    Read,
    Write,
}

fn refused() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

fn has_kind(path: &Path, kinds: &[&str]) -> bool {
    path.extension().and_then(OsStr::to_str).is_some_and(|own| kinds.iter().any(|kind| own.eq_ignore_ascii_case(kind)))
}

impl Chosen {
    pub fn add(&mut self, file: &Path) {
        if let Some(folder) = file.parent().and_then(|folder| folder.canonicalize().ok())
            && !self.folders.contains(&folder)
        {
            self.folders.push(folder);
        }
    }

    fn place(&self, path: &Path, purpose: Use) -> io::Result<(PathBuf, OsString)> {
        let kinds: &[&str] = if purpose == Use::Read { &READABLE } else { &[WRITABLE] };
        let name = path.file_name().ok_or_else(refused)?;
        if !path.is_absolute() || !has_kind(path, kinds) || name.as_encoded_bytes().starts_with(b".") {
            return Err(refused());
        }
        let folder = path.parent().ok_or_else(refused)?.canonicalize()?;
        let home = std::env::var_os("HOME").and_then(|home| Path::new(&home).canonicalize().ok());
        let inside = home.as_deref().and_then(|home| folder.strip_prefix(home).ok()).unwrap_or(&folder);
        let is_visible = inside.components().all(|part| match part {
            Component::Normal(name) => !name.as_encoded_bytes().starts_with(b"."),
            _ => true,
        });
        if is_visible || self.folders.contains(&folder) { Ok((folder, name.to_owned())) } else { Err(refused()) }
    }

    pub fn open(&self, path: &Path) -> io::Result<OwnedFd> {
        let (folder, name) = self.place(path, Use::Read)?;
        let folder = open_folder(&folder)?;
        let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
        let file = openat2(&folder, &name, flags, Mode::empty(), ResolveFlags::NO_SYMLINKS | ResolveFlags::BENEATH)?;
        if FileType::from_raw_mode(fstat(&file)?.st_mode) != FileType::RegularFile {
            return Err(refused());
        }
        Ok(file)
    }

    pub fn write(&self, path: &Path) -> io::Result<Writing> {
        let (folder, name) = self.place(path, Use::Write)?;
        let folder = open_folder(&folder)?;
        let mode = match statat(&folder, &name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(found) if FileType::from_raw_mode(found.st_mode) != FileType::RegularFile => return Err(refused()),
            Ok(found) if found.st_mode & 0o200 == 0 => return Err(refused()),
            Ok(found) => Some(Mode::from_raw_mode(found.st_mode & 0o777)),
            Err(rustix::io::Errno::NOENT) => None,
            Err(error) => return Err(error.into()),
        };
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let temporary = OsString::from(format!(".3dy-{}-h{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
        let file = openat2(&folder, &temporary, flags, Mode::from_raw_mode(0o666), ResolveFlags::NO_SYMLINKS | ResolveFlags::BENEATH)?;
        let writing = Writing { folder, name, temporary, file: File::from(file), is_done: false };
        if let Some(mode) = mode {
            fchmod(&writing.file, mode)?;
        }
        Ok(writing)
    }
}

fn open_folder(folder: &Path) -> io::Result<OwnedFd> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    Ok(openat2(CWD, folder, flags, Mode::empty(), ResolveFlags::NO_SYMLINKS)?)
}

pub fn is_being_written(_: &Path, file: &File) -> bool {
    crate::kernel::is_being_written(file.as_fd())
}

#[derive(Debug)]
pub struct Writing {
    folder: OwnedFd,
    name: OsString,
    temporary: OsString,
    file: File,
    is_done: bool,
}

impl Writing {
    pub fn file(&self) -> std::os::fd::BorrowedFd<'_> {
        self.file.as_fd()
    }

    pub fn details(&self) -> &File {
        &self.file
    }

    pub fn finish(mut self) -> io::Result<()> {
        self.file.sync_all()?;
        renameat_with(&self.folder, &self.temporary, &self.folder, &self.name, RenameFlags::empty())?;
        self.is_done = true;
        let _ = rustix::fs::fsync(&self.folder);
        Ok(())
    }
}

impl Drop for Writing {
    fn drop(&mut self) {
        if !self.is_done {
            let _ = unlinkat(&self.folder, &self.temporary, AtFlags::empty());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().canonicalize().expect("real").join(format!("guard-{name}-{}", std::process::id()));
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
        std::os::unix::fs::symlink(folder.join("secret.txt"), folder.join("link.3mf")).expect("linked");
        std::fs::create_dir(folder.join("folder.3mf")).expect("made");
        assert!(own.open(&folder.join("a.3mf")).is_ok() && own.open(&folder.join("A.STL")).is_ok());
        for name in ["secret.txt", ".b.3mf", ".hidden/c.3mf", "link.3mf", "folder.3mf", "none.3mf"] {
            assert!(own.open(&folder.join(name)).is_err(), "{name}");
        }
        assert!(own.open(Path::new("a.3mf")).is_err() && own.open(Path::new("/dev/null")).is_err());
        let mut hidden = Chosen::default();
        assert!(hidden.open(&folder.join(".hidden/c.3mf")).is_err());
        hidden.add(&folder.join(".hidden/c.3mf"));
        assert!(hidden.open(&folder.join(".hidden/c.3mf")).is_ok());
        std::fs::remove_dir_all(folder).expect("removed");
    }

    #[test]
    fn a_file_is_replaced_whole_or_not_at_all() {
        use std::os::unix::fs::PermissionsExt;
        let folder = folder("write");
        let own = chosen(&folder);
        let path = folder.join("a.3mf");
        std::fs::write(&path, "old").expect("written");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("private");
        let writing = own.write(&path).expect("allowed");
        (&writing.file).write_all(b"half").expect("written");
        drop(writing);
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "old");
        let writing = own.write(&path).expect("allowed");
        (&writing.file).write_all(b"new").expect("written");
        writing.finish().expect("replaced");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "new");
        assert_eq!(std::fs::metadata(&path).expect("known").permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read_dir(&folder).expect("listed").count(), 2);
        assert!(own.write(&folder.join("a.stl")).is_err() && own.write(&folder.join(".hidden/a.3mf")).is_err());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400)).expect("read-only");
        assert!(own.write(&path).is_err());
        std::fs::remove_dir_all(folder).expect("removed");
    }
}
