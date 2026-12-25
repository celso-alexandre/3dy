use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};
use slicer_model::{Document, Machine, PlateId};

use crate::command::{Batch, GestureId};
use crate::error::{Conflict, EditError, ErrorKind};
use crate::history::{History, Kept, KeptHistory, Trail, Limits, Position, Route, Step, StepSummary};
use crate::item::{affected_plates, expand};
use crate::primitive::Primitive;
use crate::problem::{Fix, Problem, find_problems};
use crate::repair::repair;
use crate::transaction::{Counters, Environment, Transaction, roll_back};
use crate::{Item, Origin, Revision, StepId};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Created {
    pub name: Option<String>,
    pub item: Item,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub item: Item,
    pub revision: Revision,
    pub origin: Origin,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub revision: Revision,
    pub steps: Vec<StepSummary>,
    pub created: Vec<Created>,
    pub names: BTreeMap<String, Item>,
    pub changed: Vec<Item>,
    pub plates: Vec<PlateId>,
    pub new_problems: Vec<Problem>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    pub base: Revision,
    pub outcome: Outcome,
    pub document: Document,
}

#[derive(Clone, Debug)]
struct Touch {
    revision: Revision,
    origin: Origin,
    label: std::sync::Arc<str>,
}

struct Executed {
    changes: Vec<Primitive>,
    marks: BTreeSet<Item>,
    names: BTreeMap<String, Item>,
    created: Vec<Created>,
    reshaped: bool,
}

#[derive(Debug)]
pub struct Editor {
    document: Document,
    revision: Revision,
    environment: Environment,
    counters: Counters,
    history: History,
    next_step: u64,
    touched: BTreeMap<Item, Touch>,
    problems: Vec<Problem>,
    repaired: Vec<Item>,
    gestures: BTreeMap<Origin, (GestureId, StepId)>,
    held: BTreeSet<Item>,
    paused: bool,
}

fn conflicts(touched: &BTreeMap<Item, Touch>, base: Revision, items: &BTreeSet<Item>) -> Vec<Conflict> {
    items
        .iter()
        .filter_map(|item| touched.get(item).map(|touch| (item, touch)))
        .filter(|(_, touch)| touch.revision > base)
        .map(|(item, touch)| Conflict {
            item: item.clone(),
            revision: touch.revision,
            origin: touch.origin,
            label: touch.label.to_string(),
        })
        .collect()
}

fn expand_all<'a>(document: &Document, items: impl IntoIterator<Item = &'a Item>) -> BTreeSet<Item> {
    let mut expanded = BTreeSet::new();
    items.into_iter().for_each(|item| expand(document, item, &mut expanded));
    expanded
}

struct Guard<'a> {
    environment: &'a Environment,
    touched: &'a BTreeMap<Item, Touch>,
    revision: Revision,
    held: Option<&'a BTreeSet<Item>>,
}

