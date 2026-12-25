use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, Pos2, Rect, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use slicer_editor::Revision;
use slicer_engine::Progress;
use slicer_mcp::Control;
use slicer_model::PlateId;

use crate::app::App;
use crate::gpu::Scan;
use crate::slicing::{place_words, who_is_busy};
use crate::text::{fill, text};
use crate::theme::{Icon, regular, semibold};

const FRAME: Duration = Duration::from_millis(33);
const SLOW_FRAME: Duration = Duration::from_millis(140);
const PREPARED: f64 = 4.0;

pub struct Turn {
    pub tab: String,
    pub plate: PlateId,
    pub revision: Revision,
    control: Option<Control>,
    since: Instant,
    shown: f64,
    changed: Option<Instant>,
    was_waiting: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Queued { place: Option<usize> },
    Waiting { ahead: Option<usize>, who: Option<String> },
    Running,
}

pub struct Shown {
    pub title: String,
    pub detail: String,
    pub share: Option<f64>,
    pub is_claude: bool,
    pub can_cancel: bool,
}

impl Turn {
    fn ahead(&self) -> Option<usize> {
        match self.control.as_ref()?.noted::<Progress>().as_deref() {
            Some(Progress::Waiting { ahead, .. }) => *ahead,
            _ => Some(0),
        }
    }

    fn step(&mut self, seconds: f64) {
        let told = self.control.as_ref().and_then(Control::noted::<Progress>);
        let is_waiting = matches!(told.as_deref(), Some(Progress::Waiting { .. }));
        if std::mem::replace(&mut self.was_waiting, is_waiting) && !is_waiting {
            self.since = Instant::now();
        }
        let age = self.since.elapsed().as_secs_f64();
        let wanted = match told.as_deref() {
            None | Some(Progress::Preparing) => PREPARED * (1.0 - (-age / 3.0).exp()),
            Some(Progress::Waiting { .. }) => 0.0,
            Some(Progress::Slicing { percent, .. }) => PREPARED + f64::from(*percent) * 0.94,
            Some(Progress::Retrying) => self.shown,
            Some(Progress::Finishing) => 99.0,
        };
        if wanted > self.shown {
            self.shown += (wanted - self.shown) * (1.0 - (-seconds / 0.5).exp());
        }
    }
}

fn time(seconds: u64) -> String {
    match seconds {
        0..60 => fill("slicing.seconds", &[("seconds", &seconds.to_string())]),
        _ => fill("slicing.minutes", &[("minutes", &(seconds / 60).to_string()), ("seconds", &(seconds % 60).to_string())]),
    }
}

fn pulse(clock: f64) -> f32 {
    (0.5 + 0.5 * (clock * std::f64::consts::TAU / 1.6).cos()) as f32
}

impl App {
    pub fn ask_for_slices(&mut self, plates: Vec<PlateId>) {
        let id = self.tabs[self.active].id.clone();
        for plate in plates {
            if self.work.turns.iter().any(|turn| turn.tab == id && turn.plate == plate) {
                continue;
            }
            let revision = self.editor().plate_revision(&plate);
            self.work.turns.push(Turn { tab: id.clone(), plate, revision, control: None, since: Instant::now(), shown: 0.0, changed: None, was_waiting: false });
        }
        self.start_next_slice();
    }

    fn start_next_slice(&mut self) {
        const SETTLES: Duration = Duration::from_millis(700);
        let is_ready = |turn: &&mut Turn| turn.control.is_none() && turn.changed.is_none_or(|changed| changed.elapsed() > SETTLES);
        let Some(turn) = self.work.turns.first_mut().filter(is_ready) else { return };
        let control = Control::default();
        (turn.control, turn.since) = (Some(control.clone()), Instant::now());
        self.desk.slice(&turn.tab, &turn.plate, control);
    }

    pub fn cancel_slicing(&mut self) {
        let id = self.tabs[self.active].id.clone();
        let own = !self.ui.is_whole_file();
        let plate = self.tabs[self.active].view().id.clone();
        self.drop_turns(|turn| turn.tab == id && (!own || turn.plate == plate));
    }

    pub fn drop_turns(&mut self, is_dropped: impl Fn(&Turn) -> bool) {
        self.work.turns.retain(|turn| {
            let is_dropped = is_dropped(turn);
            if is_dropped && let Some(control) = &turn.control {
                control.cancel();
            }
            !is_dropped
        });
        self.start_next_slice();
    }

