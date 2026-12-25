mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;
use std::sync::Arc;

use common::*;
use slicer_editor::*;
use slicer_model::shared::{Shared, with_shared};
use slicer_model::*;

struct Generator {
    random: Random,
    names: Vec<String>,
}

impl Generator {
    fn plate(&mut self, document: &Document) -> PlateTarget {
        if self.random.chance(15)
            && let Some(name) = self.random.pick(&self.names)
        {
            return PlateTarget::New(name.clone());
        }
        if self.random.chance(1) {
            return plate_id("p777").into();
        }
        self.random.pick(&document.plates).expect("plate").id.clone().into()
    }

    fn piece(&mut self, document: &Document) -> PieceTarget {
        let on_plates = document.plates.iter().flat_map(|plate| &plate.placements);
        let pieces: Vec<_> = on_plates.chain(&document.unplaced).map(|placement| placement.id.clone()).collect();
        self.random.pick(&pieces).cloned().unwrap_or(piece_id("s777")).into()
    }

    fn object_and_part(&mut self, document: &Document) -> (ObjectTarget, PartTarget) {
        let objects: Vec<&Object> = document.objects.values().collect();
        let Some(object) = self.random.pick(&objects) else {
            return (ObjectId("o777".into()).into(), PartId("t777".into()).into());
        };
        let part = self.random.pick(&object.parts).expect("part");
        (object.id.clone().into(), part.id.clone().into())
    }

    fn slot(&mut self) -> SlotIndex {
        SlotIndex(self.random.below(8) as u8)
    }

    fn palette_slot(&mut self) -> PaletteSlot {
        let mut slot = slot(*self.random.pick(&COLORS).expect("color"));
        slot.feeder_place = self.random.chance(30).then(|| self.random.below(7) as u8);
        slot
    }

    fn color_map(&mut self) -> BTreeMap<ColorId, SlotIndex> {
        let limit = if self.random.chance(60) { 2 } else { 7 };
        (1..=4).map(|color| (ColorId(color), SlotIndex(self.random.below(limit) as u8))).collect()
    }

    fn exact_colors(
        &mut self,
        document: &Document,
        matches: impl Fn(&Placement) -> bool,
    ) -> BTreeMap<ColorId, SlotIndex> {
        let map = self.color_map();
        let found = all(document).find(|placement| matches(placement)).filter(|_| self.random.chance(90));
        let Some(found) = found else { return map };
        found.color_map.keys().map(|color| (*color, map.get(color).copied().unwrap_or(SlotIndex(0)))).collect()
    }

    fn modifier_color(&mut self, document: &Document) -> Command {
        let parts = document.objects.values().flat_map(|object| object.parts.iter().map(move |part| (object, part)));
        let modifiers: Vec<_> = parts.filter(|(_, part)| part.kind == PartKind::Modifier).collect();
        let (object, part) = match self.random.pick(&modifiers) {
            Some((object, part)) => (object.id.clone(), part.id.clone()),
            None => (ObjectId("o777".into()), PartId("t777".into())),
        };
        let color = self.random.chance(85).then(|| ColorId(1 + self.random.below(5) as u8));
        Command::SetPartColor { object: object.into(), part: part.into(), color }
    }

    fn part_kind(&mut self) -> PartKind {
        let kinds = [PartKind::Normal, PartKind::Negative, PartKind::Modifier, PartKind::SupportBlocker];
        kinds[self.random.below(kinds.len())].clone()
    }

    fn shelf(&mut self, document: &Document) -> Vec<PaletteSlot> {
        let mut shelf = document.shelf.clone();
        match self.random.below(3) {
            0 => shelf.push(slot(COLORS[self.random.below(8)])),
            1 if !shelf.is_empty() => drop(shelf.remove(self.random.below(shelf.len()))),
            _ => shelf.iter_mut().take(1).for_each(|filament| filament.color = COLORS[self.random.below(8)]),
        }
        shelf
    }

    fn moved(&mut self, from: Option<&Transform>) -> Transform {
        let Some(from) = from.filter(|_| self.random.chance(95)) else { return self.transform() };
        let angle = if self.random.chance(50) { 0.0 } else { self.random.below(360) as f64 };
        let mut moved = turn(from, angle);
        moved.0[9] = self.random.below(200) as f64;
        moved.0[10] = self.random.below(200) as f64;
        moved
    }

    fn transform_of(&mut self, document: &Document, matches: impl Fn(&Placement) -> bool) -> Transform {
        let from = all(document).find(|placement| matches(placement)).map(|placement| placement.transform.clone());
        self.moved(from.as_ref())
    }

    fn piece_transform(&mut self, document: &Document, piece: &PieceTarget) -> Transform {
        self.transform_of(document, |placement| PieceTarget::Existing(placement.id.clone()) == *piece)
    }

    fn object_transform(&mut self, document: &Document, object: &ObjectTarget) -> Transform {
        self.transform_of(document, |placement| ObjectTarget::Existing(placement.object.clone()) == *object)
    }

    fn linear_change(&mut self) -> [f64; 9] {
        let size = [0.5, 0.8, 1.25, 2.0][self.random.below(4)];
        let (sine, cosine) = (self.random.below(360) as f64).to_radians().sin_cos();
        match self.random.below(4) {
            0 => [size, 0.0, 0.0, 0.0, size, 0.0, 0.0, 0.0, size],
            1 => [size, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0 / size],
            2 => [1.0, 0.0, 0.0, 0.0, cosine, sine, 0.0, -sine, cosine],
            _ => [cosine, 0.0, sine, 0.0, 1.0, 0.0, -sine, 0.0, cosine],
        }
    }

