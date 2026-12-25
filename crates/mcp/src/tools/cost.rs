use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use slicer_editor::unit_report;
use slicer_model::{Document, ObjectId, Plate, PlateId, SlotIndex, UnitId};

use super::round;
use super::settings::{color_text, material};
use crate::aliases::Aliases;
use crate::answer::fields;
use crate::messages::slot_number;
use crate::outside::SliceResult;
use crate::prices::{Prices, amount};
use crate::workspace::{Tab, Workspace};

const MOST_NAMES: usize = 6;
const BALANCING_ROUNDS: usize = 60;

#[derive(Clone, Debug, Default)]
pub struct PlateCost {
    pub seconds: u64,
    pub grams: f64,
    pub cents: f64,
    pub purge_grams: f64,
    pub purge_cents: f64,
    pub purge_by_slot: Vec<(SlotIndex, Share)>,
    pub kept_by_slot: Vec<(SlotIndex, Share)>,
    pub unpriced: Vec<Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CostGap {
    NotSliced(Vec<PlateId>),
    NoPrice,
    UnknownWeights,
    NoCompleteUnit,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LooseCost {
    pub object: ObjectId,
    pub count: u32,
    pub grams: f64,
    pub cents: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Share {
    pub grams: f64,
    pub cents: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct UnitCost {
    pub unit: UnitId,
    pub units: u32,
    pub plates: Vec<PlateId>,
    pub each: Share,
    pub purge_on_plates: Share,
    pub purge_each: Share,
    pub loose: Vec<LooseCost>,
    pub gap: Option<CostGap>,
    pub is_estimate: bool,
}

impl Share {
    fn add(&mut self, other: Share, part: f64) {
        self.grams += other.grams * part;
        self.cents += other.cents * part;
    }
}

impl UnitCost {
    pub fn cents_each(&self) -> Option<u64> {
        self.gap.is_none().then(|| self.each.cents.round().max(0.0) as u64)
    }
}

pub fn plate_cost(document: &Document, plate: &Plate, result: &SliceResult, prices: &Prices) -> PlateCost {
    let mut cost = PlateCost { seconds: result.seconds, ..PlateCost::default() };
    for used in result.filaments.iter().filter(|used| used.grams > 0.0) {
        cost.grams += used.grams;
        cost.purge_grams += used.wasted_grams;
        if used.wasted_grams > 0.0 {
            cost.purge_by_slot.push((used.slot, Share { grams: used.wasted_grams, cents: 0.0 }));
        }
        let kept = (used.grams - used.wasted_grams).max(0.0);
        if kept > 0.0 {
            cost.kept_by_slot.push((used.slot, Share { grams: kept, cents: 0.0 }));
        }
        let Some(slot) = plate.settings.palette.get(usize::from(used.slot.0)) else { continue };
        let kind = material(document, slot);
        match prices.of(&kind, slot.color) {
            Some(price) => {
                cost.cents += used.grams * price as f64 / 1000.0;
                let purge = used.wasted_grams * price as f64 / 1000.0;
                cost.purge_cents += purge;
                cost.purge_by_slot.iter_mut().filter(|(slot, _)| *slot == used.slot).for_each(|(_, share)| share.cents = purge);
                cost.kept_by_slot.iter_mut().filter(|(slot, _)| *slot == used.slot).for_each(|(_, share)| share.cents = kept * price as f64 / 1000.0);
            }
            None => cost
                .unpriced
                .push(json!({"color": slot_number(used.slot), "material": kind, "hex": color_text(slot.color)})),
        }
    }
    cost
}

fn money(cents: f64) -> f64 {
    amount(cents.round().max(0.0) as u64)
}

pub fn shown(cost: &PlateCost) -> Vec<(&'static str, Value)> {
    vec![
        ("plate_minutes", json!(cost.seconds.div_ceil(60))),
        ("plate_grams", json!(round(cost.grams))),
        ("plate_cost", if cost.unpriced.is_empty() { json!(money(cost.cents)) } else { Value::Null }),
        ("plate_purge_cost", if cost.unpriced.is_empty() && cost.purge_grams > 0.0 { json!(money(cost.purge_cents)) } else { Value::Null }),
        ("without_price", json!(cost.unpriced)),
    ]
}

fn colors_by_unit<'a>(document: &'a Document, plate: &Plate) -> BTreeMap<&'a UnitId, BTreeSet<SlotIndex>> {
    let mut colors: BTreeMap<&UnitId, BTreeSet<SlotIndex>> = BTreeMap::new();
    for placement in plate.placements.iter().filter(|placement| placement.printable) {
        let owner = document.units.values().find(|unit| unit.members.iter().any(|member| member.object == placement.object));
        if let Some(unit) = owner {
            colors.entry(&unit.id).or_default().extend(placement.color_map.values());
        }
    }
    colors
}

type Colors<'a> = BTreeMap<&'a UnitId, BTreeSet<SlotIndex>>;

fn paying<'a>(here: &Colors<'a>, everywhere: &Colors<'a>, from: Option<SlotIndex>, to: SlotIndex) -> Vec<&'a UnitId> {
    type Slots = BTreeSet<SlotIndex>;
    let has_several = |unit: &UnitId| everywhere.get(unit).is_some_and(|slots| slots.len() > 1);
    let has_both = |slots: &Slots| slots.contains(&to) && from.is_some_and(|from| from != to && slots.contains(&from));
    let choices: [&dyn Fn(&UnitId, &Slots) -> bool; 6] = [
        &|_, slots| has_both(slots),
        &|_, slots| slots.len() > 1 && slots.contains(&to),
        &|unit, slots| has_several(unit) && slots.contains(&to),
        &|unit, _| has_several(unit),
        &|_, slots| slots.contains(&to),
        &|_, _| true,
    ];
    let payers = |is_payer: &dyn Fn(&UnitId, &Slots) -> bool| -> Vec<&UnitId> { here.iter().filter(|(unit, slots)| is_payer(unit, slots)).map(|(unit, _)| *unit).collect() };
    choices.into_iter().map(payers).find(|found| !found.is_empty()).unwrap_or_default()
}

fn purge_by_unit<'a>(document: &'a Document, plate: &Plate, result: &SliceResult, cost: &PlateCost) -> (BTreeMap<&'a UnitId, Share>, bool) {
    let everywhere = colors_by_unit(document, plate);
    let mut shares: BTreeMap<&UnitId, Share> = BTreeMap::new();
    let mut is_estimate = false;
    for (slot, purge) in &cost.purge_by_slot {
        let causes: Vec<_> = result.waste_causes.iter().filter(|cause| cause.to == *slot && cause.grams > 0.0).collect();
        let whole: f64 = causes.iter().map(|cause| cause.grams).sum();
        if whole <= 0.0 {
            let paying = paying(&everywhere, &everywhere, None, *slot);
            is_estimate |= paying.len() > 1;
            paying.iter().for_each(|unit| shares.entry(unit).or_default().add(*purge, 1.0 / paying.len() as f64));
            continue;
        }
        for cause in causes {
            let mut colors: Colors = BTreeMap::new();
            for (unit, own) in everywhere.keys().filter_map(|unit| Some((*unit, document.units.get(*unit)?))) {
                let used: BTreeSet<SlotIndex> = own.members.iter().filter_map(|member| cause.used.get(&member.object)).flatten().copied().collect();
                if !used.is_empty() {
                    colors.insert(unit, used);
                }
            }
            let colors = if colors.is_empty() { &everywhere } else { &colors };
            let paying = paying(colors, &everywhere, cause.from, *slot);
            paying.iter().for_each(|unit| shares.entry(unit).or_default().add(*purge, cause.grams / whole / paying.len() as f64));
        }
    }
    (shares, is_estimate)
}

fn material_by_rolls<'a>(weights: &BTreeMap<&'a ObjectId, f64>, result: &SliceResult, cost: &PlateCost) -> BTreeMap<&'a ObjectId, Share> {
    let weighed: f64 = weights.values().sum();
    let mut shares: BTreeMap<&ObjectId, Share> = BTreeMap::new();
    for (slot, kept) in &cost.kept_by_slot {
        let grams = |object: &ObjectId| result.object_rolls.iter().filter(|(own, roll, _)| own == object && roll == slot).map(|(_, _, grams)| grams).sum::<f64>();
        let whole: f64 = weights.keys().map(|object| grams(object)).sum();
        for (object, weight) in weights {
            let part = if whole > 0.0 { grams(object) / whole } else { weight / weighed };
            shares.entry(object).or_default().add(*kept, part);
        }
    }
    shares
}

