use std::fmt;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::engine::{Cancel, Progress};
use crate::lock::{Held, Locks};
use crate::scope;

const LEAST_MEMORY: u64 = 6 << 30;
const LEAST_WHILE_RUNNING: u64 = 2 << 30;
const LEAST_DISK: u64 = 10 << 30;
const SAMPLE: Duration = Duration::from_millis(300);
const MOST_BUSY: f64 = 0.6;
const MOST_MEMORY_PRESSURE: f64 = 5.0;
const MOST_DISK_PRESSURE: f64 = 25.0;
const GAME_MARKS: [&str; 3] = ["SteamLaunch", "gamescope", "gamemoderun"];

#[derive(Clone, Debug, PartialEq)]
pub enum NotNow {
    SwitchedOff,
    Unsupported { reason: String },
    AlreadySlicing,
    HeavyTool,
    LowMemory { available: u64 },
    LowDisk { available: u64 },
    Busy { percent: u8 },
    Game,
    Battery,
}

impl fmt::Display for NotNow {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SwitchedOff => formatter.write_str("switched off"),
            Self::Unsupported { reason } => write!(formatter, "not supported: {reason}"),
            Self::AlreadySlicing => formatter.write_str("another slice is running"),
            Self::HeavyTool => formatter.write_str("another heavy tool is running"),
            Self::LowMemory { available } => write!(formatter, "only {} MB of memory free", available >> 20),
            Self::LowDisk { available } => write!(formatter, "only {} MB of disk free", available >> 20),
            Self::Busy { percent } => write!(formatter, "the computer is {percent}% busy"),
            Self::Game => formatter.write_str("a game is running"),
            Self::Battery => formatter.write_str("running on battery"),
        }
    }
}

#[derive(Default)]
struct Shared {
    is_promoted: AtomicBool,
    latest: Mutex<Option<Progress>>,
}

#[derive(Clone, Default)]
pub struct Quiet {
    pub cancel: Cancel,
    shared: Arc<Shared>,
}

impl Quiet {
    pub fn promote(&self) {
        self.shared.is_promoted.store(true, Ordering::Release);
    }

    pub fn is_promoted(&self) -> bool {
        self.shared.is_promoted.load(Ordering::Acquire)
    }

    pub fn latest(&self) -> Option<Progress> {
        self.shared.latest.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub(crate) fn tell(&self, progress: Progress) {
        *self.shared.latest.lock().unwrap_or_else(PoisonError::into_inner) = Some(progress);
    }
}

pub(crate) struct Watch<'a> {
    pub quiet: &'a Quiet,
    pub locks: &'a Locks,
    pub is_allowed: &'a AtomicBool,
    pub looked: Mutex<Instant>,
    pub held: Mutex<Option<Held>>,
}

impl Watch<'_> {
    pub fn check(&self) -> Result<(), NotNow> {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        if held.is_some() {
            return Ok(());
        }
        if self.quiet.is_promoted() {
            *held = Some(self.locks.take_now().ok_or(NotNow::HeavyTool)?);
            return Ok(());
        }
        if !self.is_allowed.load(Ordering::Acquire) {
            return Err(NotNow::SwitchedOff);
        }
        let mut looked = self.looked.lock().unwrap_or_else(PoisonError::into_inner);
        if looked.elapsed() < Duration::from_secs(1) {
            return Ok(());
        }
        *looked = Instant::now();
        if !self.locks.are_free() {
            return Err(NotNow::HeavyTool);
        }
        interruption()
    }
}

fn interruption() -> Result<(), NotNow> {
    if let Some(available) = scope::available_memory().filter(|available| *available < LEAST_WHILE_RUNNING) {
        return Err(NotNow::LowMemory { available });
    }
    if is_on_battery(Path::new("/sys/class/power_supply")) {
        return Err(NotNow::Battery);
    }
    if is_game_running() { Err(NotNow::Game) } else { Ok(()) }
}

