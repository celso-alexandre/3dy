use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use slicer_editor::Revision;
use slicer_mcp::{Control, SliceResult};
use slicer_model::{Document, PlateId};
use slicer_threemf::Source;

use crate::app::App;
use crate::price::{self, Amount};
use crate::text::fill;

const IDLE: Duration = Duration::from_secs(4);
const PAUSE: Duration = Duration::from_millis(700);
const SHOWN: Duration = Duration::from_secs(10);
const FADES: Duration = Duration::from_secs(2);
const LATER: Duration = Duration::from_secs(20);
const SLOW: Duration = Duration::from_secs(6);
const MOST_KEPT: usize = 12;

struct Known {
    tab: String,
    plate: PlateId,
    figures: price::Sliced,
    before: Option<price::Sliced>,
    arrived: Option<Instant>,
    is_stale: bool,
}

struct Kept {
    tab: String,
    plate: PlateId,
    revision: Revision,
    document: Document,
    source: Option<Arc<Source>>,
    result: SliceResult,
}

struct Running {
    since: Instant,
    tab: String,
    plate: PlateId,
    revision: Revision,
    control: Control,
}

#[derive(Default)]
pub struct Live {
    known: Vec<Known>,
    kept: VecDeque<Kept>,
    running: Option<Running>,
    stopped: Vec<(String, PlateId)>,
    looked: Option<(String, PlateId, Revision, Instant)>,
    not_before: Option<Instant>,
}

pub struct Difference {
    pub words: [String; 3],
    pub strength: f32,
}

fn is_same_plate(first: &Document, second: &Document, plate: &PlateId) -> bool {
    let own = |document: &Document| document.plates.iter().find(|own| own.id == *plate).cloned();
    let (Some(a), Some(b)) = (own(first), own(second)) else { return false };
    let is_alike = a.settings == b.settings && a.machine == b.machine && a.reserved_slots == b.reserved_slots && a.placements == b.placements;
    is_alike && a.placements.iter().all(|placement| first.objects.get(&placement.object) == second.objects.get(&placement.object))
}

fn signed(before: f64, now: f64, words: impl Fn(f64) -> String) -> String {
    if words(before) == words(now) || (now - before).abs() < 1e-9 {
        return String::new();
    }
    fill(if now > before { "totals.more" } else { "totals.less" }, &[("amount", &words((now - before).abs()))])
}

fn difference(before: &price::Sliced, now: &price::Sliced) -> [String; 3] {
    let (before, now) = (price::totals(&[Some(before.clone())]), price::totals(&[Some(now.clone())]));
    let time = |amount: &Amount<u64>| if let Amount::Known(seconds) = amount { *seconds as f64 } else { 0.0 };
    let grams = |amount: &Amount<f64>| if let Amount::Known(grams) = amount { *grams } else { 0.0 };
    let cost = match (&before.cost, &now.cost) {
        (Amount::Known(before), Amount::Known(now)) => signed(*before as f64, *now as f64, |cents| crate::unit_price::money(cents as price::Cents)),
        _ => String::new(),
    };
    [
        signed(time(&before.seconds), time(&now.seconds), |seconds| crate::check::duration(seconds as u64)),
        signed(grams(&before.grams), grams(&now.grams), crate::check::weight),
        cost,
    ]
}

impl Live {
    fn stop(&mut self) {
        if let Some(running) = self.running.take() {
            running.control.cancel();
            self.stopped.push((running.tab, running.plate));
        }
    }

    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    pub fn forget(&mut self) {
        self.stop();
        (self.known, self.kept) = (Vec::new(), VecDeque::new());
    }

    pub fn pause(&mut self) {
        self.not_before = Some(Instant::now() + LATER);
    }

    pub fn ended(&mut self, tab: &str, plate: &PlateId, was_cancelled: bool) -> bool {
        if let Some(at) = self.stopped.iter().position(|(own, at)| own == tab && at == plate) {
            self.stopped.remove(at);
            return true;
        }
        let is_ours = self.running.as_ref().is_some_and(|running| running.tab == tab && running.plate == *plate);
        if is_ours {
            self.running = None;
            self.not_before = was_cancelled.then(|| Instant::now() + LATER);
        }
        is_ours
    }

    fn find(&self, tab: &str, plate: &PlateId) -> Option<&Known> {
        self.known.iter().find(|known| known.tab == tab && known.plate == *plate)
    }
}

impl App {
    pub fn is_live(&self) -> bool {
        self.preferences.slices_ahead() && self.ahead.is_usable()
    }

