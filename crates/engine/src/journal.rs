use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;

use crate::finish::{GCODE, INPUT, PACKAGE};
use crate::prepare::Job;
use crate::problem::{Problem, disk};
use crate::report::Report;

const FAILURES: &str = "engine-failures.jsonl";
const OLDER: &str = "engine-failures.older.jsonl";
const REFERENCES: &str = "references";
const REPORT: &str = "report.json";

#[derive(Clone, Debug)]
pub struct Journal {
    pub folder: PathBuf,
    pub limit: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shape {
    pub pieces: usize,
    pub triangles: usize,
    pub open_edges: usize,
    pub size: [f64; 3],
}

impl Shape {
    pub fn of(job: &Job) -> Self {
        let mut shape = Self { pieces: job.pieces.len(), ..Self::default() };
        for mesh in job.meshes() {
            shape.triangles += mesh.triangles.len();
            let mut corners: HashMap<[u32; 3], u32> = HashMap::new();
            let mut places = Vec::with_capacity(mesh.vertices.len());
            for vertex in &mesh.vertices {
                let next = corners.len() as u32;
                places.push(*corners.entry(vertex.map(|value| (value + 0.0).to_bits())).or_insert(next));
            }
            let mut edges: HashMap<(u32, u32), i32> = HashMap::new();
            for triangle in &mesh.triangles {
                let corner = |index: usize| places.get(triangle[index % 3] as usize).copied().unwrap_or(u32::MAX);
                for index in 0..3 {
                    let (from, to) = (corner(index), corner(index + 1));
                    *edges.entry((from.min(to), from.max(to))).or_default() += if from < to { 1 } else { -1 };
                }
            }
            shape.open_edges += edges.values().filter(|balance| **balance != 0).count();
        }
        for axis in 0..3 {
            let low = job.pieces.iter().map(|piece| piece.low[axis]).fold(f64::MAX, f64::min);
            shape.size[axis] = job.pieces.iter().map(|piece| piece.high[axis]).fold(f64::MIN, f64::max) - low;
        }
        shape
    }
}

impl Journal {
    pub fn standard() -> Option<Self> {
        let own = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|path| path.is_absolute());
        let base = own.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/share")))?;
        Some(Self { folder: base.join("3dy"), limit: 2 << 20 })
    }

    pub fn failure(&self, job: &Job, (key, engine): (&str, &str), problem: &Problem, was_retried: bool) -> Result<(), Problem> {
        let shape = Shape::of(job);
        let code = match problem {
            Problem::Crashed { code, .. } => *code,
            Problem::Failed { code, .. } => Some(*code),
            _ => None,
        };
        let detail = match problem {
            Problem::NoProtection { reason } | Problem::BadResult { reason } => reason.split(':').next(),
            _ => None,
        };
        let entry = json!({
            "time": SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs()),
            "engine": engine,
            "cause": problem.key(),
            "code": code,
            "detail": detail,
            "retried": was_retried,
            "fingerprint": key,
            "colors": job.tools.len(),
            "pieces": shape.pieces,
            "triangles": shape.triangles,
            "open_edges": shape.open_edges,
            "size": shape.size.map(|size| (size * 10.0).round() / 10.0),
            "settings": job.public_settings(),
        });
        fs::create_dir_all(&self.folder).map_err(disk)?;
        let path = self.folder.join(FAILURES);
        if fs::metadata(&path).is_ok_and(|file| file.len() > self.limit / 2) {
            fs::rename(&path, self.folder.join(OLDER)).map_err(disk)?;
        }
        let mut file = OpenOptions::new().create(true).append(true).open(path).map_err(disk)?;
        file.write_all(format!("{entry}\n").as_bytes()).map_err(disk)
    }

    pub fn keep_reference(&self, slice: &Path, key: &str, report: &Report) -> Result<PathBuf, Problem> {
        let folder = self.folder.join(REFERENCES).join(key);
        fs::create_dir_all(&folder).map_err(disk)?;
        for name in [INPUT, GCODE, PACKAGE] {
            fs::copy(slice.join(name), folder.join(name)).map_err(disk)?;
        }
        let report = serde_json::to_vec_pretty(report).map_err(|error| Problem::Disk { reason: error.to_string() })?;
        fs::write(folder.join(REPORT), report).map_err(disk)?;
        Ok(folder)
    }
}
