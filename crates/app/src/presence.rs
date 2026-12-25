use std::collections::VecDeque;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, Id, Order, Rect, Stroke, StrokeKind, Ui, pos2, vec2};
use slicer_editor::Revision;
use slicer_mcp::{ClaudeCall, ClaudeNow, Deed};
use slicer_model::PlateId;

use crate::app::App;
use crate::progress::Shown;
use crate::text::{fill, text};
use crate::theme::{medium, semibold};

const STAYS: Duration = Duration::from_secs(6);
const AFTER_LEAVING: Duration = Duration::from_millis(2500);
const PACE: Duration = Duration::from_millis(1100);
const QUICK_PACE: Duration = Duration::from_millis(700);
const MOST_WAITING: usize = 3;
const MOST_LETTERS: usize = 72;
const WIDTH: f32 = 500.0;
pub const HEIGHT: f32 = 42.0;
const GAP: f32 = 7.0;

#[derive(Clone, Debug, PartialEq)]
struct Line {
    words: String,
    undo: Option<(String, Revision)>,
}

#[derive(Default)]
pub struct Presence {
    waiting: VecDeque<Line>,
    shown: Option<(Line, Instant)>,
    last_deed: Option<Instant>,
    is_connected: bool,
    is_working: bool,
    left: Option<Instant>,
    stopped: Option<Instant>,
    tab: Option<String>,
    plate: Option<PlateId>,
    slicing: Option<(String, Option<PlateId>)>,
}

fn shortened(words: &str) -> String {
    if words.chars().count() <= MOST_LETTERS { words.to_owned() } else { words.chars().take(MOST_LETTERS - 1).chain(['…']).collect() }
}

impl Presence {
    pub fn touched(&mut self, tab: Option<&str>, plate: Option<&PlateId>) {
        if let Some(tab) = tab {
            if self.tab.as_deref() != Some(tab) {
                self.plate = None;
            }
            self.tab = Some(tab.to_owned());
        }
        self.plate = plate.cloned().or(self.plate.take());
        self.last_deed = Some(Instant::now());
        self.stopped = None;
    }

    pub fn say(&mut self, words: String, undo: Option<(String, Revision)>) {
        self.last_deed = Some(Instant::now());
        let line = Line { words: shortened(&words), undo };
        if let Some(same) = self.waiting.iter_mut().find(|known| known.words == line.words) {
            *same = line;
            return;
        }
        if self.waiting.is_empty()
            && let Some((shown, _)) = self.shown.as_mut().filter(|(shown, _)| shown.words == line.words)
        {
            *shown = line;
            return;
        }
        self.waiting.push_back(line);
        while self.waiting.len() > MOST_WAITING {
            self.waiting.remove(self.waiting.len() - 2);
        }
    }

    fn follow(&mut self, now: &ClaudeNow, words: Option<String>) {
        if self.is_connected && !now.is_connected {
            self.left = Some(Instant::now());
        }
        self.is_connected = now.is_connected;
        if now.is_connected {
            self.left = None;
        }
        self.is_working = words.is_some();
        if let Some(words) = words {
            self.say(words, None);
        }
        let pace = if self.waiting.len() > 1 { QUICK_PACE } else { PACE };
        if self.shown.as_ref().is_none_or(|(_, since)| since.elapsed() >= pace)
            && let Some(next) = self.waiting.pop_front()
        {
            self.shown = Some((next, Instant::now()));
        }
        if !self.is_here() {
            (self.shown, self.tab, self.plate, self.slicing) = (None, None, None, None);
            self.waiting.clear();
        }
    }

    pub fn is_here(&self) -> bool {
        if self.stopped.is_some_and(|at| at.elapsed() < STAYS) {
            return true;
        }
        let Some(last) = self.last_deed.filter(|_| self.stopped.is_none()) else { return false };
        let since_shown = self.shown.as_ref().map_or(Duration::ZERO, |(_, since)| since.elapsed());
        if self.left.is_some_and(|left| left.elapsed() > AFTER_LEAVING) && self.waiting.is_empty() && since_shown > PACE {
            return false;
        }
        self.is_working || !self.waiting.is_empty() || last.elapsed() < STAYS
    }

