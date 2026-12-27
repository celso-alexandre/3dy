use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use crate::cache::{Cache, Work};
use crate::causes::causes;
use crate::checks::{self, Finding};
use crate::engine::{Cancel, Engine, Limits, Output, Progress, Run};
use crate::fingerprint;
use crate::finish::{Finish, GCODE, INPUT, PACKAGE, write_labelled};
use crate::journal::Journal;
use crate::gcode::{self, Sliced};
use crate::layers;
use crate::lock::Locks;
use crate::official::OfficialEngines;
use crate::picture::Pictures;
use crate::prepare::{Job, Request, pauses};
use crate::problem::{Problem, disk};
use crate::quiet::{NotNow, Quiet, Watch, is_good_moment};
use crate::room::{self, Room};
use crate::report::{Report, scale, tool_uses};
use crate::safety::{PROMISE, after_slicing, before_printing};
use crate::scope;

const FOLLOW: Duration = Duration::from_millis(50);


pub struct Slicer {
    pub engine: Box<dyn Engine>,
    pub locks: Locks,
    pub cache: Cache,
    pub journal: Option<Journal>,
    pub limits: Limits,
    pub quiet: QuietDesk,
}

#[derive(Clone, Debug)]
pub struct Slice {
    pub label: String,
    pub report: Report,
    pub gcode: PathBuf,
    pub package: PathBuf,
    pub is_from_cache: bool,
    key: String,
}

#[derive(Debug)]
pub enum Stopped {
    NotNow(NotNow),
    Problem(Problem),
}

type Probe = fn() -> Result<(), String>;
type Moment = fn(&Locks, &Path) -> Result<(), NotNow>;

pub struct QuietDesk {
    is_allowed: AtomicBool,
    support: OnceLock<Result<(), String>>,
    lost: Mutex<Option<String>>,
    running: Mutex<Option<(String, Quiet)>>,
    probe: Probe,
    moment: Moment,
}

impl Default for QuietDesk {
    fn default() -> Self {
        Self::new(scope::probe, is_good_moment)
    }
}

impl QuietDesk {
    pub fn at_any_moment(probe: Option<Probe>) -> Self {
        Self::new(probe.unwrap_or(scope::probe), |_, _| Ok(()))
    }

    fn new(probe: Probe, moment: Moment) -> Self {
        Self {
            is_allowed: AtomicBool::new(true),
            support: OnceLock::new(),
            lost: Mutex::default(),
            running: Mutex::default(),
            probe,
            moment,
        }
    }

    pub fn support(&self) -> Result<(), String> {
        if let Some(reason) = locked(&self.lost).clone() {
            return Err(reason);
        }
        self.support.get_or_init(self.probe).clone()
    }

    pub fn allow(&self, is_allowed: bool) {
        self.is_allowed.store(is_allowed, Ordering::Release);
        if let Some((_, quiet)) = locked(&self.running).as_ref().filter(|(_, quiet)| !is_allowed && !quiet.is_promoted()) {
            quiet.cancel.cancel();
        }
    }

    pub fn stop(&self) {
        if let Some((_, quiet)) = locked(&self.running).as_ref() {
            quiet.cancel.cancel();
        }
    }
}

struct Running<'a>(&'a QuietDesk);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        *locked(&self.0.running) = None;
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Turn<'a> {
    limits: Limits,
    cancel: &'a Cancel,
    quiet: Option<&'a Quiet>,
    check: &'a dyn Fn() -> Result<(), Problem>,
}

struct Pass {
    input: PathBuf,
    output: Output,
    sliced: Sliced,
}

impl Slice {
    pub fn toolpaths(&self) -> Result<Sliced, Problem> {
        read(&self.gcode)
    }

    pub fn check_before_printing(&self) -> Result<(), Problem> {
        let bytes = std::fs::read(self.package.with_file_name(PROMISE)).map_err(disk)?;
        let promise = serde_json::from_slice(&bytes).map_err(|error| Problem::BadResult { reason: error.to_string() })?;
        before_printing(&self.package, &promise)
    }

    pub fn export_package(&self, path: &Path) -> Result<(), Problem> {
        self.check_before_printing()?;
        write_labelled(&self.package, &self.label, path)
    }
}

pub fn read(path: &Path) -> Result<Sliced, Problem> {
    let input = BufReader::with_capacity(1 << 20, File::open(path).map_err(disk)?);
    gcode::read(input).map_err(disk)
}

