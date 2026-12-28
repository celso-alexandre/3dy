use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use slicer_engine::fake::{Fake, Print};
use slicer_engine::{Cache, Cancel, Finding, Limits, Locks, NotNow, Original, Pictures, Problem, Progress, Quiet, Request, Slice, Slicer, Stopped};
use slicer_mcp::{Control, Details, FilamentUse, FoundWarning, Refusal, SliceRequest, SliceResult, Sliced, Slicing, WasteCause};
use slicer_model::{ObjectId, Plate};
use slicer_profiles::Target;

use slicer_view::picture::Painter;
use slicer_view::scene::PlateView;
use slicer_view::thumbnail::Thumbnail;

use crate::text::{fill, text};

type Result<T> = std::result::Result<T, Refusal>;

pub struct OwnSlicing {
    painter: Arc<Painter>,
    is_fake: bool,
    slicer: OnceLock<Slicer>,
    starting: Mutex<()>,
}

fn fake(view: &PlateView) -> Slicer {
    let folder = crate::print::folder().unwrap_or_else(|_| std::env::temp_dir()).join(format!("fake-{}", std::process::id()));
    drop(std::fs::create_dir_all(&folder));
    let height = view.pieces_bounds().map_or(1.0, |bounds| bounds.max.z) as f32;
    let point = |point: [f64; 2]| point.map(|axis| axis as f32);
    let colors: Vec<u8> = view.used.iter().map(|slot| *slot as u8).collect();
    let print = Print {
        pieces: view.footprints().values().map(|own| {
            let inside = |share: f64| point(std::array::from_fn(|axis| own.low[axis] + (own.high[axis] - own.low[axis]) * share));
            (inside(0.25), inside(0.75))
        }).collect(),
        layers: vec![colors; (height / 0.2).ceil().max(1.0) as usize],
        tower: std::env::var("SLICER_FAKE_TOWER").ok().and_then(|place| {
            let (x, y) = place.split_once(',')?;
            let low = [x.parse().ok()?, y.parse().ok()?];
            Some((low, low.map(|axis: f32| axis + 20.0)))
        }),
        support: None,
        seconds: 3600,
        height,
    };
    let delay = std::env::var("SLICER_FAKE_DELAY").ok().and_then(|delay| delay.parse().ok()).unwrap_or(1800);
    let engine = Fake { delay: Duration::from_millis(delay), note: std::env::var("SLICER_FAKE_NOTE").ok(), ..Fake::new(print) };
    Slicer {
        engine: Box::new(engine),
        locks: Locks { shared: folder.join("lock"), others: Vec::new() },
        cache: Cache { folder: folder.join("slices"), limit: 1 << 28 },
        journal: None,
        limits: Limits::default(),
        quiet: slicer_engine::QuietDesk::default(),
    }
}

fn refusal(problem: &Problem) -> Refusal {
    eprintln!("engine: {problem}");
    match problem {
        Problem::Cancelled => Refusal::Cancelled,
        problem => Refusal::Failed { code: problem.key().to_owned(), message: format!("{} {}", problem.cause(), problem.advice()) },
    }
}

const MODEL: &str = "3dy-model";

fn known_program(other: &str) -> Option<&'static str> {
    let other = other.to_lowercase();
    let known = [("bambu", "machine.bambu_short"), ("anycubic", "machine.anycubic_short")];
    known.iter().find(|(word, _)| other.contains(word)).map(|(_, key)| text(key))
}

pub fn place_words(ahead: Option<usize>) -> String {
    match ahead {
        None => text("slicing.queued").to_owned(),
        Some(0 | 1) => text("slicing.next").to_owned(),
        Some(ahead) => fill("slicing.place", &[("place", &(ahead + 1).to_string())]),
    }
}

fn show(control: &Control, progress: &Progress) {
    control.note(progress.clone());
    match progress {
        Progress::Waiting { other, ahead } => {
            let who = who_is_busy(other);
            control.report([Some(place_words(*ahead)), who].into_iter().flatten().collect::<Vec<_>>().join(", "), None);
        }
        Progress::Preparing => control.report(text("slicing.preparing"), None),
        Progress::Slicing { percent, .. } => {
            control.report(fill("slicing.percent", &[("percent", &percent.to_string())]), Some(f64::from(*percent) / 100.0));
        }
        Progress::Retrying => control.report(text("slicing.retrying"), None),
        Progress::Finishing => control.report(text("slicing.finishing"), Some(1.0)),
    }
}

