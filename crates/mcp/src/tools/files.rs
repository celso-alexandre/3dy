use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::{Value, json};
use slicer_editor::{Item, Origin};
use slicer_import::Photo;
use slicer_model::{Document, MachineId, Placement, Plate, PlateId};
use slicer_project::{Importance, Notice};
use slicer_threemf::{SaveError, Warning};

use super::compile::Compiler;
use super::settings::machine_named;
use super::{inspect, is_on, number, text, whole};
use crate::aliases::Aliases;
use crate::answer::{Answer, fields};
use crate::folders::{Folders, is_openable, is_picture, is_project, shown};
use crate::happening::Happening;
use crate::knowledge::Knowledge;
use crate::making::{USUAL_SIZE, begin_project};
use crate::nicknames::Nicknames;
use crate::outside::{Control, Question};
use crate::project::{DoubtfulSize, OpenError, Opened, SaveFailure, Stamp, free_name, open_project_for};
use crate::text::{fail, say};
use crate::workspace::{Finish, Snapshot, Step, Tab, WindowEvent, Workspace};

const MOST_NOTICES: usize = 12;
const FIND_LIMIT: usize = 10;

fn open_refused(error: &OpenError, path: &Path) -> Answer {
    let file = shown(path);
    match error {
        OpenError::NotAProject => fail!("wrong_file_kind"),
        OpenError::NotAllowed => fail!("outside_folder"),
        OpenError::Empty => fail!("empty_file"),
        OpenError::Cancelled => fail!("cancelled"),
        OpenError::Internal => fail!("internal_error"),
        OpenError::Unreadable => fail!("cannot_open", file = file).with("reason", "the file cannot be read"),
        OpenError::TooLarge(reason) => fail!("cannot_open", file = file).with("reason", format!("too large for 3dy, not damaged: {}", inspect::short(reason))),
        OpenError::Damaged(reason) => fail!("cannot_open", file = file).with("reason", inspect::short(reason)),
    }
}

pub fn save_refused(error: &SaveFailure, target: Option<&Path>) -> Answer {
    let file = target.map(shown).unwrap_or_default();
    match error {
        SaveFailure::File(SaveError::TooManyFilaments { needed, limit }) => {
            fail!("too_many_file_colors", needed = needed, limit = limit)
        }
        SaveFailure::File(error) => {
            fail!("cannot_save", file = file).with("reason", inspect::short(&error.to_string()))
        }
        SaveFailure::ChangedMeanwhile => fail!("changed_meanwhile", file = file),
        SaveFailure::OpenInOtherTab => fail!("open_in_other_tab", file = file),
        SaveFailure::AlreadySaving => fail!("already_saving"),
        SaveFailure::NameNeeded => fail!("name_needed"),
        SaveFailure::NoSuchFolder => fail!("not_found.folder"),
        SaveFailure::Closed => fail!("not_found.tab"),
        SaveFailure::Internal => fail!("internal_error"),
    }
}

pub struct Loaded {
    pub document: Document,
    pub as_written: Option<Document>,
    pub picture: Option<Vec<u8>>,
    pub has_attachments: bool,
    pub size_note: Option<&'static str>,
    pub stamp: Option<Stamp>,
}

pub fn load_picture(path: &Path) -> Result<Loaded, Answer> {
    const LARGEST: u64 = 256 << 20;
    let stamp = Stamp::of(path);
    let is_small = slicer_guard::details(path).is_ok_and(|details| details.size <= LARGEST);
    let picture = slicer_package::door::read(path).ok().filter(|_| is_small).ok_or_else(|| fail!("not_found.file"))?;
    let document = Document { id: slicer_model::DocumentId(String::new()), objects: Default::default(), profiles: Default::default(), plates: Vec::new(), unplaced: Vec::new(), detached: Vec::new(), shelf: Vec::new(), units: Default::default() };
    Ok(Loaded { document, as_written: None, picture: Some(picture), has_attachments: false, size_note: None, stamp })
}