    pub fn follow_turns(&mut self, ctx: &egui::Context) {
        if self.work.turns.is_empty() {
            return;
        }
        let files = self.desk.workspace().tabs();
        let changed: Vec<(String, PlateId)> = self
            .work
            .turns
            .iter()
            .filter(|turn| {
                let file = files.iter().find(|file| file.id == turn.tab);
                file.is_none_or(|file| file.editor.plate_revision(&turn.plate) != turn.revision || !file.editor.document().plates.iter().any(|plate| plate.id == turn.plate))
            })
            .map(|turn| (turn.tab.clone(), turn.plate.clone()))
            .collect();
        for (tab, plate) in changed {
            let file = self.desk.workspace().tabs().iter().find(|file| file.id == tab);
            let revision = file.filter(|file| file.editor.document().plates.iter().any(|own| own.id == plate && !own.placements.is_empty())).map(|file| file.editor.plate_revision(&plate));
            let Some(revision) = revision else {
                self.drop_turns(|turn| (&turn.tab, &turn.plate) == (&tab, &plate));
                continue;
            };
            for turn in self.work.turns.iter_mut().filter(|turn| (&turn.tab, &turn.plate) == (&tab, &plate)) {
                if let Some(control) = turn.control.take() {
                    control.cancel();
                }
                (turn.revision, turn.changed, turn.since, turn.shown) = (revision, Some(Instant::now()), Instant::now(), 0.0);
            }
        }
        self.start_next_slice();
        let seconds = f64::from(ctx.input(|input| input.stable_dt).min(0.3));
        if let Some(turn) = self.work.turns.first_mut() {
            turn.step(seconds);
        }
        if !self.work.turns.is_empty() {
            ctx.request_repaint_after(if self.is_software() { SLOW_FRAME } else { FRAME });
        }
    }

    pub fn plate_name(&self, tab: &str, plate: &PlateId) -> Option<String> {
        let tab = self.tabs.iter().find(|known| known.id == tab)?;
        tab.plates.iter().position(|view| view.id == *plate).map(|at| tab.label(at))
    }

    pub fn turn_ended(&mut self, tab: &str, plate: &PlateId, was_cancelled: bool) -> bool {
        let is_it = |turn: &Turn| {
            let is_over = turn.control.as_ref().is_some_and(|control| !was_cancelled || control.is_cancelled());
            turn.tab == tab && turn.plate == *plate && is_over
        };
        let was_asked = self.work.turns.iter().any(is_it);
        self.work.turns.retain(|turn| !is_it(turn));
        self.start_next_slice();
        was_asked
    }

    pub fn state_of(&self, tab: &str, plate: &PlateId) -> Option<(State, f64)> {
        let at = self.work.turns.iter().position(|turn| turn.tab == tab && turn.plate == *plate)?;
        let (first, turn) = (&self.work.turns[0], &self.work.turns[at]);
        if at > 0 {
            return Some((State::Queued { place: first.ahead().map(|ahead| ahead + at + 1) }, 0.0));
        }
        let state = match turn.control.as_ref().and_then(Control::noted::<Progress>).as_deref() {
            Some(Progress::Waiting { other, ahead }) => State::Waiting { ahead: *ahead, who: who_is_busy(other) },
            _ => State::Running,
        };
        Some((state, turn.shown / 100.0))
    }

    pub fn shown_progress(&self) -> Option<Shown> {
        let (tab, plate) = self.place();
        let whole = self.ui.is_whole_file();
        let turns = &self.work.turns;
        let own = if whole { turns.iter().find(|turn| turn.tab == tab) } else { turns.iter().find(|turn| turn.tab == tab && turn.plate == plate) }?;
        let (state, share) = self.state_of(&own.tab, &own.plate)?;
        let elapsed = time(own.since.elapsed().as_secs());
        let running = turns.first().map(|turn| fill("slicing.running", &[("plate", &self.plate_name(&turn.tab, &turn.plate).unwrap_or_default())]));
        let left = turns.iter().filter(|turn| turn.tab == tab).count() - 1;
        let more = (whole && left > 0).then(|| fill("slicing.more", &[("count", &left.to_string())]));
        let join = |parts: Vec<Option<String>>| parts.into_iter().flatten().collect::<Vec<_>>().join(" · ");
        Some(match state {
            State::Running => Shown { title: running.unwrap_or_default(), detail: join(vec![Some(format!("{:.0}%", share * 100.0)), Some(elapsed), more]), share: Some(share), is_claude: false, can_cancel: true },
            State::Waiting { ahead, who } => Shown { title: place_words(ahead), detail: join(vec![who, Some(elapsed), more]), share: None, is_claude: false, can_cancel: true },
            State::Queued { place } => Shown { title: place_words(place.map(|place| place - 1)), detail: running.unwrap_or_default(), share: None, is_claude: false, can_cancel: true },
        })
    }

