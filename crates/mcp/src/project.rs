use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use slicer_editor::{Batch, Command, Editor, Origin, Position, Revision, effective};
use slicer_import::{ImportError, Units};
use slicer_model::{Document, Machine, MachineId, Plate, PlateId};
use slicer_model::exchange::FilamentRecord;
use slicer_package::{Package, PackageError};
use slicer_project::{Carried, Notice};
use slicer_profiles::Target;
use slicer_threemf::{LoadError, SaveError, Source, Warning};

use crate::text::say;
use crate::tower::Towers;

pub use slicer_guard::Stamp;

#[derive(Debug)]
pub struct Opened {
    pub path: PathBuf,
    pub editor: Editor,
    pub source: Option<Source>,
    pub imported: Option<slicer_import::Report>,
    pub carried: Carried,
    pub notices: Vec<Notice>,
    pub warnings: Vec<Warning>,
    pub has_project: bool,
    pub saved: SavedState,
    pub purge_raised: Vec<PlateId>,
    pub towers: Towers,
    pub linked: usize,
    pub file_filaments: Vec<FilamentRecord>,
    pub stamp: Option<Stamp>,
}

#[derive(Debug)]
pub enum OpenError {
    Unreadable,
    NotAProject,
    NotAllowed,
    Damaged(String),
    TooLarge(String),
    Empty,
    Cancelled,
    Internal,
}

impl From<PackageError> for OpenError {
    fn from(error: PackageError) -> Self {
        match error {
            PackageError::Io(_) => Self::Unreadable,
            PackageError::LimitExceeded { .. } => Self::TooLarge(error.to_string()),
            other => Self::Damaged(other.to_string()),
        }
    }
}

impl From<LoadError> for OpenError {
    fn from(error: LoadError) -> Self {
        match error {
            LoadError::Package(error) => error.into(),
            LoadError::NoObjects | LoadError::NoModel => Self::Empty,
            LoadError::BrokenModel { .. } => Self::Damaged(error.to_string()),
        }
    }
}

impl From<ImportError> for OpenError {
    fn from(error: ImportError) -> Self {
        match error {
            ImportError::Unreadable => Self::Unreadable,
            ImportError::Empty => Self::Empty,
            other => Self::Damaged(other.to_string()),
        }
    }
}

pub fn open_project(path: &Path) -> Result<Opened, OpenError> {
    open_project_for(path, None)
}

pub fn open_project_for(path: &Path, machine: Option<&MachineId>) -> Result<Opened, OpenError> {
    catch_unwind(AssertUnwindSafe(|| read(path, machine))).unwrap_or(Err(OpenError::Internal))
}

pub fn open_to_add(path: &Path, machine: Option<&MachineId>) -> Result<Opened, OpenError> {
    let opened = open_project_for(path, machine)?;
    if opened.imported.as_ref().is_none_or(|report| report.units != Units::Inches) {
        return Ok(opened);
    }
    let again = || import(opened.path.clone(), opened.stamp, machine, Some(Units::Millimeters));
    catch_unwind(AssertUnwindSafe(again)).unwrap_or(Err(OpenError::Internal))
}

