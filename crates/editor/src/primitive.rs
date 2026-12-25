use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use slicer_model::{
    Acceptance, ColorId, Document, MachineId, Mesh, MeshSource, Object, ObjectId, PaletteSlot, Part, PartId, PartKind, PartPaint,
    Placement, PlacementId, Plate, PlateId, Profile, ProfileId, ProfileUse, Purge, SettingValue, Settings, SlotIndex,
    Transform, Unit, UnitId, UnitMember,
};

use crate::Item;
use crate::item::object_items;

#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum Primitive {
    Shelf(Vec<PaletteSlot>),
    InsertProfile(ProfileId, Box<Profile>),
    RemoveProfile(ProfileId),
    PutUnit(UnitId, Option<Box<Unit>>),

    InsertPlate(usize, Box<Plate>),
    RemovePlate(PlateId),
    MovePlate(PlateId, usize),
    InsertDetached(usize, Box<Plate>),
    RemoveDetached(PlateId),
    Label(PlateId, String),
    Accepted(PlateId, Vec<Acceptance>),
    Machine(PlateId, Option<MachineId>),
    Printer(PlateId, ProfileUse),
    Process(PlateId, ProfileUse),
    PlateType(PlateId, String),
    Palette(PlateId, Vec<PaletteSlot>),
    Purge(PlateId, Purge),
    ReservedSlots(PlateId, BTreeSet<SlotIndex>),

    InsertPlacement(Option<PlateId>, usize, Box<Placement>),
    RemovePlacement(PlacementId),
    PlacementObject(PlacementId, ObjectId),
    PlacementTransform(PlacementId, Transform),
    Printable(PlacementId, bool),
    ColorMap(PlacementId, BTreeMap<ColorId, SlotIndex>),

    InsertObject(Box<Object>),
    RemoveObject(ObjectId),
    ObjectName(ObjectId, String),
    ObjectColor(ObjectId, ColorId),
    ObjectOverrides(ObjectId, Settings),
    InsertPart(ObjectId, usize, Box<Part>),
    RemovePart(ObjectId, PartId),
    PartName(ObjectId, PartId, String),
    PartKind(ObjectId, PartId, PartKind),
    PartColor(ObjectId, PartId, Option<ColorId>),
    PartTransform(ObjectId, PartId, Transform),
    PartOverrides(ObjectId, PartId, Settings),
    PartMesh(ObjectId, PartId, #[serde(with = "slicer_model::shared")] Arc<Mesh>, Option<MeshSource>),
    PartPaint(ObjectId, PartId, #[serde(with = "slicer_model::shared")] Arc<PartPaint>),
}

fn swap<Value: PartialEq>(place: &mut Value, value: Value) -> Option<Value> {
    (*place != value).then(|| std::mem::replace(place, value))
}

fn plate<'a>(document: &'a mut Document, id: &PlateId) -> Result<&'a mut Plate, Item> {
    document.plates.iter_mut().find(|plate| plate.id == *id).ok_or_else(|| Item::Plate(id.clone()))
}

fn placement<'a>(document: &'a mut Document, id: &PlacementId) -> Result<&'a mut Placement, Item> {
    document
        .plates
        .iter_mut()
        .flat_map(|plate| &mut plate.placements)
        .chain(&mut document.unplaced)
        .chain(document.detached.iter_mut().flat_map(|plate| &mut plate.placements))
        .find(|placement| placement.id == *id)
        .ok_or_else(|| Item::Piece(id.clone()))
}

fn object<'a>(document: &'a mut Document, id: &ObjectId) -> Result<&'a mut Object, Item> {
    document.objects.get_mut(id).ok_or_else(|| Item::Object(id.clone()))
}

fn part<'a>(document: &'a mut Document, id: &ObjectId, part: &PartId) -> Result<&'a mut Part, Item> {
    object(document, id)?
        .parts
        .iter_mut()
        .find(|candidate| candidate.id == *part)
        .ok_or_else(|| Item::Part(id.clone(), part.clone()))
}