impl Guard<'_> {
    fn check_stale(&self, batch: &Batch, items: &BTreeSet<Item>) -> Result<(), EditError> {
        let Some(base) = batch.base else { return Ok(()) };
        let conflicts = conflicts(self.touched, base, items);
        if conflicts.is_empty() {
            return Ok(());
        }
        Err(EditError::from(ErrorKind::Stale { base, current: self.revision, conflicts })
            .with(Fix::ReadAgain { since: base }))
    }

    fn check_result(&self, batch: &Batch, marks: &BTreeSet<Item>, reads: BTreeSet<Item>) -> Result<(), EditError> {
        let checked: BTreeSet<Item> = marks.iter().filter(|item| !item.is_collection()).cloned().chain(reads).collect();
        if let Some(held) = self.held {
            let items: Vec<Item> = checked.intersection(held).cloned().collect();
            if !items.is_empty() {
                return Err(EditError::from(ErrorKind::PersonBusy { items }).with(Fix::RetryWhenReleased));
            }
        }
        self.check_stale(batch, &checked)
    }

    fn execute(&self, document: &mut Document, counters: &mut Counters, batch: &Batch) -> Result<Executed, EditError> {
        if let Some(revision) = batch.base.filter(|base| *base > self.revision) {
            return Err(ErrorKind::UnknownRevision { revision, current: self.revision }.into());
        }
        self.check_stale(batch, &expand_all(document, &batch.depends_on))?;
        let mut transaction = Transaction::new(document, counters, self.environment);
        let result = transaction.run(&batch.commands);
        let Transaction { document, undo, marks, reads, names, created, reshaped, .. } = transaction;
        let result = result
            .map_err(|error| {
                let concerns = error.kind.concerns().into_iter().collect();
                match self.check_stale(batch, &concerns) {
                    Err(stale) => EditError { command: error.command, ..stale },
                    Ok(()) => error,
                }
            })
            .and_then(|()| self.check_result(batch, &marks, reads));
        match result {
            Ok(()) => Ok(Executed { changes: undo, marks, names, created, reshaped }),
            Err(error) => {
                roll_back(document, undo);
                Err(error)
            }
        }
    }
}

#[derive(Serialize)]
struct KeptEditor<'a> {
    document: &'a Document,
    revision: Revision,
    counters: Counters,
    next_step: u64,
    history: Kept<&'a VecDeque<Step>, &'a Trail>,
    touched: Vec<(&'a Item, Revision, Origin, &'a str)>,
}

#[derive(Deserialize)]
struct ReadEditor {
    document: Document,
    revision: Revision,
    counters: Counters,
    next_step: u64,
    history: KeptHistory,
    touched: Vec<(Item, Revision, Origin, String)>,
}

impl Serialize for Editor {
    fn serialize<Out: serde::Serializer>(&self, out: Out) -> Result<Out::Ok, Out::Error> {
        let touched = self.touched.iter().map(|(item, touch)| (item, touch.revision, touch.origin, &*touch.label)).collect();
        let Self { document, revision, counters, next_step, history, .. } = self;
        KeptEditor { document, revision: *revision, counters: *counters, next_step: *next_step, history: history.kept(), touched }.serialize(out)
    }
}

impl<'de> Deserialize<'de> for Editor {
    fn deserialize<In: serde::Deserializer<'de>>(from: In) -> Result<Self, In::Error> {
        let read = ReadEditor::deserialize(from)?;
        let touch = |(item, revision, origin, label): (Item, Revision, Origin, String)| (item, Touch { revision, origin, label: label.into() });
        Ok(Self {
            revision: read.revision,
            counters: read.counters,
            next_step: read.next_step,
            history: History::from_kept(read.history),
            touched: read.touched.into_iter().map(touch).collect(),
            ..Self::new(read.document)
        })
    }
}

impl Editor {
    pub fn new(mut document: Document) -> Self {
        let mut counters = Counters::of(&document);
        let repaired = repair(&mut document, &mut counters);
        let environment = Environment::default();
        let revision = Revision(1);
        let mut history = History::default();
        history.record_position(revision);
        Self {
            problems: find_problems(&document, &environment.machines),
            document,
            revision,
            environment,
            counters,
            history,
            next_step: 1,
            touched: BTreeMap::new(),
            repaired,
            gestures: BTreeMap::new(),
            held: BTreeSet::new(),
            paused: false,
        }
    }

    pub fn document(&self) -> &Document {
        &self.document
    }

    pub fn revision(&self) -> Revision {
        self.revision
    }

    pub fn is_applied(&self, step: StepId) -> bool {
        self.history.is_applied(step)
    }

    pub fn is_held(&self) -> bool {
        !self.held.is_empty()
    }

