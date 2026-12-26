use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Value, json};
use slicer_editor::{
    Command, EditError, Editor, ErrorKind, Item, ObjectTarget, Origin, Outcome, PurgeChange, Revision,
};
use slicer_model::{Document, Plate, PlateId};

use super::compile::{Compiler, object_target, piece_target, plate_target};
use super::cut::{MadeBefore, Making};
use super::space::{Trouble, describe, troubles};
use super::strength::{self, Wanted};
use super::{inspect, is_on, number, text, texts};
use crate::answer::{Answer, fields};
use crate::folders::is_picture;
use crate::folders::Folders;
use crate::messages::{author, edit_error, problem};
use crate::prices::{Cents, PriceFor, PriceJob, amount};
use crate::text::fail;
use crate::workspace::{Draft, Finish, Step, Tab, Workspace};

const MOST_PLATES_SHOWN: usize = 6;
const MOST_PROBLEMS_SHOWN: usize = 12;
const LONGEST_NAME: usize = 200;

type Files = HashMap<PathBuf, Arc<super::files::Loaded>>;

#[derive(Clone, Default)]
struct Imported {
    files: Files,
    made: MadeBefore,
}

pub struct Ready {
    pub commands: Vec<Command>,
    pub base: Revision,
    pub label: String,
    pub prices: Vec<(PriceFor, Option<Cents>)>,
    pub names: Vec<String>,
    pub notes: BTreeSet<&'static str>,
    pub printers: Vec<Value>,
    pub replaced: Vec<Value>,
    pub models: Vec<crate::changed::NewModel>,
    pub is_placed: bool,
}

impl Ready {
    fn batch(&self) -> slicer_editor::Batch {
        slicer_editor::Batch::new(Origin::Claude, self.label.clone(), self.commands.clone()).based_on(self.base)
    }

    fn settled(&self, editor: &slicer_editor::Editor, machines: &[slicer_model::Machine], organizer: &crate::organize::Organizer) -> slicer_editor::Batch {
        let batch = self.batch();
        if self.is_placed {
            return crate::tower::kept_clear(editor, machines, batch);
        }
        organizer.widened(editor, machines, crate::full::refilled(editor, machines, slicer_layout::Outlines, batch))
    }
}

fn file(folders: &Folders, path: &str) -> Result<PathBuf, Answer> {
    if is_picture(path) { folders.picture(path) } else { folders.reading(path) }
}

pub fn edit(workspace: &mut Workspace, arguments: &Value) -> Step {
    if let Some(step) = crate::making::wanted(workspace, arguments) {
        return step;
    }
    let operations = arguments.get("ops").and_then(Value::as_array).into_iter().flatten();
    let imports = operations.filter(|operation| matches!(text(operation, "op"), Some("import" | "replace")));
    let paths = imports.filter_map(|operation| text(operation, "path")).map(|path| file(&workspace.folders, path));
    let paths: Vec<PathBuf> = match paths.collect() {
        Ok(paths) => paths,
        Err(answer) => return Step::Answer(answer),
    };
    let has_machine = |operation: &Value| operation.get("machine").is_some();
    let needs_profiles = !crate::profiles::is_ready()
        && arguments.get("ops").and_then(Value::as_array).is_some_and(|operations| operations.iter().any(has_machine));
    if paths.is_empty() && !needs_profiles {
        return change(workspace, arguments, &Imported::default());
    }
    let arguments = arguments.clone();
    let machine = workspace.find_tab(&arguments).ok().and_then(|position| {
        workspace.tabs[position].editor.document().plates.iter().find_map(|plate| plate.machine.clone())
    });
    Step::Work {
        blocks: true,
        run: Box::new(move |control| {
            if needs_profiles {
                let _ = crate::profiles::printer_catalog();
            }
            let mut imported = Imported::default();
            for path in paths {
                let loaded = if is_picture(&path.to_string_lossy()) { super::files::load_picture(&path) } else { super::files::load(&path, machine.as_ref(), control) };
                match loaded {
                    Ok(loaded) => drop(imported.files.insert(path, Arc::new(loaded))),
                    Err(answer) => return Step::finish(answer),
                }
            }
            Box::new(move |workspace| change(workspace, &arguments, &imported))
        }),
    }
}

pub fn label(arguments: &Value) -> String {
    inspect::short(text(arguments, "label").unwrap_or_default())
}

