use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use slicer_editor::effective;
use slicer_model::{Document, Machine, PlacementId, Plate, SettingValue};

use super::round;
use crate::aliases::Aliases;
use crate::answer::fields;
use crate::bounds::{Bounds, Measures};
use crate::layout::Rectangle;

const MOST_LISTED: usize = 8;
const TOLERANCE: f64 = 0.05;

fn first_text(value: &SettingValue) -> &str {
    match value {
        SettingValue::One(text) => text,
        SettingValue::Many(texts) => texts.first().map_or("", String::as_str),
    }
}

fn points(value: &SettingValue) -> Vec<[f64; 2]> {
    let texts: Vec<&str> = match value {
        SettingValue::One(text) => text.split(',').collect(),
        SettingValue::Many(texts) => texts.iter().map(String::as_str).collect(),
    };
    let point = |text: &str| {
        let (x, y) = text.trim().split_once('x')?;
        Some([x.parse().ok()?, y.parse().ok()?])
    };
    texts.into_iter().filter_map(point).collect()
}

fn around(points: &[[f64; 2]]) -> Option<Rectangle> {
    let fold = |axis: usize, pick: fn(f64, f64) -> f64| points.iter().map(|point| point[axis]).reduce(pick);
    let low = [fold(0, f64::min)?, fold(1, f64::min)?];
    let high = [fold(0, f64::max)?, fold(1, f64::max)?];
    (low[0] < high[0] && low[1] < high[1]).then_some(Rectangle { low, high })
}

pub fn bed(document: &Document, machines: &[Machine], plate: &Plate) -> Option<[f64; 3]> {
    if let Some(machine) = machines.iter().find(|machine| Some(&machine.id) == plate.machine.as_ref()) {
        return Some(machine.bed.map(f64::from));
    }
    let printer = |key: &str| effective(&document.profiles, &plate.settings.printer, key);
    let area = around(&points(printer("printable_area")?))?;
    let height = printer("printable_height").and_then(|value| first_text(value).parse().ok()).unwrap_or(f64::INFINITY);
    Some([area.high[0], area.high[1], height])
}

fn flat(bounds: &Bounds) -> Rectangle {
    Rectangle { low: [bounds.low[0], bounds.low[1]], high: [bounds.high[0], bounds.high[1]] }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Trouble {
    OutsideBed(PlacementId),
    MayTouch(PlacementId, PlacementId),
    NoPlaceForTower,
    SupportsNearEdge(PlacementId),
}

const SUPPORTS: &str = "supports_may_leave_the_bed";
const SUPPORTS_FIX: &str = "likely, not certain: move these pieces away from the edge, or slice to know";

pub fn troubles(
    document: &Document,
    machines: &[Machine],
    measures: &mut Measures,
    plate: &Plate,
) -> BTreeSet<Trouble> {
    let mut found = BTreeSet::new();
    let mut placed: Vec<(&PlacementId, Bounds)> = Vec::with_capacity(plate.placements.len());
    for placement in &plate.placements {
        let object = document.objects.get(&placement.object);
        if let Some(bounds) = object.and_then(|object| measures.piece(object, placement)) {
            placed.push((&placement.id, bounds));
        }
    }
    if let Some(bed) = bed(document, machines, plate) {
        for (id, bounds) in &placed {
            let is_outside =
                (0..2).any(|axis| bounds.low[axis] < -TOLERANCE || bounds.high[axis] > bed[axis] + TOLERANCE);
            if is_outside || bounds.size()[2] > bed[2] + TOLERANCE {
                found.insert(Trouble::OutsideBed((*id).clone()));
            }
        }
    }
    placed.sort_by(|first, second| first.1.low[0].total_cmp(&second.1.low[0]));
    for (index, (id, bounds)) in placed.iter().enumerate() {
        for (other, near) in placed[index + 1..].iter().take_while(|(_, near)| near.low[0] < bounds.high[0] - TOLERANCE)
        {
            let shrunk = Rectangle {
                low: flat(bounds).low.map(|low| low + TOLERANCE),
                high: flat(bounds).high.map(|high| high - TOLERANCE),
            };
            if shrunk.overlaps(&flat(near)) {
                found.insert(Trouble::MayTouch((*id).clone(), (*other).clone()));
            }
        }
    }
    if crate::tower::lacks_place(document, machines, &plate.id) {
        found.insert(Trouble::NoPlaceForTower);
    }
    found.extend(slicer_layout::supports_beyond(document, machines, &plate.id).into_iter().map(|beyond| Trouble::SupportsNearEdge(beyond.piece)));
    found
}

pub fn describe(troubles: &BTreeSet<Trouble>, plate: &str, aliases: &mut Aliases) -> Vec<Value> {
    let mut groups: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for trouble in troubles {
        let (code, text) = match trouble {
            Trouble::NoPlaceForTower => {
                groups.entry("purge_tower_has_no_place").or_default();
                continue;
            }
            Trouble::OutsideBed(piece) => ("outside_bed", aliases.piece(piece)),
            Trouble::SupportsNearEdge(piece) => (SUPPORTS, aliases.piece(piece)),
            Trouble::MayTouch(first, second) => {
                ("may_touch", format!("{} {}", aliases.piece(first), aliases.piece(second)))
            }
        };
        groups.entry(code).or_default().push(text);
    }
    let group = |(code, pieces): (&str, Vec<String>)| {
        let more = pieces.len().saturating_sub(MOST_LISTED);
        let listed: Vec<&String> = pieces.iter().take(MOST_LISTED).collect();
        fields([
            ("problem", json!(code)),
            ("plate", json!(plate)),
            ("pieces", if listed.is_empty() { Value::Null } else { json!(listed) }),
            ("fix", if code == "purge_tower_has_no_place" { json!(crate::tower::HOW_TO_FIT) } else if code == SUPPORTS { json!(SUPPORTS_FIX) } else { Value::Null }),
            ("more", if more > 0 { json!(more) } else { Value::Null }),
        ])
    };
    groups.into_iter().map(group).collect()
}

pub fn size(bounds: &Bounds) -> Value {
    json!(bounds.size().map(round))
}
