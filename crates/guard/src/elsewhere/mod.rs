use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::common::{Appearance, Area, Chosen, Handed, Notified, SandboxError, Work};
use crate::handles::{Borrowed, Owned};

#[cfg(target_os = "macos")]
#[path = "mac.rs"]
mod system;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;

pub use system::{Group, choose_open, choose_save, free_memory, local_time, notify, official, use_folders_of_this_system};

pub const MOST_WATCHED: usize = 64;
const ALLOWED: &str = "THREEDY_WITHOUT_PROTECTION";
const LINK_STARTS: [&str; 2] = ["bambustudio://", "bambustudioopen://"];
const LARGEST_PRINT: u64 = 2 << 30;
const KEPT_PRINTS: Duration = Duration::from_secs(24 * 3600);
const FAILS_WITHIN: Duration = Duration::from_millis(700);
const LOOK_AGAIN: Duration = Duration::from_secs(3);

#[derive(Clone, Debug)]
pub struct Official {
    pub program: PathBuf,
    pub profiles: PathBuf,
    pub updated_profiles: Option<PathBuf>,
}

fn unsupported<T>() -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "this needs the helper, which this system does not have yet"))
}

#[derive(Debug)]
enum Never {}

#[derive(Debug)]
pub struct Link(Never);

impl Link {
    pub fn pair() -> io::Result<(Self, Self)> {
        unsupported()
    }

    pub fn from_file(_: Owned) -> io::Result<Self> {
        unsupported()
    }

    pub fn into_file(self) -> Owned {
        match self.0 {}
    }

    pub fn send(&self, _: &impl Serialize, _: &[Borrowed]) -> io::Result<()> {
        match self.0 {}
    }

    pub fn receive<T: DeserializeOwned>(&self) -> io::Result<Option<(T, Vec<Owned>)>> {
        match self.0 {}
    }

    pub fn is_ready(&self, _: Duration) -> io::Result<bool> {
        match self.0 {}
    }
}

#[cfg(unix)]
impl std::os::fd::AsFd for Link {
    fn as_fd(&self) -> Borrowed<'_> {
        match self.0 {}
    }
}

#[cfg(windows)]
impl std::os::windows::io::AsHandle for Link {
    fn as_handle(&self) -> Borrowed<'_> {
        match self.0 {}
    }
}

pub struct Helper(Never);

pub struct Replacement {
    pub file: File,
    never: Never,
}

impl Replacement {
    pub fn replace(self) -> io::Result<()> {
        match self.never {}
    }
}

impl Helper {
    pub fn support(&self) -> Result<(), String> {
        match self.0 {}
    }

    pub fn slice(&self, _: Value, _: File) -> io::Result<Link> {
        match self.0 {}
    }

    pub fn links(&self, _: Value) -> io::Result<Link> {
        match self.0 {}
    }

    pub fn printers(&self, _: Value) -> io::Result<Link> {
        match self.0 {}
    }

    pub fn can_make(&self, _: Value) -> io::Result<Value> {
        match self.0 {}
    }

    pub fn make(&self, _: Value, _: File) -> io::Result<Link> {
        match self.0 {}
    }

    pub fn open(&self, _: &Path) -> io::Result<File> {
        match self.0 {}
    }

    pub fn write(&self, _: &Path) -> io::Result<Replacement> {
        match self.0 {}
    }
}

pub fn helper() -> Option<&'static Helper> {
    None
}

pub fn serve(_: Owned, _: Box<dyn Work>) -> io::Result<()> {
    unsupported()
}

pub fn start_alone(_: &str) -> io::Result<(Child, Link)> {
    unsupported()
}

pub fn start(_: &[PathBuf]) -> io::Result<()> {
    if is_allowed() { Ok(()) } else { unsupported() }
}

fn is_allowed() -> bool {
    std::env::var(ALLOWED).is_ok_and(|value| value == "for tests only")
}

pub fn enter(_: &[Area], _: bool) -> Result<(), SandboxError> {
    if !is_allowed() {
        return Err(SandboxError::Leaks("this system has no sandbox for 3dy yet"));
    }
    eprintln!("WITHOUT PROTECTION: this build is for tests only, open no file that you do not trust");
    Ok(())
}

pub fn enter_closed() -> Result<(), SandboxError> {
    Err(SandboxError::Leaks("this system has no sandbox for 3dy yet"))
}

pub fn enter_for_ports(_: u64, _: &[u16]) -> Result<(), SandboxError> {
    enter_closed()
}

