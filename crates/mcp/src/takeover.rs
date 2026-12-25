use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::kept::{self, KeptTab};
use crate::project::{Opened, Stamp, open_project};
use crate::workspace::{Tab, WindowEvent, Workspace};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alone {
    WindowWanted,
    Elsewhere,
    Idle,
}

const LIST: &str = "tabs.json";

#[derive(Serialize, Deserialize)]
struct LeftTab {
    id: String,
    kept: PathBuf,
    path: Option<PathBuf>,
    snapshot: Option<PathBuf>,
    is_own: bool,
    stamp: Option<Stamp>,
}

#[derive(Serialize, Deserialize)]
struct Left {
    tabs: Vec<LeftTab>,
    active: Option<String>,
    next_tab: usize,
    next_draft: usize,
}

fn receive(tab: &LeftTab) -> io::Result<(Opened, KeptTab)> {
    let is_as_it_was = |path: &&PathBuf| tab.stamp.is_some() && Stamp::of(path) == tab.stamp;
    let original = tab.path.as_ref().filter(is_as_it_was);
    let from = original.or(tab.snapshot.as_ref()).or(tab.path.as_ref()).ok_or(io::ErrorKind::NotFound)?;
    let opened = open_project(from).map_err(|error| io::Error::other(format!("{error:?}")))?;
    let kept = kept::read(&tab.kept, opened.editor.document())?;
    Ok((opened, kept))
}

pub(crate) fn forget_left(folder: &Path) {
    let _ = std::fs::remove_file(folder.join(LIST));
    let _ = std::fs::remove_dir_all(folder);
}

impl Workspace {
    pub(crate) fn leave(&mut self, folder: &Path) -> io::Result<()> {
        let snapshots = self.protect_now()?;
        forget_left(folder);
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
        let mut tabs = Vec::new();
        for tab in &self.tabs {
            let kept = folder.join(format!("{}.kept", tab.id));
            kept::write(tab, self.drafts.iter().filter(|draft| draft.tab == tab.id), &kept)?;
            tabs.push(LeftTab {
                id: tab.id.clone(),
                kept,
                path: tab.path.clone(),
                snapshot: snapshots.iter().find(|(id, _)| *id == tab.id).map(|(_, path)| path.clone()),
                is_own: tab.is_own_file,
                stamp: tab.stamp,
            });
        }
        let left = Left { tabs, active: self.active.clone(), next_tab: self.next_tab, next_draft: self.next_draft };
        let partial = folder.join("tabs.partial");
        let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&partial)?;
        file.write_all(&serde_json::to_vec(&left)?)?;
        file.sync_all()?;
        std::fs::rename(partial, folder.join(LIST))
    }

    pub fn take_what_was_left(&mut self, folder: &Path) -> io::Result<bool> {
        let text = match std::fs::read(folder.join(LIST)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            other => other?,
        };
        let left: Left = serde_json::from_slice(&text)?;
        let (mut received, mut failed) = (Vec::new(), None);
        for tab in left.tabs {
            match receive(&tab) {
                Ok(found) => received.push((tab, found)),
                Err(error) => {
                    eprintln!("a file of the session before was not opened: {error}");
                    failed = Some(error);
                }
            }
        }
        if let Some(error) = failed.filter(|_| received.is_empty()) {
            return Err(error);
        }
        let snapshots: Vec<PathBuf> = received.iter().filter_map(|(tab, _)| tab.snapshot.clone()).collect();
        for (tab, (opened, kept)) in received {
            let position = self.add_opened(opened);
            self.arrive(position, tab, kept);
        }
        (self.next_tab, self.next_draft) = (self.next_tab.max(left.next_tab), self.next_draft.max(left.next_draft));
        if let Some(active) = left.active.filter(|active| self.tabs.iter().any(|tab| tab.id == *active)) {
            self.show(&active);
        }
        self.protect_now()?;
        if let Some(recovery) = &mut self.recovery {
            let old: Vec<String> = recovery.found.iter().filter(|found| snapshots.contains(&found.snapshot)).map(|found| found.id.clone()).collect();
            old.iter().for_each(|id| recovery.discard(id));
        }
        forget_left(folder);
        Ok(true)
    }

    fn arrive(&mut self, position: usize, left: LeftTab, kept: KeptTab) {
        let own: &mut Tab = &mut self.tabs[position];
        own.id = left.id;
        own.notices.clear();
        own.behind = kept.behind;
        own.editor = kept.editor;
        own.editor.set_machines(self.machines.clone());
        own.editor.set_known_settings(self.knowledge.keys());
        (own.aliases, own.selected) = (kept.aliases, kept.selected);
        (own.saved, own.opened_at, own.purge_raised, own.towers, own.linked) = (kept.saved, kept.opened_at, kept.purge_raised, kept.towers, kept.linked);
        (own.path, own.is_own_file, own.stamp) = (left.path, left.is_own, left.stamp);
        let (id, path) = (own.id.clone(), own.path.clone().unwrap_or_default());
        self.drafts.extend(kept.drafts.into_iter().map(|draft| draft.into_draft(id.clone())));
        self.tell(WindowEvent::Opened { tab: id, path, was_open: false, by_person: false });
    }

    pub(crate) fn protect_now(&mut self) -> io::Result<Vec<(String, PathBuf)>> {
        let Some(recovery) = self.recovery.as_mut() else { return Err(io::Error::other("no recovery folder")) };
        for job in recovery.due(&self.tabs, Instant::now(), true).0 {
            let start = Instant::now();
            let result = job.run();
            recovery.finished(&job.tab, start.elapsed(), &result, Instant::now());
            result?;
        }
        let unsaved = self.tabs.iter().filter(|tab| tab.is_unsaved());
        let found = unsaved.map(|tab| recovery.snapshot_of(&tab.id).map(|path| (tab.id.clone(), path)));
        found.collect::<Option<Vec<_>>>().ok_or_else(|| io::Error::other("an unsaved file has no copy"))
    }
}