fn change(workspace: &mut Workspace, arguments: &Value, imported: &Imported) -> Step {
    let position = match workspace.find_tab(arguments) {
        Ok(position) => position,
        Err(answer) => return Step::Answer(answer),
    };
    let base = Revision(arguments.get("base_rev").and_then(Value::as_u64).unwrap_or(0));
    let operations: Vec<Value> = arguments.get("ops").and_then(Value::as_array).cloned().unwrap_or_default();
    if let Some(applied) = operations.iter().find(|operation| text(operation, "op") == Some("apply_draft")) {
        if operations.len() > 1 || is_on(arguments, "dry_run") {
            return Step::Answer(fail!("draft_alone"));
        }
        let (id, tab) = (text(applied, "draft").unwrap_or_default(), &workspace.tabs[position].id);
        let Some(draft) = workspace.drafts.iter().find(|draft| draft.id == id && draft.tab == *tab) else {
            return Step::Answer(fail!("not_found.draft"));
        };
        let (commands, prices) = (draft.commands.clone(), draft.prices.clone());
        let ready = Ready {
            commands,
            base: draft.base,
            label: label(arguments),
            prices,
            names: draft.names.clone(),
            notes: BTreeSet::new(),
            printers: Vec::new(),
            replaced: Vec::new(),
            models: Vec::new(),
            is_placed: true,
        };
        return commit(workspace, position, ready);
    }
    let own_tab = workspace.tabs[position].id.clone();
    let checks = workspace.checks(&own_tab);
    let Workspace { tabs, machines, measures, folders, slices, .. } = &mut *workspace;
    let tab = &tabs[position];
    let known = slices.iter().filter(|((own, plate), sliced)| *own == tab.id && sliced.revision == tab.editor.plate_revision(plate));
    let warnings = known.map(|((_, plate), sliced)| (plate.clone(), sliced.result.warnings.clone())).collect();
    let mut compiler = Compiler::new(&mut tabs[position], machines, measures, label(arguments), base);
    compiler.made.clone_from(&imported.made);
    compiler.warnings = warnings;
    compiler.checks = checks;
    let compiled = compile(&mut compiler, &operations, imported, folders);
    if let Some(making) = compiler.unmade.take() {
        return make_first(compiler.operation, making, arguments, imported);
    }
    if let Some(wanted) = compiler.unmeasured.take() {
        return measure_first(wanted, arguments, imported);
    }
    let ready = match compiled {
        Ok(names) => {
            let Compiler { label, commands, prices, notes, printers, replaced, models, .. } = compiler;
            Ready { base, names, label, commands, prices, notes, printers, replaced, models, is_placed: false }
        }
        Err(answer) => return Step::Answer(answer.with("rev", workspace.tabs[position].editor.revision().0)),
    };
    let step = if is_on(arguments, "dry_run") {
        return Step::Answer(keep(workspace, position, ready));
    } else {
        commit(workspace, position, ready)
    };
    let braced: Vec<String> = operations.iter().filter(|operation| text(operation, "op") == Some("reinforce")).flat_map(|operation| texts(operation, "of")).collect();
    match step {
        Step::Answer(answer) if !braced.is_empty() && !answer.failed => check_strength(workspace, position, answer, &braced),
        step => step,
    }
}

fn make_first(operation: usize, making: Making, arguments: &Value, imported: &Imported) -> Step {
    let (arguments, mut imported) = (arguments.clone(), imported.clone());
    Step::Work {
        blocks: true,
        run: Box::new(move |_| {
            imported.made.insert(operation, Arc::new(making()));
            Box::new(move |workspace: &mut Workspace| change(workspace, &arguments, &imported)) as Finish
        }),
    }
}

fn measure_first(wanted: Wanted, arguments: &Value, imported: &Imported) -> Step {
    let (arguments, imported) = (arguments.clone(), imported.clone());
    Step::Work {
        blocks: true,
        run: Box::new(move |control| {
            let wanted = [wanted];
            let is_done = strength::measured(&wanted, control).is_some();
            if !is_done || !strength::is_known(&wanted[0]) {
                return Step::finish(if is_done { fail!("cannot_measure") } else { fail!("cancelled") });
            }
            Box::new(move |workspace: &mut Workspace| change(workspace, &arguments, &imported)) as Finish
        }),
    }
}