    pub fn progress_bar(&mut self, ui: &mut Ui, rect: Rect, shown: &Shown) {
        let theme = self.theme;
        let color = if shown.is_claude { theme.claude } else { theme.accent };
        let clock = ui.input(|input| input.time);
        let rounded = 6.0;
        ui.painter().rect(rect, rounded, theme.raised, Stroke::NONE, StrokeKind::Inside);
        let filled = rect.width() * shown.share.unwrap_or(1.0).clamp(0.0, 1.0) as f32;
        let fill = Rect::from_min_size(rect.min, vec2(filled.max(rounded), rect.height()));
        let tint = color.gamma_multiply(if shown.share.is_some() { 0.42 } else { 0.12 });
        ui.painter().rect_filled(fill, rounded, tint);
        let reach = 70.0;
        let (range, seconds) = if shown.share.is_some() { (fill, 1.6) } else { (rect, 2.2) };
        let middle = range.min.x - reach + (range.width() + 2.0 * reach) * ((clock / seconds).fract() as f32);
        let clip = ui.painter().with_clip_rect(range.shrink(1.0));
        let light = color.gamma_multiply(if shown.share.is_some() { 0.40 } else { 0.55 });
        let mut mesh = egui::Mesh::default();
        for (at, (x, color)) in [(middle - reach, Color32::TRANSPARENT), (middle, light), (middle + reach, Color32::TRANSPARENT)].into_iter().enumerate() {
            mesh.colored_vertex(pos2(x, rect.min.y), color);
            mesh.colored_vertex(pos2(x, rect.max.y), color);
            if at > 0 {
                let corner = at as u32 * 2;
                mesh.add_triangle(corner - 2, corner - 1, corner);
                mesh.add_triangle(corner - 1, corner, corner + 1);
            }
        }
        clip.add(Shape::mesh(mesh));
        ui.painter().rect_stroke(rect, rounded, Stroke::new(1.0, color.gamma_multiply(0.7)), StrokeKind::Inside);
        let right = rect.max.x - 44.0;
        let detail = ui.painter().layout_no_wrap(shown.detail.clone(), regular(13.0), theme.text);
        let title = ui.painter().layout_no_wrap(shown.title.clone(), semibold(14.0), theme.text).size().x;
        let is_tight = title + detail.size().x + 28.0 > right - rect.min.x;
        let room = right - rect.min.x - 14.0;
        if is_tight {
            theme.text(ui.painter(), pos2(rect.min.x + 14.0, rect.center().y - 9.0), Align2::LEFT_CENTER, &shown.title, semibold(14.0), theme.text, room);
            theme.text(ui.painter(), pos2(rect.min.x + 14.0, rect.center().y + 9.0), Align2::LEFT_CENTER, &shown.detail, regular(12.5), theme.text, room);
        } else {
            let start = right - detail.size().x;
            ui.painter().galley(pos2(start, rect.center().y - detail.size().y / 2.0), detail, theme.text);
            theme.text(ui.painter(), pos2(rect.min.x + 14.0, rect.center().y), Align2::LEFT_CENTER, &shown.title, semibold(14.0), theme.text, start - rect.min.x - 24.0);
        }
        if !shown.can_cancel {
            return;
        }
        let cancel = self.icon_button(ui, pos2(rect.max.x - 23.0, rect.center().y), 15.0, "cancel slicing", Icon::Close, true);
        if cancel.on_hover_text(text("slicing.cancel")).clicked() {
            self.cancel_slicing();
        }
    }

