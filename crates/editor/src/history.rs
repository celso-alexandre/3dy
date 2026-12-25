use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};
use slicer_model::Document;

use crate::primitive::{Primitive, heavy_part};
use crate::transaction::roll_back;
use crate::{Item, Origin, Revision, StepId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub bytes: usize,
    pub steps: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self { bytes: 256 << 20, steps: 1000 }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepSummary {
    pub id: StepId,
    pub origin: Origin,
    pub label: String,
    pub revision: Revision,
    pub items: Vec<Item>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Position {
    step: Option<StepId>,
    revision: Option<Revision>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Step {
    pub id: StepId,
    pub origin: Origin,
    pub label: String,
    pub created: Revision,
    pub revision: Revision,
    pub items: BTreeSet<Item>,
    pub changes: Vec<Primitive>,
    pub undone_by: Option<Origin>,
    #[serde(skip)]
    bytes: usize,
    #[serde(skip)]
    heavy: Vec<(usize, usize)>,
}

impl Step {
    pub fn new(id: StepId, origin: Origin, label: String, revision: Revision) -> Self {
        Self {
            id,
            origin,
            label,
            created: revision,
            revision,
            items: BTreeSet::new(),
            changes: Vec::new(),
            undone_by: None,
            bytes: 0,
            heavy: Vec::new(),
        }
    }

    pub fn summary(&self) -> StepSummary {
        StepSummary {
            id: self.id,
            origin: self.origin,
            label: self.label.clone(),
            revision: self.revision,
            items: self.items.iter().cloned().collect(),
        }
    }

    pub fn extend(&mut self, changes: Vec<Primitive>, items: &BTreeSet<Item>, revision: Revision) {
        let only_assignments = self.changes.iter().chain(&changes).all(|change| change.assignment().is_some());
        if only_assignments {
            let keep: Vec<bool> = {
                let known: HashSet<_> = self.changes.iter().filter_map(Primitive::assignment).collect();
                changes.iter().map(|change| change.assignment().is_none_or(|key| !known.contains(&key))).collect()
            };
            self.changes.extend(changes.into_iter().zip(keep).filter(|(_, keep)| *keep).map(|(change, _)| change));
        } else {
            self.changes.extend(changes);
        }
        self.items.extend(items.iter().cloned());
        self.revision = revision;
        self.measure();
    }

    pub fn flip(&mut self, document: &mut Document) -> Result<(), Item> {
        let mut inverses = Vec::with_capacity(self.changes.len());
        for change in std::mem::take(&mut self.changes).into_iter().rev() {
            match change.apply(document) {
                Ok(inverse) => inverses.extend(inverse),
                Err(item) => {
                    roll_back(document, inverses);
                    return Err(item);
                }
            }
        }
        self.changes = inverses;
        self.measure();
        Ok(())
    }

    fn measure(&mut self) {
        self.heavy.clear();
        self.changes.iter().for_each(|change| change.heavy(&mut self.heavy));
        self.bytes = size_of::<Self>()
            + self.label.len()
            + self.items.len() * 2 * size_of::<Item>()
            + self.changes.iter().map(Primitive::bytes).sum::<usize>();
    }
}

#[derive(Debug, Default)]
pub(crate) struct History {
    pub done: VecDeque<Step>,
    pub undone: VecDeque<Step>,
    pub limits: Limits,
    forgotten: Option<StepId>,
    trail: VecDeque<(Revision, Option<StepId>)>,
}

const LONGEST_TRAIL: usize = 10_000;

pub(crate) enum Route {
    Undo(usize),
    Redo(usize),
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Kept<Steps, Trail> {
    done: Steps,
    undone: Steps,
    forgotten: Option<StepId>,
    trail: Trail,
}

pub(crate) type Trail = VecDeque<(Revision, Option<StepId>)>;
pub(crate) type KeptHistory = Kept<VecDeque<Step>, Trail>;

impl History {
    pub fn kept(&self) -> Kept<&VecDeque<Step>, &Trail> {
        Kept { done: &self.done, undone: &self.undone, forgotten: self.forgotten, trail: &self.trail }
    }

    pub fn from_kept(kept: KeptHistory) -> Self {
        let Kept { mut done, mut undone, forgotten, trail } = kept;
        done.iter_mut().chain(&mut undone).for_each(Step::measure);
        Self { done, undone, limits: Limits::default(), forgotten, trail }
    }

    pub fn record_position(&mut self, revision: Revision) {
        let top = self.done.back().map_or(self.forgotten, |step| Some(step.id));
        self.trail.push_back((revision, top));
        if self.trail.len() > LONGEST_TRAIL {
            self.trail.pop_front();
        }
    }

    pub fn forget_positions_since(&mut self, revision: Revision) {
        while self.trail.back().is_some_and(|(known, _)| *known >= revision) {
            self.trail.pop_back();
        }
    }

    pub fn is_applied(&self, step: StepId) -> bool {
        self.done.iter().any(|own| own.id == step) || self.forgotten.is_some_and(|forgotten| forgotten >= step)
    }

    pub fn position(&self) -> Position {
        let step = self.done.back().map_or(self.forgotten, |step| Some(step.id));
        Position { step, revision: self.done.iter().map(|step| step.revision).max() }
    }

    pub fn clear(&mut self, lost: StepId) {
        self.done.clear();
        self.undone.clear();
        self.trail.clear();
        self.forgotten = Some(lost);
    }

    pub fn route(&self, revision: Revision) -> Option<Route> {
        let position = self.trail.binary_search_by_key(&revision, |(known, _)| *known).ok()?;
        let target = self.trail[position].1;
        if target == self.forgotten {
            return Some(Route::Undo(self.done.len()));
        }
        if let Some(position) = self.done.iter().position(|step| Some(step.id) == target) {
            return Some(Route::Undo(self.done.len() - 1 - position));
        }
        let position = self.undone.iter().rposition(|step| Some(step.id) == target)?;
        Some(Route::Redo(self.undone.len() - position))
    }

    pub fn revision_before(&self, step: usize) -> Option<Revision> {
        let target = match step.checked_sub(1) {
            Some(previous) => Some(self.done.get(previous)?.id),
            None => self.forgotten,
        };
        self.trail.iter().rev().find(|(_, top)| *top == target).map(|(revision, _)| *revision)
    }

    pub fn memory(&self, document: &Document) -> usize {
        let steps = || self.done.iter().chain(&self.undone);
        let shared: HashMap<usize, usize> = steps().flat_map(|step| step.heavy.iter().copied()).collect();
        let light: usize = steps().map(|step| step.bytes).sum();
        if shared.is_empty() {
            return light;
        }
        let mut current = Vec::new();
        document.objects.values().flat_map(|object| &object.parts).for_each(|part| heavy_part(part, &mut current));
        let current: HashSet<usize> = current.into_iter().map(|(address, _)| address).collect();
        light + shared.iter().filter(|(address, _)| !current.contains(address)).map(|(_, bytes)| bytes).sum::<usize>()
    }

    pub fn enforce(&mut self, document: &Document) {
        while self.done.len() + self.undone.len() > self.limits.steps || self.memory(document) > self.limits.bytes {
            if self.done.len() > 1 || (self.done.len() == 1 && !self.undone.is_empty()) {
                self.forgotten = self.done.pop_front().map(|step| step.id);
            } else if self.undone.len() > 1 {
                self.undone.pop_front();
            } else {
                break;
            }
        }
    }
}
