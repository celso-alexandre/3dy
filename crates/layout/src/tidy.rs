use std::collections::BTreeSet;

use slicer_editor::Command;
use slicer_model::{Document, Full, Machine, ObjectId, Placement, PlateId, Unit};

use crate::outline::Outlines;
use crate::overlap::{overlapping, pull_apart, standing};
use crate::pack::Effort;
use crate::plate::{Problem, Reader, fill, levels, together};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TidyProblem {
    TooFull { units: u32, fit: u32 },
    DoesNotFit,
    NotPossible,
}

fn only_unit<'a>(document: &'a Document, placements: &[Placement]) -> Option<&'a Unit> {
    let objects: BTreeSet<&ObjectId> = placements.iter().map(|placement| &placement.object).collect();
    let mut units = document.units.values().filter(|unit| unit.members.iter().any(|member| objects.contains(&member.object)));
    units.next().filter(|_| units.next().is_none())
}

fn keeps_every_piece(plate: &[Placement], commands: &[Command]) -> bool {
    let placed: BTreeSet<_> = commands
        .iter()
        .filter_map(|command| match command {
            Command::SetTransforms { transforms } => Some(transforms.iter().map(|(piece, _)| piece.clone())),
            _ => None,
        })
        .flatten()
        .collect();
    let is_safe = |command: &Command| matches!(command, Command::SetTransforms { .. } | Command::ChangeSettings { .. });
    commands.iter().all(is_safe) && plate.iter().all(|placement| placed.contains(&placement.id.clone().into()))
}

pub fn tidy_plate(document: &Document, machines: &[Machine], plate: &PlateId) -> Result<Vec<Command>, TidyProblem> {
    let own = document.plates.iter().find(|own| own.id == *plate).ok_or(TidyProblem::NotPossible)?;
    let reader = Reader { document, plate: own };
    let unit = only_unit(document, &own.placements);
    let full = document.units.values().filter(|unit| own.placements.iter().any(|placement| unit.members.iter().any(|member| member.object == placement.object))).find_map(|unit| unit.full);
    let wider = full.map_or(Full { extra_gap_tenths: 40, is_tight: false }, Full::wider);
    let arranged = |full: Full| {
        let found = together(&reader, machines, &[], full).ok().flatten().map(|(commands, _)| commands);
        found.filter(|commands| keeps_every_piece(&own.placements, commands))
    };
    if let Some(commands) = arranged(wider) {
        return Ok(if is_there(&own.placements, &commands) { Vec::new() } else { commands });
    }
    let bed = reader.bed(machines).ok_or(TidyProblem::NotPossible)?;
    let is_outside = || own.placements.iter().any(|placement| {
        standing(document, placement, &placement.transform).is_none_or(|outline| -outline.left() < 0.0 || -outline.front() < 0.0 || outline.right() > bed[0] || outline.back() > bed[1])
    });
    let units = unit.map(|unit| own.placements.iter().filter(|placement| placement.object == unit.members[0].object).count() as u32 / unit.members[0].quantity.get());
    if overlapping(document, plate).is_empty() && !is_outside() {
        let roomy = [Full::default()].into_iter().filter(|roomy| full.is_some_and(|full| full != *roomy)).find_map(arranged);
        if let Some(commands) = roomy {
            return Ok(commands);
        }
        return Err(crowded(document, machines, plate, unit, units, wider));
    }
    let tries = full.into_iter().chain(levels(0)).chain([Full::TIGHT]);
    if let Some(commands) = tries.into_iter().find_map(arranged) {
        return Ok(commands);
    }
    if let Some(commands) = pull_apart(document, machines, plate, None).ok().filter(|commands| !commands.is_empty() && !is_outside()) {
        return Ok(commands);
    }
    if let (Some(unit), Some(count)) = (unit, units.filter(|count| *count > 0)) {
        for full in full.into_iter().chain([Full::SNUG, Full::TIGHT]) {
            let Ok(filling) = fill(document, machines, Outlines, &unit.id, std::slice::from_ref(plate), full, Some(count), Effort::Best) else { continue };
            let commands: Vec<Command> = filling.commands(document, None).into_iter().filter(|command| !matches!(command, Command::SetUnitFull { .. })).collect();
            if filling.count == count && filling.plates.iter().all(|filling| filling.plate == *plate) && keeps_every_piece(&own.placements, &commands) {
                return Ok(commands);
            }
        }
    }
    Err(crowded(document, machines, plate, unit, units, Full::TIGHT))
}

const WIDEST: u32 = 250;

fn is_there(plate: &[Placement], commands: &[Command]) -> bool {
    commands.iter().all(|command| match command {
        Command::SetTransforms { transforms } => transforms.iter().all(|(piece, wanted)| {
            let known = plate.iter().find(|placement| *piece == placement.id.clone().into());
            known.is_some_and(|known| known.transform.0.iter().zip(&wanted.0).all(|(now, wanted)| (now - wanted).abs() < 0.01))
        }),
        _ => false,
    })
}

