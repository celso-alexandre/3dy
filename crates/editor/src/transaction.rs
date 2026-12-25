use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use slicer_model::{
    ColorId, Document, Machine, MachineId, Mesh, Object, ObjectId, PaletteSlot, Part, PartId, PartKind, PartPaint,
    Placement, PlacementId, Plate, PlateId, PlateSettings, ProfileKind, ProfileUse, Purge, SettingValue, Settings,
    SlotIndex, Transform, Unit, UnitId, UnitMember,
};

use crate::command::{
    Command, Copied, MemberPositions, ObjectTarget, PartTarget, PurgeChange, Section, SlotChange, Target, UnitTarget,
};
use crate::editor::Created;
use crate::error::{EditError, ErrorKind};
use crate::item::{all_placements, placements};
use crate::palette::{has_same_purge, kept_slots, position, rearrange_purge, same_filament, slot_at, used_slots};
use crate::primitive::Primitive;
use crate::problem::{Fix, fitting_machines, reduce_colors};
use crate::settings::{closest, effective, same_shape};
use crate::shape::{Resting, linear, multiply, nearest, same_shape as same_form, shape_change, with_linear};
use crate::units;
use crate::usage::{
    Usage, names_filament, plate_needs, print_references, printed_base, prints_paint, renumbered, same_as_piece,
};
use crate::{Item, MAXIMUM_COLORS_PER_PLATE};

#[derive(Clone, Debug, Default)]
pub(crate) struct Environment {
    pub machines: Vec<Machine>,
    pub settings: BTreeSet<String>,
}

impl Environment {
    fn find(&self, id: Option<&MachineId>) -> Option<&Machine> {
        id.and_then(|id| self.machines.iter().find(|machine| machine.id == *id))
    }
}

#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Counters {
    plate: u64,
    piece: u64,
    object: u64,
    part: u64,
    unit: u64,
}

const MAXIMUM_SHELF: usize = 255;
const LARGEST_COUNTED: u64 = 1 << 53;

fn next(counter: &mut u64, prefix: &str) -> String {
    *counter += 1;
    format!("{prefix}{counter}")
}

fn count(counter: &mut u64, prefix: &str, identifier: &str) {
    let number = identifier.strip_prefix(prefix).and_then(|digits| digits.parse::<u64>().ok());
    *counter = (*counter).max(number.filter(|number| *number < LARGEST_COUNTED).unwrap_or(0));
}

impl Counters {
    pub fn at_least(self, other: Self) -> Self {
        Self {
            plate: self.plate.max(other.plate),
            piece: self.piece.max(other.piece),
            object: self.object.max(other.object),
            part: self.part.max(other.part),
            unit: self.unit.max(other.unit),
        }
    }

    pub fn of(document: &Document) -> Self {
        let mut counters = Self::default();
        for plate in document.plates.iter().chain(&document.detached) {
            count(&mut counters.plate, "p", &plate.id.0);
        }
        for placement in all_placements(document) {
            count(&mut counters.piece, "s", &placement.id.0);
        }
        for object in document.objects.values() {
            count(&mut counters.object, "o", &object.id.0);
            object.parts.iter().for_each(|part| count(&mut counters.part, "t", &part.id.0));
        }
        document.units.keys().for_each(|unit| count(&mut counters.unit, "u", &unit.0));
        counters
    }

    pub fn plate(&mut self) -> PlateId {
        PlateId(next(&mut self.plate, "p"))
    }

    pub fn piece(&mut self) -> PlacementId {
        PlacementId(next(&mut self.piece, "s"))
    }

    pub fn object(&mut self) -> ObjectId {
        ObjectId(next(&mut self.object, "o"))
    }

    pub fn part(&mut self) -> PartId {
        PartId(next(&mut self.part, "t"))
    }

    pub fn unit(&mut self) -> UnitId {
        UnitId(next(&mut self.unit, "u"))
    }
}

type Step<Value = ()> = Result<Value, EditError>;
type ColorMap = BTreeMap<ColorId, SlotIndex>;

pub(crate) struct Transaction<'a> {
    pub document: &'a mut Document,
    pub undo: Vec<Primitive>,
    pub marks: BTreeSet<Item>,
    pub reads: BTreeSet<Item>,
    pub names: BTreeMap<String, Item>,
    pub created: Vec<Created>,
    pub reshaped: bool,
    units_changed: bool,
    counters: &'a mut Counters,
    environment: &'a Environment,
    left: BTreeSet<ObjectId>,
    added: BTreeMap<ObjectId, (usize, BTreeSet<ColorId>)>,
    chosen: BTreeMap<PlateId, (usize, Target<PlateId>)>,
    command: usize,
    usage: Usage,
    replaced: BTreeMap<ObjectId, BTreeSet<ColorId>>,
}

pub(crate) fn roll_back(document: &mut Document, undo: Vec<Primitive>) {
    for primitive in undo.into_iter().rev() {
        let result = primitive.apply(document);
        debug_assert!(result.is_ok(), "{result:?}");
    }
}

impl<'a> Transaction<'a> {
    pub fn new(document: &'a mut Document, counters: &'a mut Counters, environment: &'a Environment) -> Self {
        Self {
            document,
            undo: Vec::new(),
            marks: BTreeSet::new(),
            reads: BTreeSet::new(),
            names: BTreeMap::new(),
            created: Vec::new(),
            reshaped: false,
            units_changed: false,
            counters,
            environment,
            left: BTreeSet::new(),
            added: BTreeMap::new(),
            chosen: BTreeMap::new(),
            command: 0,
            usage: Usage::default(),
            replaced: BTreeMap::new(),
        }
    }

    pub fn run(&mut self, commands: &[Command]) -> Step {
        for (index, command) in commands.iter().enumerate() {
            self.command = index;
            self.execute(command).map_err(|error| EditError { command: Some(index), ..error })?;
        }
        self.finish(commands)
    }

    fn change(&mut self, primitive: Primitive) -> Step {
        let mut marks = BTreeSet::new();
        primitive.mark(&mut marks);
        let inverse = primitive.apply(self.document).map_err(|item| self.missing(item))?;
        if let Some(inverse) = inverse {
            inverse.mark(&mut marks);
            self.marks.append(&mut marks);
            self.units_changed |= inverse.may_change_units();
            self.undo.push(inverse);
        }
        Ok(())
    }

    fn finish(&mut self, commands: &[Command]) -> Step {
        for (id, (command, target)) in std::mem::take(&mut self.chosen) {
            let Some(plate) = self.document.plates.iter().find(|plate| plate.id == id) else { continue };
            let Some(machine) = self.environment.find(plate.machine.as_ref()) else { continue };
            let (colors, places) = (used_slots(self.document, plate).len(), machine.places.len());
            if colors > places {
                let kind = ErrorKind::TooManyColors { plate: id, machine: machine.id.clone(), colors, places };
                let replaceable = matches!(commands.get(command), Some(Command::SetMachine { .. }));
                let others = fitting_machines(&self.environment.machines, colors).into_iter().map(|machine| {
                    let commands = vec![Command::SetMachine { plate: target.clone(), machine: Some(machine) }];
                    if replaceable { Fix::Replace(commands) } else { Fix::Append(commands) }
                });
                let fixes =
                    others.chain([Fix::Append(vec![reduce_colors(self.document, plate, &target, places)])]).collect();
                return Err(EditError { command: Some(command), kind: Box::new(kind), fixes });
            }
        }
        if !self.left.is_empty() || !self.added.is_empty() {
            self.collect_objects()?;
        }
        self.drop_replaced_colors()?;
        self.settle_units()?;
        self.mark_plates_of_changed_objects();
        let document = &*self.document;
        self.created.retain(|created| exists(document, &created.item));
        self.names.retain(|_, item| exists(document, item));
        Ok(())
    }

    fn collect_objects(&mut self) -> Step {
        let placed: BTreeSet<ObjectId> =
            all_placements(self.document).map(|placement| placement.object.clone()).collect();
        for (object, (command, _)) in &self.added {
            if !placed.contains(object) && !self.left.contains(object) {
                let kind = ErrorKind::ObjectNotPlaced { object: object.clone() };
                return Err(EditError { command: Some(*command), ..kind.into() });
            }
        }
        for object in std::mem::take(&mut self.left) {
            if !placed.contains(&object) && self.document.objects.contains_key(&object) {
                self.change(Primitive::RemoveObject(object))?;
            }
        }
        Ok(())
    }

    fn settle_units(&mut self) -> Step {
        if !std::mem::take(&mut self.units_changed) {
            return Ok(());
        }
        for (id, unit) in units::settle(self.document, self.counters) {
            self.change(Primitive::PutUnit(id, unit.map(Box::new)))?;
        }
        self.units_changed = false;
        Ok(())
    }

    fn mark_plates_of_changed_objects(&mut self) {
        let objects: BTreeSet<&ObjectId> = self
            .marks
            .iter()
            .filter_map(|item| match item {
                Item::Object(id) | Item::Part(id, _) => Some(id),
                _ => None,
            })
            .collect();
        if objects.is_empty() {
            return;
        }
        let shows = |plate: &&Plate| plate.placements.iter().any(|placement| objects.contains(&placement.object));
        let plates: Vec<Item> =
            self.document.plates.iter().filter(shows).map(|plate| Item::Pieces(plate.id.clone())).collect();
        self.marks.extend(plates);
    }

    fn missing(&self, item: Item) -> EditError {
        let valid: Vec<Item> = match &item {
            Item::Piece(_) => {
                placements(self.document).take(20).map(|placement| Item::Piece(placement.id.clone())).collect()
            }
            Item::Unit(_) => self.document.units.keys().take(20).cloned().map(Item::Unit).collect(),
            Item::Object(_) => self.document.objects.keys().take(20).cloned().map(Item::Object).collect(),
            Item::Part(object, _) => self
                .document
                .objects
                .get(object)
                .into_iter()
                .flat_map(|object| object.parts.iter().map(|part| Item::Part(object.id.clone(), part.id.clone())))
                .take(20)
                .collect(),
            _ => self.document.plates.iter().take(20).map(|plate| Item::Plate(plate.id.clone())).collect(),
        };
        EditError::from(ErrorKind::NotFound { item }).with(Fix::UseItem(valid))
    }

    fn named(&self, name: &str) -> Step<Item> {
        self.names.get(name).cloned().ok_or_else(|| {
            ErrorKind::UnknownName { name: name.to_owned(), known: self.names.keys().take(20).cloned().collect() }
                .into()
        })
    }

    fn wrong_name(name: &str, refers_to: Item) -> EditError {
        ErrorKind::WrongName { name: name.to_owned(), refers_to }.into()
    }

    fn register(&mut self, name: &str, item: Item) -> Step {
        if self.names.contains_key(name) {
            return Err(ErrorKind::NameTaken { name: name.to_owned() }.into());
        }
        self.names.insert(name.to_owned(), item);
        Ok(())
    }

