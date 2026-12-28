use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use slicer_guard::{AsOwn, Borrowed, Helper, Link, Work};

use crate::engine::{Cancel, Engine, Limits, Output, Progress, Run};
use crate::official::OfficialEngines;
use crate::prepare::Family;
use crate::problem::{Problem, disk};
use crate::quiet::Quiet;
use crate::scope;

const SMALL_COMPUTER: &str = "THREEDY_SMALL_COMPUTER";
const SMALL_MEMORY: u64 = 1 << 30;
const TICK: Duration = Duration::from_millis(50);
const LAST_WAIT: Duration = Duration::from_secs(3);
const MOST_NOTES: usize = 32 << 10;

#[derive(Serialize, Deserialize)]
struct Order {
    family: Family,
    limits: Limits,
    is_quiet: bool,
}

#[derive(Serialize, Deserialize)]
enum Wish {
    Stop,
    Hurry,
}

#[derive(Serialize, Deserialize)]
enum News {
    Step(Progress),
    Failed(Problem),
    Done { notes: Vec<String>, grams: Option<f64>, seconds: f64, peak_memory: u64, has_package: bool },
}

fn lost(error: impl ToString) -> Problem {
    Problem::NoProtection { reason: format!("the helper: {}", error.to_string()) }
}

pub fn slice(helper: &Helper, run: Run) -> Result<Output, Problem> {
    let Run { family, input, folder, limits, cancel, quiet, check, progress } = run;
    let mut is_quiet = quiet.is_some_and(|quiet| !quiet.is_promoted());
    let order = Order { family, limits: limits.clone(), is_quiet };
    let details = serde_json::to_value(order).map_err(lost)?;
    let link = helper.slice(details, File::open(input).map_err(disk)?).map_err(lost)?;
    let stop = || {
        let _ = link.send(&Wish::Stop, &[]);
        while link.is_ready(LAST_WAIT).unwrap_or(false) && matches!(link.receive::<News>(), Ok(Some((News::Step(_), _)))) {}
    };
    loop {
        if let Err(problem) = cancel.check().and_then(|()| check()) {
            stop();
            return Err(problem);
        }
        if is_quiet && quiet.is_some_and(Quiet::is_promoted) {
            link.send(&Wish::Hurry, &[]).map_err(lost)?;
            is_quiet = false;
        }
        if !link.is_ready(TICK).map_err(lost)? {
            continue;
        }
        let (news, files) = link.receive::<News>().map_err(lost)?.ok_or_else(|| lost("it ended"))?;
        match news {
            News::Step(step) => progress(step),
            News::Failed(problem) => return Err(problem),
            News::Done { notes, grams, seconds, peak_memory, has_package } => {
                let mut files = files.into_iter().map(File::from);
                let mut keep = |name: &str| -> Result<PathBuf, Problem> {
                    let path = folder.join(name);
                    let mut file = files.next().ok_or_else(|| lost("a file is missing"))?;
                    io::copy(&mut file, &mut File::create_new(&path).map_err(disk)?).map_err(disk)?;
                    Ok(path)
                };
                let gcode = keep("plate_1.gcode")?;
                let package = has_package.then(|| keep("sliced.gcode.3mf")).transpose()?;
                return Ok(Output { gcode, package, notes, grams, seconds, peak_memory });
            }
        }
    }
}

pub struct EngineWork;

fn most() -> Limits {
    let most = Limits::default();
    if std::env::var_os(SMALL_COMPUTER).is_some() { Limits { least_memory: SMALL_MEMORY, keep_free: 0, ..most } } else { most }
}

fn within(limits: Limits, most: Limits) -> Limits {
    Limits {
        time: limits.time.min(most.time),
        stall: limits.stall.min(most.stall),
        wait: limits.wait.min(most.wait),
        memory: limits.memory.min(most.memory),
        least_memory: limits.least_memory.max(most.least_memory.min(limits.memory)),
        keep_free: limits.keep_free.max(most.keep_free),
        free_disk: limits.free_disk.max(most.free_disk),
        threads: limits.threads,
    }
}

impl Work for EngineWork {
    fn support(&self) -> Result<(), String> {
        scope::probe_here()
    }

    fn slice(&self, details: Value, folder: &Path, link: &Link) {
        let Ok(Order { family, limits, is_quiet }) = serde_json::from_value(details) else { return };
        let (cancel, quiet, is_done) = (Cancel::default(), Quiet::default(), AtomicBool::new(false));
        let result = std::thread::scope(|scope| {
            scope.spawn(|| {
                while !is_done.load(Ordering::Acquire) {
                    if !link.is_ready(TICK).unwrap_or(true) {
                        continue;
                    }
                    match link.receive::<Wish>() {
                        Ok(Some((Wish::Hurry, _))) => quiet.promote(),
                        _ => return cancel.cancel(),
                    }
                }
            });
            let mut tell = |step: Progress| drop(link.send(&News::Step(step), &[]));
            let input = folder.join("plate.3mf");
            let run = Run {
                family,
                input: &input,
                folder,
                limits: &within(limits, most()),
                cancel: &cancel,
                quiet: is_quiet.then_some(&quiet),
                check: &|| Ok(()),
                progress: &mut tell,
            };
            let result = OfficialEngines::installed().slice(run);
            is_done.store(true, Ordering::Release);
            result
        });
        let _ = match result {
            Ok(output) => tell_done(&output, link),
            Err(problem) => link.send(&News::Failed(shortened(problem)), &[]),
        };
    }
}

fn shortened(problem: Problem) -> Problem {
    let short = |text: String| text.chars().take(MOST_NOTES / 4).collect();
    match problem {
        Problem::Crashed { code, details } => Problem::Crashed { code, details: short(details) },
        Problem::Failed { code, details } => Problem::Failed { code, details: short(details) },
        Problem::SettingsRefused { details } => Problem::SettingsRefused { details: short(details) },
        Problem::NothingInLayers { details } => Problem::NothingInLayers { details: short(details) },
        Problem::NoProtection { reason } => Problem::NoProtection { reason: short(reason) },
        other => other,
    }
}

fn tell_done(output: &Output, link: &Link) -> io::Result<()> {
    let mut length = 0;
    let notes = output.notes.iter().take_while(|note| {
        length += note.len();
        length < MOST_NOTES
    });
    let files = std::iter::once(&output.gcode).chain(&output.package).map(File::open).collect::<io::Result<Vec<_>>>()?;
    let news = News::Done {
        notes: notes.cloned().collect(),
        grams: output.grams,
        seconds: output.seconds,
        peak_memory: output.peak_memory,
        has_package: output.package.is_some(),
    };
    link.send(&news, &files.iter().map(AsOwn::as_own).collect::<Vec<Borrowed>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_cannot_ask_for_more_than_the_helper_allows() {
        let most = Limits::default();
        let asked = Limits { memory: u64::MAX, least_memory: 0, keep_free: 0, free_disk: 0, time: Duration::MAX, ..Limits::default() };
        let given = within(asked.clone(), most.clone());
        assert_eq!((given.memory, given.keep_free, given.free_disk, given.time), (most.memory, most.keep_free, most.free_disk, most.time));
        assert!(given.least_memory > SMALL_MEMORY);
        let small = within(Limits { least_memory: SMALL_MEMORY, ..asked }, Limits { least_memory: SMALL_MEMORY, keep_free: 0, ..most });
        assert_eq!((small.least_memory, small.keep_free), (SMALL_MEMORY, 0));
    }
}
