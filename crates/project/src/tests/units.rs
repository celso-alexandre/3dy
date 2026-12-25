use std::num::NonZeroU32;

use slicer_model::*;

use super::edits::fixture;
use super::generate::{one, settle};
use super::outside::noise;
use super::simulate::*;
use crate::{Carried, Notice, Reconciled};

pub fn check(original: &Document, result: &Reconciled, context: &str) {
    let document = &result.document;
    let members: Vec<&ObjectId> =
        document.units.values().flat_map(|unit| &unit.members).map(|member| &member.object).collect();
    let mut sorted = members.clone();
    sorted.sort();
    assert_eq!(sorted, document.objects.keys().collect::<Vec<_>>(), "{context}");
    let pieces = |object: &ObjectId| {
        let placements = document.plates.iter().flat_map(|plate| &plate.placements);
        placements.filter(|placement| placement.object == *object).count()
    };
    for (id, unit) in &document.units {
        assert_eq!(*id, unit.id, "{context}");
        let enough = |count: u32| {
            unit.members.iter().all(|member| (count * member.quantity.get()) as usize >= pieces(&member.object))
        };
        assert!(enough(unit.count) && (unit.count == 0 || !enough(unit.count - 1)), "{context}: {unit:?}");
        let quantity = |member: &UnitMember| {
            let before = original.units.get(id).and_then(|unit| unit.members.iter().find(|old| old.object == member.object));
            before.is_none_or(|before| before.quantity == member.quantity)
        };
        assert!(unit.members.iter().all(quantity), "{context}");
        assert!(original.units.contains_key(id) || unit.members.len() == 1, "{context}");
    }
    let mut expected = Vec::new();
    for (id, unit) in &original.units {
        let found = document.units.get(id).map_or(0, |unit| unit.count);
        if found != unit.count {
            expected.push(Notice::UnitCountChanged { unit: id.clone(), saved: unit.count, found });
        }
        for member in &unit.members {
            let owner = document.units.values().find(|unit| unit.members.iter().any(|other| other.object == member.object));
            assert!(owner.is_none_or(|owner| owner.id == *id), "{context}");
        }
    }
    let notices = result.notices.iter().filter(|notice| matches!(notice, Notice::UnitCountChanged { .. }));
    assert_eq!(notices.cloned().collect::<Vec<_>>(), expected, "{context}");
}

fn copies(document: &mut Document, count: usize) {
    let pieces = &mut document.plates[0].placements;
    for number in 1..count {
        let mut copy = pieces[0].clone();
        copy.id = PlacementId(format!("copy-{number}"));
        copy.transform.0[9] = number as f64 * 30.0;
        pieces.push(copy);
    }
    settle(document);
}

fn twelve() -> Document {
    let mut document = fixture();
    document.plates.truncate(1);
    copies(&mut document, 12);
    document
}

fn saved(document: &Document) -> File {
    let mut file = save(document, &Carried::default(), Tokens::PerCopy);
    noise(&mut file);
    file
}

fn split_copies(file: &mut File) {
    for place in 1..file.plates[0].items.len() {
        let object = file.plates[0].items[place].object;
        file.objects.push(file.objects[object].clone());
        file.plates[0].items[place].object = file.objects.len() - 1;
    }
}

fn counts(document: &Document) -> Vec<u32> {
    document.units.values().map(|unit| unit.count).collect()
}

#[test]
fn copies_returned_as_equal_objects_are_linked_again() {
    let original = twelve();
    let mut file = saved(&original);
    split_copies(&mut file);
    let result = reopen(&file);
    assert_eq!(result.document, original);
    assert_eq!(result.notices, vec![]);
}

#[test]
fn a_copy_changed_elsewhere_gets_its_own_unit() {
    let original = twelve();
    let mut file = saved(&original);
    split_copies(&mut file);
    let changed = file.plates[0].items[5].object;
    file.objects[changed].settings.insert("wall_loops".into(), one("9"));
    let result = reopen(&file);
    assert_eq!(result.document.objects.len(), 2);
    let master = original.objects.keys().next().unwrap();
    assert_eq!(result.document.units[&UnitId("u1".into())].members[0].object, *master);
    assert_eq!(counts(&result.document), [11, 1]);
    check(&original, &result, "changed copy");
}

