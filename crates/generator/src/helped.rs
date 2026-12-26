use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use slicer_engine::{Cancel, Locks, Problem, Progress};
use slicer_guard::Link;
use slicer_mcp::{Advice, Control, Generator, MakingNews, MakingStage, Refusal};

use crate::computer::{Computer, Detail, FINE, PLAIN};
use crate::text::fill;
use crate::trellis::{Heard, Trellis};
use crate::trouble::Trouble;

pub const ADVICE: &str = "advice";
const TICK: Duration = Duration::from_millis(50);
const LOOK_AGAIN: Duration = Duration::from_secs(2);
const LONGEST_WAIT: Duration = Duration::from_secs(2 * 3600);
const SHADERS: &str = "shaders";
const LARGEST_MODEL: u64 = 512 << 20;

#[derive(Serialize, Deserialize)]
enum News {
    Stage { stage: u8, left: u64 },
    Shape,
    Done,
    Failed(Trouble),
}

const STAGES: [MakingStage; 4] = [MakingStage::Looking, MakingStage::Finding, MakingStage::Smoothing, MakingStage::Coloring];

fn best(trellis: Option<&Trellis>, finest: Detail) -> Result<(&Trellis, Detail), Trouble> {
    let trellis = trellis.ok_or(Trouble::Missing)?;
    Ok((trellis, Computer::now().best(finest)?))
}

pub struct GeneratorWork {
    trellis: Option<Trellis>,
    finest: Detail,
}

impl GeneratorWork {
    pub fn installed() -> Self {
        Self { trellis: Trellis::installed(), finest: FINE }
    }

    pub fn with(trellis: Trellis, finest: Detail) -> Self {
        Self { trellis: Some(trellis), finest }
    }

    pub fn can_make(&self) -> Value {
        let seconds = best(self.trellis.as_ref(), self.finest).map(|(_, detail)| detail.seconds.iter().sum::<u64>());
        serde_json::to_value(seconds).unwrap_or_default()
    }

    pub fn advice(&self) -> Value {
        let able = Computer::now().able().map(|detail| (self.trellis.is_some(), detail == FINE, detail.seconds.iter().sum::<u64>()));
        serde_json::to_value(able).unwrap_or_default()
    }

    pub fn make(&self, folder: &Path, link: &Link) {
        let send = |news: News, files: &[&File]| {
            let files: Vec<_> = files.iter().map(AsFd::as_fd).collect();
            let _ = link.send(&news, &files);
        };
        let made = best(self.trellis.as_ref(), self.finest).and_then(|(trellis, detail)| {
            let cache = folder.parent().unwrap_or(folder).join(SHADERS);
            let make = |detail: Detail| trellis.make(detail, folder, &cache, &|| link.is_ready(Duration::ZERO).unwrap_or(true), &mut |heard| match heard {
                Heard::Shape(file) => send(News::Shape, &[&file]),
                Heard::Stage(stage) => {
                    let at = STAGES.iter().position(|known| *known == stage).unwrap_or(0);
                    send(News::Stage { stage: at as u8, left: detail.seconds[at..].iter().sum() }, &[]);
                }
            });
            match make(detail) {
                Err(trouble) if detail != PLAIN && trouble.may_pass_with_less() => {
                    eprintln!("again with less detail: {trouble:?}");
                    let _ = std::fs::remove_file(folder.join("model.glb"));
                    make(PLAIN)
                }
                made => made,
            }
        });
        match made {
            Ok(file) => send(News::Done, &[&file]),
            Err(trouble) => send(News::Failed(shortened(trouble)), &[]),
        }
    }
}

fn shortened(trouble: Trouble) -> Trouble {
    let short = |text: String| text.chars().take(8000).collect();
    match trouble {
        Trouble::Broken { details } => Trouble::Broken { details: short(details) },
        Trouble::NoProtection { reason } => Trouble::NoProtection { reason: short(reason) },
        other => other,
    }
}

fn lost(error: impl ToString) -> Trouble {
    Trouble::NoProtection { reason: format!("the helper: {}", error.to_string()) }
}

enum Place {
    Helper,
    Here { trellis: Trellis, finest: Detail, folder: PathBuf },
}

pub struct PhotoModels {
    place: Place,
    locks: Locks,
}

impl PhotoModels {
    pub fn through_the_helper() -> Self {
        Self { place: Place::Helper, locks: Locks::of_the_graphics_card() }
    }

    pub fn here(trellis: Trellis, finest: Detail, folder: PathBuf) -> Self {
        Self { place: Place::Here { trellis, finest, folder }, locks: Locks::of_the_graphics_card() }
    }

