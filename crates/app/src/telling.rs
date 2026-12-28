use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Order, Pos2, Rect, Sense, Stroke, StrokeKind, pos2, vec2};

use slicer_editor::ErrorKind;

use crate::app::App;
use crate::text::text;
use crate::theme::{Icon, medium, semibold};

const SAVED_FOR: Duration = Duration::from_millis(2600);
const FROM_A_CLICK: Duration = Duration::from_secs(3);
const HINT_WIDTH: f32 = 300.0;
const ALERT_WIDTH: f32 = 560.0;
const EDGE: f32 = 8.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Remedy {
    ChooseFile,
    SaveElsewhere,
    ShowTab(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alert {
    pub words: String,
    pub remedy: Option<Remedy>,
    pub is_problem: bool,
}

#[derive(Default)]
pub struct Telling {
    pub alert: Option<Alert>,
    pub saved: Option<Instant>,
    pressed: Option<(Pos2, Instant)>,
    hint_at: Option<(String, Option<Pos2>)>,
}

impl Telling {
    pub fn solved(&mut self, by: impl Fn(&Remedy) -> bool) {
        self.alert.take_if(|alert| alert.remedy.as_ref().is_some_and(by));
    }
}

impl Remedy {
    fn label(&self) -> &'static str {
        match self {
            Self::ChooseFile => text("alert.choose_file"),
            Self::SaveElsewhere => text("alert.save_elsewhere"),
            Self::ShowTab(_) => text("notice.see"),
        }
    }
}

pub fn refusal(kind: &ErrorKind) -> String {
    let key = match kind {
        ErrorKind::NotFound { .. } | ErrorKind::UnknownName { .. } => "alert.changed",
        ErrorKind::TooManyColors { .. } | ErrorKind::TooManyPaletteColors { .. } | ErrorKind::ShelfFull { .. } => "alert.many_colors",
        ErrorKind::ColorInUse { .. } | ErrorKind::ShelfInUse { .. } => "alert.color_in_use",
        ErrorKind::LastPlate { .. } => "alert.last_plate",
        _ => "alert.refused",
    };
    text(key).to_owned()
}

fn beside(from: Pos2, size: egui::Vec2, screen: Rect) -> Rect {
    let below = from.y + 18.0;
    let y = if below + size.y + EDGE > screen.max.y { from.y - 14.0 - size.y } else { below };
    let x = (from.x - 24.0).min(screen.max.x - size.x - EDGE).max(screen.min.x + EDGE);
    Rect::from_min_size(pos2(x, y.max(screen.min.y + EDGE)), size)
}

impl App {
    pub fn alert(&mut self, words: String, remedy: Option<Remedy>) {
        self.ui.notice = None;
        self.ui.telling.alert = Some(Alert { words, remedy, is_problem: true });
    }

    pub fn tell(&mut self, words: String, remedy: Option<Remedy>) {
        if self.ui.telling.alert.as_ref().is_none_or(|known| !known.is_problem) {
            self.ui.telling.alert = Some(Alert { words, remedy, is_problem: false });
        }
    }

    pub fn note_press(&mut self, ctx: &egui::Context) {
        if ctx.input(|input| input.pointer.any_pressed()) {
            self.ui.telling.pressed = ctx.input(|input| input.pointer.interact_pos()).map(|at| (at, Instant::now()));
            (self.ui.notice, self.ui.telling.hint_at) = (None, None);
        }
        if self.ui.telling.saved.is_some_and(|since| since.elapsed() > SAVED_FOR) {
            self.ui.telling.saved = None;
        }
        if self.ui.telling.saved.is_some() {
            ctx.request_repaint_after(SAVED_FOR);
        }
    }

    pub fn was_just_saved(&self) -> bool {
        self.ui.telling.saved.is_some()
    }

    pub fn show_messages(&mut self, ctx: &egui::Context, area: Rect) {
        self.show_hint(ctx, area);
        self.show_alert(ctx, area);
    }

    fn show_hint(&mut self, ctx: &egui::Context, area: Rect) {
        let Some(words) = self.ui.notice.clone() else { return };
        let telling = &mut self.ui.telling;
        if telling.hint_at.as_ref().is_none_or(|(known, _)| *known != words) {
            let from = telling.pressed.filter(|(_, since)| since.elapsed() < FROM_A_CLICK).map(|(at, _)| at);
            telling.hint_at = Some((words.clone(), from));
        }
        let from = telling.hint_at.as_ref().and_then(|(_, from)| *from);
        let theme = self.theme;
        let painter = ctx.layer_painter(egui::LayerId::new(Order::Tooltip, egui::Id::unique("hint")));
        let galley = painter.layout(words, medium(13.0), theme.text, HINT_WIDTH);
        let size = galley.size() + vec2(28.0, 20.0);
        let place = match from {
            Some(from) => beside(from, size, ctx.content_rect()),
            None => Rect::from_center_size(pos2(area.center().x, area.min.y + 22.0 + size.y / 2.0), size),
        };
        theme.popup(&painter, place);
        painter.rect_filled(Rect::from_min_size(place.min + vec2(0.0, 7.0), vec2(3.0, size.y - 14.0)), 1.5, theme.accent);
        painter.galley(place.min + vec2(15.0, 10.0), galley, theme.text);
    }

    fn show_alert(&mut self, ctx: &egui::Context, area: Rect) {
        let Some(Alert { words, remedy, is_problem }) = self.ui.telling.alert.clone() else { return };
        let theme = self.theme;
        let label = remedy.as_ref().map(Remedy::label);
        let ink = if is_problem { theme.warning } else { theme.accent };
        let measure = |words: &str, width: f32| ctx.fonts_mut(|fonts| fonts.layout(words.to_owned(), medium(13.5), theme.text, width).size());
        let button = label.map_or(0.0, |label| measure(label, f32::INFINITY).x + 28.0);
        let room = (area.width() - 32.0).min(ALERT_WIDTH) - button - if button > 0.0 { 96.0 } else { 84.0 };
        let galley = ctx.fonts_mut(|fonts| fonts.layout(words, medium(13.5), theme.text, room.max(160.0)));
        let size = vec2(galley.size().x + button + if button > 0.0 { 96.0 } else { 84.0 }, galley.size().y.max(28.0) + 20.0);
        let rect = Rect::from_min_size(pos2(area.center().x - size.x / 2.0, area.min.y + self.space_for_claude() + 14.0), size);
        let (mut is_done, mut is_asked) = (false, false);
        egui::Area::new(egui::Id::unique("alert")).order(Order::Foreground).fixed_pos(rect.min).constrain(false).show(ctx, |ui| {
            ui.allocate_exact_size(size, Sense::click());
            theme.popup(ui.painter(), rect);
            ui.painter().rect(rect, 7.0, egui::Color32::TRANSPARENT, Stroke::new(1.5, ink), StrokeKind::Inside);
            let mark = pos2(rect.min.x + 23.0, rect.center().y);
            ui.painter().circle_filled(mark, 9.0, ink);
            theme.text(ui.painter(), mark, Align2::CENTER_CENTER, if is_problem { "!" } else { "i" }, semibold(13.0), theme.panel, 18.0);
            ui.painter().galley(pos2(rect.min.x + 42.0, rect.center().y - galley.size().y / 2.0), galley, theme.text);
            if let Some(label) = label {
                let place = Rect::from_center_size(pos2(rect.max.x - 40.0 - button / 2.0, rect.center().y), vec2(button, 28.0));
                is_asked = self.button(ui, place, "alert remedy", label, true);
            }
            is_done = self.icon_button(ui, pos2(rect.max.x - 20.0, rect.center().y), 11.0, "close alert", Icon::Close, true).clicked();
        });
        if is_done || is_asked {
            self.ui.telling.alert = None;
        }
        match remedy.filter(|_| is_asked) {
            Some(Remedy::ChooseFile) => self.choose_file(ctx.clone()),
            Some(Remedy::SaveElsewhere) => self.choose_new_name(ctx.clone()),
            Some(Remedy::ShowTab(id)) => {
                if let Some(at) = self.tabs.iter().position(|tab| tab.id == id) {
                    self.show_tab(at);
                }
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_solved_problem_goes_away_and_the_others_stay() {
        let mut telling = Telling { alert: Some(Alert { words: "broken".into(), remedy: Some(Remedy::ChooseFile), is_problem: true }), ..Telling::default() };
        telling.solved(|remedy| *remedy == Remedy::SaveElsewhere);
        assert!(telling.alert.is_some());
        telling.solved(|remedy| *remedy == Remedy::ChooseFile);
        assert!(telling.alert.is_none());
    }

    #[test]
    fn a_refused_change_says_why() {
        let plate = slicer_model::PlateId("p".into());
        let words = |kind| refusal(&kind);
        assert_eq!(words(ErrorKind::LastPlate { plate }), text("alert.last_plate"));
        assert_eq!(words(ErrorKind::ShelfFull { maximum: 4 }), text("alert.many_colors"));
        assert_eq!(words(ErrorKind::ObjectWithoutParts), text("alert.refused"));
    }

    #[test]
    fn a_hint_stays_near_the_click_and_inside_the_screen() {
        let screen = Rect::from_min_max(pos2(0.0, 0.0), pos2(1000.0, 700.0));
        let size = vec2(300.0, 40.0);
        for from in [pos2(500.0, 300.0), pos2(5.0, 5.0), pos2(995.0, 5.0), pos2(995.0, 695.0), pos2(5.0, 695.0)] {
            let place = beside(from, size, screen);
            assert!(screen.contains_rect(place), "{from:?} {place:?}");
            assert!(!place.contains(from) && (place.center().y - from.y).abs() < 60.0, "it covers what was clicked: {from:?} {place:?}");
        }
    }
}