    fn create(&mut self, name: Option<String>, item: Item) -> Step {
        if let Some(name) = &name {
            self.register(name, item.clone())?;
        }
        self.created.push(Created { name, item });
        Ok(())
    }

    fn plate_id(&self, target: &Target<PlateId>) -> Step<PlateId> {
        match target {
            Target::Existing(id) => self.plate(id).map(|plate| plate.id.clone()),
            Target::New(name) => match self.named(name)? {
                Item::Plate(id) => self.plate(&id).map(|plate| plate.id.clone()),
                other => Err(Self::wrong_name(name, other)),
            },
        }
    }

    fn plate(&self, id: &PlateId) -> Step<&Plate> {
        self.document.plates.iter().find(|plate| plate.id == *id).ok_or_else(|| self.missing(Item::Plate(id.clone())))
    }

    fn piece_id(&self, target: &Target<PlacementId>) -> Step<PlacementId> {
        match target {
            Target::Existing(id) => self.placement(id).map(|(_, placement)| placement.id.clone()),
            Target::New(name) => match self.named(name)? {
                Item::Piece(id) => self.placement(&id).map(|(_, placement)| placement.id.clone()),
                other => Err(Self::wrong_name(name, other)),
            },
        }
    }

    fn placement(&self, id: &PlacementId) -> Step<(Option<&Plate>, &Placement)> {
        let on_plates = self
            .document
            .plates
            .iter()
            .flat_map(|plate| plate.placements.iter().map(move |placement| (Some(plate), placement)));
        on_plates
            .chain(self.document.unplaced.iter().map(|placement| (None, placement)))
            .find(|(_, placement)| placement.id == *id)
            .ok_or_else(|| self.missing(Item::Piece(id.clone())))
    }

    fn object_id(&self, target: &ObjectTarget) -> Step<ObjectId> {
        let of_piece = |id: &PlacementId| self.placement(id).map(|(_, placement)| placement.object.clone());
        let id = match target {
            ObjectTarget::Existing(id) => id.clone(),
            ObjectTarget::OfPiece(piece) => of_piece(&self.piece_id(piece)?)?,
            ObjectTarget::New(name) => match self.named(name)? {
                Item::Object(id) => id,
                Item::Piece(id) => of_piece(&id)?,
                other => return Err(Self::wrong_name(name, other)),
            },
        };
        self.object(&id).map(|object| object.id.clone())
    }

    fn object(&self, id: &ObjectId) -> Step<&Object> {
        self.document.objects.get(id).ok_or_else(|| self.missing(Item::Object(id.clone())))
    }

    fn part_id(&self, object: &ObjectId, target: &PartTarget) -> Step<PartId> {
        match target {
            Target::Existing(id) => self.part(object, id).map(|part| part.id.clone()),
            Target::New(name) => match self.named(name)? {
                Item::Part(owner, id) if owner == *object => self.part(object, &id).map(|part| part.id.clone()),
                other => Err(Self::wrong_name(name, other)),
            },
        }
    }

    fn part(&self, object: &ObjectId, id: &PartId) -> Step<&Part> {
        self.object(object)?
            .parts
            .iter()
            .find(|part| part.id == *id)
            .ok_or_else(|| self.missing(Item::Part(object.clone(), id.clone())))
    }

    fn resolve_part(&self, object: &ObjectTarget, part: &PartTarget) -> Step<(ObjectId, PartId)> {
        let object = self.object_id(object)?;
        let part = self.part_id(&object, part)?;
        Ok((object, part))
    }

    fn check_machine(&self, id: &MachineId) -> Step {
        if self.environment.find(Some(id)).is_some() {
            return Ok(());
        }
        let known: Vec<_> = self.environment.machines.iter().map(|machine| machine.id.clone()).collect();
        Err(EditError::from(ErrorKind::UnknownMachine { machine: id.clone(), known: known.clone() })
            .with(Fix::UseMachine(known)))
    }

    fn check_profile(&self, used: &ProfileUse, expected: ProfileKind) -> Step {
        let profile = used.profile.clone();
        match self.document.profiles.get(&profile) {
            None => Err(EditError::from(ErrorKind::UnknownProfile { profile }).with(Fix::AddProfileFirst)),
            Some(found) if found.kind != expected => Err(ErrorKind::WrongProfileKind { profile, expected }.into()),
            Some(_) => Ok(()),
        }
    }

    fn check_place(&self, machine: Option<&MachineId>, place: Option<u8>) -> Step {
        match (self.environment.find(machine), place) {
            (Some(machine), Some(place)) if usize::from(place) >= machine.places.len() => {
                Err(ErrorKind::NoSuchPlace { machine: machine.id.clone(), place, places: machine.places.len() }.into())
            }
            _ => Ok(()),
        }
    }

    fn check_palette(
        &self,
        plate: &PlateId,
        machine: Option<&MachineId>,
        old: &[PaletteSlot],
        palette: &[PaletteSlot],
    ) -> Step {
        if palette.len() > MAXIMUM_COLORS_PER_PLATE.max(old.len()) {
            return Err(ErrorKind::TooManyPaletteColors {
                plate: plate.clone(),
                colors: palette.len(),
                maximum: MAXIMUM_COLORS_PER_PLATE,
            }
            .into());
        }
        for (_, slot) in palette.iter().enumerate().filter(|(index, slot)| old.get(*index) != Some(slot)) {
            self.check_profile(&slot.filament, ProfileKind::Filament)?;
            self.check_place(machine, slot.feeder_place)?;
        }
        Ok(())
    }

    fn needed_colors(&self, object: &ObjectId) -> BTreeSet<ColorId> {
        let colors = |placement: &Placement| placement.color_map.keys().copied().collect::<BTreeSet<ColorId>>();
        let is_copy = |placement: &&Placement| placement.object == *object;
        let mut maps = placements(self.document).filter(is_copy).map(colors);
        let detached = || all_placements(self.document).find(is_copy).map(colors);
        match maps.next().or_else(detached) {
            Some(first) => maps.fold(first, |needed, map| needed.intersection(&map).copied().collect()),
            None => self.added.get(object).map(|(_, colors)| colors.clone()).unwrap_or_default(),
        }
    }

    fn unmapped(
        object: &ObjectId,
        piece: Option<&PlacementId>,
        plate: Option<&PlateId>,
        colors: Vec<ColorId>,
    ) -> EditError {
        EditError::from(ErrorKind::UnmappedColors {
            object: object.clone(),
            piece: piece.cloned(),
            plate: plate.cloned(),
            colors: colors.clone(),
        })
        .with(Fix::MapColors { piece: piece.cloned(), colors })
    }

    fn filaments(&self, plate: Option<&PlateId>) -> Step<&[PaletteSlot]> {
        plate.map_or(Ok(&self.document.shelf[..]), |plate| self.plate(plate).map(|plate| &plate.settings.palette[..]))
    }

    fn check_slots(&self, plate: Option<&PlateId>, map: &ColorMap) -> Step {
        let filaments = self.filaments(plate)?.len();
        let Some(slot) = map.values().copied().find(|slot| position(*slot) >= filaments) else { return Ok(()) };
        Err(match plate {
            Some(plate) => ErrorKind::NoSuchSlot { plate: plate.clone(), slot, colors: filaments },
            None => ErrorKind::NoSuchShelfSlot { slot, filaments },
        }
        .into())
    }

    fn check_known_colors(&self, object: &ObjectId, map: &ColorMap) -> Step {
        let placed = || all_placements(self.document).filter(|placement| placement.object == *object);
        let needed = self.needed_colors(object);
        let known = |color: &ColorId| {
            needed.contains(color) || placed().any(|placement| placement.color_map.contains_key(color))
        };
        let colors: Vec<ColorId> = map.keys().filter(|color| !known(color)).copied().collect();
        if colors.is_empty() {
            return Ok(());
        }
        let needed: Vec<ColorId> = needed.into_iter().collect();
        let fix = Fix::MapColors { piece: None, colors: needed.clone() };
        Err(EditError::from(ErrorKind::UnknownColors { object: object.clone(), colors, needed }).with(fix))
    }

    fn check_new_colors(&self, object: &ObjectId, colors: impl IntoIterator<Item = ColorId>) -> Step {
        let colors: BTreeSet<ColorId> = colors.into_iter().filter(|color| color.0 != 0).collect();
        let on_plates = self
            .document
            .plates
            .iter()
            .flat_map(|plate| plate.placements.iter().map(move |placement| (Some(&plate.id), placement)));
        let everywhere = on_plates.chain(self.document.unplaced.iter().map(|placement| (None, placement)));
        let mut is_placed = false;
        for (plate, placement) in everywhere.filter(|(_, placement)| placement.object == *object) {
            is_placed = true;
            let missing: Vec<ColorId> =
                colors.iter().filter(|color| !placement.color_map.contains_key(color)).copied().collect();
            if !missing.is_empty() {
                return Err(Self::unmapped(object, Some(&placement.id), plate, missing));
            }
        }
        for plate in self.document.detached.iter().filter(|_| !is_placed) {
            for placement in plate.placements.iter().filter(|placement| placement.object == *object) {
                let missing: Vec<ColorId> =
                    colors.iter().filter(|color| !placement.color_map.contains_key(color)).copied().collect();
                if !missing.is_empty() {
                    let attach = Command::ReattachPlate { plate: plate.id.clone(), at: None, with_pieces: true };
                    let error = Self::unmapped(object, Some(&placement.id), Some(&plate.id), missing);
                    return Err(EditError { fixes: vec![Fix::Run(vec![attach])], ..error });
                }
            }
        }
        Ok(())
    }

    fn print_colors(
        &mut self,
        object: &ObjectId,
        kind: &PartKind,
        base: Option<ColorId>,
        colors: &BTreeSet<ColorId>,
    ) -> Step {
        let painted = colors.iter().copied().filter(|_| prints_paint(kind));
        let colors: BTreeSet<ColorId> = painted.chain(base).filter(|color| color.0 != 0).collect();
        self.check_new_colors(object, colors.iter().copied())?;
        self.remember_colors(object, &colors);
        Ok(())
    }

    fn replaces_colors(&mut self, object: &ObjectId) -> Step {
        let master = self.document.objects.get(object).ok_or_else(|| self.missing(Item::Object(object.clone())))?;
        let used = self.usage.of(master).colors;
        self.replaced.entry(object.clone()).or_default().extend(used);
        Ok(())
    }

    fn check_accounted(
        &mut self,
        object: &ObjectId,
        kind: &PartKind,
        paint: &Arc<PartPaint>,
        colors: &BTreeSet<ColorId>,
    ) -> Step {
        if !prints_paint(kind) {
            return Ok(());
        }
        let Some(painted) = self.usage.painted(paint) else { return Ok(()) };
        let forgotten: Vec<ColorId> = painted.difference(colors).copied().collect();
        if forgotten.is_empty() {
            return Ok(());
        }
        let fix = Fix::DeclareColors(painted.union(colors).copied().collect());
        Err(EditError::from(ErrorKind::ColorsNotAccounted { object: object.clone(), colors: forgotten }).with(fix))
    }

