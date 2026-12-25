use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

const FOLDER: &str = "3dy";
const LONGEST_SOCKET_PATH: usize = 107;

#[derive(Clone, Debug)]
pub struct Address {
    folder: PathBuf,
}

fn refused(reason: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, reason.into())
}

pub fn own_user() -> u32 {
    rustix::process::geteuid().as_raw()
}

pub fn check_peer(stream: &UnixStream) -> io::Result<()> {
    let peer = rustix::net::sockopt::socket_peercred(stream)?;
    if peer.uid.as_raw() == own_user() { Ok(()) } else { Err(refused("the other side belongs to another user")) }
}

impl Address {
    pub fn standard() -> io::Result<Self> {
        let base = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|path| path.is_absolute());
        let base = base.unwrap_or_else(|| PathBuf::from(format!("/run/user/{}", own_user())));
        Self::inside(&base.join(FOLDER))
    }

    pub fn inside(folder: &Path) -> io::Result<Self> {
        match std::fs::DirBuilder::new().mode(0o700).create(folder) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
            _ => {}
        }
        let found = std::fs::symlink_metadata(folder)?;
        if !found.is_dir() || found.uid() != own_user() || found.mode() & 0o077 != 0 {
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