pub fn load(path: &Path, machine: Option<&MachineId>, control: &Control) -> Result<Loaded, Answer> {
    control.report(say!("stage.opening", file = shown(path)), None);
    let opened = crate::project::open_to_add(path, machine).map_err(|error| open_refused(&error, path))?;
    let size_note = crate::project::doubtful_size(&opened).map(|size| match size {
        DoubtfulSize::Small(_) => "the added model is under 10 mm; its file has no unit, so it may have been drawn in inches: tell the person its size",
        DoubtfulSize::Guessed(_) => "the file has no unit and its numbers were not millimeters, so the size is a guess: tell the person the size and ask",
    });
    if control.is_cancelled() {
        return Err(fail!("cancelled"));
    }
    let as_written = crate::project::as_written(&opened);
    let (document, stamp) = (opened.editor.document().clone(), opened.stamp);
    let has_attachments = opened.source.is_some_and(|source| document.objects.values().any(|object| !source.attachments(object).is_empty()));
    Ok(Loaded { document, as_written, picture: None, has_attachments, size_note, stamp })
}

pub fn find(workspace: &mut Workspace, arguments: &Value) -> Step {
    let query = text(arguments, "query").unwrap_or_default().to_owned();
    let limit = whole(arguments, "limit").map_or(FIND_LIMIT, |limit| limit as usize);
    let folders = workspace.folders.clone();
    let open: Vec<(PathBuf, String)> =
        workspace.tabs.iter().filter_map(|tab| Some((tab.path.clone()?, tab.id.clone()))).collect();
    Step::Work {
        blocks: false,
        run: Box::new(move |_| {
            let found = folders.search(&query);
            let now = SystemTime::now();
            let describe = |file: &crate::folders::FoundFile| {
                let age = now.duration_since(file.changed).unwrap_or_default().as_secs() / 86_400;
                let tab = open.iter().find(|(path, _)| *path == file.path).map(|(_, tab)| tab);
                fields([
                    ("path", json!(file.path.to_string_lossy())),
                    ("days_old", json!(age)),
                    ("megabytes", json!(super::round(file.bytes as f64 / 1e6))),
                    ("open_as", json!(tab)),
                ])
            };
            let files: Vec<Value> = found.iter().take(limit).map(describe).collect();
            let usual: Vec<Value> = folders
                .nicknamed(&query)
                .iter()
                .take(limit)
                .map(|known| json!({"person_calls_it": known.name, "path": known.path.to_string_lossy()}))
                .collect();
            Step::finish(Answer::new(json!({"found": found.len()})).with("by_nickname", usual).with("files", files))
        }),
    }
}

fn notice(found: &Notice, aliases: &mut Aliases) -> Option<Value> {
    if found.importance() == Importance::Detail {
        return None;
    }
    let value = serde_json::to_value(found).ok()?;
    let (kind, details) = match value {
        Value::String(kind) => (kind, Value::Null),
        Value::Object(fields) => fields.into_iter().next()?,
        _ => return None,
    };
    let mut described = vec![("notice", json!(kind))];
    let item = |field: &str, make: fn(String) -> Item| details.get(field)?.as_str().map(|id| make(id.to_owned()));
    let known = [
        ("plate", item("plate", |id| Item::Plate(slicer_model::PlateId(id)))),
        ("piece", item("object", |id| Item::Object(slicer_model::ObjectId(id)))),
        ("unit", item("unit", |id| Item::Unit(slicer_model::UnitId(id)))),
    ];
    for (name, item) in known {
        described.extend(item.map(|item| (name, json!(aliases.name(&item)))));
    }
    for name in ["setting", "saved", "found", "written", "label", "name", "slot"] {
        if let Some(value) = details.get(name).filter(|value| !value.is_null()) {
            let text = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
            described.push((name, if value.is_number() { value.clone() } else { json!(inspect::short(&text)) }));
        }
    }
    Some(fields(described))
}