    fn drop_replaced_colors(&mut self) -> Step {
        for (object, before) in std::mem::take(&mut self.replaced) {
            let Some(master) = self.document.objects.get(&object) else { continue };
            let used = self.usage.of(master);
            let unused: BTreeSet<ColorId> = before.difference(&used.colors).copied().collect();
            if !used.is_certain || unused.is_empty() {
                continue;
            }
            let mut changes = Vec::new();
            let plates = self.document.plates.iter().chain(&self.document.detached);
            let groups = plates
                .map(|plate| (Some(plate), &plate.placements))
                .chain(std::iter::once((None, &self.document.unplaced)));
            for (plate, placements) in groups {
                let mut needs = None;
                for placement in placements.iter().filter(|placement| placement.object == object) {
                    let needs = needs.get_or_insert_with(|| {
                        plate
                            .map(|plate| plate_needs(&self.document.profiles, &plate.settings.process))
                            .map(|needs| needs.into_values().collect::<BTreeSet<SlotIndex>>())
                            .unwrap_or_default()
                    });
                    let mut map = placement.color_map.clone();
                    map.retain(|color, slot| !unused.contains(color) || needs.contains(slot));
                    if map.len() < placement.color_map.len() {
                        changes.push((placement.id.clone(), map));
                    }
                }
            }
            for (piece, map) in changes {
                self.change(Primitive::ColorMap(piece, map))?;
            }
        }
        Ok(())
    }

    fn remember_colors(&mut self, object: &ObjectId, colors: &BTreeSet<ColorId>) {
        if let Some((_, known)) = self.added.get_mut(object) {
            known.extend(colors);
        }
    }

    fn change_uses(&self, used: &ProfileUse, set: &Settings, reset: &[String]) -> Step<ProfileUse> {
        let Some(profile) = self.document.profiles.get(&used.profile) else {
            return Err(
                EditError::from(ErrorKind::UnknownProfile { profile: used.profile.clone() }).with(Fix::AddProfileFirst)
            );
        };
        let extra = &self.environment.settings;
        let mut result = used.clone();
        let unknown =
            |key: &String| !profile.values.contains_key(key) && !extra.contains(key) && !used.changes.contains_key(key);
        if let Some(key) = set.keys().chain(reset).find(|key| unknown(key)) {
            return Err(unknown_setting(key, profile.values.keys().chain(extra)));
        }
        for key in reset {
            result.changes.remove(key);
        }
        for (key, value) in set {
            let frozen = profile.values.get(key);
            if frozen.or_else(|| used.changes.get(key)).is_some_and(|current| !same_shape(current, value)) {
                return Err(ErrorKind::WrongSettingShape { key: key.clone() }.into());
            }
            if frozen == Some(value) {
                result.changes.remove(key);
            } else {
                result.changes.insert(key.clone(), value.clone());
            }
        }
        Ok(result)
    }

    fn set_section(&mut self, id: &PlateId, section: Section, used: ProfileUse) -> Step {
        match section {
            Section::Printer => self.change(Primitive::Printer(id.clone(), used)),
            Section::Process => self.change(Primitive::Process(id.clone(), used)),
            Section::Filament(slot) => {
                self.change_color(id, slot, &SlotChange { filament: Some(used), ..SlotChange::default() })
            }
        }
    }

    fn change_color(&mut self, id: &PlateId, index: SlotIndex, change: &SlotChange) -> Step {
        let plate = self.plate(id)?;
        let mut palette = plate.settings.palette.clone();
        slot(plate, index)?;
        let new = &mut palette[position(index)];
        if let Some(color) = change.color {
            new.color = color;
        }
        if let Some(name) = &change.name {
            new.name.clone_from(name);
        }
        if let Some(filament) = &change.filament {
            self.check_profile(filament, ProfileKind::Filament)?;
            new.filament = filament.clone();
        }
        self.replace_palette(id, palette)
    }

    fn replace_palette(&mut self, id: &PlateId, palette: Vec<PaletteSlot>) -> Step {
        let settings = &self.plate(id)?.settings;
        let sources: Vec<Option<usize>> = palette
            .iter()
            .enumerate()
            .map(|(index, slot)| settings.palette.get(index).filter(|old| has_same_purge(old, slot)).map(|_| index))
            .collect();
        let unchanged = palette.len() == settings.palette.len() && sources.iter().all(Option::is_some);
        let purge = (!unchanged).then(|| rearrange_purge(&settings.purge, &sources));
        self.change(Primitive::Palette(id.clone(), palette))?;
        purge.map_or(Ok(()), |purge| self.change(Primitive::Purge(id.clone(), purge)))
    }

    fn rebuild_palette(
        &mut self,
        id: &PlateId,
        order: &[SlotIndex],
        redirect: &BTreeMap<SlotIndex, SlotIndex>,
    ) -> Step {
        let plate = self.plate(id)?;
        let palette = order.iter().map(|index| slot(plate, *index).cloned()).collect::<Step<Vec<_>>>()?;
        let sources: Vec<Option<usize>> = order.iter().map(|slot| Some(position(*slot))).collect();
        let purge = rearrange_purge(&plate.settings.purge, &sources);
        let places: BTreeMap<SlotIndex, SlotIndex> =
            order.iter().enumerate().map(|(index, slot)| (*slot, slot_at(index))).collect();
        let moved = |(color, slot): (&ColorId, &SlotIndex)| {
            places.get(redirect.get(slot).unwrap_or(slot)).map(|slot| (*color, *slot))
        };
        let maps: Vec<(PlacementId, ColorMap)> = plate
            .placements
            .iter()
            .map(|placement| (placement.id.clone(), placement.color_map.iter().filter_map(moved).collect()))
            .collect();
        let moved = |slot: SlotIndex| places.get(redirect.get(&slot).unwrap_or(&slot)).copied();
        let process = renumbered(&self.document.profiles, &plate.settings.process, moved);
        let reserved = plate.reserved_slots.iter().copied().filter_map(moved).collect();
        self.change(Primitive::Palette(id.clone(), palette))?;
        self.change(Primitive::Purge(id.clone(), purge))?;
        self.change(Primitive::Process(id.clone(), process))?;
        self.change(Primitive::ReservedSlots(id.clone(), reserved))?;
        maps.into_iter().try_for_each(|(placement, map)| self.change(Primitive::ColorMap(placement, map)))
    }

    fn check_new_palette(&self, id: &PlateId, palette: &[PaletteSlot]) -> Step {
        let plate = self.plate(id)?;
        self.check_palette(id, plate.machine.as_ref(), &plate.settings.palette, palette)?;
        let lost = kept_slots(self.document, plate)
            .into_iter()
            .find(|slot| (palette.len()..plate.settings.palette.len()).contains(&position(*slot)));
        lost.map_or(Ok(()), |slot| Err(self.color_in_use(plate, slot)))
    }

    fn color_in_use(&self, plate: &Plate, slot: SlotIndex) -> EditError {
        let users = plate.placements.iter().filter(|placement| placement.color_map.values().any(|used| *used == slot));
        let pieces: Vec<PlacementId> = users.map(|placement| placement.id.clone()).collect();
        let set = same_as_piece(&self.document.profiles, &plate.settings.process, slot);
        let is_reserved = plate.reserved_slots.contains(&slot);
        let only_settings = pieces.is_empty() && !is_reserved;
        let settings = set.keys().cloned().collect();
        let id = plate.id.clone();
        let mut error =
            EditError::from(ErrorKind::ColorInUse { plate: id.clone(), slot, pieces, settings, is_reserved })
                .with(Fix::ReplaceColorWith { plate: id.clone(), slots: slots_where(plate, |other| other != slot) });
        if only_settings {
            let (plate, section) = (Target::Existing(id), Section::Process);
            error = error.with(Fix::Replace(vec![Command::ChangeSettings { plate, section, set, reset: Vec::new() }]));
        }
        error
    }

    fn check_filament_numbers(&self, plate: &PlateId, process: &ProfileUse) -> Step {
        let colors = self.plate(plate)?.settings.palette.len();
        let needs = plate_needs(&self.document.profiles, process);
        match needs.into_values().find(|slot| position(*slot) >= colors) {
            Some(slot) => Err(ErrorKind::NoSuchSlot { plate: plate.clone(), slot, colors }.into()),
            None => Ok(()),
        }
    }

    fn with_own_numbers(&self, source: &Plate, id: &PlateId, process: &ProfileUse) -> Step<ProfileUse> {
        let target = &self.plate(id)?.settings.palette;
        let profiles = &self.document.profiles;
        let find = |slot: SlotIndex| {
            let wanted = source.settings.palette.get(position(slot))?;
            let same = |at: &usize| target.get(*at).is_some_and(|candidate| same_filament(candidate, wanted));
            Some(position(slot)).filter(same).or_else(|| (0..target.len()).find(same)).map(slot_at)
        };
        if let Some((key, slot)) = plate_needs(profiles, process).into_iter().find(|(_, slot)| find(*slot).is_none()) {
            let kind = ErrorKind::NoMatchingFilament { plate: id.clone(), setting: key.to_owned(), slot };
            let wanted = source.settings.palette.get(position(slot));
            let fixes = wanted.map(|wanted| {
                let slot = PaletteSlot { feeder_place: None, ..wanted.clone() };
                Fix::Insert(vec![Command::AddColor { plate: Target::Existing(id.clone()), slot }])
            });
            return Err(EditError { fixes: fixes.into_iter().collect(), ..kind.into() });
        }
        Ok(renumbered(profiles, process, find))
    }

    fn translate_places(&self, palette: &mut [PaletteSlot], from: Option<&MachineId>, to: Option<&MachineId>) {
        let Some(new) = self.environment.find(to).filter(|_| from != to) else { return };
        let old = self.environment.find(from);
        for slot in palette {
            slot.feeder_place = slot.feeder_place.and_then(|place| match old {
                Some(old) => {
                    let name = old.places.get(usize::from(place))?;
                    let place = new.places.iter().position(|candidate| candidate == name)?;
                    u8::try_from(place).ok()
                }
                None => Some(place).filter(|place| usize::from(*place) < new.places.len()),
            });
        }
    }

    fn set_machine(&mut self, target: Target<PlateId>, id: &PlateId, machine: Option<&MachineId>) -> Step {
        machine.map_or(Ok(()), |machine| self.check_machine(machine))?;
        let plate = self.plate(id)?;
        if plate.machine.as_ref() == machine {
            if let Some(chosen) = self.chosen.get_mut(id) {
                *chosen = (self.command, target);
            }
            return Ok(());
        }
        let mut palette = plate.settings.palette.clone();
        self.translate_places(&mut palette, plate.machine.as_ref(), machine);
        self.change(Primitive::Palette(id.clone(), palette))?;
        self.change(Primitive::Machine(id.clone(), machine.cloned()))?;
        self.chosen.insert(id.clone(), (self.command, target));
        Ok(())
    }