pub fn who_is_busy(other: &str) -> Option<String> {
    if other == MODEL {
        return Some(text("slicing.busy_model").to_owned());
    }
    known_program(other).map(|name| fill("slicing.busy", &[("app", name)]))
}

pub fn is_worth_showing(finding: &Finding) -> bool {
    !matches!(finding, Finding::DrawnPictures)
}

impl OwnSlicing {
    pub fn new(painter: Arc<Painter>, is_fake: bool) -> Self {
        Self { painter, is_fake, slicer: OnceLock::new(), starting: Mutex::new(()) }
    }

    pub fn is_fake(&self) -> bool {
        self.is_fake
    }

    fn slicer(&self) -> Result<&Slicer> {
        let _turn = self.starting.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(slicer) = self.slicer.get() {
            return Ok(slicer);
        }
        let mut slicer = Slicer::standard().map_err(|problem| refusal(&problem))?;
        if crate::remote::IS_AVAILABLE && std::env::var_os("THREEDY_SMALL_COMPUTER").is_some() {
            (slicer.limits.least_memory, slicer.limits.keep_free) = (1 << 30, 0);
        }
        Ok(self.slicer.get_or_init(|| slicer))
    }

    fn target(&self, request: &SliceRequest, plate: &Plate) -> Result<&'static Target> {
        let suggested = || {
            let model = slicer_editor::effective(&request.document.profiles, &plate.settings.printer, "printer_model").map(slicer_view::scene::first)?;
            let nozzle = slicer_editor::effective(&request.document.profiles, &plate.settings.printer, "nozzle_diameter").map_or("", slicer_view::scene::first);
            let mut colors: Vec<_> = plate.placements.iter().flat_map(|placement| placement.color_map.values()).collect();
            colors.sort_unstable();
            colors.dedup();
            let machines = slicer_mcp::my_machines();
            let machine = slicer_view::scene::suggest_machine(&machines, model, nozzle, colors.len())?;
            Some(machines[machine].id.clone())
        };
        let machine = request.machine.clone().or_else(suggested).ok_or_else(|| refusal(&Problem::NoMachine))?;
        let catalog = slicer_mcp::printer_catalog().ok();
        catalog.and_then(|catalog| catalog.target(&machine)).ok_or_else(|| Refusal::Failed {
            code: "engine_missing".to_owned(),
            message: text("slicing.no_profiles").to_owned(),
        })
    }

    fn pictures(&self, request: &SliceRequest) -> Pictures {
        let draw = |size, from_above, has_light| self.painter.thumbnail(&request.document, &request.plate, &Thumbnail { size, from_above, has_light });
        Pictures { plate: draw(512, false, true), without_light: draw(512, false, false), small: draw(128, false, true), screen: draw(260, false, true), top: draw(512, true, true) }
    }

    pub fn support(&self) -> std::result::Result<(), String> {
        if self.is_fake {
            return std::env::var_os("SLICER_FAKE_AHEAD").map(drop).ok_or_else(|| "the engine is a fake".to_owned());
        }
        self.slicer().map_err(|refusal| format!("{refusal:?}"))?.quiet.support().map_err(|reason| reason.to_string())
    }

    pub fn allow_ahead(&self, is_allowed: bool) {
        if let Some(slicer) = self.slicer.get() {
            slicer.quiet.allow(is_allowed);
        }
    }

    pub fn known(&self, request: &SliceRequest) -> Option<SliceResult> {
        let plate = request.document.plates.iter().find(|plate| plate.id == request.plate)?;
        let target = self.target(request, plate).ok()?;
        let made = self.is_fake.then(|| fake(&PlateView::new(&request.document, plate, &self.painter.shapes(&request.document), &slicer_mcp::my_machines(), |_| String::new())));
        let slicer = match &made {
            Some(fake) => fake,
            None => self.slicer().ok()?,
        };
        let job = Request { document: &request.document, original: Original::of(request.source.as_deref()), plate: &request.plate, target };
        let slice = slicer.find(job, &self.pictures(request)).ok().flatten()?;
        Some(described(request, slice))
    }

    fn run(&self, request: &SliceRequest, control: &Control) -> Result<Slice> {
        let plate = request.document.plates.iter().find(|plate| plate.id == request.plate);
        let plate = plate.ok_or_else(|| refusal(&Problem::UnknownPlate(request.plate.clone())))?;
        let target = self.target(request, plate)?;
        let made = self.is_fake.then(|| fake(&PlateView::new(&request.document, plate, &self.painter.shapes(&request.document), &slicer_mcp::my_machines(), |_| String::new())));
        let slicer = match &made {
            Some(fake) => fake,
            None => self.slicer()?,
        };
        let (cancel, is_done) = (Cancel::default(), AtomicBool::new(false));
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !is_done.load(Ordering::Relaxed) {
                    if control.is_cancelled() {
                        cancel.cancel();
                    }
                    std::thread::sleep(Duration::from_millis(40));
                }
            });
            let job = Request { document: &request.document, original: Original::of(request.source.as_deref()), plate: &request.plate, target };
            control.report(text("slicing.preparing"), None);
            let result = slicer.slice(job, &self.pictures(request), &cancel, &mut |progress| show(control, &progress));
            is_done.store(true, Ordering::Relaxed);
            result.map_err(|problem| refusal(&problem))
        })
    }
}