struct Prepared {
    job: Job,
    version: String,
    key: String,
    input: PathBuf,
    pauses: Vec<f32>,
    work: Work,
}

impl Slicer {
    pub fn standard() -> Result<Self, Problem> {
        let no_home = || Problem::Disk { reason: "there is no home folder".into() };
        let cache = Cache::standard().ok_or_else(no_home)?;
        cache.sweep();
        Ok(Self {
            engine: Box::new(OfficialEngines::installed()),
            locks: Locks::of_this_computer(),
            cache,
            journal: Journal::standard(),
            limits: Limits::default(),
            quiet: QuietDesk::default(),
        })
    }

    fn prepare(&self, request: Request, pictures: &Pictures) -> Result<Prepared, Problem> {
        let job = Job::new(request)?;
        let version = self.engine.version(job.family)?;
        let work = self.cache.work_folder()?;
        let input = job.write(request.original, &work.folder("input")?)?;
        let key = fingerprint::of(&input, &version, &job.machine.id.0, pictures)?;
        let pauses = pauses(&input)?;
        Ok(Prepared { job, version, key, input, pauses, work })
    }

    fn record(&self, prepared: &Prepared, problem: &Problem, was_retried: bool) {
        let is_outside = matches!(
            problem,
            Problem::Cancelled | Problem::EngineMissing { .. } | Problem::NotEnoughMemory { .. } | Problem::DiskFull { .. } | Problem::Disk { .. }
        );
        if let Some(journal) = self.journal.as_ref().filter(|_| !is_outside) {
            let _ = journal.failure(&prepared.job, (&prepared.key, &prepared.version), problem, was_retried);
        }
    }

    pub fn keep_as_reference(&self, slice: &Slice) -> Result<PathBuf, Problem> {
        let journal = self.journal.as_ref().ok_or_else(|| Problem::Disk { reason: "there is no data folder".into() })?;
        let folder = slice.gcode.parent().ok_or_else(|| Problem::Disk { reason: "the slice has no folder".into() })?;
        journal.keep_reference(folder, &slice.key, &slice.report)
    }

    pub fn find(&self, request: Request, pictures: &Pictures) -> Result<Option<Slice>, Problem> {
        let Prepared { job, key, .. } = &self.prepare(request, pictures)?;
        Ok(self.cached(job, key))
    }

    fn cached(&self, job: &Job, key: &str) -> Option<Slice> {
        let (mut report, folder) = self.cache.find(key).filter(|(report, _)| report.tools.len() == job.tools.len())?;
        report.findings.retain(|finding| !matches!(finding, Finding::OwnCommands { .. }));
        report.findings.extend(checks::replaced_commands(job));
        for (used, tool) in report.tools.iter_mut().zip(&job.tools) {
            used.tool = tool.clone();
        }
        Some(Slice {
            label: job.label.clone(),
            report,
            gcode: folder.join(GCODE),
            package: folder.join(PACKAGE),
            is_from_cache: true,
            key: key.to_owned(),
        })
    }