    fn copy_settings(&mut self, source: &Plate, target: Target<PlateId>, id: &PlateId, what: &Copied) -> Step {
        match what {
            Copied::PrinterProfile => self.change(Primitive::Printer(id.clone(), source.settings.printer.clone())),
            Copied::ProcessProfile => {
                let process = self.with_own_numbers(source, id, &source.settings.process)?;
                self.change(Primitive::Process(id.clone(), process))
            }
            Copied::PlateType => self.change(Primitive::PlateType(id.clone(), source.settings.plate_type.clone())),
            Copied::PurgeOptions => {
                let volumes = self.plate(id)?.settings.purge.volumes.clone();
                self.change(Primitive::Purge(id.clone(), Purge { volumes, ..source.settings.purge.clone() }))
            }
            Copied::Palette => {
                let mut palette = source.settings.palette.clone();
                let plate = self.plate(id)?;
                self.translate_places(&mut palette, source.machine.as_ref(), plate.machine.as_ref());
                self.check_new_palette(id, &palette)?;
                let volumes = source.settings.purge.volumes.clone();
                let purge = Purge { volumes, ..plate.settings.purge.clone() };
                self.change(Primitive::Palette(id.clone(), palette))?;
                self.change(Primitive::Purge(id.clone(), purge))
            }
            Copied::Machine => self.set_machine(target, id, source.machine.as_ref()),
            Copied::Settings { section, keys } => {
                let mut used = section_of(source, *section)?.clone();
                if *section == Section::Process {
                    let named: ProfileUse = ProfileUse {
                        profile: used.profile.clone(),
                        changes: keys
                            .iter()
                            .filter_map(|key| {
                                Some((key.clone(), effective(&self.document.profiles, &used, key)?.clone()))
                            })
                            .collect(),
                    };
                    used.changes.extend(self.with_own_numbers(source, id, &named)?.changes);
                }
                let used = &used;
                let mut values = Settings::new();
                for key in keys {
                    let Some(value) = effective(&self.document.profiles, used, key) else {
                        let profile = self.document.profiles.get(&used.profile);
                        return Err(unknown_setting(key, profile.into_iter().flat_map(|it| it.values.keys())));
                    };
                    values.insert(key.clone(), value.clone());
                }
                let changed = self.change_uses(section_of(self.plate(id)?, *section)?, &values, &[])?;
                self.set_section(id, *section, changed)
            }
        }
    }

    fn set_purge(&mut self, id: &PlateId, change: &PurgeChange) -> Step {
        let settings = &self.plate(id)?.settings;
        let colors = settings.palette.len();
        let amount = |text: &String| text.trim().parse::<f64>().is_ok_and(|value| value.is_finite() && value >= 0.0);
        let square = |volumes: &Vec<Vec<String>>| {
            volumes.len() == colors && volumes.iter().all(|row| row.len() == colors && row.iter().all(amount))
        };
        if !change.multiplier.as_ref().is_none_or(amount) || !change.volumes.as_ref().is_none_or(square) {
            return Err(ErrorKind::InvalidPurge { plate: id.clone(), colors }.into());
        }
        let old = settings.purge.clone();
        let purge = Purge {
            multiplier: change.multiplier.clone().unwrap_or(old.multiplier),
            volumes: change.volumes.clone().unwrap_or(old.volumes),
            into_infill: change.into_infill.unwrap_or(old.into_infill),
            into_objects: change.into_objects.unwrap_or(old.into_objects),
            into_support: change.into_support.unwrap_or(old.into_support),
        };
        self.change(Primitive::Purge(id.clone(), purge))
    }

    fn check_plate_settings(&self, id: &PlateId, machine: Option<&MachineId>, settings: &PlateSettings) -> Step {
        self.check_profile(&settings.printer, ProfileKind::Printer)?;
        self.check_profile(&settings.process, ProfileKind::Process)?;
        self.check_palette(id, machine, &[], &settings.palette)
    }

    fn insert_plate(&mut self, at: Option<usize>, plate: Plate) -> Step {
        let at = at.unwrap_or(self.document.plates.len());
        self.change(Primitive::InsertPlate(at, Box::new(plate)))
    }

    fn duplicate_plate(
        &mut self,
        name: Option<&String>,
        source: &PlateId,
        at: Option<usize>,
        label: &str,
        with_pieces: bool,
    ) -> Step<Vec<PlacementId>> {
        let mut plate = self.plate(source)?.clone();
        plate.copied_from.insert(0, std::mem::replace(&mut plate.id, self.counters.plate()));
        label.clone_into(&mut plate.label);
        plate.accepted.clear();
        if !with_pieces {
            plate.placements.clear();
        }
        let mut copies = Vec::new();
        let mut loose: Vec<(UnitId, PlacementId)> = Vec::new();
        for placement in &mut plate.placements {
            let id = self.counters.piece();
            let original = std::mem::replace(&mut placement.id, id.clone());
            loose.extend(self.document.units.values().filter(|unit| unit.loose.contains(&original)).map(|unit| (unit.id.clone(), id.clone())));
            copies.push((name.map(|name| format!("{name}/{}", original.0)), id));
        }
        let created = Item::Plate(plate.id.clone());
        let copy = plate.id.clone();
        self.insert_plate(at, plate)?;
        self.create(name.cloned(), created)?;
        let mut pieces = Vec::new();
        for (name, id) in copies {
            pieces.push(id.clone());
            self.create(name, Item::Piece(id))?;
        }
        let is_full = |unit: &&Unit| with_pieces && unit.full.is_some() && unit.full_plates.contains_key(source);
        let full: Vec<Unit> = self.document.units.values().filter(is_full).cloned().collect();
        for mut unit in full {
            let count = unit.full_plates[source];
            unit.full_plates.insert(copy.clone(), count);
            self.put_unit(unit)?;
        }
        for (unit, piece) in loose {
            if let Some(mut unit) = self.document.units.get(&unit).cloned() {
                unit.loose.insert(piece);
                self.put_unit(unit)?;
            }
        }
        Ok(pieces)
    }

    fn detached(&self, id: &PlateId) -> Step<&Plate> {
        self.document.detached.iter().find(|plate| plate.id == *id).ok_or_else(|| {
            let valid = self.document.detached.iter().take(20).map(|plate| Item::Plate(plate.id.clone())).collect();
            EditError::from(ErrorKind::NotFound { item: Item::Plate(id.clone()) }).with(Fix::UseItem(valid))
        })
    }

    fn reattach_plate(&mut self, id: &PlateId, at: Option<usize>, with_pieces: bool) -> Step {
        let mut plate = self.detached(id)?.clone();
        self.check_plate_settings(id, None, &plate.settings)?;
        let placements = std::mem::take(&mut plate.placements);
        self.left.extend(placements.iter().map(|placement| placement.object.clone()));
        self.change(Primitive::RemoveDetached(id.clone()))?;
        self.insert_plate(at, plate)?;
        for placement in placements.into_iter().filter(|_| with_pieces) {
            self.check_slots(Some(id), &placement.color_map)?;
            let needed = self.needed_colors(&placement.object).into_iter();
            let missing: Vec<ColorId> = needed.filter(|color| !placement.color_map.contains_key(color)).collect();
            if !missing.is_empty() {
                return Err(Self::unmapped(&placement.object, Some(&placement.id), Some(id), missing)
                    .with(Fix::Replace(vec![Command::ReattachPlate { plate: id.clone(), at, with_pieces: false }])));
            }
            self.insert_placement(Some(id), placement)?;
        }
        Ok(())
    }

    fn insert_placement(&mut self, plate: Option<&PlateId>, placement: Placement) -> Step {
        let at = match plate {
            Some(id) => self.plate(id)?.placements.len(),
            None => self.document.unplaced.len(),
        };
        self.change(Primitive::InsertPlacement(plate.cloned(), at, Box::new(placement)))
    }

    fn move_piece(
        &mut self,
        id: &PlacementId,
        to: Option<&PlateId>,
        transform: Option<&Transform>,
        color_map: Option<&ColorMap>,
    ) -> Step {
        let (source, placement) = self.placement(id)?;
        let mut moved = placement.clone();
        let source = source.cloned();
        let stays = source.as_ref().map(|plate| &plate.id) == to;
        if let Some(transform) = transform {
            moved.transform = self.fit(&moved.object, Some(id), &[linear(&moved.transform)], transform)?;
        }
        if let Some(colors) = color_map {
            self.check_known_colors(&moved.object, colors)?;
        }
        let linked =
            to.and_then(|target| self.siblings(target, &moved.object).next()).map(|sibling| sibling.color_map.clone());
        let from = source.as_ref().map(|plate| &plate.id);
        let mut left = BTreeSet::new();
        moved.color_map = match (color_map, linked) {
            (Some(colors), _) if stays && to.is_none() => {
                let mut map = moved.color_map.clone();
                map.extend(colors);
                self.check_slots(None, &map)?;
                map
            }
            (None, _) if stays => moved.color_map,
            (Some(colors), _) => {
                let needed = moved.color_map.keys().copied().collect();
                self.assign_colors(to, &moved.object, Some(id), colors, &needed)?
            }
            (None, Some(linked)) => linked,
            (None, None) => {
                if from.is_none() {
                    left.extend(moved.color_map.values().copied());
                }
                self.carry_colors(from, &moved, to)?
            }
        };
        if let Some(target) = to {
            self.reads.insert(Item::Palette(target.clone()));
        }
        if stays {
            self.change(Primitive::PlacementTransform(id.clone(), moved.transform))?;
            return self.change(Primitive::ColorMap(id.clone(), moved.color_map));
        }
        self.change(Primitive::RemovePlacement(id.clone()))?;
        self.take_from_shelf(left)?;
        self.insert_placement(to, moved)
    }

    fn carry_colors(&mut self, from: Option<&PlateId>, placement: &Placement, to: Option<&PlateId>) -> Step<ColorMap> {
        let source = self.filaments(from)?;
        let mut target = self.filaments(to)?.to_vec();
        let before = target.len();
        let may_add = from.is_none() || to.is_none();
        let mut map = ColorMap::new();
        let mut unmatched = Vec::new();
        for (color, slot) in &placement.color_map {
            let wanted = source.get(position(*slot));
            let known = wanted.and_then(|wanted| target.iter().position(|candidate| same_filament(candidate, wanted)));
            match (known, wanted) {
                (Some(at), _) => drop(map.insert(*color, slot_at(at))),
                (None, Some(wanted)) if may_add => {
                    map.insert(*color, slot_at(target.len()));
                    target.push(PaletteSlot { feeder_place: None, ..wanted.clone() });
                }
                _ => unmatched.push(*color),
            }
        }
        if !unmatched.is_empty() {
            let piece = placement.id.clone();
            let kind = match to {
                Some(plate) => {
                    ErrorKind::NoMatchingColor { piece: piece.clone(), plate: plate.clone(), colors: unmatched.clone() }
                }
                None => ErrorKind::UnmappedColors {
                    object: placement.object.clone(),
                    piece: Some(piece.clone()),
                    plate: None,
                    colors: unmatched.clone(),
                },
            };
            return Err(EditError::from(kind).with(Fix::MapColors { piece: Some(piece), colors: unmatched }));
        }
        if target.len() > before {
            match to {
                Some(plate) => {
                    self.check_new_palette(plate, &target)?;
                    self.replace_palette(plate, target)?;
                }
                None if target.len() > MAXIMUM_SHELF => {
                    return Err(ErrorKind::ShelfFull { maximum: MAXIMUM_SHELF }.into());
                }
                None => self.change(Primitive::Shelf(target))?,
            }
        }
        Ok(map)
    }