fn material_by_object<'a>(plate: &'a Plate, weights: &BTreeMap<&'a ObjectId, f64>, result: &SliceResult, cost: &PlateCost) -> (BTreeMap<&'a ObjectId, Share>, bool) {
    if !result.object_rolls.is_empty() && weights.values().sum::<f64>() > 0.0 {
        return (material_by_rolls(weights, result, cost), false);
    }
    let mut colors: BTreeMap<&ObjectId, BTreeSet<SlotIndex>> = BTreeMap::new();
    for placement in plate.placements.iter().filter(|placement| placement.printable) {
        colors.entry(&placement.object).or_default().extend(placement.color_map.values());
    }
    let rows: Vec<(&ObjectId, f64)> = weights.iter().filter(|(_, grams)| **grams > 0.0).map(|(object, grams)| (*object, *grams)).collect();
    let uses = |object: &ObjectId, slot: &SlotIndex| colors.get(object).is_some_and(|own| own.contains(slot));
    let slots = &cost.kept_by_slot;
    let mut cells: Vec<Vec<f64>> = rows
        .iter()
        .map(|(object, grams)| {
            let has_known_color = slots.iter().any(|(slot, _)| uses(object, slot));
            let may_use = |slot: &SlotIndex| !has_known_color || uses(object, slot) || rows.iter().all(|(other, _)| !uses(other, slot));
            slots.iter().map(|(slot, share)| if may_use(slot) { grams * share.grams } else { 0.0 }).collect()
        })
        .collect();
    let has_several = |row: &&Vec<f64>| row.iter().filter(|cell| **cell > 0.0).count() > 1;
    let is_estimate = cells.iter().filter(has_several).count() > 1;
    let weighed: f64 = rows.iter().map(|(_, grams)| grams).sum();
    let printed: f64 = slots.iter().map(|(_, share)| share.grams).sum();
    for _ in 0..BALANCING_ROUNDS {
        for (row, (_, grams)) in cells.iter_mut().zip(&rows) {
            let sum: f64 = row.iter().sum();
            if sum > 0.0 {
                row.iter_mut().for_each(|cell| *cell *= grams / weighed * printed / sum);
            }
        }
        for (at, (_, share)) in slots.iter().enumerate() {
            let sum: f64 = cells.iter().map(|row| row[at]).sum();
            if sum > 0.0 {
                cells.iter_mut().for_each(|row| row[at] *= share.grams / sum);
            }
        }
    }
    let total = |row: Vec<f64>| {
        let mut own = Share::default();
        row.iter().zip(slots).for_each(|(grams, (_, share))| own.add(*share, grams / share.grams));
        own
    };
    (rows.iter().zip(cells).map(|((object, _), row)| (*object, total(row))).collect(), is_estimate)
}