    fn unit(&mut self, document: &Document) -> Unit {
        let units: Vec<&Unit> = document.units.values().collect();
        let missing = Unit { id: UnitId("u777".into()), members: Vec::new(), count: 0, full: None, loose: Default::default(), full_plates: Default::default() };
        self.random.pick(&units).map_or(missing, |unit| (*unit).clone())
    }

    fn positions(&mut self, document: &Document, members: &[UnitMember], count: u32) -> Vec<MemberPositions> {
        let mut positions = Vec::new();
        for member in members {
            let missing = (count * member.quantity.get()).saturating_sub(placed(document, &member.object));
            let missing = if self.random.chance(3) { missing + 1 } else { missing };
            let object = ObjectTarget::Existing(member.object.clone());
            let transforms: Vec<Transform> =
                (0..missing.min(200)).map(|_| self.object_transform(document, &object)).collect();
            let plate = self.random.chance(10).then(|| self.plate(document));
            positions.push(MemberPositions { object, plate, transforms });
        }
        positions
    }

    fn unit_command(&mut self, document: &Document) -> Command {
        let unit = self.unit(document);
        let (object, _) = self.object_and_part(document);
        match self.random.below(7) {
            6 => {
                let member = |member: &UnitMember| ObjectTarget::Existing(member.object.clone());
                let object = self.random.pick(&unit.members).map_or(object, member);
                let transforms = (0..1 + self.random.below(3)).map(|_| self.object_transform(document, &object)).collect();
                let plate = Some(self.plate(document));
                Command::AddLoose { name: self.name("e"), unit: unit.id.into(), positions: vec![MemberPositions { object, plate, transforms }] }
            }
            0..=2 => {
                let count = 1 + self.random.below(6) as u32;
                let positions = self.positions(document, &unit.members, count);
                let count = NonZeroU32::new(count).expect("positive");
                Command::SetUnitCount { name: self.name("m"), unit: unit.id.into(), count, positions }
            }
            3 => {
                let other = self.unit(document);
                let count = unit.count.max(other.count);
                let mut members = unit.members.clone();
                members.extend(other.members.iter().filter(|_| other.id != unit.id).cloned());
                let positions = self.positions(document, &members, count);
                Command::JoinUnits { into: unit.id.into(), units: vec![other.id.into()], positions }
            }
            4 => Command::LeaveUnit { name: self.name("l"), object },
            _ => {
                let quantity = NonZeroU32::new(1 + self.random.below(3) as u32).expect("positive");
                Command::SetMemberQuantity { object, quantity }
            }
        }
    }

    fn transform(&mut self) -> Transform {
        if self.random.chance(1) { Transform([0.0; 12]) } else { at(self.random.below(200) as f64) }
    }

    fn setting(&mut self) -> (Settings, Vec<String>) {
        if self.random.chance(45) {
            let key = ["wall_filament", "brim_filament_id", "support_filament", "enable_support"][self.random.below(4)];
            let limit = if key == "enable_support" { 2 } else { 6 };
            if self.random.chance(20) {
                return (Settings::new(), vec![key.to_owned()]);
            }
            return (Settings::from([(key.to_owned(), one(&self.random.below(limit).to_string()))]), Vec::new());
        }
        let keys = ["layer_height", "brim_width", "brim_type", "temperature", "nozzle", "flow"];
        let known = if self.random.chance(90) { 3 } else { keys.len() };
        let key = keys[self.random.below(known)].to_owned();
        if self.random.chance(25) {
            return (Settings::new(), vec![key]);
        }
        (Settings::from([(key, one(&self.random.below(4).to_string()))]), Vec::new())
    }

    fn name(&mut self, prefix: &str) -> Option<String> {
        self.random.chance(50).then(|| format!("{prefix}{}", self.random.below(40)))
    }