#[test]
fn removed_and_added_pieces_are_kept_and_reported() {
    let original = twelve();
    for (removed, added, found) in [(5, 0, 7), (0, 2, 14), (12, 0, 0)] {
        let mut file = saved(&original);
        let items = &mut file.plates[0].items;
        let extra = items[0].clone();
        items.drain(..removed);
        items.extend((0..added).map(|_| extra.clone()));
        if items.is_empty() {
            file.outside.push(extra);
        }
        let result = reopen(&file);
        let changed = Notice::UnitCountChanged { unit: UnitId("u1".into()), saved: 12, found };
        assert!(result.notices.contains(&changed), "{:?}", result.notices);
        assert_eq!(result.document.plates[0].placements.len(), found as usize);
        assert_eq!(counts(&result.document), [found]);
    }
}

#[test]
fn a_removed_unit_still_reports_its_number() {
    let original = twelve();
    let mut file = saved(&original);
    file.plates[0].items.clear();
    file.objects.clear();
    let result = reopen(&file);
    assert!(result.document.units.is_empty() && result.document.objects.is_empty());
    let changed = Notice::UnitCountChanged { unit: UnitId("u1".into()), saved: 12, found: 0 };
    assert!(result.notices.contains(&changed));
}

fn box_with_feet() -> Document {
    let mut document = twelve();
    let feet = ObjectId("feet".into());
    let mut object = document.objects.values().next().unwrap().clone();
    object.id = feet.clone();
    object.name = "foot".into();
    object.parts[0].id = PartId("foot-part".into());
    document.objects.insert(feet.clone(), object);
    let pieces = document.plates[0].placements.clone();
    for (number, piece) in (0..48).zip(pieces.iter().cycle()) {
        let id = PlacementId(format!("foot-{number}"));
        document.plates[0].placements.push(Placement { id, object: feet.clone(), ..piece.clone() });
    }
    let unit = document.units.values_mut().next().unwrap();
    unit.members.push(UnitMember { object: feet, quantity: NonZeroU32::new(4).unwrap() });
    settle(&mut document);
    document
}

#[test]
fn a_unit_of_several_objects_is_restored_and_rounded_up() {
    let original = box_with_feet();
    assert_eq!(counts(&original), [12]);
    let mut file = saved(&original);
    assert_eq!(reopen(&file).document, original);
    file.plates[0].items.pop();
    let uneven = reopen(&file);
    assert_eq!((counts(&uneven.document), uneven.notices), (vec![12], vec![]));
    let boxes = file.plates[0].items[0].object;
    file.plates[0].items.retain(|item| item.object != boxes);
    file.plates[0].items.truncate(41);
    file.objects.truncate(2);
    let fewer = reopen(&file);
    assert_eq!(counts(&fewer.document), [11]);
    check(&original, &fewer, "fewer feet");
}

#[test]
fn a_new_object_gets_its_own_unit() {
    let original = twelve();
    let mut file = saved(&original);
    let mut new = file.objects[0].clone();
    new.token = None;
    new.name = "new".into();
    file.objects.push(new);
    for _ in 0..3 {
        let item = Item { object: file.objects.len() - 1, ..file.plates[0].items[0].clone() };
        file.plates[0].items.push(item);
    }
    let result = reopen(&file);
    assert_eq!(counts(&result.document), [12, 3]);
    check(&original, &result, "new object");
}

#[test]
fn files_without_an_applied_project_still_have_units() {
    for json in [&b""[..], b"{}"] {
        let mut file = saved(&twelve());
        file.json = json.to_vec();
        assert_eq!(counts(&reopen(&file).document), [12]);
    }
}

#[test]
fn projects_without_units_and_bad_members_are_accepted() {
    let original = twelve();
    let mut file = saved(&original);
    let mut value: serde_json::Value = serde_json::from_slice(&file.json).unwrap();
    let good = value["units"][0].clone();
    value["units"][0]["members"] = serde_json::json!([{ "object": "nobody", "quantity": 1 }, good["members"][0]]);
    value["units"].as_array_mut().unwrap().push(serde_json::json!({ "id": "u2", "members": good["members"], "count": 12 }));
    file.json = serde_json::to_vec(&value).unwrap();
    assert_eq!(reopen(&file).document, original);
    value.as_object_mut().unwrap().remove("units");
    file.json = serde_json::to_vec(&value).unwrap();
    assert_eq!(reopen(&file).document, original);
    value["units"] = serde_json::json!([{ "id": "u1", "members": [{ "object": "object-1", "quantity": 0 }], "count": 1 }]);
    file.json = serde_json::to_vec(&value).unwrap();
    assert!(matches!(reopen(&file).notices[0], Notice::ProjectDamaged { .. }));
}