pub fn unit_costs(document: &Document, sliced: &BTreeMap<&PlateId, (&SliceResult, PlateCost)>) -> Vec<UnitCost> {
    let mut costs = Vec::new();
    for report in unit_report(document) {
        let (mut all, mut purge, mut purge_on_plates) = (Share::default(), Share::default(), Share::default());
        let mut loose: BTreeMap<&ObjectId, LooseCost> = BTreeMap::new();
        let mut plates: Vec<PlateId> = Vec::new();
        let mut not_sliced: Vec<PlateId> = Vec::new();
        let (mut gap, mut is_estimate) = (None, false);
        for plate in &document.plates {
            let here: Vec<_> = report.members.iter().flat_map(|member| member.plates.iter().filter(|place| place.plate == plate.id).map(move |place| (&member.object, place))).collect();
            if here.is_empty() {
                continue;
            }
            plates.push(plate.id.clone());
            let here: Vec<_> = here.into_iter().filter(|(_, place)| place.printable > 0).collect();
            if here.is_empty() {
                continue;
            }
            let Some((result, cost)) = sliced.get(&plate.id) else {
                not_sliced.push(plate.id.clone());
                continue;
            };
            if !cost.unpriced.is_empty() {
                gap = gap.or(Some(CostGap::NoPrice));
            }
            purge_on_plates.add(Share { grams: cost.purge_grams, cents: cost.purge_cents }, 1.0);
            let mut weights: BTreeMap<&ObjectId, f64> = BTreeMap::new();
            result.object_grams.iter().for_each(|(object, grams)| *weights.entry(object).or_default() += grams);
            let weight = |object: &ObjectId| -> f64 { weights.get(object).copied().unwrap_or(0.0) };
            let total: f64 = weights.values().sum();
            let own: f64 = here.iter().map(|(object, _)| weight(object)).sum();
            let is_alone = plate.placements.iter().filter(|placement| placement.printable).all(|placement| here.iter().any(|(object, _)| **object == placement.object));
            let is_known = own > 0.0 || here.len() == 1;
            if !(is_known && (is_alone || total > 0.0)) {
                gap = Some(CostGap::UnknownWeights);
                continue;
            }
            let (purges, is_purge_estimate) = purge_by_unit(document, plate, result, cost);
            let own_purge = purges.get(&report.unit).copied().unwrap_or_default();
            let (material, is_material_estimate) = material_by_object(plate, &weights, result, cost);
            is_estimate |= !is_alone && (is_purge_estimate || is_material_estimate);
            let whole = Share { grams: cost.grams - cost.purge_grams, cents: cost.cents - cost.purge_cents };
            for (object, place) in here {
                let part = if own > 0.0 { weight(object) / own } else { 1.0 };
                let apart = f64::from(place.loose_printable) / f64::from(place.printable);
                let material = material.get(object).copied().unwrap_or(if own > 0.0 { Share::default() } else { whole });
                all.add(material, 1.0 - apart);
                all.add(own_purge, part * (1.0 - apart));
                purge.add(own_purge, part * (1.0 - apart));
                if place.loose_printable > 0 {
                    let known = loose.entry(object).or_insert_with(|| LooseCost { object: object.clone(), count: 0, grams: 0.0, cents: 0.0 });
                    known.count += place.loose_printable;
                    known.grams += (material.grams + own_purge.grams * part) * apart;
                    known.cents += (material.cents + own_purge.cents * part) * apart;
                }
            }
        }
        if !not_sliced.is_empty() {
            gap = Some(CostGap::NotSliced(not_sliced));
        }
        if report.complete_printable == 0 {
            gap = gap.or(Some(CostGap::NoCompleteUnit));
        }
        let each = |all: Share| {
            let count = f64::from(report.complete_printable.max(1));
            Share { grams: all.grams / count, cents: all.cents / count }
        };
        costs.push(UnitCost {
            units: report.complete_printable,
            plates,
            each: each(all),
            purge_on_plates,
            purge_each: each(purge),
            loose: loose.into_values().collect(),
            gap,
            is_estimate,
            unit: report.unit,
        });
    }
    costs
}