    fn command(&mut self, document: &Document) -> Command {
        let plate = self.plate(document);
        let piece = self.piece(document);
        let (object, part_target) = self.object_and_part(document);
        let at_position = self.random.chance(50).then(|| self.random.below(6));
        match self.random.below(60) {
            0 => Command::AddPlate {
                name: self.name("n"),
                at: at_position,
                label: "new".into(),
                machine: Some(MachineId("kobra_x".into())),
                settings: Box::new(settings(self.random.below(6))),
            },
            1 | 2 => {
                let name = self.name("n");
                self.names.extend(name.clone());
                let with_pieces = self.random.chance(70);
                Command::DuplicatePlate { name, plate, at: at_position, label: "copy".into(), with_pieces }
            }
            3 if self.random.chance(40) => {
                let acceptance = Acceptance { warning: "unused_color".into(), content: self.random.below(4).to_string(), machine: MachineId("kobra_x".into()) };
                Command::AcceptWarning { plate, acceptance, is_accepted: self.random.chance(70) }
            }
            3 => Command::RenamePlate { plate, label: self.random.below(9).to_string() },
            4 => Command::MovePlate { plate, to: self.random.below(6) },
            5 => Command::RemovePlate { plate },
            6 if self.random.chance(30) => {
                Command::ReattachPlate { plate: plate_id("p9"), at: at_position, with_pieces: self.random.chance(50) }
            }
            7 if self.random.chance(20) => Command::DiscardDetached { plate: plate_id("p9") },
            8 | 9 => {
                let machine = self.random.pick(&machines()).map(|machine| machine.id.clone());
                Command::SetMachine { plate, machine: machine.filter(|_| self.random.chance(80)) }
            }
            10 => {
                let (section, name) = match self.random.below(3) {
                    0 => (Section::Printer, "mini"),
                    1 => (Section::Process, "fine"),
                    _ => (Section::Filament(self.slot()), "petg"),
                };
                Command::SetProfile { plate, section, profile: used(name) }
            }
            11..=13 | 56..=59 => {
                let (set, reset) = self.setting();
                Command::ChangeSettings { plate, section: Section::Process, set, reset }
            }
            14 => {
                let set = Settings::from([("temperature".to_owned(), one("215"))]);
                Command::ChangeSettings { plate, section: Section::Filament(self.slot()), set, reset: Vec::new() }
            }
            15 => Command::SetPlateType { plate, plate_type: self.random.below(3).to_string() },
            16 => {
                let volumes = Some(volumes(self.random.below(8)));
                let into_infill = Some(self.random.chance(50));
                Command::SetPurge { plate, change: PurgeChange { volumes, into_infill, ..PurgeChange::default() } }
            }
            17 | 18 => {
                let choices = [
                    Copied::PrinterProfile,
                    Copied::ProcessProfile,
                    Copied::PlateType,
                    Copied::PurgeOptions,
                    Copied::Palette,
                    Copied::Machine,
                    Copied::Settings { section: Section::Process, keys: vec!["layer_height".into()] },
                ];
                let what = vec![self.random.pick(&choices).expect("choice").clone()];
                Command::CopySettings { from: plate, to: vec![self.plate(document)], what }
            }
            19 => {
                let color = self.random.pick(&COLORS).copied();
                Command::ChangeColor { plate, slot: self.slot(), change: SlotChange { color, ..SlotChange::default() } }
            }
            20 => Command::AddColor { plate, slot: self.palette_slot() },
            21 | 22 => {
                let replacement = self.random.chance(60).then(|| self.slot());
                Command::RemoveColor { plate, slot: self.slot(), replacement }
            }
            23 => Command::RemoveUnusedColors { plate },
            24 | 53..=55 => {
                let colors = match &plate {
                    PlateTarget::Existing(id) => {
                        document.plates.iter().find(|it| it.id == *id).map_or(3, |it| it.settings.palette.len())
                    }
                    PlateTarget::New(_) => 4,
                };
                let mut order: Vec<SlotIndex> = (0..colors as u8).map(SlotIndex).collect();
                for index in (1..order.len()).rev() {
                    order.swap(index, self.random.below(index + 1));
                }
                Command::ReorderColors { plate, order }
            }
            25 => Command::MergeColors { plate, into: BTreeMap::from([(self.slot(), self.slot())]) },
            26 => {
                let palette = (0..self.random.below(8)).map(|_| self.palette_slot()).collect();
                Command::SetPalette { plate, palette }
            }
            27 => {
                let place = self.random.chance(80).then(|| self.random.below(7) as u8);
                Command::SetFeederPlaces { plate, places: BTreeMap::from([(self.slot(), place)]) }
            }
            28 => {
                let plate = self.random.chance(85).then_some(plate);
                Command::AddPiece {
                    name: None,
                    plate,
                    transform: self.object_transform(document, &object),
                    color_map: self.exact_colors(document, |it| ObjectTarget::Existing(it.object.clone()) == object),
                    object,
                }
            }
            29 => {
                let transforms = (0..self.random.below(3)).map(|_| self.piece_transform(document, &piece)).collect();
                Command::CopyPiece { name: self.name("c"), piece, transforms }
            }
            30 => Command::RemovePieces { pieces: vec![piece] },
            31 | 32 => {
                let to = self.random.chance(85).then_some(plate);
                let transform = self.random.chance(50).then(|| self.piece_transform(document, &piece));
                let exact = self.random.chance(40);
                let color_map =
                    exact.then(|| self.exact_colors(document, |it| PieceTarget::Existing(it.id.clone()) == piece));
                Command::MovePiece { piece, to, transform, color_map }
            }
            33 => {
                let transform = self.piece_transform(document, &piece);
                Command::SetTransforms { transforms: vec![(piece, transform)] }
            }
            34 => Command::SetPrintable { piece, printable: self.random.chance(50) },
            35 => Command::SetColorMap { piece, colors: self.color_map() },
            36 => {
                let placements = (0..self.random.below(3)).map(|_| self.piece(document)).chain([piece]).collect();
                Command::Separate { name: self.name("u"), placements }
            }
            37 => Command::RenameObject { object, name: self.random.below(9).to_string() },
            38 => Command::SetObjectColor { object, color: ColorId(1 + self.random.below(4) as u8) },
            39 => {
                let (set, reset) = self.setting();
                let part = self.random.chance(50).then_some(part_target);
                Command::ChangeOverrides { object, part, set, reset }
            }
            40 => match self.random.below(6) {
                4 => Command::SetShelf { shelf: self.shelf(document) },
                5 => Command::SetPartKind {
                    object,
                    part: part_target,
                    kind: self.part_kind(),
                    colors: BTreeSet::from([ColorId(1)]),
                },
                0 => Command::AddPart {
                    name: None,
                    object,
                    part: Box::new(Part {
                        kind: self.part_kind(),
                        ..part("ignored", 3.0, Some(2 + self.random.below(7) as u8))
                    }),
                    colors: BTreeSet::new(),
                },
                1 => Command::RemovePart { object, part: part_target },
                2 => {
                    let color = self.random.chance(80).then(|| ColorId(1 + self.random.below(8) as u8));
                    Command::SetPartColor { object, part: part_target, color }
                }
                _ => Command::SetPartTransform { object, part: part_target, transform: self.transform() },
            },
            41 => Command::ReplaceMesh {
                object,
                part: part_target,
                mesh: mesh(self.random.below(9) as f32 + 1.0),
                paint: paint("4"),
                colors: BTreeSet::from([ColorId(1)]),
            },
            42 | 43 => Command::Reshape { object, change: self.linear_change() },
            44 => Command::MatchShapes { piece },
            45 => Command::DuplicatePlateUnlinked { name: self.name("d"), plate, at: at_position, label: "own".into() },
            46..=49 => self.unit_command(document),
            50 => self.modifier_color(document),
            _ => {
                let (text, state) = [("4", 1), ("8", 2), ("0C", 3)][self.random.below(3)];
                let painted = paint(text);
                let declared = if self.random.chance(90) { state } else { 1 + self.random.below(3) as u8 };
                let colors = BTreeSet::from([ColorId(declared)]);
                Command::ApplyPaint { object, part: part_target, paint: painted, colors }
            }
        }
    }