    pub fn slice(
        &self,
        request: Request,
        pictures: &Pictures,
        cancel: &Cancel,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Slice, Problem> {
        progress(Progress::Preparing);
        let prepared = self.prepare(request, pictures)?;
        let (job, key) = (&prepared.job, prepared.key.as_str());
        if let Some(slice) = self.cached(job, key) {
            return Ok(slice);
        }
        cancel.check()?;
        self.take_over(key, cancel, progress)?;
        if let Some(slice) = self.cached(job, key) {
            return Ok(slice);
        }
        let _held = self.locks.take(self.limits.wait, cancel, progress)?;
        if let Some(slice) = self.cached(job, key) {
            return Ok(slice);
        }
        let limits = room::wait(&Room::now, &|room| room.limits(&self.limits), self.limits.wait, cancel, progress)?;
        let is_beside = limits.keep_free > self.limits.keep_free;
        let mut turn = Turn { limits, cancel, quiet: None, check: &|| Ok(()) };
        match self.produce(&prepared, pictures, &turn, progress) {
            Err(Problem::OutOfMemory { limit }) if is_beside && limit < self.limits.memory => {
                let alone = |room: &Room| room.models.is_none().then(|| self.limits.clone());
                turn.limits = room::wait(&Room::now, &alone, self.limits.wait, cancel, progress)?;
                self.produce(&prepared, pictures, &turn, progress)
            }
            result => result,
        }
    }

    fn take_over(&self, key: &str, cancel: &Cancel, progress: &mut dyn FnMut(Progress)) -> Result<(), Problem> {
        let Some((running, quiet)) = locked(&self.quiet.running).clone() else { return Ok(()) };
        if running == key { quiet.promote() } else { quiet.cancel.cancel() }
        let mut told = None;
        while locked(&self.quiet.running).as_ref().is_some_and(|(known, _)| *known == running) {
            if let Err(problem) = cancel.check() {
                quiet.cancel.cancel();
                return Err(problem);
            }
            let latest = quiet.latest().filter(|_| running == key);
            if latest != told {
                told.clone_from(&latest);
                latest.into_iter().for_each(&mut *progress);
            }
            std::thread::sleep(FOLLOW);
        }
        Ok(())
    }

    pub fn slice_quietly(&self, request: Request, pictures: &Pictures, quiet: &Quiet) -> Result<Slice, Stopped> {
        let not_now = |reason: NotNow| Err(Stopped::NotNow(reason));
        if !self.quiet.is_allowed.load(Ordering::Acquire) {
            return not_now(NotNow::SwitchedOff);
        }
        let prepared = self.prepare(request, pictures).map_err(Stopped::Problem)?;
        if let Some(slice) = self.cached(&prepared.job, &prepared.key) {
            return Ok(slice);
        }
        if let Err(reason) = self.quiet.support() {
            return not_now(NotNow::Unsupported { reason });
        }
        {
            let mut running = locked(&self.quiet.running);
            if running.is_some() {
                return not_now(NotNow::AlreadySlicing);
            }
            *running = Some((prepared.key.clone(), quiet.clone()));
        }
        let _running = Running(&self.quiet);
        if !quiet.is_promoted()
            && let Err(reason) = (self.quiet.moment)(&self.locks, &self.cache.folder)
            && !quiet.is_promoted()
        {
            return not_now(reason);
        }
        let watch = Watch {
            quiet,
            locks: &self.locks,
            is_allowed: &self.quiet.is_allowed,
            looked: Mutex::new(Instant::now()),
            held: Mutex::new(None),
        };
        let interrupted = Mutex::new(None);
        let check = || {
            watch.check().map_err(|reason| {
                *locked(&interrupted) = Some(reason);
                Problem::Cancelled
            })
        };
        let now = Room::now();
        let Some(limits) = now.limits(&self.limits) else { return not_now(NotNow::LowMemory { available: now.available }) };
        let turn = Turn { limits, cancel: &quiet.cancel, quiet: Some(quiet), check: &check };
        let result = self.produce(&prepared, pictures, &turn, &mut |step| quiet.tell(step));
        result.map_err(|problem| match (problem, locked(&interrupted).take()) {
            (Problem::NoProtection { reason }, _) => {
                *locked(&self.quiet.lost) = Some(reason.clone());
                Stopped::NotNow(NotNow::Unsupported { reason })
            }
            (Problem::Cancelled, Some(reason)) => Stopped::NotNow(reason),
            (problem, _) => Stopped::Problem(problem),
        })
    }

    fn produce(
        &self,
        prepared: &Prepared,
        pictures: &Pictures,
        turn: &Turn,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Slice, Problem> {
        let cancel = turn.cancel;
        let Prepared { job, version, key, input: _, pauses: _, work } = prepared;
        self.cache.check_space(self.limits.free_disk)?;
        let mut result = self.pass(prepared, &work.folder("first")?, turn, progress);
        if let Err(problem) = &result {
            self.record(prepared, problem, false);
        }
        if matches!(result, Err(Problem::Crashed { .. } | Problem::BadResult { .. })) {
            progress(Progress::Retrying);
            result = self.pass(prepared, &work.folder("second")?, turn, progress);
            if let Err(problem) = &result {
                self.record(prepared, problem, true);
            }
        }
        let pass = result.map_err(|problem| match problem {
            Problem::NothingInLayers { details } => Problem::NothingInLayers { details: job.with_real_names(&details) },
            other => other,
        })?;
        cancel.check()?;
        progress(Progress::Finishing);

        let sliced = &pass.sliced;
        let matched = checks::match_pieces(sliced, &job.pieces);
        let mut findings = checks::check(sliced, job, &matched);
        findings.extend(pass.output.notes.iter().map(|text| Finding::EngineNote { text: job.with_real_names(text) }));
        findings.extend(checks::replaced_commands(job));
        findings.extend(layers::lost(&layers::asked(&pass.input)?, sliced, &pass.output.gcode)?);
        if !pictures.is_complete() {
            findings.push(Finding::DrawnPictures);
        }
        let mut tools = tool_uses(sliced, &job.tools);
        let ours: f64 = tools.iter().map(|used| used.grams.total()).sum();
        let official = pass.output.grams.or_else(|| sliced.setting("total filament used [g]")?.parse().ok());
        if let Some(official) = official.filter(|official| !scale(&mut tools, *official)) {
            let text = |grams: f64| slicer_language::decimal(&format!("{grams:.1}"));
            findings.push(Finding::WeightDiffers { ours: text(ours), official: text(official) });
        }
        let mut by_piece = vec![None; job.pieces.len()];
        let mut by_roll: BTreeMap<(usize, u8), f64> = BTreeMap::new();
        for ((object, tool), millimeters) in &sliced.laid_by_object {
            if let Some(piece) = matched[usize::from(*object)] {
                let grams = sliced.grams(*tool, *millimeters);
                *by_piece[piece].get_or_insert(0.0) += grams;
                *by_roll.entry((job.pieces[piece].first_copy, *tool)).or_default() += grams;
            }
        }
        let first_copy = |object: u16| matched[usize::from(object)].map(|piece| job.pieces[piece].first_copy);
        let report = Report {
            engine: format!("{} ({version})", sliced.generator),
            family: job.family,
            tools,
            grams_by_piece: by_piece,
            rolls_by_piece: by_roll.into_iter().map(|((piece, tool), grams)| (piece, tool, grams)).collect(),
            causes: causes(sliced, first_copy),
            seconds: sliced.seconds.ok_or_else(|| Problem::BadResult { reason: "there is no print time".into() })?,
            layers: sliced.layers.len(),
            height: sliced.layers.last().map_or(0.0, |layer| layer.z),
            color_changes: sliced.changes.iter().filter(|change| change.purged > 0.01).count(),
            official_grams: official,
            findings,
            engine_seconds: pass.output.seconds,
            peak_memory: pass.output.peak_memory,
        };
        let finished = work.folder("finished")?;
        let finish = Finish { job, sliced, pictures };
        finish.run(&pass.output.gcode, pass.output.package.as_deref(), &finished)?;
        std::fs::rename(&pass.input, finished.join(INPUT)).map_err(disk)?;
        let promise = job.promise(sliced, checks::pauses_below_top(sliced, &prepared.pauses));
        let is_outside_told = report.findings.iter().any(Finding::is_outside);
        after_slicing(&finished.join(PACKAGE), &promise, is_outside_told).inspect_err(|problem| self.record(prepared, problem, false))?;
        let promise = serde_json::to_vec(&promise).map_err(|error| Problem::BadResult { reason: error.to_string() })?;
        std::fs::write(finished.join(PROMISE), promise).map_err(disk)?;
        let folder = self.cache.keep(key, &finished, &report)?;
        Ok(Slice {
            label: job.label.clone(),
            report,
            gcode: folder.join(GCODE),
            package: folder.join(PACKAGE),
            is_from_cache: false,
            key: key.clone(),
        })
    }

    fn pass(
        &self,
        prepared: &Prepared,
        folder: &Path,
        turn: &Turn,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Pass, Problem> {
        let job = &prepared.job;
        let input = folder.join(INPUT);
        std::fs::copy(&prepared.input, &input).map_err(disk)?;
        let Turn { ref limits, cancel, quiet, check } = *turn;
        cancel.check()?;
        check()?;
        let output = self.engine.slice(Run { family: job.family, input: &input, folder, limits, cancel, quiet, check, progress });
        let output = output.map_err(|problem| match problem {
            Problem::TowerCollides if job.tools.iter().filter(|tool| tool.is_used).count() < 2 => Problem::PiecesCollide,
            other => other,
        })?;
        let sliced = read(&output.gcode)?;
        checks::verify(&sliced, job, &prepared.pauses)?;
        Ok(Pass { input, output, sliced })
    }
}