const MOSTLY_PURGE: &str = "most of the weight is purge, which is fixed per plate: more copies make each one lighter and cheaper";

fn described(document: &Document, cost: &UnitCost, aliases: &mut Aliases) -> Value {
    let missing: Vec<String> = if let Some(CostGap::NotSliced(plates)) = &cost.gap { plates.iter().map(|plate| aliases.plate(plate)).collect() } else { Vec::new() };
    let because = match &cost.gap {
        None => Value::Null,
        Some(CostGap::NotSliced(_)) => json!(format!("plates {} are not sliced yet. Slice them first; a plate's price is not the price of a unit", missing.join(", "))),
        Some(CostGap::NoPrice) => json!("a filament has no price"),
        Some(CostGap::UnknownWeights) => json!("the weight of each piece is unknown"),
        Some(CostGap::NoCompleteUnit) => json!("no complete unit"),
    };
    let (is_known, is_weighed) = (cost.gap.is_none(), matches!(cost.gap, None | Some(CostGap::NoPrice)));
    let has_purge = cost.purge_each.grams > 0.0;
    let known = |value: f64, is_known: bool| if is_known { json!(value) } else { Value::Null };
    let members = document.units.get(&cost.unit).into_iter().flat_map(|unit| &unit.members);
    let names: Vec<&String> = members.filter_map(|member| document.objects.get(&member.object)).map(|object| &object.name).take(MOST_NAMES).collect();
    let loose: Vec<Value> = if matches!(cost.gap, None | Some(CostGap::NoCompleteUnit)) {
        let one = |loose: &LooseCost| json!({"piece": aliases.object(&loose.object), "count": loose.count, "grams": round(loose.grams), "cost": money(loose.cents)});
        cost.loose.iter().map(one).collect()
    } else {
        Vec::new()
    };
    fields([
        ("unit", json!(aliases.unit(&cost.unit))),
        ("pieces", json!(names)),
        ("cost_each", known(money(cost.each.cents), is_known)),
        ("cost_is_an_estimate", if cost.is_estimate && is_known { json!(true) } else { Value::Null }),
        ("no_cost_each_because", because),
        ("slice_first", json!(missing)),
        ("grams_each", known(round(cost.each.grams), is_weighed)),
        ("grams_each_without_purge", known(round(cost.each.grams - cost.purge_each.grams), is_weighed && has_purge)),
        ("purge_cost_each", known(money(cost.purge_each.cents), is_known && has_purge)),
        ("purge_cost_fixed", known(money(cost.purge_on_plates.cents), is_known && has_purge)),
        ("units_made", json!(cost.units)),
        ("note", if is_weighed && cost.purge_each.grams > cost.each.grams / 2.0 { json!(MOSTLY_PURGE) } else { Value::Null }),
        ("loose", json!(loose)),
    ])
}

