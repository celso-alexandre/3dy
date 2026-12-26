use serde_json::json;
use slicer_editor::{Batch, Command, EditError, Editor, Origin, Outcome, PurgeChange};
use slicer_layout::{Effort, Filling, Outlines, Problem, RoomProblem, Signature, fill, fullest, loose_that_fit, place_loose, signature};
use slicer_model::{Document, Machine, ObjectId, PlateId, UnitId};

use crate::answer::Answer;
use crate::text::{fail, say};
use crate::workspace::{Finish, Step, WindowEvent, Workspace};

fn full_units(document: &Document, machines: &[Machine], outlines: Outlines) -> Vec<(UnitId, Signature)> {
    let full = document.units.values().filter(|unit| unit.full.is_some());
    full.filter_map(|unit| Some((unit.id.clone(), signature(document, machines, outlines, &unit.id)?))).collect()
}

fn keeps_colors(command: &Command) -> bool {
    matches!(
        command,
        Command::SetTransforms { .. }
            | Command::Reshape { .. }
            | Command::MovePiece { to: None, .. }
            | Command::ApplyPaint { .. }
            | Command::SetPrintable { .. }
            | Command::SetColorMap { .. }
            | Command::RenamePlate { .. }
            | Command::AcceptWarning { .. }
            | Command::RemovePieces { .. }
    )
}

fn with_purge(editor: &Editor, mut batch: Batch) -> Batch {
    if batch.commands.iter().all(keeps_colors) {
        return batch;
    }
    let Ok(draft) = editor.dry_run(&batch) else { return batch };
    for plate in &draft.document.plates {
        let is_blank = plate.settings.purge.volumes.iter().flatten().any(|cell| cell.trim().is_empty());
        let before = editor.document().plates.iter().find(|before| before.id == plate.id);
        if !is_blank || before.is_some_and(|before| before.settings.purge == plate.settings.purge) {
            continue;
        }
        let mut settings = plate.settings.clone();
        slicer_threemf::fill_blank_purge(&mut settings, &draft.document.profiles);
        let change = PurgeChange { volumes: Some(settings.purge.volumes), ..PurgeChange::default() };
        batch.commands.push(Command::SetPurge { plate: plate.id.clone().into(), change });
    }
    batch
}

fn with_full_units(editor: &Editor, machines: &[Machine], outlines: Outlines, batch: Batch) -> Batch {
    let mut batch = with_purge(editor, batch);
    let before = full_units(editor.document(), machines, outlines);
    if before.is_empty() {
        return batch;
    }
    let Ok(draft) = editor.dry_run(&batch) else { return batch };
    let after = full_units(&draft.document, machines, outlines);
    for (unit, _) in after.iter().filter(|(unit, now)| before.iter().any(|(known, old)| known == unit && old != now)) {
        let Some(own) = draft.document.units.get(unit) else { continue };
        let (full, on) = (own.full.unwrap_or_default(), own.full_plates.keys().cloned().collect::<Vec<_>>());
        if let Ok(filling) = fill(&draft.document, machines, outlines, unit, &on, full, None, Effort::Quick) {
            batch.commands.extend(filling.commands(&draft.document, Some(full)));
        }
    }
    batch
}

pub(crate) fn refilled(editor: &Editor, machines: &[Machine], outlines: Outlines, batch: Batch) -> Batch {
    crate::tower::kept_clear(editor, machines, with_full_units(editor, machines, outlines, batch))
}

pub(crate) fn fill_step(workspace: &mut Workspace, tab: &str, unit: &UnitId, plate: &PlateId) -> Step {
    let Some(open) = workspace.tabs.iter().find(|open| open.id == tab) else { return Step::Answer(fail!("not_found.tab")) };
    let (document, base) = (open.editor.document().clone(), open.editor.revision());
    let machines = workspace.machines.clone();
    let (tab, unit, plate) = (tab.to_owned(), unit.clone(), plate.clone());
    Step::Work {
        blocks: false,
        run: Box::new(move |_| {
            let filled = fullest(&document, &machines, Outlines, &unit, &[plate], None, Effort::Best);
            let commands = filled.map(|filling| (filling.count, filling.commands(&document, Some(filling.full))));
            Box::new(move |workspace: &mut Workspace| {
                let open = workspace.tabs.iter_mut().find(|open| open.id == tab);
                let count = commands.ok().zip(open).filter(|(_, open)| open.editor.revision() == base).and_then(|((count, commands), open)| {
                    let batch = crate::tower::kept_clear(&open.editor, &machines, Batch::new(Origin::Person, say!("step.fill"), commands));
                    open.editor.run(batch).ok()?;
                    Some(count)
                });
                workspace.tell(WindowEvent::Filled { tab, count });
                Step::Answer(Answer::new(json!({})))
            }) as Finish
        }),
    }
}

pub(crate) fn copy_of(document: &Document, machines: &[Machine]) -> Editor {
    let mut editor = Editor::new(document.clone());
    editor.set_machines(machines.to_vec());
    editor.set_known_settings(crate::knowledge::Knowledge::standard().keys());
    editor
}