    fn commands(&mut self, document: &Document) -> Vec<Command> {
        if self.random.chance(5) {
            let object = Box::new(object("ignored", vec![part("ignored", 4.0, None)]));
            let plate = Some(self.plate(document));
            return vec![
                Command::AddObject {
                    name: Some("fresh".into()),
                    object,
                    colors: BTreeSet::from([ColorId(1), ColorId(2)]),
                },
                Command::AddPiece {
                    name: None,
                    plate,
                    object: ObjectTarget::New("fresh".into()),
                    transform: self.transform(),
                    color_map: BTreeMap::from([(ColorId(1), SlotIndex(0)), (ColorId(2), SlotIndex(1))]),
                },
            ];
        }
        self.names.clear();
        let count = if self.random.chance(60) { 1 } else { 1 + self.random.below(4) };
        (0..count).map(|_| self.command(document)).collect()
    }
}

fn targets(commands: &[Command]) -> Option<BTreeSet<PlateId>> {
    let mut plates = BTreeSet::new();
    for command in commands {
        let target = match command {
            Command::RenamePlate { plate, .. }
            | Command::AcceptWarning { plate, .. }
            | Command::SetMachine { plate, .. }
            | Command::SetProfile { plate, .. }
            | Command::ChangeSettings { plate, .. }
            | Command::SetPlateType { plate, .. }
            | Command::SetPurge { plate, .. }
            | Command::ChangeColor { plate, .. }
            | Command::AddColor { plate, .. }
            | Command::RemoveColor { plate, .. }
            | Command::RemoveUnusedColors { plate }
            | Command::ReorderColors { plate, .. }
            | Command::MergeColors { plate, .. }
            | Command::SetPalette { plate, .. }
            | Command::SetFeederPlaces { plate, .. } => vec![plate],
            Command::CopySettings { to, .. } => to.iter().collect(),
            Command::DuplicatePlate { .. } => Vec::new(),
            _ => return None,
        };
        for target in target {
            if let PlateTarget::Existing(id) = target {
                plates.insert(id.clone());
            }
        }
    }
    Some(plates)
}

fn edited_object(command: &Command) -> Option<ObjectId> {
    let (Command::RenameObject { object, .. }
    | Command::SetObjectColor { object, .. }
    | Command::ChangeOverrides { object, .. }
    | Command::AddPart { object, .. }
    | Command::RemovePart { object, .. }
    | Command::SetPartColor { object, .. }
    | Command::SetPartTransform { object, .. }
    | Command::ReplaceMesh { object, .. }
    | Command::ApplyPaint { object, .. }
    | Command::Reshape { object, .. }) = command
    else {
        return None;
    };
    let ObjectTarget::Existing(object) = object else { return None };
    Some(object.clone())
}

fn check_object_edit(before: &Document, after: &Document, commands: &[Command], outcome: &Outcome) -> bool {
    let [command] = commands else { return false };
    let Some(edited) = edited_object(command) else { return false };
    for (id, object) in before.objects.iter().filter(|(id, _)| **id != edited) {
        assert!(after.objects[id] == *object);
    }
    let others = |document: &Document| -> Vec<Placement> {
        all(document).filter(|placement| placement.object != edited).cloned().collect()
    };
    assert_eq!(others(before), others(after));
    if !outcome.changed.is_empty() {
        for plate in after.plates.iter().filter(|plate| plate.placements.iter().any(|it| it.object == edited)) {
            assert!(outcome.plates.contains(&plate.id));
            assert!(outcome.changed.contains(&Item::Pieces(plate.id.clone())));
        }
    }
    true
}