/// Arranges the pieces of a plate with the widest even gap that still holds all of them.
pub fn spread_plate(document: &Document, machines: &[Machine], plate: &PlateId) -> Option<Vec<Command>> {
    let own = document.plates.iter().find(|own| own.id == *plate).filter(|own| !own.placements.is_empty())?;
    let reader = Reader { document, plate: own };
    let arranged = |full: Full| {
        let found = together(&reader, machines, &[], full).ok().flatten().map(|(commands, _)| commands);
        found.filter(|commands| keeps_every_piece(&own.placements, commands))
    };
    let roomy = |extra_gap_tenths: u32| arranged(Full { extra_gap_tenths, is_tight: false });
    let Some(mut best) = roomy(0) else {
        return [30, 15, 2, 1, 0].into_iter().find_map(|extra_gap_tenths| arranged(Full { extra_gap_tenths, is_tight: true }));
    };
    let (mut low, mut high) = (0, WIDEST / 5 + 1);
    while high - low > 1 {
        let middle = u32::midpoint(low, high);
        match roomy(middle * 5) {
            Some(found) => (low, best) = (middle, found),
            None => high = middle,
        }
    }
    Some(best)
}

/// Whether the pieces stand exactly where `spread_plate` puts them, so no person moved them since.
pub fn is_spread(document: &Document, machines: &[Machine], plate: &PlateId) -> bool {
    let own = document.plates.iter().find(|own| own.id == *plate);
    own.is_some_and(|own| spread_plate(document, machines, plate).is_some_and(|commands| is_there(&own.placements, &commands)))
}

fn crowded(document: &Document, machines: &[Machine], plate: &PlateId, unit: Option<&Unit>, units: Option<u32>, full: Full) -> TidyProblem {
    let fit = unit.map(|unit| match fill(document, machines, Outlines, &unit.id, std::slice::from_ref(plate), full, None, Effort::Best) {
        Ok(filling) => filling.count,
        Err(Problem::DoesNotFit) => 0,
        Err(_) => u32::MAX,
    });
    match (fit, units) {
        (Some(fit), Some(units)) if fit < units => TidyProblem::TooFull { units, fit },
        _ => TidyProblem::DoesNotFit,
    }
}

#[cfg(test)]
mod tests {
    use slicer_editor::{Batch, Editor, Origin};
    use slicer_model::{Mesh, PlacementId, SettingValue};

    use super::*;
    use crate::overlap::tests::{block, plate_with};

    fn copies(side: f32, places: &[[f64; 2]], full: Option<Full>) -> Document {
        let mut document = plate_with(vec![(vec![block([side, side, 20.0], [0.0; 3])], places[0])]);
        let first = document.plates[0].placements[0].clone();
        for (index, [x, y]) in places.iter().enumerate().skip(1) {
            let mut placement = Placement { id: PlacementId(format!("copy{index}")), ..first.clone() };
            (placement.transform.0[9], placement.transform.0[10]) = (*x, *y);
            document.plates[0].placements.push(placement);
        }
        document.plates[0].settings.printer.changes.insert("printable_area".to_owned(), SettingValue::One("0x0,100x0,100x100,0x100".to_owned()));
        let plate = document.plates[0].id.clone();
        for unit in document.units.values_mut() {
            unit.count = places.len() as u32;
            unit.full = full;
            if full.is_some() {
                unit.full_plates.insert(plate.clone(), places.len() as u32);
            }
        }
        document
    }

    fn after(document: &Document, commands: Vec<Command>) -> Document {
        let mut editor = Editor::new(document.clone());
        editor.run(Batch::new(Origin::Person, "tidy", commands)).expect("moved");
        editor.document().clone()
    }

    fn is_kept(before: &Document, after: &Document) -> bool {
        let ids = |document: &Document| document.plates[0].placements.iter().map(|placement| placement.id.clone()).collect::<BTreeSet<_>>();
        ids(before) == ids(after) && before.units.values().map(|unit| unit.count).eq(after.units.values().map(|unit| unit.count))
    }

    #[test]
    fn a_full_plate_with_a_crossing_piece_keeps_every_unit() {
        for full in [None, Some(Full::TIGHT), Some(Full::SNUG), Some(Full::default())] {
            for side in [30.0, 40.0, 44.0, 45.5] {
                let document = copies(side, &[[3.0, 3.0], [52.0, 3.0], [3.0, 52.0], [30.0, 33.0]], full);
                let plate = document.plates[0].id.clone();
                assert!(!overlapping(&document, &plate).is_empty());
                let commands = tidy_plate(&document, &[], &plate).unwrap_or_else(|problem| panic!("{side} {full:?} {problem:?}"));
                let after = after(&document, commands);
                assert!(is_kept(&document, &after) && overlapping(&after, &plate).is_empty(), "{side} {full:?}");
            }
        }
    }

