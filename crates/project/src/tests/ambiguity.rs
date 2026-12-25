use slicer_model::*;

use super::edits::fixture;
use super::generate::settle;
use super::outside::noise;
use super::simulate::*;
use crate::{Carried, Notice, PlateDoubt};

fn touched(document: &Document, tokens: Tokens) -> File {
    let mut file = save(document, &Carried::default(), tokens);
    noise(&mut file);
    file
}

fn doubted(notices: &[Notice]) -> Vec<&PlateId> {
    let mut plates = Vec::new();
    for notice in notices {
        if let Notice::CheckPlate { plate, .. } = notice {
            plates.push(plate);
        }
    }
    plates
}

fn with_labels(labels: [&str; 3]) -> Document {
    let mut document = fixture();
    for (plate, label) in document.plates.iter_mut().zip(labels) {
        plate.label = label.into();
    }
    document
}

#[test]
fn identical_pieces_are_told_apart_by_their_tokens() {
    for labels in [["", "", ""], ["Same", "Same", "Same"], ["A", "B", "C"]] {
        let document = with_labels(labels);
        let mut file = touched(&document, Tokens::PerCopy);
        file.plates.rotate_left(1);
        let result = reopen(&file);
        let expected: Vec<Plate> = [1, 2, 0].map(|index| document.plates[index].clone()).into();
        assert_eq!(result.document.plates, expected);
        assert_eq!(result.notices, vec![]);
    }
}

#[test]
fn stripped_tokens_with_different_settings_are_recognized_but_doubted() {
    let document = with_labels(["", "", ""]);
    let mut file = touched(&document, Tokens::PerCopy);
    file.objects.iter_mut().for_each(|object| object.token = None);
    file.plates.rotate_left(1);
    let result = reopen(&file);
    let expected: Vec<Plate> = [1, 2, 0].map(|index| document.plates[index].clone()).into();
    assert_eq!(result.document.plates, expected);
    assert_eq!(doubted(&result.notices).len(), 3);
}

#[test]
fn indistinguishable_plates_are_never_guessed_silently() {
    let mut document = with_labels(["", "", ""]);
    let first = document.plates[0].clone();
    for (index, plate) in document.plates.iter_mut().enumerate() {
        plate.settings.palette = first.settings.palette.clone();
        plate.settings.process = first.settings.process.clone();
        plate.placements[0].color_map = first.placements[0].color_map.clone();
        plate.settings.printer.changes.insert("travel_height".into(), super::generate::one(&index.to_string()));
    }
    for tokens in [Tokens::PerMaster, Tokens::PerCopy] {
        let mut file = touched(&document, tokens);
        if tokens == Tokens::PerCopy {
            file.objects.iter_mut().for_each(|object| object.token = None);
        }
        file.plates.remove(0);
        let result = reopen(&file);
        for plate in &result.document.plates {
            let added = result.notices.iter().any(|notice| matches!(notice, Notice::PlateAdded { plate: new, .. } if *new == plate.id));
            assert!(added || doubted(&result.notices).contains(&&plate.id), "{tokens:?} {:?}", result.notices);
        }
    }
}

#[test]
fn equal_labels_without_pieces_are_doubted() {
    let mut document = with_labels(["Same", "Same", "Other"]);
    document.plates.iter_mut().for_each(|plate| plate.placements.clear());
    let object = document.objects.values().next().unwrap().id.clone();
    let mut kept = fixture().plates.remove(0).placements.remove(0);
    kept.object = object;
    document.unplaced.push(kept);
    settle(&mut document);
    let result = reopen(&touched(&document, Tokens::PerCopy));
    assert_eq!(result.document, document);
    assert_eq!(doubted(&result.notices), [&document.plates[0].id, &document.plates[1].id]);
}

#[test]
fn empty_plates_without_a_label_are_doubted_after_an_outside_save() {
    let mut document = with_labels(["", "", ""]);
    document.plates[1].placements.clear();
    document.plates[2].placements.clear();
    settle(&mut document);
    let untouched = reopen(&save(&document, &Carried::default(), Tokens::PerCopy));
    assert_eq!((untouched.document, untouched.notices), (document.clone(), vec![]));
    let mut file = touched(&document, Tokens::PerCopy);
    let result = reopen(&file);
    assert_eq!(result.document, document);
    assert_eq!(doubted(&result.notices), [&document.plates[1].id, &document.plates[2].id]);
    file.plates.remove(1);
    let result = reopen(&file);
    assert_eq!(result.document.plates[0], document.plates[0]);
    assert_eq!(result.document.detached.len(), 1);
    assert_eq!(doubted(&result.notices).len(), 1);
}

#[test]
fn a_label_alone_is_doubted() {
    let document = with_labels(["A", "B", "C"]);
    let mut file = touched(&document, Tokens::PerCopy);
    for object in &mut file.objects {
        object.token = None;
        object.name = "replaced".into();
    }
    let result = reopen(&file);
    let settings = |document: &Document| document.plates.iter().map(|plate| plate.settings.process.clone()).collect::<Vec<_>>();
    assert_eq!(settings(&result.document), settings(&document));
    assert_eq!(doubted(&result.notices).len(), 3);
}

#[test]
fn swapped_labels_follow_the_pieces_and_are_doubted() {
    let document = with_labels(["A", "B", "C"]);
    let mut file = touched(&document, Tokens::PerCopy);
    file.plates[0].label = "B".into();
    file.plates[1].label = "A".into();
    let result = reopen(&file);
    assert_eq!(result.document.plates[0].settings, document.plates[0].settings);
    let labels = result.notices.iter().filter(|notice| {
        matches!(notice, Notice::CheckPlate { doubts, .. } if matches!(doubts[..], [PlateDoubt::LabelOfAnotherPlate { .. }]))
    });
    assert_eq!(labels.count(), 2);
}

#[test]
fn a_new_plate_with_pieces_from_several_plates_is_doubted() {
    let document = with_labels(["A", "B", "C"]);
    let mut file = touched(&document, Tokens::PerCopy);
    let items: Vec<Item> = file.plates.iter().take(2).map(|plate| plate.items[0].clone()).collect();
    let mut new = FilePlate { origin: None, label: "New".into(), settings: Settings::new(), changes: Default::default(), items: vec![] };
    for mut item in items {
        file.objects.push(file.objects[item.object].clone());
        item.object = file.objects.len() - 1;
        new.items.push(item);
    }
    file.plates.push(new);
    let result = reopen(&file);
    assert_eq!(result.document.plates[..3], document.plates[..]);
    assert_eq!(doubted(&result.notices), [&result.document.plates[3].id]);
}

#[test]
fn a_deleted_twin_filament_is_doubted() {
    let mut document = with_labels(["A", "B", "C"]);
    let palette = &mut document.plates[0].settings.palette;
    palette[1] = palette[0].clone();
    palette[1].filament.changes.insert("nozzle_temperature".into(), super::generate::one("250"));
    document.plates.truncate(1);
    let mut file = touched(&document, Tokens::PerCopy);
    file.filaments.remove(0);
    for (index, record) in file.filaments.iter_mut().enumerate() {
        record.position = exchange::FileFilament(index as u8 + 1);
    }
    file.objects[0].color = 1;
    file.objects[0].parts.iter_mut().for_each(|part| part.paint = Default::default());
    let result = reopen(&file);
    let unclear = |doubt: &PlateDoubt| matches!(doubt, PlateDoubt::FilamentUnclear { .. });
    assert!(result.notices.iter().any(|notice| matches!(notice, Notice::CheckPlate { doubts, .. } if doubts.iter().any(unclear))));
}