pub(crate) fn is_good_moment(locks: &Locks, folder: &Path) -> Result<(), NotNow> {
    if !locks.are_free() {
        return Err(NotNow::HeavyTool);
    }
    if let Some(available) = scope::available_memory().filter(|available| *available < LEAST_MEMORY) {
        return Err(NotNow::LowMemory { available });
    }
    if let Ok(space) = rustix::fs::statvfs(folder) {
        let available = space.f_bavail.saturating_mul(space.f_frsize);
        if available < LEAST_DISK {
            return Err(NotNow::LowDisk { available });
        }
    }
    interruption()?;
    let before = processor_times();
    std::thread::sleep(SAMPLE);
    let busy = before.zip(processor_times()).map_or(0.0, |(before, after)| busy_share(before, after));
    let is_pressed = pressure("memory") > MOST_MEMORY_PRESSURE || pressure("io") > MOST_DISK_PRESSURE;
    if busy > MOST_BUSY || is_pressed { Err(NotNow::Busy { percent: (busy * 100.0) as u8 }) } else { Ok(()) }
}

fn processor_times() -> Option<(u64, u64)> {
    let text = fs::read_to_string("/proc/stat").ok()?;
    let numbers: Vec<u64> = text.lines().next()?.split_whitespace().skip(1).take(8).filter_map(|word| word.parse().ok()).collect();
    let idle = numbers.get(3)? + numbers.get(4)?;
    Some((numbers.iter().sum(), idle))
}

fn busy_share((total_before, idle_before): (u64, u64), (total, idle): (u64, u64)) -> f64 {
    let (total, idle) = (total.saturating_sub(total_before), idle.saturating_sub(idle_before));
    if total == 0 { 0.0 } else { 1.0 - idle as f64 / total as f64 }
}

fn pressure(kind: &str) -> f64 {
    let text = fs::read_to_string(format!("/proc/pressure/{kind}")).unwrap_or_default();
    let average = text.lines().next().and_then(|line| line.split("avg10=").nth(1)?.split(' ').next()?.parse().ok());
    average.unwrap_or(0.0)
}

fn is_on_battery(folder: &Path) -> bool {
    let supplies = fs::read_dir(folder).into_iter().flatten().flatten();
    let is_unplugged = |path: &Path| {
        let read = |name: &str| fs::read_to_string(path.join(name)).unwrap_or_default().trim().to_owned();
        (read("type") == "Mains").then(|| read("online") == "0")
    };
    let mains: Vec<bool> = supplies.filter_map(|supply| is_unplugged(&supply.path())).collect();
    !mains.is_empty() && mains.into_iter().all(|is_unplugged| is_unplugged)
}

fn is_game_running() -> bool {
    let processes = fs::read_dir("/proc").into_iter().flatten().flatten();
    let is_process = |entry: &fs::DirEntry| entry.file_name().to_string_lossy().bytes().all(|byte| byte.is_ascii_digit());
    processes.filter(is_process).any(|entry| {
        let line = fs::read(entry.path().join("cmdline")).unwrap_or_default();
        line.split(|byte| *byte == 0).take(6).any(|word| {
            GAME_MARKS.iter().any(|mark| word.rsplit(|byte| *byte == b'/').next() == Some(mark.as_bytes()))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_load_and_power() {
        assert_eq!(busy_share((100, 50), (200, 75)), 0.75);
        assert_eq!(busy_share((100, 50), (100, 50)), 0.0);
        let folder = std::env::temp_dir().join(format!("slicer-power-{}", std::process::id()));
        for (name, kind, online) in [("AC", "Mains", "0"), ("BAT0", "Battery", "1")] {
            fs::create_dir_all(folder.join(name)).expect("folder");
            fs::write(folder.join(name).join("type"), kind).expect("type");
            fs::write(folder.join(name).join("online"), online).expect("online");
        }
        assert!(is_on_battery(&folder));
        fs::write(folder.join("AC/online"), "1\n").expect("online");
        assert!(!is_on_battery(&folder));
        fs::remove_dir_all(folder.join("AC")).expect("removed");
        assert!(!is_on_battery(&folder));
        fs::remove_dir_all(folder).expect("removed");
    }
}