fn insert<Value>(list: &mut Vec<Value>, at: usize, value: Value) {
    list.insert(at.min(list.len()), value);
}

impl Primitive {
    pub fn apply(self, document: &mut Document) -> Result<Option<Self>, Item> {
        Ok(match self {
            Self::Shelf(shelf) => swap(&mut document.shelf, shelf).map(Self::Shelf),
            Self::InsertProfile(id, profile) => {
                document.profiles.insert(id.clone(), *profile);
                Some(Self::RemoveProfile(id))
            }
            Self::RemoveProfile(id) => {
                let profile = document.profiles.remove(&id).ok_or_else(|| Item::Profile(id.clone()))?;
                Some(Self::InsertProfile(id, Box::new(profile)))
            }
            Self::PutUnit(id, unit) => {
                if document.units.get(&id) == unit.as_deref() {
                    return Ok(None);
                }
                let old = match unit {
                    Some(unit) => document.units.insert(id.clone(), *unit),
                    None => document.units.remove(&id),
                };
                Some(Self::PutUnit(id, old.map(Box::new)))
            }
            Self::InsertPlate(at, plate) => {
                let id = plate.id.clone();
                insert(&mut document.plates, at, *plate);
                Some(Self::RemovePlate(id))
            }
            Self::RemovePlate(id) => {
                let at = document.plates.iter().position(|plate| plate.id == id).ok_or(Item::Plate(id))?;
                Some(Self::InsertPlate(at, Box::new(document.plates.remove(at))))
            }
            Self::MovePlate(id, to) => {
                let from =
                    document.plates.iter().position(|plate| plate.id == id).ok_or_else(|| Item::Plate(id.clone()))?;
                let to = to.min(document.plates.len() - 1);
                let plate = document.plates.remove(from);
                document.plates.insert(to, plate);
                (from != to).then_some(Self::MovePlate(id, from))
            }
            Self::InsertDetached(at, plate) => {
                let id = plate.id.clone();
                insert(&mut document.detached, at, *plate);
                Some(Self::RemoveDetached(id))
            }
            Self::RemoveDetached(id) => {
                let at = document.detached.iter().position(|plate| plate.id == id).ok_or(Item::Plate(id))?;
                Some(Self::InsertDetached(at, Box::new(document.detached.remove(at))))
            }
            Self::Label(id, label) => swap(&mut plate(document, &id)?.label, label).map(|old| Self::Label(id, old)),
            Self::Accepted(id, accepted) => swap(&mut plate(document, &id)?.accepted, accepted).map(|old| Self::Accepted(id, old)),
            Self::Machine(id, machine) => {
                swap(&mut plate(document, &id)?.machine, machine).map(|old| Self::Machine(id, old))
            }
            Self::Printer(id, printer) => {
                swap(&mut plate(document, &id)?.settings.printer, printer).map(|old| Self::Printer(id, old))
            }
            Self::Process(id, process) => {
                swap(&mut plate(document, &id)?.settings.process, process).map(|old| Self::Process(id, old))
            }
            Self::PlateType(id, plate_type) => {
                swap(&mut plate(document, &id)?.settings.plate_type, plate_type).map(|old| Self::PlateType(id, old))
            }
            Self::Palette(id, palette) => {
                swap(&mut plate(document, &id)?.settings.palette, palette).map(|old| Self::Palette(id, old))
            }
            Self::Purge(id, purge) => {
                swap(&mut plate(document, &id)?.settings.purge, purge).map(|old| Self::Purge(id, old))
            }
            Self::ReservedSlots(id, slots) => {
                swap(&mut plate(document, &id)?.reserved_slots, slots).map(|old| Self::ReservedSlots(id, old))
            }
            Self::InsertPlacement(place, at, placement) => {
                let id = placement.id.clone();
                let list = match &place {
                    Some(id) => &mut plate(document, id)?.placements,
                    None => &mut document.unplaced,
                };
                insert(list, at, *placement);
                Some(Self::RemovePlacement(id))
            }
            Self::RemovePlacement(id) => {
                let position = |list: &[Placement]| list.iter().position(|placement| placement.id == id);
                if let Some(at) = position(&document.unplaced) {
                    let placement = document.unplaced.remove(at);
                    return Ok(Some(Self::InsertPlacement(None, at, Box::new(placement))));
                }
                for plate in &mut document.plates {
                    if let Some(at) = position(&plate.placements) {
                        let placement = plate.placements.remove(at);
                        return Ok(Some(Self::InsertPlacement(Some(plate.id.clone()), at, Box::new(placement))));
                    }
                }
                return Err(Item::Piece(id));
            }
            Self::PlacementObject(id, object) => {
                swap(&mut placement(document, &id)?.object, object).map(|old| Self::PlacementObject(id, old))
            }
            Self::PlacementTransform(id, transform) => {
                swap(&mut placement(document, &id)?.transform, transform).map(|old| Self::PlacementTransform(id, old))
            }
            Self::Printable(id, printable) => {
                swap(&mut placement(document, &id)?.printable, printable).map(|old| Self::Printable(id, old))
            }
            Self::ColorMap(id, map) => {
                swap(&mut placement(document, &id)?.color_map, map).map(|old| Self::ColorMap(id, old))
            }
            Self::InsertObject(object) => {
                let id = object.id.clone();
                document.objects.insert(id.clone(), *object);
                Some(Self::RemoveObject(id))
            }
            Self::RemoveObject(id) => {
                let object = document.objects.remove(&id).ok_or(Item::Object(id))?;
                Some(Self::InsertObject(Box::new(object)))
            }
            Self::ObjectName(id, name) => {
                swap(&mut object(document, &id)?.name, name).map(|old| Self::ObjectName(id, old))
            }
            Self::ObjectColor(id, color) => {
                swap(&mut object(document, &id)?.color, color).map(|old| Self::ObjectColor(id, old))
            }
            Self::ObjectOverrides(id, overrides) => {
                swap(&mut object(document, &id)?.overrides, overrides).map(|old| Self::ObjectOverrides(id, old))
            }
            Self::InsertPart(id, at, part) => {
                let part_id = part.id.clone();
                insert(&mut object(document, &id)?.parts, at, *part);
                Some(Self::RemovePart(id, part_id))
            }
            Self::RemovePart(id, part) => {
                let parts = &mut object(document, &id)?.parts;
                let Some(at) = parts.iter().position(|candidate| candidate.id == part) else {
                    return Err(Item::Part(id, part));
                };
                let removed = parts.remove(at);
                Some(Self::InsertPart(id, at, Box::new(removed)))
            }
            Self::PartName(id, target, name) => {
                swap(&mut part(document, &id, &target)?.name, name).map(|old| Self::PartName(id, target, old))
            }
            Self::PartKind(id, target, kind) => {
                swap(&mut part(document, &id, &target)?.kind, kind).map(|old| Self::PartKind(id, target, old))
            }
            Self::PartColor(id, target, color) => {
                swap(&mut part(document, &id, &target)?.color, color).map(|old| Self::PartColor(id, target, old))
            }
            Self::PartTransform(id, target, transform) => swap(&mut part(document, &id, &target)?.transform, transform)
                .map(|old| Self::PartTransform(id, target, old)),
            Self::PartOverrides(id, target, overrides) => swap(&mut part(document, &id, &target)?.overrides, overrides)
                .map(|old| Self::PartOverrides(id, target, old)),
            Self::PartMesh(id, target, mesh, source) => {
                let part = part(document, &id, &target)?;
                if Arc::ptr_eq(&part.mesh, &mesh) && part.source == source {
                    return Ok(None);
                }
                let old = std::mem::replace(&mut part.mesh, mesh);
                let old_source = std::mem::replace(&mut part.source, source);
                Some(Self::PartMesh(id, target, old, old_source))
            }
            Self::PartPaint(id, target, paint) => {
                let part = part(document, &id, &target)?;
                if Arc::ptr_eq(&part.paint, &paint) || part.paint == paint {
                    return Ok(None);
                }
                Some(Self::PartPaint(id, target, std::mem::replace(&mut part.paint, paint)))
            }
        })
    }

