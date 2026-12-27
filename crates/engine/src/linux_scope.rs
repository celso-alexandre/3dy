use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use slicer_guard::OwnGroup;

const START: Duration = Duration::from_secs(3);
const ONE_CORE: &str = "100000 100000";

pub(crate) fn available_memory() -> Option<u64> {
    let text = fs::read_to_string("/proc/meminfo").ok()?;
    let line = text.lines().find_map(|line| line.strip_prefix("MemAvailable:"))?;
    Some(line.trim().trim_end_matches("kB").trim().parse::<u64>().ok()? * 1024)
}

pub(crate) struct Scope {
    path: PathBuf,
}

impl Scope {
    pub fn of(process: u32, start: &str) -> Option<Self> {
        let text = fs::read_to_string(format!("/proc/{process}/cgroup")).ok()?;
        let path = text.lines().find_map(|line| line.strip_prefix("0::"))?;
        let unit = path.rsplit('/').next()?;
        (unit.starts_with(start) && unit.ends_with(".scope"))
            .then(|| Self { path: Path::new("/sys/fs/cgroup").join(path.trim_start_matches('/')) })
    }

    pub fn around(child: &Child, start: &str, _: u64) -> Option<Self> {
        Self::of(child.id(), start)
    }

    pub fn peak_memory(&self) -> u64 {
        self.number("memory.peak").unwrap_or(0)
    }

    fn set(&self, properties: &[&str]) -> bool {
        Command::new("systemctl")
            .args(["--user", "set-property", "--runtime"])
            .arg(self.path.file_name().unwrap_or_default())
            .args(properties)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    fn text(&self, file: &str) -> Option<String> {
        Some(fs::read_to_string(self.path.join(file)).ok()?.trim().to_owned())
    }

    pub fn number(&self, file: &str) -> Option<u64> {
        self.text(file)?.parse().ok()
    }

    pub fn exists(&self) -> bool {
        self.path.exists()
    }

    pub fn limit_memory(&self, memory: u64) -> bool {
        self.set(&[&format!("MemoryMax={memory}"), &format!("MemorySwapMax={}", memory / 8)])
            && self.number("memory.max") == Some(memory / 4096 * 4096)
    }

    pub fn quiet_down(&self) -> bool {
        self.set(&["CPUQuota=100%", "CPUWeight=idle", "IOWeight=1"]) && self.is_quiet()
    }

    pub fn is_quiet(&self) -> bool {
        self.text("cpu.max").as_deref() == Some(ONE_CORE) && self.text("cpu.idle").as_deref() == Some("1")
    }

    pub fn speed_up(&self) -> bool {
        self.set(&["CPUQuota=", "CPUWeight=100", "IOWeight=100"])
            && self.text("cpu.max").is_some_and(|limit| limit.starts_with("max"))
            && self.text("cpu.idle").as_deref() == Some("0")
    }

    pub fn kills(&self) -> u64 {
        let text = self.text("memory.events").unwrap_or_default();
        text.lines().find_map(|line| line.strip_prefix("oom_kill ")?.parse().ok()).unwrap_or(0)
    }

    pub fn processor_seconds(&self) -> Option<f64> {
        let text = self.text("cpu.stat")?;
        let used = text.lines().find_map(|line| line.strip_prefix("usage_usec ")?.parse::<f64>().ok())?;
        Some(used / 1e6)
    }
}

pub(crate) fn probe() -> Result<(), String> {
    slicer_guard::helper().map_or_else(probe_here, slicer_guard::Helper::support)
}

pub(crate) fn probe_here() -> Result<(), String> {
    let name = format!("3dy-probe-{}", std::process::id());
    let mut child = Command::new("setpriv")
        .args(["--pdeathsig", "KILL", "--", "systemd-run", "--user", "--scope", "--quiet", "--collect"])
        .arg(format!("--unit={name}"))
        .args(["sleep", "10"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .own_group()
        .spawn()
        .map_err(|error| format!("no scope: {error}"))?;
    let started = Instant::now();
    let result = loop {
        if let Some(scope) = Scope::of(child.id(), &name) {
            break if !scope.quiet_down() {
                Err("the limit was not applied".to_owned())
            } else if !scope.speed_up() {
                Err("the limit could not be raised again".to_owned())
            } else {
                Ok(())
            };
        }
        if child.try_wait().ok().flatten().is_some() || started.elapsed() > START {
            break Err("there is no systemd user session".to_owned());
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let _ = child.kill();
    let _ = child.wait();
    result
}
