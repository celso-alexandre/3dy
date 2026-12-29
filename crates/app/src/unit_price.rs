use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, CursorIcon, Pos2, Rect, Ui, pos2, vec2};
use slicer_mcp::{CostGap, LooseCost, UnitCost};
use slicer_model::{ObjectId, PlateId, UnitId};

use crate::app::App;
use crate::check::{duration, weight};
use crate::edits;
use crate::theme::Icon;
use crate::price::{self, Amount, Cents};
use crate::progress::State;
use crate::text::{count, fill, text};
use crate::theme::{medium, regular, semibold};
use crate::workbench::Popup;

const KEPT: Duration = Duration::from_millis(300);
const SHOWN: Duration = Duration::from_secs(10);
const LINE: f32 = 18.0;
const MOST_COLUMNS: usize = 2;
const PICTURE_PLACE: usize = 12;

struct Seen {
    tab: String,
    cost: UnitCost,
    before: Option<(Cents, Instant)>,
}

#[derive(Default)]
pub struct UnitPrices {
    now: Option<(Instant, String, Vec<UnitCost>)>,
    seen: Vec<Seen>,
}

#[derive(Clone, Copy)]
struct Readiness {
    is_ready: bool,
    is_updating: bool,
    is_first: bool,
}

impl UnitPrices {
    pub fn refresh(&mut self) {
        self.now = None;
    }

    fn note(&mut self, tab: &str, costs: &[UnitCost]) {
        for cost in costs {
            let Some(cents) = cost.cents_each() else { continue };
            match self.seen.iter_mut().find(|seen| seen.tab == tab && seen.cost.unit == cost.unit) {
                None => self.seen.push(Seen { tab: tab.to_owned(), cost: cost.clone(), before: None }),
                Some(seen) => {
                    let known = seen.cost.cents_each().unwrap_or(cents);
                    if known != cents {
                        seen.before = Some((known, Instant::now()));
                    }
                    seen.cost = cost.clone();
                }
            }
        }
    }

    fn last(&self, tab: &str, unit: &UnitId) -> Option<&Seen> {
        self.seen.iter().find(|seen| seen.tab == tab && seen.cost.unit == *unit)
    }
}

pub fn money(cents: Cents) -> String {
    fill("totals.amount", &[("price", &price::plain(cents))])
}

fn cents(amount: f64) -> Cents {
    amount.round().max(0.0) as Cents
}

pub fn loose_of(cost: &UnitCost) -> (usize, Cents) {
    let sum = |amount: fn(&LooseCost) -> f64| cost.loose.iter().map(amount).sum::<f64>();
    (sum(|loose| f64::from(loose.count)) as usize, cents(sum(|loose| loose.cents)))
}

fn purge_words(whole: (f64, Option<f64>), each: Option<(f64, Option<f64>)>, plates: usize) -> String {
    let show = |(grams, amount): (f64, Option<f64>)| amount.map_or_else(|| weight(grams), |amount| money(cents(amount)));
    let place = if plates > 1 { "price.purge_plates" } else { "price.purge_plate" };
    let words = fill(place, &[("amount", &show(whole))]);
    each.map_or_else(|| words.clone(), |each| format!("{words} · {}", fill("price.purge_each", &[("amount", &show(each))])))
}

impl App {
    pub fn unit_costs(&mut self) -> Vec<UnitCost> {
        let tab = self.tabs[self.active].id.clone();
        if let Some((at, known, costs)) = &self.unit_prices.now
            && *known == tab
            && at.elapsed() < KEPT
        {
            return costs.clone();
        }
        let costs = self.desk.workspace().unit_costs(&tab);
        self.unit_prices.note(&tab, &costs);
        self.unit_prices.now = Some((Instant::now(), tab, costs.clone()));
        costs
    }

    fn costs_on(&mut self, plates: &[usize]) -> Vec<UnitCost> {
        let mut costs = self.unit_costs();
        let tab = &self.tabs[self.active];
        costs.retain(|cost| plates.iter().any(|plate| cost.plates.contains(&tab.plates[*plate].id)));
        let chosen = tab.item().and_then(|item| tab.view().object_of(item));
        let chosen = chosen.and_then(|object| edits::unit_of(self.document(), object)).map(|unit| &unit.id);
        costs.sort_by_key(|cost| chosen != Some(&cost.unit));
        costs
    }