    pub fn mark(&self, items: &mut BTreeSet<Item>) {
        match self {
            Self::Shelf(_) => drop(items.insert(Item::Shelf)),
            Self::PutUnit(id, _) => drop(items.insert(Item::Unit(id.clone()))),
            Self::InsertProfile(id, _) | Self::RemoveProfile(id) => drop(items.insert(Item::Profile(id.clone()))),
            Self::InsertPlate(_, plate) => {
                items.insert(Item::PlateOrder);
                items.extend(Item::aspects(&plate.id));
                items.insert(Item::Accepted(plate.id.clone()));
                for placement in &plate.placements {
                    items.insert(Item::Piece(placement.id.clone()));
                    items.insert(Item::PieceColors(placement.id.clone()));
                }
            }
            Self::RemovePlate(id) => {
                items.insert(Item::PlateOrder);
                items.extend(Item::aspects(id));
                items.insert(Item::Accepted(id.clone()));
            }
            Self::MovePlate(..) => drop(items.insert(Item::PlateOrder)),
            Self::InsertDetached(_, plate) => drop(items.insert(Item::Plate(plate.id.clone()))),
            Self::RemoveDetached(id) => drop(items.insert(Item::Plate(id.clone()))),
            Self::Label(id, _) => drop(items.insert(Item::Label(id.clone()))),
            Self::Accepted(id, _) => drop(items.insert(Item::Accepted(id.clone()))),
            Self::Machine(id, _) => drop(items.insert(Item::Machine(id.clone()))),
            Self::Printer(id, _) | Self::Process(id, _) | Self::PlateType(id, _) => {
                items.insert(Item::Settings(id.clone()));
            }
            Self::Purge(id, _) => drop(items.insert(Item::Purge(id.clone()))),
            Self::Palette(id, _) | Self::ReservedSlots(id, _) => {
                items.insert(Item::Palette(id.clone()));
            }
            Self::InsertPlacement(place, _, placement) => {
                items.insert(place.clone().map_or(Item::Unplaced, Item::Pieces));
                items.insert(Item::Piece(placement.id.clone()));
                items.insert(Item::PieceColors(placement.id.clone()));
            }
            Self::RemovePlacement(id) => {
                items.insert(Item::Piece(id.clone()));
                items.insert(Item::PieceColors(id.clone()));
            }
            Self::PlacementObject(id, _) | Self::PlacementTransform(id, _) | Self::Printable(id, _) => {
                items.insert(Item::Piece(id.clone()));
            }
            Self::ColorMap(id, _) => drop(items.insert(Item::PieceColors(id.clone()))),
            Self::InsertObject(object) => items.extend(object_items(object)),
            Self::RemoveObject(id)
            | Self::ObjectName(id, _)
            | Self::ObjectColor(id, _)
            | Self::ObjectOverrides(id, _) => drop(items.insert(Item::Object(id.clone()))),
            Self::InsertPart(id, _, part) => {
                items.insert(Item::Object(id.clone()));
                items.insert(Item::Part(id.clone(), part.id.clone()));
            }
            Self::RemovePart(id, part) => {
                items.insert(Item::Object(id.clone()));
                items.insert(Item::Part(id.clone(), part.clone()));
            }
            Self::PartName(id, part, _)
            | Self::PartKind(id, part, _)
            | Self::PartColor(id, part, _)
            | Self::PartTransform(id, part, _)
            | Self::PartOverrides(id, part, _)
            | Self::PartMesh(id, part, ..)
            | Self::PartPaint(id, part, _) => drop(items.insert(Item::Part(id.clone(), part.clone()))),
        }
    }

