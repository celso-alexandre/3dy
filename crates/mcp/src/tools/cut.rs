use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use serde_json::Value;
use slicer_editor::{Command, ObjectTarget, Target, UnitTarget, share_shape};
use slicer_import::{Cut, CutProblem, Cutting, Into, Pins, Plane, best_side};
use slicer_model::{ColorId, Document, ObjectId, PlacementId};

use super::compile::{Compiler, piece_target};
use super::{number, text, whole};
use crate::answer::Answer;
use crate::bounds::linear;
use crate::text::{fail, say};

pub const ATTACHMENTS_LEFT: &str = "NOT carried over: height ranges, own layer heights or brim ears that the original piece has in its file. Tell the person";

pub enum Made {
    Cut(Result<Cut, CutProblem>),
    Flat(Vec<Option<Command>>),
    Replace(Result<(slicer_import::Replaced, Option<ObjectId>), slicer_import::ReplaceProblem>),
    Project(Result<slicer_import::ProjectReplaced, slicer_import::ProjectProblem>),
    Picture(Result<slicer_import::PictureReplaced, slicer_import::PictureProblem>),
}

pub type MadeBefore = HashMap<usize, Arc<Made>>;
pub type Making = Box<dyn FnOnce() -> Made + Send>;

pub fn own_names(commands: Vec<Command>, number: impl std::fmt::Display) -> Vec<Command> {
    let own = |name: String| format!("{name} of {number}");
    fn target<Id>(target: Target<Id>, own: impl Fn(String) -> String) -> Target<Id> {
        match target {
            Target::New(name) => Target::New(own(name)),
            existing => existing,
        }
    }
    let piece = |object: ObjectTarget| match object {
        ObjectTarget::New(name) => ObjectTarget::New(own(name)),
        other => other,
    };
    let unit = |unit: UnitTarget| match unit {
        UnitTarget::OfObject(object) => UnitTarget::OfObject(piece(object)),
        other => other,
    };
    let change = |command: Command| match command {
        Command::AddPlate { name, at, label, machine, settings } => {
            Command::AddPlate { name: name.map(own), at, label, machine, settings }
        }
        Command::DuplicatePlate { name, plate, at, label, with_pieces } => {
            Command::DuplicatePlate { name: name.map(own), plate, at, label, with_pieces }
        }
        Command::AddObject { name, object, colors } => Command::AddObject { name: name.map(own), object, colors },
        Command::AddPiece { name, plate, object, transform, color_map } => Command::AddPiece {
            name: name.map(own),
            plate: plate.map(|plate| target(plate, own)),
            object: piece(object),
            transform,
            color_map,
        },
        Command::SetPrintable { piece, printable } => Command::SetPrintable { piece: target(piece, own), printable },
        Command::SetMemberQuantity { object, quantity } => Command::SetMemberQuantity { object: piece(object), quantity },
        Command::JoinUnits { into, units, positions } => {
            Command::JoinUnits { into: unit(into), units: units.into_iter().map(unit).collect(), positions }
        }
        other => other,
    };
    commands.into_iter().map(change).collect()
}