    fn take_from_shelf(&mut self, mut left: BTreeSet<SlotIndex>) -> Step {
        let used = self.document.unplaced.iter().flat_map(|placement| placement.color_map.values());
        for slot in used {
            left.remove(slot);
        }
        if left.is_empty() {
            return Ok(());
        }
        let kept: Vec<usize> =
            (0..self.document.shelf.len()).filter(|index| !left.contains(&slot_at(*index))).collect();
        let shelf = kept.iter().map(|index| self.document.shelf[*index].clone()).collect();
        self.replace_shelf(shelf, |slot| kept.iter().position(|kept| *kept == position(slot)))
    }

    fn replace_shelf(&mut self, shelf: Vec<PaletteSlot>, moved: impl Fn(SlotIndex) -> Option<usize>) -> Step {
        let renumber = |(color, slot): (&ColorId, &SlotIndex)| (*color, moved(*slot).map_or(*slot, slot_at));
        let maps: Vec<(PlacementId, ColorMap)> = self
            .document
            .unplaced
            .iter()
            .map(|placement| (placement.id.clone(), placement.color_map.iter().map(renumber).collect()))
            .collect();
        self.change(Primitive::Shelf(shelf))?;
        maps.into_iter().try_for_each(|(piece, map)| self.change(Primitive::ColorMap(piece, map)))
    }

    fn set_shelf(&mut self, shelf: &[PaletteSlot]) -> Step {
        let old = self.document.shelf.clone();
        if shelf.len() > MAXIMUM_SHELF.max(old.len()) {
            return Err(ErrorKind::ShelfFull { maximum: MAXIMUM_SHELF }.into());
        }
        for slot in shelf.iter().filter(|slot| !old.contains(slot)) {
            self.check_profile(&slot.filament, ProfileKind::Filament)?;
        }
        if shelf.len() == old.len() {
            return self.change(Primitive::Shelf(shelf.to_vec()));
        }
        let find = |slot: SlotIndex| {
            let wanted = old.get(position(slot))?;
            let same = |at: usize| shelf.get(at).is_some_and(|candidate| same_filament(candidate, wanted));
            Some(position(slot)).filter(|at| same(*at)).or_else(|| (0..shelf.len()).find(|at| same(*at)))
        };
        let used = self.document.unplaced.iter().flat_map(|placement| placement.color_map.values().copied());
        if let Some(slot) = used.into_iter().find(|slot| position(*slot) < old.len() && find(*slot).is_none()) {
            let users = self.document.unplaced.iter();
            let users = users.filter(|placement| placement.color_map.values().any(|used| *used == slot));
            let pieces = users.map(|placement| placement.id.clone()).collect();
            return Err(ErrorKind::ShelfInUse { slot, pieces }.into());
        }
        self.replace_shelf(shelf.to_vec(), find)
    }

    fn siblings(&self, plate: &PlateId, object: &ObjectId) -> impl Iterator<Item = &Placement> {
        let plate = self.document.plates.iter().find(|candidate| candidate.id == *plate);
        plate.into_iter().flat_map(|plate| &plate.placements).filter(move |placement| placement.object == *object)
    }

    fn assign_colors(
        &mut self,
        plate: Option<&PlateId>,
        object: &ObjectId,
        piece: Option<&PlacementId>,
        colors: &ColorMap,
        needed: &BTreeSet<ColorId>,
    ) -> Step<ColorMap> {
        self.check_slots(plate, colors)?;
        self.reads.insert(plate.cloned().map_or(Item::Shelf, Item::Palette));
        let siblings = plate.into_iter().flat_map(|plate| self.siblings(plate, object));
        let maps: Vec<(PlacementId, ColorMap)> = siblings
            .map(|sibling| {
                let mut map = sibling.color_map.clone();
                map.extend(colors);
                (sibling.id.clone(), map)
            })
            .collect();
        let Some((_, shared)) = maps.first().cloned() else {
            let missing: Vec<ColorId> = needed.iter().filter(|color| !colors.contains_key(color)).copied().collect();
            if !missing.is_empty() {
                return Err(Self::unmapped(object, piece, plate, missing));
            }
            return Ok(colors.clone());
        };
        for (sibling, map) in maps {
            self.change(Primitive::ColorMap(sibling, map))?;
        }
        Ok(shared)
    }

    fn shapes(&self, object: &ObjectId) -> Vec<[f64; 9]> {
        let mut shapes: Vec<[f64; 9]> = Vec::new();
        for placement in all_placements(self.document).filter(|placement| placement.object == *object) {
            let shape = linear(&placement.transform);
            if !shapes.iter().any(|known| same_form(known, &shape)) {
                shapes.push(shape);
            }
        }
        shapes
    }

    fn fit(
        &self,
        object: &ObjectId,
        piece: Option<&PlacementId>,
        shapes: &[[f64; 9]],
        wanted: &Transform,
    ) -> Step<Transform> {
        check_transform(wanted)?;
        let Some(first) = shapes.first() else { return Ok(wanted.clone()) };
        let goal = linear(wanted);
        match shapes.iter().find(|shape| same_form(shape, &goal)) {
            Some(shape) => Ok(with_linear(wanted, &nearest(shape, &goal))),
            None => Err(EditError::from(ErrorKind::ShapeDiffers { object: object.clone(), piece: piece.cloned() })
                .with(Fix::UseTransform(with_linear(wanted, &nearest(first, &goal))))),
        }
    }

    fn change_shapes(&mut self, object: &ObjectId, new: impl Fn(&[f64; 9]) -> Option<[f64; 9]>) -> Step {
        let master = self.object(object)?;
        let mut resting = Resting::new(master);
        let mut changes = Vec::new();
        for placement in all_placements(self.document).filter(|placement| placement.object == *object) {
            if let Some(shape) = new(&linear(&placement.transform)) {
                let transform = resting.reshaped(&placement.transform, &shape);
                check_transform(&transform)?;
                changes.push((placement.id.clone(), transform));
            }
        }
        if changes.is_empty() {
            return Ok(());
        }
        for (piece, transform) in changes {
            self.change(Primitive::PlacementTransform(piece, transform))?;
        }
        self.marks.insert(Item::Object(object.clone()));
        self.reshaped = true;
        Ok(())
    }

    fn separate(&mut self, name: Option<&String>, pieces: &[Target<PlacementId>]) -> Step {
        self.settle_units()?;
        let mut chosen: BTreeMap<ObjectId, BTreeSet<PlacementId>> = BTreeMap::new();
        for piece in pieces {
            let id = self.piece_id(piece)?;
            let object = self.placement(&id)?.1.object.clone();
            chosen.entry(object).or_default().insert(id);
        }
        let several = chosen.len() > 1;
        let mut separated = BTreeMap::new();
        for (index, (original, pieces)) in chosen.into_iter().enumerate() {
            let name = name.map(|name| if several { format!("{name}/{}", index + 1) } else { name.clone() });
            let shared = all_placements(self.document)
                .any(|placement| placement.object == original && !pieces.contains(&placement.id));
            if !shared {
                name.map_or(Ok(()), |name| self.register(&name, Item::Object(original)))?;
                continue;
            }
            let mut object = self.object(&original)?.clone();
            object.id = self.counters.object();
            let id = object.id.clone();
            self.change(Primitive::InsertObject(Box::new(object)))?;
            for piece in pieces {
                self.change(Primitive::PlacementObject(piece, id.clone()))?;
            }
            if let Some(replaced) = self.replaced.get(&original).cloned() {
                self.replaced.insert(id.clone(), replaced);
            }
            separated.insert(original, id.clone());
            self.create(name, Item::Object(id))?;
        }
        self.keep_whole_units(&separated)
    }

    fn keep_whole_units(&mut self, separated: &BTreeMap<ObjectId, ObjectId>) -> Step {
        let placed = units::placed(self.document);
        let mut whole = Vec::new();
        for unit in self.document.units.values().filter(|unit| unit.members.len() > 1 || is_multiple(unit)) {
            let copies = |member: &UnitMember| {
                let placed = placed.get(separated.get(&member.object)?).copied()?;
                (placed % member.quantity.get() == 0).then_some(placed / member.quantity.get())
            };
            let counts: BTreeSet<Option<u32>> = unit.members.iter().map(copies).collect();
            if let (1, Some(Some(count))) = (counts.len(), counts.first()) {
                let members = unit.members.iter().filter_map(|member| {
                    let object = separated.get(&member.object)?.clone();
                    Some(UnitMember { object, quantity: member.quantity })
                });
                whole.push((members.collect(), *count));
            }
        }
        for (members, count) in whole {
            let id = self.counters.unit();
            self.change(Primitive::PutUnit(id.clone(), Some(Box::new(Unit { id, members, count, full: None, loose: BTreeSet::new(), full_plates: Default::default() }))))?;
        }
        self.settle_units()
    }

    fn unit_of(&mut self, object: &ObjectId) -> Step<Unit> {
        self.settle_units()?;
        let owns = |unit: &&Unit| unit.members.iter().any(|member| member.object == *object);
        let unit = self.document.units.values().find(owns).cloned();
        let unit = unit.ok_or_else(|| self.missing(Item::Object(object.clone())))?;
        self.reads.insert(Item::Unit(unit.id.clone()));
        Ok(unit)
    }

    fn unit(&mut self, target: &UnitTarget) -> Step<Unit> {
        self.settle_units()?;
        let id = match target {
            UnitTarget::Existing(id) => id.clone(),
            UnitTarget::OfObject(object) => return self.unit_of(&self.object_id(object)?),
            UnitTarget::New(name) => match self.named(name)? {
                Item::Unit(id) => id,
                Item::Object(_) | Item::Piece(_) => {
                    return self.unit_of(&self.object_id(&ObjectTarget::New(name.clone()))?);
                }
                other => return Err(Self::wrong_name(name, other)),
            },
        };
        let unit = self.document.units.get(&id).cloned();
        let unit = unit.ok_or_else(|| self.missing(Item::Unit(id.clone())))?;
        self.reads.insert(Item::Unit(id));
        Ok(unit)
    }

    fn put_unit(&mut self, unit: Unit) -> Step {
        self.change(Primitive::PutUnit(unit.id.clone(), Some(Box::new(unit))))
    }

    fn fill_unit(&mut self, name: Option<&String>, unit: &Unit, count: u32, positions: &[MemberPositions]) -> Step {
        let missing = units::missing_placements(self.document, unit, count);
        self.place_missing(name, unit, missing, positions)
    }

