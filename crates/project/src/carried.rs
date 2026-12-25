use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Carried {
    pub(crate) unknown: Option<Unknown>,
    pub(crate) newer: Option<Vec<u8>>,
}

impl Carried {
    pub fn newer_project(&self) -> Option<&[u8]> {
        self.newer.as_deref()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Unknown {
    Value(Value),
    Fields(Vec<(String, Unknown)>),
    Items(Vec<(Item, Unknown)>),
    Slots(Vec<Slot>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    known: Value,
    uses: BTreeSet<(String, String)>,
    unknown: Option<Unknown>,
}

const IDENTIFIERS: [&str; 3] = ["id", "token", "object"];
const SLOT_FIELDS: [(&str, u32); 5] =
    [("profile", 4), ("color", 4), ("feeder_place", 1), ("changes", 1), ("name", 1)];
const SAME_USE: u32 = 100;
const ONLY_EQUAL: u32 = 120;
const EQUAL: u32 = 50;
const UNMOVED: u32 = 200;
const LIKELY: u32 = 8;

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Identifier(&'static str, String),
    Equal(Value),
}

impl Item {
    fn of(known: &Value) -> Self {
        IDENTIFIERS
            .into_iter()
            .find_map(|field| Some(Self::Identifier(field, known.get(field)?.as_str()?.to_owned())))
            .unwrap_or_else(|| Self::Equal(known.clone()))
    }

    fn matches(&self, value: &Value) -> bool {
        match self {
            Self::Identifier(field, text) => value.get(field).and_then(Value::as_str) == Some(text),
            Self::Equal(known) => value == known,
        }
    }
}

pub fn difference(original: &Value, known: &Value) -> Option<Unknown> {
    match (original, known) {
        (Value::Object(original), Value::Object(known)) => {
            let fields: Vec<_> = original
                .iter()
                .filter_map(|(field, value)| {
                    let unknown = match known.get(field) {
                        None => Some(Unknown::Value(value.clone())),
                        Some(known) if field == "shelf" => slots(value, known, &Value::Null),
                        Some(known) if field == "settings" && original.contains_key("placements") => {
                            let placements = original.get("placements").unwrap_or(&Value::Null);
                            plate_settings(value, known, placements)
                        }
                        Some(known) => difference(value, known),
                    };
                    Some((field.clone(), unknown?))
                })
                .collect();
            (!fields.is_empty()).then_some(Unknown::Fields(fields))
        }
        (Value::Array(original), Value::Array(known)) => {
            let items: Vec<_> = original
                .iter()
                .zip(known)
                .filter_map(|(original, known)| Some((Item::of(known), difference(original, known)?)))
                .collect();
            (!items.is_empty()).then_some(Unknown::Items(items))
        }
        _ => None,
    }
}

fn plate_settings(original: &Value, known: &Value, placements: &Value) -> Option<Unknown> {
    let mut fields = match difference(original, known) {
        Some(Unknown::Fields(fields)) => fields,
        _ => Vec::new(),
    };
    fields.retain(|(field, _)| field != "palette");
    if let Some(palette) = slots(original.get("palette")?, known.get("palette")?, placements) {
        fields.push(("palette".to_owned(), palette));
    }
    (!fields.is_empty()).then_some(Unknown::Fields(fields))
}

fn slots(original: &Value, known: &Value, placements: &Value) -> Option<Unknown> {
    let (original, known) = (original.as_array()?, known.as_array()?);
    let mut uses = slot_uses(placements);
    let slots: Vec<Slot> = original
        .iter()
        .zip(known)
        .enumerate()
        .map(|(place, (original, known))| Slot {
            known: known.clone(),
            uses: uses.remove(&place).unwrap_or_default(),
            unknown: difference(original, known),
        })
        .collect();
    slots.iter().any(|slot| slot.unknown.is_some()).then_some(Unknown::Slots(slots))
}

fn slot_uses(placements: &Value) -> BTreeMap<usize, BTreeSet<(String, String)>> {
    let mut uses: BTreeMap<usize, BTreeSet<(String, String)>> = BTreeMap::new();
    for placement in placements.as_array().into_iter().flatten() {
        let (Some(id), Some(colors)) = (placement["id"].as_str(), placement["colors"].as_object()) else {
            continue;
        };
        for (color, slot) in colors {
            if let Some(slot) = slot.as_u64().and_then(|slot| usize::try_from(slot).ok()) {
                uses.entry(slot).or_default().insert((id.to_owned(), color.clone()));
            }
        }
    }
    uses
}

fn merge_slots(target: &mut [Value], slots: &[Slot], placements: &Value) {
    let uses = slot_uses(placements);
    let nothing = BTreeSet::new();
    let mut pairs = Vec::new();
    for (old, slot) in slots.iter().enumerate() {
        for (new, value) in target.iter().enumerate() {
            let score = likeness(slots, target, (old, slot), (new, value), uses.get(&new).unwrap_or(&nothing));
            if score >= LIKELY || old == new && slots.len() <= target.len() {
                pairs.push((Reverse(score), old.abs_diff(new), old, new));
            }
        }
    }
    pairs.sort();
    let (mut followed, mut taken) = (BTreeSet::new(), BTreeSet::new());
    for (_, _, old, new) in pairs {
        if followed.contains(&old) || taken.contains(&new) {
            continue;
        }
        followed.insert(old);
        taken.insert(new);
        if let Some(unknown) = &slots[old].unknown {
            merge(&mut target[new], unknown);
        }
    }
}

fn likeness(
    slots: &[Slot],
    target: &[Value],
    (old, slot): (usize, &Slot),
    (new, value): (usize, &Value),
    uses: &BTreeSet<(String, String)>,
) -> u32 {
    let equal = slot.known == *value;
    let once = |count: usize| count == 1;
    let mut score = if !equal {
        0
    } else if old == new {
        UNMOVED
    } else if once(slots.iter().filter(|other| other.known == slot.known).count())
        && once(target.iter().filter(|other| **other == slot.known).count())
    {
        ONLY_EQUAL
    } else {
        EQUAL
    };
    if !slot.uses.is_disjoint(uses) {
        score += SAME_USE;
    }
    score + SLOT_FIELDS.iter().filter(|(field, _)| slot.known[*field] == value[*field]).map(|(_, worth)| worth).sum::<u32>()
}

pub fn merge_project(project: &mut Value, unknown: &Unknown) {
    let (Value::Object(project), Unknown::Fields(fields)) = (project, unknown) else {
        return;
    };
    for (field, unknown) in fields {
        match (field.as_str(), unknown) {
            ("plates" | "detached", Unknown::Items(items)) => {
                for (item, unknown) in items {
                    let plate = project
                        .iter_mut()
                        .filter(|(field, _)| ["plates", "detached"].contains(&field.as_str()))
                        .filter_map(|(_, plates)| plates.as_array_mut())
                        .flatten()
                        .find(|plate| item.matches(plate));
                    if let Some(plate) = plate {
                        merge_plate(plate, unknown);
                    }
                }
            }
            _ => merge_field(project, field, unknown),
        }
    }
}

fn merge_plate(plate: &mut Value, unknown: &Unknown) {
    let placements = plate["placements"].clone();
    let (Value::Object(plate), Unknown::Fields(fields)) = (plate, unknown) else {
        return;
    };
    for (field, unknown) in fields {
        match (field.as_str(), unknown, plate.get_mut(field)) {
            ("settings", Unknown::Fields(fields), Some(Value::Object(settings))) => {
                for (field, unknown) in fields {
                    match (unknown, settings.get_mut(field)) {
                        (Unknown::Slots(slots), Some(Value::Array(palette))) => merge_slots(palette, slots, &placements),
                        _ => merge_field(settings, field, unknown),
                    }
                }
            }
            _ => merge_field(plate, field, unknown),
        }
    }
}

pub fn merge(target: &mut Value, unknown: &Unknown) {
    match (target, unknown) {
        (Value::Object(target), Unknown::Fields(fields)) => {
            for (field, unknown) in fields {
                merge_field(target, field, unknown);
            }
        }
        (Value::Array(target), Unknown::Slots(slots)) => merge_slots(target, slots, &Value::Null),
        (Value::Array(target), Unknown::Items(items)) => {
            let places: Vec<Option<usize>> = items
                .iter()
                .map(|(item, _)| target.iter().position(|value| item.matches(value)))
                .collect();
            for (place, (_, unknown)) in places.into_iter().zip(items) {
                if let Some(value) = place.and_then(|place| target.get_mut(place)) {
                    merge(value, unknown);
                }
            }
        }
        _ => {}
    }
}

fn merge_field(target: &mut Map<String, Value>, field: &str, unknown: &Unknown) {
    match (target.get_mut(field), unknown) {
        (None, Unknown::Value(value)) => {
            target.insert(field.to_owned(), value.clone());
        }
        (Some(value), unknown) => merge(value, unknown),
        (None, _) => {}
    }
}