    pub fn is_first_slice(&self) -> bool {
        let (tab, plate) = self.place();
        self.is_live() && self.live.find(&tab, &plate).is_none() && self.live.running.as_ref().is_some_and(|running| (&running.tab, &running.plate) == (&tab, &plate))
    }

    pub fn live_wait(&self) -> Option<&'static str> {
        let held = self.live.running.as_ref()?.control.noted::<crate::slicing::Held>()?;
        Some(held.0).filter(|words| !words.is_empty())
    }

    pub fn live_is_running(&self) -> bool {
        self.live.is_running()
    }

    pub fn is_live_slow(&self) -> bool {
        self.live_wait().is_some() || self.live.running.as_ref().is_some_and(|running| running.since.elapsed() > SLOW)
    }

    pub fn update_now(&mut self) {
        let plate = self.place().1;
        self.ask_for_slices(vec![plate]);
    }

    pub fn forget_slices(&mut self, plates: &[PlateId]) {
        let tab = self.tabs[self.active].id.clone();
        self.live.kept.clear();
        self.live.stop();
        self.desk.workspace_mut().forget_slices(&tab, plates);
    }

    pub fn print_plate(&mut self) {
        let plate = self.tabs[self.active].plate;
        if self.asks_about_commands(&[plate], true) {
            return;
        }
        self.accept_normal_commands();
        if self.result_of(plate).is_none() {
            self.update_now();
        } else if self.has_open_issue() {
            self.open_check();
        } else {
            if !self.print_directly() {
                self.hand_to_program();
            }
            self.ask_again_after_print();
        }
    }

    pub fn stale_cost(&self, plate: usize) -> Option<price::Sliced> {
        let tab = &self.tabs[self.active];
        self.live.find(&tab.id, &tab.plates.get(plate)?.id).filter(|known| known.is_stale).map(|known| known.figures.clone())
    }

    pub fn live_difference(&self) -> Option<Difference> {
        let (tab, plate) = self.place();
        let known = self.live.find(&tab, &plate).filter(|known| !known.is_stale)?;
        let left = SHOWN.checked_sub(known.arrived?.elapsed())?;
        let strength = (left.as_secs_f32() / FADES.as_secs_f32()).min(1.0);
        Some(Difference { words: difference(known.before.as_ref()?, &known.figures), strength })
    }

    pub fn follow_live(&mut self, ctx: &egui::Context) {
        let open: Vec<&str> = self.tabs.iter().map(|tab| tab.id.as_str()).collect();
        self.live.known.retain(|known| open.contains(&known.tab.as_str()));
        self.live.kept.retain(|kept| open.contains(&kept.tab.as_str()));
        if self.tabs.is_empty() || self.is_preparing() {
            return self.live.stop();
        }
        let (tab, plate) = self.place();
        let revision = self.editor().plate_revision(&plate);
        let is_elsewhere = |running: &Running| (&running.tab, &running.plate, running.revision) != (&tab, &plate, revision);
        if self.live.running.as_ref().is_some_and(is_elsewhere) {
            self.live.stop();
        }
        match self.cost_of(self.tabs[self.active].plate) {
            Some(figures) => self.live_arrived(ctx, tab, plate, revision, figures),
            None => self.live_stale(ctx, tab, plate, revision),
        }
    }

    fn live_arrived(&mut self, ctx: &egui::Context, tab: String, plate: PlateId, revision: Revision, figures: price::Sliced) {
        let source = self.file().source();
        let is_same_file = |kept: &Kept| kept.source.as_ref().map(Arc::as_ptr) == source.as_ref().map(Arc::as_ptr);
        let is_known = self.live.kept.iter().any(|kept| is_same_file(kept) && (&kept.tab, &kept.plate, kept.revision) == (&tab, &plate, revision));
        if !is_known && let Some(result) = self.result_of(self.tabs[self.active].plate).cloned() {
            let document = self.document().clone();
            self.live.kept.push_front(Kept { tab: tab.clone(), plate: plate.clone(), revision, document, source, result });
            self.live.kept.truncate(MOST_KEPT);
        }
        match self.live.known.iter_mut().find(|known| known.tab == tab && known.plate == plate) {
            None => self.live.known.push(Known { tab, plate, figures, before: None, arrived: None, is_stale: false }),
            Some(known) => {
                known.figures = figures;
                if std::mem::take(&mut known.is_stale) {
                    known.arrived = Some(Instant::now());
                }
                match known.arrived.map(|arrived| arrived.elapsed()) {
                    Some(age) if age >= SHOWN => (known.arrived, known.before) = (None, None),
                    Some(age) if age + FADES >= SHOWN => ctx.request_repaint_after(Duration::from_millis(40)),
                    Some(age) => ctx.request_repaint_after(SHOWN - FADES - age),
                    None => {}
                }
            }
        }
    }

    fn live_stale(&mut self, ctx: &egui::Context, tab: String, plate: PlateId, revision: Revision) {
        let known = self.live.known.iter_mut().find(|known| known.tab == tab && known.plate == plate);
        let is_first = known.is_none();
        if let Some(known) = known
            && !std::mem::replace(&mut known.is_stale, true)
        {
            known.arrived = None;
            known.before.get_or_insert_with(|| known.figures.clone());
        }
        let since = match &self.live.looked {
            Some((at_tab, at_plate, at, since)) if (at_tab, at_plate, *at) == (&tab, &plate, revision) => *since,
            _ => {
                self.live.looked = Some((tab.clone(), plate.clone(), revision, Instant::now()));
                self.live.not_before = None;
                let document = self.document();
                let source = self.file().source().map(|source| Arc::as_ptr(&source));
                let is_same_file = |kept: &Kept| kept.source.as_ref().map(Arc::as_ptr) == source;
                let same = self.live.kept.iter().filter(|kept| is_same_file(kept)).find(|kept| kept.tab == tab && kept.plate == plate && is_same_plate(&kept.document, document, &plate));
                if let Some(result) = same.map(|kept| kept.result.clone()) {
                    self.desk.workspace_mut().reuse_slice(&tab, &plate, result);
                    return ctx.request_repaint();
                }
                Instant::now()
            }
        };
        let has_failed = self.has_failed(self.tabs[self.active].plate);
        let view = self.tabs[self.active].view();
        let is_possible = self.is_live() && !has_failed && view.machine.is_some() && !view.pieces.is_empty();
        let is_held = self.painting.is_some() || (is_first && (!self.ahead.is_supported() || self.is_looking_for_denser()));
        if !is_possible || is_held || self.live.is_running() || !self.work.turns.is_empty() {
            return;
        }
        let is_busy = self.filling || ctx.input(|input| input.pointer.any_down());
        let quiet = if is_first { IDLE.saturating_sub(self.ahead.touched.elapsed()) } else { Duration::ZERO };
        let rest = PAUSE.saturating_sub(since.elapsed()).max(quiet).max(self.live.not_before.map_or(Duration::ZERO, |at| at.saturating_duration_since(Instant::now())));
        if is_busy || !rest.is_zero() {
            return ctx.request_repaint_after(rest.max(Duration::from_millis(60)));
        }
        let control = Control::default();
        self.desk.slice_quietly(&tab, &plate, control.clone());
        self.live.running = Some(Running { since: Instant::now(), tab, plate, revision, control });
    }

    pub fn describe_live(&self) -> String {
        if self.tabs.is_empty() {
            return "none".to_owned();
        }
        let (tab, plate) = self.place();
        match self.live.find(&tab, &plate) {
            None => if self.is_first_slice() { "first" } else { "none" }.to_owned(),
            Some(known) if known.is_stale => if self.live.is_running() { "running" } else { "stale" }.to_owned(),
            Some(_) => self.live_difference().map_or_else(|| "current".to_owned(), |difference| format!("new:{}", difference.words.join("/").replace(' ', "_"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn differences_have_a_sign_and_unchanged_figures_stay_silent() {
        let sliced = |seconds: u64, grams: f64| price::Sliced { seconds, energy: 0, filaments: vec![(grams, Some(10_000))] };
        assert_eq!(difference(&sliced(4200, 26.1), &sliced(4680, 28.9)), ["+8 min", "+2,8 g", "+$ 0,28"]);
        assert_eq!(difference(&sliced(4680, 28.9), &sliced(4200, 28.9)), ["−8 min", "", ""]);
    }

    #[test]
    fn only_the_same_plate_content_counts_as_the_same() {
        let document = crate::edits::tests::sample();
        let plate = document.plates[0].id.clone();
        let mut other = document.clone();
        other.plates[0].label = "x".to_owned();
        assert!(is_same_plate(&document, &other, &plate));
        other.plates[0].settings.process.changes.insert("wall_loops".to_owned(), slicer_model::SettingValue::One("9".to_owned()));
        assert!(!is_same_plate(&document, &other, &plate));
    }
}
