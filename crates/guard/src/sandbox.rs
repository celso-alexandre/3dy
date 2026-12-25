use std::fmt;
use std::fs::File;
use std::io;
use std::os::fd::AsFd;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use rustix::process::{Resource, Rlimit, setrlimit};

use crate::kernel::{self, FILE_RIGHTS};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    List,
    Read,
    Write,
    Device,
    Connect,
}

impl Access {
    fn rights(self) -> u64 {
        const CHANGE: u64 = kernel::WRITE_FILE | kernel::TRUNCATE | kernel::MAKE_REG | kernel::MAKE_DIR | kernel::REMOVE_FILE | kernel::REMOVE_DIR | kernel::REFER;
        const READ: u64 = kernel::READ_FILE | kernel::READ_DIR;
        match self {
            Self::List => kernel::READ_DIR,
            Self::Read => READ,
            Self::Write => READ | CHANGE,
            Self::Device => READ | kernel::WRITE_FILE | kernel::IOCTL_DEV,
            Self::Connect => kernel::RESOLVE_UNIX,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Area {
    pub path: PathBuf,
    pub access: Access,
}

#[derive(Debug)]
pub enum SandboxError {
    OldKernel(i64, i64),
    NotAlone,
    Kernel(io::Error),
    Leaks(&'static str),
}

impl fmt::Display for SandboxError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OldKernel(version, least) => write!(formatter, "the kernel's Landlock is version {version}, at least {least} is needed"),
            Self::NotAlone => formatter.write_str("another thread is already running"),
            Self::Kernel(error) => write!(formatter, "the kernel refused the sandbox: {error}"),
            Self::Leaks(what) => write!(formatter, "the sandbox does not hold: {what}"),
        }
    }
}

impl std::error::Error for SandboxError {}

impl From<io::Error> for SandboxError {
    fn from(error: io::Error) -> Self {
        Self::Kernel(error)
    }
}

const SYSTEM: [&str; 9] = ["/usr", "/etc", "/lib", "/lib64", "/opt", "/proc", "/sys", "/run/udev", "/var/lib/flatpak/app"];
const DEVICES: [&str; 5] = ["/dev/null", "/dev/zero", "/dev/random", "/dev/urandom", "/dev/dri"];

const FOR_NAMES: [&str; 12] = [
    "/usr/lib",
    "/usr/lib64",
    "/lib",
    "/lib64",
    "/etc/resolv.conf",
    "/etc/hosts",
    "/etc/host.conf",
    "/etc/nsswitch.conf",
    "/etc/gai.conf",
    "/etc/ld.so.cache",
    "/dev/urandom",
    "/dev/null",
];
const FOR_CERTIFICATES: [&str; 5] = ["/etc/pki", "/etc/ssl", "/etc/ca-certificates", "/usr/share/pki", "/usr/share/ca-certificates"];
const NAME_SERVICE: &str = "/run/systemd/resolve";
const HTTPS: u16 = 443;
const NAMES: u16 = 53;
const ANY: u16 = 0;

fn system_areas() -> Vec<Area> {
    let area = |path: PathBuf, access| Area { path, access };
    let mut areas: Vec<Area> = SYSTEM.map(|path| area(path.into(), Access::Read)).into();
    areas.extend(DEVICES.map(|path| area(path.into(), Access::Device)));
    areas.push(area("/dev/shm".into(), Access::Write));
    let devices = std::fs::read_dir("/dev").into_iter().flatten().flatten();
    let nvidia = devices.filter(|entry| entry.file_name().to_string_lossy().starts_with("nvidia"));
    areas.extend(nvidia.map(|entry| area(entry.path(), Access::Device)));
    areas
}

fn download_areas() -> Vec<Area> {
    let mut areas: Vec<Area> = FOR_NAMES.iter().chain(&FOR_CERTIFICATES).map(|path| Area { path: path.into(), access: Access::Read }).collect();
    areas.push(Area { path: NAME_SERVICE.into(), access: Access::Connect });
    areas
}

fn limit(resource: Resource, most: u64) -> io::Result<()> {
    Ok(setrlimit(resource, Rlimit { current: Some(most), maximum: Some(most) })?)
}

#[derive(Clone, Copy)]
enum Network<'a> {
    Closed,
    Downloads,
    Only(&'a [u16]),
}

fn lock_in(areas: &[Area], needs_abstract_sockets: bool, network: Network) -> Result<(), SandboxError> {
    let downloads = !matches!(network, Network::Closed);
    let version = kernel::landlock_version();
    let least = if downloads { kernel::LEAST_VERSION_FOR_DOWNLOADS } else { kernel::LEAST_VERSION };
    if version < least {
        return Err(SandboxError::OldKernel(version, least));
    }
    if !kernel::is_alone() {
        return Err(SandboxError::NotAlone);
    }
    let rules = kernel::new_ruleset(needs_abstract_sockets, downloads)?;
    for Area { path, access } in areas {
        let options = File::options().read(true).custom_flags(libc::O_PATH | libc::O_CLOEXEC).open(path);
        let place = match options {
            Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied) => continue,
            other => other?,
        };
        let found = place.metadata()?;
        let rights = if found.is_dir() { access.rights() } else { access.rights() & FILE_RIGHTS };
        if rights == 0 || *access == Access::Connect && !found.is_dir() && !found.file_type().is_socket() {
            continue;
        }
        kernel::add_rule(&rules, place.as_fd(), rights)?;
    }
    match network {
        Network::Closed => {}
        Network::Downloads => {
            kernel::add_port(&rules, HTTPS, kernel::CONNECT_TCP)?;
            kernel::add_port(&rules, NAMES, kernel::CONNECT_TCP | kernel::SEND_UDP)?;
            kernel::add_port(&rules, ANY, kernel::BIND_UDP)?;
        }
        Network::Only(ports) => {
            for port in ports.iter().filter(|port| **port != ANY) {
                kernel::add_port(&rules, *port, kernel::CONNECT_TCP)?;
            }
        }
    }
    kernel::enter_ruleset(&rules)?;
    Ok(kernel::refuse_calls(downloads)?)
}

