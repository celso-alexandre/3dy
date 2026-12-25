use slicer_editor::Command;
use slicer_model::{Document, Machine, PlacementId, PlateId, Transform};

use crate::outline::{Outline, Outlines, linear};
use crate::pack::{Place, is_separate};
use crate::plate::Reader;

const LEAST_SPREAD: f64 = 1.0;
const SPREAD_BY_HEIGHT: f64 = 0.15;
const ROOM: f64 = 0.5;
const GAP: f64 = 2.0;
const HERE: Place = Place { at: [0.0; 2], steps: 0 };

#[derive(Clone, Debug, PartialEq)]
pub struct Beyond {
    pub piece: PlacementId,
    pub over: [f64; 4],
}

impl Beyond {
    pub fn farthest(&self) -> f64 {
        self.over.iter().copied().fold(0.0, f64::max)
    }

    fn back(&self) -> [f64; 2] {
        let [left, right, front, back] = self.over.map(|over| if over > 0.0 { over + ROOM } else { 0.0 });
        [left - right, front - back]
    }
}

pub fn supports_beyond(document: &Document, machines: &[Machine], plate: &PlateId) -> Vec<Beyond> {
    let Some(plate) = document.plates.iter().find(|own| own.id == *plate) else { return Vec::new() };
    let reader = Reader { document, plate };
    let Some(bed) = reader.bed(machines) else { return Vec::new() };
    let beyond = |placement: &slicer_model::Placement| {
        let object = document.objects.get(&placement.object)?;
        let seen = Outlines.object(object, &linear(&placement.transform))?;
        let foot = reader.support_foot(object, &seen)?;
        let spread = LEAST_SPREAD + SPREAD_BY_HEIGHT * (seen.high - seen.low) + foot;
        let around = seen.hanging.moved([placement.transform.0[9], placement.transform.0[10]]);
        let free = [-around.left(), bed[0] - around.right(), -around.front(), bed[1] - around.back()];
        let over = free.map(|free| (spread - free).max(0.0));
        (over.iter().all(|over| over.is_finite()) && over.iter().any(|over| *over > 0.0)).then(|| Beyond { piece: placement.id.clone(), over })
    };
    plate.placements.iter().filter(|placement| placement.printable).filter_map(beyond).collect()
}

pub fn bring_supports_in(document: &Document, machines: &[Machine], plate: &PlateId) -> Option<Command> {
    let beyond = supports_beyond(document, machines, plate);
    let own = document.plates.iter().find(|own| own.id == *plate)?;
    let reader = Reader { document, plate: own };
    let mut transforms = Vec::new();
    let mut outlines: Vec<Outline> = Vec::new();
    for placement in &own.placements {
        let mut transform: Transform = placement.transform.clone();
        if let Some(beyond) = beyond.iter().find(|beyond| beyond.piece == placement.id) {
            let by = beyond.back();
            (transform.0[9], transform.0[10]) = (transform.0[9] + by[0], transform.0[10] + by[1]);
            transforms.push((placement.id.clone().into(), transform.clone()));
        }
        let object = document.objects.get(&placement.object)?;
        outlines.push(Outlines.object(object, &linear(&transform))?.outline.moved([transform.0[9], transform.0[10]]));
    }
    outlines.extend(reader.tower().map(|tower| tower.outline(tower.at)));
    let is_free = outlines.iter().enumerate().all(|(at, first)| outlines[at + 1..].iter().all(|second| is_separate((first, HERE), (second, HERE), GAP)));
    let command = Command::SetTransforms { transforms };
    (is_free && !beyond.is_empty()).then_some(command)
}