fn check_separation(before: &Document, after: &Document, commands: &[Command]) -> bool {
    let [Command::Separate { .. } | Command::DuplicatePlateUnlinked { .. }] = commands else { return false };
    let old: BTreeMap<&PlacementId, &Placement> = all(before).map(|placement| (&placement.id, placement)).collect();
    for placement in all(after) {
        let object = &after.objects[&placement.object];
        let Some(old) = old.get(&placement.id) else { continue };
        let original = &before.objects[&old.object];
        assert_eq!((&old.transform, &old.color_map), (&placement.transform, &placement.color_map));
        assert!(Object { id: original.id.clone(), ..object.clone() } == *original);
        for (part, source) in object.parts.iter().zip(&original.parts) {
            assert!(Arc::ptr_eq(&part.mesh, &source.mesh) && Arc::ptr_eq(&part.paint, &source.paint));
        }
    }
    after.objects.len() > before.objects.len()
}

fn filament_of(document: &Document, id: &PlacementId, color: ColorId) -> Option<(Color, ProfileUse)> {
    let on_plate = |plate: &'_ Plate| plate.placements.iter().any(|placement| placement.id == *id);
    let plate = document.plates.iter().find(|plate| on_plate(plate));
    let filaments = plate.map_or(&document.shelf, |plate| &plate.settings.palette);
    let placement = all(document).find(|placement| placement.id == *id)?;
    let slot = filaments.get(usize::from(placement.color_map.get(&color)?.0))?;
    Some((slot.color, slot.filament.clone()))
}

fn check_moves(before: &Document, after: &Document, commands: &[Command]) -> usize {
    let unplaced = |document: &Document, id: &PlacementId| document.unplaced.iter().any(|it| it.id == *id);
    let filaments = |document: &Document, placement: &Placement| -> Vec<_> {
        placement.color_map.keys().map(|color| filament_of(document, &placement.id, *color)).collect()
    };
    if !commands.iter().any(|command| matches!(command, Command::SetShelf { .. } | Command::SetColorMap { .. })) {
        for placement in before.unplaced.iter().filter(|placement| unplaced(after, &placement.id)) {
            let moved = |command: &Command| matches!(command, Command::MovePiece { color_map: Some(_), .. });
            if !commands.iter().any(moved) && commands.len() == 1 {
                let now = after.unplaced.iter().find(|it| it.id == placement.id).expect("unplaced");
                assert_eq!(filaments(before, now), filaments(after, now));
            }
        }
    }
    let [Command::MovePiece { piece: PieceTarget::Existing(id), to, color_map, .. }] = commands else { return 0 };
    let find = |document: &Document| all(document).find(|placement| placement.id == *id).expect("piece").clone();
    let (old, new) = (find(before), find(after));
    let alone = |target: &PlateId| {
        let plate = before.plates.iter().find(|plate| plate.id == *target);
        plate.is_none_or(|plate| plate.placements.iter().all(|placement| placement.object != old.object))
    };
    if matches!(to, Some(PlateTarget::Existing(target)) if !alone(target)) {
        return 0;
    }
    assert!(old.color_map.keys().all(|color| new.color_map.contains_key(color)));
    let known = |color| all(before).any(|it| it.object == old.object && it.color_map.contains_key(color));
    assert!(new.color_map.keys().all(known));
    if color_map.is_none() {
        assert!(old.color_map.keys().eq(new.color_map.keys()));
        assert_eq!(filaments(before, &old), filaments(after, &new));
    }
    usize::from(unplaced(before, id) != unplaced(after, id))
}

fn check_modifier_color(before: &Document, commands: &[Command], accepted: bool) -> bool {
    let [Command::SetPartColor { object: ObjectTarget::Existing(id), part: PartTarget::Existing(part), color }] =
        commands
    else {
        return false;
    };
    let part = before.objects.get(id).and_then(|object| object.parts.iter().find(|other| other.id == *part));
    if part.is_none_or(|part| part.kind != PartKind::Modifier) {
        return false;
    }
    let is_copy = |placement: &&Placement| placement.object == *id;
    let live = before.plates.iter().flat_map(|plate| &plate.placements).chain(&before.unplaced);
    let live: Vec<&Placement> = live.filter(is_copy).collect();
    let copies = if live.is_empty() { all(before).filter(is_copy).collect() } else { live };
    let is_mapped = |placement: &&Placement| color.is_none_or(|color| placement.color_map.contains_key(&color));
    let mapped = copies.iter().all(is_mapped);
    assert_eq!(accepted, mapped);
    true
}

fn used_colors(object: &Object) -> BTreeSet<ColorId> {
    let mut used = BTreeSet::new();
    for part in &object.parts {
        match part.kind {
            PartKind::Normal => {
                used.insert(part.color.unwrap_or(object.color));
                used.extend(part.paint.color.painted().map(|(_, text)| match text {
                    "4" => ColorId(1),
                    "8" => ColorId(2),
                    "0C" => ColorId(3),
                    other => panic!("{other}"),
                }));
            }
            PartKind::Modifier => used.extend(part.color),
            _ => {}
        }
    }
    for overrides in std::iter::once(&object.overrides).chain(object.parts.iter().map(|part| &part.overrides)) {
        used.extend(NUMBERED.iter().filter_map(|key| named(overrides, key)).map(|color| ColorId(color as u8 + 1)));
    }
    used.extend(&object.reserved_colors);
    used
}

