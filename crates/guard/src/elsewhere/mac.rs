#![allow(unsafe_code)]

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use super::{Chosen, Notified, Official, kinds_of};

const PROGRAMS: [(&str, &str, &str); 2] =
    [("com.bambulab.BambuStudio", "BambuStudio", "BambuStudio"), ("com.anycubic.AnycubicSlicer", "AnycubicSlicerNext", "AnycubicSlicerNext")];

pub fn use_folders_of_this_system() {}

pub fn language() -> Option<String> {
    let told = std::process::Command::new("/usr/bin/defaults").args(["read", "-g", "AppleLanguages"]).output().ok()?;
    first_quoted(&String::from_utf8_lossy(&told.stdout))
}

fn first_quoted(text: &str) -> Option<String> {
    text.split('"').nth(1).filter(|name| !name.is_empty()).map(str::to_owned)
}

pub fn room_on_screen() -> Option<[f32; 2]> {
    None
}

pub fn official(identifier: &str) -> Option<Official> {
    let (_, name, settings) = PROGRAMS.into_iter().find(|(known, ..)| *known == identifier)?;
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let folders = [Some(PathBuf::from("/Applications")), home.as_ref().map(|home| home.join("Applications"))];
    let inside = folders.into_iter().flatten().map(|folder| folder.join(format!("{name}.app/Contents"))).find(|inside| inside.join("MacOS").join(name).is_file())?;
    let updated = home.map(|home| home.join("Library/Application Support").join(settings).join("system")).filter(|folder| folder.is_dir());
    Some(Official { program: inside.join("MacOS").join(name), profiles: inside.join("Resources/profiles"), updated_profiles: updated })
}

fn script(lines: &[&str], arguments: &[&str]) -> io::Result<std::process::Output> {
    let mut command = Command::new("/usr/bin/osascript");
    for line in lines {
        command.args(["-e", line]);
    }
    command.arg("--").args(arguments).stdin(Stdio::null()).output()
}

fn chosen(answer: io::Result<std::process::Output>) -> Chosen {
    let Ok(answer) = answer else { return Chosen::Unavailable };
    let path = String::from_utf8_lossy(&answer.stdout).trim_end_matches('\n').to_owned();
    if answer.status.success() && !path.is_empty() {
        return Chosen::File(path.into());
    }
    if String::from_utf8_lossy(&answer.stderr).contains("-128") { Chosen::Cancelled } else { Chosen::Unavailable }
}

pub fn choose_open(folder: &Path, kinds: &str) -> Chosen {
    let kinds: Vec<String> = kinds_of(kinds).into_iter().map(|kind| format!("\"{kind}\"")).collect();
    let ask = format!("return POSIX path of (choose file of type {{{}}} default location (POSIX file (item 1 of given)))", kinds.join(", "));
    chosen(script(&["on run given", &ask, "end run"], &[&folder.to_string_lossy()]))
}

pub fn choose_save(suggested: &Path, _: &str) -> Chosen {
    let (Some(folder), Some(name)) = (suggested.parent(), suggested.file_name()) else { return Chosen::Unavailable };
    let ask = "return POSIX path of (choose file name default name (item 2 of given) default location (POSIX file (item 1 of given)))";
    chosen(script(&["on run given", ask, "end run"], &[&folder.to_string_lossy(), &name.to_string_lossy()]))
}

pub fn notify(notified: &Notified) -> bool {
    let show = "display notification (item 2 of given) with title (item 1 of given)";
    let _ = script(&["on run given", show, "end run"], &[&notified.title, &notified.body]);
    false
}

pub fn is_dark() -> bool {
    let answer = Command::new("/usr/bin/defaults").args(["read", "-g", "AppleInterfaceStyle"]).stderr(Stdio::null()).output();
    answer.is_ok_and(|answer| answer.stdout.starts_with(b"Dark"))
}

pub fn open_page(address: &str) -> bool {
    Command::new("/usr/bin/open").arg(address).stdin(Stdio::null()).status().is_ok_and(|status| status.success())
}

pub fn free_memory() -> Option<u64> {
    let answer = Command::new("/usr/bin/vm_stat").output().ok()?;
    let text = String::from_utf8_lossy(&answer.stdout).into_owned();
    let size: u64 = text.lines().next()?.split("page size of ").nth(1)?.split(' ').next()?.parse().ok()?;
    let pages = |name: &str| text.lines().find_map(|line| line.strip_prefix(name)?.trim().trim_end_matches('.').parse::<u64>().ok()).unwrap_or(0);
    Some((pages("Pages free:") + pages("Pages inactive:") + pages("Pages speculative:") + pages("Pages purgeable:")) * size)
}

pub fn local_time(seconds: u64) -> Option<String> {
    let seconds = libc::time_t::try_from(seconds).ok()?;
    let mut told: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&seconds, &mut told) }.is_null() {
        return None;
    }
    Some(format!("{:04}-{:02}-{:02} {:02}:{:02}", told.tm_year + 1900, told.tm_mon + 1, told.tm_mday, told.tm_hour, told.tm_min))
}

#[derive(Debug)]
pub struct Group(i32);

impl Group {
    pub fn of(child: &Child, _: u64) -> io::Result<Self> {
        Ok(Self(i32::try_from(child.id()).map_err(io::Error::other)?))
    }

    pub fn peak_memory(&self) -> u64 {
        0
    }

    pub fn processor_seconds(&self) -> Option<f64> {
        let answer = Command::new("/bin/ps").args(["-o", "time=", "-p", &self.0.to_string()]).output().ok()?;
        let text = String::from_utf8_lossy(&answer.stdout).trim().to_owned();
        text.split(':').try_fold(0.0, |sum, part| Some(sum * 60.0 + part.replace(',', ".").parse::<f64>().ok()?))
    }

    pub fn kill(&self) {
        unsafe { libc::kill(-self.0, libc::SIGKILL) };
    }
}
