use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;

use slicer_model::{Document, ObjectId, Placement, PlacementId, PlateId, Unit, UnitId, UnitMember, settle_units};

use crate::transaction::Counters;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlatePlacements {
    pub plate: PlateId,
    pub placed: u32,
    pub printable: u32,
    pub loose: u32,
    pub loose_printable: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberReport {
    pub object: ObjectId,
    pub quantity: NonZeroU32,
    pub placed: u32,
    pub loose: u32,
    pub missing: u32,
    pub plates: Vec<PlatePlacements>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnitReport {
    pub unit: UnitId,
    pub count: u32,
    pub complete: u32,
    pub complete_printable: u32,
    pub members: Vec<MemberReport>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct MissingPlacements {
    pub object: ObjectId,
    pub plate: Option<PlateId>,
    pub placements: u32,
}

fn amount(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

pub(crate) use slicer_model::pieces_on_plates as placed;

pub(crate) fn single(id: UnitId, object: ObjectId, count: u32) -> Unit {
    Unit::single(id, object, count)
}

pub(crate) fn settle(document: &Document, counters: &mut Counters) -> Vec<(UnitId, Option<Unit>)> {
    settle_units(document, &mut || counters.unit())
}

pub(crate) fn newest<'a>(
    document: &'a Document,
    object: &ObjectId,
    plate: Option<&PlateId>,
) -> Vec<(&'a PlateId, &'a Placement)> {
    let number = |placement: &Placement| {
        let digits = placement.id.0.trim_start_matches(|letter: char| !letter.is_ascii_digit());
        digits.parse::<u64>().unwrap_or(0)
    };
    let plates = document.plates.iter().filter(|candidate| plate.is_none_or(|plate| candidate.id == *plate));
    let mut found: Vec<(&PlateId, &Placement)> = plates
        .flat_map(|plate| plate.placements.iter().map(move |placement| (&plate.id, placement)))
        .filter(|(_, placement)| placement.object == *object)
        .collect();
    found.reverse();
    found.sort_by_key(|(_, placement)| std::cmp::Reverse(number(placement)));
    found
}

pub(crate) fn all_loose(document: &Document) -> BTreeSet<&PlacementId> {
    document.units.values().flat_map(|unit| &unit.loose).collect()
}

pub fn unit_report(document: &Document) -> Vec<UnitReport> {
    let mut places: BTreeMap<&ObjectId, Vec<PlatePlacements>> = BTreeMap::new();
    let mut first: BTreeMap<&ObjectId, usize> = BTreeMap::new();
    let loose = all_loose(document);
    let on_plates = document.plates.iter().flat_map(|plate| plate.placements.iter().map(move |it| (plate, it)));
    for (position, (plate, placement)) in on_plates.enumerate() {
        first.entry(&placement.object).or_insert(position);
        let plates = places.entry(&placement.object).or_default();
        if plates.last().is_none_or(|last| last.plate != plate.id) {
            plates.push(PlatePlacements { plate: plate.id.clone(), placed: 0, printable: 0, loose: 0, loose_printable: 0 });
        }
        if let Some(last) = plates.last_mut() {
            last.placed += 1;
            last.printable += u32::from(placement.printable);
            let is_loose = loose.contains(&placement.id);
            last.loose += u32::from(is_loose);
            last.loose_printable += u32::from(is_loose && placement.printable);
        }
    }
    let mut reports: Vec<(usize, UnitReport)> = Vec::with_capacity(document.units.len());
    for unit in document.units.values() {
        let mut complete = u32::MAX;
        let mut complete_printable = u32::MAX;
        let mut position = usize::MAX;
        let mut members = Vec::with_capacity(unit.members.len());
        for UnitMember { object, quantity } in &unit.members {
            position = position.min(first.get(object).copied().unwrap_or(usize::MAX));
            let plates = places.get(object).cloned().unwrap_or_default();
            let placed: u32 = plates.iter().map(|plate| plate.placed).sum();
            let loose: u32 = plates.iter().map(|plate| plate.loose).sum();
            complete = complete.min((placed - loose) / quantity.get());
            let printable = plates.iter().map(|plate| plate.printable - plate.loose_printable).sum::<u32>();
            complete_printable = complete_printable.min(printable / quantity.get());
            let missing = amount(unit.count as usize * quantity.get() as usize).saturating_sub(placed - loose);
            members.push(MemberReport { object: object.clone(), quantity: *quantity, placed, loose, missing, plates });
        }
        if members.is_empty() {
            (complete, complete_printable) = (0, 0);
        }
        let report = UnitReport { unit: unit.id.clone(), count: unit.count, complete, complete_printable, members };
        reports.push((position, report));
    }
    reports.sort_by_key(|(position, _)| *position);
    reports.into_iter().map(|(_, report)| report).collect()
}

pub fn units_on_plate(document: &Document, object: &ObjectId, plate: &PlateId) -> u32 {
    let unit = document.units.values().find(|unit| unit.members.iter().any(|member| member.object == *object));
    unit.map_or(0, |unit| count_on_plate(document, unit, plate))
}

pub(crate) fn placed_on(document: &Document, object: &ObjectId, plate: &PlateId) -> u32 {
    let plates = document.plates.iter().filter(|own| own.id == *plate);
    amount(plates.flat_map(|own| &own.placements).filter(|placement| placement.object == *object).count())
}

pub(crate) fn count_on_plate(document: &Document, unit: &Unit, plate: &PlateId) -> u32 {
    let loose = |object: &ObjectId| {
        let own = document.plates.iter().filter(|own| own.id == *plate).flat_map(|own| &own.placements);
        amount(own.filter(|placement| placement.object == *object && unit.loose.contains(&placement.id)).count())
    };
    let whole = |object: &ObjectId| placed_on(document, object, plate) - loose(object);
    let counts = unit.members.iter().map(|member| whole(&member.object).div_ceil(member.quantity.get()));
    counts.max().unwrap_or(0)
}

pub(crate) fn missing_on_plate(document: &Document, unit: &Unit, plate: &PlateId, count: u32) -> Vec<MissingPlacements> {
    let more = count.saturating_sub(count_on_plate(document, unit, plate));
    let placed = placed(document);
    let missing = unit.members.iter().filter_map(|member| {
        let here = placed_on(document, &member.object, plate);
        let (plate, placements) = if here > 0 {
            (Some(plate.clone()), amount(count as usize * member.quantity.get() as usize).saturating_sub(here))
        } else {
            let all = placed.get(&member.object).copied().unwrap_or(0);
            let wanted = amount((unit.count + more) as usize * member.quantity.get() as usize);
            (newest(document, &member.object, None).first().map(|(plate, _)| (*plate).clone()), wanted.saturating_sub(all).min(amount(more as usize * member.quantity.get() as usize)))
        };
        (placements > 0).then(|| MissingPlacements { object: member.object.clone(), plate, placements })
    });
    missing.collect()
}

pub(crate) fn missing_placements(document: &Document, unit: &Unit, count: u32) -> Vec<MissingPlacements> {
    let placed = placed(document);
    unit.members
        .iter()
        .filter_map(|member| {
            let wanted = amount(count as usize * member.quantity.get() as usize);
            let placements = wanted.saturating_sub(placed.get(&member.object).copied().unwrap_or(0));
            let plate = || newest(document, &member.object, None).first().map(|(plate, _)| (*plate).clone());
            (placements > 0).then(|| MissingPlacements { object: member.object.clone(), plate: plate(), placements })
        })
        .collect()
}