fn check_strength(workspace: &mut Workspace, position: usize, answer: Answer, pieces: &[String]) -> Step {
    let asked = json!({"doc": workspace.tabs[position].id, "of": pieces});
    let Ok((_, ids, wanted)) = strength::wanted(workspace, &asked) else { return Step::Answer(answer) };
    Step::Work {
        blocks: false,
        run: Box::new(move |control| {
            strength::measured(&wanted, control);
            Box::new(move |workspace: &mut Workspace| {
                let position = workspace.find_tab(&asked).unwrap_or_default();
                Step::Answer(answer.with("strength", strength::report(workspace, position, &ids, &wanted)))
            }) as Finish
        }),
    }
}

pub fn finish(
    workspace: &mut Workspace,
    position: usize,
    commands: Vec<Command>,
    base: Revision,
    label: String,
    is_draft: bool,
) -> Step {
    let ready = Ready { commands, base, label, prices: Vec::new(), names: Vec::new(), notes: BTreeSet::new(), printers: Vec::new(), replaced: Vec::new(), models: Vec::new(), is_placed: false };
    finish_ready(workspace, position, ready, is_draft)
}

pub fn finish_ready(workspace: &mut Workspace, position: usize, ready: Ready, is_draft: bool) -> Step {
    if is_draft { Step::Answer(keep(workspace, position, ready)) } else { commit(workspace, position, ready) }
}

fn compile(
    compiler: &mut Compiler,
    operations: &[Value],
    imported: &Imported,
    folders: &Folders,
) -> Result<Vec<String>, Answer> {
    let mut names = Vec::new();
    for (index, operation) in operations.iter().enumerate() {
        compiler.operation = index;
        if let Some(name) = text(operation, "as") {
            if name.is_empty() || name.len() > 60 || compiler.tab.aliases.item(name).is_some() {
                return Err(fail!("name_taken", name = inspect::short(name)).with("op", index));
            }
            names.push(name.to_owned());
        }
        operate(compiler, operation, imported, folders)?;
    }
    fill_purge(compiler)?;
    compiler.state()?;
    Ok(names)
}