    pub fn adopt(&mut self, new: Document, origin: Origin, label: &str) -> Option<StepSummary> {
        let (mut changes, mut marks) = (Vec::new(), BTreeSet::new());
        let counters = self.counters.at_least(Counters::of(&new));
        for primitive in crate::adopt::steps(&self.document, new, &mut marks) {
            match primitive.apply(&mut self.document) {
                Ok(inverse) => changes.extend(inverse),
                Err(_) => {
                    roll_back(&mut self.document, changes);
                    return None;
                }
            }
        }
        if changes.is_empty() {
            return None;
        }
        self.counters = counters;
        self.revision.0 += 1;
        self.gestures.clear();
        let step = self.record(&Batch::new(origin, label, Vec::new()), changes, &marks);
        self.settle(origin, label, &marks, true);
        Some(step)
    }

    pub fn has_history(&self) -> bool {
        !self.history.done.is_empty() || !self.history.undone.is_empty()
    }

    pub fn position(&self) -> Position {
        self.history.position()
    }

    pub fn repaired(&self) -> &[Item] {
        &self.repaired
    }

    pub fn set_machines(&mut self, machines: Vec<Machine>) {
        self.environment.machines = machines;
        self.problems = find_problems(&self.document, &self.environment.machines);
    }

    pub fn set_known_settings(&mut self, settings: BTreeSet<String>) {
        self.environment.settings = settings;
    }

    pub fn set_limits(&mut self, limits: Limits) {
        self.history.limits = limits;
        self.history.enforce(&self.document);
    }

