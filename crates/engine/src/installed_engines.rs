use std::fs;
use std::process::Command;

use slicer_guard::Official;

use super::{APPLICATIONS, PACKAGE, run_process};
use crate::engine::{Engine, Output, Run};
use crate::prepare::Family;
use crate::problem::{Problem, disk};

#[derive(Clone, Debug)]
pub struct OfficialEngines;

impl OfficialEngines {
    pub fn installed() -> Self {
        Self
    }

    fn find(&self, family: Family) -> Result<Official, Problem> {
        let known = APPLICATIONS.into_iter().find(|known| known.family == family);
        known.and_then(|known| slicer_guard::official(known.identifier)).ok_or(Problem::EngineMissing { family })
    }
}

impl Engine for OfficialEngines {
    fn version(&self, family: Family) -> Result<String, Problem> {
        let program = self.find(family)?.program;
        let found = fs::metadata(&program).map_err(|_| Problem::EngineMissing { family })?;
        let changed = found.modified().ok().and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |time| time.as_secs());
        let name = program.file_stem().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        Ok(format!("{name} {:x}-{changed:x}", found.len()))
    }

    fn slice(&self, run: Run) -> Result<Output, Problem> {
        if let Some(helper) = slicer_guard::helper() {
            return crate::helped::slice(helper, run);
        }
        let program = self.find(run.family)?.program;
        let folder = std::path::absolute(run.folder).map_err(disk)?;
        let input = std::path::absolute(run.input).map_err(disk)?;
        let mut command = Command::new(program);
        command.args(["--debug", "4", "--outputdir"]).arg(&folder).args(["--slice", "1", "--export-3mf", PACKAGE]).arg(&input);
        run_process(command, &folder, run)
    }
}