fn operate(compiler: &mut Compiler, operation: &Value, imported: &Imported, folders: &Folders) -> Result<(), Answer> {
    let name = || text(operation, "as").map(str::to_owned);
    let own =
        |field: &str| -> String { text(operation, field).unwrap_or_default().chars().take(LONGEST_NAME).collect() };
    match text(operation, "op").unwrap_or_default() {
        "add_plate" => {
            let like = match text(operation, "like") {
                Some(plate) => compiler.plate(plate)?,
                None => compiler.current_plate()?,
            };
            let state = compiler.state()?;
            let model = state.plate(&like).ok_or_else(|| compiler.missing(""))?;
            compiler.push(Command::AddPlate {
                name: name(),
                at: None,
                label: own("label"),
                machine: model.machine.clone(),
                settings: Box::new(model.settings.clone()),
            });
            if let Some(machine) = text(operation, "machine") {
                let machine = super::settings::machine_named(compiler.machines, machine);
                let state = compiler.state()?;
                let added = state.document.plates.last().ok_or_else(|| compiler.missing(""))?;
                compiler.printer(&added.id, &machine)?;
            }
        }
        "duplicate_plate" => {
            let plate = plate_target(&compiler.plate(&own("plate"))?);
            let label = own("label");
            compiler.push(if operation.get("linked") == Some(&Value::Bool(false)) {
                Command::DuplicatePlateUnlinked { name: name(), plate, at: None, label }
            } else {
                Command::DuplicatePlate { name: name(), plate, at: None, label, with_pieces: true }
            });
        }
        "plate" => compiler.change_plate(operation)?,
        "remove_plate" => {
            let plate = plate_target(&compiler.plate(&own("plate"))?);
            compiler.push(Command::RemovePlate { plate });
        }
        "merge_colors" => {
            let id = compiler.plate(&own("plate"))?;
            let state = compiler.state()?;
            let plate = state.plate(&id).ok_or_else(|| compiler.missing(""))?;
            let mut into = BTreeMap::new();
            for (from, to) in operation.get("into").and_then(Value::as_object).into_iter().flatten() {
                let from = from.trim().parse().unwrap_or(0);
                let to = to.as_u64().and_then(|to| u32::try_from(to).ok()).unwrap_or(0);
                into.insert(compiler.slot(plate, from)?, compiler.slot(plate, to)?);
            }
            compiler.push(Command::MergeColors { plate: plate_target(&id), into });
        }
        "settings" => compiler.settings(operation)?,
        "copy_settings" => compiler.copy_settings(operation)?,
        "import" => {
            let path = folders.reading(&own("path"))?;
            let loaded = imported.files.get(&path).cloned().ok_or_else(|| fail!("not_found.file"))?;
            if loaded.has_attachments {
                compiler.notes.insert(super::cut::ATTACHMENTS_LEFT);
            }
            compiler.notes.extend(loaded.size_note);
            compiler.import(operation, &loaded.document)?;
            let names = loaded.document.objects.iter().map(|(id, object)| (id.clone(), object.name.clone())).collect();
            compiler.models.push(crate::changed::NewModel { path, stamp: loaded.stamp, object: None, model: None, names });
        }
        "replace" => {
            let path = file(folders, &own("path"))?;
            let loaded = imported.files.get(&path).cloned().ok_or_else(|| fail!("not_found.file"))?;
            compiler.replace(operation, &loaded, path)?;
        }
        "unit" => compiler.unit(operation)?,
        "loose" => compiler.loose(operation)?,
        "leave_unit" => {
            let object = compiler.one_object(&own("piece"))?;
            compiler.push(Command::LeaveUnit { name: None, object: object_target(&object) });
        }
        "separate" => compiler.separate(operation)?,
        "shape" => compiler.shape(operation)?,
        "place" => compiler.place(operation)?,
        "arrange" => {
            let plate = compiler.plate(&own("plate"))?;
            compiler.arrange(&plate, number(operation, "gap_mm"))?;
        }
        "remove" => {
            let mut pieces = Vec::new();
            for name in texts(operation, "pieces") {
                match compiler.find(&name)? {
                    Item::Plate(plate) => compiler.push(Command::RemovePlate { plate: plate_target(&plate) }),
                    Item::Part(object, part) => compiler.push(Command::RemovePart { object: object.into(), part: part.into() }),
                    _ => pieces.push(name),
                }
            }
            if !pieces.is_empty() {
                let pieces = compiler.pieces(&pieces)?;
                compiler.push(Command::RemovePieces { pieces: pieces.iter().map(piece_target).collect() });
            }
        }
        "rename" => match compiler.find(&own("piece"))? {
            Item::Part(object, part) => {
                let object = ObjectTarget::Existing(object);
                compiler.push(Command::RenamePart { object, part: part.into(), name: own("name") });
            }
            _ => {
                let object = object_target(&compiler.one_object(&own("piece"))?);
                compiler.push(Command::RenameObject { object, name: own("name") });
            }
        },
        "cut" => compiler.cut(operation)?,
        "add_part" => compiler.add_part(operation)?,
        "reinforce" => compiler.reinforce(operation)?,
        "remove_part" => match compiler.find(&own("part"))? {
            Item::Part(object, part) => compiler.push(Command::RemovePart { object: object.into(), part: part.into() }),
            _ => return Err(compiler.wrong(&own("part"))),
        },
        "price" => compiler.price(operation)?,
        _ => return Err(fail!("bad_arguments").with("op", compiler.operation)),
    }
    Ok(())
}

fn may_blank_purge(command: &Command) -> bool {
    matches!(
        command,
        Command::AddColor { .. }
            | Command::ChangeColor { .. }
            | Command::MergeColors { .. }
            | Command::RemoveUnusedColors { .. }
            | Command::ChangeSettings { .. }
    )
}

pub fn fill_purge(compiler: &mut Compiler) -> Result<(), Answer> {
    if !compiler.commands.iter().any(may_blank_purge) {
        return Ok(());
    }
    let state = compiler.state()?;
    for plate in &state.document.plates {
        let old = compiler.tab.editor.document().plates.iter().find(|old| old.id == plate.id);
        if old.is_some_and(|old| old.settings.purge == plate.settings.purge) {
            continue;
        }
        let mut settings = plate.settings.clone();
        if slicer_threemf::fill_blank_purge(&mut settings, &state.document.profiles) > 0 {
            let change = PurgeChange { volumes: Some(settings.purge.volumes), ..PurgeChange::default() };
            compiler.push(Command::SetPurge { plate: plate_target(&plate.id), change });
        }
    }
    Ok(())
}