pub(crate) fn run_step(workspace: &mut Workspace, tab: &str, batch: Batch) -> Step {
    let Some(open) = workspace.tabs.iter().find(|open| open.id == tab) else { return Step::Answer(fail!("not_found.tab")) };
    let (document, base) = (open.editor.document().clone(), open.editor.revision());
    let (machines, tab) = (workspace.machines.clone(), tab.to_owned());
    Step::Work {
        blocks: false,
        run: Box::new(move |_| {
            let ready = refilled(&copy_of(&document, &machines), &machines, Outlines, batch.clone());
            Box::new(move |workspace: &mut Workspace| {
                let is_same = workspace.tabs.iter().any(|open| open.id == tab && open.editor.revision() == base);
                let result = if is_same {
                    let (before, gesture) = (workspace.before_removal(&tab, &batch), batch.gesture.map(|gesture| gesture.0));
                    let result = workspace.tabs.iter_mut().find(|open| open.id == tab).map(|open| open.editor.run(ready));
                    if let (Some(before), Some(Ok(_))) = (before, &result) {
                        workspace.note_removal(&tab, &before, gesture);
                    }
                    result
                } else {
                    workspace.run(&tab, batch)
                };
                let count = result.and_then(Result::ok).map(|_| 0);
                workspace.tell(WindowEvent::Filled { tab, count });
                Step::Answer(Answer::new(json!({})))
            }) as Finish
        }),
    }
}

pub(crate) fn count_step(workspace: &mut Workspace, tab: &str, (unit, plate): (&UnitId, &PlateId), commands: Vec<Command>, key: String) -> Step {
    let Some(open) = workspace.tabs.iter().find(|open| open.id == tab) else { return Step::Answer(fail!("not_found.tab")) };
    let document = open.editor.document().clone();
    let machines = workspace.machines.clone();
    let (tab, unit, plate) = (tab.to_owned(), unit.clone(), plate.clone());
    Step::Work {
        blocks: false,
        run: Box::new(move |_| {
            let draft = copy_of(&document, &machines).dry_run(&Batch::new(Origin::Person, "", commands));
            let count = draft.ok().and_then(|draft| {
                Some(fullest(&draft.document, &machines, Outlines, &unit, &[plate], None, Effort::Quick).ok()?.count)
            });
            Box::new(move |workspace: &mut Workspace| {
                workspace.tell(WindowEvent::Counted { tab, key, count });
                Step::Answer(Answer::new(json!({})))
            }) as Finish
        }),
    }
}

impl Workspace {
    pub fn run(&mut self, tab: &str, batch: Batch) -> Option<Result<Outcome, EditError>> {
        let (before, gesture) = (self.before_removal(tab, &batch), batch.gesture.map(|gesture| gesture.0));
        let Self { tabs, machines, .. } = self;
        let editor = &mut tabs.iter_mut().find(|open| open.id == tab)?.editor;
        let batch = refilled(editor, machines, Outlines, batch);
        let result = editor.run(batch);
        if let (Some(before), Ok(_)) = (before, &result) {
            self.note_removal(tab, &before, gesture);
        }
        Some(result)
    }

    pub fn filling(&mut self, tab: &str, unit: &UnitId, plate: &PlateId, changes: &[Command]) -> Result<(Document, Filling), Problem> {
        let Self { tabs, machines, .. } = self;
        let editor = &tabs.iter().find(|open| open.id == tab).ok_or(Problem::UnknownUnit)?.editor;
        let document = if changes.is_empty() {
            editor.document().clone()
        } else {
            editor.dry_run(&Batch::new(Origin::Person, "", changes.to_vec())).map_err(|_| Problem::DoesNotFit)?.document
        };
        let filling = fullest(&document, machines, Outlines, unit, std::slice::from_ref(plate), None, Effort::Quick)?;
        Ok((document, filling))
    }

    pub fn count_that_fits(&mut self, tab: &str, unit: &UnitId, plate: &PlateId, changes: &[Command]) -> Option<u32> {
        self.filling(tab, unit, plate, changes).ok().map(|(_, filling)| filling.count)
    }

    pub fn plates_that_change(&self, tab: &str, unit: &UnitId, plate: &PlateId) -> Vec<PlateId> {
        let open = self.tabs.iter().find(|open| open.id == tab);
        open.map_or_else(Vec::new, |open| slicer_layout::plates_of(open.editor.document(), unit, plate))
    }

    pub fn loose_that_fit(&self, tab: &str, unit: &UnitId, plate: &PlateId) -> Result<Vec<(ObjectId, u32)>, RoomProblem> {
        let open = self.tabs.iter().find(|open| open.id == tab).ok_or(Problem::UnknownUnit)?;
        loose_that_fit(open.editor.document(), &self.machines, unit, plate)
    }

    pub fn loose_commands(&self, tab: &str, unit: &UnitId, plate: &PlateId, wanted: &[(ObjectId, u32)]) -> Result<Vec<Command>, RoomProblem> {
        let open = self.tabs.iter().find(|open| open.id == tab).ok_or(Problem::UnknownUnit)?;
        let positions = place_loose(open.editor.document(), &self.machines, plate, wanted)?;
        Ok(vec![Command::AddLoose { name: None, unit: unit.clone().into(), positions }])
    }