    fn place_missing(
        &mut self,
        name: Option<&String>,
        unit: &Unit,
        missing: Vec<units::MissingPlacements>,
        positions: &[MemberPositions],
    ) -> Step {
        self.place_copies(name, unit, &missing, positions)?;
        self.settle_units()
    }

    fn add_loose(&mut self, name: Option<&String>, unit: &UnitTarget, positions: &[MemberPositions]) -> Step {
        let mut unit = self.unit(unit)?;
        let mut missing: Vec<units::MissingPlacements> = Vec::new();
        for entry in positions {
            let object = self.object_id(&entry.object)?;
            if unit.members.iter().all(|member| member.object != object) {
                return Err(self.missing(Item::Object(object)));
            }
            let placements = u32::try_from(entry.transforms.len()).unwrap_or(u32::MAX);
            match missing.iter_mut().find(|missing| missing.object == object) {
                Some(known) => known.placements = known.placements.saturating_add(placements),
                None => missing.push(units::MissingPlacements { object, plate: None, placements }),
            }
        }
        let added = self.place_copies(name, &unit, &missing, positions)?;
        unit.loose.extend(added);
        unit.full = None;
        unit.full_plates.clear();
        self.put_unit(unit)?;
        self.settle_units()
    }

    fn place_copies(
        &mut self,
        name: Option<&String>,
        unit: &Unit,
        missing: &[units::MissingPlacements],
        positions: &[MemberPositions],
    ) -> Step<Vec<PlacementId>> {
        let mut given = Vec::new();
        let mut amounts: BTreeMap<ObjectId, usize> = BTreeMap::new();
        for entry in positions.iter().filter(|entry| !entry.transforms.is_empty()) {
            let object = self.object_id(&entry.object)?;
            let plate = entry.plate.as_ref().map(|plate| self.plate_id(plate)).transpose()?;
            *amounts.entry(object.clone()).or_default() += entry.transforms.len();
            given.push((object, plate, &entry.transforms));
        }
        let wanted: BTreeMap<ObjectId, usize> =
            missing.iter().map(|missing| (missing.object.clone(), missing.placements as usize)).collect();
        let needed = || {
            EditError::from(ErrorKind::PositionsNeeded { unit: unit.id.clone(), missing: missing.to_vec() })
                .with(Fix::ProvidePositions(missing.to_vec()))
        };
        if amounts != wanted {
            return Err(needed());
        }
        let mut added = Vec::new();
        for (object, plate, transforms) in given {
            let newest = units::newest(self.document, &object, plate.as_ref());
            let plate = plate.or_else(|| newest.first().map(|(plate, _)| (*plate).clone())).ok_or_else(needed)?;
            let color_map = match newest.first() {
                Some((_, placement)) => placement.color_map.clone(),
                None => {
                    let elsewhere = units::newest(self.document, &object, None);
                    let on_plate = elsewhere.first().map(|(plate, placement)| (Some((*plate).clone()), *placement));
                    let unplaced = || self.document.unplaced.iter().find(|placement| placement.object == object);
                    let (source, placement) =
                        on_plate.or_else(|| unplaced().map(|placement| (None, placement))).ok_or_else(needed)?;
                    let placement = placement.clone();
                    self.reads.insert(Item::Palette(plate.clone()));
                    self.carry_colors(source.as_ref(), &placement, Some(&plate))?
                }
            };
            let shapes = self.shapes(&object);
            for transform in transforms {
                let transform = self.fit(&object, None, &shapes, transform)?;
                let id = self.counters.piece();
                let (object, color_map) = (object.clone(), color_map.clone());
                let placement = Placement { id: id.clone(), object, transform, printable: true, color_map };
                self.insert_placement(Some(&plate), placement)?;
                added.push(id.clone());
                self.create(name.map(|name| format!("{name}/{}", added.len())), Item::Piece(id))?;
            }
        }
        Ok(added)
    }

    fn set_unit_count(
        &mut self,
        name: Option<&String>,
        unit: &Unit,
        count: u32,
        positions: &[MemberPositions],
    ) -> Step {
        let unit = &Unit { full: None, full_plates: BTreeMap::new(), ..unit.clone() };
        self.put_unit(unit.clone())?;
        for member in &unit.members {
            let wanted = count as usize * member.quantity.get() as usize;
            self.remove_newest(unit, &member.object, None, wanted)?;
        }
        self.fill_unit(name, unit, count, positions)
    }

    fn remove_newest(&mut self, unit: &Unit, object: &ObjectId, plate: Option<&PlateId>, wanted: usize) -> Step {
        let mut newest = units::newest(self.document, object, plate);
        newest.retain(|(_, placement)| !unit.loose.contains(&placement.id));
        let mut extra = newest.len().saturating_sub(wanted);
        let mut left: BTreeMap<&PlateId, usize> = BTreeMap::new();
        newest.iter().for_each(|(plate, _)| *left.entry(plate).or_default() += 1);
        let mut removed = Vec::new();
        for (plate, placement) in &newest {
            let Some(copies) = left.get_mut(plate).filter(|copies| extra > 0 && **copies > 1) else { continue };
            (*copies, extra) = (*copies - 1, extra - 1);
            removed.push(placement.id.clone());
        }
        if extra > 0
            && let Some((plate, _)) = newest.first()
        {
            let plate = (*plate).clone();
            return Err(ErrorKind::WouldEmptyPlate { unit: unit.id.clone(), plate }.into());
        }
        removed.into_iter().try_for_each(|piece| self.change(Primitive::RemovePlacement(piece)))
    }

    fn set_full(&mut self, unit: Unit, full: Option<slicer_model::Full>, plates: &[PlateId]) -> Step {
        let holds = |plate: &&Plate| plate.placements.iter().any(|placement| unit.members.iter().any(|member| member.object == placement.object));
        let all = || self.document.plates.iter().filter(holds).map(|plate| plate.id.clone()).collect::<Vec<_>>();
        for plate in plates {
            self.plate(plate)?;
        }
        let mut wanted: Vec<PlateId> = unit.full_plates.keys().cloned().chain(plates.iter().cloned()).collect();
        if wanted.is_empty() {
            wanted = all();
        }
        let count = |plate: PlateId| {
            let count = slicer_model::whole_units_on(self.document, &unit, &plate);
            (plate, count)
        };
        let full_plates = if full.is_some() { wanted.into_iter().map(count).collect() } else { BTreeMap::new() };
        self.put_unit(Unit { full, full_plates, ..unit })
    }

    fn set_plate_unit_count(
        &mut self,
        name: Option<&String>,
        unit: &Unit,
        plate: &PlateId,
        count: u32,
        positions: &[MemberPositions],
    ) -> Step {
        let mut full_plates = unit.full_plates.clone();
        full_plates.remove(plate);
        let full = unit.full.filter(|_| !full_plates.is_empty());
        let unit = &Unit { full, full_plates, ..unit.clone() };
        let fewer = units::count_on_plate(self.document, unit, plate).saturating_sub(count);
        let missing = units::missing_on_plate(self.document, unit, plate, count);
        self.put_unit(unit.clone())?;
        for member in &unit.members {
            let quantity = member.quantity.get() as usize;
            if units::placed_on(self.document, &member.object, plate) > 0 {
                self.remove_newest(unit, &member.object, Some(plate), count as usize * quantity)?;
            } else if fewer > 0 {
                let wanted = unit.count.saturating_sub(fewer) as usize * quantity;
                self.remove_newest(unit, &member.object, None, wanted)?;
            }
        }
        self.place_missing(name, unit, missing, positions)
    }

    fn join_units(&mut self, into: &UnitTarget, units: &[UnitTarget], positions: &[MemberPositions]) -> Step {
        let mut joined = self.unit(into)?;
        for target in units {
            let unit = self.unit(target)?;
            if unit.members.iter().all(|member| joined.members.contains(member)) {
                continue;
            }
            joined.count = joined.count.max(unit.count);
            joined.members.extend(unit.members);
            joined.loose.extend(unit.loose);
            joined.full = None;
            joined.full_plates.clear();
            self.change(Primitive::PutUnit(unit.id, None))?;
            self.put_unit(joined.clone())?;
        }
        self.fill_unit(None, &joined, joined.count, positions)
    }

    fn add_object(&mut self, name: Option<&String>, object: &Object, colors: &BTreeSet<ColorId>) -> Step {
        if object.parts.is_empty() {
            return Err(ErrorKind::ObjectWithoutParts.into());
        }
        if colors.is_empty()
            && object.parts.iter().any(|part| printed_base(&part.kind, part.color, object.color).is_some())
        {
            return Err(ErrorKind::ColorsNotDeclared.into());
        }
        let mut object = object.clone();
        object.id = self.counters.object();
        object.source = None;
        object.reserved_colors.clear();
        for part in &mut object.parts {
            check_transform(&part.transform)?;
            check_geometry(&part.mesh, &part.paint)?;
            part.id = self.counters.part();
            part.source = None;
        }
        let id = object.id.clone();
        let parts: Vec<Item> = object.parts.iter().map(|part| Item::Part(id.clone(), part.id.clone())).collect();
        self.added.insert(id.clone(), (self.command, colors.clone()));
        self.change(Primitive::InsertObject(Box::new(object)))?;
        self.create(name.cloned(), Item::Object(id))?;
        for (index, item) in parts.into_iter().enumerate() {
            self.create(name.map(|name| format!("{name}/{}", index + 1)), item)?;
        }
        Ok(())
    }

    fn change_overrides(
        &mut self,
        object: &ObjectTarget,
        part: Option<&PartTarget>,
        set: &Settings,
        reset: &[String],
    ) -> Step {
        let object = self.object_id(object)?;
        let part = part.map(|part| self.part_id(&object, part)).transpose()?;
        let mut overrides = match &part {
            Some(part) => self.part(&object, part)?.overrides.clone(),
            None => self.object(&object)?.overrides.clone(),
        };
        let extra = &self.environment.settings;
        let profiles = || self.document.profiles.values().filter(|profile| profile.kind == ProfileKind::Process);
        let in_profiles = |key: &String| -> Option<&SettingValue> { profiles().find_map(|it| it.values.get(key)) };
        for key in set.keys().chain(reset) {
            if in_profiles(key).is_none() && !extra.contains(key) && !overrides.contains_key(key) {
                return Err(unknown_setting(key, profiles().flat_map(|it| it.values.keys()).chain(extra)));
            }
        }
        for (key, value) in set {
            if in_profiles(key).or_else(|| overrides.get(key)).is_some_and(|known| !same_shape(known, value)) {
                return Err(ErrorKind::WrongSettingShape { key: key.clone() }.into());
            }
        }
        self.check_new_colors(&object, print_references(set))?;
        self.replaces_colors(&object)?;
        overrides.retain(|key, _| !reset.contains(key));
        overrides.extend(set.iter().map(|(key, value)| (key.clone(), value.clone())));
        self.change(match part {
            Some(part) => Primitive::PartOverrides(object, part, overrides),
            None => Primitive::ObjectOverrides(object, overrides),
        })
    }

