use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::common::{SandboxError, Work};
pub use crate::common::{Appearance, Chosen, Handed, Notified};
use crate::handles::Owned;

#[cfg(target_os = "macos")]
#[path = "mac.rs"]
mod system;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;

pub use system::{Group, free_memory, language, local_time, room_on_screen, official, use_folders_of_this_system};

#[cfg(windows)]
const MOST_MEMORY_ALONE: u64 = 1536 << 20;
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

#[cfg(not(windows))]
#[derive(Debug)]
enum Never {}

#[cfg(windows)]
mod channel;
#[cfg(windows)]
pub use channel::{Link, bridge};
#[cfg(windows)]
pub mod files;
#[cfg(windows)]
mod locked;
#[cfg(windows)]
pub mod settings;
#[cfg(windows)]
pub use locked::{Alone, Reach, enter, enter_closed, enter_for_downloads, forget_containers, is_inside, run_inside, start, start_role};
#[cfg(windows)]
use crate::helper::{Errand, helper};
#[cfg(not(windows))]
mod no_channel;
#[cfg(not(windows))]
mod no_helper;
#[cfg(not(windows))]
pub use {
    no_channel::Link,
    no_helper::{Helper, Replacement, Watching, enter, enter_closed, enter_for_downloads, helper, start, start_alone},
};

pub fn serve(_: Owned, _: Box<dyn Work>) -> io::Result<()> {
    unsupported()
}

#[cfg(windows)]
pub fn start_alone(role: &str) -> io::Result<(Alone, Link)> {
    start_role(&std::env::current_exe()?, role, Reach::Internet, MOST_MEMORY_ALONE)
}

pub fn enter_for_ports(_: u64, _: &[u16]) -> Result<(), SandboxError> {
    Err(SandboxError::Leaks("this system has no program for this"))
}

fn kinds_of(filter: &str) -> Vec<String> {
    let mut kinds: Vec<String> = filter.split_whitespace().filter_map(|kind| kind.strip_prefix("*.")).map(str::to_ascii_lowercase).collect();
    kinds.retain(|kind| kind.bytes().all(|byte| byte.is_ascii_alphanumeric()));
    kinds.sort();
    kinds.dedup();
    kinds
}

pub fn choose_open(folder: &Path, kinds: &str) -> Chosen {
    #[cfg(windows)]
    if let Some(helper) = helper() {
        return helper.answer(&Errand::ChooseOpen { folder: folder.into(), kinds: kinds.into() }).unwrap_or(Chosen::Unavailable);
    }
    system::choose_open(folder, kinds)
}

pub fn choose_save(suggested: &Path, kinds: &str) -> Chosen {
    #[cfg(windows)]
    if let Some(helper) = helper() {
        return helper.answer(&Errand::ChooseSave { suggested: suggested.into(), kinds: kinds.into() }).unwrap_or(Chosen::Unavailable);
    }
    system::choose_save(suggested, kinds)
}

pub fn notify(notified: &Notified) -> bool {
    #[cfg(windows)]
    if let Some(helper) = helper() {
        return helper.answer(&Errand::Notify(notified.clone())).unwrap_or(false);
    }
    system::notify(notified)
}

pub fn stays_when_closed() -> bool {
    true
}

pub fn raise_window(_: &str) -> bool {
    false
}

pub fn follow_appearance(tell: &mut dyn FnMut(Appearance) -> bool) {
    #[cfg(windows)]
    if let Some(helper) = helper() {
        let Ok(link) = helper.ask(&Errand::Appearance, None) else { return };
        while let Ok(Some((change, _))) = link.receive() {
            if !tell(change) {
                return;
            }
        }
        return;
    }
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
    #[cfg(windows)]
    if let Some(helper) = helper() {
        let Ok(link) = helper.ask(&Errand::HandToProgram { program: identifier.into(), name: name.into() }, Some(file.into())) else { return };
        while let Ok(Some((step, _))) = link.receive::<Handed>() {
            let is_last = step.is_last();
            tell(step);
            if is_last {
                return;
            }
        }
        return tell(Handed::Unconfirmed);
    }
    tell(Handed::Opening);
    tell(launch(identifier, file, name));
}

pub fn open_program(identifier: &str, file: File, name: &str) -> Result<(), String> {
    #[cfg(windows)]
    if let Some(helper) = helper() {
        let link = helper.ask(&Errand::OpenProgram { program: identifier.into(), name: name.into() }, Some(file.into())).map_err(|error| error.to_string())?;
        return link.receive().map_err(|error| error.to_string())?.map_or_else(|| Err("the helper ended".into()), |(answer, _)| answer);
    }
    match launch(identifier, file, name) {
        Handed::Failed { reason } => Err(reason),
        Handed::Missing => Err("the program is not installed".into()),
        Handed::AlreadyOpen => Err("the program is already open".into()),
        _ => Ok(()),
    }
}

pub fn open_page(address: &str) -> bool {
    let is_plain = address.starts_with("https://") && address.bytes().all(|byte| byte.is_ascii_graphic() && byte != b'"');
    is_plain && system::open_page(address)
}

pub fn open_page_of(identifier: &str) -> bool {
    #[cfg(windows)]
    if let Some(helper) = helper() {
        return helper.answer(&Errand::PageOf { program: identifier.into() }).unwrap_or(false);
    }
    crate::common::page_of(identifier).is_some_and(open_page)
}

pub fn reopen(files: &[PathBuf], links: &[String]) -> io::Result<()> {
    #[cfg(windows)]
    if let Some(helper) = helper() {
        return if helper.answer(&Errand::Reopen { files: files.into(), links: links.into() })? { Ok(()) } else { Err(io::ErrorKind::PermissionDenied.into()) };
    }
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
    fn the_time_and_the_free_memory_are_known() {
        assert!(local_time(1_798_000_000).is_some_and(|text| text.starts_with("2026-12-2") && text.len() == 16));
        assert!(language().is_none_or(|name| name.len() >= 2 && !name.contains(char::is_whitespace)));
        assert!(free_memory().is_some_and(|free| free > 64 << 20));
    }
}
