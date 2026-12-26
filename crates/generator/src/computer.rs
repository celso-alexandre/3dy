use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use slicer_engine::{RESERVE, usual_of_model};

use crate::text::outside;
use crate::trouble::Trouble;

const GIGABYTE: u64 = 1 << 30;
const LAST_FREE: u64 = 3 * GIGABYTE / 2;
const HEAVY_ON_THE_CARD: u64 = 3 * GIGABYTE;
const LEAST_MEMORY: u64 = 12 * GIGABYTE;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Detail {
    pub resolution: u32,
    pub triangles: u32,
    pub graphics: u64,
    pub memory: u64,
    pub seconds: [u64; 4],
}

pub const FINE: Detail = Detail { resolution: 1024, triangles: 800_000, graphics: 9 * GIGABYTE, memory: 8 * GIGABYTE, seconds: [12, 11, 150, 305] };
pub const PLAIN: Detail = Detail { resolution: 512, triangles: 150_000, graphics: 6 * GIGABYTE, memory: 5 * GIGABYTE, seconds: [11, 11, 28, 95] };

impl Detail {
    pub fn needed(self) -> u64 {
        usual_of_model(self.memory) + RESERVE
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Room {
    pub total: u64,
    pub free: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Computer {
    pub graphics: Room,
    pub memory: Room,
    pub slices: u64,
    pub is_card_used: bool,
    pub has_game: bool,
}

pub fn memory() -> Room {
    let text = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let number = |name: &str| {
        let line = text.lines().find_map(|line| line.strip_prefix(name));
        line.and_then(|line| line.trim().trim_end_matches("kB").trim().parse::<u64>().ok()).unwrap_or(0) * 1024
    };
    Room { total: number("MemTotal:"), free: number("MemAvailable:") }
}

pub fn is_nearly_full() -> bool {
    memory().free < LAST_FREE
}

fn graphics() -> Room {
    let number = |path: &Path| fs::read_to_string(path).ok().and_then(|text| text.trim().parse::<u64>().ok());
    let cards = fs::read_dir("/sys/class/drm").into_iter().flatten().flatten().map(|entry| entry.path().join("device"));
    let known = cards.filter_map(|card| {
        let (total, used) = (number(&card.join("mem_info_vram_total"))?, number(&card.join("mem_info_vram_used"))?);
        Some(Room { total, free: total.saturating_sub(used) })
    });
    known.chain(nvidia()).max_by_key(|room| room.total).unwrap_or_default()
}

fn nvidia() -> Option<Room> {
    if !Path::new("/dev/nvidiactl").exists() {
        return None;
    }
    let mut command = Command::new("nvidia-smi");
    command.args(["--query-gpu=memory.total,memory.free", "--format=csv,noheader,nounits"]).stdin(Stdio::null()).stderr(Stdio::null());
    let output = command.output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let (total, free) = text.lines().next()?.split_once(',')?;
    let bytes = |text: &str| text.trim().parse::<u64>().ok().map(|megabytes| megabytes << 20);
    Some(Room { total: bytes(total)?, free: bytes(free)? })
}

fn is_game(command: &str) -> bool {
    outside("games.marks").iter().any(|mark| command.contains(mark))
}

fn processes() -> impl Iterator<Item = (PathBuf, String)> {
    let processes = fs::read_dir("/proc").into_iter().flatten().flatten();
    let known = processes.filter(|entry| entry.file_name().as_encoded_bytes().iter().all(u8::is_ascii_digit));
    known.filter_map(|entry| Some((entry.path(), String::from_utf8_lossy(&fs::read(entry.path().join("cmdline")).ok()?).replace('\0', " "))))
}

fn on_the_card(process: &Path) -> Option<u64> {
    let files = fs::read_dir(process.join("fdinfo")).ok()?;
    let mut most = BTreeMap::new();
    for text in files.flatten().filter_map(|file| fs::read_to_string(file.path()).ok()) {
        let of = |name: &str| text.lines().find_map(|line| line.strip_prefix(name)).map(str::trim);
        if let (Some(client), Some(memory)) = (of("drm-client-id:"), of("drm-memory-vram:")) {
            let kilobytes = memory.trim_end_matches("KiB").trim().parse::<u64>().unwrap_or(0);
            most.insert((client.to_owned(), of("drm-pdev:").map(str::to_owned)), kilobytes * 1024);
        }
    }
    Some(most.values().sum())
}

fn is_card_used(graphics: Room) -> bool {
    if graphics.total.saturating_sub(graphics.free) < HEAVY_ON_THE_CARD {
        return false;
    }
    let is_known = |command: &str| outside("graphics.programs").iter().any(|program| command.contains(program));
    processes().any(|(process, command)| on_the_card(&process).map_or_else(|| is_known(&command), |memory| memory >= HEAVY_ON_THE_CARD))
}

impl Computer {
    pub fn now() -> Self {
        let graphics = graphics();
        let has_game = processes().any(|(_, command)| is_game(&command));
        Self { graphics, memory: memory(), slices: slicer_engine::Room::now().slices.unwrap_or(0), is_card_used: is_card_used(graphics), has_game }
    }

    pub fn able(&self) -> Result<Detail, Trouble> {
        let Self { graphics, memory, .. } = *self;
        if graphics.total < PLAIN.graphics {
            return Err(Trouble::WeakGraphics { needed: PLAIN.graphics, found: graphics.total });
        }
        if memory.total < LEAST_MEMORY {
            return Err(Trouble::WeakMemory { needed: LEAST_MEMORY, found: memory.total });
        }
        Ok(if graphics.total >= FINE.graphics { FINE } else { PLAIN })
    }

    pub fn best(&self, finest: Detail) -> Result<Detail, Trouble> {
        let Self { graphics, memory, slices, is_card_used, has_game } = *self;
        self.able()?;
        if has_game {
            return Err(Trouble::Game);
        }
        if is_card_used {
            return Err(Trouble::CardInUse);
        }
        let fits = |detail: &Detail| detail.resolution <= finest.resolution && graphics.free >= detail.graphics && memory.free >= detail.needed();
        if let Some(detail) = [FINE, PLAIN].into_iter().find(fits) {
            return if memory.free >= detail.needed() + slices { Ok(detail) } else { Err(Trouble::Slicing) };
        }
        Err(match graphics.free < PLAIN.graphics {
            true => Trouble::BusyGraphics { needed: PLAIN.graphics, found: graphics.free },
            false => Trouble::BusyMemory { needed: PLAIN.needed(), found: memory.free },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_advice_follows_the_whole_computer_and_not_what_is_free_now() {
        let computer = |graphics: u64, memory: u64| Computer {
            graphics: Room { total: graphics * GIGABYTE, free: 0 },
            memory: Room { total: memory * GIGABYTE, free: 0 },
            has_game: true,
            ..Computer::default()
        };
        assert_eq!(computer(12, 16).able().map(|detail| detail.resolution), Ok(1024));
        assert_eq!(computer(8, 16).able().map(|detail| detail.resolution), Ok(512));
        assert!(matches!(computer(4, 16).able(), Err(Trouble::WeakGraphics { .. })));
        assert!(matches!(computer(12, 8).able(), Err(Trouble::WeakMemory { .. })));
    }

    #[test]
    fn a_weak_or_busy_computer_is_told_apart() {
        let computer = |total: u64, free: u64, memory: u64, has_game: bool| Computer {
            graphics: Room { total: total * GIGABYTE, free: free * GIGABYTE },
            memory: Room { total: 30 * GIGABYTE, free: memory * GIGABYTE },
            has_game,
            ..Computer::default()
        };
        assert_eq!(computer(16, 13, 18, false).best(FINE), Ok(FINE));
        assert_eq!(computer(16, 13, 18, false).best(PLAIN), Ok(PLAIN));
        assert_eq!(computer(16, 13, 9, false).best(FINE), Ok(PLAIN));
        assert_eq!(computer(12, 7, 20, false).best(FINE), Ok(PLAIN));
        assert!(matches!(computer(4, 4, 20, true).best(FINE), Err(Trouble::WeakGraphics { .. })));
        assert_eq!(computer(16, 13, 18, true).best(FINE), Err(Trouble::Game));
        assert!(matches!(computer(16, 3, 18, false).best(FINE), Err(Trouble::BusyGraphics { .. })));
        assert!(matches!(computer(16, 13, 4, false).best(FINE), Err(Trouble::BusyMemory { .. })));
        let beside = Computer { slices: 2 * GIGABYTE, ..computer(16, 13, 18, false) };
        assert_eq!(beside.best(FINE), Ok(FINE));
        let crowded = Computer { slices: 2 * GIGABYTE, ..computer(16, 13, 12, false) };
        assert_eq!(crowded.best(FINE), Err(Trouble::Slicing));
        assert_eq!(Computer { is_card_used: true, ..beside }.best(FINE), Err(Trouble::CardInUse));
        let mut small = computer(16, 13, 8, false);
        small.memory.total = 8 * GIGABYTE;
        assert!(matches!(small.best(FINE), Err(Trouble::WeakMemory { .. })));
    }

    #[test]
    fn a_launcher_alone_is_not_a_game() {
        assert!(is_game("/home/a/.local/share/Steam/ubuntu12_32/reaper SteamLaunch AppId=570 -- game"));
        assert!(!is_game("/home/a/.local/share/Steam/steamrt64/steam -srt-logger-opened"));
    }
}