impl Compiler<'_> {
    pub fn import_plates(&mut self, document: &Document) -> Result<(), Answer> {
        let state = self.state()?;
        let catalog = crate::profiles::printer_catalog().ok();
        let machine = state.document.plates.iter().find_map(|plate| plate.machine.as_ref());
        let target = catalog.zip(machine).and_then(|(catalog, machine)| catalog.target(machine));
        let joined = slicer_import::join(&state.document, document, &Into::NewPlates, target, self.machines);
        let joined = joined.map_err(|_| fail!("nothing_to_join").with("op", self.operation))?;
        own_names(joined.commands, self.operation).into_iter().for_each(|command| self.push(command));
        Ok(())
    }

    pub fn lay_flat(&mut self, objects: &[ObjectId]) -> Result<(), Answer> {
        let made = self.made.get(&self.operation).cloned();
        let Some(Made::Flat(found)) = made.as_deref() else {
            let state = self.state()?;
            let first = |id: &ObjectId| state.copies(id).next().map(|(_, placement)| placement.id.clone());
            let (pieces, document) = (objects.iter().map(first).collect::<Vec<_>>(), state.document.clone());
            let side = move |piece: Option<PlacementId>| Some(best_side(&document, &piece?)?.0);
            self.unmade = Some(Box::new(move || Made::Flat(pieces.into_iter().map(side).collect())));
            return Err(fail!("no_flat_side", piece = ""));
        };
        for (id, command) in objects.iter().zip(found) {
            let Some(command) = command.clone() else {
                return Err(fail!("no_flat_side", piece = self.tab.aliases.object(id)).with("op", self.operation));
            };
            self.push(command);
        }
        Ok(())
    }

    pub fn cut(&mut self, operation: &Value) -> Result<(), Answer> {
        let name = text(operation, "piece").unwrap_or_default();
        let id = self.one_object(name)?;
        let state = self.state()?;
        let object = state.document.objects.get(&id).ok_or_else(|| self.missing(name))?;
        let Some((_, placement)) = state.copies(&id).next() else { return Err(self.missing(name)) };
        let bounds = self.measures.piece(object, placement).ok_or_else(|| fail!("invalid_shape"))?;
        let axis = match text(operation, "axis") {
            Some("x") => 0,
            Some("y") => 1,
            _ => 2,
        };
        let mut point = bounds.center();
        point[axis] = number(operation, "at_mm").unwrap_or_default() + if axis == 2 { bounds.low[2] } else { point[axis] };
        let mut normal = [0.0; 3];
        normal[axis] = 1.0;
        let kept = match text(operation, "keep") {
            Some("low") => Some(0),
            Some("high") => Some(1),
            _ => None,
        };
        let pins = whole(operation, "pins").filter(|count| *count > 0 && kept.is_none());
        let cutting = Cutting {
            plane: Plane { point, normal },
            pins: pins.map(|count| Pins { count: count as usize, diameter: None }),
            lay: None,
            names: [say!("part.lower", name = object.name), say!("part.upper", name = object.name), say!("part.pin")],
            new_plate: say!("part.cut_plate"),
        };
        let made = self.made.get(&self.operation).cloned();
        let Some(Made::Cut(cut)) = made.as_deref() else {
            let (document, piece, machines) = (state.document.clone(), placement.id.clone(), self.machines.to_vec());
            self.unmade = Some(Box::new(move || Made::Cut(slicer_import::cut(&document, &piece, &cutting, &machines))));
            return Err(fail!("cut_misses", piece = name));
        };
        if self.tab.source().is_some_and(|source| !source.attachments(object).is_empty()) {
            self.notes.insert(ATTACHMENTS_LEFT);
        }
        let cut = cut.as_ref()
            .map_err(|_| fail!("cut_misses", piece = name).with("op", self.operation))?;
        let Some(kept) = kept else {
            own_names(cut.commands.clone(), self.operation).into_iter().for_each(|command| self.push(command));
            return Ok(());
        };
        let mut half = cut.halves[kept].clone();
        half.name.clone_from(&object.name);
        let is_half = |command: &Command| match command {
            Command::AddObject { object, colors, .. } if object.id == half.id => Some(colors.clone()),
            _ => None,
        };
        let colors: BTreeSet<ColorId> = cut.commands.iter().find_map(is_half).unwrap_or_default();
        let new = format!("{} of {}", half.id.0, self.operation);
        let copies: Vec<_> = state.copies(&id).filter(|(_, own)| share_shape(&own.transform, &placement.transform)).collect();
        self.push(Command::AddObject { name: Some(new.clone()), object: Box::new(half.clone()), colors: colors.clone() });
        self.push(Command::RemovePieces { pieces: copies.iter().map(|(_, own)| piece_target(&own.id)).collect() });
        for (index, (plate, own)) in copies.into_iter().enumerate() {
            let shape = linear(&own.transform);
            let low = |bounds: Option<crate::bounds::Bounds>| bounds.map_or(0.0, |bounds| bounds.low[2]);
            let mut transform = own.transform.clone();
            transform.0[11] += low(self.measures.object(object, &shape)) - low(self.measures.object(&half, &shape));
            let color_map: BTreeMap<_, _> =
                own.color_map.iter().filter(|(color, _)| colors.contains(color)).map(|(color, slot)| (*color, *slot)).collect();
            let copy = format!("{new} copy {index}");
            self.push(Command::AddPiece {
                name: Some(copy.clone()),
                plate: Some(plate.id.clone().into()),
                object: ObjectTarget::New(new.clone()),
                transform,
                color_map,
            });
            if !own.printable {
                self.push(Command::SetPrintable { piece: Target::New(copy), printable: false });
            }
        }
        Ok(())
    }
}
