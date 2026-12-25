use std::collections::BTreeSet;

use slicer_model::Document;

use crate::Item;
use crate::transaction::Counters;
use crate::units::settle;

pub(crate) fn repair(document: &mut Document, counters: &mut Counters) -> Vec<Item> {
    let mut repaired = Vec::new();
    let mut plates = BTreeSet::new();
    let mut pieces = BTreeSet::new();
    let Document { plates: placed, detached, unplaced, objects, .. } = document;
    for plate in placed.iter_mut().chain(detached.iter_mut()) {
        if !plates.insert(plate.id.clone()) {
            plate.id = counters.plate();
            repaired.push(Item::Plate(plate.id.clone()));
        }
    }
    let on_plates = placed.iter_mut().flat_map(|plate| &mut plate.placements);
    let on_detached = detached.iter_mut().flat_map(|plate| &mut plate.placements);
    for placement in on_plates.chain(unplaced).chain(on_detached) {
        if !pieces.insert(placement.id.clone()) {
            placement.id = counters.piece();
            repaired.push(Item::Piece(placement.id.clone()));
        }
    }
    for (id, object) in objects {
        if object.id != *id {
            object.id = id.clone();
            repaired.push(Item::Object(id.clone()));
        }
        let mut parts = BTreeSet::new();
        for part in &mut object.parts {
            if !parts.insert(part.id.clone()) {
                part.id = counters.part();
                repaired.push(Item::Part(id.clone(), part.id.clone()));
            }
        }
    }
    for (id, unit) in settle(document, counters) {
        match unit {
            Some(unit) => drop(document.units.insert(id, unit)),
            None => drop(document.units.remove(&id)),
        }
    }
    for (id, unit) in &mut document.units {
        unit.id.clone_from(id);
    }
    repaired
}