    fn execute(&mut self, command: &Command) -> Step {
        match command {
            Command::AddProfiles { profiles } => {
                for (id, profile) in profiles {
                    match self.document.profiles.get(id) {
                        Some(known) if known == profile => {}
                        Some(_) => return Err(ErrorKind::ProfileConflict { profile: id.clone() }.into()),
                        None => self.change(Primitive::InsertProfile(id.clone(), Box::new(profile.clone())))?,
                    }
                }
                Ok(())
            }
            Command::SetShelf { shelf } => self.set_shelf(shelf),
            Command::AddPlate { name, at, label, machine, settings } => {
                machine.as_ref().map_or(Ok(()), |machine| self.check_machine(machine))?;
                let id = self.counters.plate();
                self.check_plate_settings(&id, machine.as_ref(), settings)?;
                let plate = Plate {
                    id: id.clone(),
                    label: label.clone(),
                    machine: machine.clone(),
                    settings: (**settings).clone(),
                    placements: Vec::new(),
                    reserved_slots: BTreeSet::new(),
                    copied_from: Vec::new(),
                    accepted: Vec::new(),
                };
                self.insert_plate(*at, plate)?;
                self.create(name.clone(), Item::Plate(id))
            }
            Command::DuplicatePlate { name, plate, at, label, with_pieces } => {
                let source = self.plate_id(plate)?;
                self.duplicate_plate(name.as_ref(), &source, *at, label, *with_pieces).map(drop)
            }
            Command::DuplicatePlateUnlinked { name, plate, at, label } => {
                let source = self.plate_id(plate)?;
                let pieces = self.duplicate_plate(name.as_ref(), &source, *at, label, true)?;
                self.separate(None, &pieces.into_iter().map(Target::Existing).collect::<Vec<_>>())
            }
            Command::RenamePlate { plate, label } => {
                let id = self.plate_id(plate)?;
                self.change(Primitive::Label(id, label.clone()))
            }
            Command::AcceptWarning { plate, acceptance, is_accepted } => {
                const MOST: usize = 64;
                let id = self.plate_id(plate)?;
                let mut accepted = self.plate(&id)?.accepted.clone();
                accepted.retain(|known| known != acceptance);
                if *is_accepted {
                    accepted.push(acceptance.clone());
                    accepted.drain(..accepted.len().saturating_sub(MOST));
                }
                self.change(Primitive::Accepted(id, accepted))
            }
            Command::MovePlate { plate, to } => {
                let id = self.plate_id(plate)?;
                self.change(Primitive::MovePlate(id, *to))
            }
            Command::RemovePlate { plate } => {
                let id = self.plate_id(plate)?;
                if self.document.plates.len() == 1 {
                    return Err(ErrorKind::LastPlate { plate: id }.into());
                }
                let objects: Vec<ObjectId> =
                    self.plate(&id)?.placements.iter().map(|placement| placement.object.clone()).collect();
                self.left.extend(objects);
                self.reads.insert(Item::Pieces(id.clone()));
                self.change(Primitive::RemovePlate(id))
            }
            Command::ReattachPlate { plate, at, with_pieces } => self.reattach_plate(plate, *at, *with_pieces),
            Command::DiscardDetached { plate } => {
                let objects: Vec<ObjectId> =
                    self.detached(plate)?.placements.iter().map(|placement| placement.object.clone()).collect();
                self.left.extend(objects);
                self.change(Primitive::RemoveDetached(plate.clone()))
            }
            Command::SetMachine { plate, machine } => {
                let id = self.plate_id(plate)?;
                self.set_machine(plate.clone(), &id, machine.as_ref())
            }
            Command::SetProfile { plate, section, profile } => {
                let id = self.plate_id(plate)?;
                let kind = match section {
                    Section::Printer => ProfileKind::Printer,
                    Section::Process => ProfileKind::Process,
                    Section::Filament(_) => ProfileKind::Filament,
                };
                self.check_profile(profile, kind)?;
                if *section == Section::Process {
                    self.check_filament_numbers(&id, profile)?;
                }
                self.set_section(&id, *section, profile.clone())
            }
            Command::ChangeSettings { plate, section, set, reset } => {
                let id = self.plate_id(plate)?;
                let changed = self.change_uses(section_of(self.plate(&id)?, *section)?, set, reset)?;
                if *section == Section::Process && set.keys().any(|key| names_filament(key)) {
                    self.check_filament_numbers(&id, &changed)?;
                    self.reads.insert(Item::Palette(id.clone()));
                }
                self.set_section(&id, *section, changed)
            }
            Command::SetPlateType { plate, plate_type } => {
                let id = self.plate_id(plate)?;
                self.change(Primitive::PlateType(id, plate_type.clone()))
            }
            Command::SetPurge { plate, change } => {
                let id = self.plate_id(plate)?;
                if change.volumes.is_some() {
                    self.reads.insert(Item::Palette(id.clone()));
                }
                self.set_purge(&id, change)
            }
            Command::CopySettings { from, to, what } => {
                let source = self.plate(&self.plate_id(from)?)?.clone();
                for target in to {
                    let id = self.plate_id(target)?;
                    let palette_first = what.iter().filter(|what| **what == Copied::Palette);
                    let others = what.iter().filter(|what| **what != Copied::Palette);
                    for what in palette_first.chain(others).filter(|_| id != source.id) {
                        self.copy_settings(&source, target.clone(), &id, what)?;
                    }
                }
                Ok(())
            }
            Command::ChangeColor { plate, slot, change } => {
                let id = self.plate_id(plate)?;
                self.change_color(&id, *slot, change)
            }
            Command::AddColor { plate, slot } => {
                let id = self.plate_id(plate)?;
                let mut palette = self.plate(&id)?.settings.palette.clone();
                palette.push(slot.clone());
                self.check_new_palette(&id, &palette)?;
                self.replace_palette(&id, palette)
            }
            Command::RemoveColor { plate, slot: removed, replacement } => {
                let id = self.plate_id(plate)?;
                let target = self.plate(&id)?;
                slot(target, *removed)?;
                let mut redirect = BTreeMap::new();
                if let Some(replacement) = replacement {
                    slot(target, *replacement)?;
                    if replacement == removed {
                        return Err(ErrorKind::InvalidMerge { plate: id, slot: *removed }.into());
                    }
                    redirect.insert(*removed, *replacement);
                } else if kept_slots(self.document, target).contains(removed) {
                    return Err(self.color_in_use(target, *removed).with_removal(command));
                }
                let order = slots_where(target, |slot| slot != *removed);
                self.rebuild_palette(&id, &order, &redirect)
            }
            Command::RemoveUnusedColors { plate } => {
                let id = self.plate_id(plate)?;
                let target = self.plate(&id)?;
                let used = kept_slots(self.document, target);
                let order = slots_where(target, |slot| used.contains(&slot));
                self.reads.insert(Item::Pieces(id.clone()));
                self.rebuild_palette(&id, &order, &BTreeMap::new())
            }
            Command::ReorderColors { plate, order } => {
                let id = self.plate_id(plate)?;
                let colors = self.plate(&id)?.settings.palette.len();
                let mut sorted: Vec<usize> = order.iter().copied().map(position).collect();
                sorted.sort_unstable();
                if !sorted.into_iter().eq(0..colors) {
                    return Err(ErrorKind::InvalidOrder { plate: id, colors }.into());
                }
                self.rebuild_palette(&id, order, &BTreeMap::new())
            }
            Command::MergeColors { plate, into } => {
                let id = self.plate_id(plate)?;
                let target = self.plate(&id)?;
                for (from, to) in into {
                    slot(target, *from)?;
                    slot(target, *to)?;
                    if into.contains_key(to) {
                        return Err(ErrorKind::InvalidMerge { plate: id, slot: *to }.into());
                    }
                }
                let order = slots_where(target, |slot| !into.contains_key(&slot));
                self.rebuild_palette(&id, &order, into)
            }
            Command::SetPalette { plate, palette } => {
                let id = self.plate_id(plate)?;
                self.check_new_palette(&id, palette)?;
                self.replace_palette(&id, palette.clone())
            }
            Command::SetFeederPlaces { plate, places } => {
                let id = self.plate_id(plate)?;
                let target = self.plate(&id)?;
                let mut palette = target.settings.palette.clone();
                for (index, place) in places {
                    slot(target, *index)?;
                    self.check_place(target.machine.as_ref(), *place)?;
                    palette[position(*index)].feeder_place = *place;
                }
                self.change(Primitive::Palette(id, palette))
            }
            Command::AddObject { name, object, colors } => self.add_object(name.as_ref(), object, colors),
            Command::AddPiece { name, plate, object, transform, color_map } => {
                let plate = plate.as_ref().map(|plate| self.plate_id(plate)).transpose()?;
                let object = self.object_id(object)?;
                let transform = self.fit(&object, None, &self.shapes(&object), transform)?;
                self.check_known_colors(&object, color_map)?;
                let needed = self.needed_colors(&object);
                let color_map = self.assign_colors(plate.as_ref(), &object, None, color_map, &needed)?;
                let id = self.counters.piece();
                let placement = Placement { id: id.clone(), object, transform, printable: true, color_map };
                self.insert_placement(plate.as_ref(), placement)?;
                self.create(name.clone(), Item::Piece(id))
            }
            Command::CopyPiece { name, piece, transforms } => {
                let original = self.piece_id(piece)?;
                let (plate, placement) = self.placement(&original)?;
                let (plate, placement) = (plate.map(|plate| plate.id.clone()), placement.clone());
                let shape = [linear(&placement.transform)];
                for (index, transform) in transforms.iter().enumerate() {
                    let transform = self.fit(&placement.object, None, &shape, transform)?;
                    let id = self.counters.piece();
                    let copy = Placement { id: id.clone(), transform, ..placement.clone() };
                    self.insert_placement(plate.as_ref(), copy)?;
                    self.create(name.as_ref().map(|name| format!("{name}/{}", index + 1)), Item::Piece(id))?;
                }
                Ok(())
            }
            Command::RemovePieces { pieces } => {
                for piece in pieces {
                    let id = self.piece_id(piece)?;
                    let object = self.placement(&id)?.1.object.clone();
                    self.left.insert(object);
                    self.change(Primitive::RemovePlacement(id))?;
                }
                Ok(())
            }
            Command::MovePiece { piece, to, transform, color_map } => {
                let id = self.piece_id(piece)?;
                let to = to.as_ref().map(|plate| self.plate_id(plate)).transpose()?;
                self.move_piece(&id, to.as_ref(), transform.as_ref(), color_map.as_ref())
            }
            Command::SetTransforms { transforms } => {
                for (piece, wanted) in transforms {
                    let id = self.piece_id(piece)?;
                    let placement = self.placement(&id)?.1;
                    let shape = [linear(&placement.transform)];
                    let transform = self.fit(&placement.object, Some(&id), &shape, wanted).map_err(|error| {
                        let change = shape_change(&placement.transform, wanted).filter(|_| transforms.len() == 1);
                        match (&*error.kind, change) {
                            (ErrorKind::ShapeDiffers { .. }, Some(change)) => {
                                let object = ObjectTarget::OfPiece(piece.clone());
                                error.with(Fix::Replace(vec![Command::Reshape { object, change }, command.clone()]))
                            }
                            _ => error,
                        }
                    })?;
                    self.change(Primitive::PlacementTransform(id, transform))?;
                }
                Ok(())
            }
            Command::SetPrintable { piece, printable } => {
                let id = self.piece_id(piece)?;
                self.change(Primitive::Printable(id, *printable))
            }
            Command::SetColorMap { piece, colors } => {
                let id = self.piece_id(piece)?;
                let (plate, placement) = self.placement(&id)?;
                let object = placement.object.clone();
                let Some(plate) = plate.map(|plate| plate.id.clone()) else {
                    let mut map = placement.color_map.clone();
                    map.extend(colors);
                    self.check_slots(None, colors)?;
                    self.reads.insert(Item::Shelf);
                    return self.change(Primitive::ColorMap(id, map));
                };
                self.assign_colors(Some(&plate), &object, Some(&id), colors, &BTreeSet::new()).map(drop)
            }
            Command::Separate { name, placements } => self.separate(name.as_ref(), placements),
            Command::Reshape { object, change } => {
                let id = self.object_id(object)?;
                check_transform(&with_linear(&Transform::IDENTITY, change))?;
                if *change == linear(&Transform::IDENTITY) {
                    return Ok(());
                }
                self.change_shapes(&id, |shape| Some(multiply(change, shape)))
            }
            Command::MatchShapes { piece } => {
                let id = self.piece_id(piece)?;
                let placement = self.placement(&id)?.1;
                let (object, model) = (placement.object.clone(), linear(&placement.transform));
                self.change_shapes(&object, |shape| (!same_form(&model, shape)).then(|| nearest(&model, shape)))
            }
            Command::SetUnitCount { name, unit, count, positions } => {
                let unit = self.unit(unit)?;
                self.set_unit_count(name.as_ref(), &unit, count.get(), positions)
            }
            Command::SetPlateUnitCount { name, unit, plate, count, positions } => {
                let unit = self.unit(unit)?;
                let plate = self.plate_id(plate)?;
                self.reads.insert(Item::Pieces(plate.clone()));
                self.set_plate_unit_count(name.as_ref(), &unit, &plate, count.get(), positions)
            }
            Command::AddLoose { name, unit, positions } => self.add_loose(name.as_ref(), unit, positions),
            Command::SetUnitFull { unit, full, plates } => {
                let unit = self.unit(unit)?;
                self.set_full(unit, *full, plates)
            }
            Command::JoinUnits { into, units, positions } => self.join_units(into, units, positions),
            Command::LeaveUnit { name, object } => {
                let object = self.object_id(object)?;
                let mut unit = self.unit_of(&object)?;
                if unit.members.len() == 1 {
                    return name.as_ref().map_or(Ok(()), |name| self.register(name, Item::Unit(unit.id)));
                }
                unit.members.retain(|member| member.object != object);
                self.put_unit(unit)?;
                let id = self.counters.unit();
                self.put_unit(units::single(id.clone(), object, 0))?;
                self.create(name.clone(), Item::Unit(id))?;
                self.settle_units()
            }
            Command::SetMemberQuantity { object, quantity } => {
                let object = self.object_id(object)?;
                let mut unit = self.unit_of(&object)?;
                for member in unit.members.iter_mut().filter(|member| member.object == object) {
                    member.quantity = *quantity;
                }
                self.put_unit(unit)?;
                self.settle_units()
            }
            Command::RenameObject { object, name } => {
                let id = self.object_id(object)?;
                self.change(Primitive::ObjectName(id, name.clone()))
            }
            Command::SetObjectColor { object, color } => {
                let id = self.object_id(object)?;
                let inherits =
                    self.object(&id)?.parts.iter().any(|part| prints_paint(&part.kind) && part.color.is_none());
                if inherits {
                    self.print_colors(&id, &PartKind::Normal, Some(*color), &BTreeSet::new())?;
                }
                self.replaces_colors(&id)?;
                self.change(Primitive::ObjectColor(id, *color))
            }
            Command::ChangeOverrides { object, part, set, reset } => {
                self.change_overrides(object, part.as_ref(), set, reset)
            }
            Command::AddPart { name, object, part, colors } => {
                let id = self.object_id(object)?;
                check_transform(&part.transform)?;
                check_geometry(&part.mesh, &part.paint)?;
                let base = printed_base(&part.kind, part.color, self.object(&id)?.color);
                self.print_colors(&id, &part.kind, base, colors)?;
                let part = Part { id: self.counters.part(), source: None, ..(**part).clone() };
                let created = Item::Part(id.clone(), part.id.clone());
                let at = self.object(&id)?.parts.len();
                self.change(Primitive::InsertPart(id, at, Box::new(part)))?;
                self.create(name.clone(), created)
            }
            Command::RemovePart { object, part } => {
                let (id, part) = self.resolve_part(object, part)?;
                if self.object(&id)?.parts.len() == 1 {
                    return Err(ErrorKind::LastPart { object: id }.into());
                }
                self.replaces_colors(&id)?;
                self.change(Primitive::RemovePart(id, part))
            }
            Command::RenamePart { object, part, name } => {
                let (id, part) = self.resolve_part(object, part)?;
                self.change(Primitive::PartName(id, part, name.clone()))
            }
            Command::SetPartKind { object, part, kind, colors } => {
                let (id, part) = self.resolve_part(object, part)?;
                let old = self.part(&id, &part)?.clone();
                if old.kind != *kind && !prints_paint(&old.kind) {
                    self.check_accounted(&id, kind, &old.paint, colors)?;
                    let base = printed_base(kind, old.color, self.object(&id)?.color);
                    self.print_colors(&id, kind, base, colors)?;
                }
                self.replaces_colors(&id)?;
                self.change(Primitive::PartKind(id, part, kind.clone()))
            }
            Command::SetPartColor { object, part, color } => {
                let (id, part) = self.resolve_part(object, part)?;
                let kind = self.part(&id, &part)?.kind.clone();
                let base = printed_base(&kind, *color, self.object(&id)?.color);
                self.print_colors(&id, &kind, base, &BTreeSet::new())?;
                self.replaces_colors(&id)?;
                self.change(Primitive::PartColor(id, part, *color))
            }
            Command::SetPartTransform { object, part, transform } => {
                check_transform(transform)?;
                let (id, part) = self.resolve_part(object, part)?;
                self.change(Primitive::PartTransform(id, part, transform.clone()))
            }
            Command::ReplaceMesh { object, part, mesh, paint, colors } => {
                let (id, part) = self.resolve_part(object, part)?;
                check_geometry(mesh, paint)?;
                let kind = self.part(&id, &part)?.kind.clone();
                self.check_accounted(&id, &kind, paint, colors)?;
                self.print_colors(&id, &kind, None, colors)?;
                self.replaces_colors(&id)?;
                self.change(Primitive::PartMesh(id.clone(), part.clone(), Arc::clone(mesh), None))?;
                self.change(Primitive::PartPaint(id, part, Arc::clone(paint)))
            }
            Command::ApplyPaint { object, part, paint, colors } => {
                let (id, part) = self.resolve_part(object, part)?;
                check_paint(&self.part(&id, &part)?.mesh, paint)?;
                let kind = self.part(&id, &part)?.kind.clone();
                self.check_accounted(&id, &kind, paint, colors)?;
                self.print_colors(&id, &kind, None, colors)?;
                self.replaces_colors(&id)?;
                self.change(Primitive::PartPaint(id, part, Arc::clone(paint)))
            }
        }
    }
}

