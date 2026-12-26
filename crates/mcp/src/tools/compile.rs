use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use serde_json::{Value, json};
use slicer_editor::{Batch, Command, Draft, EditError, Item, ObjectTarget, Origin, PieceTarget, PlateTarget, Revision};
use slicer_model::{
    ColorId, Document, Machine, MachineId, Object, ObjectId, PaletteSlot, Placement, PlacementId, Plate, PlateId, SlotIndex,
    UnitId,
};

use crate::answer::Answer;
use crate::bounds::Measures;
use crate::knowledge::Knowledge;
use crate::messages::edit_error;
use crate::prices::{Cents, PriceFor};
use crate::printer::{PrinterRefusal, printer_change};
use crate::profiles::printer_catalog;
use crate::text::fail;
use crate::workspace::Tab;

pub struct State {
    pub document: Document,
    pub names: BTreeMap<String, Item>,
}

pub struct Compiler<'a> {
    pub tab: &'a mut Tab,
    pub machines: &'a [Machine],
    pub measures: &'a mut Measures,
    pub knowledge: &'static Knowledge,
    pub label: String,
    pub base: Revision,
    pub origin: Origin,
    pub commands: Vec<Command>,
    pub prices: Vec<(PriceFor, Option<Cents>)>,
    pub operation: usize,
    pub notes: BTreeSet<&'static str>,
    pub printers: Vec<Value>,
    pub replaced: Vec<Value>,
    pub models: Vec<crate::changed::NewModel>,
    pub unmeasured: Option<super::strength::Wanted>,
    pub made: super::cut::MadeBefore,
    pub unmade: Option<super::cut::Making>,
    pub checks: Vec<crate::checks::OpenCheck>,
    pub warnings: BTreeMap<PlateId, Vec<crate::outside::FoundWarning>>,
    owners: Vec<usize>,
    cached: Option<(usize, Rc<State>)>,
}

pub fn plate_target(id: &PlateId) -> PlateTarget {
    id.clone().into()
}

pub fn piece_target(id: &PlacementId) -> PieceTarget {
    id.clone().into()
}

pub fn object_target(id: &ObjectId) -> ObjectTarget {
    id.clone().into()
}

impl State {
    pub fn plate(&self, id: &PlateId) -> Option<&Plate> {
        self.document.plates.iter().find(|plate| plate.id == *id)
    }

    pub fn placed(&self) -> impl Iterator<Item = (&Plate, &Placement)> {
        self.document.plates.iter().flat_map(|plate| plate.placements.iter().map(move |placement| (plate, placement)))
    }

    pub fn copies<'a>(&'a self, object: &'a ObjectId) -> impl Iterator<Item = (&'a Plate, &'a Placement)> {
        self.placed().filter(move |(_, placement)| placement.object == *object)
    }

    pub fn piece(&self, id: &PlacementId) -> Option<(Option<&Plate>, &Placement)> {
        let placed = self.placed().map(|(plate, placement)| (Some(plate), placement));
        placed
            .chain(self.document.unplaced.iter().map(|placement| (None, placement)))
            .find(|(_, placement)| placement.id == *id)
    }

    pub fn unit_of(&self, object: &ObjectId) -> Option<&UnitId> {
        let has = |unit: &&slicer_model::Unit| unit.members.iter().any(|member| member.object == *object);
        self.document.units.values().find(has).map(|unit| &unit.id)
    }
}

impl<'a> Compiler<'a> {
    pub fn new(
        tab: &'a mut Tab,
        machines: &'a [Machine],
        measures: &'a mut Measures,
        label: String,
        base: Revision,
    ) -> Self {
        Self {
            tab,
            machines,
            measures,
            knowledge: Knowledge::standard(),
            label,
            base,
            origin: Origin::Claude,
            commands: Vec::new(),
            prices: Vec::new(),
            operation: 0,
            notes: BTreeSet::new(),
            printers: Vec::new(),
            replaced: Vec::new(),
            models: Vec::new(),
            unmeasured: None,
            checks: Vec::new(),
            made: super::cut::MadeBefore::new(),
            unmade: None,
            warnings: BTreeMap::new(),
            owners: Vec::new(),
            cached: None,
        }
    }

    pub fn push(&mut self, command: Command) {
        self.commands.push(command);
        self.owners.push(self.operation);
        self.cached = None;
    }

    pub fn pop(&mut self) {
        self.commands.pop();
        self.owners.pop();
        self.cached = None;
    }

    pub fn batch(&self) -> Batch {
        Batch::new(self.origin, self.label.clone(), self.commands.clone()).based_on(self.base)
    }

