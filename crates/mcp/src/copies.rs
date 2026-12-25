use std::collections::BTreeSet;
use std::sync::Arc;

use slicer_editor::{Batch, Command, Editor, Origin};
use slicer_model::{Object, ObjectId, Placement, Plate, PlateId};
use slicer_threemf::Source;

use crate::bounds::{Linear, linear, multiply};
use crate::text::say;

const SAME: f64 = 1e-6;

fn is_same_shape(first: &Linear, second: &Linear) -> bool {
    let length = |shape: &Linear, row: usize| (0..3).map(|axis| shape[row * 3 + axis].powi(2)).sum::<f64>();
    let rises = |shape: &Linear| [shape[2], shape[5], shape[8]];
    let across = |shape: &Linear| multiply(shape, &[1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0]);
    let products = |shape: &Linear| {
        let flat = across(shape);
        let dot = |row: usize, other: usize| (0..3).map(|axis| flat[row * 3 + axis] * flat[other * 3 + axis]).sum::<f64>();
        [dot(0, 1), dot(1, 2), dot(0, 2)]
    };
    let turn = |shape: &Linear| {
        let row = |at: usize| [shape[at * 3], shape[at * 3 + 1], shape[at * 3 + 2]];
        let ([a, b, c], [d, e, f], [g, h, i]) = (row(0), row(1), row(2));
        (a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g)).signum()
    };
    let near = |first: [f64; 3], second: [f64; 3]| first.iter().zip(second).all(|(first, second)| (first - second).abs() < SAME * 100.0);
    let lengths = |shape: &Linear| [0, 1, 2].map(|row| length(shape, row));
    near(lengths(first), lengths(second))
        && near(rises(first), rises(second))
        && near(products(first), products(second))
        && turn(first) == turn(second)
}

fn is_same_object(first: &Object, second: &Object) -> bool {
    let has_same_parts = first.parts.len() == second.parts.len()
        && first.parts.iter().zip(&second.parts).all(|(first, second)| {
            Arc::ptr_eq(&first.mesh, &second.mesh)
                && first.kind == second.kind
                && first.color == second.color
                && first.transform == second.transform
                && first.overrides == second.overrides
                && first.paint == second.paint
        });
    has_same_parts
        && first.color == second.color
        && first.overrides == second.overrides
        && first.reserved_colors == second.reserved_colors
}

type Placed<'a> = Vec<(&'a Plate, &'a Placement)>;

fn is_copy(first: (&Object, &Placed), second: (&Object, &Placed)) -> bool {
    let (Some((_, model)), true) = (first.1.first(), is_same_object(first.0, second.0)) else { return false };
    let is_alike = |(plate, placement): &(&Plate, &Placement)| {
        let beside: Option<&PlateId> = first.1.iter().map(|(own, _)| &own.id).find(|own| **own == plate.id);
        let same_colors = first.1.iter().find(|(own, _)| Some(&own.id) == beside).is_none_or(|(_, own)| own.color_map == placement.color_map);
        same_colors
            && model.color_map.keys().eq(placement.color_map.keys())
            && is_same_shape(&linear(&model.transform), &linear(&placement.transform))
    };
    !second.1.is_empty() && second.1.iter().all(is_alike)
}

pub fn link_equal(editor: &mut Editor, source: &Source) -> usize {
    let document = editor.document();
    let placed = |id: &ObjectId| -> Placed {
        let on_plates = document.plates.iter().flat_map(|plate| plate.placements.iter().map(move |placement| (plate, placement)));
        on_plates.filter(|(_, placement)| placement.object == *id).collect()
    };
    if document.objects.len() < 2 || document.unplaced.iter().any(|placement| document.objects.contains_key(&placement.object)) {
        return 0;
    }
    let mut order: Vec<ObjectId> = Vec::new();
    for placement in document.plates.iter().flat_map(|plate| &plate.placements) {
        if !order.contains(&placement.object) {
            order.push(placement.object.clone());
        }
    }
    let mut masters: Vec<(&Object, Placed)> = Vec::new();
    let mut commands = Vec::new();
    let mut linked = 0;
    let mut with_copies: BTreeSet<&ObjectId> = BTreeSet::new();
    for id in &order {
        let Some(object) = document.objects.get(id) else { continue };
        let own = placed(id);
        let Some((master, _)) = masters.iter().find(|(master, places)| is_copy((master, places), (object, &own)) && source.attachments(master) == source.attachments(object)) else {
            masters.push((object, own));
            continue;
        };
        linked += 1;
        with_copies.extend([&master.id, id]);
        commands.push(Command::RemovePieces { pieces: own.iter().map(|(_, placement)| placement.id.clone().into()).collect() });
        for (index, (plate, placement)) in own.iter().enumerate() {
            let name = format!("copy {} {index}", id.0);
            commands.push(Command::AddPiece {
                name: Some(name.clone()),
                plate: Some(plate.id.clone().into()),
                object: master.id.clone().into(),
                transform: placement.transform.clone(),
                color_map: placement.color_map.clone(),
            });
            if !placement.printable {
                commands.push(Command::SetPrintable { piece: slicer_editor::PieceTarget::New(name), printable: false });
            }
        }
    }
    let gone = |object: &ObjectId| document.objects.contains_key(object) && masters.iter().all(|(master, _)| master.id != *object);
    let no_kits = document.units.values().filter(|unit| unit.members.iter().any(|member| with_copies.contains(&member.object)));
    for unit in no_kits {
        let kept = unit.members.iter().map(|member| &member.object).filter(|object| !gone(object)).skip(1);
        commands.extend(kept.map(|object| Command::LeaveUnit { name: None, object: object.clone().into() }));
    }
    if commands.is_empty() || editor.run(Batch::new(Origin::Person, say!("step.link_equal"), commands)).is_err() {
        return 0;
    }
    linked
}
