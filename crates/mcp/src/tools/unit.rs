use std::num::NonZeroU32;

use serde_json::Value;
use slicer_editor::{
    Command, Copied, ErrorKind, MemberPositions, MissingPlacements, UnitTarget, shape_change,
};
use slicer_layout::{Room, RoomProblem, arrange_plate, make_room};
use slicer_model::{ObjectId, Placement, Plate, PlateId, Transform, UnitId};

use super::compile::{Compiler, State, object_target, piece_target, plate_target};
use super::{is_on, number, numbers, text, texts, whole};
use crate::answer::Answer;
use crate::bounds::{Linear, linear, multiply, transform, translation};
use crate::text::fail;

const GAP: f64 = 4.0;
const IDENTITY: Linear = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];

fn turn(degrees: f64) -> Linear {
    let (sine, cosine) = degrees.to_radians().sin_cos();
    [cosine, sine, 0.0, -sine, cosine, 0.0, 0.0, 0.0, 1.0]
}

fn tilt([x, y]: [f64; 2]) -> Linear {
    let (sine, cosine) = x.to_radians().sin_cos();
    let first = [1.0, 0.0, 0.0, 0.0, cosine, sine, 0.0, -sine, cosine];
    let (sine, cosine) = y.to_radians().sin_cos();
    multiply(&first, &[cosine, 0.0, -sine, 0.0, 1.0, 0.0, sine, 0.0, cosine])
}

fn amount(number: u32) -> NonZeroU32 {
    NonZeroU32::new(number).unwrap_or(NonZeroU32::MIN)
}

pub fn plate_words(state: &State, plate: &Plate) -> String {
    if !plate.label.trim().is_empty() {
        return crate::tools::inspect::short(&plate.label);
    }
    let position = state.document.plates.iter().position(|own| own.id == plate.id).unwrap_or(0);
    (position + 1).to_string()
}

fn shape_of(state: &State, object: &ObjectId) -> (Linear, f64) {
    let newest = state.copies(object).last().map(|(_, placement)| placement);
    let unplaced = state.document.unplaced.iter().find(|placement| placement.object == *object);
    newest
        .or(unplaced)
        .map_or((IDENTITY, 0.0), |placement| (linear(&placement.transform), translation(&placement.transform)[2]))
}

