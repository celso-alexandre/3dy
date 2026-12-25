use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use slicer_editor::{Batch, Origin, StepId};
use slicer_guard::Watched;
use slicer_import::{ReplaceReport, Replacing, replace_piece};
use slicer_model::{Document, ObjectId};
use slicer_project::Carried;
use slicer_threemf::Source;

use crate::outside::Control;
use crate::project::{Opened, SavedState, Stamp, as_written, free_name, open_project_for, open_to_add};
use crate::text::say;
use crate::workspace::{Finish, Step, Tab, WindowEvent, Workspace};

#[derive(Debug)]
pub(crate) struct Newer {
    pub opened: Opened,
    stamp: Stamp,
    is_told: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Model {
    pub path: PathBuf,
    pub stamp: Option<Stamp>,
    pub object: ObjectId,
    pub model: Option<ObjectId>,
    pub is_newer: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Behind {
    taken: Vec<(StepId, Option<Stamp>)>,
    pub models: Vec<Model>,
    #[serde(skip)]
    files: Vec<(StepId, Files)>,
}

type Files = (Option<Arc<Source>>, Arc<Carried>);

fn is_model(path: &Path) -> bool {
    slicer_import::Kind::of(path).is_some()
}

impl Behind {
    pub fn of_model(opened: &Opened) -> Self {
        let mut behind = Self::default();
        if is_model(&opened.path) {
            let objects = &opened.editor.document().objects;
            let is_only = objects.len() == 1;
            let model = |object: &ObjectId| Model { path: opened.path.clone(), stamp: opened.stamp, object: object.clone(), model: (!is_only).then(|| object.clone()), is_newer: false };
            behind.models = objects.keys().map(model).collect();
        }
        behind
    }

    pub fn saved(&mut self) {
        self.taken.clear();
    }

    pub fn follow(&mut self, model: Model) {
        self.models.retain(|known| known.object != model.object);
        self.models.push(model);
    }
}

impl Tab {
    pub(crate) fn known_stamp(&self) -> Option<Stamp> {
        let undone = self.behind.taken.iter().find(|(step, _)| !self.editor.is_applied(*step));
        undone.map_or(self.stamp, |(_, before)| *before)
    }

    pub(crate) fn files(&self) -> Files {
        let undone = self.behind.files.iter().find(|(step, _)| !self.editor.is_applied(*step));
        undone.map_or_else(|| (self.source.clone(), self.carried.clone()), |(_, before)| before.clone())
    }

    fn take(&mut self, newer: Newer, origin: Origin) {
        let Newer { opened, stamp, .. } = newer;
        let (before, files) = (self.known_stamp(), self.files());
        self.behind.files.retain(|(step, _)| self.editor.is_applied(*step));
        let step = self.editor.adopt(opened.editor.document().clone(), origin, &say!("step.changed_outside"));
        self.behind.files.extend(step.iter().map(|step| (step.id, files.clone())));
        self.behind.taken.extend(step.map(|step| (step.id, before)));
        self.aliases.learn(self.editor.document());
        self.is_own_file = opened.has_project;
        self.source = opened.source.map(Arc::new);
        self.carried = Arc::new(opened.carried);
        self.file_filaments = opened.file_filaments;
        (self.notices, self.warnings, self.imported) = (opened.notices, opened.warnings, opened.imported);
        (self.purge_raised, self.linked) = (opened.purge_raised, opened.linked);
        self.opened_at = SavedState::of(&self.editor);
        self.saved = Some(self.opened_at);
        self.stamp = Some(stamp);
        self.kept_against = None;
    }
}

pub(crate) fn changed_step(workspace: &mut Workspace, changed: Watched) -> Step {
    look_again(workspace, changed, Vec::new())
}

fn look_again(workspace: &mut Workspace, changed: Watched, mut looked: Vec<String>) -> Step {
    let Some(stamp) = changed.stamp else { return Step::done() };
    let is_news = |tab: &Tab| !is_model(&changed.path) && !looked.contains(&tab.id) && tab.path.as_ref() == Some(&changed.path) && tab.stamp != Some(stamp) && tab.kept_against != Some(stamp) && tab.newer.as_ref().is_none_or(|newer| newer.stamp != stamp);
    if let Some(tab) = workspace.tabs.iter().find(|tab| is_news(tab)) {
        looked.push(tab.id.clone());
        let (id, machine) = (tab.id.clone(), tab.editor.document().plates.iter().find_map(|plate| plate.machine.clone()));
        return Step::Work {
            blocks: false,
            run: Box::new(move |_| {
                let opened = open_project_for(&changed.path, machine.as_ref()).ok().filter(|_| changed.is_current());
                Box::new(move |workspace: &mut Workspace| {
                    if let (Some(opened), Some(tab)) = (opened, workspace.tab_mut(&id))
                        && tab.path.as_ref() == Some(&changed.path)
                        && tab.stamp != Some(stamp)
                        && tab.kept_against != Some(stamp)
                    {
                        tab.newer = Some(Newer { opened, stamp, is_told: false });
                    }
                    look_again(workspace, changed, looked)
                }) as Finish
            }),
        };
    }
    let mut told = Vec::new();
    let mut wanted = None;
    for tab in &mut workspace.tabs {
        let is_ready = !tab.is_unsaved() && !tab.editor.is_held();
        let id = tab.id.clone();
        for model in tab.behind.models.iter_mut().filter(|model| model.path == changed.path && model.stamp != Some(stamp)) {
            (model.stamp, model.is_newer) = (Some(stamp), true);
            if is_ready && wanted.is_none() {
                wanted = Some((id.clone(), model.object.clone()));
            } else {
                told.push(WindowEvent::ModelChanged { tab: id.clone(), path: model.path.clone(), piece: model.object.clone(), is_taken: false, report: None });
            }
        }
    }
    told.into_iter().for_each(|event| workspace.tell(event));
    wanted.map_or_else(Step::done, |(tab, object)| take_model_step(workspace, &tab, &object, true))
}

pub(crate) fn take_model_step(workspace: &mut Workspace, tab: &str, object: &ObjectId, only_if_saved: bool) -> Step {
    let found = workspace.tab_mut(tab).and_then(|tab| {
        let model = tab.behind.models.iter().find(|model| model.object == *object && model.is_newer)?.clone();
        Some((model, tab.editor.document().clone(), tab.editor.revision()))
    });
    let Some((model, document, revision)) = found else { return Step::done() };
    let (id, object) = (tab.to_owned(), object.clone());
    Step::Work {
        blocks: false,
        run: Box::new(move |_: &Control| {
            let (commands, report) = newer_shape(&document, &model).map(|(commands, report)| (commands, Box::new(report))).unzip();
            Box::new(move |workspace: &mut Workspace| {
                let Some(tab) = workspace.tab_mut(&id) else { return Step::done() };
                let is_free = tab.editor.revision() == revision && !tab.editor.is_held() && !(only_if_saved && tab.is_unsaved());
                let label = say!("step.model_changed", file = crate::folders::shown(&model.path));
                let batch = commands.filter(|_| is_free).map(|commands| Batch::new(Origin::Person, label, commands).based_on(revision));
                let is_taken = batch.is_some_and(|batch| {
                    let batch = crate::tower::kept_clear(&tab.editor, &crate::default_machines(), batch);
                    tab.editor.run(batch).is_ok()
                });
                if is_taken {
                    tab.behind.models.iter_mut().filter(|known| known.object == object).for_each(|known| known.is_newer = false);
                }
                workspace.tell(WindowEvent::ModelChanged { tab: id, path: model.path, piece: object, is_taken, report: report.filter(|_| is_taken) });
                Step::done()
            }) as Finish
        }),
    }
}

fn newer_shape(document: &Document, model: &Model) -> Option<(Vec<slicer_editor::Command>, ReplaceReport)> {
    let machine = document.plates.iter().find_map(|plate| plate.machine.as_ref());
    let opened = open_to_add(&model.path, machine).ok().filter(|_| Stamp::of(&model.path) == model.stamp)?;
    let written = as_written(&opened);
    let other = written.as_ref().unwrap_or(opened.editor.document());
    let wanted = model.model.as_ref().filter(|wanted| other.objects.contains_key(*wanted));
    let replaced = replace_piece(document, &model.object, other, wanted, &Replacing::default()).ok()?;
    (!replaced.commands.is_empty()).then_some((replaced.commands, replaced.report))
}

impl Workspace {
    pub fn follow_model(&mut self, tab: &str, path: PathBuf, stamp: Option<Stamp>, object: ObjectId, model: Option<ObjectId>) {
        if let Some(tab) = self.tab_mut(tab) {
            tab.behind.follow(Model { path, stamp, object, model, is_newer: false });
        }
    }

    pub fn has_newer(&self, tab: &str) -> bool {
        self.tabs.iter().any(|own| own.id == tab && own.newer.is_some())
    }

    pub(crate) fn take_newer(&mut self, tab: &str, origin: Origin) -> bool {
        let Some(own) = self.tab_mut(tab).filter(|tab| !tab.is_saving()) else { return false };
        let Some(newer) = own.newer.take() else { return false };
        own.take(newer, origin);
        let (tab, path, revision) = (own.id.clone(), own.path.clone().unwrap_or_default(), own.editor.revision());
        self.tell(WindowEvent::FileTaken { tab, path, revision });
        true
    }

    pub fn take_new_version(&mut self, tab: &str) -> bool {
        self.take_newer(tab, Origin::Person)
    }

    pub fn keep_mine(&mut self, tab: &str) {
        if let Some(tab) = self.tab_mut(tab) {
            tab.kept_against = tab.newer.take().map(|newer| newer.stamp);
        }
    }

    pub fn show_new_version(&mut self, tab: &str) -> Option<String> {
        let own = self.tab_mut(tab)?;
        let newer = own.newer.take()?;
        own.kept_against = Some(newer.stamp);
        let mut path = free_name(own.path.as_deref()?);
        while self.tabs.iter().any(|tab| tab.path.as_ref() == Some(&path)) {
            path = free_name(&path);
        }
        let position = self.add_opened(newer.opened);
        let beside = &mut self.tabs[position];
        (beside.path, beside.is_own_file, beside.stamp, beside.saved) = (Some(path.clone()), true, None, None);
        (beside.linked, beside.purge_raised) = (0, Vec::new());
        let id = beside.id.clone();
        self.tell(WindowEvent::Opened { tab: id.clone(), path, was_open: false, by_person: true });
        Some(id)
    }

    pub(crate) fn settle_newer(&mut self) {
        let mut ready = Vec::new();
        let mut told = Vec::new();
        for tab in self.tabs.iter_mut().filter(|tab| !tab.is_saving()) {
            let (is_unsaved, is_held) = (tab.is_unsaved(), tab.editor.is_held());
            let Some(newer) = &mut tab.newer else { continue };
            if !is_unsaved && !is_held {
                ready.push(tab.id.clone());
            } else if is_unsaved && !std::mem::replace(&mut newer.is_told, true) {
                told.push(WindowEvent::FileChanged { tab: tab.id.clone(), path: tab.path.clone().unwrap_or_default(), is_unsaved });
            }
        }
        told.into_iter().for_each(|event| self.tell(event));
        for tab in ready {
            self.take_newer(&tab, Origin::Person);
        }
    }

    pub(crate) fn followed(&self) -> Vec<Watched> {
        let mut found: Vec<Watched> = Vec::new();
        let mut add = |path: &Path, stamp: Option<Stamp>| {
            if stamp.is_some() && found.iter().all(|known| known.path != path) {
                found.push(Watched { path: path.to_owned(), stamp });
            }
        };
        for tab in &self.tabs {
            if let Some(path) = &tab.path {
                add(path, tab.newer.as_ref().map(|newer| newer.stamp).or(tab.kept_against).or(tab.stamp));
            }
        }
        for model in self.tabs.iter().flat_map(|tab| &tab.behind.models) {
            add(&model.path, model.stamp);
        }
        found.truncate(slicer_guard::MOST_WATCHED);
        found
    }

    pub(crate) fn learn_models(&mut self, position: usize, before: &Document, models: Vec<NewModel>) {
        let tab = &mut self.tabs[position];
        let document = tab.editor.document();
        let mut found = Vec::new();
        for new in models {
            match new.object {
                Some(object) => found.push(Model { path: new.path, stamp: new.stamp, object, model: new.model, is_newer: false }),
                None => {
                    for (id, object) in document.objects.iter().filter(|(id, _)| !before.objects.contains_key(*id)) {
                        let mut same = new.names.iter().filter(|(_, name)| *name == object.name);
                        if let (Some((model, _)), None) = (same.next(), same.next()) {
                            found.push(Model { path: new.path.clone(), stamp: new.stamp, object: id.clone(), model: Some(model.clone()), is_newer: false });
                        }
                    }
                }
            }
        }
        found.into_iter().for_each(|model| tab.behind.follow(model));
    }
}

#[derive(Clone, Debug)]
pub(crate) struct NewModel {
    pub path: PathBuf,
    pub stamp: Option<Stamp>,
    pub object: Option<ObjectId>,
    pub model: Option<ObjectId>,
    pub names: Vec<(ObjectId, String)>,
}