pub fn notices(found: &[Notice], warnings: &[Warning], aliases: &mut Aliases) -> Vec<Value> {
    let notices = found.iter().filter_map(|found| notice(found, aliases));
    let warnings =
        warnings.iter().map(|warning| json!({"notice": "file", "text": inspect::short(&warning.to_string())}));
    notices.chain(warnings).take(MOST_NOTICES).collect()
}

fn imported(report: &slicer_import::Report) -> Value {
    use slicer_import::Units;
    let repairs = report.repairs;
    let some = |count: usize| if count > 0 { json!(count) } else { Value::Null };
    let units = match report.units {
        Units::Millimeters => "mm",
        Units::Inches => "inches; a guess, ask for the real size",
        Units::Meters => "meters",
        Units::Micrometers => "micrometers",
        Units::NoUnit { .. } => "none; scaled to 60 mm, ask for the real size",
    };
    let notes: Vec<String> = report.notes.iter().take(5).map(|note| format!("{note:?}")).collect();
    fields([
        ("units_guessed", json!(units)),
        ("size_mm", json!(report.size.map(|side| (side * 10.0).round() / 10.0))),
        ("turned_to_its_best_side", if report.was_turned { json!(true) } else { Value::Null }),
        ("larger_than_the_bed", if report.fits_the_bed { Value::Null } else { json!(true) }),
        ("colors_in_file", some(report.colors_found)),
        ("holes_closed", some(repairs.closed_holes)),
        ("holes_still_open", some(repairs.open_holes)),
        ("faces_turned_outward", some(repairs.turned_triangles)),
        ("notes", if notes.is_empty() { Value::Null } else { json!(notes) }),
    ])
}

#[derive(Clone)]
struct Opening {
    machine: Option<MachineId>,
    by_person: bool,
}

impl Opening {
    fn load(self, workspace: &mut Workspace, path: PathBuf) -> Step {
        if self.by_person
            && let Some(folder) = path.parent()
        {
            workspace.folders.allow_real(folder.to_path_buf());
        }
        if let Some(answer) = self.show_open(workspace, &path) {
            return Step::Answer(answer);
        }
        let busy = workspace.begin_open(&path);
        let machine = self.machine.clone().or_else(|| {
            let shown = workspace.tabs.iter().find(|tab| workspace.active.as_ref() == Some(&tab.id))?;
            shown.editor.document().plates.first()?.machine.clone()
        });
        let pictures = workspace.outside.pictures.clone();
        Step::Work {
            blocks: true,
            run: Box::new(move |control| {
                control.report(say!("stage.opening", file = shown(&path)), None);
                let opened = open_project_for(&path, machine.as_ref());
                if let Ok(opened) = &opened
                    && pictures.is_available()
                {
                    let document = opened.editor.document().clone();
                    std::thread::spawn(move || pictures.prepare(&document));
                }
                let opened = if control.is_cancelled() { Err(OpenError::Cancelled) } else { opened };
                Box::new(move |workspace: &mut Workspace| {
                    drop(busy);
                    Step::Answer(match opened {
                        Ok(opened) => self.add(workspace, &path, opened),
                        Err(error) => self.failed(workspace, path, error),
                    })
                }) as Finish
            }),
        }
    }

    fn failed(&self, workspace: &mut Workspace, path: PathBuf, error: OpenError) -> Answer {
        let answer = open_refused(&error, &path);
        if self.by_person {
            workspace.tell(WindowEvent::OpenFailed { path, error });
        }
        answer
    }

    fn show_open(&self, workspace: &mut Workspace, path: &Path) -> Option<Answer> {
        let position = workspace.tabs.iter().position(|tab| tab.path.as_deref() == Some(path))?;
        let id = workspace.tabs[position].id.clone();
        workspace.show(&id);
        let event =
            WindowEvent::Opened { tab: id, path: path.to_path_buf(), was_open: true, by_person: self.by_person };
        workspace.tell(event);
        let (refused, printers) = set_machine(workspace, position, self.machine.as_ref());
        let summary = inspect::summary(workspace, position);
        Some(Answer::new(summary).with("was_open", true).with("machine_refused", refused).with("printer_changes", printers))
    }

