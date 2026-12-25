use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::engine::{Cancel, Limits, Progress};
use crate::problem::Problem;
use crate::scope::available_memory;

pub const RESERVE: u64 = 5 << 30;
pub const MODEL: &str = "3dy-model";
pub const MODEL_SCOPE: &str = "3dy-make-";
const SLICE_SCOPES: [&str; 2] = ["app-flatpak-com.anycubic.", "app-flatpak-com.bambulab."];
const SCOPES: &str = "/sys/fs/cgroup/user.slice";
const USUAL_SLICE: u64 = 3 << 30;
const GROWTH: u64 = 1 << 30;
const DEEPEST: usize = 8;
const PAUSE: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Room {
    pub available: u64,
    pub models: Option<u64>,
    pub slices: Option<u64>,
}

pub fn usual_of_model(limit: u64) -> u64 {
    limit / 4 * 3
}

fn number(path: &Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn used(folder: &Path) -> u64 {
    let text = fs::read_to_string(folder.join("memory.stat")).unwrap_or_default();
    let of = |name: &str| text.lines().find_map(|line| line.strip_prefix(name)?.trim().parse::<u64>().ok()).unwrap_or(0);
    of("anon ") + of("shmem ")
}

fn look_in(folder: &Path, depth: usize, room: &mut Room) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let (name, path) = (entry.file_name().to_string_lossy().into_owned(), entry.path());
        if name.ends_with(".scope") {
            let is_model = name.starts_with(MODEL_SCOPE);
            let is_slice = SLICE_SCOPES.iter().any(|start| name.starts_with(start));
            let Some(limit) = number(&path.join("memory.max")).filter(|_| is_model || is_slice) else { continue };
            let used = used(&path);
            let usual = if is_model { usual_of_model(limit) } else { USUAL_SLICE.max(used + GROWTH).min(limit) };
            let sum = if is_model { &mut room.models } else { &mut room.slices };
            *sum = Some(sum.unwrap_or(0) + usual.saturating_sub(used));
        } else if depth < DEEPEST && (name.ends_with(".slice") || name.ends_with(".service")) {
            look_in(&path, depth + 1, room);
        }
    }
}

impl Room {
    pub fn now() -> Self {
        let mut room = Self { available: available_memory().unwrap_or(u64::MAX), ..Self::default() };
        look_in(Path::new(SCOPES), 0, &mut room);
        room
    }

    pub(crate) fn limits(&self, limits: &Limits) -> Option<Limits> {
        let Some(promised) = self.models else { return Some(limits.clone()) };
        let keep_free = limits.keep_free.max(promised + RESERVE);
        let is_enough = self.available >= keep_free + USUAL_SLICE.min(limits.memory);
        is_enough.then(|| Limits { keep_free, ..limits.clone() })
    }
}

pub(crate) fn wait(look: &dyn Fn() -> Room, fits: &dyn Fn(&Room) -> Option<Limits>, longest: Duration, cancel: &Cancel, progress: &mut dyn FnMut(Progress)) -> Result<Limits, Problem> {
    let started = Instant::now();
    let mut is_told = false;
    loop {
        cancel.check()?;
        if let Some(limits) = fits(&look()) {
            return Ok(limits);
        }
        if started.elapsed() >= longest {
            return Err(Problem::Busy { other: MODEL.to_owned(), seconds: started.elapsed().as_secs() });
        }
        if !std::mem::replace(&mut is_told, true) {
            progress(Progress::Waiting { other: MODEL.to_owned(), ahead: None });
        }
        std::thread::sleep(PAUSE);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    const GIGABYTE: u64 = 1 << 30;

    #[test]
    fn a_slice_runs_beside_a_model_when_both_fit() {
        let limits = Limits::default();
        let room = |available: u64, models: Option<u64>| Room { available: available * GIGABYTE, models: models.map(|models| models * GIGABYTE), slices: None };
        assert_eq!(room(3, None).limits(&limits).map(|limits| limits.keep_free), Some(limits.keep_free));
        assert_eq!(room(17, Some(4)).limits(&limits).map(|limits| limits.keep_free), Some(9 * GIGABYTE));
        assert!(room(12, Some(4)).limits(&limits).is_some() && room(11, Some(4)).limits(&limits).is_none());
    }

    #[test]
    fn a_slice_without_room_waits_for_the_model_and_says_so() {
        let looks = Cell::new(0);
        let look = || {
            looks.set(looks.get() + 1);
            Room { available: 8 * GIGABYTE, models: (looks.get() < 3).then_some(4 * GIGABYTE), slices: None }
        };
        let (limits, cancel) = (Limits::default(), Cancel::default());
        let mut told = Vec::new();
        let found = wait(&look, &|room| room.limits(&limits), Duration::from_secs(20), &cancel, &mut |step| told.push(step)).expect("room");
        assert_eq!((found.keep_free, told), (limits.keep_free, vec![Progress::Waiting { other: MODEL.into(), ahead: None }]));
        let never = || Room { available: 0, models: Some(0), slices: None };
        let result = wait(&never, &|room| room.limits(&limits), Duration::ZERO, &cancel, &mut |_| ());
        assert!(matches!(result, Err(Problem::Busy { other, .. }) if other == MODEL));
        cancel.cancel();
        assert!(matches!(wait(&never, &|_| None, Duration::from_secs(9), &cancel, &mut |_| ()), Err(Problem::Cancelled)));
    }

    #[test]
    fn the_memory_promised_to_running_work_is_counted() {
        let folder = std::env::temp_dir().join(format!("3dy-room-{}", std::process::id()));
        let scope = |path: &str, limit: &str, used: u64| {
            let path = folder.join(path);
            fs::create_dir_all(&path).expect("made");
            fs::write(path.join("memory.max"), limit).expect("written");
            fs::write(path.join("memory.stat"), format!("anon {used}\nfile 999\nshmem 0\n")).expect("written");
        };
        let start = "user-1000.slice/user@1000.service/app.slice";
        scope(&format!("{start}/3dy-make-7-0.scope"), &(8 * GIGABYTE).to_string(), 2 * GIGABYTE);
        scope(&format!("{start}/app-flatpak-com.anycubic.AnycubicSlicer-1.scope"), &(8 * GIGABYTE).to_string(), GIGABYTE);
        scope(&format!("{start}/app-flatpak-com.bambulab.BambuStudio-1.scope"), "max", GIGABYTE);
        scope(&format!("{start}/app-other.scope"), &GIGABYTE.to_string(), 0);
        let mut room = Room::default();
        look_in(&folder, 0, &mut room);
        assert_eq!((room.models, room.slices), (Some(4 * GIGABYTE), Some(2 * GIGABYTE)));
        fs::remove_dir_all(folder).expect("removed");
    }
}
