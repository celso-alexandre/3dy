use std::collections::BTreeSet;

use slicer_model::{Document, Plate};

use crate::Item;
use crate::item::{all_placements, expand};
use crate::primitive::Primitive;

fn mark(document: &Document, marks: &mut BTreeSet<Item>) {
    let plates = document.plates.iter().map(|plate| Item::Plate(plate.id.clone()));
    let objects = document.objects.keys().map(|object| Item::Object(object.clone()));
    let units = document.units.keys().map(|unit| Item::Unit(unit.clone()));
    let profiles = document.profiles.keys().map(|profile| Item::Profile(profile.clone()));
    for item in plates.chain(objects).chain(units).chain(profiles) {
        expand(document, &item, marks);
    }
    for plate in &document.detached {
        marks.extend(Item::aspects(&plate.id));
    }
    marks.extend(document.plates.iter().chain(&document.detached).map(|plate| Item::Accepted(plate.id.clone())));
    for placement in all_placements(document) {
        marks.extend([Item::Piece(placement.id.clone()), Item::PieceColors(placement.id.clone())]);
    }
    marks.extend([Item::PlateOrder, Item::Shelf, Item::Unplaced]);
}

fn share(before: &Document, new: &mut Document) {
    for (id, object) in &mut new.objects {
        let Some(old) = before.objects.get(id) else { continue };
        for part in &mut object.parts {
            let Some(known) = old.parts.iter().find(|known| known.id == part.id) else { continue };
            if known.mesh == part.mesh {
                part.mesh = known.mesh.clone();
            }
            if known.paint == part.paint {
                part.paint = known.paint.clone();
            }
        }
    }
}

pub(crate) fn steps(before: &Document, mut new: Document, marks: &mut BTreeSet<Item>) -> Vec<Primitive> {
    share(before, &mut new);
    new.id = before.id.clone();
    if *before == new {
        return Vec::new();
    }
    mark(before, marks);
    mark(&new, marks);
    let mut steps = Vec::new();
    let Document { objects, profiles, plates, unplaced, detached, shelf, units, .. } = new;
    let is_same = |own: &[Plate], other: &[Plate]| own == other;
    if !is_same(&before.plates, &plates) {
        steps.extend(before.plates.iter().map(|plate| Primitive::RemovePlate(plate.id.clone())));
        steps.extend(plates.into_iter().enumerate().map(|(at, plate)| Primitive::InsertPlate(at, Box::new(plate))));
    }
    if !is_same(&before.detached, &detached) {
        steps.extend(before.detached.iter().map(|plate| Primitive::RemoveDetached(plate.id.clone())));
        steps.extend(detached.into_iter().enumerate().map(|(at, plate)| Primitive::InsertDetached(at, Box::new(plate))));
    }
    if before.unplaced != unplaced {
        steps.extend(before.unplaced.iter().map(|placement| Primitive::RemovePlacement(placement.id.clone())));
        let placed = unplaced.into_iter().enumerate();
        steps.extend(placed.map(|(at, placement)| Primitive::InsertPlacement(None, at, Box::new(placement))));
    }
    let is_kept = |id: &_, object: &_| objects.get(id) == Some(object);
    let gone: Vec<_> = before.objects.iter().filter(|(id, object)| !is_kept(id, object)).map(|(id, _)| id.clone()).collect();
    steps.extend(gone.into_iter().map(Primitive::RemoveObject));
    let added = objects.into_iter().filter(|(id, object)| before.objects.get(id) != Some(object));
    steps.extend(added.map(|(_, object)| Primitive::InsertObject(Box::new(object))));
    steps.extend(before.units.keys().filter(|id| !units.contains_key(*id)).map(|id| Primitive::PutUnit(id.clone(), None)));
    steps.extend(units.into_iter().map(|(id, unit)| Primitive::PutUnit(id, Some(Box::new(unit)))));
    let gone: Vec<_> = before.profiles.iter().filter(|(id, profile)| profiles.get(*id) != Some(profile)).map(|(id, _)| id.clone()).collect();
    steps.extend(gone.into_iter().map(Primitive::RemoveProfile));
    let added = profiles.into_iter().filter(|(id, profile)| before.profiles.get(id) != Some(profile));
    steps.extend(added.map(|(id, profile)| Primitive::InsertProfile(id, Box::new(profile))));
    steps.push(Primitive::Shelf(shelf));
    steps
}
