use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use slicer_editor::{Batch, Command, Editor, Origin, Revision, effective};
use slicer_layout::{Problem, settle_tower};
use slicer_model::{Document, Machine, Plate, PlateId, SettingValue};

use crate::outside::Refusal;
use crate::text::say;
use crate::workspace::Workspace;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Towers {
    pub moved: Vec<PlateId>,
    pub without_place: Vec<PlateId>,
}

pub(crate) const HOW_TO_FIT: &str = "remove a piece, merge colors, or move pieces to another plate; slicing is refused until the tower fits";
pub(crate) const WITHOUT_PLACE: &str = "tower_without_place";

pub(crate) fn lacks_place(document: &Document, machines: &[Machine], plate: &PlateId) -> bool {
    matches!(settle_tower(document, machines, plate), Err(Problem::NoPlaceForTower(_)))
}

pub(crate) fn refusal(document: &Document, machines: &[Machine], plate: &PlateId) -> Option<Refusal> {
    let is_stuck = lacks_place(document, machines, plate);
    is_stuck.then(|| Refusal::Failed { code: WITHOUT_PLACE.to_owned(), message: say!("tower.without_place") })
}

pub(crate) type Known = Mutex<HashMap<(String, PlateId), (Revision, bool)>>;

impl Workspace {
    pub fn lacks_place_for_tower(&self, tab: &str, plate: &PlateId) -> bool {
        let Some(open) = self.tabs.iter().find(|open| open.id == tab) else { return false };
        let (key, revision) = ((tab.to_owned(), plate.clone()), open.editor.plate_revision(plate));
        let mut known = self.tower_places.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, answer)) = known.get(&key).filter(|(at, _)| *at == revision) {
            return *answer;
        }
        let answer = lacks_place(open.editor.document(), &self.machines, plate);
        known.retain(|(own, _), _| self.tabs.iter().any(|open| open.id == *own));
        known.insert(key, (revision, answer));
        answer
    }
}

pub(crate) fn settle(editor: &mut Editor, machines: &[Machine]) -> Towers {
    let document = editor.document();
    let mut towers = Towers::default();
    let mut commands = Vec::new();
    for plate in &document.plates {
        match settle_tower(document, machines, &plate.id) {
            Ok(Some(command)) => {
                towers.moved.push(plate.id.clone());
                commands.push(command);
            }
            Err(Problem::NoPlaceForTower(plate)) => towers.without_place.push(plate),
            _ => {}
        }
    }
    if !commands.is_empty() && editor.run(Batch::new(Origin::Person, say!("step.move_tower"), commands)).is_err() {
        towers.without_place.append(&mut towers.moved);
    }
    towers
}

pub(crate) fn after(document: &Document, machines: &[Machine], plate: &PlateId, commands: &mut Vec<Command>) -> Result<bool, Problem> {
    let editor = crate::full::copy_of(document, machines);
    let changed = |commands: &[Command]| Some(editor.dry_run(&Batch::new(Origin::Person, "", commands.to_vec())).ok()?.document);
    let Some(mut now) = changed(commands) else { return Ok(false) };
    if let Some(command) = same_place(document, &now, plate) {
        commands.push(command);
        now = changed(commands).ok_or(Problem::DoesNotFit)?;
    }
    let command = settle_tower(&now, machines, plate)?;
    let is_moved = command.is_some();
    commands.extend(command);
    Ok(is_moved)
}

fn same_place(before: &Document, now: &Document, plate: &PlateId) -> Option<Command> {
    let find = |document: &Document| document.plates.iter().find(|own| own.id == *plate).cloned();
    let (old, new) = (find(before)?, find(now)?);
    let number = |document: &Document, plate: &Plate, key: &str| {
        let value = match effective(&document.profiles, &plate.settings.process, key)? {
            SettingValue::One(text) => text,
            SettingValue::Many(texts) => texts.first()?,
        };
        value.trim().parse::<f64>().ok().filter(|value| value.is_finite())
    };
    let keys = ["wipe_tower_x", "wipe_tower_y"];
    if keys.iter().all(|key| number(now, &new, key).is_some()) {
        return None;
    }
    let (first, moved) = (old.placements.first()?, new.placements.first()?);
    let at: Vec<f64> = (0..2)
        .map(|axis| Some(number(before, &old, keys[axis])? + moved.transform.0[9 + axis] - first.transform.0[9 + axis]))
        .collect::<Option<_>>()?;
    Some(slicer_layout::move_tower(now, &new, [at[0], at[1]]))
}

fn leaves_towers_alone(command: &Command) -> bool {
    matches!(command, Command::RenamePlate { .. } | Command::AcceptWarning { .. } | Command::SetPurge { .. } | Command::SetFeederPlaces { .. } | Command::SetPrintable { printable: false, .. })
}

pub fn kept_clear(editor: &Editor, machines: &[Machine], mut batch: Batch) -> Batch {
    if batch.commands.iter().all(leaves_towers_alone) {
        return batch;
    }
    let Ok(draft) = editor.dry_run(&batch) else { return batch };
    let is_shape_kept = batch.commands.iter().all(|command| matches!(command, Command::SetTransforms { .. } | Command::ChangeSettings { .. }));
    for plate in &draft.document.plates {
        let before = editor.document().plates.iter().find(|before| before.id == plate.id);
        if is_shape_kept && before.is_some_and(|before| before.placements == plate.placements && before.settings.process == plate.settings.process) {
            continue;
        }
        batch.commands.extend(settle_tower(&draft.document, machines, &plate.id).ok().flatten());
    }
    batch
}