fn slot(plate: &Plate, slot: SlotIndex) -> Step<&PaletteSlot> {
    let colors = plate.settings.palette.len();
    let found = plate.settings.palette.get(position(slot));
    found.ok_or_else(|| ErrorKind::NoSuchSlot { plate: plate.id.clone(), slot, colors }.into())
}

fn is_multiple(unit: &Unit) -> bool {
    unit.members.iter().any(|member| member.quantity.get() > 1)
}

fn slots_where(plate: &Plate, keep: impl Fn(SlotIndex) -> bool) -> Vec<SlotIndex> {
    (0..plate.settings.palette.len()).map(slot_at).filter(|slot| keep(*slot)).collect()
}

fn section_of(plate: &Plate, section: Section) -> Step<&ProfileUse> {
    Ok(match section {
        Section::Printer => &plate.settings.printer,
        Section::Process => &plate.settings.process,
        Section::Filament(index) => &slot(plate, index)?.filament,
    })
}

fn unknown_setting<'b>(key: &str, known: impl Iterator<Item = &'b String>) -> EditError {
    EditError::from(ErrorKind::UnknownSetting { key: key.to_owned() }).with(Fix::UseSetting(closest(key, known)))
}

fn check_transform(transform: &Transform) -> Step {
    let [a, b, c, d, e, f, g, h, i, ..] = transform.0;
    let determinant = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    let valid = transform.0.iter().all(|value| value.is_finite()) && determinant.is_finite() && determinant != 0.0;
    if valid { Ok(()) } else { Err(ErrorKind::InvalidTransform.into()) }
}

fn check_geometry(mesh: &Mesh, paint: &PartPaint) -> Step {
    let in_range = |triangle: &[u32; 3]| triangle.iter().all(|corner| (*corner as usize) < mesh.vertices.len());
    let finite = mesh.vertices.iter().flatten().all(|value| value.is_finite());
    if mesh.triangles.is_empty() || !finite || !mesh.triangles.iter().all(in_range) {
        return Err(ErrorKind::InvalidMesh.into());
    }
    check_paint(mesh, paint)
}

fn check_paint(mesh: &Mesh, paint: &PartPaint) -> Step {
    let triangles = mesh.triangles.len();
    let layers = [&paint.color, &paint.support, &paint.seam, &paint.fuzzy, &paint.finished];
    match layers.iter().flat_map(|layer| layer.painted()).find(|(triangle, _)| *triangle >= triangles) {
        Some((triangle, _)) => Err(ErrorKind::InvalidPaint { triangle, triangles }.into()),
        None => Ok(()),
    }
}

fn exists(document: &Document, item: &Item) -> bool {
    match item {
        Item::Plate(id) => document.plates.iter().any(|plate| plate.id == *id),
        Item::Piece(id) => placements(document).any(|placement| placement.id == *id),
        Item::Object(id) => document.objects.contains_key(id),
        Item::Unit(id) => document.units.contains_key(id),
        Item::Part(object, id) => {
            document.objects.get(object).is_some_and(|object| object.parts.iter().any(|part| part.id == *id))
        }
        _ => true,
    }
}
