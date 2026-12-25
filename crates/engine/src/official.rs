use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use serde_json::Value;
use slicer_package::Package;

use crate::engine::{Engine, Output, Run};
use crate::pace::Pace;
use crate::prepare::Family;
use crate::problem::{Problem, disk};
use crate::quiet::Quiet;
use crate::scope::{Scope, available_memory};

const ORGANIC_REFUSAL: &str = "Variable layer height is not supported with Organic supports";
const TICK: Duration = Duration::from_millis(50);
const START: Duration = Duration::from_secs(20);
const KEPT_LINES: usize = 40;
const LONGEST_LINE: u64 = 1 << 16;
const SCOPE: &str = "app-flatpak-";
pub(crate) const QUIET_LOST: &str = "the quiet limit was not applied";
const LEAST_WORK: f64 = 0.05;
const LOOK: Duration = Duration::from_secs(1);
const QUIET_TIMES: u32 = 4;
const PACKAGE: &str = "sliced.gcode.3mf";
const GATE: &str = "go";
const LONGEST_RESULT: u64 = 16 << 20;
const LARGEST_OUTPUT: u64 = 2 << 30;
const SCRIPT: &str = concat!(
    "while [ ! -e \"$0/go\" ]; do sleep 0.02; done; ",
    "export LC_ALL=C.UTF-8 XDG_CONFIG_HOME=$0/config XDG_DATA_HOME=$0/data XDG_CACHE_HOME=$0/cache TMPDIR=$0/temporary; ",
    "exec \"$2\" --debug 4 --outputdir \"$0\" --slice 1 --export-3mf sliced.gcode.3mf \"$1\"",
);

#[derive(Clone, Copy, Debug)]
struct Application {
    family: Family,
    identifier: &'static str,
    program: &'static str,
    libraries: Option<&'static str>,
}

const APPLICATIONS: [Application; 2] = [
    Application {
        family: Family::KobraX,
        identifier: "com.anycubic.AnycubicSlicer",
        program: "AnycubicSlicerNext",
        libraries: Some("/app/lib"),
    },
    Application { family: Family::A1Mini, identifier: "com.bambulab.BambuStudio", program: "bambu-studio", libraries: None },
];

#[derive(Clone, Debug)]
pub struct OfficialEngines {
    roots: Vec<PathBuf>,
}

impl OfficialEngines {
    pub fn installed() -> Self {
        let home = std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share/flatpak"));
        Self { roots: home.into_iter().chain([PathBuf::from("/var/lib/flatpak")]).collect() }
    }

    fn find(&self, family: Family) -> Result<(Application, PathBuf), Problem> {
        let missing = Problem::EngineMissing { family };
        let application = APPLICATIONS.into_iter().find(|known| known.family == family).ok_or(missing.clone())?;
        let mut folders = self.roots.iter().map(|root| root.join("app").join(application.identifier).join("current/active"));
        let folder = folders.find(|folder| folder.join("files/bin").join(application.program).exists()).ok_or(missing)?;
        Ok((application, folder))
    }
}

impl Engine for OfficialEngines {
    fn version(&self, family: Family) -> Result<String, Problem> {
        let (application, folder) = self.find(family)?;
        let folder = fs::canonicalize(&folder).map_err(|_| Problem::EngineMissing { family })?;
        let commit = folder.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        Ok(format!("{} {}", application.program, &commit[..commit.len().min(12)]))
    }

    fn slice(&self, run: Run) -> Result<Output, Problem> {
        if let Some(helper) = slicer_guard::helper() {
            return crate::helped::slice(helper, run);
        }
        let (application, _) = self.find(run.family)?;
        let folder = fs::canonicalize(run.folder).map_err(disk)?;
        let input = fs::canonicalize(run.input).map_err(disk)?;
        for name in ["config", "data", "cache", "temporary"] {
            fs::create_dir_all(folder.join(name)).map_err(disk)?;
        }
        let mut command = guarded(run.limits.threads);
        command
            .args(["flatpak", "run", "--sandbox", "--die-with-parent", "--no-session-bus", "--unshare=network"])
            .args(["--nosocket=x11", "--nosocket=wayland", "--nosocket=fallback-x11", "--nodevice=all"])
            .arg(format!("--filesystem={}", folder.display()));
        if let Some(libraries) = application.libraries {
            command.arg(format!("--env=LD_LIBRARY_PATH={libraries}"));
        }
        command
            .args(["--command=sh", application.identifier, "-c", SCRIPT])
            .args([&folder, &input])
            .arg(format!("/app/bin/{}", application.program));
        run_process(command, &folder, run)
    }
}