    pub fn assignment(&self) -> Option<(u8, &str, &str)> {
        Some(match self {
            Self::Shelf(_) => (0, "", ""),
            Self::Label(id, _) => (1, &id.0, ""),
            Self::Machine(id, _) => (2, &id.0, ""),
            Self::Printer(id, _) => (3, &id.0, ""),
            Self::Process(id, _) => (4, &id.0, ""),
            Self::PlateType(id, _) => (5, &id.0, ""),
            Self::Palette(id, _) => (6, &id.0, ""),
            Self::Purge(id, _) => (7, &id.0, ""),
            Self::PlacementTransform(id, _) => (8, &id.0, ""),
            Self::Printable(id, _) => (9, &id.0, ""),
            Self::ColorMap(id, _) => (10, &id.0, ""),
            Self::ObjectName(id, _) => (11, &id.0, ""),
            Self::ObjectColor(id, _) => (12, &id.0, ""),
            Self::ObjectOverrides(id, _) => (13, &id.0, ""),
            Self::PartName(id, part, _) => (14, &id.0, &part.0),
            Self::PartKind(id, part, _) => (15, &id.0, &part.0),
            Self::PartColor(id, part, _) => (16, &id.0, &part.0),
            Self::PartTransform(id, part, _) => (17, &id.0, &part.0),
            Self::PartOverrides(id, part, _) => (18, &id.0, &part.0),
            Self::PartMesh(id, part, ..) => (19, &id.0, &part.0),
            Self::PartPaint(id, part, _) => (20, &id.0, &part.0),
            Self::PutUnit(id, _) => (21, &id.0, ""),
            Self::ReservedSlots(id, _) => (22, &id.0, ""),
            Self::Accepted(id, _) => (23, &id.0, ""),
            _ => return None,
        })
    }

