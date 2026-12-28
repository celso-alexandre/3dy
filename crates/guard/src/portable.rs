#![allow(unsafe_code)]

use std::fs::{DirBuilder, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

pub trait OnlyForMe {
    fn only_for_me(&mut self) -> &mut Self;
}

pub trait NoLinks {
    fn no_links(&mut self) -> &mut Self;
}

pub trait OwnGroup {
    fn own_group(&mut self) -> &mut Self;
}

#[cfg(unix)]
mod system {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    use std::os::unix::process::CommandExt;

    use super::*;

    impl OnlyForMe for OpenOptions {
        fn only_for_me(&mut self) -> &mut Self {
            self.mode(0o600)
        }
    }

    impl OnlyForMe for DirBuilder {
        fn only_for_me(&mut self) -> &mut Self {
            self.mode(0o700)
        }
    }

    impl NoLinks for OpenOptions {
        fn no_links(&mut self) -> &mut Self {
            self.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        }
    }

    impl OwnGroup for Command {
        fn own_group(&mut self) -> &mut Self {
            self.process_group(0)
        }
    }

    pub fn free_space(folder: &Path) -> io::Result<u64> {
        let known = rustix::fs::statvfs(folder)?;
        Ok(known.f_bavail.saturating_mul(known.f_frsize))
    }

    #[cfg(target_os = "linux")]
    pub fn is_running(process: u32) -> bool {
        Path::new("/proc").join(process.to_string()).exists()
    }

    #[cfg(not(target_os = "linux"))]
    pub fn is_running(process: u32) -> bool {
        let Ok(process) = i32::try_from(process) else { return false };
        process > 0 && (unsafe { libc::kill(process, 0) } == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM))
    }
}

#[cfg(windows)]
mod system {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use std::os::windows::process::CommandExt;
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, STILL_ACTIVE};
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, GetDiskFreeSpaceExW};
    use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    use super::*;

    impl OnlyForMe for OpenOptions {
        fn only_for_me(&mut self) -> &mut Self {
            self
        }
    }

    impl OnlyForMe for DirBuilder {
        fn only_for_me(&mut self) -> &mut Self {
            self
        }
    }

    impl NoLinks for OpenOptions {
        fn no_links(&mut self) -> &mut Self {
            self.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        }
    }

    impl OwnGroup for Command {
        fn own_group(&mut self) -> &mut Self {
            self.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW)
        }
    }

    pub fn free_space(folder: &Path) -> io::Result<u64> {
        let folder: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
        let mut free = 0;
        if unsafe { GetDiskFreeSpaceExW(folder.as_ptr(), &mut free, null_mut(), null_mut()) } == 0 { Err(io::Error::last_os_error()) } else { Ok(free) }
    }

    pub fn is_running(process: u32) -> bool {
        let found = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process) };
        if found.is_null() {
            return io::Error::last_os_error().raw_os_error() == Some(ERROR_ACCESS_DENIED as i32);
        }
        let found = unsafe { OwnedHandle::from_raw_handle(found) };
        let mut code = 0;
        let is_known = unsafe { GetExitCodeProcess(std::os::windows::io::AsRawHandle::as_raw_handle(&found), &mut code) } != 0;
        !is_known || code == STILL_ACTIVE as u32
    }
}

pub use system::{free_space, is_running};

pub fn real_path(path: &Path) -> io::Result<PathBuf> {
    real_or_given(path, path.canonicalize())
}

fn real_or_given(path: &Path, real: io::Result<PathBuf>) -> io::Result<PathBuf> {
    match real {
        Err(error) if cfg!(windows) && error.kind() == io::ErrorKind::PermissionDenied => std::path::absolute(path),
        real => real,
    }
}

pub fn flush(path: &Path) -> io::Result<()> {
    OpenOptions::new().read(true).write(cfg!(windows)).open(path)?.sync_all()
}

pub fn flush_folder(folder: &Path) -> io::Result<()> {
    if cfg!(windows) { Ok(()) } else { File::open(folder)?.sync_all() }
}

#[cfg(target_os = "linux")]
pub fn memory_file(name: &str) -> io::Result<File> {
    Ok(File::from(rustix::fs::memfd_create(name, rustix::fs::MemfdFlags::CLOEXEC)?))
}

#[cfg(not(target_os = "linux"))]
pub fn memory_file(_: &str) -> io::Result<File> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_runs_and_the_disk_has_room() {
        assert!(is_running(std::process::id()) && !is_running(u32::MAX - 1));
        assert!(free_space(&std::env::temp_dir()).is_ok_and(|free| free > 0));
        let folder = std::env::temp_dir().join(format!("3dy-private-{}", std::process::id()));
        DirBuilder::new().only_for_me().create(&folder).expect("made");
        let file = OpenOptions::new().write(true).create_new(true).only_for_me().no_links().open(folder.join("a"));
        assert!(file.is_ok());
        drop(file);
        std::fs::write(folder.join("a"), "kept").expect("written");
        flush(&folder.join("a")).and_then(|()| flush_folder(&folder)).expect("on the disk");
        assert_eq!(std::fs::read_to_string(folder.join("a")).expect("read"), "kept");
        assert_eq!(real_path(&folder.join("a")).expect("a real path"), folder.join("a").canonicalize().expect("a real path"));
        assert!(real_path(&folder.join("none")).is_err());
        let refused = real_or_given(&folder.join("a"), Err(io::ErrorKind::PermissionDenied.into()));
        assert_eq!(refused.ok(), cfg!(windows).then(|| folder.join("a")));
        assert!(flush(&folder.join("none")).is_err() && !folder.join("none").exists());
        std::fs::remove_dir_all(folder).expect("removed");
    }
}