pub(crate) fn units_told(document: &Document, sliced: &BTreeMap<&PlateId, (&SliceResult, PlateCost)>, aliases: &mut Aliases, only: Option<&PlateId>) -> Vec<Value> {
    let costs = unit_costs(document, sliced);
    costs.iter().filter(|cost| only.is_none_or(|plate| cost.plates.contains(plate))).map(|cost| described(document, cost, aliases)).collect()
}

impl Workspace {
    pub(crate) fn fresh_slice(&self, tab: &Tab, plate: &PlateId) -> Option<&SliceResult> {
        let sliced = self.slices.get(&(tab.id.clone(), plate.clone()))?;
        let is_same_file = match (&sliced.source, &tab.source()) {
            (Some(own), Some(now)) => std::sync::Arc::ptr_eq(own, now),
            (own, now) => own.is_none() && now.is_none(),
        };
        (is_same_file && sliced.revision == tab.editor.plate_revision(plate)).then_some(&sliced.result)
    }

    pub fn slice_of(&self, tab: &str, plate: &PlateId) -> Option<&SliceResult> {
        self.fresh_slice(self.tabs.iter().find(|open| open.id == tab)?, plate)
    }

    fn sliced_plates<'a>(&'a self, tab: &'a Tab, document: &'a Document) -> BTreeMap<&'a PlateId, (&'a SliceResult, PlateCost)> {
        let used = document.plates.iter().filter(|plate| !plate.placements.is_empty());
        used.filter_map(|plate| {
            let result = self.fresh_slice(tab, &plate.id)?;
            Some((&plate.id, (result, plate_cost(document, plate, result, &self.prices))))
        })
        .collect()
    }

    pub fn unit_costs(&self, tab: &str) -> Vec<UnitCost> {
        let Some(tab) = self.tabs.iter().find(|open| open.id == tab) else { return Vec::new() };
        let document = tab.editor.document();
        unit_costs(document, &self.sliced_plates(tab, document))
    }

    pub(crate) fn costs(&mut self, position: usize) -> Value {
        let document = self.tabs[position].editor.document().clone();
        let mut aliases = std::mem::take(&mut self.tabs[position].aliases);
        let tab = &self.tabs[position];
        let results = self.sliced_plates(tab, &document);
        let mut whole = PlateCost::default();
        let mut not_sliced = Vec::new();
        let mut plates = Vec::new();
        for plate in document.plates.iter().filter(|plate| !plate.placements.is_empty()) {
            let name = aliases.plate(&plate.id);
            let Some((_, cost)) = results.get(&plate.id) else {
                not_sliced.push(name);
                continue;
            };
            whole.seconds += cost.seconds;
            whole.grams += cost.grams;
            whole.cents += cost.cents;
            whole.purge_grams += cost.purge_grams;
            whole.purge_cents += cost.purge_cents;
            whole.unpriced.extend(cost.unpriced.iter().cloned());
            plates.push(fields([("plate", json!(name))].into_iter().chain(shown(cost))));
        }
        let units = units_told(&document, &results, &mut aliases, None);
        let whole = fields([
            ("minutes", json!(whole.seconds.div_ceil(60))),
            ("grams", json!(round(whole.grams))),
            ("cost", if whole.unpriced.is_empty() { json!(money(whole.cents)) } else { Value::Null }),
            ("purge_cost", if whole.unpriced.is_empty() && whole.purge_grams > 0.0 { json!(money(whole.purge_cents)) } else { Value::Null }),
            ("without_price", json!(whole.unpriced)),
        ]);
        let whole = if not_sliced.is_empty() { whole } else { Value::Null };
        drop(results);
        self.tabs[position].aliases = aliases;
        fields([
            ("units", json!(units)),
            ("plates", json!(plates)),
            ("whole_file", whole),
            ("not_sliced", json!(not_sliced)),
            ("currency", json!("$")),
            ("energy_included", json!(false)),
            (
                "next",
                if self.outside.slicing.is_available() {
                    Value::Null
                } else {
                    json!(
                        "slicing does not exist yet in this version, for the person either; weight and cost stay unknown"
                    )
                },
            ),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_unit_pays_for_a_change_only_when_nobody_with_several_colors_is_there() {
        let units = ["many", "plain", "other"].map(|name| UnitId(name.to_owned()));
        let colors = |own: [&[u8]; 3]| -> Colors { units.iter().zip(own).filter(|(_, slots)| !slots.is_empty()).map(|(unit, slots)| (unit, slots.iter().copied().map(SlotIndex).collect())).collect() };
        let everywhere = colors([&[0, 1, 2], &[0], &[3]]);
        let payers = |here: [&[u8]; 3], from: u8, to: u8| -> Vec<&str> { paying(&colors(here), &everywhere, Some(SlotIndex(from)), SlotIndex(to)).into_iter().map(|unit| unit.0.as_str()).collect() };
        assert_eq!(payers([&[2], &[0], &[]], 2, 0), ["many"]);
        assert_eq!(payers([&[2], &[0], &[]], 0, 2), ["many"]);
        assert_eq!(payers([&[0, 1], &[0], &[3]], 1, 0), ["many"]);
        assert_eq!(payers([&[], &[0], &[3]], 0, 3), ["other"]);
        assert_eq!(payers([&[], &[0], &[3]], 3, 0), ["plain"]);
    }
}