pub fn enter_for_downloads(_: u64) -> Result<(), SandboxError> {
    enter_closed()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Stamp {
    created: u128,
    changed: u128,
    size: u64,
}

impl Stamp {
    pub fn of(path: &Path) -> Option<Self> {
        let found = std::fs::metadata(path).ok().filter(std::fs::Metadata::is_file)?;
        let since = |time: io::Result<SystemTime>| time.ok()?.duration_since(UNIX_EPOCH).ok().map(|time| time.as_nanos());
        Some(Self { created: since(found.created()).unwrap_or(0), changed: since(found.modified())?, size: found.len() })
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

#[derive(Debug)]
pub struct Watching(Never);

impl Watching {
    pub fn start() -> io::Result<Self> {
        unsupported()
    }

    pub fn follow(&self, _: &[Watched]) -> io::Result<()> {
        match self.0 {}
    }

    pub fn next(&self) -> Option<Watched> {
        match self.0 {}
    }
}

fn kinds_of(filter: &str) -> Vec<String> {
    let mut kinds: Vec<String> = filter.split_whitespace().filter_map(|kind| kind.strip_prefix("*.")).map(str::to_ascii_lowercase).collect();
    kinds.retain(|kind| kind.bytes().all(|byte| byte.is_ascii_alphanumeric()));
    kinds.sort();
    kinds.dedup();
    kinds
}

pub fn follow_appearance(tell: &mut dyn FnMut(Appearance) -> bool) {
    let mut told = None;
    loop {
        let is_dark = system::is_dark();
        if told != Some(is_dark) && !tell(Appearance::Dark(is_dark)) {
            return;
        }
        told = Some(is_dark);
        std::thread::sleep(LOOK_AGAIN);
    }
}

pub fn installed_program() -> io::Result<PathBuf> {
    std::env::current_exe()
}

fn is_file_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 200 && !name.starts_with(['.', '-']) && !name.chars().any(|letter| letter.is_control() || r#"/\:*?"<>|"#.contains(letter))
}

fn place_print(prints: &Path, file: File, name: &str) -> io::Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(prints)?;
    for entry in std::fs::read_dir(prints)?.flatten() {
        let age = entry.metadata().and_then(|found| found.modified()).ok().and_then(|time| time.elapsed().ok());
        if age.is_some_and(|age| age > KEPT_PRINTS) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
    let folder = prints.join(format!("{now}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir(&folder)?;
    let found = file.metadata()?;
    if !found.is_file() || found.len() > LARGEST_PRINT {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let path = folder.join(name);
    let mut target = File::create_new(&path)?;
    io::copy(&mut io::Read::take(file, LARGEST_PRINT), &mut target)?;
    target.sync_all()?;
    Ok(path)
}

fn launch(identifier: &str, file: File, name: &str) -> Handed {
    let failed = |reason: String| Handed::Failed { reason };
    if !is_file_name(name) {
        return failed("this name is not allowed".into());
    }
    let Some(official) = official(identifier) else { return Handed::Missing };
    let prints = std::env::temp_dir().join("3dy-to-print");
    let started = place_print(&prints, file, name).and_then(|path| Command::new(&official.program).arg(path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn());
    let mut child = match started {
        Ok(child) => child,
        Err(error) => return failed(error.to_string()),
    };
    let since = Instant::now();
    while since.elapsed() < FAILS_WITHIN {
        if let Ok(Some(status)) = child.try_wait()
            && !status.success()
        {
            return failed(format!("the program ended: {status}"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::spawn(move || child.wait());
    Handed::Unconfirmed
}

pub fn hand_to_program(identifier: &str, file: File, name: &str, tell: &mut dyn FnMut(Handed)) {
    tell(Handed::Opening);
    tell(launch(identifier, file, name));
}

pub fn open_program(identifier: &str, file: File, name: &str) -> Result<(), String> {
    match launch(identifier, file, name) {
        Handed::Failed { reason } => Err(reason),
        Handed::Missing => Err("the program is not installed".into()),
        _ => Ok(()),
    }
}

pub fn open_page(address: &str) -> bool {
    let is_plain = address.starts_with("https://") && address.bytes().all(|byte| byte.is_ascii_graphic() && byte != b'"');
    is_plain && system::open_page(address)
}

pub fn open_page_of(identifier: &str) -> bool {
    crate::common::page_of(identifier).is_some_and(open_page)
}

pub fn reopen(files: &[PathBuf], links: &[String]) -> io::Result<()> {
    let is_link = |link: &String| LINK_STARTS.iter().any(|start| link.starts_with(start));
    if !files.iter().all(|file| file.is_absolute()) || !links.iter().all(is_link) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Command::new(installed_program()?).args(files).args(links).stdin(Stdio::null()).stdout(Stdio::null()).spawn().map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_kinds_names_and_pages_pass() {
        assert_eq!(kinds_of("*.3mf *.STL *.stl *.a\"b x"), ["3mf", "stl"]);
        assert!(is_file_name("Dog 1.gcode.3mf"));
        assert!(["", "../a", "a\\b", "-a", "a:b", "a\nb"].iter().all(|name| !is_file_name(name)));
        assert!(!open_page("file:///etc/passwd") && !open_page("https://a b") && !open_page("https://a\"&calc"));
        assert!(reopen(&["--serve".into()], &[]).is_err() && reopen(&[], &["--help".into()]).is_err());
    }

    #[test]
    fn it_does_not_start_without_protection_unless_told() {
        assert!(std::env::var_os(ALLOWED).is_some() || start(&[]).is_err() && enter(&[], false).is_err());
    }

    #[test]
    fn the_time_and_the_free_memory_are_known() {
        assert!(local_time(1_798_000_000).is_some_and(|text| text.starts_with("2026-12-2") && text.len() == 16));
        assert!(free_memory().is_some_and(|free| free > 64 << 20));
    }

    #[test]
    fn a_changed_file_has_another_stamp() {
        let path = std::env::temp_dir().join(format!("3dy-stamp-{}", std::process::id()));
        std::fs::write(&path, "a").expect("written");
        let first = Stamp::of(&path);
        std::fs::write(&path, "ab").expect("written");
        assert!(first.is_some() && first != Stamp::of(&path));
        std::fs::remove_file(path).expect("removed");
    }
}