    fn stop(&mut self) {
        self.waiting.clear();
        (self.is_working, self.tab, self.plate, self.slicing) = (false, None, None, None);
        self.stopped = Some(Instant::now());
        self.shown = Some((Line { words: text("claude.stopped").to_owned(), undo: None }, Instant::now()));
    }

    pub fn marks_tab(&self, tab: &str) -> bool {
        self.is_here() && self.tab.as_deref() == Some(tab)
    }

    pub fn marks_plate(&self, tab: &str, plate: &PlateId) -> bool {
        self.marks_tab(tab) && self.plate.as_ref() == Some(plate)
    }

    pub fn marks_slice(&self, tab: &str, plate: &PlateId) -> bool {
        self.is_here() && self.slicing.as_ref().is_some_and(|(own, at)| own == tab && at.as_ref().is_none_or(|at| at == plate))
    }

    pub fn describe(&self) -> String {
        let shown = self.shown.as_ref().filter(|_| self.is_here()).map(|(line, _)| line.words.as_str());
        format!("{shown:?}")
    }
}

impl App {
    fn doing(&self, call: &ClaudeCall) -> String {
        let own = call.tab.as_ref().and_then(|id| self.tabs.iter().position(|tab| tab.id == *id));
        let file = own.map(|at| crate::files::file_name(self.file_at(at)));
        let plate = own.zip(call.plate.as_ref()).and_then(|(at, plate)| {
            let tab = &self.tabs[at];
            Some(tab.label(tab.plates.iter().position(|view| view.id == *plate)?))
        });
        let label = call.label.clone().filter(|label| !label.trim().is_empty());
        let with = |key: &str, name: Option<String>, other: &str| fill(key, &[("name", &name.unwrap_or_else(|| text(other).to_owned()))]);
        match (call.tool.as_str(), label) {
            ("open_document", _) => with("claude.opening", None, "claude.the_file"),
            ("save_document" | "export", _) => with("claude.saving", file, "claude.the_file"),
            ("slice", _) => with("claude.slicing", plate, "claude.the_plate"),
            ("fill_plate", _) => with("claude.filling", plate, "claude.the_plate"),
            ("paint", Some(label)) => with("claude.painting", Some(label), "claude.the_plate"),
            (_, Some(label)) => with("claude.changing", Some(label), "claude.the_plate"),
            _ => text("claude.working").to_owned(),
        }
    }

    pub fn claude_did(&mut self, deed: Deed) {
        let name = deed.file.clone().unwrap_or_else(|| text("claude.the_file").to_owned());
        let plate = self.presence.slicing.as_ref().and_then(|(id, plate)| {
            let tab = self.tabs.iter().find(|tab| tab.id == *id)?;
            Some(tab.label(tab.plates.iter().position(|view| Some(&view.id) == plate.as_ref())?))
        });
        let (key, name) = match deed.tool.as_str() {
            "open_document" => ("claude.opened", name),
            "tabs" => ("claude.closed", name),
            "save_document" => {
                let own = deed.tab.as_ref().and_then(|id| self.tabs.iter().position(|tab| tab.id == *id));
                ("claude.saved", own.map_or(name, |at| crate::files::file_name(self.file_at(at))))
            }
            "export" => ("claude.saved", name),
            "slice" => ("claude.sliced", plate.unwrap_or_else(|| text("claude.the_plate").to_owned())),
            _ => return,
        };
        if key != "claude.closed" {
            self.presence.touched(deed.tab.as_deref(), None);
        }
        if key == "claude.sliced" {
            self.presence.slicing = None;
        }
        self.presence.say(fill(if deed.is_done { key } else { "claude.failed" }, &[("name", &name)]), None);
    }