impl Compiler<'_> {
    fn room(&mut self, missing: &[MissingPlacements], plate: Option<&PlateId>, gap: Option<f64>) -> Result<Room, Answer> {
        let state = self.state()?;
        let fallback = self.current_plate()?;
        let is_known = |missing: &MissingPlacements| missing.plate.is_some() || state.copies(&missing.object).next().is_some();
        let plate = plate.or(if missing.iter().all(is_known) { None } else { Some(&fallback) });
        let extra = gap.map_or(0.0, |gap| gap - GAP);
        make_room(&state.document, self.machines, missing, plate, extra).map_err(|problem| self.no_room(&state, &problem))
    }

    pub fn loose(&mut self, operation: &Value) -> Result<(), Answer> {
        if !super::is_on(operation, "person_said_yes") {
            return Err(super::files::needs_yes(fail!("needs_yes.loose")).with("op", self.operation));
        }
        let mut wanted: Vec<(ObjectId, u32)> = Vec::new();
        for (name, count) in operation.get("add").and_then(Value::as_object).into_iter().flatten() {
            let count = count.as_u64().and_then(|count| u32::try_from(count).ok()).unwrap_or(1);
            wanted.push((self.one_object(name)?, count));
        }
        let state = self.state()?;
        let first = wanted.first().map(|(object, _)| object.clone()).ok_or_else(|| fail!("bad_arguments").with("op", self.operation))?;
        let unit = state.unit_of(&first).cloned().ok_or_else(|| self.missing(""))?;
        let plate = match text(operation, "plate") {
            Some(plate) => self.plate(plate)?,
            None => state.copies(&first).last().map(|(plate, _)| plate.id.clone()).ok_or_else(|| self.missing(""))?,
        };
        let positions = slicer_layout::place_loose(&state.document, self.machines, &plate, &wanted);
        let positions = positions.map_err(|problem| self.no_room(&state, &problem))?;
        self.push(Command::AddLoose { name: None, unit: unit.into(), positions });
        Ok(())
    }

    fn loose_offer(&mut self, state: &State, object: &ObjectId, plate: &PlateId) -> Value {
        let Some(unit) = state.unit_of(object) else { return Value::Null };
        let found = slicer_layout::loose_that_fit(&state.document, self.machines, unit, plate).unwrap_or_default();
        Value::Object(found.into_iter().map(|(object, count)| (self.tab.aliases.object(&object), count.into())).collect())
    }

    pub fn no_room(&mut self, state: &State, problem: &RoomProblem) -> Answer {
        let answer = match problem {
            RoomProblem::NoRoom(room) => {
                let label = state.plate(&room.plate).map(|plate| plate_words(state, plate)).unwrap_or_default();
                let piece = self.tab.aliases.object(&room.object);
                let answer = fail!("does_not_fit", wanted = room.wanted, free = room.free, plate = label);
                let offer = self.loose_offer(state, &room.object, &room.plate);
                answer.with("piece", piece).with("free_places", room.free).with("loose_that_fit", offer)
            }
            RoomProblem::Layout(problem) => super::fill::refused(problem),
        };
        answer.with("op", self.operation)
    }

    fn with_positions(
        &mut self,
        make: impl Fn(Vec<MemberPositions>) -> Command,
        plate: Option<&PlateId>,
        gap: Option<f64>,
    ) -> Result<(), Answer> {
        self.push(make(Vec::new()));
        let Err(error) = self.attempt() else { return Ok(()) };
        let ErrorKind::PositionsNeeded { missing, .. } = *error.kind else { return Err(self.explain(&error)) };
        self.pop();
        let (commands, positions) = self.room(&missing, plate, gap)?;
        if !commands.is_empty() {
            self.notes.insert("moved the pieces closer together");
        }
        if commands.iter().any(|command| matches!(command, Command::ChangeSettings { .. })) {
            self.notes.insert("moved the purge tower to a corner");
        }
        commands.into_iter().for_each(|command| self.push(command));
        self.push(make(positions));
        Ok(())
    }

    pub fn arrange(&mut self, plate: &PlateId, gap: Option<f64>) -> Result<(), Answer> {
        let state = self.state()?;
        let commands = arrange_plate(&state.document, self.machines, plate, gap.map_or(0.0, |gap| gap - GAP));
        commands.map_err(|problem| self.no_room(&state, &problem))?.into_iter().for_each(|command| self.push(command));
        Ok(())
    }

    pub fn unit(&mut self, operation: &Value) -> Result<(), Answer> {
        let objects = self.objects(&texts(operation, "of"))?;
        let gap = number(operation, "gap_mm");
        let plate = text(operation, "plate").map(|plate| self.plate(plate)).transpose()?;
        for (name, quantity) in operation.get("each").and_then(Value::as_object).into_iter().flatten() {
            let chosen = self.objects(std::slice::from_ref(name))?;
            let [object] = &chosen[..] else { return Err(self.wrong(name)) };
            if !objects.contains(object) {
                return Err(self.wrong(name));
            }
            let quantity = amount(quantity.as_u64().and_then(|quantity| u32::try_from(quantity).ok()).unwrap_or(1));
            self.push(Command::SetMemberQuantity { object: object_target(object), quantity });
        }
        let state = self.state()?;
        let mut units: Vec<UnitId> = Vec::new();
        for unit in objects.iter().filter_map(|object| state.unit_of(object)) {
            if !units.contains(unit) {
                units.push(unit.clone());
            }
        }
        let Some((into, others)) = units.split_first() else { return Err(self.missing("")) };
        let count = whole(operation, "count");
        let set = |unit: &UnitId, count: u32| {
            let unit = unit.clone();
            move |positions: Vec<MemberPositions>| Command::SetUnitCount {
                name: None,
                unit: UnitTarget::Existing(unit.clone()),
                count: amount(count),
                positions,
            }
        };
        if let Some(count) = count.filter(|_| !others.is_empty()) {
            for unit in &units {
                if state.document.units.get(unit).is_some_and(|unit| unit.count > count) {
                    self.with_positions(set(unit, count), plate.as_ref(), gap)?;
                }
            }
        }
        if !others.is_empty() {
            let units: Vec<UnitTarget> = others.iter().cloned().map(UnitTarget::Existing).collect();
            let join = |positions| Command::JoinUnits { into: into.clone().into(), units: units.clone(), positions };
            self.with_positions(join, plate.as_ref(), gap)?;
        }
        if let Some(count) = count {
            self.with_positions(set(into, count), plate.as_ref(), gap)?;
        }
        Ok(())
    }

    pub fn separate(&mut self, operation: &Value) -> Result<(), Answer> {
        let names = texts(operation, "pieces");
        let mut placements = self.pieces(&names)?;
        if let Some(amount) = whole(operation, "amount") {
            let objects = self.objects(&names)?;
            if objects.len() != 1 {
                return Err(self.wrong(&names.join(" ")));
            }
            placements.drain(..placements.len().saturating_sub(amount as usize));
        }
        let placements = placements.iter().map(piece_target).collect();
        self.push(Command::Separate { name: text(operation, "as").map(str::to_owned), placements });
        Ok(())
    }

    pub fn shape(&mut self, operation: &Value) -> Result<(), Answer> {
        if let Some(name) = text(operation, "like") {
            let pieces = self.pieces(&[name.to_owned()])?;
            let [piece] = &pieces[..] else { return Err(self.wrong(name)) };
            self.push(Command::MatchShapes { piece: piece_target(piece) });
        }
        let objects = self.objects(&texts(operation, "of"))?;
        if super::is_on(operation, "flat") {
            self.lay_flat(&objects)?;
        }
        let state = self.state()?;
        let mut change =
            numbers::<3>(operation, "scale").map_or(IDENTITY, |[x, y, z]| [x, 0.0, 0.0, 0.0, y, 0.0, 0.0, 0.0, z]);
        if let Some(degrees) = numbers::<2>(operation, "tilt_deg") {
            change = multiply(&change, &tilt(degrees));
        }
        let wanted = operation.get("size_mm").and_then(|size| Some((text(size, "axis")?, number(size, "mm")?)));
        if let (Some((axis, wanted)), Some(first)) = (wanted, objects.first()) {
            let object = state.document.objects.get(first).ok_or_else(|| self.missing(""))?;
            let shape = multiply(&shape_of(&state, first).0, &change);
            let size = self.measures.object(object, &shape).ok_or_else(|| fail!("invalid_shape"))?.size();
            let current = match axis {
                "x" => size[0],
                "y" => size[1],
                "z" => size[2],
                _ => size.into_iter().fold(0.0, f64::max),
            };
            if !(current.is_finite() && current > 1e-6) {
                return Err(fail!("invalid_shape").with("op", self.operation));
            }
            change = change.map(|value| value * wanted / current);
        }
        if change == IDENTITY {
            return Ok(());
        }
        for object in &objects {
            let from = shape_of(&state, object).0;
            let to = transform(&multiply(&from, &change), [0.0; 3]);
            let change = shape_change(&transform(&from, [0.0; 3]), &to).ok_or_else(|| fail!("invalid_shape"))?;
            self.push(Command::Reshape { object: object_target(object), change });
        }
        Ok(())
    }

    pub fn place(&mut self, operation: &Value) -> Result<(), Answer> {
        let pieces = self.pieces(&texts(operation, "pieces"))?;
        let to = text(operation, "to_plate").map(|plate| self.plate(plate)).transpose()?;
        let center = numbers::<2>(operation, "to_mm");
        if center.is_some() && pieces.len() > 1 {
            return Err(fail!("one_piece_only").with("op", self.operation));
        }
        let [across, along] = numbers::<2>(operation, "move_mm").unwrap_or_default();
        let degrees = number(operation, "turn_deg").unwrap_or(0.0);
        for piece in &pieces {
            let state = self.state()?;
            let Some((plate, placement)) = state.piece(piece) else { return Err(self.missing("")) };
            let mut wanted = self.turned(&state, placement, degrees)?;
            if let Some([x, y]) = center {
                let object = &state.document.objects[&placement.object];
                let moved = Placement { transform: wanted.clone(), ..placement.clone() };
                let middle = self.measures.piece(object, &moved).ok_or_else(|| fail!("invalid_shape"))?.center();
                wanted.0[9] += x - middle[0];
                wanted.0[10] += y - middle[1];
            }
            wanted.0[9] += across;
            wanted.0[10] += along;
            match (&to, plate) {
                (Some(to), from) if from.map(|plate| &plate.id) != Some(to) => {
                    let color_map = match from {
                        Some(from) => self.bring_colors(from, placement, to)?,
                        None => None,
                    };
                    if center.is_none() {
                        let missing = MissingPlacements {
                            object: placement.object.clone(),
                            plate: Some(to.clone()),
                            placements: 1,
                        };
                        let (commands, found) = self.room(&[missing], Some(to), None)?;
                        if !commands.is_empty() {
                            self.notes.insert("moved the pieces closer together");
                        }
                        commands.into_iter().for_each(|command| self.push(command));
                        if let Some(free) = found.first().and_then(|positions| positions.transforms.first()) {
                            wanted = free.clone();
                        }
                    }
                    let transform = Some(wanted);
                    self.push(Command::MovePiece {
                        piece: piece_target(piece),
                        to: Some(plate_target(to)),
                        transform,
                        color_map,
                    });
                }
                _ if wanted != placement.transform => {
                    self.push(Command::SetTransforms { transforms: vec![(piece_target(piece), wanted)] });
                }
                _ => {}
            }
            if operation.get("printable").is_some() {
                self.push(Command::SetPrintable {
                    piece: piece_target(piece),
                    printable: is_on(operation, "printable"),
                });
            }
        }
        Ok(())
    }

    fn turned(&mut self, state: &State, placement: &Placement, degrees: f64) -> Result<Transform, Answer> {
        if degrees == 0.0 {
            return Ok(placement.transform.clone());
        }
        let object = state.document.objects.get(&placement.object).ok_or_else(|| self.missing(""))?;
        let before = self.measures.piece(object, placement).ok_or_else(|| fail!("invalid_shape"))?.center();
        let transform =
            transform(&multiply(&linear(&placement.transform), &turn(degrees)), translation(&placement.transform));
        let moved = Placement { transform, ..placement.clone() };
        let after = self.measures.piece(object, &moved).ok_or_else(|| fail!("invalid_shape"))?.center();
        let mut transform = moved.transform;
        transform.0[9] += before[0] - after[0];
        transform.0[10] += before[1] - after[1];
        Ok(transform)
    }

    pub fn copy_settings(&mut self, operation: &Value) -> Result<(), Answer> {
        let from = self.plate(text(operation, "from").unwrap_or_default())?;
        let to: Vec<PlateId> =
            texts(operation, "to").iter().map(|plate| self.plate(plate)).collect::<Result<_, _>>()?;
        let keys = texts(operation, "keys");
        let what = if keys.is_empty() {
            vec![Copied::ProcessProfile, Copied::PlateType, Copied::PurgeOptions]
        } else {
            vec![Copied::Settings { section: slicer_editor::Section::Process, keys }]
        };
        self.push(Command::CopySettings { from: plate_target(&from), to: to.iter().map(plate_target).collect(), what });
        Ok(())
    }
}