pub(crate) fn guarded(threads: Option<usize>) -> Command {
    let mut command = Command::new("setpriv");
    command.args(["--pdeathsig", "KILL", "--"]);
    if let Some(threads) = threads {
        command.args(["taskset", "-c", &format!("0-{}", threads.max(1) - 1)]);
    }
    command
}

struct Tree {
    child: Child,
    is_done: bool,
}

impl Tree {
    fn kill(&mut self) {
        if self.is_done {
            return;
        }
        if let Some(group) = i32::try_from(self.child.id()).ok().and_then(rustix::process::Pid::from_raw) {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.is_done = true;
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        self.kill();
    }
}

fn lines(input: impl Read + Send + 'static, output: Sender<String>) {
    std::thread::spawn(move || {
        let mut input = BufReader::new(input);
        let mut line = Vec::new();
        loop {
            line.clear();
            match input.by_ref().take(LONGEST_LINE).read_until(b'\n', &mut line) {
                Ok(count) if count > 0 => {
                    if output.send(String::from_utf8_lossy(&line).trim_end().to_owned()).is_err() {
                        break;
                    }
                }
                _ => break,
            }
        }
    });
}

fn run_process(mut command: Command, folder: &Path, run: Run) -> Result<Output, Problem> {
    let Run { limits, cancel, quiet, check, progress, .. } = run;
    let available = available_memory().unwrap_or(u64::MAX);
    let memory = limits.memory.min(available.saturating_sub(limits.keep_free));
    if memory < limits.least_memory.min(limits.memory) {
        return Err(Problem::NotEnoughMemory { needed: limits.least_memory + limits.keep_free, available });
    }
    cancel.check()?;
    let started = Instant::now();
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .current_dir(folder)
        .process_group(0)
        .spawn()
        .map_err(|error| Problem::NoProtection { reason: error.to_string() })?;
    let mut tree = Tree { child, is_done: false };
    let (sender, receiver) = channel();
    if let (Some(output), Some(errors)) = (tree.child.stdout.take(), tree.child.stderr.take()) {
        lines(output, sender.clone());
        lines(errors, sender);
    }
    let mut log = Log::default();
    let group = loop {
        if let Some(group) = Scope::of(tree.child.id(), SCOPE) {
            break group;
        }
        cancel.check()?;
        if tree.child.try_wait().map_err(disk)?.is_some() || started.elapsed() > START {
            tree.kill();
            log.drain(&receiver, &mut Pace::new(started));
            return Err(Problem::NoProtection { reason: format!("the engine did not start: {}", log.tail()) });
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    if !group.limit_memory(memory) {
        return Err(Problem::NoProtection { reason: "the memory limit was not applied".into() });
    }
    let mut is_quiet = quiet.is_some_and(|quiet| !quiet.is_promoted());
    if is_quiet && !group.quiet_down() {
        return Err(Problem::NoProtection { reason: QUIET_LOST.into() });
    }
    fs::write(folder.join(GATE), b"").map_err(disk)?;

    let (mut peak, mut kills) = (0, 0);
    let mut pace = Pace::new(Instant::now());
    let mut clock = Instant::now();
    let mut looked = Instant::now();
    let (mut worked, mut worked_at) = (0.0, Instant::now());
    let status = loop {
        match receiver.recv_timeout(TICK) {
            Ok(line) => log.line(line, &mut pace),
            Err(RecvTimeoutError::Disconnected) => std::thread::sleep(TICK),
            Err(RecvTimeoutError::Timeout) => {}
        }
        log.drain(&receiver, &mut pace);
        peak = group.number("memory.peak").unwrap_or(0).max(peak);
        kills = group.kills().max(kills);
        if kills > 0 {
            return Err(Problem::OutOfMemory { limit: memory });
        }
        cancel.check()?;
        check()?;
        let now = Instant::now();
        if let Some(step) = pace.step(now) {
            progress(step);
        }
        if is_quiet && quiet.is_some_and(Quiet::is_promoted) && group.speed_up() {
            (is_quiet, clock, worked_at) = (false, now, now);
        }
        if looked.elapsed() > LOOK {
            looked = now;
            let seconds = group.processor_seconds().unwrap_or(worked);
            if seconds > worked + LEAST_WORK {
                (worked, worked_at) = (seconds, now);
            }
            if is_quiet && group.exists() && !group.is_quiet() && tree.child.try_wait().map_err(disk)?.is_none() {
                return Err(Problem::NoProtection { reason: QUIET_LOST.into() });
            }
        }
        let time = if is_quiet { limits.time * QUIET_TIMES } else { limits.time };
        if clock.elapsed() > time || !is_quiet && worked_at.elapsed() > limits.stall {
            return Err(Problem::TimedOut { seconds: clock.elapsed().as_secs() });
        }
        if let Some(status) = tree.child.try_wait().map_err(disk)? {
            tree.is_done = true;
            break status;
        }
    };
    std::thread::sleep(Duration::from_millis(10));
    log.drain(&receiver, &mut pace);
    let result: Option<Value> =
        own_file(&folder.join("result.json"), LONGEST_RESULT).and_then(|path| fs::read(path).ok()).and_then(|bytes| serde_json::from_slice(&bytes).ok());
    if let Some(problem) = failure(status, result.as_ref(), &log, memory) {
        return Err(problem);
    }
    let Some(gcode) = own_file(&folder.join("plate_1.gcode"), LARGEST_OUTPUT) else {
        return Err(Problem::BadResult { reason: "there is no G-code".into() });
    };
    let package = own_file(&folder.join(PACKAGE), LARGEST_OUTPUT);
    Ok(Output {
        gcode,
        grams: package.as_deref().and_then(weight),
        package,
        notes: notes(result.as_ref()),
        seconds: started.elapsed().as_secs_f64(),
        peak_memory: peak,
    })
}

fn own_file(path: &Path, largest: u64) -> Option<PathBuf> {
    let found = fs::symlink_metadata(path).ok()?;
    (found.is_file() && found.len() <= largest).then(|| path.to_path_buf())
}

fn weight(package: &Path) -> Option<f64> {
    let bytes = Package::read(package).ok()?.bytes("Metadata/slice_info.config").ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let line = text.lines().find(|line| line.contains("key=\"weight\""))?;
    line.split("value=\"").nth(1)?.split('"').next()?.parse().ok().filter(|weight| *weight > 0.0)
}

fn notes(result: Option<&Value>) -> Vec<String> {
    let Some(result) = result else { return Vec::new() };
    let plates = result["sliced_plates"].as_array().into_iter().flatten();
    let texts = plates.filter_map(|plate| plate["warning_message"].as_str());
    texts.filter(|text| !text.is_empty()).map(str::to_owned).collect()
}

#[derive(Default)]
struct Log {
    kept: VecDeque<String>,
}

impl Log {
    fn drain(&mut self, receiver: &Receiver<String>, pace: &mut Pace) {
        while let Ok(line) = receiver.try_recv() {
            self.line(line, pace);
        }
    }

    fn line(&mut self, line: String, pace: &mut Pace) {
        if let Some((percent, layer)) = status(&line) {
            pace.stage(percent, layer);
            return;
        }
        let is_noise = ["] [debug]", "] [info]", "] [trace]"].iter().any(|level| line.contains(level));
        if !is_noise && !line.trim().is_empty() {
            if self.kept.len() == KEPT_LINES {
                self.kept.pop_front();
            }
            self.kept.push_back(line);
        }
    }

    fn tail(&self) -> String {
        self.kept.iter().map(String::as_str).collect::<Vec<_>>().join("\n")
    }

    fn after(&self, start: &str) -> String {
        let found = self.kept.iter().skip_while(|line| !line.contains(start)).skip(1);
        let lines = found.take_while(|line| !line.contains("found error")).map(|line| line.trim());
        lines.collect::<Vec<_>>().join("; ")
    }
}

fn status(line: &str) -> Option<(Option<u8>, Option<u32>)> {
    let (_, rest) = line.split_once("default_status_callback")?.1.split_once("percent=")?;
    let (percent, rest) = rest.split_once(',')?;
    let percent = percent.trim().parse::<i32>().ok().filter(|percent| (0..=100).contains(percent)).map(|percent| percent as u8);
    let layer = rest.split_once(": layer ").and_then(|(_, rest)| {
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        digits.parse().ok()
    });
    Some((percent, layer))
}

fn failure(status: ExitStatus, result: Option<&Value>, log: &Log, limit: u64) -> Option<Problem> {
    let code = result.and_then(|result| result["return_code"].as_i64()).map(|code| code as i32);
    if status.success() && code.unwrap_or(0) == 0 {
        return None;
    }
    let signal = status.signal().or_else(|| status.code().filter(|code| *code > 128 && *code < 154).map(|code| code - 128));
    let details = || {
        let said = result.and_then(|result| result["error_string"].as_str()).unwrap_or_default();
        [said, &log.tail()].join("\n").trim().to_owned()
    };
    let code = code.filter(|code| *code != 0).or_else(|| status.code().filter(|code| *code >= 154).map(|code| code - 256));
    let Some(code) = code else {
        let is_full = matches!(signal, Some(9 | 15));
        return Some(if is_full { Problem::OutOfMemory { limit } } else { Problem::Crashed { code: status.code(), details: details() } });
    };
    Some(match code {
        -14 => Problem::OutOfMemory { limit },
        -18 => Problem::SettingsRefused { details: log.after("Param values in 3mf/config error") },
        -50 | -60 => Problem::EmptyPlate,
        -52 => Problem::OutsidePlate { pieces: Vec::new() },
        -61 => Problem::PlateTypeUnsuitable,
        -62 => Problem::TemperaturesDiffer,
        -63 | -64 => Problem::PiecesCollide,
        -65 => Problem::SpiralImpossible,
        -58 => Problem::TimedOut { seconds: 0 },
        -100 => Problem::NothingInLayers { details: said(log, result) },
        -101 => Problem::TowerCollides,
        -102 | -104 => Problem::Unreachable,
        _ if log.kept.iter().any(|line| line.contains(ORGANIC_REFUSAL)) => Problem::LayersNeedOtherSupport,
        code => Problem::Failed { code, details: details() },
    })
}

fn said(log: &Log, result: Option<&Value>) -> String {
    let own = result.and_then(|result| result["error_string"].as_str()).unwrap_or_default();
    let line = log.kept.iter().rev().find(|line| !line.starts_with('[') && !line.contains("found error"));
    line.map_or(own, String::as_str).trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_progress_from_the_log() {
        let line = "[t] [0x1] [debug]   default_status_callback: percent=80, warning_step=-1, message=Generating G-code: layer 12, message_type=0";
        assert_eq!(status(line), Some((Some(80), Some(12))));
        let line = "[t] [0x1] [debug]   [BambuStudio.cpp:464 default_status_callback] percent=5, warning_step=-1, message=Slicing mesh, message_type=0";
        assert_eq!(status(line), Some((Some(5), None)));
        assert_eq!(status("[t] default_status_callback: percent=-1, warning_step=3, message=x"), Some((None, None)));
        assert_eq!(status("other"), None);
    }

    #[test]
    fn only_plain_files_of_the_engine_are_used() {
        let folder = std::env::temp_dir().join(format!("slicer-own-file-{}", std::process::id()));
        fs::create_dir_all(&folder).expect("folder");
        let (plain, link) = (folder.join("plain"), folder.join("link"));
        fs::write(&plain, "G1").expect("written");
        std::os::unix::fs::symlink(&plain, &link).expect("linked");
        assert_eq!(own_file(&plain, 10), Some(plain.clone()));
        assert_eq!([own_file(&plain, 1), own_file(&link, 10), own_file(&folder, 1 << 20)], [None, None, None]);
        fs::remove_dir_all(folder).expect("removed");
    }

    #[test]
    fn variable_layers_with_organic_support_are_named() {
        let mut log = Log::default();
        for line in ["plate 1's got error when validate: Variable layer height is not supported with Organic supports.", "run found error, return -51, exit..."] {
            log.line(line.into(), &mut Pace::new(Instant::now()));
        }
        let refused = |log: &Log| failure(ExitStatus::from_raw(205 << 8), Some(&serde_json::json!({ "return_code": -51 })), log, 100);
        assert_eq!(refused(&log), Some(Problem::LayersNeedOtherSupport));
        assert!(matches!(refused(&Log::default()), Some(Problem::Failed { code: -51, .. })));
    }

    #[test]
    fn engine_codes_become_causes() {
        let mut log = Log::default();
        for line in ["Param values in 3mf/config error: ", "wall_loops: -4 not in range [0, 1000]", "run found error, return -18, exit..."] {
            log.line(line.into(), &mut Pace::new(Instant::now()));
        }
        let refused = serde_json::json!({ "return_code": -18, "error_string": "Invalid" });
        let status = ExitStatus::from_raw(238 << 8);
        let found = failure(status, Some(&refused), &log, 100);
        assert_eq!(found, Some(Problem::SettingsRefused { details: "wall_loops: -4 not in range [0, 1000]".into() }));
        assert_eq!(failure(ExitStatus::from_raw(0), None, &log, 100), None);
        assert_eq!(failure(ExitStatus::from_raw(154 << 8), None, &log, 100), Some(Problem::Unreachable));
        assert_eq!(failure(ExitStatus::from_raw(9), None, &log, 100), Some(Problem::OutOfMemory { limit: 100 }));
        assert_eq!(failure(ExitStatus::from_raw(15), None, &log, 100), Some(Problem::OutOfMemory { limit: 100 }));
        assert_eq!(failure(ExitStatus::from_raw(137 << 8), None, &log, 100), Some(Problem::OutOfMemory { limit: 100 }));
        assert!(matches!(failure(ExitStatus::from_raw(134 << 8), None, &log, 100), Some(Problem::Crashed { .. })));
    }
}