    fn add(&self, workspace: &mut Workspace, path: &Path, opened: Opened) -> Answer {
        if let Some(answer) = self.show_open(workspace, path) {
            return answer;
        }
        let imported = opened.imported.as_ref().map_or(Value::Null, imported);
        let position = workspace.add_opened(opened);
        let tab = workspace.tabs[position].id.clone();
        let event = WindowEvent::Opened { tab, path: path.to_path_buf(), was_open: false, by_person: self.by_person };
        workspace.tell(event);
        let (refused, printers) = set_machine(workspace, position, self.machine.as_ref());
        let tab = &mut workspace.tabs[position];
        let raised: Vec<String> = tab.purge_raised.iter().map(|plate| tab.aliases.plate(plate)).collect();
        let mut named = |plates: &[slicer_model::PlateId]| plates.iter().map(|plate| tab.aliases.plate(plate)).collect::<Vec<String>>();
        let shown = |names: Vec<String>| if names.is_empty() { Value::Null } else { json!(names) };
        let (moved, without_place) = (shown(named(&tab.towers.moved)), shown(named(&tab.towers.without_place)));
        let answer = Answer::new(inspect::summary(workspace, position));
        let raised = if raised.is_empty() { Value::Null } else { json!(raised) };
        answer.with("machine_refused", refused).with("printer_changes", printers).with("purge_raised_on", raised).with("purge_tower_moved_on", moved).with("purge_tower_has_no_place_on", without_place).with("imported", imported)
    }
}

pub fn open(workspace: &mut Workspace, arguments: &Value) -> Step {
    let machine = text(arguments, "machine").map(|name| machine_named(&workspace.machines, name));
    if let Some(machine) = &machine
        && workspace.machines.iter().all(|known| known.id != *machine)
    {
        let known: Vec<&String> = workspace.machines.iter().map(|machine| &machine.id.0).collect();
        return Step::Answer(
            fail!("unknown_machine", machine = machine.0).with("fix", json!({"machines_that_fit": known})),
        );
    }
    let name = text(arguments, "path").unwrap_or_default().to_owned();
    if is_picture(&name) {
        let size = number(arguments, "size_mm").unwrap_or(USUAL_SIZE);
        return match workspace.folders.picture(&name) {
            Ok(path) => begin_project(workspace, path, None, machine, size, Origin::Claude),
            Err(answer) => Step::Answer(answer),
        };
    }
    let folders = workspace.folders.clone();
    let opening = Opening { machine, by_person: false };
    Step::Work {
        blocks: true,
        run: Box::new(move |_| {
            if opening.machine.is_some() {
                let _ = crate::profiles::printer_catalog();
            }
            match folders.reading(&name) {
                Ok(path) => Box::new(move |workspace: &mut Workspace| opening.load(workspace, path)) as Finish,
                Err(answer) => Step::finish(answer),
            }
        }),
    }
}

pub fn open_by_person(path: PathBuf) -> Step {
    let opening = Opening { machine: None, by_person: true };
    Step::Work {
        blocks: true,
        run: Box::new(move |_| {
            let found = match slicer_guard::real_path(&path) {
                Ok(real) if slicer_guard::is_file(&real) && is_openable(&real) => Ok(real),
                Ok(_) => Err(OpenError::NotAProject),
                Err(_) => Err(OpenError::Unreadable),
            };
            Box::new(move |workspace: &mut Workspace| match found {
                Ok(real) => opening.load(workspace, real),
                Err(error) => Step::Answer(opening.failed(workspace, path, error)),
            }) as Finish
        }),
    }
}

pub fn open_picture_by_person(workspace: &mut Workspace, path: PathBuf) -> Step {
    let path = slicer_guard::real_path(&path).unwrap_or(path);
    if let Some(folder) = path.parent() {
        workspace.folders.allow_real(folder.to_path_buf());
    }
    begin_project(workspace, path, None, None, USUAL_SIZE, Origin::Person)
}