    #[test]
    fn what_does_not_fit_changes_nothing_and_says_how_many_do() {
        let document = copies(46.0, &[[1.0, 1.0], [50.0, 1.0], [1.0, 50.0], [50.0, 50.0], [30.0, 30.0]], Some(Full::TIGHT));
        let plate = document.plates[0].id.clone();
        assert_eq!(tidy_plate(&document, &[], &plate), Err(TidyProblem::TooFull { units: 5, fit: 4 }));
        let huge = copies(130.0, &[[1.0, 1.0]], None);
        assert_eq!(tidy_plate(&huge, &[], &plate), Err(TidyProblem::TooFull { units: 1, fit: 0 }));
        assert_eq!(tidy_plate(&huge, &[], &PlateId("no".to_owned())), Err(TidyProblem::NotPossible));
        let mixed = plate_with(vec![(vec![block([200.0, 200.0, 9.0], [0.0; 3])], [2.0, 2.0]), (vec![block([200.0, 90.0, 9.0], [0.0; 3])], [20.0, 20.0])]);
        assert_eq!(tidy_plate(&mixed, &[], &plate), Err(TidyProblem::DoesNotFit));
    }

    #[test]
    fn random_plates_never_lose_a_piece() {
        let mut seed = 21_u64;
        let mut random = |most: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as usize % most
        };
        let (mut moved, mut refused) = (0, 0);
        for _ in 0..60 {
            let pieces: Vec<(Vec<Mesh>, [f64; 2])> = (0..1 + random(9))
                .map(|_| {
                    let size: [f32; 3] = std::array::from_fn(|_| 8.0 + random(70) as f32);
                    (vec![block(size, [0.0; 3])], [random(240) as f64 - 10.0, random(240) as f64 - 10.0])
                })
                .collect();
            let document = plate_with(pieces);
            let plate = document.plates[0].id.clone();
            match tidy_plate(&document, &[], &plate) {
                Ok(commands) => {
                    let after = after(&document, commands);
                    assert!(is_kept(&document, &after) && overlapping(&after, &plate).is_empty());
                    assert_eq!(tidy_plate(&after, &[], &plate).map(|commands| commands.len()), Ok(0), "tidy twice changes nothing");
                    moved += 1;
                }
                Err(_) => refused += 1,
            }
        }
        assert!(moved > 30, "{moved} {refused}");
    }

    #[test]
    fn each_piece_taken_from_a_full_plate_widens_the_gap() {
        let slanted = |mesh: Mesh| Mesh { vertices: mesh.vertices.iter().map(|[x, y, z]| [x + y * 0.5, *y, *z]).collect(), ..mesh };
        for size in [[30.0, 30.0, 20.0], [44.0, 23.0, 20.0], [37.0, 52.0, 20.0]] {
            let mut document = plate_with(vec![(vec![slanted(block(size, [0.0; 3]))], [100.0, 100.0])]);
            document.plates[0].settings.printer.changes.insert("printable_area".to_owned(), SettingValue::One("0x0,260x0,260x260,0x260".to_owned()));
            let (plate, unit) = (document.plates[0].id.clone(), document.units.keys().next().expect("a unit").clone());
            let filling = crate::plate::fullest(&document, &[], Outlines, &unit, &[], None, Effort::Best).expect("fills");
            let mut document = after(&document, filling.commands(&document, Some(filling.full)));
            let nearest = |document: &Document| crate::plate::spacing(document, &[], Outlines, &document.plates[0]).expect("spacing").nearest;
            let (full, mut last) = (nearest(&document), nearest(&document));
            while document.plates[0].placements.len() > 2 {
                let newest = document.plates[0].placements.last().expect("a piece").id.clone();
                document = after(&document, vec![Command::RemovePieces { pieces: vec![newest.into()] }]);
                let commands = spread_plate(&document, &[], &plate).expect("still fits");
                document = after(&document, commands);
                let (count, now) = (document.plates[0].placements.len(), nearest(&document));
                assert!(overlapping(&document, &plate).is_empty());
                assert!(now >= last - 0.6, "{size:?} {count}: {last} then {now}");
                last = now;
            }
            assert!(last > full + 10.0, "{size:?} {full} {last}");
            let mut moved = document.plates[0].placements[0].clone();
            moved.transform.0[9] += 1.0;
            document.plates[0].placements[0] = moved;
            assert!(!is_spread(&document, &[], &plate), "a piece moved by hand is noticed");
        }
    }
}