    pub fn keeps_references(&self, document: &Document) -> bool {
        let settings = |id: &PlateId| document.plates.iter().find(|plate| plate.id == *id).map(|plate| &plate.settings);
        match self {
            Self::Label(..)
            | Self::Accepted(..)
            | Self::PlateType(..)
            | Self::Purge(..)
            | Self::PlacementTransform(..)
            | Self::Printable(..)
            | Self::ObjectName(..)
            | Self::ObjectOverrides(..)
            | Self::PartName(..)
            | Self::PartKind(..)
            | Self::PartTransform(..)
            | Self::PartOverrides(..) => true,
            Self::Printer(id, old) => settings(id).is_some_and(|new| new.printer.profile == old.profile),
            Self::Process(id, old) => settings(id).is_some_and(|new| new.process.profile == old.profile),
            Self::Palette(id, old) => settings(id).is_some_and(|new| {
                let profiles = |palette: &[PaletteSlot]| -> Vec<ProfileId> {
                    palette.iter().map(|slot| slot.filament.profile.clone()).collect()
                };
                profiles(&new.palette) == profiles(old)
            }),
            _ => false,
        }
    }

    pub fn may_change_units(&self) -> bool {
        matches!(
            self,
            Self::InsertPlate(..)
                | Self::RemovePlate(..)
                | Self::InsertPlacement(..)
                | Self::RemovePlacement(..)
                | Self::PlacementObject(..)
                | Self::InsertObject(..)
                | Self::RemoveObject(..)
                | Self::PutUnit(..)
        )
    }

    pub fn may_change_problems(&self) -> bool {
        !matches!(
            self,
            Self::Label(..)
                | Self::Accepted(..)
                | Self::PlacementTransform(..)
                | Self::Printable(..)
                | Self::ObjectName(..)
                | Self::PartName(..)
                | Self::PartKind(..)
                | Self::PartTransform(..)
                | Self::PartPaint(..)
                | Self::PartMesh(..)
        )
    }