    pub fn history_memory(&self) -> usize {
        self.history.memory(&self.document)
    }

    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }

    pub fn fixes(&self, problem: &Problem) -> Vec<Fix> {
        problem.fixes(&self.document, &self.environment.machines)
    }

    pub fn hold(&mut self, items: impl IntoIterator<Item = Item>) {
        let items: Vec<Item> = items.into_iter().collect();
        self.held = expand_all(&self.document, &items);
    }

    pub fn release(&mut self) {
        self.held.clear();
        self.gestures.remove(&Origin::Person);
    }

    pub fn pause_claude(&mut self, paused: bool) {
        self.paused = paused;
    }

    pub fn is_claude_paused(&self) -> bool {
        self.paused
    }

    pub fn undo_steps(&self) -> impl Iterator<Item = StepSummary> {
        self.history.done.iter().rev().map(Step::summary)
    }

    pub fn redo_steps(&self) -> impl Iterator<Item = StepSummary> {
        self.history.undone.iter().rev().map(Step::summary)
    }

    pub fn changed_since(&self, revision: Revision) -> Vec<Change> {
        let mut changes: Vec<Change> = self
            .touched
            .iter()
            .filter(|(_, touch)| touch.revision > revision)
            .map(|(item, touch)| Change {
                item: item.clone(),
                revision: touch.revision,
                origin: touch.origin,
                label: touch.label.to_string(),
            })
            .collect();
        changes.sort_by_key(|change| change.revision);
        changes
    }

    pub fn item_revision(&self, item: &Item) -> Revision {
        let items = expand_all(&self.document, [item]);
        let latest = items.iter().filter_map(|item| self.touched.get(item)).map(|touch| touch.revision).max();
        latest.unwrap_or(Revision(1))
    }

    pub fn plate_revision(&self, plate: &PlateId) -> Revision {
        self.item_revision(&Item::Plate(plate.clone()))
    }

    pub fn dry_run(&self, batch: &Batch) -> Result<Draft, EditError> {
        let mut document = self.document.clone();
        let mut counters = self.counters;
        let guard =
            Guard { environment: &self.environment, touched: &self.touched, revision: self.revision, held: None };
        let executed = guard.execute(&mut document, &mut counters, batch)?;
        let problems = find_problems(&document, &self.environment.machines);
        let outcome = Outcome {
            revision: self.revision,
            steps: Vec::new(),
            created: executed.created,
            names: executed.names,
            plates: affected_plates(&document, &executed.marks),
            changed: executed.marks.into_iter().collect(),
            new_problems: new_problems(&self.problems, &problems),
        };
        Ok(Draft { base: self.revision, outcome, document })
    }

    pub fn run(&mut self, batch: Batch) -> Result<Outcome, EditError> {
        self.check_paused(batch.origin)?;
        let mut counters = self.counters;
        let guard = Guard {
            environment: &self.environment,
            touched: &self.touched,
            revision: self.revision,
            held: (batch.origin == Origin::Claude).then_some(&self.held),
        };
        let executed = guard.execute(&mut self.document, &mut counters, &batch)?;
        self.counters = counters;
        if executed.changes.is_empty() {
            return Ok(Outcome {
                revision: self.revision,
                steps: Vec::new(),
                created: executed.created,
                names: executed.names,
                changed: Vec::new(),
                plates: Vec::new(),
                new_problems: Vec::new(),
            });
        }
        self.revision.0 += 1;
        let recheck = executed.reshaped || executed.changes.iter().any(Primitive::may_change_problems);
        let step = self.record(&batch, executed.changes, &executed.marks);
        let new_problems = self.settle(batch.origin, &batch.label, &executed.marks, recheck);
        Ok(Outcome {
            revision: self.revision,
            steps: vec![step],
            created: executed.created,
            names: executed.names,
            plates: affected_plates(&self.document, &executed.marks),
            changed: executed.marks.into_iter().collect(),
            new_problems,
        })
    }

    fn check_paused(&self, by: Origin) -> Result<(), EditError> {
        if by == Origin::Claude && self.paused {
            return Err(EditError::from(ErrorKind::ClaudePaused).with(Fix::WaitForPerson));
        }
        Ok(())
    }

    fn record(&mut self, batch: &Batch, changes: Vec<Primitive>, marks: &BTreeSet<Item>) -> StepSummary {
        self.history.undone.clear();
        let position = batch.gesture.and_then(|gesture| {
            let (open, step) = self.gestures.get(&batch.origin)?;
            let position = self.history.done.iter().rposition(|candidate| candidate.id == *step)?;
            let latest = position + 1 == self.history.done.len();
            let independent = latest
                || changes.iter().all(|change| change.keeps_references(&self.document))
                    && self.history.done.range(position + 1..).all(|later| later.items.is_disjoint(marks));
            (*open == gesture && independent).then_some(position)
        });
        let position = position.unwrap_or_else(|| {
            let id = StepId(self.next_step);
            self.next_step += 1;
            self.history.done.push_back(Step::new(id, batch.origin, batch.label.clone(), self.revision));
            self.history.done.len() - 1
        });
        let step = &mut self.history.done[position];
        step.extend(changes, marks, self.revision);
        let (id, created, summary) = (step.id, step.created, step.summary());
        self.history.forget_positions_since(created);
        match batch.gesture {
            Some(gesture) => drop(self.gestures.insert(batch.origin, (gesture, id))),
            None => drop(self.gestures.remove(&batch.origin)),
        }
        summary
    }

    fn settle(&mut self, by: Origin, label: &str, items: &BTreeSet<Item>, recheck: bool) -> Vec<Problem> {
        self.history.record_position(self.revision);
        self.history.enforce(&self.document);
        let touch = Touch { revision: self.revision, origin: by, label: label.into() };
        self.touched.extend(items.iter().map(|item| (item.clone(), touch.clone())));
        if !recheck {
            return Vec::new();
        }
        let problems = find_problems(&self.document, &self.environment.machines);
        let new = new_problems(&self.problems, &problems);
        self.problems = problems;
        new
    }

    pub fn undo(&mut self, by: Origin) -> Result<Outcome, EditError> {
        self.check_paused(by)?;
        if by == Origin::Claude {
            self.check_not_rejected()?;
            let done = &self.history.done;
            let own = done.iter().rposition(|step| step.origin == Origin::Claude).ok_or(ErrorKind::NothingToUndo)?;
            if own + 1 < done.len() {
                let since = done.range(own + 1..).map(Step::summary).collect();
                let error = EditError::from(ErrorKind::ChangedSince { step: done[own].summary(), since });
                return Err(match self.history.revision_before(own) {
                    Some(revision) => error.with(Fix::Restore { revision }),
                    None => error.with(Fix::UndoLatest),
                });
            }
        }
        self.undo_latest(by)
    }

    pub fn undo_latest(&mut self, by: Origin) -> Result<Outcome, EditError> {
        self.check_paused(by)?;
        if self.history.done.is_empty() {
            return Err(ErrorKind::NothingToUndo.into());
        }
        self.travel(by, &Route::Undo(1))
    }

    fn check_not_rejected(&self) -> Result<(), EditError> {
        let rejected = |step: &&Step| step.origin == Origin::Claude && step.undone_by == Some(Origin::Person);
        match self.history.undone.iter().rev().find(rejected) {
            Some(step) => {
                Err(EditError::from(ErrorKind::UndoneByPerson { step: step.summary() }).with(Fix::WaitForPerson))
            }
            None => Ok(()),
        }
    }

    pub fn redo(&mut self, by: Origin) -> Result<Outcome, EditError> {
        self.check_paused(by)?;
        let step = self.history.undone.back().ok_or(ErrorKind::NothingToRedo)?;
        if by == Origin::Claude && step.undone_by == Some(Origin::Person) {
            return Err(EditError::from(ErrorKind::UndoneByPerson { step: step.summary() }).with(Fix::WaitForPerson));
        }
        self.travel(by, &Route::Redo(1))
    }

    pub fn restore(&mut self, by: Origin, revision: Revision) -> Result<Outcome, EditError> {
        self.check_paused(by)?;
        let current = self.revision;
        let route = self.history.route(revision).ok_or(ErrorKind::UnknownRevision { revision, current })?;
        self.travel(by, &route)
    }

    fn travel(&mut self, by: Origin, route: &Route) -> Result<Outcome, EditError> {
        let (undoing, count) = match route {
            Route::Undo(count) => (true, *count),
            Route::Redo(count) => (false, *count),
        };
        let source = if undoing { &self.history.done } else { &self.history.undone };
        let items: BTreeSet<Item> =
            source.iter().rev().take(count).flat_map(|step| step.items.iter().cloned()).collect();
        if by == Origin::Claude {
            let busy: Vec<Item> = items.intersection(&self.held).cloned().collect();
            if !busy.is_empty() {
                return Err(EditError::from(ErrorKind::PersonBusy { items: busy }).with(Fix::RetryWhenReleased));
            }
        }
        self.gestures.clear();
        let mut steps = Vec::new();
        for _ in 0..count {
            let source = if undoing { &mut self.history.done } else { &mut self.history.undone };
            let Some(mut step) = source.pop_back() else { break };
            if let Err(item) = step.flip(&mut self.document) {
                self.history.clear(StepId(self.next_step));
                self.next_step += 1;
                self.revision.0 += 1;
                self.settle(by, "", &items, true);
                return Err(ErrorKind::HistoryBroken { item }.into());
            }
            steps.push(step.summary());
            step.undone_by = undoing.then_some(by);
            let target = if undoing { &mut self.history.undone } else { &mut self.history.done };
            target.push_back(step);
        }
        let mut new_problems = Vec::new();
        if !steps.is_empty() {
            self.revision.0 += 1;
            let label = steps.last().map(|step| step.label.clone()).unwrap_or_default();
            new_problems = self.settle(by, &label, &items, true);
        }
        Ok(Outcome {
            revision: self.revision,
            steps,
            created: Vec::new(),
            names: BTreeMap::new(),
            plates: affected_plates(&self.document, &items),
            changed: items.into_iter().collect(),
            new_problems,
        })
    }
}

fn new_problems(before: &[Problem], after: &[Problem]) -> Vec<Problem> {
    let before: BTreeSet<&Problem> = before.iter().collect();
    after.iter().filter(|problem| !before.contains(problem)).cloned().collect()
}