fn warning(finding: &Finding, tools: &[slicer_engine::ToolUse]) -> FoundWarning {
    let words = format!("{} {}", finding.cause_naming(&crate::notices::setting_words), finding.advice());
    let words = finding.original().map_or(words.clone(), |original| format!("{words} ({original})"));
    let may_be_accepted = !finding.stops_printing() && !finding.is_asked_at_every_print() && finding.key() != "own_commands";
    FoundWarning { words, key: finding.key().to_owned(), content: finding.content(tools), may_be_accepted }
}

pub struct Held(pub &'static str);

fn waiting_words(reason: &NotNow) -> &'static str {
    match reason {
        NotNow::AlreadySlicing | NotNow::HeavyTool => text("live.other_program"),
        NotNow::LowMemory { .. } => text("live.memory"),
        NotNow::LowDisk { .. } => text("live.disk"),
        NotNow::Game => text("live.game"),
        NotNow::Battery => text("live.battery"),
        NotNow::Busy { .. } | NotNow::SwitchedOff | NotNow::Unsupported { .. } => text("live.busy"),
    }
}

fn described(request: &SliceRequest, slice: Slice) -> SliceResult {
    let plate = request.document.plates.iter().find(|plate| plate.id == request.plate);
    let mut object_grams: Vec<(ObjectId, f64)> = Vec::new();
    let printed = plate.into_iter().flat_map(|plate| &plate.placements).filter(|placement| placement.printable);
    for (placement, grams) in printed.zip(&slice.report.grams_by_piece) {
        let grams = grams.unwrap_or(0.0);
        match object_grams.iter_mut().find(|(object, _)| *object == placement.object) {
            Some((_, known)) => *known += grams,
            None => object_grams.push((placement.object.clone(), grams)),
        }
    }
    if slice.report.grams_by_piece.iter().any(Option::is_none) {
        object_grams.clear();
    }
    let pieces: Vec<&ObjectId> = plate.into_iter().flat_map(|plate| &plate.placements).filter(|placement| placement.printable).map(|placement| &placement.object).collect();
    let slot = |tool: u8| slice.report.tools.get(usize::from(tool)).map(|used| used.tool.slot);
    let object_rolls = slice.report.rolls_by_piece.iter().filter_map(|(piece, tool, grams)| Some(((*pieces.get(*piece)?).clone(), slot(*tool)?, *grams))).collect();
    let waste_causes = slice.report.causes.iter().filter_map(|cause| {
        let used = cause.used.iter().filter_map(|(piece, tools)| Some(((*pieces.get(*piece)?).clone(), tools.iter().filter_map(|tool| slot(*tool)).collect())));
        Some(WasteCause { from: cause.from.and_then(slot), to: slot(cause.to)?, grams: cause.grams, used: used.collect() })
    });
    let waste_causes = waste_causes.collect();
    let uses = slice.report.tools.iter().filter(|used| used.tool.is_used);
    let findings = slice.report.findings.iter().filter(|finding| is_worth_showing(finding));
    SliceResult {
        seconds: slice.report.seconds.round() as u64,
        filaments: uses.map(|used| FilamentUse { slot: used.tool.slot, grams: used.grams.total(), wasted_grams: used.grams.purge + used.grams.tower }).collect(),
        object_grams,
        object_rolls,
        waste_causes,
        first_color: None,
        safe_to_print: !slice.report.stops_printing(),
        warnings: findings.map(|finding| warning(finding, &slice.report.tools)).collect(),
        details: Details(Some(Arc::new(slice))),
    }
}