    fn start(&self, picture: &[u8]) -> Result<Link, Trouble> {
        match &self.place {
            Place::Helper => {
                let helper = slicer_guard::helper().ok_or(Trouble::Missing)?;
                let mut file = File::from(rustix::fs::memfd_create("picture", rustix::fs::MemfdFlags::CLOEXEC).map_err(lost)?);
                file.write_all(picture).and_then(|()| file.seek(SeekFrom::Start(0))).map_err(lost)?;
                helper.make(Value::Null, file).map_err(lost)
            }
            Place::Here { trellis, finest, folder } => {
                let (own, other) = Link::pair().map_err(lost)?;
                let (work, folder) = (GeneratorWork::with(trellis.clone(), *finest), folder.join("work"));
                let _ = std::fs::remove_dir_all(&folder);
                std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(folder.join("picture.png"), picture)).map_err(lost)?;
                std::thread::spawn(move || {
                    work.make(&folder, &other);
                    let _ = std::fs::remove_dir_all(&folder);
                });
                Ok(own)
            }
        }
    }

    fn seconds(&self) -> Result<u64, Trouble> {
        let answer = match &self.place {
            Place::Helper => slicer_guard::helper().ok_or(Trouble::Missing).and_then(|helper| helper.can_make(Value::Null).map_err(lost)),
            Place::Here { trellis, finest, .. } => Ok(GeneratorWork::with(trellis.clone(), *finest).can_make()),
        }?;
        serde_json::from_value::<Result<u64, Trouble>>(answer).map_err(|_| Trouble::Missing)?
    }

    fn hear(link: &Link, control: &Control, told: &mut dyn FnMut(MakingNews)) -> Result<Vec<u8>, Trouble> {
        loop {
            if control.is_cancelled() {
                let _ = link.send(&true, &[]);
                while !matches!(link.receive::<News>(), Ok(None | Some((News::Failed(_) | News::Done, _))) | Err(_)) {}
                return Err(Trouble::Cancelled);
            }
            if !link.is_ready(TICK).map_err(lost)? {
                continue;
            }
            let (news, files) = link.receive::<News>().map_err(lost)?.ok_or_else(|| lost("it ended"))?;
            let whole = || {
                let mut bytes = Vec::new();
                let mut file = File::from(files.into_iter().next()?);
                file.seek(SeekFrom::Start(0)).ok()?;
                file.take(LARGEST_MODEL).read_to_end(&mut bytes).ok()?;
                Some(bytes)
            };
            match news {
                News::Stage { stage, left } => {
                    let stage = STAGES.get(usize::from(stage)).copied().unwrap_or(MakingStage::Coloring);
                    told(MakingNews::Stage { stage, left: Some(Duration::from_secs(left)) });
                }
                News::Shape => whole().into_iter().for_each(|bytes| told(MakingNews::Shape(bytes))),
                News::Done => return whole().ok_or_else(|| lost("the model is missing")),
                News::Failed(trouble) => return Err(trouble),
            }
        }
    }
}

impl Generator for PhotoModels {
    fn advice(&self) -> Result<Advice, Refusal> {
        let answer = match &self.place {
            Place::Helper => slicer_guard::helper().ok_or(Trouble::Missing)?.can_make(ADVICE.into()).map_err(lost)?,
            Place::Here { trellis, finest, .. } => GeneratorWork::with(trellis.clone(), *finest).advice(),
        };
        let (is_installed, is_fine, seconds) = serde_json::from_value::<Result<(bool, bool, u64), Trouble>>(answer).map_err(|_| Trouble::Missing)??;
        Ok(Advice { is_installed, is_fine, time: Duration::from_secs(seconds) })
    }

    fn ready(&self) -> Result<Duration, Refusal> {
        match self.seconds() {
            Err(trouble) if trouble.passes().is_none() => Err(trouble.into()),
            seconds => Ok(Duration::from_secs(seconds.unwrap_or_else(|_| PLAIN.seconds.iter().sum()))),
        }
    }

    fn make(&self, picture: &[u8], control: &Control, told: &mut dyn FnMut(MakingNews)) -> Result<Vec<u8>, Refusal> {
        let (cancel, is_done) = (Cancel::default(), AtomicBool::new(false));
        let held = std::thread::scope(|scope| {
            scope.spawn(|| {
                while !is_done.load(Ordering::Acquire) {
                    if control.is_cancelled() {
                        return cancel.cancel();
                    }
                    std::thread::sleep(TICK);
                }
            });
            let held = self.locks.take(LONGEST_WAIT, &cancel, &mut |step| {
                if let Progress::Waiting { .. } = step {
                    told(MakingNews::Waiting { behind: fill("waiting.model", &[]) });
                }
            });
            is_done.store(true, Ordering::Release);
            held
        });
        let _held = held.map_err(|problem| match problem {
            Problem::Cancelled => Trouble::Cancelled,
            Problem::Busy { .. } => Trouble::TooSlow,
            other => Trouble::Broken { details: format!("{other:?}") },
        })?;
        let started = Instant::now();
        loop {
            let result = self.seconds().and_then(|_| Self::hear(&self.start(picture)?, control, told));
            let trouble = match result {
                Ok(model) => return Ok(model),
                Err(trouble) => trouble,
            };
            let Some(behind) = trouble.passes().filter(|_| started.elapsed() < LONGEST_WAIT) else { return Err(trouble.into()) };
            told(MakingNews::Waiting { behind });
            let looked = Instant::now();
            while looked.elapsed() < LOOK_AGAIN {
                if control.is_cancelled() {
                    return Err(Refusal::Cancelled);
                }
                std::thread::sleep(TICK);
            }
        }
    }
}
