use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use slicer_guard::OnlyForMe;

use crate::stream::UnixStream;

const FOLDER: &str = "3dy";
const LONGEST_SOCKET_PATH: usize = if cfg!(target_os = "macos") { 103 } else { 107 };

#[derive(Clone, Debug)]
pub struct Address {
    folder: PathBuf,
}

fn refused(reason: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, reason.into())
}

#[cfg(unix)]
pub fn own_user() -> u32 {
    rustix::process::geteuid().as_raw()
}

#[cfg(target_os = "linux")]
pub fn check_peer(stream: &UnixStream) -> io::Result<()> {
    let peer = rustix::net::sockopt::socket_peercred(stream)?;
    if peer.uid.as_raw() == own_user() { Ok(()) } else { Err(refused("the other side belongs to another user")) }
}

#[cfg(not(target_os = "linux"))]
pub fn check_peer(_: &UnixStream) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn is_private(found: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    found.is_dir() && found.uid() == own_user() && found.mode() & 0o077 == 0
}

#[cfg(windows)]
fn is_private(found: &std::fs::Metadata) -> bool {
    found.is_dir()
}

#[cfg(target_os = "linux")]
fn usual_folder() -> PathBuf {
    PathBuf::from(format!("/run/user/{}", own_user()))
}

#[cfg(not(target_os = "linux"))]
fn usual_folder() -> PathBuf {
    std::env::temp_dir()
}

impl Address {
    pub fn standard() -> io::Result<Self> {
        let base = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|path| path.is_absolute());
        let base = base.unwrap_or_else(usual_folder);
        Self::inside(&base.join(FOLDER))
    }

    pub fn inside(folder: &Path) -> io::Result<Self> {
        match std::fs::DirBuilder::new().only_for_me().create(folder) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
            _ => {}
        }
        let found = std::fs::symlink_metadata(folder)?;
        if !is_private(&found) {
            return Err(refused(format!("{} is not a private folder", folder.display())));
        }
        let address = Self { folder: folder.to_path_buf() };
        if address.socket().as_os_str().len() > LONGEST_SOCKET_PATH {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "the socket path is too long"));
        }
        Ok(address)
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn socket(&self) -> PathBuf {
        self.folder.join("app.sock")
    }

    pub fn lock(&self) -> PathBuf {
        self.folder.join("app.lock")
    }

    pub fn connect(&self) -> io::Result<UnixStream> {
        let stream = UnixStream::connect(self.socket())?;
        check_peer(&stream)?;
        stream.set_write_timeout(Some(Duration::from_secs(10)))?;
        Ok(stream)
    }
}