    pub fn bytes(&self) -> usize {
        size_of::<Self>()
            + match self {
                Self::Shelf(palette) | Self::Palette(_, palette) => palette_bytes(palette),
                Self::InsertProfile(_, profile) => settings_bytes(&profile.values),
                Self::InsertPlate(_, plate) | Self::InsertDetached(_, plate) => plate_bytes(plate),
                Self::Accepted(_, accepted) => accepted.iter().map(|known| size_of::<Acceptance>() + known.warning.len() + known.content.len() + known.machine.0.len()).sum(),
                Self::Label(_, text)
                | Self::PlateType(_, text)
                | Self::ObjectName(_, text)
                | Self::PartName(_, _, text) => text.len(),
                Self::Printer(_, profile) | Self::Process(_, profile) => settings_bytes(&profile.changes),
                Self::Purge(_, purge) => purge_bytes(purge),
                Self::InsertPlacement(_, _, placement) => placement_bytes(placement),
                Self::ColorMap(_, map) => map.len() * 8,
                Self::PutUnit(_, Some(unit)) => size_of::<Unit>() + unit.members.len() * 2 * size_of::<UnitMember>(),
                Self::InsertObject(object) => {
                    size_of::<Object>()
                        + settings_bytes(&object.overrides)
                        + object.parts.iter().map(part_bytes).sum::<usize>()
                }
                Self::ObjectOverrides(_, settings) | Self::PartOverrides(_, _, settings) => settings_bytes(settings),
                Self::InsertPart(_, _, part) => part_bytes(part),
                _ => 0,
            }
    }

    pub fn heavy(&self, into: &mut Vec<(usize, usize)>) {
        match self {
            Self::InsertObject(object) => object.parts.iter().for_each(|part| heavy_part(part, into)),
            Self::InsertPart(_, _, part) => heavy_part(part, into),
            Self::PartMesh(_, _, mesh, _) => into.push(heavy_mesh(mesh)),
            Self::PartPaint(_, _, paint) => into.push(heavy_paint(paint)),
            _ => {}
        }
    }
}

pub(crate) fn heavy_part(part: &Part, into: &mut Vec<(usize, usize)>) {
    into.push(heavy_mesh(&part.mesh));
    into.push(heavy_paint(&part.paint));
}

fn heavy_mesh(mesh: &Arc<Mesh>) -> (usize, usize) {
    let bytes = mesh.vertices.capacity() * size_of::<[f32; 3]>() + mesh.triangles.capacity() * size_of::<[u32; 3]>();
    (Arc::as_ptr(mesh).addr(), bytes)
}

fn heavy_paint(paint: &Arc<PartPaint>) -> (usize, usize) {
    let bytes = [&paint.color, &paint.support, &paint.seam, &paint.fuzzy, &paint.finished].iter().map(|layer| layer.memory()).sum::<usize>() + paint.texture.as_ref().map_or(0, |texture| texture.bytes());
    (Arc::as_ptr(paint).addr(), bytes)
}

fn settings_bytes(settings: &Settings) -> usize {
    let value = |value: &SettingValue| match value {
        SettingValue::One(text) => text.len(),
        SettingValue::Many(texts) => texts.iter().map(|text| text.len() + size_of::<String>()).sum(),
    };
    settings.iter().map(|(key, setting)| key.len() + 64 + value(setting)).sum()
}

fn palette_bytes(palette: &[PaletteSlot]) -> usize {
    let slot = |slot: &PaletteSlot| {
        size_of::<PaletteSlot>()
            + slot.name.len()
            + slot.filament.profile.0.len()
            + settings_bytes(&slot.filament.changes)
    };
    palette.iter().map(slot).sum()
}

fn purge_bytes(purge: &Purge) -> usize {
    purge.volumes.iter().flatten().map(|cell| cell.len() + size_of::<String>()).sum()
}

fn placement_bytes(placement: &Placement) -> usize {
    size_of::<Placement>() + placement.id.0.len() + placement.object.0.len() + placement.color_map.len() * 8
}

fn part_bytes(part: &Part) -> usize {
    size_of::<Part>() + part.name.len() + settings_bytes(&part.overrides)
}

fn plate_bytes(plate: &Plate) -> usize {
    size_of::<Plate>()
        + plate.label.len()
        + settings_bytes(&plate.settings.printer.changes)
        + settings_bytes(&plate.settings.process.changes)
        + palette_bytes(&plate.settings.palette)
        + purge_bytes(&plate.settings.purge)
        + plate.placements.iter().map(placement_bytes).sum::<usize>()
}