fn check_replaced_colors(before: &Document, after: &Document, commands: &[Command]) -> usize {
    let [command] = commands else { return 0 };
    let may_free = matches!(
        command,
        Command::ApplyPaint { .. }
            | Command::ReplaceMesh { .. }
            | Command::SetObjectColor { .. }
            | Command::SetPartColor { .. }
            | Command::SetPartKind { .. }
            | Command::RemovePart { .. }
            | Command::ChangeOverrides { .. }
    );
    let edited = if let Command::SetPartKind { object: ObjectTarget::Existing(id), .. } = command {
        Some(id.clone())
    } else {
        edited_object(command)
    };
    let Some(id) = edited else { return 0 };
    let (old, new) = (used_colors(&before.objects[&id]), used_colors(&after.objects[&id]));
    let mut dropped = 0;
    for placement in all(before).filter(|placement| placement.object == id) {
        let now = all(after).find(|other| other.id == placement.id).expect("still placed");
        let mut expected = placement.color_map.clone();
        let plate = before.plates.iter().chain(&before.detached);
        let plate = plate.into_iter().find(|plate| plate.placements.iter().any(|it| it.id == placement.id));
        let names = |slot: &SlotIndex| {
            let changes = plate.map(|plate| &plate.settings.process.changes);
            changes.is_some_and(|it| NUMBERED.iter().any(|key| named(it, key) == Some(usize::from(slot.0))))
        };
        expected.retain(|color, slot| !may_free || new.contains(color) || !old.contains(color) || names(slot));
        assert_eq!(now.color_map, expected);
        dropped += placement.color_map.len() - expected.len();
    }
    dropped
}

fn check_numbers(before: &Document, after: &Document, commands: &[Command]) -> usize {
    let [command] = commands else { return 0 };
    let (Command::ReorderColors { plate: PlateTarget::Existing(id), .. }
    | Command::MergeColors { plate: PlateTarget::Existing(id), .. }
    | Command::RemoveColor { plate: PlateTarget::Existing(id), .. }
    | Command::RemoveUnusedColors { plate: PlateTarget::Existing(id) }) = command
    else {
        return 0;
    };
    let redirected = |slot: usize| match command {
        Command::MergeColors { into, .. } => {
            into.get(&SlotIndex(slot as u8)).map_or(slot, |target| usize::from(target.0))
        }
        Command::RemoveColor { slot: removed, replacement: Some(replacement), .. }
            if usize::from(removed.0) == slot =>
        {
            usize::from(replacement.0)
        }
        _ => slot,
    };
    let find = |document: &Document| document.plates.iter().find(|plate| plate.id == *id).expect("plate").clone();
    let (old, new) = (find(before), find(after));
    let mut checked = 0;
    for key in NUMBERED {
        let slot = named(&old.settings.process.changes, key);
        let moved = named(&new.settings.process.changes, key);
        assert_eq!(slot.is_some(), moved.is_some());
        if let (Some(slot), Some(moved)) = (slot, moved) {
            assert_eq!(old.settings.palette[redirected(slot)], new.settings.palette[moved]);
            checked += 1;
        }
    }
    let filaments = |plate: &Plate, slots: Vec<usize>| -> BTreeSet<String> {
        slots.into_iter().map(|slot| format!("{:?}", plate.settings.palette[slot])).collect()
    };
    let reserved = old.reserved_slots.iter().map(|slot| redirected(usize::from(slot.0))).collect();
    let kept = new.reserved_slots.iter().map(|slot| usize::from(slot.0)).collect();
    assert_eq!(filaments(&old, reserved), filaments(&new, kept));
    checked
}

fn check_unit_count(after: &Document, commands: &[Command]) -> bool {
    let [Command::SetUnitCount { unit: UnitTarget::Existing(id), count, .. }] = commands else { return false };
    let unit = &after.units[id];
    assert_eq!(unit.count, count.get());
    for member in &unit.members {
        assert_eq!(placed_in_units(after, unit, &member.object), count.get() * member.quantity.get());
    }
    true
}

fn places(plate: &Plate) -> Option<usize> {
    let machines = machines();
    machines.iter().find(|machine| Some(&machine.id) == plate.machine.as_ref()).map(|machine| machine.places.len())
}

fn check_color_limits(editor: &Editor) {
    for plate in &editor.document().plates {
        let has = |code: &str| {
            editor.problems().iter().any(|problem| match problem {
                Problem::TooManyColors { plate: id, .. } | Problem::UnusedColors { plate: id, .. } => {
                    *id == plate.id && problem.code() == code
                }
                _ => false,
            })
        };
        let palette = &plate.settings.palette;
        let used = used_slots(editor.document(), plate).len();
        let limit = places(plate).unwrap_or(usize::MAX);
        assert_eq!(has("too_many_colors"), used > limit);
        assert_eq!(has("unused_colors"), palette.len() > limit && palette.len() > kept_slots(plate).len());
        assert!(palette.iter().filter_map(|slot| slot.feeder_place).all(|place| usize::from(place) < limit));
    }
}

fn check_chosen_machines(before: &Document, after: &Document) -> usize {
    let mut spare = 0;
    for plate in &after.plates {
        let old = before.plates.iter().find(|old| old.id == plate.id);
        if old.is_some_and(|old| old.machine != plate.machine)
            && let Some(limit) = places(plate)
        {
            assert!(used_slots(after, plate).len() <= limit);
            spare += usize::from(plate.settings.palette.len() > limit);
        }
    }
    spare
}

