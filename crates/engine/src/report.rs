use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use slicer_model::Color;

use crate::causes::Cause;
use crate::checks::Finding;
use crate::gcode::{Share, Sliced};
use crate::prepare::{Family, Tool};

const MOST_DIFFERENCE: f64 = 0.05;
const LEAST_DIFFERENCE: f64 = 0.15;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Grams {
    pub piece: f64,
    pub support: f64,
    pub purge: f64,
    pub tower: f64,
}

impl Grams {
    pub fn total(&self) -> f64 {
        self.piece + self.support + self.purge + self.tower
    }

    fn add(&mut self, share: Share, grams: f64) {
        match share {
            Share::Piece => self.piece += grams,
            Share::Support => self.support += grams,
            Share::Purge => self.purge += grams,
            Share::Tower => self.tower += grams,
            Share::Start => {}
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolUse {
    pub tool: Tool,
    pub grams: Grams,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub engine: String,
    pub family: Family,
    pub tools: Vec<ToolUse>,
    pub grams_by_piece: Vec<Option<f64>>,
    pub rolls_by_piece: Vec<(usize, u8, f64)>,
    pub causes: Vec<Cause>,
    pub seconds: f64,
    pub layers: usize,
    pub height: f32,
    pub color_changes: usize,
    pub official_grams: Option<f64>,
    pub findings: Vec<Finding>,
    pub engine_seconds: f64,
    pub peak_memory: u64,
}

impl Report {
    pub fn grams(&self) -> f64 {
        self.tools.iter().map(|used| used.grams.total()).sum()
    }

    pub fn stops_printing(&self) -> bool {
        self.findings.iter().any(Finding::stops_printing)
    }
}

pub fn tool_uses(sliced: &Sliced, tools: &[Tool]) -> Vec<ToolUse> {
    let mut uses: Vec<ToolUse> =
        tools.iter().map(|tool| ToolUse { tool: tool.clone(), grams: Grams::default() }).collect();
    for ((tool, share), millimeters) in &sliced.laid {
        if let Some(used) = uses.get_mut(usize::from(*tool)) {
            used.grams.add(*share, sliced.grams(*tool, *millimeters));
        }
    }
    uses
}

pub fn scale(uses: &mut [ToolUse], official: f64) -> bool {
    let ours: f64 = uses.iter().map(|used| used.grams.total()).sum();
    let factor = official / ours;
    if !factor.is_finite() || factor <= 0.0 || (factor - 1.0).abs() > MOST_DIFFERENCE && (official - ours).abs() > LEAST_DIFFERENCE {
        return false;
    }
    for used in uses {
        let Grams { piece, support, purge, tower } = &mut used.grams;
        [piece, support, purge, tower].into_iter().for_each(|grams| *grams *= factor);
    }
    true
}

pub fn scale_with_priming(uses: &mut [ToolUse], sliced: &Sliced, official: f64) -> bool {
    if scale(uses, official) {
        return true;
    }
    let mut primed = uses.to_vec();
    for (used, tool) in primed.iter_mut().zip(0_u8..) {
        used.grams.purge += sliced.grams(tool, sliced.primed.get(&tool).copied().unwrap_or(0.0));
    }
    let is_right = scale(&mut primed, official);
    if is_right {
        uses.clone_from_slice(&primed);
    }
    is_right
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Energy {
    pub watts: f64,
    pub price_per_kilowatt_hour: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cost {
    pub by_tool: Vec<Option<f64>>,
    pub energy: f64,
    pub total: f64,
    pub without_price: Vec<(String, Color)>,
}

impl Cost {
    pub fn is_complete(&self) -> bool {
        self.without_price.is_empty()
    }
}

pub type PricePerKilogram<'a> = &'a dyn Fn(&str, Color) -> Option<f64>;

pub fn cost(report: &Report, price: PricePerKilogram, energy: Option<Energy>) -> Cost {
    let mut cost = Cost::default();
    for used in &report.tools {
        let grams = used.grams.total();
        let own = price(&used.tool.material, used.tool.color).map(|price| price * grams / 1000.0);
        if own.is_none() && grams > 0.0 {
            cost.without_price.push((used.tool.material.clone(), used.tool.color));
        }
        cost.total += own.unwrap_or(0.0);
        cost.by_tool.push(own);
    }
    cost.energy = energy.map_or(0.0, |energy| energy.watts / 1000.0 * report.seconds / 3600.0 * energy.price_per_kilowatt_hour);
    cost.total += cost.energy;
    cost
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Totals {
    pub seconds: f64,
    pub grams: Grams,
    pub by_filament: BTreeMap<(String, Color), f64>,
    pub cost: f64,
    pub without_price: Vec<(String, Color)>,
    pub not_sliced: Vec<usize>,
}

impl Totals {
    pub fn is_complete(&self) -> bool {
        self.not_sliced.is_empty() && self.without_price.is_empty()
    }
}

pub fn totals(plates: &[Option<&Report>], price: PricePerKilogram, energy: Option<Energy>) -> Totals {
    let mut totals = Totals::default();
    for (index, report) in plates.iter().enumerate() {
        let Some(report) = report else {
            totals.not_sliced.push(index);
            continue;
        };
        totals.seconds += report.seconds;
        for used in report.tools.iter().filter(|used| used.tool.is_used) {
            let Grams { piece, support, purge, tower } = used.grams;
            totals.grams.piece += piece;
            totals.grams.support += support;
            totals.grams.purge += purge;
            totals.grams.tower += tower;
            *totals.by_filament.entry((used.tool.material.clone(), used.tool.color)).or_default() += used.grams.total();
        }
        let cost = cost(report, price, energy);
        totals.cost += cost.total;
        for missing in cost.without_price {
            if !totals.without_price.contains(&missing) {
                totals.without_price.push(missing);
            }
        }
    }
    totals
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plastic_laid_before_the_print_explains_a_heavier_official_weight() {
        let sliced = Sliced { primed: BTreeMap::from([(0, 200.0)]), ..Sliced::default() };
        let primed = sliced.grams(0, 200.0);
        let tool = Tool { slot: slicer_model::SlotIndex(0), color: Color { red: 0, green: 0, blue: 0, alpha: 255 }, material: "PLA".into(), name: String::new(), feeder_place: None, is_used: true };
        let uses = || vec![ToolUse { tool: tool.clone(), grams: Grams { piece: 4.0, ..Grams::default() } }];
        let near = |found: f64, wanted: f64| assert!((found - wanted).abs() < 0.01, "{found} instead of {wanted}");
        let mut same = uses();
        assert!(scale_with_priming(&mut same, &sliced, 4.0));
        near(same[0].grams.purge, 0.0);
        let mut heavier = uses();
        assert!(scale_with_priming(&mut heavier, &sliced, 4.0 + primed));
        near(heavier[0].grams.piece, 4.0);
        near(heavier[0].grams.purge, primed);
        let mut wrong = uses();
        assert!(!scale_with_priming(&mut wrong, &sliced, 9.0));
        assert_eq!(wrong, uses());
    }
}
