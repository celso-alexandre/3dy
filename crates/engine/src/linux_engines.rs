use std::fs;
use std::path::PathBuf;

use super::{APPLICATIONS, Application, SCRIPT, guarded, run_process};
use crate::engine::{Engine, Output, Run};
use crate::prepare::Family;
use crate::problem::{Problem, disk};

#[derive(Clone, Debug)]
pub struct OfficialEngines {
    roots: Vec<PathBuf>,
}

impl OfficialEngines {
    pub fn installed() -> Self {
        let home = std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share/flatpak"));
        Self { roots: home.into_iter().chain([PathBuf::from("/var/lib/flatpak")]).collect() }
    }

    fn find(&self, family: Family) -> Result<(Application, PathBuf), Problem> {
        let missing = Problem::EngineMissing { family };
        let application = APPLICATIONS.into_iter().find(|known| known.family == family).ok_or(missing.clone())?;
        let mut folders = self.roots.iter().map(|root| root.join("app").join(application.identifier).join("current/active"));
        let folder = folders.find(|folder| folder.join("files/bin").join(application.program).exists()).ok_or(missing)?;
        Ok((application, folder))
    }
}

impl Engine for OfficialEngines {
    fn version(&self, family: Family) -> Result<String, Problem> {
        let (application, folder) = self.find(family)?;
        let folder = fs::canonicalize(&folder).map_err(|_| Problem::EngineMissing { family })?;
        let commit = folder.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        Ok(format!("{} {}", application.program, &commit[..commit.len().min(12)]))
    }

    fn slice(&self, run: Run) -> Result<Output, Problem> {
        if let Some(helper) = slicer_guard::helper() {
            return crate::helped::slice(helper, run);
        }
        let (application, _) = self.find(run.family)?;
        let folder = fs::canonicalize(run.folder).map_err(disk)?;
        let input = fs::canonicalize(run.input).map_err(disk)?;
        for name in ["config", "data", "cache", "temporary"] {
            fs::create_dir_all(folder.join(name)).map_err(disk)?;
        }
        let mut command = guarded(run.limits.threads);
        command
            .args(["flatpak", "run", "--sandbox", "--die-with-parent", "--no-session-bus", "--unshare=network"])
            .args(["--nosocket=x11", "--nosocket=wayland", "--nosocket=fallback-x11", "--nodevice=all"])
            .arg(format!("--filesystem={}", folder.display()));
        if let Some(libraries) = application.libraries {
            command.arg(format!("--env=LD_LIBRARY_PATH={libraries}"));
        }
        command
            .args(["--command=sh", application.identifier, "-c", SCRIPT])
            .args([&folder, &input])
            .arg(format!("/app/bin/{}", application.program));
        run_process(command, &folder, run)
    }
}