    pub fn ring(&self, ui: &Ui, center: Pos2, radius: f32, state: &State, share: f64) {
        let theme = self.theme;
        let clock = ui.input(|input| input.time);
        let width = (radius * 0.24).max(1.8);
        let painter = ui.painter();
        let has_label = radius > 12.0;
        if has_label {
            painter.circle_filled(center, radius + 3.0, theme.chrome.gamma_multiply(0.92));
        }
        painter.circle_stroke(center, radius, Stroke::new(width, theme.strong_line.gamma_multiply(0.45)));
        let arc = |from: f64, length: f64, color: Color32| {
            let points = (0..=32).map(|step| {
                let angle = (from + length * f64::from(step) / 32.0) as f32 * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
                center + egui::Vec2::angled(angle) * radius
            });
            painter.add(Shape::line(points.collect(), Stroke::new(width, color)));
        };
        let label = |words: &str, color: Color32| {
            if has_label {
                theme.text(painter, center, Align2::CENTER_CENTER, words, semibold(radius * 0.72), color, radius * 2.0);
            }
        };
        match state {
            State::Running => {
                arc(0.0, share.max(0.02), theme.accent);
                label(&format!("{:.0}", share * 100.0), theme.text);
            }
            State::Waiting { .. } | State::Queued { .. } => {
                let ink = theme.text.gamma_multiply(0.7 + 0.3 * pulse(clock));
                let place = match state {
                    State::Queued { place } => *place,
                    State::Waiting { ahead, .. } => ahead.map(|ahead| ahead + 1),
                    State::Running => None,
                };
                if matches!(state, State::Waiting { .. }) {
                    arc((clock / 1.8).fract(), 0.18, theme.accent);
                }
                match place {
                    Some(place) => label(&fill("slicing.place_short", &[("place", &place.to_string())]), ink),
                    None if has_label => [-1.0, 0.0, 1.0].iter().for_each(|x| {
                        painter.circle_filled(center + vec2(x * radius * 0.42, 0.0), radius * 0.12, ink);
                    }),
                    None => {}
                }
            }
        }
    }

    pub fn plate_badge(&self, ui: &Ui, picture: Rect, plate: usize) {
        const RADIUS: f32 = 15.0;
        let theme = self.theme;
        let tab = &self.tabs[self.active];
        let center = pos2(picture.max.x - RADIUS - 8.0, picture.min.y + RADIUS + 8.0);
        if let Some((state, share)) = self.state_of(&tab.id, &tab.plates[plate].id) {
            return self.ring(ui, center, RADIUS, &state, share);
        }
        if let Some((share, percent)) = self.plate_print(plate) {
            self.ring(ui, center, RADIUS, &State::Running, f64::from(share));
            theme.text(ui.painter(), center, Align2::CENTER_CENTER, &percent.to_string(), semibold(11.0), theme.text, 26.0);
            return;
        }
        let small = pos2(picture.max.x - 16.0, picture.min.y + 16.0);
        if self.has_failed(plate) || self.result_of(plate).is_some_and(|result| !result.safe_to_print) {
            ui.painter().circle_filled(small, 10.0, theme.warning);
            theme.text(ui.painter(), small, Align2::CENTER_CENTER, "!", semibold(13.0), theme.panel, 20.0);
        } else if let Some(result) = self.result_of(plate) {
            ui.painter().circle_filled(small, 10.0, theme.accent);
            let points = vec![small + vec2(-4.4, 0.2), small + vec2(-1.4, 3.4), small + vec2(4.6, -3.6)];
            ui.painter().add(Shape::line(points, Stroke::new(1.9, theme.on_accent)));
            let words = crate::check::duration(result.seconds);
            let galley = ui.painter().layout_no_wrap(words, semibold(12.0), theme.text);
            let pill = Rect::from_min_max(picture.max - galley.size() - vec2(17.0, 11.0), picture.max - vec2(5.0, 5.0));
            ui.painter().rect_filled(pill, 4.0, theme.chrome.gamma_multiply(0.9));
            ui.painter().galley(pill.center() - galley.size() / 2.0, galley, theme.text);
        }
        if let Some(words) = self.handed_words(plate) {
            let galley = ui.painter().layout_no_wrap(words.to_owned(), semibold(12.0), theme.on_accent);
            let pill = Rect::from_min_size(pos2(picture.min.x + 5.0, picture.max.y - galley.size().y - 11.0), galley.size() + vec2(12.0, 6.0));
            ui.painter().rect_filled(pill, 4.0, theme.accent);
            ui.painter().galley(pill.center() - galley.size() / 2.0, galley, theme.on_accent);
        }
    }