    pub fn attempt(&self) -> Result<Draft, EditError> {
        self.tab.editor.dry_run(&self.batch())
    }

    pub fn explain(&mut self, error: &EditError) -> Answer {
        let operation = error.command.and_then(|command| self.owners.get(command).copied());
        edit_error(error, operation, &mut self.tab.aliases)
    }

    pub fn state(&mut self) -> Result<Rc<State>, Answer> {
        if let Some((count, state)) = &self.cached
            && *count == self.commands.len()
        {
            return Ok(state.clone());
        }
        let state = if self.commands.is_empty() {
            State { document: self.tab.editor.document().clone(), names: BTreeMap::new() }
        } else {
            let draft = self.attempt().map_err(|error| self.explain(&error))?;
            State { document: draft.document, names: draft.outcome.names }
        };
        let state = Rc::new(state);
        self.cached = Some((self.commands.len(), state.clone()));
        Ok(state)
    }

    pub fn missing(&mut self, name: &str) -> Answer {
        let shown: String = name.chars().take(60).collect();
        let document = self.tab.editor.document();
        let plates: Vec<Item> = document.plates.iter().map(|plate| Item::Plate(plate.id.clone())).collect();
        let objects: Vec<Item> = document.objects.keys().cloned().map(Item::Object).collect();
        let valid: Vec<String> =
            plates.iter().take(10).chain(objects.iter().take(10)).map(|item| self.tab.aliases.name(item)).collect();
        fail!("not_found.item", item = shown).with("fix", json!({"valid": valid})).with("op", self.operation)
    }

    pub fn wrong(&self, name: &str) -> Answer {
        fail!("wrong_item", item = name).with("op", self.operation)
    }

    pub fn find(&mut self, name: &str) -> Result<Item, Answer> {
        let state = self.state()?;
        let found = state.names.get(name).or_else(|| self.tab.aliases.item(name)).cloned();
        let document = &state.document;
        let exists = |item: &Item| match item {
            Item::Plate(id) => state.plate(id).is_some(),
            Item::Unit(id) => document.units.contains_key(id),
            Item::Object(id) => document.objects.contains_key(id),
            Item::Piece(id) => state.piece(id).is_some(),
            Item::Part(object, part) => {
                document.objects.get(object).is_some_and(|object| object.parts.iter().any(|known| known.id == *part))
            }
            _ => false,
        };
        found.filter(exists).ok_or_else(|| self.missing(name))
    }

    pub fn plate(&mut self, name: &str) -> Result<PlateId, Answer> {
        match self.find(name)? {
            Item::Plate(id) => Ok(id),
            _ => Err(self.wrong(name)),
        }
    }

    pub fn current_plate(&mut self) -> Result<PlateId, Answer> {
        let state = self.state()?;
        let selected = self.tab.selected.iter().find_map(|item| match item {
            Item::Plate(id) => state.plate(id).map(|plate| plate.id.clone()),
            _ => None,
        });
        selected
            .or_else(|| state.document.plates.first().map(|plate| plate.id.clone()))
            .ok_or_else(|| fail!("last_plate"))
    }

    pub fn objects(&mut self, names: &[String]) -> Result<Vec<ObjectId>, Answer> {
        let mut objects: Vec<ObjectId> = Vec::new();
        for name in names {
            let item = self.find(name)?;
            let state = self.state()?;
            let found: Vec<ObjectId> = match &item {
                Item::Object(id) => vec![id.clone()],
                Item::Piece(id) => state.piece(id).map(|(_, placement)| placement.object.clone()).into_iter().collect(),
                Item::Unit(id) => {
                    let members = state.document.units.get(id).map(|unit| &unit.members);
                    members.into_iter().flatten().map(|member| member.object.clone()).collect()
                }
                _ => return Err(self.wrong(name)),
            };
            objects.extend(found);
        }
        let mut seen = BTreeSet::new();
        objects.retain(|object| seen.insert(object.clone()));
        Ok(objects)
    }

    pub fn pieces(&mut self, names: &[String]) -> Result<Vec<PlacementId>, Answer> {
        let mut pieces: Vec<PlacementId> = Vec::new();
        for name in names {
            match self.find(name)? {
                Item::Piece(id) => pieces.push(id),
                Item::Plate(_) | Item::Part(..) => return Err(self.wrong(name)),
                _ => {
                    let objects = self.objects(std::slice::from_ref(name))?;
                    let state = self.state()?;
                    let copies = state.placed().filter(|(_, placement)| objects.contains(&placement.object));
                    pieces.extend(copies.map(|(_, placement)| placement.id.clone()));
                }
            }
        }
        let mut seen = BTreeSet::new();
        pieces.retain(|piece| seen.insert(piece.clone()));
        Ok(pieces)
    }