    pub fn price_each(&mut self, plate: usize) -> Option<Cents> {
        match &self.costs_on(&[plate])[..] {
            [cost] => cost.cents_each(),
            _ => None,
        }
    }

    fn unit_name(&self, unit: &UnitId) -> String {
        let (tab, document) = (&self.tabs[self.active], self.document());
        let members = document.units.get(unit).into_iter().flat_map(|unit| &unit.members);
        let names: Vec<String> = members.filter_map(|member| tab.piece_name(document, &member.object)).collect();
        if names.is_empty() { fill("price.a_unit", &[("number", &(document.units.keys().position(|own| own == unit).unwrap_or(0) + 1).to_string())]) } else { names.join(" + ") }
    }

    fn unit_place(&self, unit: &UnitId) -> Option<(usize, usize)> {
        let object = self.first_member(unit)?;
        let tab = &self.tabs[self.active];
        let on = |plate: usize| {
            let placements = &self.document().plates.get(plate)?.placements;
            let own = placements.iter().find(|placement| placement.object == object)?;
            Some((plate, tab.plates.get(plate)?.items.iter().position(|item| *item == own.id)?))
        };
        on(tab.plate).or_else(|| (0..tab.plates.len()).find_map(on))
    }

    fn first_member(&self, unit: &UnitId) -> Option<ObjectId> {
        Some(self.document().units.get(unit)?.members.first()?.object.clone())
    }

    fn units_on(&self, costs: &[UnitCost], plates: &[usize]) -> usize {
        let plate = plates.first().map(|plate| &self.tabs[self.active].plates[*plate].id);
        let here = |cost: &UnitCost| match (plates.len(), self.first_member(&cost.unit), plate) {
            (1, Some(object), Some(plate)) if cost.plates.len() > 1 => edits::count_on_plate(self.document(), &object, plate),
            _ => cost.units as usize,
        };
        costs.iter().map(here).sum()
    }

    fn purge_on(&self, plates: &[usize]) -> (f64, Option<f64>) {
        let prices = self.desk.workspace().prices();
        let (mut grams, mut amount) = (0.0, Some(0.0));
        for plate in plates {
            let rolls = &self.tabs[self.active].plates[*plate].rolls;
            for used in self.result_of(*plate).into_iter().flat_map(|result| &result.filaments).filter(|used| used.wasted_grams > 0.0) {
                let price = rolls.get(usize::from(used.slot.0)).and_then(|roll| prices.of(&roll.kind, crate::workbench::opaque(roll.color)));
                grams += used.wasted_grams;
                amount = amount.zip(price).map(|(sum, price)| sum + used.wasted_grams * price as f64 / 1000.0);
            }
        }
        (grams, amount)
    }

    fn missing_plates(&self, cost: &UnitCost, shown: &[usize]) -> Vec<PlateId> {
        let Some(CostGap::NotSliced(missing)) = &cost.gap else { return Vec::new() };
        let is_shown = |plate: &PlateId| shown.iter().any(|at| self.tabs[self.active].plates[*at].id == *plate);
        if missing.iter().any(is_shown) { Vec::new() } else { missing.clone() }
    }

    fn slice_missing(&mut self, ui: &Ui, at: Pos2, missing: &[PlateId], align: Align2, room: f32) {
        let tab = &self.tabs[self.active];
        let mut label = match missing {
            [plate] => fill("price.slice_plate", &[("plate", &tab.plates.iter().position(|view| view.id == *plate).map(|index| tab.label(index)).unwrap_or_default())]),
            _ => fill("price.slice_more", &[("count", &missing.len().to_string())]),
        };
        let wide = |label: &str| ui.painter().layout_no_wrap(label.to_owned(), medium(12.5), Color32::PLACEHOLDER).size().x;
        while wide(&label) > room && label.chars().count() > 8 {
            label = label.chars().take(label.chars().count() - 2).chain(['…']).collect();
        }
        let left = if align == Align2::RIGHT_CENTER { at.x - wide(&label) } else { at.x };
        if self.link(ui, pos2(left, at.y - 8.0), "slice missing", &label) {
            self.ask_for_slices(missing.to_vec());
        }
    }