    pub fn tab_ring(&self, ui: &Ui, center: Pos2, index: usize) -> bool {
        let id = &self.tabs[index].id;
        let Some(turn) = self.work.turns.iter().find(|turn| turn.tab == *id).filter(|_| index != self.active) else { return false };
        if let Some((state, share)) = self.state_of(&turn.tab, &turn.plate) {
            self.ring(ui, center, 6.5, &state, share);
        }
        true
    }

    pub fn scan(&self) -> Option<Scan> {
        let (tab, plate) = self.place();
        let (state, share) = self.state_of(&tab, &plate)?;
        let bounds = self.tabs[self.active].view().pieces_bounds()?;
        let tall = bounds.max.z - bounds.min.z;
        let clock = self.ctx.input(|input| input.time);
        let sweep = 0.5 - 0.5 * (clock * std::f64::consts::TAU / 3.2).cos();
        let share = if state == State::Running { share } else { sweep };
        let accent = self.theme.accent;
        Some(Scan {
            height: (bounds.min.z + tall * share) as f32,
            band: (tall * 0.018).max(0.35) as f32,
            fades: state == State::Running,
            color: [accent.r(), accent.g(), accent.b()].map(|channel| f32::from(channel) / 255.0),
        })
    }

    pub fn tell_finished(&self, tab: &str, plate: &PlateId, failure: Option<&str>) {
        if self.is_focused || (failure.is_none() && !self.work.turns.is_empty()) {
            return;
        }
        let name = self.plate_name(tab, plate).unwrap_or_default();
        let result = self.desk.workspace().slice_of(tab, plate);
        let (title, body) = match (failure, result) {
            (Some(words), _) => (fill("slicing.failed_title", &[("plate", &name)]), words.to_owned()),
            (None, Some(result)) => {
                let grams = result.filaments.iter().map(|used| used.grams).sum();
                let body = format!("{}, {}", crate::check::duration(result.seconds), crate::check::weight(grams));
                (fill("slicing.ready_title", &[("plate", &name)]), body)
            }
            (None, None) => return,
        };
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let words = |key| text(key).to_owned();
            let icon = crate::APPLICATION_ID.to_owned();
            if slicer_guard::notify(&slicer_guard::Notified { program: words("app.title"), icon, action: words("slicing.open"), title, body }) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                ctx.request_repaint();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(control: Option<Control>) -> Turn {
        Turn { tab: "d1".into(), plate: PlateId("p1".into()), revision: Revision(0), control, since: Instant::now(), shown: 0.0, changed: None, was_waiting: false }
    }

    #[test]
    fn the_time_starts_again_when_the_wait_is_over() {
        let control = Control::default();
        let mut turn = turn(Some(control.clone()));
        control.note(Progress::Waiting { other: "x".into(), ahead: Some(1) });
        turn.step(0.1);
        turn.since -= Duration::from_secs(300);
        turn.step(0.1);
        assert!(turn.since.elapsed().as_secs() >= 300);
        control.note(Progress::Preparing);
        turn.step(0.1);
        assert!(turn.since.elapsed().as_secs() < 2);
    }

    #[test]
    fn progress_moves_forward_only_and_waits_at_zero() {
        let control = Control::default();
        let mut turn = turn(Some(control.clone()));
        control.note(Progress::Waiting { other: "x".into(), ahead: Some(2) });
        turn.step(1.0);
        assert!(turn.shown == 0.0 && turn.ahead() == Some(2));
        control.note(Progress::Slicing { percent: 50, layer: None });
        let mut before = 0.0;
        for _ in 0..40 {
            turn.step(0.1);
            assert!(turn.shown >= before);
            before = turn.shown;
        }
        assert!((50.0..52.0).contains(&before), "{before}");
        control.note(Progress::Retrying);
        turn.step(1.0);
        control.note(Progress::Slicing { percent: 5, layer: None });
        turn.step(1.0);
        assert_eq!(turn.shown, before);
    }
}