    pub fn printer(&mut self, plate: &PlateId, machine: &MachineId) -> Result<(), Answer> {
        let state = self.state()?;
        let catalog = printer_catalog().ok();
        match printer_change(&state.document, plate, machine, self.machines, catalog, self.measures) {
            Ok(change) => {
                let name = self.tab.aliases.plate(plate);
                self.printers.push(change.describe(&name));
                change.commands.into_iter().for_each(|command| self.push(command));
                Ok(())
            }
            Err(PrinterRefusal::NoSuchPlate) => Err(self.missing("")),
            Err(PrinterRefusal::NoSuchMachine) => {
                let known: Vec<&String> = self.machines.iter().map(|machine| &machine.id.0).collect();
                let fix = json!({"machines_that_fit": known});
                Err(fail!("unknown_machine", machine = machine.0).with("fix", fix).with("op", self.operation))
            }
            Err(PrinterRefusal::TooManyColors { colors, places }) => {
                self.push(Command::SetMachine { plate: plate_target(plate), machine: Some(machine.clone()) });
                self.state()?;
                self.pop();
                let name = self.tab.aliases.plate(plate);
                let answer = fail!("too_many_colors", plate = name, count = colors, machine = machine.0, places = places);
                Err(answer.with("op", self.operation))
            }
        }
    }

    pub fn slot(&self, plate: &Plate, number: u32) -> Result<SlotIndex, Answer> {
        let count = plate.settings.palette.len();
        let slot = usize::try_from(number).ok().and_then(|number| number.checked_sub(1)).filter(|slot| *slot < count);
        let slot = slot.and_then(|slot| u8::try_from(slot).ok()).map(SlotIndex);
        slot.ok_or_else(|| {
            fail!("no_such_color", color = number, plate = plate.label, count = count).with("op", self.operation)
        })
    }

    pub fn color_of_slot(&mut self, object: &Object, plate: &PlateId, slot: SlotIndex) -> Result<ColorId, Answer> {
        let state = self.state()?;
        let on_plate = state.copies(&object.id).find(|(own, _)| own.id == *plate);
        let Some((_, reference)) = on_plate else { return Err(fail!("edit_refused").with("op", self.operation)) };
        if let Some((color, _)) = reference.color_map.iter().find(|(_, mapped)| **mapped == slot) {
            return Ok(*color);
        }
        let used =
            state.copies(&object.id).flat_map(|(_, placement)| placement.color_map.keys()).map(|color| color.0).max();
        let next = used.unwrap_or(0).max(object.color.0).checked_add(1).filter(|next| *next <= 32);
        let Some(next) = next else { return Err(fail!("too_many_palette_colors", maximum = 32)) };
        let mut plates = BTreeSet::new();
        for (own, placement) in state.copies(&object.id) {
            if !plates.insert(own.id.clone()) {
                continue;
            }
            if usize::from(slot.0) >= own.settings.palette.len() {
                return Err(self.slot(own, u32::from(slot.0) + 1).err().unwrap_or_else(|| fail!("edit_refused")));
            }
            let colors = BTreeMap::from([(ColorId(next), slot)]);
            self.push(Command::SetColorMap { piece: piece_target(&placement.id), colors });
        }
        Ok(ColorId(next))
    }

    pub fn bring_colors(
        &mut self,
        from: &Plate,
        placement: &Placement,
        to: &PlateId,
    ) -> Result<Option<BTreeMap<ColorId, SlotIndex>>, Answer> {
        let state = self.state()?;
        let Some(target) = state.plate(to) else { return Err(self.missing("")) };
        if target.placements.iter().any(|other| other.object == placement.object) {
            return Ok(None);
        }
        let mut palette: Vec<PaletteSlot> = target.settings.palette.clone();
        let mut map = BTreeMap::new();
        for (color, slot) in &placement.color_map {
            let Some(wanted) = from.settings.palette.get(usize::from(slot.0)) else { continue };
            let same = |own: &PaletteSlot| own.color == wanted.color && own.filament == wanted.filament;
            let position = palette.iter().position(same).unwrap_or_else(|| {
                let slot = PaletteSlot { feeder_place: None, ..wanted.clone() };
                palette.push(slot.clone());
                self.push(Command::AddColor { plate: plate_target(to), slot });
                palette.len() - 1
            });
            map.insert(*color, SlotIndex(u8::try_from(position).unwrap_or(u8::MAX)));
        }
        Ok(Some(map))
    }
}