type Troubles = BTreeMap<PlateId, BTreeSet<Trouble>>;

fn geometry(workspace: &mut Workspace, document: &Document, plates: &[PlateId]) -> Troubles {
    let Workspace { machines, measures, .. } = workspace;
    let wanted = document.plates.iter().filter(|plate| plates.contains(&plate.id));
    wanted.map(|plate| (plate.id.clone(), troubles(document, machines, measures, plate))).collect()
}

fn report(
    workspace: &mut Workspace,
    position: usize,
    (before, after): (&Document, &Document),
    outcome: &Outcome,
    names: &[String],
) -> Value {
    let old = geometry(workspace, before, &outcome.plates);
    let new = geometry(workspace, after, &outcome.plates);
    let mut aliases = std::mem::take(&mut workspace.tabs[position].aliases);
    aliases.learn(after);
    let known = outcome.new_problems.iter();
    let mut problems: Vec<Value> =
        known.map(|found| problem(found, &found.fixes(after, &workspace.machines), &mut aliases)).collect();
    for (plate, found) in new {
        let known = old.get(&plate);
        let added = found.into_iter().filter(|trouble| !known.is_some_and(|known| known.contains(trouble))).collect();
        let name = aliases.plate(&plate);
        problems.extend(describe(&added, &name, &mut aliases));
    }
    let hidden = problems.len().saturating_sub(MOST_PROBLEMS_SHOWN);
    problems.truncate(MOST_PROBLEMS_SHOWN);
    let changed: Vec<&Plate> = after.plates.iter().filter(|plate| outcome.plates.contains(&plate.id)).collect();
    let more: Vec<String> = changed.iter().skip(MOST_PLATES_SHOWN).map(|plate| aliases.plate(&plate.id)).collect();
    let shown = changed.into_iter().take(MOST_PLATES_SHOWN);
    let shown: Vec<Value> =
        shown.map(|plate| inspect::plate(after, plate, &mut workspace.measures, &mut aliases)).collect();
    let created = names.iter().filter_map(|name| Some((name.clone(), json!(aliases.name(outcome.names.get(name)?)))));
    let created = Value::Object(created.collect());
    let gone = before.plates.iter().filter(|plate| after.plates.iter().all(|other| other.id != plate.id));
    let gone: Vec<String> = gone.map(|plate| aliases.plate(&plate.id)).collect();
    let units = if before.units == after.units { Vec::new() } else { inspect::units(after, &mut aliases) };
    workspace.tabs[position].aliases = aliases;
    fields([
        ("rev", json!(outcome.revision.0)),
        ("new", created),
        ("units", json!(units)),
        ("plates", json!(shown)),
        ("also_changed", json!(more)),
        ("removed", json!(gone)),
        ("new_problems", json!(problems)),
        ("more_problems", if hidden > 0 { json!(hidden) } else { Value::Null }),
    ])
}

fn keep(workspace: &mut Workspace, position: usize, ready: Ready) -> Answer {
    let Workspace { tabs, machines, organizer, .. } = &mut *workspace;
    let tab = &mut tabs[position];
    let mut ready = ready;
    ready.commands = ready.settled(&tab.editor, machines, organizer).commands;
    let draft = match tab.editor.dry_run(&ready.batch()) {
        Ok(draft) => draft,
        Err(error) => return edit_error(&error, None, &mut tab.aliases),
    };
    let (before, id) = (tab.editor.document().clone(), tab.id.clone());
    let report = report(workspace, position, (&before, &draft.document), &draft.outcome, &ready.names);
    let Ready { commands, prices, names, notes, printers, replaced, .. } = ready;
    let base = draft.base;
    let name = workspace.add_draft(|name| Draft {
        id: name,
        tab: id,
        base,
        commands,
        prices,
        names,
        document: draft.document,
    });
    Answer::new(report).with("also_did", json!(notes)).with("printer_changes", printers).with("replaced", replaced).with("draft", name)
}