fn check_color_fixes(editor: &Editor, batch: &Batch, error: &EditError) -> bool {
    let ErrorKind::TooManyColors { plate, colors, places, .. } = &*error.kind else { return false };
    assert!(colors > places && !error.fixes.is_empty());
    for fix in &error.fixes {
        let mut batch = batch.clone();
        match fix {
            Fix::Append(more) => batch.commands.extend(more.iter().cloned()),
            Fix::Replace(other) => {
                let position = error.command.expect("a command chose the machine");
                drop(batch.commands.splice(position..=position, other.iter().cloned()));
            }
            other => panic!("{other:?}"),
        }
        if let Err(next) = editor.dry_run(&batch) {
            let another = matches!(&*next.kind, ErrorKind::TooManyColors { plate: other, .. } if other != plate);
            assert!(another || next.kind.code() == "stale", "{next}");
        }
    }
    true
}

fn check_independence(before: &Document, after: &Document, commands: &[Command]) -> bool {
    let Some(targets) = targets(commands) else { return false };
    assert!(before.objects == after.objects);
    for plate in before.plates.iter().filter(|plate| !targets.contains(&plate.id)) {
        let now = after.plates.iter().find(|other| other.id == plate.id).expect("untouched plate");
        assert_eq!(plate, now);
        assert_eq!(appearance(before, plate), appearance(after, now));
    }
    true
}

#[derive(Default, Debug)]
struct Tally {
    accepted: usize,
    refused: usize,
    independent: usize,
    restored: usize,
    merged: usize,
    spare_slots: usize,
    object_edits: usize,
    separations: usize,
    unit_counts: usize,
    joined: usize,
    shelf_moves: usize,
    modifier_colors: usize,
    dropped_colors: usize,
    renumbered: usize,
    uneven: usize,
    color_fixes: usize,
    codes: BTreeSet<&'static str>,
}

fn moved(editor: &Editor) -> Editor {
    let (text, shapes) = with_shared(Shared::default(), || serde_json::to_vec(editor).expect("written"));
    let shapes = Shared::from_bytes(&shapes.to_bytes()).expect("shapes");
    let mut moved: Editor = with_shared(shapes, || serde_json::from_slice(&text).expect("read")).0;
    assert_eq!(moved.document(), editor.document());
    assert_eq!((moved.revision(), moved.position()), (editor.revision(), editor.position()));
    assert!(moved.undo_steps().eq(editor.undo_steps()) && moved.redo_steps().eq(editor.redo_steps()));
    assert_eq!(moved.changed_since(Revision(0)), editor.changed_since(Revision(0)));
    moved.set_limits(Limits { bytes: usize::MAX, steps: usize::MAX });
    moved
}