pub fn doubtful_size(opened: &Opened) -> Option<DoubtfulSize> {
    const SMALL: f64 = 10.0;
    let report = opened.imported.as_ref()?;
    let longest = report.size.into_iter().fold(0.0, f64::max);
    match report.units {
        Units::Millimeters if longest < SMALL => Some(DoubtfulSize::Small(longest)),
        Units::Millimeters => None,
        _ => Some(DoubtfulSize::Guessed(longest)),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DoubtfulSize {
    Small(f64),
    Guessed(f64),
}

pub fn as_written(opened: &Opened) -> Option<Document> {
    let report = opened.imported.as_ref()?;
    let document = opened.editor.document();
    let back: Vec<Command> = document.objects.keys().filter_map(|object| slicer_import::as_it_came(report, object)).collect();
    if back.is_empty() {
        return None;
    }
    opened.editor.dry_run(&Batch::new(Origin::Person, "", back)).ok().map(|draft| draft.document)
}

pub(crate) fn printer_for(machine: Option<&MachineId>) -> Option<(&'static Target, Vec<Machine>)> {
    let catalog = crate::profiles::printer_catalog().ok()?;
    let target = machine.and_then(|machine| catalog.target(machine)).or(catalog.targets.first())?;
    Some((target, catalog.machines()))
}

fn has_no_printer(document: &Document) -> bool {
    let model = |plate: &Plate| effective(&document.profiles, &plate.settings.printer, "printer_model").is_some();
    !document.plates.iter().any(model)
}

fn import(path: PathBuf, stamp: Option<Stamp>, machine: Option<&MachineId>, units: Option<Units>) -> Result<Opened, OpenError> {
    let (target, machines) = printer_for(machine).ok_or_else(|| OpenError::Damaged("no printer profiles are installed".to_owned()))?;
    let found = slicer_import::open(&path, &slicer_import::Options { units, ..slicer_import::Options::new(target, &machines) })?;
    let editor = Editor::new(found.document);
    let saved = SavedState::of(&editor);
    Ok(Opened {
        path,
        editor,
        source: None,
        imported: Some(found.report),
        carried: Carried::default(),
        notices: Vec::new(),
        warnings: Vec::new(),
        has_project: false,
        saved,
        purge_raised: Vec::new(),
        towers: Towers::default(),
        linked: 0,
        file_filaments: Vec::new(),
        stamp,
    })
}

pub(crate) fn empty_project(path: PathBuf, machine: Option<&MachineId>) -> Option<Opened> {
    let (target, machines) = printer_for(machine)?;
    let editor = Editor::new(slicer_import::empty(&slicer_import::Options::new(target, &machines)).ok()?);
    let saved = SavedState::of(&editor);
    Some(Opened {
        path,
        editor,
        source: None,
        imported: None,
        carried: Carried::default(),
        notices: Vec::new(),
        warnings: Vec::new(),
        has_project: true,
        saved,
        purge_raised: Vec::new(),
        towers: Towers::default(),
        linked: 0,
        file_filaments: Vec::new(),
        stamp: None,
    })
}

fn read(path: &Path, machine: Option<&MachineId>) -> Result<Opened, OpenError> {
    let path = slicer_guard::real_path(path).map_err(|_| OpenError::Unreadable)?;
    let stamp = Stamp::of(&path);
    if slicer_import::Kind::of(&path).is_some() {
        return import(path, stamp, machine, None);
    }
    let loaded = slicer_threemf::load(Package::read(&path)?)?;
    let has_project = loaded.project.as_ref().is_some_and(|project| !project.is_empty());
    let (document, carried, notices) = match loaded.project {
        Some(project) => {
            let reconciled = slicer_project::reconcile(loaded.document, &project, &loaded.evidence);
            (reconciled.document, reconciled.carried, reconciled.notices)
        }
        None => {
            let mut document = slicer_project::adopt(loaded.document);
            if has_no_printer(&document)
                && let Some((target, machines)) = printer_for(machine)
                && let Ok(normal) = slicer_import::normal(document.clone(), target, &machines)
            {
                document = normal;
            }
            slicer_model::group_different_pieces(&mut document);
            (document, Carried::default(), Vec::new())
        }
    };
    let mut editor = Editor::new(crate::profiles::complete(document));
    let mut source = loaded.source;
    source.accept(editor.document());
    let saved = SavedState::of(&editor);
    let linked = if has_project { 0 } else { crate::copies::link_equal(&mut editor, &source) };
    let purge_raised = if has_project { Vec::new() } else { raise_purge(&mut editor) };
    editor.set_known_settings(crate::knowledge::Knowledge::standard().keys());
    let towers = crate::tower::settle(&mut editor, &crate::my_machines());
    Ok(Opened { path, editor, source: Some(source), imported: None, carried, notices, warnings: loaded.warnings, has_project, saved, purge_raised, towers, linked, file_filaments: loaded.evidence.filaments, stamp })
}

fn raise_purge(editor: &mut Editor) -> Vec<PlateId> {
    let document = editor.document();
    let low = document.plates.iter().filter_map(|plate| Some((plate.id.clone(), slicer_profiles::raise_low_purge(document, plate)?)));
    let (plates, commands): (Vec<PlateId>, Vec<Command>) = low.unzip();
    if plates.is_empty() || editor.run(Batch::new(Origin::Person, say!("step.raise_purge"), commands)).is_err() {
        return Vec::new();
    }
    plates
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SavedState(Position);

impl SavedState {
    pub fn of(editor: &Editor) -> Self {
        Self(editor.position())
    }
}

#[derive(Debug)]
pub enum SaveFailure {
    File(SaveError),
    ChangedMeanwhile,
    OpenInOtherTab,
    AlreadySaving,
    NameNeeded,
    NoSuchFolder,
    Closed,
    Internal,
}

pub(crate) struct SaveJob {
    pub tab: String,
    pub target: PathBuf,
    pub expected: Option<Stamp>,
    pub document: Document,
    pub state: SavedState,
    pub revision: Revision,
    pub source: Option<Arc<Source>>,
    pub carried: Arc<Carried>,
    pub busy: Arc<()>,
}

pub(crate) struct SaveDone {
    pub tab: String,
    pub target: PathBuf,
    pub state: SavedState,
    pub revision: Revision,
    pub result: Result<Option<Stamp>, SaveFailure>,
    pub busy: Arc<()>,
}

impl SaveJob {
    fn write(&self) -> Result<Option<Stamp>, SaveFailure> {
        if Stamp::of(&self.target) != self.expected {
            return Err(SaveFailure::ChangedMeanwhile);
        }
        let project = |compatibility: &_| slicer_project::write(&self.document, compatibility, &self.carried);
        let is_changed = Cell::new(false);
        let may_replace = || {
            is_changed.set(Stamp::of(&self.target) != self.expected);
            if is_changed.get() { Err(std::io::ErrorKind::AlreadyExists.into()) } else { Ok(()) }
        };
        slicer_threemf::save_when(&self.document, self.source.as_deref(), &project, &self.target, &may_replace)
            .map_err(|error| if is_changed.get() { SaveFailure::ChangedMeanwhile } else { SaveFailure::File(error) })?;
        Ok(Stamp::of(&self.target))
    }

    pub fn run(self) -> SaveDone {
        let result = catch_unwind(AssertUnwindSafe(|| self.write())).unwrap_or(Err(SaveFailure::Internal));
        let Self { tab, target, state, revision, busy, .. } = self;
        SaveDone { tab, target, state, revision, result, busy }
    }
}

pub fn free_name(path: &Path) -> PathBuf {
    if !crate::folders::is_project(path) {
        let plain = path.with_extension("3mf");
        return if slicer_guard::may_exist(&plain) { free_name(&plain) } else { plain };
    }
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let base = say!("file.copy_name", name = stem);
    let first = path.with_file_name(format!("{base}.3mf"));
    let others = (2..).map(|number: u64| path.with_file_name(format!("{base} {number}.3mf")));
    std::iter::once(first).chain(others).find(|candidate| !slicer_guard::may_exist(candidate)).unwrap_or_else(|| path.to_path_buf())
}