    pub fn fill_commands(&mut self, tab: &str, unit: &UnitId, plate: &PlateId) -> Result<Vec<Command>, Problem> {
        let (document, filling) = self.filling(tab, unit, plate, &[])?;
        Ok(filling.commands(&document, Some(filling.full)))
    }
}

fn is_same_print(sliced: &Document, now: &Document, plate: &slicer_model::PlateId) -> bool {
    let own = |document: &Document| {
        let plate = document.plates.iter().find(|own| own.id == *plate)?.clone();
        let mut pieces: Vec<_> = plate.placements.iter().map(|copy| (copy.object.0.clone(), copy.printable, copy.transform.0.map(f64::to_bits), copy.color_map.clone())).collect();
        pieces.sort();
        Some((plate.settings, plate.machine, plate.reserved_slots, pieces))
    };
    let here = now.plates.iter().filter(|own| own.id == *plate).flat_map(|own| &own.placements);
    let has_same_objects = here.map(|copy| &copy.object).all(|id| sliced.objects.get(id) == now.objects.get(id));
    has_same_objects && own(sliced).is_some_and(|sliced| Some(sliced) == own(now))
}

pub(crate) struct Denser {
    pub tab: String,
    pub base: slicer_editor::Revision,
    pub commands: Vec<Command>,
    pub document: Document,
    pub slices: Vec<(slicer_model::PlateId, crate::outside::SliceResult)>,
}

pub(crate) fn denser_step(workspace: &mut Workspace, tab: &str, (unit, plate): (&UnitId, &PlateId), is_quiet: bool) -> Step {
    let Some(open) = workspace.tabs.iter().find(|open| open.id == tab) else { return Step::Answer(fail!("not_found.tab")) };
    let (document, base, source) = (open.editor.document().clone(), open.editor.revision(), open.source());
    let (tab, unit) = (tab.to_owned(), unit.clone());
    let mut kitchen = crate::tools::fill::Kitchen::new(workspace, source, unit.clone(), plate.clone());
    kitchen.is_quiet = is_quiet;
    let known = document.units.get(&unit).map_or(0, |unit| slicer_model::whole_units_on(&document, unit, plate));
    Step::Work {
        blocks: false,
        run: Box::new(move |control| {
            let found = kitchen.densest(&document, known, None, control).ok().flatten();
            Box::new(move |workspace: &mut Workspace| {
                let is_same = workspace.tabs.iter().any(|open| open.id == tab && open.editor.revision() == base);
                let found = found.filter(|_| is_same);
                let count = found.as_ref().map(|found| found.count);
                workspace.denser = found.map(|found| Denser { tab: tab.clone(), base, commands: found.commands, document: found.document, slices: found.slices });
                workspace.tell(WindowEvent::DenserFound { tab, unit, count });
                Step::Answer(Answer::new(json!({})))
            }) as Finish
        }),
    }
}

impl Workspace {
    pub fn use_denser(&mut self, tab: &str) -> Option<Result<Outcome, EditError>> {
        let denser = self.denser.take().filter(|denser| denser.tab == tab)?;
        let open = self.tabs.iter_mut().find(|open| open.id == tab && open.editor.revision() == denser.base)?;
        let result = open.editor.run(Batch::new(Origin::Person, say!("step.fill"), denser.commands));
        if result.is_ok() {
            self.keep_slices(tab, &denser.document, denser.slices);
        }
        Some(result)
    }

    pub fn forget_slices(&mut self, tab: &str, plates: &[slicer_model::PlateId]) {
        self.slices.retain(|(own, plate), _| own != tab || !plates.contains(plate));
    }

    pub fn reuse_slice(&mut self, tab: &str, plate: &slicer_model::PlateId, result: crate::outside::SliceResult) {
        let Some(open) = self.tabs.iter().find(|open| open.id == tab) else { return };
        let (revision, source) = (open.editor.plate_revision(plate), open.source());
        self.slices.insert((tab.to_owned(), plate.clone()), crate::workspace::Sliced { revision, source: source.clone(), result });
        self.tell(WindowEvent::Sliced { tab: tab.to_owned(), plate: plate.clone() });
    }

    pub(crate) fn keep_slices(&mut self, tab: &str, sliced: &Document, slices: Vec<(slicer_model::PlateId, crate::outside::SliceResult)>) {
        let Some(open) = self.tabs.iter().find(|open| open.id == tab) else { return };
        let (now, source) = (open.editor.document(), open.source());
        let kept: Vec<_> = slices.into_iter().filter(|(plate, _)| is_same_print(sliced, now, plate)).map(|(plate, result)| (open.editor.plate_revision(&plate), plate, result)).collect();
        for (revision, plate, result) in kept {
            self.slices.insert((tab.to_owned(), plate.clone()), crate::workspace::Sliced { revision, source: source.clone(), result });
            self.tell(WindowEvent::Sliced { tab: tab.to_owned(), plate });
        }
    }
}