fn session(seed: u64, length: usize, tally: &mut Tally) {
    let mut editor = editor();
    editor.set_limits(Limits { bytes: usize::MAX, steps: usize::MAX });
    let initial = editor.document().clone();
    let mut generator = Generator { random: Random::new(seed), names: Vec::new() };
    let mut states = BTreeMap::from([(editor.revision(), initial.clone())]);
    assert_valid(&initial);
    for _ in 0..length {
        if generator.random.chance(3) {
            editor = moved(&editor);
            editor.set_machines(machines());
        }
        if generator.random.chance(3) {
            let other = states.values().nth(generator.random.below(states.len())).expect("a state").clone();
            let (before, is_new) = (editor.document().clone(), other != *editor.document());
            let step = editor.adopt(other.clone(), Origin::Person, "from the disk");
            assert_eq!((step.is_some(), editor.document()), (is_new, &other));
            if let Some(step) = step {
                assert!(editor.is_applied(step.id));
                states.insert(editor.revision(), other.clone());
                editor.undo_latest(Origin::Person).expect("one step");
                assert!(*editor.document() == before && !editor.is_applied(step.id));
                states.insert(editor.revision(), before);
                editor.redo(Origin::Person).expect("one step");
                assert_eq!(*editor.document(), other);
                states.insert(editor.revision(), other);
            }
        }
        let before = editor.document().clone();
        let revision = editor.revision();
        let origin = if generator.random.chance(50) { Origin::Person } else { Origin::Claude };
        let roll = generator.random.below(100);
        let result = if roll < 80 {
            let commands = generator.commands(&before);
            let (text, shapes) = with_shared(Shared::default(), || serde_json::to_vec(&commands).expect("written"));
            assert_eq!(with_shared(shapes, || serde_json::from_slice::<Vec<Command>>(&text).expect("read")).0, commands);
            let mut batch = Batch::new(origin, "step", commands.clone());
            if generator.random.chance(40) {
                batch = batch.in_gesture(GestureId(1 + generator.random.below(2) as u64));
            }
            if generator.random.chance(50) {
                batch = batch.based_on(Revision(revision.0 - (generator.random.below(4) as u64).min(revision.0 - 1)));
            }
            let base = batch.base.unwrap_or(revision);
            let newer: BTreeSet<Item> = editor.changed_since(base).into_iter().map(|change| change.item).collect();
            let draft = editor.dry_run(&batch);
            assert_eq!(*editor.document(), before);
            let steps = editor.undo_steps().count();
            let result = editor.run(batch.clone());
            let is_stale = result.as_ref().is_err_and(|error| error.kind.code() == "stale");
            tally.modifier_colors += usize::from(!is_stale && check_modifier_color(&before, &commands, result.is_ok()));
            match (&draft, &result) {
                (Ok(draft), Ok(outcome)) => {
                    assert_eq!(draft.document, *editor.document());
                    assert_eq!(draft.outcome.created, outcome.created);
                    let shared = |item: &&Item| {
                        matches!(item, Item::PlateOrder | Item::Unplaced | Item::Pieces(_) | Item::Unit(_))
                    };
                    assert!(outcome.changed.iter().filter(|item| !shared(item)).all(|item| !newer.contains(item)));
                    let after = editor.document();
                    tally.object_edits += usize::from(check_object_edit(&before, after, &commands, outcome));
                    tally.separations += usize::from(check_separation(&before, after, &commands));
                    tally.dropped_colors += check_replaced_colors(&before, after, &commands);
                    tally.renumbered += check_numbers(&before, after, &commands);
                    tally.shelf_moves += check_moves(&before, after, &commands);
                    tally.unit_counts += usize::from(check_unit_count(after, &commands));
                    tally.joined += after.units.values().filter(|unit| unit.members.len() > 1).count();
                    tally.uneven += unit_report(after).iter().filter(|unit| unit.complete < unit.count).count();
                    tally.spare_slots += check_chosen_machines(&before, editor.document());
                    tally.independent += usize::from(check_independence(&before, editor.document(), &commands));
                    tally.merged += usize::from(steps > 0 && editor.undo_steps().count() == steps);
                }
                (Err(first), Err(second)) => {
                    assert_eq!(first, second);
                    tally.color_fixes += usize::from(check_color_fixes(&editor, &batch, second));
                }
                other => panic!("{other:?}"),
            }
            result
        } else if roll < 88 {
            let result = editor.undo(origin);
            if let (Origin::Claude, Ok(outcome)) = (origin, &result) {
                assert!(outcome.steps.len() == 1 && outcome.steps[0].origin == Origin::Claude);
            }
            result
        } else if roll < 94 {
            editor.redo(origin)
        } else {
            let target = Revision(1 + generator.random.below(revision.0 as usize) as u64);
            let result = editor.restore(origin, target);
            if result.is_ok() {
                tally.restored += 1;
                assert_eq!(*editor.document(), states[&target]);
            }
            result
        };
        match result {
            Ok(outcome) => {
                tally.accepted += 1;
                let changed: BTreeSet<Item> = outcome.changed.into_iter().collect();
                let differences = differences(&before, editor.document());
                assert!(differences.is_subset(&changed), "{:?}", differences.difference(&changed).collect::<Vec<_>>());
                assert_eq!(outcome.revision, editor.revision());
            }
            Err(error) => {
                tally.refused += 1;
                tally.codes.insert(error.kind.code());
                assert_eq!(*editor.document(), before, "{error}");
                assert_eq!(editor.revision(), revision);
            }
        }
        assert_valid(editor.document());
        assert_linked(editor.document());
        assert_units(editor.document());
        assert!(editor.problems().iter().all(|problem| problem.code() != "copies_differ"));
        check_color_limits(&editor);
        states.insert(editor.revision(), editor.document().clone());
    }
    while editor.redo(Origin::Person).is_ok() {}
    let last = editor.document().clone();
    for _ in 0..2 {
        while editor.undo(Origin::Person).is_ok() {}
        assert_eq!(*editor.document(), initial);
        while editor.redo(Origin::Person).is_ok() {}
        assert_eq!(*editor.document(), last);
    }
}

#[test]
fn long_random_sessions_undo_and_redo_exactly() {
    let mut tally = Tally::default();
    for seed in 0..400 {
        session(seed, 150, &mut tally);
    }
    println!("{tally:?}");
    assert!(tally.accepted > 15_000 && tally.refused > 5_000 && tally.independent > 3_000);
    assert!(tally.object_edits > 1_000 && tally.separations > 200 && tally.unit_counts > 500, "{tally:?}");
    assert!(
        tally.shelf_moves > 100 && tally.modifier_colors > 200 && tally.dropped_colors > 200 && tally.renumbered > 200,
        "{tally:?}"
    );
    assert!(tally.joined > 500 && tally.uneven > 500, "{tally:?}");
    assert!(
        tally.restored > 100 && tally.merged > 100 && tally.spare_slots > 50 && tally.color_fixes > 50,
        "{tally:?}"
    );
}

#[test]
fn history_stays_within_its_memory_limit() {
    let mut random = Random::new(7);
    let mut editor = editor();
    let limit = 200_000;
    editor.set_limits(Limits { bytes: limit, steps: 50 });
    let large = || std::sync::Arc::new(Mesh { vertices: vec![[0.0; 3]; 2_000], triangles: vec![[0, 1, 2]; 1_000] });
    for _ in 0..300 {
        let command = if random.chance(50) {
            Command::ReplaceMesh {
                object: ObjectId("o1".into()).into(),
                part: PartId("t1".into()).into(),
                mesh: large(),
                paint: paint("4"),
                colors: BTreeSet::from([ColorId(1)]),
            }
        } else {
            Command::RenamePlate { plate: plate_id("p1").into(), label: random.next().to_string() }
        };
        editor.run(Batch::new(Origin::Person, "step", vec![command])).expect("accepted");
        if random.chance(20) {
            editor.undo(Origin::Person).expect("latest step");
        }
        assert!(editor.history_memory() <= limit);
        assert!(editor.undo_steps().count() <= 50);
        assert!(editor.undo_steps().count() + editor.redo_steps().count() > 0);
    }
}
