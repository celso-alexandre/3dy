use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;

use crate::{Document, ObjectId, PlacementId, PlateId, Unit, UnitId, UnitMember};

impl Unit {
    pub fn fills(&self, plate: &PlateId) -> bool {
        self.full.is_some() && (self.full_plates.is_empty() || self.full_plates.contains_key(plate))
    }

    pub fn single(id: UnitId, object: ObjectId, count: u32) -> Self {
        Self { id, members: vec![UnitMember { object, quantity: NonZeroU32::MIN }], count, full: None, loose: BTreeSet::new(), full_plates: Default::default() }
    }
}

pub fn pieces_on_plates(document: &Document) -> BTreeMap<&ObjectId, u32> {
    let mut pieces: BTreeMap<&ObjectId, u32> = BTreeMap::new();
    for placement in document.plates.iter().flat_map(|plate| &plate.placements) {
        let count = pieces.entry(&placement.object).or_default();
        *count = count.saturating_add(1);
    }
    pieces
}

pub fn group_different_pieces(document: &mut Document) {
    if !document.units.is_empty() {
        return;
    }
    let pieces = pieces_on_plates(document);
    let mut units = BTreeMap::new();
    for plate in &document.plates {
        let is_kit = plate.placements.len() > 1 && plate.placements.iter().all(|placement| pieces.get(&placement.object) == Some(&1));
        if is_kit {
            let id = UnitId(format!("plate-{}", plate.id.0));
            let member = |object: &ObjectId| UnitMember { object: object.clone(), quantity: NonZeroU32::MIN };
            let members = plate.placements.iter().map(|placement| member(&placement.object)).collect();
            units.insert(id.clone(), Unit { id, members, count: 1, full: None, loose: BTreeSet::new(), full_plates: Default::default() });
        }
    }
    document.units = units;
}

pub fn loose_pieces<'a>(document: &'a Document, unit: &Unit) -> BTreeMap<&'a ObjectId, Vec<&'a PlacementId>> {
    let mut found: BTreeMap<&ObjectId, Vec<&PlacementId>> = BTreeMap::new();
    if unit.loose.is_empty() {
        return found;
    }
    for placement in document.plates.iter().flat_map(|plate| &plate.placements) {
        let is_member = || unit.members.iter().any(|member| member.object == placement.object);
        if unit.loose.contains(&placement.id) && is_member() {
            found.entry(&placement.object).or_default().push(&placement.id);
        }
    }
    found
}

pub fn whole_units_on(document: &Document, unit: &Unit, plate: &PlateId) -> u32 {
    let Some(plate) = document.plates.iter().find(|own| own.id == *plate) else { return 0 };
    let placed = |object: &ObjectId| {
        let own = plate.placements.iter().filter(|placement| placement.object == *object && !unit.loose.contains(&placement.id));
        u32::try_from(own.count()).unwrap_or(u32::MAX)
    };
    unit.members.iter().map(|member| placed(&member.object).div_ceil(member.quantity.get())).max().unwrap_or(0)
}

fn settled(document: &Document, unit: &Unit, members: Vec<UnitMember>, amount: impl Fn(&ObjectId) -> u32) -> Unit {
    let mut loose = loose_pieces(document, unit);
    let free = |member: &UnitMember| loose.get(&member.object).map_or(0, |pieces| u32::try_from(pieces.len()).unwrap_or(u32::MAX));
    let amounts: Vec<(u32, u32, u32)> = members
        .iter()
        .map(|member| (member.quantity.get(), amount(&member.object).saturating_sub(free(member)), free(member)))
        .collect();
    let whole = amounts.iter().map(|(quantity, whole, _)| whole.div_ceil(*quantity)).max().unwrap_or(0);
    let short = |(quantity, own, free): &(u32, u32, u32)| whole.saturating_mul(*quantity).saturating_sub(*own).min(*free);
    let is_even = amounts.iter().all(|own| own.1.saturating_add(short(own)) == whole.saturating_mul(own.0));
    let sets = amounts.iter().map(|own| (own.2 - short(own)) / own.0).min().filter(|_| is_even).unwrap_or(0);
    for (member, own) in members.iter().zip(&amounts) {
        let taken = short(own).saturating_add(sets.saturating_mul(own.0)) as usize;
        if let Some(pieces) = loose.get_mut(&member.object) {
            pieces.drain(..taken.min(pieces.len()));
        }
    }
    let count = whole.saturating_add(sets);
    let mut now = Unit {
        id: unit.id.clone(),
        full: None,
        full_plates: BTreeMap::new(),
        members,
        count,
        loose: loose.into_values().flatten().cloned().collect(),
    };
    if now.members == unit.members {
        let is_unchanged = |(plate, count): &(&PlateId, &u32)| whole_units_on(document, &now, plate) == **count;
        let kept: BTreeMap<PlateId, u32> = unit.full_plates.iter().filter(is_unchanged).map(|(plate, count)| (plate.clone(), *count)).collect();
        let is_full = if unit.full_plates.is_empty() { count == unit.count } else { !kept.is_empty() };
        now.full = unit.full.filter(|_| is_full);
        now.full_plates = if now.full.is_some() { kept } else { BTreeMap::new() };
    }
    now
}

pub fn settle_units(document: &Document, new_unit: &mut dyn FnMut() -> UnitId) -> Vec<(UnitId, Option<Unit>)> {
    let pieces = pieces_on_plates(document);
    let amount = |object: &ObjectId| pieces.get(object).copied().unwrap_or(0);
    let mut seen: BTreeSet<&ObjectId> = BTreeSet::new();
    let mut changes = Vec::new();
    for (id, unit) in &document.units {
        let members: Vec<UnitMember> = unit
            .members
            .iter()
            .filter(|member| document.objects.contains_key(&member.object) && seen.insert(&member.object))
            .cloned()
            .collect();
        let settled = (!members.is_empty()).then(|| Unit { id: id.clone(), ..settled(document, unit, members, amount) });
        if settled.as_ref() != Some(unit) {
            changes.push((id.clone(), settled));
        }
    }
    for object in document.objects.keys().filter(|object| !seen.contains(object)) {
        let id = new_unit();
        changes.push((id.clone(), Some(Unit::single(id, object.clone(), amount(object)))));
    }
    changes
}