    pub fn follow_presence(&mut self, ctx: &egui::Context) {
        let now = self.desk.claude_now();
        let is_deed = |call: &&ClaudeCall| call.is_running && (call.is_change || call.moves_view || call.tool == "slice");
        let call = now.calls.iter().find(is_deed).cloned();
        if let Some(call) = &call {
            self.presence.touched(call.tab.as_deref(), call.plate.as_ref());
            if call.tool == "slice" {
                self.presence.slicing = call.tab.clone().map(|tab| (tab, call.plate.clone()));
            }
        } else if self.presence.stopped.is_none() && self.presence.is_here() && now.calls.iter().any(|call| call.is_running) {
            self.presence.last_deed = Some(Instant::now());
        }
        let words = call.map(|call| self.doing(&call));
        self.presence.follow(&now, words);
        if self.presence.is_here() {
            ctx.request_repaint_after(Duration::from_millis(if self.is_software() { 120 } else { 40 }));
        }
    }

    pub fn claude_slice(&self) -> Option<Shown> {
        let (tab, plate) = self.place();
        let is_meant = |call: &ClaudeCall| call.is_running && call.tool == "slice" && call.tab.as_ref() == Some(&tab) && call.plate.as_ref().is_none_or(|own| *own == plate);
        let call = self.desk.claude_now().calls.into_iter().find(is_meant)?;
        let detail = if call.stage.is_empty() { text("claude.name").to_owned() } else { call.stage };
        Some(Shown { title: fill("claude.slicing", &[("name", text("claude.the_plate"))]), detail, share: call.share, is_claude: true, can_cancel: false })
    }

    pub fn space_for_claude(&self) -> f32 {
        if self.presence.is_here() { HEIGHT + GAP } else { 0.0 }
    }