pub fn paste_by_person(workspace: &mut Workspace, photo: Photo, folder: &Path) -> Step {
    workspace.folders.allow(folder);
    let path = folder.join(format!("{}.png", say!("making.pasted")));
    begin_project(workspace, path, Some(photo), None, USUAL_SIZE, Origin::Person)
}

fn set_machine(workspace: &mut Workspace, position: usize, machine: Option<&MachineId>) -> (Value, Vec<Value>) {
    let Some(machine) = machine else { return (Value::Null, Vec::new()) };
    let Workspace { tabs, machines, measures, .. } = workspace;
    let tab = &mut tabs[position];
    let base = tab.editor.revision();
    let plates: Vec<PlateId> = tab.editor.document().plates.iter().map(|plate| plate.id.clone()).collect();
    let mut compiler = Compiler::new(tab, machines, measures, machine.0.clone(), base);
    if let Err(refused) = plates.iter().try_for_each(|plate| compiler.printer(plate, machine)) {
        return (refused.data, Vec::new());
    }
    let (batch, printers) = (compiler.batch(), compiler.printers);
    let batch = crate::full::refilled(&tab.editor, machines, slicer_layout::Outlines, batch);
    let commands = batch.commands.clone();
    match tab.editor.run(batch) {
        Ok(outcome) => {
            workspace.tell_change(position, &machine.0, &outcome, &commands);
            (Value::Null, printers)
        }
        Err(error) => (crate::messages::edit_error(&error, None, &mut tab.aliases).data, Vec::new()),
    }
}

enum SaveTo {
    Standard,
    Named(String),
    Exact(PathBuf),
}

struct Saving {
    tab: String,
    to: SaveTo,
    may_replace: bool,
    by_person: bool,
    path: Option<PathBuf>,
    is_own: bool,
    stamp: Option<Stamp>,
    folders: Folders,
}

struct Refused {
    failure: Option<SaveFailure>,
    answer: Answer,
}

impl From<SaveFailure> for Box<Refused> {
    fn from(failure: SaveFailure) -> Self {
        let answer = save_refused(&failure, None);
        Box::new(Refused { failure: Some(failure), answer })
    }
}

impl From<Answer> for Box<Refused> {
    fn from(answer: Answer) -> Self {
        Box::new(Refused { failure: None, answer })
    }
}

