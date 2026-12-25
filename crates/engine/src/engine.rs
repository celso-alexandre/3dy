use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::prepare::Family;
use crate::problem::Problem;
use crate::quiet::Quiet;

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Progress {
    Waiting { other: String, ahead: Option<usize> },
    Preparing,
    Slicing { percent: u8, layer: Option<u32> },
    Retrying,
    Finishing,
}

#[derive(Clone, Debug, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    pub fn check(&self) -> Result<(), Problem> {
        if self.is_cancelled() { Err(Problem::Cancelled) } else { Ok(()) }
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Limits {
    pub time: Duration,
    pub stall: Duration,
    pub wait: Duration,
    pub memory: u64,
    pub least_memory: u64,
    pub keep_free: u64,
    pub free_disk: u64,
    pub threads: Option<usize>,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            time: Duration::from_secs(45 * 60),
            stall: Duration::from_secs(3 * 60),
            wait: Duration::from_secs(30 * 60),
            memory: 8 << 30,
            least_memory: 2 << 30,
            keep_free: 2 << 30,
            free_disk: 5 << 30,
            threads: None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Output {
    pub gcode: PathBuf,
    pub package: Option<PathBuf>,
    pub notes: Vec<String>,
    pub grams: Option<f64>,
    pub seconds: f64,
    pub peak_memory: u64,
}

pub struct Run<'a> {
    pub family: Family,
    pub input: &'a Path,
    pub folder: &'a Path,
    pub limits: &'a Limits,
    pub cancel: &'a Cancel,
    pub quiet: Option<&'a Quiet>,
    pub check: &'a dyn Fn() -> Result<(), Problem>,
    pub progress: &'a mut dyn FnMut(Progress),
}

pub trait Engine: Send + Sync {
    fn version(&self, family: Family) -> Result<String, Problem>;
    fn slice(&self, run: Run) -> Result<Output, Problem>;
}