    pub fn price_figures(&mut self, ui: &mut Ui, rect: Rect, shown: &[usize], figures: &price::Totals, [is_ready, is_updating, is_first]: [bool; 3]) {
        let theme = self.theme;
        let state = Readiness { is_ready, is_updating, is_first };
        let costs = self.costs_on(shown);
        let row = Rect::from_min_max(rect.min, pos2(rect.max.x, rect.max.y - 2.0 * LINE));
        if is_ready && !self.work.is_checking {
            let area = Rect::from_min_max(rect.min - vec2(6.0, 0.0), pos2(rect.max.x - 34.0, rect.max.y));
            let response = self.click(ui, area, "figures");
            if response.hovered() {
                ui.painter().rect_filled(area, 5.0, theme.hover);
            }
            if response.on_hover_text(text("totals.check")).clicked() {
                self.open_check();
            }
        }
        if let Some(object) = costs.first().and_then(|cost| self.first_member(&cost.unit))
            && self.icon_button(ui, pos2(rect.max.x - 13.0, row.center().y), 13.0, "unit", Icon::More, true).clicked()
        {
            self.ui.close();
            self.ui.popup = Some(Popup::Unit { object });
            self.ui.popup_rect = None;
        }
        let row = Rect::from_min_max(row.min, pos2(rect.max.x - 34.0, row.max.y));
        match &costs[..] {
            [] => {}
            [cost] => self.one_price(ui, row, cost, shown, state),
            several => self.several_prices(ui, row, several, shown, state),
        }
        self.whole_lines(ui, Rect::from_min_max(pos2(rect.min.x, row.max.y), rect.max), &costs, shown, figures, state);
    }

    fn known_price(&self, cost: &UnitCost, shown: &[usize], state: Readiness) -> Option<(Cents, bool)> {
        if let Some(cents) = cost.cents_each() {
            return Some((cents, true));
        }
        let is_old = state.is_updating && self.missing_plates(cost, shown).is_empty();
        let seen = self.unit_prices.last(&self.tabs[self.active].id, &cost.unit).filter(|_| is_old)?;
        Some((seen.cost.cents_each()?, false))
    }

    fn price_ink(&self, value: Option<(Cents, bool)>) -> (String, Color32) {
        match value {
            Some((cents, is_current)) => (money(cents), if is_current { self.theme.text } else { self.theme.text.gamma_multiply(0.42) }),
            None => (text("totals.none").to_owned(), self.theme.strong_line),
        }
    }