fn exact(path: &Path) -> Option<PathBuf> {
    let mut name = path.file_name()?.to_os_string();
    if !is_project(path) {
        name.push(".3mf");
    }
    let folder = path.parent().filter(|folder| !folder.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let target = slicer_guard::real_path(&folder).ok()?.join(name);
    Some(slicer_guard::real_path(&target).unwrap_or(target))
}

impl Saving {
    fn target(&self) -> Result<PathBuf, Box<Refused>> {
        match (&self.to, &self.path) {
            (SaveTo::Named(name), path) => Ok(self.folders.writing(name, path.as_deref())?),
            (SaveTo::Exact(path), _) => exact(path).ok_or_else(|| SaveFailure::NoSuchFolder.into()),
            (SaveTo::Standard, None) => Err(SaveFailure::NameNeeded.into()),
            (SaveTo::Standard, Some(path)) if self.is_own && self.stamp == Stamp::of(path) => Ok(path.clone()),
            (SaveTo::Standard, Some(path)) if self.may_replace && is_project(path) => Ok(path.clone()),
            (SaveTo::Standard, Some(path)) if self.by_person => Ok(free_name(path)),
            (SaveTo::Standard, Some(path)) => Ok(self.folders.writing(&free_name(path).to_string_lossy(), None)?),
        }
    }

    fn question(&self, target: &Path, now: Option<Stamp>) -> Option<Question> {
        let is_same_file = self.is_own && self.path.as_deref() == Some(target);
        now?;
        match (is_same_file, now == self.stamp) {
            (true, true) => None,
            (true, false) => Some(Question::ChangedOutside(target.to_path_buf())),
            (false, _) => Some(Question::ReplaceFile(target.to_path_buf())),
        }
    }
}

pub fn needs_yes(answer: Answer) -> Answer {
    answer.with("fix", json!({"ask_in_the_chat_then_repeat_with": {"person_said_yes": true}}))
}

fn save_step(
    workspace: &mut Workspace,
    position: usize,
    to: SaveTo,
    (may_replace, has_yes): (bool, bool),
    by_person: bool,
) -> Step {
    let tab = &workspace.tabs[position];
    let saving = Saving {
        tab: tab.id.clone(),
        to,
        may_replace,
        by_person,
        path: tab.path.clone(),
        is_own: tab.is_own_file,
        stamp: tab.known_stamp(),
        folders: workspace.folders.clone(),
    };
    let snapshot = Snapshot::of(tab);
    Step::Work {
        blocks: by_person || !may_replace,
        run: Box::new(move |control| {
            let target = match saving.target() {
                Ok(target) => target,
                Err(refused) => {
                    return Box::new(move |workspace: &mut Workspace| {
                        if by_person {
                            let error = refused.failure.unwrap_or(SaveFailure::NoSuchFolder);
                            workspace.tell(WindowEvent::SaveFailed { tab: saving.tab, path: None, error });
                        }
                        Step::Answer(refused.answer)
                    });
                }
            };
            let now = Stamp::of(&target);
            if let Some(question) = saving.question(&target, now) {
                let free = free_name(&target);
                let instead = json!({"save_as": shown(&free)});
                if saving.by_person && !saving.may_replace {
                    return Box::new(move |workspace: &mut Workspace| {
                        workspace.tell(WindowEvent::SaveNeedsAnswer { tab: saving.tab, question, free_name: free });
                        Step::Answer(needs_yes(fail!("needs_yes.replace", file = shown(&target))))
                    });
                }
                if !saving.may_replace {
                    return Step::finish(fail!("file_exists", file = shown(&target)).with("fix", instead));
                }
                if !saving.by_person && !has_yes {
                    return Step::finish(needs_yes(fail!("needs_yes.replace", file = shown(&target))).with("or", instead));
                }
            }
            if control.is_cancelled() {
                return Step::finish(fail!("cancelled"));
            }
            Box::new(move |workspace: &mut Workspace| write_step(workspace, &saving, target, now, snapshot))
        }),
    }
}

fn write_step(
    workspace: &mut Workspace,
    saving: &Saving,
    target: PathBuf,
    now: Option<Stamp>,
    snapshot: Snapshot,
) -> Step {
    if saving.by_person
        && let Some(folder) = target.parent()
    {
        workspace.folders.allow_real(folder.to_path_buf());
    }
    let job = match workspace.begin_save(&saving.tab, target.clone(), now, snapshot) {
        Ok(job) => job,
        Err(error) => {
            let answer = save_refused(&error, Some(&target));
            if saving.by_person {
                workspace.tell(WindowEvent::SaveFailed { tab: saving.tab.clone(), path: Some(target), error });
            }
            return Step::Answer(answer);
        }
    };
    Step::Work {
        blocks: true,
        run: Box::new(move |control| {
            control.report(say!("stage.saving", file = shown(&target)), None);
            let done = job.run();
            Box::new(move |workspace: &mut Workspace| workspace.finish_save(done).into()) as Finish
        }),
    }
}

pub fn save(workspace: &mut Workspace, arguments: &Value) -> Step {
    let position = match workspace.find_tab(arguments) {
        Ok(position) => position,
        Err(answer) => return Step::Answer(answer),
    };
    if let Some(name) = text(arguments, "nickname") {
        return save_with_nickname(workspace, position, arguments, name.to_owned());
    }
    save_plainly(workspace, position, arguments)
}

fn save_with_nickname(workspace: &mut Workspace, position: usize, arguments: &Value, name: String) -> Step {
    let tab = &workspace.tabs[position];
    let known = tab.path.clone().filter(|_| !tab.is_unsaved() && text(arguments, "path").is_none());
    let step = match &known {
        Some(path) => Step::Answer(Answer::new(json!({"saved": path.to_string_lossy()}))),
        None => save_plainly(workspace, position, arguments),
    };
    keep_name(step, workspace.folders.nicknames.clone(), name)
}

fn keep_name(step: Step, nicknames: Nicknames, name: String) -> Step {
    match step {
        Step::Answer(answer) => {
            let Some(path) = answer.data.get("saved").and_then(Value::as_str).map(PathBuf::from).filter(|_| !answer.failed) else {
                return Step::Answer(answer);
            };
            Step::Work {
                blocks: false,
                run: Box::new(move |_| {
                    Step::finish(match nicknames.remember(&name, &path) {
                        Ok(()) => answer.with("nickname", name),
                        Err(_) => answer.with("nickname_problem", fail!("cannot_keep_name", name = inspect::short(&name)).data),
                    })
                }),
            }
        }
        Step::Work { blocks, run } => Step::Work {
            blocks,
            run: Box::new(move |control| {
                let finish = run(control);
                Box::new(move |workspace: &mut Workspace| keep_name(finish(workspace), nicknames, name)) as Finish
            }),
        },
        busy => busy,
    }
}

fn save_plainly(workspace: &mut Workspace, position: usize, arguments: &Value) -> Step {
    let to = text(arguments, "path").map_or(SaveTo::Standard, |path| SaveTo::Named(path.to_owned()));
    let may_replace = (is_on(arguments, "replace"), is_on(arguments, "person_said_yes"));
    save_step(workspace, position, to, may_replace, false)
}

pub fn save_by_person(workspace: &mut Workspace, tab: &str, path: Option<PathBuf>, may_replace: bool) -> Step {
    let Some(position) = workspace.tabs.iter().position(|open| open.id == tab) else {
        workspace.tell(WindowEvent::SaveFailed { tab: tab.to_owned(), path, error: SaveFailure::Closed });
        return Step::Answer(fail!("not_found.tab"));
    };
    save_step(workspace, position, path.map_or(SaveTo::Standard, SaveTo::Exact), (may_replace, false), true)
}

fn place(tab: &Tab, arguments: &Value) -> Result<Happening, Answer> {
    let document = tab.editor.document();
    let missing = |name: &str| fail!("not_found.item", item = inspect::short(name));
    let mut place = Happening::default();
    if let Some(name) = text(arguments, "plate") {
        let Some(Item::Plate(plate)) = tab.aliases.item(name) else { return Err(missing(name)) };
        place.plate = Some(plate.clone());
    }
    if let Some(name) = text(arguments, "piece") {
        let is_wanted = |placement: &Placement| match tab.aliases.item(name) {
            Some(Item::Piece(piece)) => placement.id == *piece,
            Some(Item::Object(object) | Item::Part(object, _)) => placement.object == *object,
            _ => false,
        };
        let on_plate = |plate: &&Plate| place.plate.as_ref().is_none_or(|wanted| *wanted == plate.id) && plate.placements.iter().any(is_wanted);
        let plate = document.plates.iter().find(on_plate).ok_or_else(|| missing(name))?;
        place.pieces = plate.placements.iter().filter(|placement| is_wanted(placement)).map(|placement| placement.id.clone()).collect();
        if let Some(Item::Part(object, part)) = tab.aliases.item(name) {
            place.parts = vec![(object.clone(), part.clone())];
        }
        place.plate = Some(plate.id.clone());
    }
    if let Some(key) = text(arguments, "setting") {
        if !Knowledge::standard().keys().contains(key) {
            return Err(fail!("unknown_setting", key = inspect::short(key)));
        }
        place.settings = vec![key.to_owned()];
    }
    place.layer = arguments.get("layer").and_then(Value::as_u64).and_then(|layer| u32::try_from(layer).ok());
    if place.plate.is_none() && (place.layer.is_some() || !place.settings.is_empty()) {
        place.plate = document.plates.first().filter(|_| document.plates.len() == 1).map(|plate| plate.id.clone());
    }
    Ok(place)
}

pub fn tabs(workspace: &mut Workspace, arguments: &Value) -> Step {
    let kind = text(arguments, "do").unwrap_or("list");
    if kind == "list" {
        return Step::Answer(Answer::new(open_tabs(workspace)));
    }
    if kind == "resume" {
        if workspace.is_taken_over && !is_on(arguments, "person_said_yes") {
            return Step::Answer(needs_yes(crate::control::took_over()));
        }
        workspace.give_back();
        return Step::Answer(Answer::new(open_tabs(workspace)));
    }
    if kind == "show" && !workspace.has_window {
        return Step::Window;
    }
    let position = match workspace.find_tab(arguments) {
        Ok(position) => position,
        Err(answer) => return Step::Answer(answer),
    };
    let tab = &workspace.tabs[position];
    let id = tab.id.clone();
    if kind == "show" {
        let mut place = match place(tab, arguments) {
            Ok(place) => place,
            Err(answer) => return Step::Answer(answer),
        };
        if let Some(name) = text(arguments, "check") {
            let Some(open) = workspace.checks(&id).into_iter().find(|open| open.id == name) else { return Step::Answer(fail!("not_found.item", item = inspect::short(name))) };
            place = Happening { plate: Some(open.plate), pieces: vec![open.piece], spot: Some(open.spot), ..place };
        }
        workspace.show(&id);
        workspace.tell(WindowEvent::Shown { tab: id, plate: place.plate.clone() });
        if place != Happening::default() {
            workspace.tell_place(position, place);
        }
        return Step::Answer(Answer::new(open_tabs(workspace)));
    }
    if tab.is_saving() {
        return Step::Busy(fail!("already_saving"));
    }
    if kind == "reload" {
        if tab.newer.is_none() {
            return Step::Answer(fail!("nothing_newer"));
        }
        if tab.is_unsaved() && !is_on(arguments, "person_said_yes") {
            return Step::Answer(needs_yes(fail!("needs_yes.reload", file = tab.file_name().unwrap_or_default())));
        }
        workspace.take_newer(&id, slicer_editor::Origin::Claude);
        return Step::Answer(Answer::new(open_tabs(workspace)));
    }
    if tab.is_unsaved() && !is_on(arguments, "person_said_yes") {
        let file = tab.file_name().unwrap_or_default();
        return Step::Answer(needs_yes(fail!("needs_yes.close", file = file)).with("or", "save_document first"));
    }
    workspace.close(&id);
    workspace.tell(WindowEvent::Closed { tab: id.clone() });
    Step::Answer(Answer::new(json!({"closed": id})).with("tabs", open_tabs(workspace)["tabs"].clone()))
}

fn open_tabs(workspace: &Workspace) -> Value {
    let describe = |tab: &crate::workspace::Tab| {
        let newer = tab.behind.models.iter().filter(|model| model.is_newer);
        let newer: Vec<Value> = newer.map(|model| json!({"piece": tab.aliases.known(&Item::Object(model.object.clone())), "path": model.path.to_string_lossy(), "next": "edit replace"})).collect();
        fields([
            ("doc", json!(tab.id)),
            ("file", json!(tab.file_name())),
            ("unsaved", if tab.is_unsaved() { json!(true) } else { Value::Null }),
            ("changed_on_disk", if tab.newer.is_some() { json!("another program saved a new version and this tab has unsaved changes. Ask the person: tabs reload takes the new one, undo brings this one back") } else { Value::Null }),
            ("models_changed_on_disk", if newer.is_empty() { Value::Null } else { json!(newer) }),
            ("active", if !workspace.has_window && workspace.active.as_ref() == Some(&tab.id) { json!(true) } else { Value::Null }),
            ("person_sees_it", Some(workspace.person_sees(&tab.id)).filter(|sees| *sees != false).unwrap_or(Value::Null)),
        ])
    };
    json!({"tabs": workspace.tabs.iter().map(describe).collect::<Vec<_>>()})
}
