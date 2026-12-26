use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use slicer_editor::{Batch, Command, Editor};
use slicer_layout::{is_spread, spread_plate};
use slicer_model::{Document, Machine, ObjectId, Placement, Plate, PlateId};

use crate::workspace::Workspace;

/// A plate that lost pieces and gets wider gaps once the person stops changing it.
#[derive(Clone, Debug)]
pub struct Waiting {
    pub tab: String,
    pub plate: PlateId,
    pub gesture: Option<u64>,
    pub since: Instant,
    layout: u64,
}

/// Knows which layouts the program made, so pieces placed by a person are never moved on their own.
pub(crate) struct Organizer {
    is_on: bool,
    ours: Mutex<HashSet<u64>>,
    waiting: Option<Waiting>,
}

impl Default for Organizer {
    fn default() -> Self {
        Self { is_on: true, ours: Mutex::default(), waiting: None }
    }
}

fn layout_of(plate: &Plate) -> u64 {
    let mut pieces: Vec<_> = plate.placements.iter().map(|own| (&own.id.0, &own.object.0, own.transform.0.map(f64::to_bits))).collect();
    pieces.sort_unstable();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (&plate.id.0, pieces).hash(&mut hasher);
    hasher.finish()
}

fn may_remove(batch: &Batch) -> bool {
    batch.commands.iter().any(|command| matches!(command, Command::SetUnitCount { .. } | Command::SetPlateUnitCount { .. } | Command::RemovePieces { .. }))
}

fn only_lost_pieces(before: &Plate, after: &Plate) -> bool {
    let stood = |own: &Placement| before.placements.iter().any(|known| known.id == own.id && known.object == own.object && known.transform == own.transform);
    !after.placements.is_empty() && after.placements.len() < before.placements.len() && after.placements.iter().all(stood)
}

impl Organizer {
    fn remember(&self, plate: &Plate) {
        self.ours.lock().unwrap_or_else(PoisonError::into_inner).insert(layout_of(plate));
    }

    fn is_ours(&self, document: &Document, machines: &[Machine], plate: &Plate) -> bool {
        let fills = |object: &ObjectId| document.units.values().any(|unit| unit.fills(&plate.id) && unit.members.iter().any(|member| member.object == *object));
        plate.placements.iter().all(|placement| fills(&placement.object))
            || self.ours.lock().unwrap_or_else(PoisonError::into_inner).contains(&layout_of(plate))
            || is_spread(document, machines, &plate.id)
    }

    fn thinned<'a>(&self, machines: &[Machine], before: &Document, after: &'a Document) -> Vec<&'a Plate> {
        let was_ours = |plate: &&Plate| {
            let known = before.plates.iter().find(|known| known.id == plate.id);
            known.is_some_and(|known| only_lost_pieces(known, plate) && self.is_ours(before, machines, known))
        };
        after.plates.iter().filter(was_ours).collect()
    }

    /// Adds the wider gaps to the change itself, for changes that come in one piece.
    pub(crate) fn widened(&self, editor: &Editor, machines: &[Machine], mut batch: Batch) -> Batch {
        if !self.is_on || !may_remove(&batch) {
            return batch;
        }
        let Ok(draft) = editor.dry_run(&batch) else { return batch };
        let plates: Vec<PlateId> = self.thinned(machines, editor.document(), &draft.document).into_iter().map(|plate| plate.id.clone()).collect();
        for plate in &plates {
            batch.commands.extend(spread_plate(&draft.document, machines, plate).unwrap_or_default());
        }
        if let Ok(draft) = editor.dry_run(&batch) {
            draft.document.plates.iter().filter(|plate| plates.contains(&plate.id)).for_each(|plate| self.remember(plate));
        }
        batch
    }
}

impl Workspace {
    pub fn set_organizes(&mut self, is_on: bool) {
        self.organizer.is_on = is_on;
        self.organizer.waiting = None;
    }

    pub(crate) fn before_removal(&self, tab: &str, batch: &Batch) -> Option<Document> {
        let is_followed = self.organizer.is_on && may_remove(batch);
        self.tabs.iter().find(|open| is_followed && open.id == tab).map(|open| open.editor.document().clone())
    }

    pub(crate) fn note_removal(&mut self, tab: &str, before: &Document, gesture: Option<u64>) {
        let Some(open) = self.tabs.iter().find(|open| open.id == tab) else { return };
        let mut waiting = None;
        for plate in self.organizer.thinned(&self.machines, before, open.editor.document()) {
            self.organizer.remember(plate);
            waiting = Some(Waiting { tab: tab.to_owned(), plate: plate.id.clone(), gesture, since: Instant::now(), layout: layout_of(plate) });
        }
        if waiting.is_some() {
            self.organizer.waiting = waiting;
        }
    }

    pub fn waiting_to_organize(&self) -> Option<&Waiting> {
        self.organizer.waiting.as_ref()
    }

    /// Ends the wait. Nothing comes back if the pieces changed since, for example by undo or by hand.
    pub fn take_waiting(&mut self) -> Option<Waiting> {
        let waiting = self.organizer.waiting.take()?;
        let open = self.tabs.iter().find(|open| open.id == waiting.tab)?;
        let plate = open.editor.document().plates.iter().find(|plate| plate.id == waiting.plate)?;
        (layout_of(plate) == waiting.layout).then_some(waiting)
    }

    pub fn remember_layout(&self, tab: &str, plate: &PlateId) {
        let open = self.tabs.iter().find(|open| open.id == tab);
        if let Some(plate) = open.and_then(|open| open.editor.document().plates.iter().find(|own| own.id == *plate)) {
            self.organizer.remember(plate);
        }
    }
}