pub fn commit(workspace: &mut Workspace, position: usize, ready: Ready) -> Step {
    let Workspace { tabs, machines, organizer, .. } = &mut *workspace;
    let tab = &mut tabs[position];
    let before = tab.editor.document().clone();
    let batch = ready.settled(&tab.editor, machines, organizer);
    let commands = batch.commands.clone();
    let outcome = match tab.editor.run(batch) {
        Ok(outcome) => outcome,
        Err(error) => return refused(&error, tab),
    };
    workspace.tell_change(position, &ready.label, &outcome, &commands);
    workspace.learn_models(position, &before, ready.models.clone());
    let tab = &mut workspace.tabs[position];
    let id = tab.id.clone();
    let after = tab.editor.document().clone();
    let report = Answer::new(report(workspace, position, (&before, &after), &outcome, &ready.names))
        .with("also_did", json!(ready.notes)).with("printer_changes", ready.printers.clone()).with("replaced", ready.replaced.clone());
    if ready.prices.is_empty() {
        return Step::Answer(report);
    }
    let (old, job) = workspace.change_prices(&ready.prices);
    let shown = |price: Option<Cents>| price.map(amount);
    let changed = ready.prices.iter().zip(&old).map(|((which, price), before)| {
        let (material, hex) = match which {
            PriceFor::Material(material) => (crate::prices::material(material), None),
            PriceFor::Roll { material, color } => (material.clone(), Some(super::settings::color_text(*color))),
        };
        let mut entry = fields([("material", json!(material)), ("hex", json!(hex))]);
        entry["before"] = json!(shown(*before));
        entry["now"] = json!(shown(*price));
        entry
    });
    let report = report.with("prices", changed.collect::<Vec<_>>());
    let edited = (!outcome.steps.is_empty()).then_some(id);
    write_prices(job, ready.prices, old, report, edited)
}

pub fn write_prices(
    job: PriceJob,
    changes: Vec<(PriceFor, Option<Cents>)>,
    before: Vec<Option<Cents>>,
    report: Answer,
    edited: Option<String>,
) -> Step {
    Step::Work {
        blocks: true,
        run: Box::new(move |_| match job.run() {
            Ok(()) => Step::finish(report),
            Err(error) => Box::new(move |workspace: &mut Workspace| {
                workspace.restore_prices(&changes, &before, &error);
                let tab = edited.and_then(|id| workspace.tab_mut(&id));
                let kept = tab.is_some_and(|tab| tab.editor.undo(Origin::Claude).is_err());
                let answer = if kept { fail!("prices_not_saved.kept") } else { fail!("prices_not_saved.undone") };
                Step::Answer(answer)
            }) as Finish,
        }),
    }
}

fn refused(error: &EditError, tab: &mut Tab) -> Step {
    let answer = edit_error(error, None, &mut tab.aliases).with("rev", tab.editor.revision().0);
    if matches!(*error.kind, ErrorKind::PersonBusy { .. }) { Step::Busy(answer) } else { Step::Answer(answer) }
}

pub fn run(
    workspace: &mut Workspace,
    position: usize,
    change: impl FnOnce(&mut Editor) -> Result<Outcome, EditError>,
) -> Step {
    let tab = &mut workspace.tabs[position];
    let before = tab.editor.document().clone();
    let outcome = match change(&mut tab.editor) {
        Ok(outcome) => outcome,
        Err(error) => return refused(&error, tab),
    };
    let label = outcome.steps.last().map(|step| step.label.clone()).unwrap_or_default();
    workspace.tell_change(position, &label, &outcome, &[]);
    let after = workspace.tabs[position].editor.document().clone();
    let steps = outcome.steps.iter().take(10).map(|step| json!({"change": step.label, "by": author(step.origin)}));
    let steps: Vec<Value> = steps.collect();
    let report = report(workspace, position, (&before, &after), &outcome, &[]);
    Step::Answer(Answer::new(report).with("steps", steps))
}

pub fn history(workspace: &mut Workspace, arguments: &Value) -> Step {
    let position = match workspace.find_tab(arguments) {
        Ok(position) => position,
        Err(answer) => return Step::Answer(answer),
    };
    let to = arguments.get("to_rev").and_then(Value::as_u64).map(Revision);
    match (text(arguments, "do"), to) {
        (Some("undo"), _) => run(workspace, position, |editor| editor.undo(Origin::Claude)),
        (Some("redo"), _) => run(workspace, position, |editor| editor.redo(Origin::Claude)),
        (_, Some(revision)) => run(workspace, position, |editor| editor.restore(Origin::Claude, revision)),
        _ => Step::Answer(fail!("bad_arguments").with("where", "to_rev").with("reason", "missing")),
    }
}
