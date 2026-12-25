use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use slicer_model::{Document, Object, ObjectId, PartId, Placement, PlacementId, PlateId, ProfileId, UnitId};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Revision(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct StepId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Origin {
    Person,
    Claude,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Item {
    PlateOrder,
    Shelf,
    Unplaced,
    Profile(ProfileId),
    Plate(PlateId),
    Label(PlateId),
    Accepted(PlateId),
    Machine(PlateId),
    Settings(PlateId),
    Palette(PlateId),
    Purge(PlateId),
    Pieces(PlateId),
    Piece(PlacementId),
    PieceColors(PlacementId),
    Object(ObjectId),
    Part(ObjectId, PartId),
    Unit(UnitId),
}

impl Item {
    pub(crate) fn is_collection(&self) -> bool {
        matches!(self, Self::PlateOrder | Self::Unplaced | Self::Pieces(_) | Self::Unit(_))
    }

    pub(crate) fn aspects(plate: &PlateId) -> [Self; 7] {
        [
            Self::Plate(plate.clone()),
            Self::Label(plate.clone()),
            Self::Machine(plate.clone()),
            Self::Settings(plate.clone()),
            Self::Palette(plate.clone()),
            Self::Purge(plate.clone()),
            Self::Pieces(plate.clone()),
        ]
    }
}

pub(crate) fn placements(document: &Document) -> impl Iterator<Item = &Placement> {
    document.plates.iter().flat_map(|plate| &plate.placements).chain(&document.unplaced)
}

pub(crate) fn all_placements(document: &Document) -> impl Iterator<Item = &Placement> {
    placements(document).chain(document.detached.iter().flat_map(|plate| &plate.placements))
}

pub(crate) fn object_items(object: &Object) -> impl Iterator<Item = Item> {
    std::iter::once(Item::Object(object.id.clone()))
        .chain(object.parts.iter().map(|part| Item::Part(object.id.clone(), part.id.clone())))
}

pub(crate) fn expand(document: &Document, item: &Item, into: &mut BTreeSet<Item>) {
    into.insert(item.clone());
    match item {
        Item::Plate(id) => {
            into.extend(Item::aspects(id));
            let plate = document.plates.iter().find(|plate| plate.id == *id);
            for placement in plate.into_iter().flat_map(|plate| &plate.placements) {
                expand(document, &Item::Piece(placement.id.clone()), into);
            }
        }
        Item::Piece(id) => {
            into.insert(Item::PieceColors(id.clone()));
            if let Some(placement) = placements(document).find(|placement| placement.id == *id) {
                expand(document, &Item::Object(placement.object.clone()), into);
            }
        }
        Item::Object(id) => {
            if let Some(object) = document.objects.get(id) {
                into.extend(object_items(object));
            }
        }
        _ => {}
    }
}

pub(crate) fn affected_plates(document: &Document, items: &BTreeSet<Item>) -> Vec<PlateId> {
    let touches = |placement: &Placement| {
        items.contains(&Item::Piece(placement.id.clone()))
            || items.contains(&Item::PieceColors(placement.id.clone()))
            || document
                .objects
                .get(&placement.object)
                .is_some_and(|object| object_items(object).any(|item| items.contains(&item)))
    };
    document
        .plates
        .iter()
        .filter(|plate| {
            Item::aspects(&plate.id).iter().any(|item| items.contains(item)) || plate.placements.iter().any(touches)
        })
        .map(|plate| plate.id.clone())
        .collect()
}
