use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::finish::{GCODE, INPUT, PACKAGE};
use crate::problem::{Problem, disk};
use crate::report::Report;
use crate::safety::PROMISE;

const FORMAT: u32 = 11;
const REPORT: &str = "report.json";
const ABANDONED: Duration = Duration::from_secs(24 * 3600);

#[derive(Clone, Debug)]
pub struct Cache {
    pub folder: PathBuf,
    pub limit: u64,
}

#[derive(Serialize, Deserialize)]
struct Stored {
    format: u32,
    report: Report,
    sizes: Vec<(String, u64)>,
    sums: Vec<(String, String)>,
}

fn sum(path: &Path) -> std::io::Result<String> {
    let mut hasher = Sha256::new();
    std::io::copy(&mut fs::File::open(path)?, &mut Hashing(&mut hasher))?;
    Ok(hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
}

struct Hashing<'a>(&'a mut Sha256);

impl std::io::Write for Hashing<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Cache {
    pub fn standard() -> Option<Self> {
        let own = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|path| path.is_absolute());
        let base = own.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache")))?;
        Some(Self { folder: base.join("3dy/slices"), limit: 2 << 30 })
    }

    fn place(&self, key: &str) -> PathBuf {
        self.folder.join(key)
    }

    pub fn find(&self, key: &str) -> Option<(Report, PathBuf)> {
        let folder = self.place(key);
        let stored: Stored = serde_json::from_slice(&fs::read(folder.join(REPORT)).ok()?).ok()?;
        let is_whole = stored.format == FORMAT && stored.sizes.iter().all(|(name, size)| fs::metadata(folder.join(name)).is_ok_and(|file| file.len() == *size));
        let has_all = [GCODE, INPUT, PACKAGE, PROMISE].iter().all(|wanted| stored.sizes.iter().any(|(name, _)| name == wanted));
        let is_intact = || [GCODE, PACKAGE].iter().all(|name| {
            let known = stored.sums.iter().find(|(own, _)| own == name).map(|(_, known)| known);
            known.is_some() && sum(&folder.join(name)).ok().as_ref() == known
        });
        if !is_whole || !has_all || !is_intact() {
            let _ = fs::remove_dir_all(&folder);
            return None;
        }
        if let Ok(file) = fs::File::open(folder.join(REPORT)) {
            let _ = file.set_modified(SystemTime::now());
        }
        Some((stored.report, folder))
    }

    pub fn check_space(&self, free_disk: u64) -> Result<(), Problem> {
        let space = rustix::fs::statvfs(&self.folder).map_err(|error| disk(error.into()))?;
        let available = space.f_bavail.saturating_mul(space.f_frsize);
        if available < free_disk {
            return Err(Problem::DiskFull { needed: free_disk, available });
        }
        Ok(())
    }

    pub fn work_folder(&self) -> Result<Work, Problem> {
        fs::create_dir_all(&self.folder).map_err(disk)?;
        self.sweep();
        for number in 0..1000 {
            let path = self.folder.join(format!("work-{}-{number}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Work(path)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(disk(error)),
            }
        }
        Err(Problem::Disk { reason: "no free work folder".into() })
    }

    pub fn sweep(&self) {
        for entry in fs::read_dir(&self.folder).into_iter().flatten().flatten() {
            let report = entry.path().join(REPORT);
            let is_old = fs::read(&report).is_ok_and(|bytes| serde_json::from_slice::<Stored>(&bytes).map_or(true, |stored| stored.format != FORMAT));
            if is_old {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
        for entry in fs::read_dir(&self.folder).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(owner) = name.strip_prefix("work-").and_then(|name| name.split('-').next()) else { continue };
            let is_running = Path::new("/proc").join(owner).exists();
            let age = entry.metadata().and_then(|data| data.modified()).ok().and_then(|time| time.elapsed().ok());
            if !is_running || age.is_some_and(|age| age > ABANDONED) {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }

    pub fn keep(&self, key: &str, finished: &Path, report: &Report) -> Result<PathBuf, Problem> {
        let mut sizes = Vec::new();
        for entry in fs::read_dir(finished).map_err(disk)? {
            let entry = entry.map_err(disk)?;
            sizes.push((entry.file_name().to_string_lossy().into_owned(), entry.metadata().map_err(disk)?.len()));
            fs::File::open(entry.path()).and_then(|file| file.sync_all()).map_err(disk)?;
        }
        let mut sums = Vec::new();
        for name in [GCODE, PACKAGE].into_iter().filter(|name| finished.join(name).is_file()) {
            sums.push((name.to_owned(), sum(&finished.join(name)).map_err(disk)?));
        }
        sizes.sort();
        let stored = Stored { format: FORMAT, report: report.clone(), sizes, sums };
        let bytes = serde_json::to_vec(&stored).map_err(|error| Problem::Disk { reason: error.to_string() })?;
        fs::write(finished.join(REPORT), bytes).map_err(disk)?;
        fs::File::open(finished.join(REPORT)).and_then(|file| file.sync_all()).map_err(disk)?;
        let folder = self.place(key);
        if folder.exists() {
            fs::remove_dir_all(&folder).map_err(disk)?;
        }
        fs::rename(finished, &folder).map_err(disk)?;
        self.shrink(key);
        Ok(folder)
    }

    fn shrink(&self, newest: &str) {
        let mut slices = Vec::new();
        for entry in fs::read_dir(&self.folder).into_iter().flatten().flatten() {
            let Ok(report) = fs::metadata(entry.path().join(REPORT)) else { continue };
            let files = fs::read_dir(entry.path()).into_iter().flatten().flatten();
            let size: u64 = files.filter_map(|file| file.metadata().ok()).map(|data| data.len()).sum();
            slices.push((report.modified().unwrap_or(SystemTime::UNIX_EPOCH), size, entry.path()));
        }
        slices.sort();
        let mut total: u64 = slices.iter().map(|(_, size, _)| size).sum();
        for (_, size, path) in slices {
            if total <= self.limit {
                break;
            }
            if !path.ends_with(newest) && fs::remove_dir_all(&path).is_ok() {
                total -= size;
            }
        }
    }
}

pub struct Work(PathBuf);

impl Work {
    pub fn folder(&self, name: &str) -> Result<PathBuf, Problem> {
        let path = self.0.join(name);
        fs::create_dir(&path).map_err(disk)?;
        Ok(path)
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