pub fn enter(own: &[Area], needs_abstract_sockets: bool) -> Result<(), SandboxError> {
    let mut areas = system_areas();
    areas.extend_from_slice(own);
    lock_in(&areas, needs_abstract_sockets, Network::Closed)?;
    if std::net::UdpSocket::bind("127.0.0.1:0").is_ok() {
        return Err(SandboxError::Leaks("the network is open"));
    }
    check()
}

pub fn enter_closed() -> Result<(), SandboxError> {
    limit(Resource::Core, 0)?;
    lock_in(&[], false, Network::Closed)?;
    let is_open = ["/usr/bin/true", "/etc/passwd", "/proc/self/status", "/dev/null", "/dev/urandom"].iter().any(|path| File::open(path).is_ok());
    if is_open || std::fs::read_dir("/").is_ok() || std::net::UdpSocket::bind("127.0.0.1:0").is_ok() {
        return Err(SandboxError::Leaks("a file or the network is open"));
    }
    check()
}

pub fn enter_for_ports(most_memory: u64, ports: &[u16]) -> Result<(), SandboxError> {
    limit(Resource::Core, 0)?;
    limit(Resource::Data, most_memory)?;
    lock_in(&[], false, Network::Only(ports))?;
    let is_open = ["/usr/bin/true", "/etc/passwd", "/etc/resolv.conf", "/proc/self/status", "/dev/null"].iter().any(|path| File::open(path).is_ok());
    if is_open || std::fs::read_dir("/").is_ok() || std::net::TcpListener::bind("127.0.0.1:0").is_ok() || std::net::UdpSocket::bind("127.0.0.1:0").is_ok() {
        return Err(SandboxError::Leaks("a connection could do more than connect"));
    }
    check()
}

pub fn enter_for_downloads(most_memory: u64) -> Result<(), SandboxError> {
    limit(Resource::Core, 0)?;
    limit(Resource::Data, most_memory)?;
    lock_in(&download_areas(), false, Network::Downloads)?;
    let is_open = ["/", "/home", "/proc", "/usr/bin"].iter().any(|path| std::fs::read_dir(path).is_ok());
    if is_open || File::open("/etc/passwd").is_ok() || std::net::TcpListener::bind("127.0.0.1:0").is_ok() {
        return Err(SandboxError::Leaks("a download could do more than download"));
    }
    check()
}

fn check() -> Result<(), SandboxError> {
    if std::process::Command::new("/usr/bin/true").spawn().is_ok() {
        return Err(SandboxError::Leaks("a program could be started"));
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let is_open = |path: &Path| std::fs::read_dir(path).is_ok();
    if is_open(&home) || is_open(&home.join(".ssh")) {
        return Err(SandboxError::Leaks("the home folder is open"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_download_reads_only_libraries_names_and_certificates() {
        let allowed = ["/usr/lib", "/usr/lib64", "/lib", "/lib64", "/etc/", "/dev/urandom", "/dev/null", "/usr/share/pki", "/usr/share/ca-certificates"];
        let areas = download_areas();
        for Area { path, access } in &areas {
            let is_service = path == Path::new(NAME_SERVICE);
            assert_eq!(*access, if is_service { Access::Connect } else { Access::Read }, "{path:?}");
            let text = path.to_string_lossy();
            assert!(is_service || allowed.iter().any(|start| text.starts_with(start)), "{path:?}");
        }
        for closed in ["/", "/usr", "/etc", "/proc", "/sys", "/dev", "/home", "/tmp", "/etc/passwd", "/etc/machine-id", "/dev/dri", "/usr/bin"] {
            assert!(areas.iter().all(|area| area.path != Path::new(closed)), "{closed}");
        }
        assert!(areas.iter().any(|area| area.path == Path::new("/etc/pki")));
    }

    #[test]
    fn only_writing_rights_can_change_files() {
        let change = kernel::WRITE_FILE | kernel::TRUNCATE | kernel::MAKE_REG | kernel::MAKE_DIR | kernel::REMOVE_FILE | kernel::REMOVE_DIR;
        for access in [Access::List, Access::Read, Access::Connect] {
            assert_eq!(access.rights() & change, 0, "{access:?}");
        }
        assert_eq!(Access::List.rights() & kernel::READ_FILE, 0);
        assert_eq!(Access::Connect.rights() & (kernel::READ_FILE | kernel::READ_DIR), 0);
    }
}