    fn several_prices(&mut self, ui: &mut Ui, row: Rect, costs: &[UnitCost], shown: &[usize], state: Readiness) {
        let theme = self.theme;
        let rest = costs.len().saturating_sub(MOST_COLUMNS);
        let column = (row.width() - if rest > 0 { 32.0 } else { 0.0 }) / MOST_COLUMNS as f32;
        for (at, cost) in costs.iter().take(MOST_COLUMNS).enumerate() {
            let (left, room) = (row.min.x + at as f32 * column, column - 12.0);
            let (price, ink) = self.price_ink(self.known_price(cost, shown, state));
            let missing = if state.is_ready && cost.gap == Some(CostGap::NoPrice) { self.missing_price(shown) } else { None };
            if let Some(kind) = missing {
                if self.link(ui, pos2(left, row.min.y + 3.0), &format!("set missing price {}", at + 1), text("totals.set_price")) {
                    self.show_popup(Popup::Price { at: pos2(row.max.x + 34.0, row.min.y - 40.0), kind });
                }
            } else {
                theme.text(ui.painter(), pos2(left, row.min.y + 11.0), Align2::LEFT_CENTER, &price, semibold(20.0), ink, room);
            }
            let below = pos2(left, row.max.y - 9.0);
            let missing = self.missing_plates(cost, shown);
            if !missing.is_empty() {
                self.slice_missing(ui, below, &missing, Align2::LEFT_CENTER, room);
                continue;
            }
            let (name, suffix) = (self.unit_name(&cost.unit), text("price.named"));
            let whole = format!("{name}{suffix}");
            let wide = ui.painter().layout_no_wrap(whole.clone(), medium(12.5), theme.text).size().x;
            match self.unit_place(&cost.unit).filter(|_| wide > room) {
                Some((plate, item)) => {
                    let picture = Rect::from_center_size(pos2(left + 14.0, row.max.y - 11.0), vec2(28.0, 20.0));
                    let pixels = ui.ctx().pixels_per_point();
                    let texture = self.piece_picture(plate, item, PICTURE_PLACE + at, [(picture.width() * pixels) as u32, (picture.height() * pixels) as u32]);
                    ui.painter().image(texture, picture, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                    theme.text(ui.painter(), pos2(picture.max.x + 6.0, below.y), Align2::LEFT_CENTER, text("price.per_unit"), medium(12.5), theme.text, room - 40.0);
                    let over = Rect::from_min_max(pos2(left, row.min.y), pos2(left + room, row.max.y));
                    ui.interact(over, ui.scope_id().with(("unit name", at)), egui::Sense::hover()).on_hover_text(name);
                }
                None => {
                    theme.text(ui.painter(), below, Align2::LEFT_CENTER, &whole, medium(12.5), theme.text, room);
                }
            }
        }
        if rest > 0 {
            let more = Rect::from_min_max(pos2(row.max.x - 30.0, row.min.y), row.max);
            let response = self.control(ui, more, "more units", state.is_ready, CursorIcon::PointingHand);
            theme.text(ui.painter(), more.center(), Align2::CENTER_CENTER, &format!("+{rest}"), semibold(13.0), if state.is_ready { theme.accent } else { theme.muted }, 32.0);
            if response.clicked() {
                self.open_check();
            }
        }
    }

    fn one_price(&mut self, ui: &mut Ui, row: Rect, cost: &UnitCost, shown: &[usize], state: Readiness) {
        let theme = self.theme;
        let value = self.known_price(cost, shown, state);
        let (price, ink) = self.price_ink(value);
        let big = theme.text(ui.painter(), row.left_center(), Align2::LEFT_CENTER, &price, semibold(26.0), ink, 170.0);
        let words = theme.text(ui.painter(), pos2(big.max.x + 9.0, row.center().y + 3.5), Align2::LEFT_CENTER, text("price.per_unit"), medium(14.0), theme.text, 90.0);
        let at = row.right_center();
        let room = row.max.x - words.max.x - 10.0;
        if state.is_updating || state.is_first {
            let at = pos2(words.max.x + 18.0, at.y);
            if self.has_failed(shown[0]) {
                ui.painter().circle_filled(at, 8.0, theme.warning);
                theme.text(ui.painter(), at, Align2::CENTER_CENTER, "!", semibold(11.0), theme.panel, 16.0);
            } else {
                self.ring(ui, at, 6.5, &State::Waiting { ahead: None, who: None }, 0.0);
                ui.ctx().request_repaint_after(Duration::from_millis(if self.is_software() { 140 } else { 33 }));
            }
            return;
        }
        let missing = self.missing_plates(cost, shown);
        if !missing.is_empty() {
            return self.slice_missing(ui, at, &missing, Align2::RIGHT_CENTER, room);
        }
        if cost.gap == Some(CostGap::NoPrice) {
            let all: Vec<usize> = (0..self.tabs[self.active].plates.len()).collect();
            let Some(kind) = self.missing_price(shown).or_else(|| self.missing_price(&all)) else { return };
            let width = ui.painter().layout_no_wrap(text("totals.set_price").to_owned(), medium(12.5), theme.accent).size().x;
            if self.link(ui, pos2(at.x - width, at.y - 8.0), "set missing price", text("totals.set_price")) {
                self.show_popup(Popup::Price { at: pos2(row.max.x + 34.0, row.min.y - 40.0), kind });
            }
            return;
        }
        let two = |first: &str, second: &str, color: Color32| {
            theme.text(ui.painter(), at - vec2(0.0, 8.0), Align2::RIGHT_CENTER, first, semibold(12.5), color, room);
            theme.text(ui.painter(), at + vec2(0.0, 8.0), Align2::RIGHT_CENTER, second, regular(12.0), color, room);
        };
        let before = self.unit_prices.last(&self.tabs[self.active].id, &cost.unit).and_then(|seen| seen.before).filter(|(_, at)| at.elapsed() < SHOWN);
        if let Some(((before, _), (now, true))) = before.zip(value) {
            ui.ctx().request_repaint_after(Duration::from_millis(500));
            let sign = if now > before { "totals.more" } else { "totals.less" };
            return two(&fill(sign, &[("amount", &money(now.abs_diff(before)))]), text("price.per_unit"), theme.accent);
        }
        let (loose, amount) = loose_of(cost);
        if loose > 0 && matches!(cost.gap, None | Some(CostGap::NoCompleteUnit)) {
            let all = if loose == 1 { money(amount) } else { fill("price.all_loose", &[("amount", &money(amount))]) };
            two(&count("price.loose", loose), &all, theme.muted);
        }
    }

    fn whole_lines(&mut self, ui: &mut Ui, rect: Rect, costs: &[UnitCost], shown: &[usize], figures: &price::Totals, state: Readiness) {
        let theme = self.theme;
        let units = self.units_on(costs, shown);
        let is_whole = shown.len() > 1;
        let (first, second) = (rect.min.y + LINE / 2.0, rect.min.y + LINE * 1.5);
        let is_repeated = matches!(costs, [cost] if cost.units == 1 && cost.gap.is_none() && cost.loose.is_empty() && cost.plates.len() == shown.len());
        let mut words = Vec::new();
        if let (Amount::Known(seconds), Amount::Known(grams)) = (&figures.seconds, &figures.grams) {
            words.extend([duration(*seconds), weight(*grams)]);
            match &figures.cost {
                Amount::Known(cents) if !is_repeated => words.push(money(*cents)),
                Amount::MissingPrice { .. } => words.push(text("price.none").to_owned()),
                _ => {}
            }
        }
        let ink = if state.is_ready { theme.text } else { theme.text.gamma_multiply(0.42) };
        let numbers = theme.text(ui.painter(), pos2(rect.max.x, first), Align2::RIGHT_CENTER, &words.join(" · "), semibold(12.5), ink, rect.width() * 0.66);
        if !costs.is_empty() {
            let units = count("piece.unit", units);
            let left = if is_whole { fill("price.all_plates", &[("count", &shown.len().to_string()), ("units", &units)]) } else { fill("price.whole_plate", &[("units", &units)]) };
            theme.text(ui.painter(), pos2(rect.min.x, first), Align2::LEFT_CENTER, &left, medium(12.5), theme.muted, numbers.min.x - rect.min.x - 8.0);
        }
        if let Some(wait) = self.live_wait().filter(|_| state.is_updating) {
            theme.text(ui.painter(), pos2(rect.min.x, second), Align2::LEFT_CENTER, wait, medium(12.5), theme.muted, rect.width());
            return;
        }
        let difference = if state.is_ready && !is_whole { self.live_difference() } else { None };
        if let Some(difference) = difference.filter(|difference| difference.words.iter().any(|words| !words.is_empty())) {
            let words: Vec<&str> = difference.words.iter().map(String::as_str).filter(|words| !words.is_empty()).collect();
            theme.text(ui.painter(), pos2(rect.max.x, second), Align2::RIGHT_CENTER, &words.join(" · "), semibold(12.5), theme.accent.gamma_multiply(difference.strength), rect.width());
            return;
        }
        if !costs.is_empty() && !state.is_updating && !state.is_first && matches!(figures.seconds, Amount::NotSliced { .. }) {
            theme.text(ui.painter(), pos2(rect.min.x, second), Align2::LEFT_CENTER, text("totals.slice_first"), medium(12.5), theme.muted, rect.width());
            return;
        }
        let purge = self.purge_on(shown);
        if !state.is_ready || purge.0 <= 0.0 {
            return;
        }
        let words = match costs {
            [cost] if matches!(cost.gap, None | Some(CostGap::NoPrice)) => {
                let share = |share: slicer_mcp::Share| (share.grams, cost.gap.is_none().then_some(share.cents));
                purge_words(share(cost.purge_on_plates), (cost.units > 1).then(|| share(cost.purge_each)), cost.plates.len())
            }
            _ => purge_words(purge, None, shown.len()),
        };
        let line = Rect::from_min_size(pos2(rect.min.x, second - LINE / 2.0), vec2(rect.width(), LINE));
        theme.text(ui.painter(), line.left_center(), Align2::LEFT_CENTER, &words, medium(12.5), theme.muted, rect.width());
        if ui.rect_contains_pointer(line) {
            ui.interact(line, ui.scope_id().with("purge grams"), egui::Sense::hover()).on_hover_text(fill("price.purge_grams", &[("weight", &weight(purge.0))]));
        }
    }

    pub fn checked_prices(&mut self, ui: &mut Ui, at: Pos2, width: f32, plate: usize) -> f32 {
        const MOST: usize = 5;
        let costs = self.costs_on(&[plate]);
        let mut lines: Vec<(String, String, String, bool)> = Vec::new();
        for cost in costs.iter().take(MOST) {
            let name = if costs.len() == 1 { text("price.per_unit").to_owned() } else { format!("{}{}", self.unit_name(&cost.unit), text("price.named")) };
            let note = match &cost.gap {
                None if cost.purge_each.grams > 0.0 => {
                    let share = [money(cents(cost.purge_each.cents)), weight(cost.purge_each.grams)].join(", ");
                    fill("price.purge_in_each", &[("amount", &share)])
                }
                Some(CostGap::NotSliced(missing)) => count("price.not_sliced", missing.len()),
                _ => String::new(),
            };
            lines.push((name, cost.cents_each().map_or_else(|| text("totals.none").to_owned(), money), note, true));
            let (loose, amount) = loose_of(cost);
            if loose > 0 && cost.gap.is_none() {
                lines.push((count("price.loose", loose), money(amount), String::new(), false));
            }
        }
        let purge = self.purge_on(&[plate]);
        let note = if purge.0 > 0.0 { format!("{}, {}", purge_words(purge, None, 1), weight(purge.0)) } else { String::new() };
        let whole = if let Amount::Known(whole) = price::totals(&[self.cost_of(plate)]).cost { money(whole) } else { text("price.none").to_owned() };
        lines.push((fill("price.whole_plate", &[("units", &count("piece.unit", self.units_on(&costs, &[plate])))]), whole, note, false));
        let theme = self.theme;
        let mut y = at.y;
        for (name, value, note, is_main) in lines {
            let shown = theme.text(ui.painter(), pos2(at.x + width, y + 8.0), Align2::RIGHT_CENTER, &value, if is_main { semibold(16.0) } else { medium(13.0) }, theme.text, 130.0);
            theme.text(ui.painter(), pos2(at.x, y + 8.0), Align2::LEFT_CENTER, &name, if is_main { medium(13.5) } else { regular(13.0) }, theme.text, shown.min.x - at.x - 8.0);
            y += 21.0;
            if !note.is_empty() {
                theme.text(ui.painter(), pos2(at.x, y + 5.0), Align2::LEFT_CENTER, &note, regular(12.0), theme.muted, width);
                y += 19.0;
            }
        }
        y + 10.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_purge_line_says_money_or_grams_and_names_its_place() {
        let whole = |key: &str, amount: &str| fill(key, &[("amount", amount)]);
        let each = |amount: &str| format!(" · {}", fill("price.purge_each", &[("amount", amount)]));
        assert_eq!(purge_words((12.0, Some(144.0)), Some((6.0, Some(72.0))), 1), whole("price.purge_plate", "$ 1,44") + &each("$ 0,72"));
        assert_eq!(purge_words((12.0, Some(144.0)), None, 1), whole("price.purge_plate", "$ 1,44"));
        assert_eq!(purge_words((12.0, None), Some((3.0, None)), 2), whole("price.purge_plates", "12,0 g") + &each("3,0 g"));
    }
}