impl Slicing for OwnSlicing {
    fn slice(&self, request: &SliceRequest, control: &Control) -> Result<SliceResult> {
        let slice = self.run(request, control)?;
        Ok(described(request, slice))
    }

    fn slice_quietly(&self, request: &SliceRequest, control: &Control) -> Result<SliceResult> {
        if self.is_fake {
            return self.slice(request, control);
        }
        let plate = request.document.plates.iter().find(|plate| plate.id == request.plate);
        let plate = plate.ok_or_else(|| refusal(&Problem::UnknownPlate(request.plate.clone())))?;
        let (target, slicer) = (self.target(request, plate)?, self.slicer()?);
        if slicer.quiet.support().is_err() {
            return Err(Refusal::Cancelled);
        }
        let (quiet, is_done) = (Quiet::default(), AtomicBool::new(false));
        let job = Request { document: &request.document, original: Original::of(request.source.as_deref()), plate: &request.plate, target };
        const LATER: Duration = Duration::from_secs(20);
        let mut pause = Duration::from_secs(2);
        const PATIENCE: Duration = Duration::from_secs(20 * 60);
        let started = Instant::now();
        let result = std::thread::scope(|scope| {
            scope.spawn(|| {
                while !is_done.load(Ordering::Relaxed) {
                    if control.is_cancelled() {
                        quiet.cancel.cancel();
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            });
            let pictures = self.pictures(request);
            let result = loop {
                let result = slicer.slice_quietly(job, &pictures, &quiet);
                let Err(Stopped::NotNow(reason)) = &result else { break result };
                eprintln!("quiet slice waits: {reason}");
                control.note(Held(waiting_words(reason)));
                let again = Instant::now() + pause;
                pause = (pause * 2).min(LATER);
                while !control.is_cancelled() && Instant::now() < again {
                    std::thread::sleep(Duration::from_millis(200));
                }
                if control.is_cancelled() || started.elapsed() > PATIENCE {
                    break result;
                }
                control.note(Held(""));
            };
            is_done.store(true, Ordering::Relaxed);
            result
        });
        match result {
            Ok(slice) => Ok(described(request, slice)),
            Err(Stopped::NotNow(_)) => Err(Refusal::Cancelled),
            Err(Stopped::Problem(problem)) => Err(refusal(&problem)),
        }
    }

    fn export(&self, request: &SliceRequest, target: &std::path::Path, control: &Control) -> Result<()> {
        self.run(request, control)?.export_package(target).map_err(|problem| refusal(&problem))?;
        crate::print::keep_only_the_print(target).map_err(|error| refusal(&Problem::Disk { reason: error.to_string() }))
    }

    fn compare(&self, ours: &Sliced, theirs: &std::path::Path, control: &Control) -> Result<Vec<String>> {
        let request = match ours {
            Sliced::File(path) => return crate::compare::lines(path, theirs).map_err(|problem| refusal(&problem)),
            Sliced::Plate(request) => request,
        };
        let package = crate::print::folder().map_err(|error| refusal(&Problem::Disk { reason: error.to_string() }))?.join(format!("compare-{}.gcode.3mf", std::process::id()));
        let compared = self.run(request, control)?.export_package(&package).and_then(|()| crate::compare::lines(&package, theirs));
        drop(std::fs::remove_file(&package));
        compared.map_err(|problem| refusal(&problem))
    }
}