    pub fn claude_presence(&mut self, ctx: &egui::Context, body: Rect) {
        const FRAME: f32 = 3.0;
        if !self.presence.is_here() {
            return;
        }
        let Some((line, _)) = self.presence.shown.clone() else { return };
        let theme = self.theme;
        let is_stopped = self.presence.stopped.is_some();
        let painter = ctx.layer_painter(egui::LayerId::new(Order::Middle, Id::unique("claude frame")));
        if !is_stopped && !self.has_claude_sign() {
            painter.rect_stroke(body, 0.0, Stroke::new(FRAME, theme.claude), StrokeKind::Inside);
        }
        let can_undo = line.undo.as_ref().is_some_and(|(tab, revision)| self.tabs.get(self.active).is_some_and(|own| own.id == *tab) && self.editor().revision() == *revision);
        let mut buttons: Vec<(&'static str, &str)> = Vec::new();
        if !is_stopped {
            buttons.push(("stop claude", text("claude.stop")));
        }
        if self.has_claude_sign() {
            buttons.push(("see claude", text("notice.see")));
        } else if can_undo {
            buttons.push(("undo claude", text("app.undo_short")));
        }
        let widths: Vec<f32> = buttons.iter().map(|(_, label)| painter.layout_no_wrap((*label).to_owned(), semibold(12.5), theme.claude).size().x + 22.0).collect();
        let beside: f32 = widths.iter().map(|width| width + 6.0).sum();
        let size = vec2(WIDTH.min(body.width() - 24.0), HEIGHT);
        let pill = Rect::from_min_size(pos2(body.center().x - size.x / 2.0, body.min.y + GAP), size);
        let (surface, on_surface) = if is_stopped { (theme.bar, theme.on_bar) } else { (theme.claude, theme.on_claude) };
        let clock = ctx.input(|input| input.time);
        let mut chosen = None;
        egui::Area::new(Id::unique("claude presence")).order(Order::Foreground).fixed_pos(pill.min).constrain(false).fade_in(false).show(ctx, |ui: &mut Ui| {
            ui.allocate_exact_size(pill.size(), egui::Sense::click());
            ui.painter().rect(pill, 9.0, surface, Stroke::new(1.0, on_surface.gamma_multiply(0.35)), StrokeKind::Outside);
            let dot = pos2(pill.min.x + 19.0, pill.center().y);
            let turn = (clock / 1.6).fract() as f32 * std::f32::consts::TAU;
            if self.presence.is_working && !self.system_theme.is_still {
                ui.painter().circle_stroke(dot, 6.5, Stroke::new(1.5, on_surface.gamma_multiply(0.4)));
                ui.painter().circle_filled(dot + 6.5 * vec2(turn.cos(), turn.sin()), 2.6, on_surface);
            } else {
                ui.painter().circle_filled(dot, 4.0, on_surface);
            }
            theme.text(ui.painter(), pos2(pill.min.x + 34.0, pill.center().y), Align2::LEFT_CENTER, &line.words, medium(13.5), on_surface, size.x - beside - 48.0);
            let mut right = pill.max.x - 7.0;
            for ((name, label), width) in buttons.iter().zip(&widths) {
                let button = Rect::from_min_max(pos2(right - width, pill.center().y - 13.0), pos2(right, pill.center().y + 13.0));
                right = button.min.x - 6.0;
                let response = self.click(ui, button, *name);
                let is_first = *name == "stop claude";
                let inside = if is_first { on_surface } else { Color32::TRANSPARENT };
                let ink = if is_first { theme.claude } else { on_surface };
                let edge = Stroke::new(1.0, on_surface.gamma_multiply(if response.hovered() { 1.0 } else { 0.7 }));
                ui.painter().rect(button, 5.0, inside.gamma_multiply(if response.hovered() { 0.88 } else { 1.0 }), edge, StrokeKind::Inside);
                theme.text(ui.painter(), button.center(), Align2::CENTER_CENTER, label, semibold(12.5), ink, *width);
                if response.clicked() {
                    chosen = Some(*name);
                }
            }
        });
        match chosen {
            Some("stop claude") => {
                self.desk.person_takes_over();
                self.presence.stop();
                self.drop_claude_sign();
            }
            Some("see claude") => self.see_claude(),
            Some(_) => self.undo(true),
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connected() -> ClaudeNow {
        ClaudeNow { is_connected: true, calls: Vec::new() }
    }

    #[test]
    fn quick_deeds_keep_the_newest_and_never_pile_up() {
        let mut presence = Presence::default();
        for number in 0..20 {
            presence.say(format!("step {number}"), None);
        }
        assert_eq!(presence.waiting.len(), MOST_WAITING);
        assert_eq!((presence.waiting[0].words.as_str(), presence.waiting.back().map(|line| line.words.as_str())), ("step 0", Some("step 19")));
        presence.follow(&connected(), None);
        assert!(presence.is_here() && presence.describe().contains("step 0"));
    }

    #[test]
    fn it_leaves_after_the_last_deed_and_when_stopped() {
        let mut presence = Presence::default();
        presence.follow(&connected(), None);
        assert!(!presence.is_here(), "a connection alone is no deed");
        presence.say("step".into(), None);
        presence.follow(&connected(), None);
        assert!(presence.is_here());
        presence.last_deed = Instant::now().checked_sub(STAYS);
        assert!(!presence.is_here());
        presence.follow(&connected(), Some("slicing".into()));
        presence.last_deed = Instant::now().checked_sub(STAYS * 20);
        assert!(presence.is_here(), "a running slice keeps it");
        presence.stop();
        assert!(presence.is_here() && !presence.marks_tab("d1"));
        presence.stopped = Instant::now().checked_sub(STAYS);
        assert!(!presence.is_here());
        presence.touched(Some("d1"), None);
        assert!(presence.is_here() && presence.marks_tab("d1"));
    }
}
