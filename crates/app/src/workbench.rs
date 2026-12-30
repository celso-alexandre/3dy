use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, CursorIcon, Id, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use slicer_editor::{Command, Origin, Revision};
use slicer_mcp::{PriceFor, PrinterChange, PrinterRefusal, material};
use slicer_model::{Color, ObjectId, PlateId, SlotIndex, UnitId};
use slicer_profiles::{NORMAL_STEP, STEP_COUNT};

use crate::navigation::Mode;
use crate::web::Front;
use crate::app::{App, Hit, Hover, Profiles};
use crate::drawer::Drawer;
use crate::color::{self, FILAMENTS, Rgb};
use crate::preferences::ThemeChoice;
use crate::price;
use slicer_view::scene::{Fit, Roll};
use crate::text::{count, fill, text};
use crate::theme;
use crate::theme::{Icon, inset, medium, regular, semibold};
use crate::report::{self, Report};
use crate::{dialogs, edits, files, notices, settings};

pub enum Popup {
    Color { at: Pos2, piece: usize, regions: Vec<u32>, from: usize },
    Roll { place: usize, text: String, own: bool },
    PieceMenu { at: Pos2, item: usize },
    PlateMenu { at: Pos2, plate: usize },
    FileMenu { at: Pos2 },
    FillOthers { unit: UnitId, others: String },
    PrinterMenu { at: Pos2, id: String },
    WhichPrinter { button: Rect },
    MyPrinters { at: Pos2 },
    TidyOver { plate: PlateId, units: usize, fit: usize },
    PickPlate { tab: String, plate: PlateId, other: std::sync::Arc<slicer_model::Document>, plates: Vec<(PlateId, String)> },
    PickPart { swap: Box<crate::replacing::Swap>, parts: Vec<(slicer_model::PartId, String)> },
    PickModel { swap: Box<crate::replacing::Swap>, models: Vec<(ObjectId, String)> },
    DropChoice { at: Pos2, path: PathBuf, object: ObjectId },
    CloseTab { at: Pos2, tab: String },
    FirstSave { new: PathBuf },
    ChangedOutside { path: PathBuf },
    Options { at: Pos2, entry: Box<settings::Entry>, options: Vec<(String, String)> },
    Unit { object: ObjectId },
    Merge { machine: usize, merge: Option<Box<edits::Merge>> },
    Notices,
    Recover { is_all: bool },
    Theme { at: Pos2 },
    Language { at: Pos2 },
    Price { at: Pos2, kind: String },
    PaintRoll { at: Pos2, place: usize },
    NewColor { at: Pos2, piece: usize, regions: Vec<u32>, from: usize },
    Commands { plates: Vec<PlateId>, then_prints: bool },
    Loose(Box<crate::loose::Loose>),
    Quit,
    Path { save: Option<PathBuf>, typed: String, problem: Option<&'static str> },
}

enum Offered {
    Color { from: usize, to: usize },
    Printer { machine: usize, plates: Vec<PlateId> },
    Size { factor: f64, objects: Vec<ObjectId> },
}

pub struct Offer {
    what: Offered,
    revision: Revision,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Field {
    PlateName(usize),
    Height,
    Units,
    Setting(String),
}

#[derive(Default)]
pub struct State {
    pub popup: Option<Popup>,
    pub popup_rect: Option<Rect>,
    pub nozzle: Option<usize>,
    pub swallow: bool,
    pub first_tab: usize,
    pub tabs_shown_for: (usize, usize),
    pub notice: Option<String>,
    pub telling: crate::telling::Telling,
    offer: Option<Offer>,
    editing: Option<(Field, String, bool)>,
    whole_file: bool,
    pub missing_price: Option<String>,
    pub wants_slice: bool,
    pub answered: Vec<(String, String)>,
    pub loose_asked: Vec<(String, PlateId, Revision)>,
    pub loose_known: Option<crate::loose::Known>,
    pub had_loose: bool,
    pub pieces_before: Option<usize>,
    pub why: Option<String>,
    pub commands_seen: Option<((String, PlateId, Revision), bool)>,
    print_since: Option<Instant>,
    was_print_shown: bool,
    is_print_shown: bool,
    is_report_open: bool,
    wants_price_focus: bool,
    roll_focused: Option<usize>,
    gone: Vec<(Rect, Instant)>,
    pub drawer: Option<Drawer>,
    pub report: Option<Report>,
    pub claude: Option<(String, Revision, Instant)>,
    pub controls: Vec<(String, Rect, CursorIcon)>,
    last_controls: Vec<(String, Rect, CursorIcon)>,
    covers: Vec<Rect>,
    last_covers: Vec<Rect>,
    last_cursor: CursorIcon,
}

impl State {
    pub fn close(&mut self) {
        self.popup = self.popup.take().filter(|popup| matches!(popup, Popup::Recover { .. }));
        self.editing = None;
        self.offer = None;
    }
    pub fn forget_files(&mut self) {
        (self.offer, self.report, self.drawer, self.loose_known, self.commands_seen) = (None, None, None, None, None);
        self.loose_asked = Vec::new();
        self.answered = Vec::new();
    }
    pub fn start_with_one_plate(&mut self, is_same_tab: bool) {
        self.whole_file &= is_same_tab;
    }
    pub fn is_whole_file(&self) -> bool {
        self.whole_file
    }
    pub fn is_editing(&self) -> bool {
        self.editing.is_some()
    }
    pub fn drop_positions(&mut self) {
        let by_position = matches!(self.popup, Some(Popup::NewColor { .. } | Popup::Color { .. } | Popup::PieceMenu { .. } | Popup::PlateMenu { .. } | Popup::Options { .. } | Popup::Merge { .. }));
        if by_position {
            self.popup = None;
        }
        if matches!(self.editing, Some((Field::PlateName(_), _, _))) {
            self.editing = None;
        }
    }
    pub fn controls(&self) -> &[(String, Rect, CursorIcon)] {
        &self.last_controls
    }
    pub fn is_over_control(&self, at: Pos2) -> bool {
        const LINGERS: Duration = Duration::from_millis(450);
        self.gone.iter().any(|(rect, since)| rect.contains(at) && since.elapsed() < LINGERS) || self.last_covers.iter().any(|rect| rect.contains(at)) || self.last_controls.iter().any(|(_, rect, _)| rect.contains(at))
    }
    pub fn cursor(&self) -> CursorIcon {
        self.last_cursor
    }
    pub fn popup_name(&self) -> &'static str {
        match self.popup {
            None => "none",
            Some(Popup::Color { .. }) => "color",
            Some(Popup::Roll { .. }) => "roll",
            Some(Popup::PieceMenu { .. }) => "piece",
            Some(Popup::PlateMenu { .. }) => "plate",
            Some(Popup::FileMenu { .. }) => "file",
            Some(Popup::FillOthers { .. }) => "fill_others",
            Some(Popup::PickModel { .. }) => "pick-model",
            Some(Popup::PrinterMenu { .. }) => "printer",
            Some(Popup::WhichPrinter { .. }) => "which_printer",
            Some(Popup::MyPrinters { .. }) => "my_printers",
            Some(Popup::TidyOver { .. }) => "tidy-over",
            Some(Popup::PickPlate { .. }) => "pick-plate",
            Some(Popup::PickPart { .. }) => "pick-part",
            Some(Popup::DropChoice { .. }) => "drop",
            Some(Popup::CloseTab { .. }) => "close",
            Some(Popup::FirstSave { .. }) => "first-save",
            Some(Popup::ChangedOutside { .. }) => "changed-outside",
            Some(Popup::Options { .. }) => "options",
            Some(Popup::Unit { .. }) => "unit",
            Some(Popup::Notices) => "notices",
            Some(Popup::Merge { .. }) => "merge",
            Some(Popup::Quit) => "quit",
            Some(Popup::Recover { .. }) => "recover",
            Some(Popup::Theme { .. }) => "theme",
            Some(Popup::Language { .. }) => "language",
            Some(Popup::Price { .. }) => "price",
            Some(Popup::PaintRoll { .. }) => "paint-roll",
            Some(Popup::NewColor { .. }) => "new-color",
            Some(Popup::Commands { .. }) => "commands",
            Some(Popup::Loose(_)) => "loose",
            Some(Popup::Path { .. }) => "path",
        }
    }
}

pub const TABS: f32 = 42.0;
pub const LEFT: f32 = 180.0;
const WEB_TAB: f32 = 190.0;
const RIGHT: f32 = 236.0;
const BOTTOM: f32 = 190.0;
const VIEWS: f32 = 190.0;
const TOTALS: f32 = 344.0;
const FILL: f32 = 44.0;
const ROW: f32 = 40.0;

pub fn opaque([red, green, blue]: Rgb) -> Color {
    Color { red, green, blue, alpha: 255 }
}

fn own_price(roll: &Roll) -> PriceFor {
    PriceFor::Roll { material: roll.kind.clone(), color: opaque(roll.color) }
}

fn millimeters(value: f64) -> String {
    let text = format!("{value:.1}");
    slicer_language::decimal(text.trim_end_matches('0').trim_end_matches('.'))
}

fn first_number(text: &str) -> Option<usize> {
    let digits: String = text.chars().skip_while(|letter| !letter.is_ascii_digit()).take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

impl App {
    pub fn control(&mut self, ui: &Ui, rect: Rect, name: impl Into<String>, enabled: bool, cursor: CursorIcon) -> Response {
        let name = name.into();
        let sense = if enabled { Sense::click() } else { Sense::hover() };
        let response = ui.interact(rect, Id::unique(("control", &name)), sense);
        let cursor = if enabled { cursor } else { CursorIcon::Default };
        if response.hovered() {
            ui.ctx().set_cursor_icon(cursor);
        }
        let shown = rect.intersect(ui.clip_rect());
        if shown.is_positive() {
            self.ui.controls.push((name, shown, cursor));
        }
        if response.has_focus() {
            ui.painter().rect_stroke(rect.expand(1.0), 5.0, Stroke::new(2.0, self.theme.accent), StrokeKind::Outside);
        }
        response
    }

    pub fn cover(&mut self, ui: &Ui, rect: Rect, name: &str) {
        ui.interact(rect, Id::unique(("cover", name)), Sense::click());
        self.ui.covers.push(rect);
    }

    pub fn click(&mut self, ui: &Ui, rect: Rect, name: impl Into<String>) -> Response {
        self.control(ui, rect, name, true, CursorIcon::PointingHand)
    }

    pub fn icon_button(&mut self, ui: &Ui, center: Pos2, radius: f32, name: &str, icon: Icon, enabled: bool) -> Response {
        let rect = Rect::from_center_size(center, vec2(radius, radius) * 2.0);
        let response = self.control(ui, rect, name, enabled, CursorIcon::PointingHand);
        let theme = self.theme;
        if enabled && response.hovered() {
            let (fill, ink) = if response.is_pointer_button_down_on() { (theme.strong_line, theme.text) } else { (theme.pressed, theme.text) };
            ui.painter().circle_filled(center, radius, fill);
            theme.icon(ui.painter(), center, icon, ink);
        } else {
            let ink = if enabled { theme.muted } else { theme.strong_line.gamma_multiply(0.7) };
            theme.icon(ui.painter(), center, icon, ink);
        }
        response
    }

    pub fn step_button(&mut self, ui: &Ui, center: Pos2, name: &str, icon: Icon, enabled: bool) -> Response {
        let rect = Rect::from_center_size(center, vec2(32.0, 30.0));
        let response = self.control(ui, rect, name, enabled, CursorIcon::PointingHand);
        let theme = self.theme;
        let fill = if !enabled { theme.panel } else if response.is_pointer_button_down_on() { theme.strong_line } else if response.hovered() { theme.pressed } else { theme.hover };
        ui.painter().rect_filled(rect, 5.0, fill);
        theme.icon(ui.painter(), center, icon, if enabled { theme.text } else { theme.strong_line });
        response
    }

    pub fn button(&mut self, ui: &Ui, rect: Rect, name: &str, label: &str, primary: bool) -> bool {
        let response = self.click(ui, rect, name);
        let theme = self.theme;
        let held = response.is_pointer_button_down_on();
        let (fill, ink, edge) = if primary {
            let fill = if held { theme.accent.gamma_multiply(0.8) } else if response.hovered() { theme.accent.gamma_multiply(0.9) } else { theme.accent };
            (fill, theme.on_accent, Stroke::NONE)
        } else {
            let fill = if held { theme.pressed } else if response.hovered() { theme.hover } else { theme.raised };
            (fill, theme.text, Stroke::new(1.0, theme.strong_line))
        };
        let size = if rect.height() > 43.0 { 17.0 } else if rect.height() > 33.0 { 14.0 } else { 13.0 };
        let round = if rect.height() > 43.0 { 6.0 } else { 4.0 };
        ui.painter().rect(rect, round, theme.raised, Stroke::NONE, StrokeKind::Inside);
        ui.painter().rect(rect, round, fill, edge, StrokeKind::Inside);
        theme.text(ui.painter(), rect.center(), Align2::CENTER_CENTER, label, semibold(size), ink, rect.width() - 12.0);
        response.clicked()
    }

    pub fn link(&mut self, ui: &Ui, at: Pos2, name: &str, label: &str) -> bool {
        let galley = ui.painter().layout_no_wrap(label.into(), medium(12.5), self.theme.accent);
        let rect = Rect::from_min_size(at, galley.size());
        let response = self.click(ui, rect.expand2(vec2(2.0, 3.0)), name);
        ui.painter().galley(at, galley, self.theme.accent);
        let stroke = Stroke::new(if response.hovered() { 1.5 } else { 0.8 }, self.theme.accent);
        ui.painter().line_segment([rect.left_bottom() + vec2(0.0, 0.5), rect.right_bottom() + vec2(0.0, 0.5)], stroke);
        response.clicked()
    }

    pub fn field(&mut self, ui: &mut Ui, rect: Rect, field: Field, start: &str, font: egui::FontId, align: egui::Align) -> Option<String> {
        if !matches!(&self.ui.editing, Some((open, _, _)) if *open == field) {
            let response = self.control(ui, rect, format!("{field:?}"), true, CursorIcon::Text);
            let theme = self.theme;
            if response.hovered() {
                ui.painter().rect(rect, 3.0, theme.raised, Stroke::new(1.0, theme.strong_line), StrokeKind::Inside);
            }
            let (at, anchor) = match align {
                egui::Align::Center => (rect.center(), Align2::CENTER_CENTER),
                _ => (rect.left_center() + vec2(5.0, 0.0), Align2::LEFT_CENTER),
            };
            theme.text(ui.painter(), at, anchor, start, font, theme.text, rect.width() - 8.0);
            if response.clicked() {
                self.ui.editing = Some((field, start.into(), true));
            }
            return None;
        }
        let theme = self.theme;
        ui.painter().rect(rect, 3.0, theme.raised, Stroke::new(1.5, theme.accent), StrokeKind::Inside);
        let (_, text, fresh) = self.ui.editing.as_mut()?;
        let id = Id::unique(("field", format!("{field:?}")));
        let edit = egui::TextEdit::singleline(text).id(id).font(font).align(Align2([align, egui::Align::Center])).frame(egui::Frame::NONE).margin(vec2(5.0, 0.0));
        let response = ui.put(rect, edit);
        if std::mem::take(fresh) {
            response.request_focus();
            let end = egui::text::CCursor::new(text.chars().count());
            let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), end)));
            state.store(ui.ctx(), id);
            return None;
        }
        if response.lost_focus() || !response.has_focus() {
            let (_, text, _) = self.ui.editing.take()?;
            return (!ui.input(|i| i.key_pressed(egui::Key::Escape)) && text != start).then_some(text);
        }
        None
    }

    pub fn workbench(&mut self, ui: &mut Ui) {
        self.ui.controls.clear();
        self.ui.swallow = false;
        if self.is_preparing() {
            ui.disable();
            ui.ctx().set_cursor_icon(CursorIcon::Progress);
        }
        let ctx = ui.ctx().clone();
        let had_popup = self.ui.popup.is_some();
        if let Some(rect) = self.ui.popup_rect
            && self.ui.popup.is_some()
        {
            let outside = ui.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !rect.contains(p)));
            if outside || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                let popup = self.ui.popup.take();
                match popup {
                    Some(Popup::Roll { place, text, own }) if outside => self.commit_price(place, &text, own),
                    Some(Popup::Recover { is_all: false }) => self.put_off_unsaved(),
                    Some(Popup::CloseTab { .. } | Popup::FirstSave { .. } | Popup::ChangedOutside { .. } | Popup::Quit) => self.cancel_closing(),
                    _ => {}
                }
                self.preview = None;
                self.hover = None;
                self.ui.swallow = outside;
            }
        }
        self.note_press(&ctx);
        if !matches!(self.ui.popup, Some(Popup::Roll { .. })) {
            self.ui.roll_focused = None;
        }
        if let Some(offer) = &self.ui.offer
            && (self.tabs.is_empty() || self.editor().revision() != offer.revision)
        {
            self.ui.offer = None;
        }
        self.hover_roll = self.tabs.get(self.active).and_then(|tab| self.showing.marked_color(&tab.view().id)).map(|slot| usize::from(slot.0));

        let full = ui.max_rect();
        ui.painter().rect_filled(full, 0.0, self.theme.panel);
        self.tab_strip(ui, Rect::from_min_size(full.min, vec2(full.width(), TABS)));
        let body = Rect::from_min_max(pos2(full.min.x, full.min.y + TABS), full.max);
        let mut free = body;
        if self.front == Front::Web {
            self.web_screen(ui, body);
            self.popups_over_pages(&ctx, full, body);
        } else if self.front == Front::New && !self.tabs.is_empty() {
            self.start_screen(ui, body);
            self.popups_over_pages(&ctx, full, body);
        } else if self.tabs.is_empty() {
            self.welcome(ui, body);
        } else if self.direct.shelf.is_some() {
            self.stored_screen(ui, body);
        } else if self.painting.is_some() {
            self.painting_screen(ui, body, had_popup);
            self.popups(&ctx, full, Rect::from_min_max(pos2(body.min.x, body.max.y - BOTTOM), body.max));
        } else if self.shaping.is_some() {
            self.shaping_screen(ui, body, had_popup);
            self.popups(&ctx, full, body);
        } else {
            let line = Stroke::new(1.0, self.theme.line);
            if self.tabs[self.active].view().machine.is_none() {
                self.work.is_checking = false;
                self.ui.drawer = self.ui.drawer.take().filter(|_| !self.ui.wants_slice);
            } else {
                self.ui.wants_slice = false;
            }
            let shelf = Rect::from_min_max(pos2(body.min.x, body.max.y - BOTTOM), body.max);
            let middle = Rect::from_min_max(body.min, pos2(body.max.x, shelf.min.y));
            let canvas = Rect::from_min_max(pos2(middle.min.x + LEFT, middle.min.y), pos2(middle.max.x - if self.work.is_checking || self.ui.drawer.is_some() || self.direct.panel.is_some() { crate::drawer::WIDTH } else { RIGHT }, middle.max.y));
            free = canvas;
            self.shelf(ui, shelf);
            self.canvas(ui, canvas);
            self.over_canvas(ui, canvas);
            self.plates(ui, Rect::from_min_max(middle.min, canvas.left_bottom()));
            let right = Rect::from_min_max(canvas.right_top(), middle.max);
            if self.work.is_checking || self.ui.drawer.is_some() {
                self.direct.panel = None;
            }
            if self.direct.panel.is_some() {
                self.direct_panel(ui, right);
            } else if self.work.is_checking {
                self.check_panel(ui, right);
            } else if self.ui.drawer.is_some() {
                self.settings_drawer(ui, right);
            } else {
                self.printers(ui, right);
            }
            for (a, b) in [(canvas.left_top(), canvas.left_bottom()), (canvas.right_top(), canvas.right_bottom()), (shelf.left_top(), shelf.right_top())] {
                ui.painter().line_segment([a, b], line);
            }
            self.popups(&ctx, full, shelf);
        }
        self.arriving_cards(&ctx, free);
        self.claude_presence(&ctx, body);
        if self.tabs.is_empty() && self.front != Front::Web && matches!(self.ui.popup, Some(Popup::Path { .. } | Popup::Recover { .. } | Popup::Theme { .. } | Popup::Language { .. } | Popup::MyPrinters { .. })) {
            self.popups(&ctx, full, body);
        }
        self.show_messages(&ctx, free);
        self.ui.last_cursor = ctx.output(|o| o.cursor_icon);
        let left: Vec<(Rect, Instant)> = self.ui.last_controls.iter().filter(|(name, _, _)| !self.ui.controls.iter().any(|(other, _, _)| other == name)).map(|(_, rect, _)| (*rect, Instant::now())).collect();
        self.ui.gone.retain(|(_, since)| since.elapsed() < Duration::from_secs(1));
        self.ui.gone.extend(left);
        self.ui.last_controls = std::mem::take(&mut self.ui.controls);
        self.ui.last_covers = std::mem::take(&mut self.ui.covers);
        self.ui.was_print_shown = std::mem::take(&mut self.ui.is_print_shown);
    }

    fn popups_over_pages(&mut self, ctx: &egui::Context, full: Rect, body: Rect) {
        if matches!(self.ui.popup, Some(Popup::Path { .. } | Popup::Recover { .. } | Popup::Theme { .. } | Popup::Language { .. } | Popup::MyPrinters { .. } | Popup::Quit | Popup::CloseTab { .. })) {
            self.popups(ctx, full, body);
        }
    }

    fn welcome(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme;
        if self.opening > 0 {
            theme.text(ui.painter(), rect.center(), Align2::CENTER_CENTER, text("app.loading"), medium(16.0), theme.muted, 400.0);
            return;
        }
        self.start_screen(ui, rect);
    }

    fn page_tabs(&mut self, ui: &mut Ui, rect: Rect, mut x: f32) -> f32 {
        let theme = self.theme;
        let active = self.web.as_ref().map_or(0, crate::web::Web::active);
        let web = self.web.as_ref().map(crate::web::Web::tabs).unwrap_or_default();
        let web = web.into_iter().map(|(id, title)| (Front::Web, format!("web tab {id}"), title, id));
        let new = (self.front == Front::New && (self.web.is_some() || !self.tabs.is_empty())).then(|| (Front::New, "new tab".to_owned(), text("web.new_tab").to_owned(), 0));
        for (front, name, title, id) in web.chain(new).collect::<Vec<_>>() {
            let tab = Rect::from_min_size(pos2(x, rect.min.y + 5.0), vec2(WEB_TAB - 2.0, TABS - 5.0));
            x = tab.max.x + 2.0;
            let response = self.click(ui, tab, name.clone());
            let is_front = self.front == front && (front != Front::Web || id == active);
            if is_front || response.hovered() {
                ui.painter().rect_filled(tab, egui::CornerRadius { nw: 5, ne: 5, sw: 0, se: 0 }, if is_front { theme.panel } else { theme.hover });
            }
            let start = pos2(tab.min.x + 16.0, tab.center().y);
            if front == Front::Web {
                let stroke = Stroke::new(1.3, if is_front { theme.accent } else { theme.muted });
                ui.painter().circle_stroke(start + vec2(3.0, 0.0), 6.5, stroke);
                ui.painter().line_segment([start + vec2(-3.5, 0.0), start + vec2(9.5, 0.0)], stroke);
                ui.painter().add(egui::Shape::ellipse_stroke(start + vec2(3.0, 0.0), vec2(3.0, 6.5), stroke));
            }
            let words = start + vec2(if front == Front::Web { 16.0 } else { 0.0 }, 0.0);
            theme.text(ui.painter(), words, Align2::LEFT_CENTER, &title, if is_front { semibold(14.0) } else { medium(14.0) }, if is_front { theme.text } else { theme.muted }, tab.max.x - 32.0 - words.x);
            let close = self.icon_button(ui, pos2(tab.max.x - 17.0, tab.center().y), 10.0, &format!("close {name}"), Icon::Close, true);
            if close.clicked() || response.middle_clicked() {
                match front {
                    Front::Web => self.close_web(id),
                    _ => self.front = if self.tabs.is_empty() { Front::Web } else { Front::File },
                }
            } else if response.clicked() && front == Front::Web {
                self.show_web(id);
            } else if response.clicked() {
                self.front = front;
                self.ui.close();
            }
        }
        x
    }

    fn tab_strip(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme;
        ui.painter().rect_filled(rect, 0.0, theme.chrome);
        let tools = 288.0;
        const LEAST: f32 = 168.0;
        const SIDES: f32 = 30.0;
        let webs = self.web.as_ref().map_or(0, |web| web.tabs().len());
        let total = rect.width() - tools - 56.0 - webs as f32 * WEB_TAB - if self.front == Front::New { WEB_TAB } else { 0.0 };
        let fitting = ((total - 2.0 * SIDES) / LEAST).floor().max(1.0) as usize;
        let is_crowded = self.tabs.len() as f32 * LEAST > total;
        let visible = if is_crowded { fitting.min(self.tabs.len()) } else { self.tabs.len() };
        let last_start = self.tabs.len() - visible;
        if self.ui.tabs_shown_for != (self.active, self.tabs.len()) {
            self.ui.tabs_shown_for = (self.active, self.tabs.len());
            self.ui.first_tab = self.ui.first_tab.min(self.active).max((self.active + 1).saturating_sub(visible));
        }
        self.ui.first_tab = self.ui.first_tab.min(last_start);
        let first = self.ui.first_tab;
        let room = (total - if is_crowded { 2.0 * SIDES } else { 0.0 }) / visible.max(1) as f32;
        let mut x = rect.min.x + 8.0;
        if is_crowded {
            if self.icon_button(ui, pos2(x + 13.0, rect.center().y + 1.0), 12.0, "tabs before", Icon::Back, first > 0).clicked() {
                self.ui.first_tab = first.saturating_sub(visible.max(2) - 1);
            }
            x += SIDES;
        }
        let (mut closing, mut shown) = (None, None);
        for index in first..first + visible {
            let name = files::file_name(self.file_at(index));
            let changed = self.file_at(index).is_unsaved();
            let selected = index == self.active && self.front == Front::File;
            let font = if selected { semibold(14.0) } else { medium(14.0) };
            let natural = ui.painter().layout_no_wrap(name.clone(), font.clone(), theme.text).size().x + 52.0 + if changed { 18.0 } else { 6.0 };
            let tab = Rect::from_min_size(pos2(x, rect.min.y + 5.0), vec2(natural.min(room).clamp(60.0, 290.0), TABS - 5.0));
            x = tab.max.x + 2.0;
            let response = self.click(ui, tab, format!("tab {}", index + 1));
            let corner = egui::CornerRadius { nw: 5, ne: 5, sw: 0, se: 0 };
            if selected {
                ui.painter().rect_filled(tab, corner, theme.panel);
            } else if response.hovered() {
                ui.painter().rect_filled(tab, corner, theme.hover.gamma_multiply(if theme.dark { 0.8 } else { 0.6 }));
            }
            if self.presence.marks_tab(&self.tabs[index].id) {
                ui.painter().rect_stroke(tab, corner, Stroke::new(2.0, theme.claude), StrokeKind::Inside);
            }
            let mut start = tab.min.x + 14.0;
            if self.tab_ring(ui, pos2(start + 4.0, tab.center().y), index) {
                start += 18.0;
            } else if changed {
                ui.painter().circle_filled(pos2(start + 2.0, tab.center().y), 3.0, theme.accent);
                start += 12.0;
            }
            let ink = if selected { theme.text } else { theme.muted };
            theme.text(ui.painter(), pos2(start, tab.center().y), Align2::LEFT_CENTER, &name, font, ink, tab.max.x - 32.0 - start);
            let close = self.icon_button(ui, pos2(tab.max.x - 17.0, tab.center().y), 10.0, &format!("close tab {}", index + 1), Icon::Close, true);
            if close.clicked() || response.middle_clicked() {
                closing = Some(index);
            } else if response.clicked() && !selected {
                shown = Some(index);
            }
            response.on_hover_text(name);
        }
        if is_crowded {
            if self.icon_button(ui, pos2(x + 13.0, rect.center().y + 1.0), 12.0, "tabs after", Icon::Forward, first < last_start).clicked() {
                self.ui.first_tab = (first + visible.max(2) - 1).min(last_start);
            }
            x += SIDES - 6.0;
        }
        x = self.page_tabs(ui, rect, x);
        let plus = self.icon_button(ui, pos2(x + 18.0, rect.center().y + 1.0), 13.0, "open", Icon::Plus, true);
        if plus.on_hover_text(text("web.new_tab")).clicked() {
            self.front = Front::New;
            self.ui.close();
        }
        if self.opening > 0 && !self.tabs.is_empty() {
            theme.text(ui.painter(), pos2(x + 40.0, rect.center().y), Align2::LEFT_CENTER, text("app.loading"), regular(12.5), theme.muted, 100.0);
        }
        let step = |summary: Option<slicer_editor::StepSummary>| {
            summary.map(|step| if step.origin == Origin::Claude { fill("app.by_claude", &[("step", &step.label)]) } else { step.label })
        };
        let editor = (!self.tabs.is_empty()).then(|| self.editor());
        let last = step(editor.and_then(|editor| editor.undo_steps().next()));
        let next = step(editor.and_then(|editor| editor.redo_steps().next()));
        let at = |i: f32| pos2(rect.max.x - 22.0 - i * 32.0, rect.center().y + 1.0);
        let dark = self.icon_button(ui, at(0.0), 13.0, "theme", Icon::Theme, true);
        if dark.on_hover_text(text("app.theme")).clicked() {
            self.show_popup(Popup::Theme { at: at(0.0) + vec2(-196.0, 12.0) });
        }
        let tongue = self.icon_button(ui, at(1.0), 13.0, "language", Icon::Language, true);
        if tongue.on_hover_text(text("app.language")).clicked() {
            theme::install_fonts(ui.ctx(), true);
            self.show_popup(Popup::Language { at: at(1.0) + vec2(-196.0, 12.0) });
        }
        let redo = self.icon_button(ui, at(2.0), 13.0, "redo", Icon::Redo, next.is_some());
        if redo.clicked() {
            self.undo(false);
        }
        let undo = self.icon_button(ui, at(3.0), 13.0, "undo", Icon::Undo, last.is_some());
        if undo.clicked() {
            self.undo(true);
        }
        if let Some(next) = next {
            redo.on_hover_text(fill("app.redo", &[("step", &next)]));
        }
        if let Some(last) = last {
            undo.on_hover_text(fill("app.undo", &[("step", &last)]));
        }
        self.save_controls(ui, pos2(at(3.0).x - 26.0, at(3.0).y));
        if let Some(index) = shown {
            self.show_tab(index);
        }
        if let Some(index) = closing {
            self.ask_to_close(index);
        }
    }

    fn save_controls(&mut self, ui: &mut Ui, right: Pos2) {
        if self.tabs.is_empty() {
            return;
        }
        let theme = self.theme;
        let (saving, changed) = (self.is_saving(self.active), self.file().is_unsaved());
        let more = self.icon_button(ui, right - vec2(8.0, 0.0), 12.0, "file menu", Icon::More, !saving);
        if more.clicked() {
            self.file_menu_opened();
            self.ui.popup = Some(Popup::FileMenu { at: more.rect.right_bottom() - vec2(170.0, 0.0) });
            self.ui.popup_rect = None;
        }
        let rect = Rect::from_center_size(right - vec2(66.0, 0.0), vec2(84.0, 26.0));
        let enabled = changed && !saving;
        let response = self.control(ui, rect, "save", enabled, CursorIcon::PointingHand);
        if enabled {
            let fill = if response.is_pointer_button_down_on() { theme.pressed } else if response.hovered() { theme.raised } else { theme.panel };
            ui.painter().rect(rect, 4.0, fill, Stroke::new(1.0, theme.strong_line), StrokeKind::Inside);
        }
        let is_saved = !enabled && !saving && self.was_just_saved();
        let label = if saving { text("file.saving") } else if is_saved { text("file.saved") } else { text("file.save") };
        let ink = if is_saved { theme.accent } else if enabled { theme.text } else { theme.muted.gamma_multiply(0.7) };
        if is_saved {
            theme.icon(ui.painter(), rect.left_center() + vec2(8.0, 0.0), Icon::Check, theme.accent);
        }
        theme.text(ui.painter(), rect.center(), Align2::CENTER_CENTER, label, medium(13.0), ink, 80.0);
        if response.clicked() {
            self.save(ui.ctx());
        }
        if enabled {
            response.on_hover_text(text("file.save_tip"));
        }
    }

    pub fn save(&mut self, ctx: &egui::Context) {
        if self.tabs.is_empty() || self.is_saving(self.active) || !self.file().is_unsaved() {
            return;
        }
        let Some(path) = self.file().path.clone() else { return self.choose_new_name(ctx.clone()) };
        let is_model = slicer_import::Kind::of(&path).is_some();
        if self.file().is_own_file() || is_model {
            let path = if is_model { slicer_mcp::free_name(&path) } else { path };
            self.save_tab(self.active, Some(path), false);
            return ctx.request_repaint();
        }
        self.show_popup(Popup::FirstSave { new: slicer_mcp::free_name(&path) });
    }

    pub fn show_popup(&mut self, popup: Popup) {
        self.ui.close();
        if matches!(popup, Popup::Price { .. }) {
            (self.ui.missing_price, self.ui.wants_price_focus) = (None, true);
        }
        self.ui.popup = Some(popup);
        self.ui.popup_rect = None;
    }

    pub fn ask_to_replace(&mut self, path: PathBuf) {
        self.show_popup(Popup::ChangedOutside { path });
    }

    pub fn ask_to_close(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        self.finish_painting();
        if self.is_saving(index) {
            self.ui.notice = Some(text("file.close_saving").to_owned());
        } else if self.file_at(index).is_unsaved() {
            if index != self.active {
                self.show_tab(index);
            }
            let name = format!("tab {}", index + 1);
            let place = self.ui.last_controls.iter().find(|(known, _, _)| *known == name).map(|(_, rect, _)| rect.left_bottom());
            let at = place.unwrap_or(pos2(8.0, TABS)) + vec2(0.0, 6.0);
            self.ui.popup = Some(Popup::CloseTab { at, tab: self.tabs[index].id.clone() });
            self.ui.popup_rect = None;
        } else {
            self.close_tab(index);
        }
    }

    fn cancel_closing(&mut self) {
        self.quitting = false;
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.close_after_save = false;
        }
    }

    fn plates(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme;
        ui.painter().rect_filled(rect, 0.0, theme.panel);
        let count = self.tabs[self.active].plates.len();
        let mut chosen = None;
        let mut renamed = None;
        let (mut add, mut split) = (false, false);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inset(rect, 10.0, 0.0)));
        child.set_clip_rect(rect);
        egui::ScrollArea::vertical().auto_shrink(false).show(&mut child, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.add_space(10.0);
            let width = ui.available_width();
            for index in 0..count {
                let (_, card) = ui.allocate_space(vec2(width, 134.0));
                if !ui.is_rect_visible(card) {
                    continue;
                }
                let selected = index == self.tabs[self.active].plate;
                let response = self.click(ui, card, format!("plate {}", index + 1));
                let surface = if selected { theme.raised } else if response.hovered() { theme.hover } else { theme.panel };
                let edge = if selected { Stroke::new(2.0, theme.accent) } else { Stroke::new(1.0, theme.line) };
                ui.painter().rect(card, 7.0, surface, edge, StrokeKind::Inside);
                let picture = Rect::from_min_size(card.min + vec2(5.0, 5.0), vec2(width - 10.0, 94.0));
                let own = &self.tabs[self.active];
                if self.presence.marks_plate(&own.id, &own.plates[index].id) {
                    ui.painter().rect_stroke(card, 7.0, Stroke::new(3.0, theme.claude), StrokeKind::Inside);
                }
                let scale = ui.ctx().pixels_per_point();
                let texture = self.thumbnail(index, [(picture.width() * scale) as u32, (picture.height() * scale) as u32]);
                let uv = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
                ui.painter().add(egui::epaint::RectShape::filled(picture, 4.0, Color32::WHITE).with_texture(texture, uv));
                self.plate_badge(ui, picture, index);
                let waits = { let tab = &self.tabs[self.active]; self.showing.waits_on(&tab.id, &tab.plates[index].id) };
                if waits {
                    ui.painter().circle(picture.min + vec2(11.0, 11.0), 5.0, theme.claude, Stroke::new(2.0, theme.raised));
                }
                let label = self.tabs[self.active].label(index);
                let name = Rect::from_min_max(pos2(card.min.x + 5.0, picture.max.y + 3.0), pos2(card.max.x - if selected { 28.0 } else { 5.0 }, card.max.y - 4.0));
                if selected {
                    if let Some(text) = self.field(ui, name, Field::PlateName(index), &label, semibold(14.0), egui::Align::Min) {
                        renamed = Some((index, text));
                    }
                } else {
                    theme.text(ui.painter(), name.left_center() + vec2(5.0, 0.0), Align2::LEFT_CENTER, &label, medium(14.0), theme.text, name.width() - 8.0);
                }
                if selected {
                    let more = self.icon_button(ui, pos2(card.max.x - 17.0, name.center().y), 11.0, "plate menu", Icon::More, true);
                    if more.clicked() {
                        self.ui.popup = Some(Popup::PlateMenu { at: more.rect.right_bottom() + vec2(6.0, -20.0), plate: index });
                        self.ui.popup_rect = None;
                    }
                }
                if response.clicked() {
                    chosen = Some(index);
                }
                if selected && self.can_split(index) {
                    let (_, row) = ui.allocate_space(vec2(width, 34.0));
                    split |= self.button(ui, row, "split plate", text("plate.split"), false);
                }
            }
            let (_, new) = ui.allocate_space(vec2(width, 38.0));
            let response = self.click(ui, new, "new plate");
            ui.painter().rect(new, 7.0, if response.hovered() { theme.hover } else { theme.panel }, Stroke::new(1.0, theme.strong_line), StrokeKind::Inside);
            theme.icon(ui.painter(), pos2(new.min.x + 18.0, new.center().y), Icon::Plus, theme.muted);
            theme.text(ui.painter(), pos2(new.min.x + 34.0, new.center().y), Align2::LEFT_CENTER, text("plate.new"), medium(14.0), theme.text, width);
            add = response.clicked();
            ui.add_space(4.0);
        });
        if let Some((plate, label)) = renamed.filter(|(_, label)| !label.trim().is_empty()) {
            let target = self.tabs[self.active].plates[plate].id.clone().into();
            self.run(text("step.rename_plate"), vec![Command::RenamePlate { plate: target, label: label.trim().to_owned() }], None);
        }
        if split {
            return self.split_plate(self.tabs[self.active].plate);
        }
        if let Some(index) = chosen.filter(|i| *i != self.tabs[self.active].plate) {
            self.show_plate(index);
        }
        if add {
            let plate = &self.document().plates[self.tabs[self.active].plate];
            let command = Command::AddPlate {
                name: None,
                at: None,
                label: fill("plate.numbered", &[("number", &(count + 1).to_string())]),
                machine: plate.machine.clone(),
                settings: Box::new(plate.settings.clone()),
            };
            if self.run(text("step.new_plate"), vec![command], None) {
                self.show_plate(count);
            }
        }
    }

    fn can_split(&self, plate: usize) -> bool {
        let id = &self.tabs[self.active].plates[plate].id;
        self.document().plates.iter().find(|own| own.id == *id).is_some_and(|own| slicer_mcp::different_pieces(own).len() > 1)
    }

    fn split_plate(&mut self, plate: usize) {
        let tab = &self.tabs[self.active];
        let (id, plate) = (tab.id.clone(), tab.plates[plate].id.clone());
        let commands = self.desk.workspace_mut().split_plate(&id, &plate);
        let is_purge_left = commands.as_ref().is_ok_and(|commands| slicer_mcp::own_purge_left(self.document(), &self.machines, &plate, commands) > 0);
        self.change_plates(text("step.split_plate"), commands);
        if is_purge_left {
            self.ui.notice = Some(text("plate.purge_left").to_owned());
        }
    }

    fn gather_plates(&mut self, plate: usize) {
        let tab = &self.tabs[self.active];
        let all = || tab.plates.iter().map(|view| view.id.clone()).collect();
        let plates: Vec<PlateId> = if self.ui.whole_file { all() } else { slicer_mcp::separated_from(self.document(), &tab.plates[plate].id) };
        let commands = self.desk.workspace().gather_plates(&tab.id, &plates);
        let target = tab.plates.iter().find(|view| plates.contains(&view.id)).map(|view| view.id.clone());
        let before = tab.plates.len();
        self.change_plates(text("step.gather_plates"), commands);
        let tab = &self.tabs[self.active];
        if tab.plates.len() < before
            && let Some(at) = tab.plates.iter().position(|view| Some(&view.id) == target.as_ref())
        {
            self.show_plate(at);
        }
    }

    fn change_plates(&mut self, step: &str, commands: Result<Vec<Command>, slicer_mcp::PlateRefusal>) {
        match commands {
            Ok(commands) => {
                if self.run(step, commands, None) {
                    self.tabs[self.active].framed = false;
                }
            }
            Err(refusal) => self.ui.notice = Some(refusal.words()),
        }
    }

    fn show_plate(&mut self, plate: usize) {
        self.tabs[self.active].select_plate(plate);
        self.ui.report = None;
        self.ui.close();
        self.hover = None;
        self.preview = None;
    }

    fn printers(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme;
        ui.painter().rect_filled(rect, 0.0, theme.panel);
        let mut y = rect.min.y + 10.0;
        if self.tabs[self.active].view().machine.is_none() {
            let model = &self.tabs[self.active].view().model;
            let words = if model.is_empty() { text("machine.foreign").to_owned() } else { fill("machine.foreign_model", &[("model", model)]) };
            let width = rect.width() - 24.0;
            if self.ui.wants_slice {
                let asked = theme.paragraph(ui.painter(), pos2(rect.min.x + 12.0, y + 2.0), text("machine.where"), semibold(17.0), theme.text, width);
                y = asked.max.y + 4.0;
            }
            let first = theme.paragraph(ui.painter(), pos2(rect.min.x + 12.0, y + 2.0), &words, regular(13.0), theme.muted, width);
            y = first.max.y + 12.0;
            y = self.offer_printer(ui, rect.min.x + 10.0, y, rect.width() - 20.0);
        }
        for index in 0..self.machines.len() {
            let view = self.tabs[self.active].view();
            let (selected, foreign, fit) = (view.machine == Some(index), view.machine.is_none(), view.fit(&self.machines[index]));
            let fits = fit == Fit::Yes;
            let needed = self.needed_program(&self.machines[index]);
            let can_merge = matches!(fit, Fit::MissingPlaces(_)) && needed.is_none();
            let is_next_step = foreign && fits;
            let height = if is_next_step { 124.0 } else if can_merge || needed.is_some() { 104.0 } else { 84.0 };
            let card = Rect::from_min_size(pos2(rect.min.x + 10.0, y), vec2(rect.width() - 20.0, height));
            y = card.max.y + 8.0;
            let response = self.control(ui, card, format!("printer {}", index + 1), fits && !selected, CursorIcon::PointingHand);
            let surface = if selected || is_next_step { theme.raised } else if fits && response.hovered() { theme.hover } else { theme.panel };
            let edge = match (selected, fits) {
                (true, true) => Stroke::new(2.0, theme.accent),
                (true, false) => Stroke::new(2.0, theme.warning),
                _ => Stroke::new(1.0, theme.line),
            };
            ui.painter().rect(card, 7.0, surface, edge, StrokeKind::Inside);
            let ink = if fits || selected { theme.text } else { theme.muted };
            let nozzle = crate::mine::unusual_nozzle(&self.machines[index]);
            let picture = if nozzle.is_some() { Rect::from_min_size(card.min + vec2(15.0, 9.0), vec2(48.0, 48.0)) } else { Rect::from_min_size(card.min + vec2(9.0, 12.0), vec2(60.0, 60.0)) };
            if let Some(nozzle) = &nozzle {
                theme.text(ui.painter(), pos2(picture.center().x, picture.max.y + 11.0), Align2::CENTER_CENTER, nozzle, semibold(12.5), ink, 68.0);
            }
            theme.printer(ui.painter(), picture, crate::mine::picture_of(&self.machines[index]), if fits { theme.muted } else { theme.strong_line });
            let left = card.min.x + 78.0;
            let width = card.max.x - left - 8.0;
            theme.text(ui.painter(), pos2(left, card.min.y + 14.0), Align2::LEFT_TOP, crate::mine::name_without_nozzle(&self.machines[index]), semibold(14.5), ink, width);
            let problem = if selected { theme.warning } else { theme.muted };
            let (words, tone) = match fit {
                Fit::Yes if selected => (format!("{}\n{}", text("machine.chosen"), count("machine.places", self.machines[index].places.len())), theme.accent),
                Fit::Yes if foreign => (text("machine.usable").to_owned(), theme.muted),
                Fit::Yes => (format!("{}\n{}", text("machine.fits"), count("machine.places", self.machines[index].places.len())), theme.muted),
                Fit::MissingPlaces(_) if self.machines[index].places.len() == 1 => (text("machine.one_color").to_owned(), problem),
                Fit::MissingPlaces(missing) => (count("machine.missing", missing), problem),
                Fit::TooBig(over) => (fill("machine.too_big", &[("size", &millimeters(over.ceil()))]), problem),
            };
            let (words, tone) = match needed {
                Some((_, app)) => (fill("machine.needs_app", &[("app", app)]), theme.muted),
                None => (words, tone),
            };
            let direct = self.printer_line(index);
            let words = match self.known_on(index).filter(|_| !selected && fits) {
                Some(known) => format!("{}\n{known}", words.lines().next().unwrap_or_default()),
                None => words,
            };
            let words = if direct.is_some() { words.lines().next().unwrap_or_default().to_owned() } else { words };
            theme.paragraph(ui.painter(), pos2(left, card.min.y + 35.0), &words, regular(13.5), tone, width);
            if let Some((words, share)) = direct {
                self.printer_state(ui, card, left, index, &words, share);
            }
            if is_next_step {
                let button = Rect::from_min_max(pos2(card.min.x + 10.0, card.max.y - 42.0), card.max - vec2(10.0, 10.0));
                let held = response.is_pointer_button_down_on();
                let fill = if held { theme.accent.gamma_multiply(0.8) } else if response.hovered() { theme.accent.gamma_multiply(0.9) } else { theme.accent };
                ui.painter().rect(button, 4.0, theme.raised, Stroke::NONE, StrokeKind::Inside);
                ui.painter().rect_filled(button, 4.0, fill);
                theme.text(ui.painter(), button.center(), Align2::CENTER_CENTER, text("machine.use"), semibold(13.0), theme.on_accent, button.width());
            }
            if let Some((program, _)) = needed.filter(|_| !is_next_step)
                && self.link(ui, pos2(left, card.max.y - 27.0), &format!("install for printer {}", index + 1), &fill("machine.install", &[("app", text(if program.contains("bambu") { "machine.bambu_short" } else { "machine.anycubic_short" }))]))
            {
                self.install_program(program);
            }
            if can_merge && self.link(ui, pos2(left, card.max.y - 27.0), &format!("merge for printer {}", index + 1), text("machine.merge_link")) {
                self.offer_merge(index);
            }
            if response.clicked() {
                self.choose_printer(index);
            }
        }
        if self.link(ui, pos2(rect.min.x + 14.0, y + 2.0), "my printers", text("machine.mine")) {
            self.show_my_printers(pos2(rect.min.x - 410.0, rect.min.y + 10.0));
        }
        y += 30.0;
        if !self.direct.own.is_empty() && self.button(ui, Rect::from_min_size(pos2(rect.min.x + 10.0, y), vec2(rect.width() - 20.0, 34.0)), "add a printer", text("direct.add"), false) {
            self.show_adding(None);
        }
    }

    fn which_printer(&mut self, ctx: &egui::Context, screen: Rect, button: Rect) -> bool {
        const ROW: f32 = 54.0;
        let size = vec2(button.width().max(280.0), 44.0 + ROW * self.machines.len() as f32 + 6.0);
        let mut chosen = None;
        self.popup_frame(ctx, screen, pos2(button.max.x - size.x, button.min.y - size.y - 8.0), size, |app, ui, rect| {
            let theme = app.theme;
            theme.text(ui.painter(), rect.min + vec2(14.0, 13.0), Align2::LEFT_TOP, text("machine.where"), semibold(16.0), theme.text, size.x - 28.0);
            for index in 0..app.machines.len() {
                let row = Rect::from_min_size(rect.min + vec2(6.0, 44.0 + ROW * index as f32), vec2(size.x - 12.0, ROW - 4.0));
                let fit = app.tabs[app.active].view().fit(&app.machines[index]);
                let (words, is_usable) = match fit {
                    Fit::Yes => (text("machine.use_and_slice").to_owned(), true),
                    Fit::MissingPlaces(missing) => (count("machine.missing", missing), true),
                    Fit::TooBig(over) => (fill("machine.too_big", &[("size", &millimeters(over.ceil()))]), false),
                };
                let response = app.control(ui, row, format!("slice on printer {}", index + 1), is_usable, CursorIcon::PointingHand);
                let is_hovered = is_usable && response.hovered();
                ui.painter().rect(row, 6.0, if is_hovered { theme.hover } else { theme.raised }, Stroke::new(1.0, theme.line), StrokeKind::Inside);
                let ink = if is_usable { theme.text } else { theme.muted };
                theme.text(ui.painter(), row.min + vec2(12.0, 8.0), Align2::LEFT_TOP, &app.machines[index].name, semibold(15.0), ink, row.width() - 24.0);
                let tone = if fit == Fit::Yes { theme.accent } else { theme.muted };
                theme.text(ui.painter(), row.min + vec2(12.0, 29.0), Align2::LEFT_TOP, &words, regular(13.0), tone, row.width() - 24.0);
                if is_usable && response.clicked() {
                    chosen = Some(index);
                }
            }
        });
        if let Some(index) = chosen {
            self.choose_printer(index);
        }
        chosen.is_none()
    }

    fn printer_state(&mut self, ui: &mut Ui, card: Rect, left: f32, index: usize, words: &str, share: Option<f32>) {
        let theme = self.theme;
        let y = card.min.y + 62.0;
        let line = Rect::from_min_max(pos2(left - 3.0, y - 9.0), pos2(card.max.x - 30.0, y + 16.0));
        let response = self.click(ui, line, format!("printer state {}", index + 1));
        if response.hovered() {
            ui.painter().rect_filled(line, 3.0, theme.hover);
        }
        theme.text(ui.painter(), pos2(left, y), Align2::LEFT_CENTER, words, medium(12.5), if share.is_some() { theme.text } else { theme.muted }, line.width());
        if let Some(share) = share {
            let track = Rect::from_min_size(pos2(left, y + 9.0), vec2(line.width() - 6.0, 4.0));
            ui.painter().rect_filled(track, 2.0, theme.line);
            ui.painter().rect_filled(Rect::from_min_size(track.min, vec2(track.width() * share.clamp(0.0, 1.0), 4.0)), 2.0, theme.accent);
        }
        if response.clicked() {
            self.show_print(index);
        }
        let more = self.icon_button(ui, pos2(card.max.x - 16.0, y), 11.0, &format!("printer menu {}", index + 1), Icon::More, true);
        if more.clicked() {
            self.open_printer_menu(more.rect.right_bottom() - vec2(170.0, 0.0), index);
        }
    }

    fn missing_app(&self, machine: usize) -> String {
        let is_bambu = self.machines[machine].printer_model.starts_with("Bambu");
        let app = text(if is_bambu { "machine.bambu_app" } else { "machine.anycubic_app" });
        fill("machine.missing_app", &[("app", app)])
    }

    pub fn choose_printer(&mut self, index: usize) {
        let tab = &self.tabs[self.active];
        let (id, plate, machine) = (tab.id.clone(), tab.view().id.clone(), self.machines[index].id.clone());
        match self.desk.workspace_mut().printer_change(&id, &plate, &machine) {
            Ok(change) => self.use_printer(index, change.commands.clone(), &change),
            Err(PrinterRefusal::TooManyColors { .. }) => self.offer_merge(index),
            Err(PrinterRefusal::NoSuchPlate | PrinterRefusal::NoSuchMachine) => self.ui.notice = Some(text("alert.changed").to_owned()),
        }
    }

    fn use_printer(&mut self, index: usize, commands: Vec<Command>, change: &PrinterChange) {
        let mut lines = change.settings.as_ref().map(|settings| report::lines(settings, change.is_moved)).unwrap_or_default();
        if change.settings.is_none() {
            lines.push(fill("change.no_profiles", &[("missing", &self.missing_app(index))]));
        }
        if !change.has_place_for_tower {
            lines.push(text("app.tower_without_place").to_owned());
        } else if change.is_tower_moved {
            lines.push(text("app.tower_moved").to_owned());
        }
        let title = fill("change.title", &[("machine", &self.machines[index].name)]);
        let kept = self.result_to_keep();
        if self.run(text("step.machine"), commands, None) {
            self.keep_result(kept);
            self.tabs[self.active].show_if_hidden();
            self.ui.is_report_open = false;
            self.ui.report = (!lines.is_empty()).then(|| Report { title, lines, revision: self.editor().revision() });
            let plates = self.others_for(index);
            self.ui.offer = (!plates.is_empty()).then(|| Offer { what: Offered::Printer { machine: index, plates }, revision: self.editor().revision() });
            if std::mem::take(&mut self.ui.wants_slice) {
                self.slice_plates();
            }
        }
    }

    fn others_for(&self, machine: usize) -> Vec<PlateId> {
        let tab = &self.tabs[self.active];
        let others = tab.plates.iter().enumerate().filter(|(at, view)| *at != tab.plate && view.machine != Some(machine) && !view.pieces.is_empty());
        others.filter(|(_, view)| view.fit(&self.machines[machine]) == Fit::Yes).map(|(_, view)| view.id.clone()).collect()
    }

    fn use_on_others(&mut self, machine: usize, plates: &[PlateId]) {
        self.gesture += 1;
        let gesture = self.gesture;
        let (tab, id) = (self.tabs[self.active].id.clone(), self.machines[machine].id.clone());
        for plate in plates {
            let Ok(change) = self.desk.workspace_mut().printer_change(&tab, plate, &id) else { continue };
            self.run(text("step.machine"), change.commands, Some(gesture));
        }
    }

    pub fn offer_merge(&mut self, machine: usize) {
        let plate = &self.tabs[self.active].view().id;
        let merge = edits::merge_for_printer(self.editor(), plate, &self.machines[machine], &self.machines);
        self.show_popup(Popup::Merge { machine, merge: merge.map(Box::new) });
    }

    fn merge_popup(&mut self, ctx: &egui::Context, screen: Rect, machine: usize, merge: Option<&edits::Merge>) -> bool {
        const WIDTH: f32 = 340.0;
        const LINE: f32 = 30.0;
        let view = self.tabs[self.active].view();
        let pairs: Vec<(Rgb, Rgb)> = merge.iter().flat_map(|merge| &merge.into).filter_map(|(from, to)| {
            let color = |slot: &SlotIndex| view.rolls.get(usize::from(slot.0)).map(|roll| roll.color);
            Some((color(from)?, color(to)?))
        }).collect();
        let left: Vec<Rgb> = view.used.iter().map(|slot| view.rolls[*slot].color).filter(|color| !pairs.iter().any(|(from, _)| from == color)).collect();
        let question = match (&left[..], pairs.is_empty()) {
            (_, true) => text("machine.no_merge").to_owned(),
            ([only], false) => fill("machine.all_one", &[("color", &slicer_language::inside_a_sentence(color::name(*only)))]),
            _ => text("machine.merge_question").to_owned(),
        };
        let other = (0..self.machines.len()).find(|other| *other != machine && view.fit(&self.machines[*other]) == Fit::Yes);
        let name = self.machines[machine].name.clone();
        let title = count("machine.holds", self.machines[machine].places.len());
        let size = vec2(WIDTH, 124.0 + pairs.len() as f32 * LINE + if other.is_some() { 40.0 } else { 0.0 });
        let at = pos2(screen.max.x - RIGHT - WIDTH - 12.0, screen.min.y + TABS + 14.0);
        let mut chosen = None;
        self.popup_frame(ctx, screen, at, size, |app, ui, rect| {
            let theme = app.theme;
            theme.text(ui.painter(), rect.min + vec2(16.0, 14.0), Align2::LEFT_TOP, &format!("{name}: {title}"), semibold(14.0), theme.text, WIDTH - 32.0);
            theme.text(ui.painter(), rect.min + vec2(16.0, 38.0), Align2::LEFT_TOP, &question, regular(13.0), theme.muted, WIDTH - 32.0);
            for (row, (from, to)) in pairs.iter().enumerate() {
                let y = rect.min.y + 76.0 + row as f32 * LINE;
                for (x, color) in [(24.0, from), (180.0, to)] {
                    theme.swatch(ui.painter(), pos2(rect.min.x + x, y), 8.5, *color);
                    theme.text(ui.painter(), pos2(rect.min.x + x + 16.0, y), Align2::LEFT_CENTER, color::name(*color), regular(13.0), theme.text, 110.0);
                }
                let (start, end) = (pos2(rect.min.x + 146.0, y), pos2(rect.min.x + 162.0, y));
                let line = Stroke::new(1.5, theme.muted);
                ui.painter().line_segment([start, end], line);
                ui.painter().line_segment([end - vec2(5.0, 4.0), end], line);
                ui.painter().line_segment([end - vec2(5.0, -4.0), end], line);
            }
            let mut bottom = rect.max.y - 14.0;
            let mut button = |app: &mut App, ui: &Ui, key: &str, label: &str, primary: bool| {
                let place = Rect::from_min_max(pos2(rect.min.x + 16.0, bottom - 34.0), pos2(rect.max.x - 16.0, bottom));
                bottom -= 40.0;
                app.button(ui, place, key, label, primary)
            };
            if let Some(other) = other {
                let label = fill("machine.use_other", &[("machine", &app.machines[other].name)]);
                if button(app, ui, "use other printer", &label, false) {
                    chosen = Some(other);
                }
            }
            if !pairs.is_empty() && button(app, ui, "merge colors", text("machine.merge"), true) {
                chosen = Some(machine);
            }
        });
        match chosen {
            None => return true,
            Some(chosen) if chosen == machine => {
                if let Some(merge) = merge {
                    self.use_printer(machine, merge.commands.clone(), &merge.change);
                }
            }
            Some(other) => self.choose_printer(other),
        }
        false
    }

    fn report_card(&mut self, ui: &mut Ui, rect: Rect) {
        const MOST: usize = 5;
        const WIDTH: f32 = 292.0;
        if self.ui.report.as_ref().is_some_and(|report| report.revision != self.editor().revision()) {
            self.ui.report = None;
        }
        let Some(report) = &self.ui.report else { return };
        let is_open = self.ui.is_report_open;
        let mut lines: Vec<String> = report.lines.iter().take(if is_open { MOST } else { 0 }).cloned().collect();
        if is_open && report.lines.len() > MOST {
            lines.push(count("change.more", report.lines.len() - MOST));
        }
        let title = report.title.clone();
        let theme = self.theme;
        let layout = |words: &String| ui.painter().layout(words.clone(), regular(12.5), theme.muted, WIDTH - 28.0);
        let galleys: Vec<_> = lines.iter().map(layout).collect();
        let height = 42.0 + galleys.iter().map(|galley| galley.size().y + 6.0).sum::<f32>();
        let card = Rect::from_min_size(rect.right_top() + vec2(-WIDTH - 10.0, 10.0), vec2(WIDTH, height));
        ui.interact(card, Id::unique("report"), Sense::click());
        ui.painter().rect(card, 6.0, theme.raised, Stroke::new(1.0, theme.line), StrokeKind::Outside);
        theme.text(ui.painter(), card.min + vec2(14.0, 11.0), Align2::LEFT_TOP, &title, semibold(13.0), theme.text, WIDTH - 90.0);
        let mut y = card.min.y + 34.0;
        for galley in galleys {
            let height = galley.size().y;
            ui.painter().galley(pos2(card.min.x + 14.0, y), galley, theme.muted);
            y += height + 6.0;
        }
        if !is_open && self.link(ui, card.min + vec2(WIDTH - 66.0, 12.0), "report open", text("change.see")) {
            self.ui.is_report_open = true;
        }
        if self.icon_button(ui, card.right_top() + vec2(-18.0, 18.0), 11.0, "report close", Icon::Close, true).clicked() {
            self.ui.report = None;
        }
    }

    fn claude_bar(&mut self, ui: &mut Ui, rect: Rect) {
        if self.has_replaced() || self.has_file_news() {
            return;
        }
        const SHOWN: Duration = Duration::from_secs(12);
        let Some((step, revision, since)) = &self.ui.claude else { return };
        if *revision != self.editor().revision() || since.elapsed() >= SHOWN {
            self.ui.claude = None;
            return;
        }
        ui.ctx().request_repaint_after(SHOWN - since.elapsed());
        let theme = self.theme;
        let galley = ui.painter().layout_no_wrap(step.clone(), regular(13.0), theme.on_bar);
        let bar = Rect::from_center_size(pos2(rect.center().x, rect.max.y - 78.0), vec2(galley.size().x + 158.0, 42.0));
        ui.interact(bar, Id::unique("claude bar"), Sense::click());
        ui.painter().rect_filled(bar, 7.0, theme.bar);
        ui.painter().galley(pos2(bar.min.x + 16.0, bar.center().y - galley.size().y / 2.0), galley, theme.on_bar);
        let action = Rect::from_center_size(pos2(bar.max.x - 80.0, bar.center().y), vec2(84.0, 28.0));
        let response = self.click(ui, action, "undo claude");
        ui.painter().rect_filled(action, 4.0, theme.on_bar.gamma_multiply(if response.hovered() { 1.0 } else { 0.9 }));
        theme.text(ui.painter(), action.center(), Align2::CENTER_CENTER, text("app.undo_short"), semibold(13.0), theme.bar, 80.0);
        let close = pos2(bar.max.x - 20.0, bar.center().y);
        let dismiss = self.click(ui, Rect::from_center_size(close, vec2(22.0, 22.0)), "claude close");
        if dismiss.hovered() {
            ui.painter().circle_filled(close, 11.0, theme.on_bar.gamma_multiply(0.22));
        }
        theme.icon(ui.painter(), close, Icon::Close, theme.on_bar);
        if response.clicked() {
            self.undo(true);
        } else if dismiss.clicked() {
            self.ui.claude = None;
        }
    }

    fn camera_modes(&mut self, ui: &mut Ui, rect: Rect) {
        const SIDE: f32 = 34.0;
        let theme = self.theme;
        let shown = self.navigation.shown();
        let bar = Rect::from_min_size(rect.min + vec2(12.0, 52.0), vec2(SIDE + 8.0, SIDE * 2.0 + 10.0));
        self.ui.covers.push(bar);
        ui.interact(bar, Id::unique("camera modes"), Sense::click());
        ui.painter().rect(bar, 8.0, theme.panel, Stroke::new(1.0, theme.line), StrokeKind::Inside);
        for (index, mode) in Mode::ALL.into_iter().enumerate() {
            let place = Rect::from_min_size(bar.min + vec2(4.0, 4.0 + index as f32 * (SIDE + 2.0)), vec2(SIDE, SIDE));
            let (name, icon, tip) = match mode {
                Mode::Select if self.painting.is_some() => ("camera select", Icon::Arrow, "camera.paint"),
                Mode::Select => ("camera select", Icon::Arrow, "camera.select"),
                Mode::Move => ("camera move", Icon::Hand, "camera.move"),
            };
            let response = self.click(ui, place, name.to_owned());
            let is_shown = mode == shown;
            let is_held = is_shown && mode != self.navigation.mode;
            if is_shown {
                ui.painter().rect_filled(place, 6.0, theme.accent);
            } else if response.hovered() {
                ui.painter().rect_filled(place, 6.0, theme.hover);
            }
            if mode == self.navigation.mode && !is_shown {
                ui.painter().rect_stroke(place, 6.0, Stroke::new(1.5, theme.accent), StrokeKind::Inside);
            }
            theme.icon(ui.painter(), place.center(), icon, if is_shown { theme.on_accent } else if response.hovered() { theme.text } else { theme.muted });
            if is_held {
                ui.painter().circle_filled(place.right_top() + vec2(-5.0, 5.0), 2.2, theme.on_accent);
            }
            if response.clicked() {
                self.navigation.mode = mode;
            }
            if response.hovered() {
                let (title, how) = text(tip).split_once('|').unwrap_or((text(tip), ""));
                let long = |words: &str, font| ui.painter().layout_no_wrap(words.to_owned(), font, theme.text).size().x;
                let width = long(title, semibold(13.5)).max(long(how, regular(12.5))) + 24.0;
                let card = Rect::from_min_size(pos2(bar.max.x + 8.0, place.center().y - 25.0), vec2(width, 50.0));
                let above = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, Id::unique("camera tip")));
                theme.popup(&above, card);
                theme.text(&above, card.min + vec2(12.0, 9.0), Align2::LEFT_TOP, title, semibold(13.5), theme.text, width);
                theme.text(&above, card.min + vec2(12.0, 27.0), Align2::LEFT_TOP, how, regular(12.5), theme.muted, width);
            }
        }
    }

    pub fn view_buttons(&mut self, ui: &mut Ui, rect: Rect) {
        self.camera_modes(ui, rect);
        let theme = self.theme;
        let mut x = rect.max.x - 10.0;
        let own = Rect::from_min_max(pos2(rect.max.x - VIEWS, rect.max.y - 34.0), rect.max);
        let left = self.ui.last_covers.iter().filter(|cover| cover.intersects(own)).map(|cover| cover.min.x).fold(f32::INFINITY, f32::min);
        if left - VIEWS > rect.min.x && left < x {
            x = left - 6.0;
        }
        for (name, yaw, pitch) in [("top", 90.0, 90.0), ("side", 180.0, 0.0), ("front", 90.0, 0.0)] {
            let label = match name {
                "top" => text("view.top"),
                "side" => text("view.side"),
                _ => text("view.front"),
            };
            let width = ui.painter().layout_no_wrap(label.into(), medium(13.5), theme.muted).size().x + 20.0;
            let button = Rect::from_min_max(pos2(x - width, rect.max.y - 34.0), pos2(x, rect.max.y - 10.0));
            x = button.min.x - 2.0;
            let response = self.click(ui, button, format!("view {name}"));
            if response.hovered() {
                ui.painter().rect_filled(button, 4.0, theme.raised.gamma_multiply(0.8));
            }
            theme.text(ui.painter(), button.center(), Align2::CENTER_CENTER, label, medium(13.5), if response.hovered() { theme.text } else { theme.muted }, 90.0);
            if response.clicked() {
                if self.painting.is_some() { self.painting_views(yaw, pitch) } else { self.tabs[self.active].show_everything(yaw, pitch) }
            }
        }
    }

    fn empty_plate(&mut self, ui: &mut Ui, rect: Rect) {
        const CELL: egui::Vec2 = vec2(132.0, 128.0);
        const MOST: usize = 6;
        let theme = self.theme;
        let tab = &self.tabs[self.active];
        let objects: Vec<(usize, usize, ObjectId)> = tab.objects().into_iter().take(MOST).collect();
        let names: Vec<Option<String>> = objects.iter().map(|(_, _, object)| tab.piece_name(self.document(), object)).collect();
        let wide = objects.len() as f32 * (CELL.x + 10.0);
        let top = rect.center().y - 80.0;
        theme.text(ui.painter(), pos2(rect.center().x, top - 26.0), Align2::CENTER_CENTER, text("plate.empty"), semibold(16.0), theme.text, 300.0);
        let scale = ui.ctx().pixels_per_point();
        for (at, (plate, item, object)) in objects.iter().enumerate() {
            let cell = Rect::from_min_size(pos2(rect.center().x - wide / 2.0 + at as f32 * (CELL.x + 10.0), top), CELL);
            let response = self.click(ui, cell, format!("add piece {}", at + 1));
            ui.painter().rect(cell, 7.0, theme.raised, Stroke::new(if response.hovered() { 2.0 } else { 1.0 }, if response.hovered() { theme.accent } else { theme.line }), StrokeKind::Inside);
            let picture = Rect::from_min_size(cell.min + vec2(5.0, 5.0), vec2(CELL.x - 10.0, 92.0));
            let texture = self.piece_picture(*plate, *item, at, [(picture.width() * scale) as u32, (picture.height() * scale) as u32]);
            ui.painter().image(texture, picture, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
            theme.text(ui.painter(), pos2(cell.center().x, cell.max.y - 15.0), Align2::CENTER_CENTER, names[at].as_deref().unwrap_or(""), medium(13.0), theme.text, CELL.x - 10.0);
            if response.clicked() {
                let target = self.tabs[self.active].plate;
                let commands = edits::copy_to_plate(self.document(), &self.tabs[self.active].plates, *plate, *item, target, object);
                self.run(text("step.units"), commands, None);
                return;
            }
        }
        let button = Rect::from_center_size(pos2(rect.center().x, top + CELL.y + 38.0), vec2(170.0, 38.0));
        if self.button(ui, button, "add file", text("plate.add_file"), objects.is_empty()) {
            let plate = self.tabs[self.active].plate;
            self.choose_file_to_join(plate);
        }
    }

    fn over_canvas(&mut self, ui: &mut Ui, rect: Rect) {
        if self.tabs[self.active].view().pieces.is_empty() {
            if !self.is_making_here() {
                self.empty_plate(ui, rect);
            }
        } else if self.work.layers.is_none() {
            self.measure(ui, rect);
        }
        self.view_buttons(ui, rect);
        self.offer_bar(ui, rect);
        self.notices_bar(ui, rect);
        self.commands_bar(ui, rect);
        self.too_big_bar(ui, rect);
        self.layer_controls(ui, rect);
        self.floating_marks(ui, rect);
        self.claude_spot(ui, rect);
        self.replace_overlay(ui, rect);
        if !self.has_replaced() {
            self.file_news_bar(ui, rect);
        }
        self.claude_bar(ui, rect);
        self.report_card(ui, rect);
        self.adding_overlay(ui, rect);
    }

    fn offer_bar(&mut self, ui: &mut Ui, rect: Rect) {
        let Some(offer) = &self.ui.offer else { return };
        let theme = self.theme;
        let (words, swatch, label) = match &offer.what {
            Offered::Color { from, .. } => {
                let Some(roll) = self.tabs[self.active].view().rolls.get(*from) else { return };
                (fill("roll.still_there", &[("color", &slicer_language::inside_a_sentence(color::name(roll.color)))]), Some(roll.color), text("roll.change_too"))
            }
            Offered::Size { .. } => (text("piece.old_size").to_owned(), None, text("piece.resize_too")),
            Offered::Printer { machine, plates } => (count("machine.others", plates.len()).replace("{machine}", &self.machines[*machine].name), None, text("machine.use")),
        };
        let galley = ui.painter().layout_no_wrap(words, medium(14.0), theme.on_bar);
        let bar = Rect::from_center_size(pos2(rect.center().x, rect.max.y - 34.0), vec2(galley.size().x + 194.0, 42.0));
        ui.interact(bar, Id::unique("offer bar"), Sense::click());
        theme.popup(ui.painter(), bar);
        ui.painter().rect_filled(bar, 7.0, theme.bar);
        if let Some(color) = swatch {
            theme.swatch(ui.painter(), pos2(bar.min.x + 20.0, bar.center().y), 8.0, color);
        }
        ui.painter().galley(pos2(bar.min.x + if swatch.is_some() { 36.0 } else { 18.0 }, bar.center().y - galley.size().y / 2.0), galley, theme.on_bar);
        let action = Rect::from_center_size(pos2(bar.max.x - 94.0, bar.center().y), vec2(112.0, 28.0));
        let response = self.click(ui, action, "offer accept");
        let fill = theme.on_bar.gamma_multiply(if response.hovered() { 1.0 } else { 0.9 });
        ui.painter().rect_filled(action, 4.0, fill);
        theme.text(ui.painter(), action.center(), Align2::CENTER_CENTER, label, semibold(13.0), theme.bar, 110.0);
        let close = pos2(bar.max.x - 20.0, bar.center().y);
        let dismiss = self.click(ui, Rect::from_center_size(close, vec2(22.0, 22.0)), "offer close");
        if dismiss.hovered() {
            ui.painter().circle_filled(close, 11.0, theme.on_bar.gamma_multiply(0.22));
        }
        theme.icon(ui.painter(), close, Icon::Close, theme.on_bar);
        if response.clicked() {
            match self.ui.offer.take().map(|offer| offer.what) {
                Some(Offered::Color { from, to }) => {
                    let commands = edits::recolor_rest(self.document(), self.tabs[self.active].plate, from, to);
                    self.run(text("step.other_colors"), commands, None);
                }
                Some(Offered::Printer { machine, plates }) => self.use_on_others(machine, &plates),
                Some(Offered::Size { factor, objects }) => {
                    let commands = objects.iter().map(|object| edits::resize_object(object, factor)).collect();
                    self.run(text("step.size"), commands, None);
                }
                None => {}
            }
        }
        if response.clicked() || dismiss.clicked() {
            self.ui.offer = None;
        }
    }

    fn units_after(&mut self, unit: &UnitId, item: usize, height: f64) -> Option<u32> {
        let Some((Field::Height, typed, _)) = &self.ui.editing else {
            self.fits = None;
            return None;
        };
        let target = slicer_language::plain_number(typed.trim().trim_end_matches("mm")).parse::<f64>().ok().filter(|target| (1.0..=500.0).contains(target))?;
        if let Some((known, count)) = &self.fits
            && known == typed
        {
            return *count;
        }
        let (typed, tab) = (typed.clone(), &self.tabs[self.active]);
        let command = edits::resize(self.document(), tab.plate, item, target / height);
        let id = tab.id.clone();
        if self.has_heavy_full_plate() {
            let known = self.fits.as_ref().and_then(|(_, count)| *count);
            if !std::mem::replace(&mut self.counting, true) {
                let plate = self.document().plates[self.tabs[self.active].plate].id.clone();
                self.desk.count_that_fits(&id, (unit, &plate), vec![command], typed);
            }
            return known;
        }
        let plate = self.document().plates[self.tabs[self.active].plate].id.clone();
        let count = self.desk.workspace_mut().count_that_fits(&id, unit, &plate, &[command]);
        self.fits = Some((typed, count));
        count
    }

    fn fill_button(&mut self, ui: &mut Ui, rect: Rect, unit: &UnitId, is_full: bool) {
        let theme = self.theme;
        if is_full {
            let mark = pos2(rect.min.x + 30.0, rect.center().y);
            ui.painter().add(egui::Shape::line(vec![mark + vec2(-5.0, 0.0), mark + vec2(-1.5, 4.0), mark + vec2(5.5, -4.0)], Stroke::new(2.0, theme.accent)));
            theme.text(ui.painter(), pos2(mark.x + 14.0, mark.y), Align2::LEFT_CENTER, text("plate.is_full"), semibold(13.0), theme.accent, 100.0);
        } else if self.filling {
            theme.text(ui.painter(), rect.center(), Align2::CENTER_CENTER, text("plate.filling"), medium(13.0), theme.muted, 120.0);
        } else if self.button(ui, inset(rect, 8.0, 5.0), "fill plate", text("plate.fill"), self.tabs[self.active].view().machine.is_some()) {
            let others = self.other_plates_of(unit);
            if others.is_empty() {
                self.fill_plate(unit);
            } else {
                const MOST: usize = 2;
                let named = others.iter().take(MOST).cloned().collect::<Vec<_>>().join(", ");
                let others = if others.len() > MOST { fill("change.and_more", &[("names", &named), ("count", &(others.len() - MOST).to_string())]) } else { named };
                self.show_popup(Popup::FillOthers { unit: unit.clone(), others });
            }
        }
    }

    fn other_plates_of(&self, unit: &UnitId) -> Vec<String> {
        let (tab, plate) = self.place();
        let changing = self.desk.workspace().plates_that_change(&tab, unit, &plate);
        let own = &self.tabs[self.active];
        (0..own.plates.len()).filter(|at| own.plates[*at].id != plate && changing.contains(&own.plates[*at].id)).map(|at| own.label(at)).collect()
    }

    fn fill_plate(&mut self, unit: &UnitId) {
        self.filling = true;
        let (id, plate) = self.place();
        self.asked_to_fill = Some(unit.clone());
        self.ui.pieces_before = Some(self.tabs[self.active].view().items.len());
        self.ui.had_loose = self.ui.loose_known.as_ref().is_some_and(|known| known.pieces > 0);
        self.desk.fill(&id, unit, &plate);
    }

    fn measure(&mut self, ui: &mut Ui, rect: Rect) {
        let joined = {
            let tab = &self.tabs[self.active];
            let object = tab.item().and_then(|item| tab.view().object_of(item));
            let has_object = |unit: &&slicer_model::Unit| unit.members.len() > 1 && unit.members.iter().any(|member| Some(&member.object) == object);
            self.document().units.values().find(has_object).map(|unit| unit.id.clone()).zip(object.cloned())
        };
        let loose = joined.as_ref().filter(|_| self.drag.is_none()).and_then(|(unit, object)| self.loose_here(unit, object));
        let tab = &self.tabs[self.active];
        let Some(item) = tab.item() else { return };
        let Some(bounds) = tab.view().item_bounds(item) else { return };
        let theme = self.theme;
        let screen = |p: glam::DVec3| tab.camera.project(p).map(|p| rect.min + vec2(p.x as f32, p.y as f32));
        let corners = bounds.corners();
        let edges = (0..4).filter_map(|i| Some((screen(corners[i])?, screen(corners[i + 4])?)));
        let Some((low, high)) = edges.min_by(|a, b| a.0.x.total_cmp(&b.0.x)) else { return };
        let object = tab.view().object_of(item);
        let unit = object.and_then(|object| self.document().units.values().find(|unit| unit.members.iter().any(|member| member.object == *object)));
        let denser = unit.and_then(|unit| self.denser_count(&unit.id));
        let loose = loose.filter(|_| denser.is_none());
        let offer = if denser.is_some() || loose.is_some() { 34.0 } else { 0.0 };
        let panel_size = vec2(178.0, ROW * 2.0 + FILL * 2.0 + offer);
        let x = (low.x.min(high.x) - 22.0).clamp(rect.min.x + panel_size.x + 26.0, rect.max.x - 20.0);
        let (top, bottom) = (high.y.min(low.y), high.y.max(low.y));
        let painter = ui.painter().with_clip_rect(rect);
        if bottom - top > 26.0 {
            let stroke = Stroke::new(1.2, theme.text.gamma_multiply(0.75));
            painter.line_segment([pos2(x, top), pos2(x, bottom)], stroke);
            for (y, target) in [(top, high), (bottom, low)] {
                painter.line_segment([pos2(x - 5.0, y), pos2(x + 5.0, y)], stroke);
                painter.line_segment([pos2(x + 8.0, y), pos2(target.x - 2.0, target.y)], Stroke::new(1.0, theme.text.gamma_multiply(0.22)));
            }
        }
        let middle = ((top.max(rect.min.y) + bottom.min(rect.max.y)) / 2.0).clamp(rect.min.y + 42.0, rect.max.y - 80.0);
        let right = corners.iter().filter_map(|c| screen(*c)).map(|p| p.x).fold(x, f32::max);
        let shapes: Vec<Rect> = tab
            .view()
            .footprints()
            .into_keys()
            .filter_map(|other| tab.view().item_bounds(other))
            .map(|b| Rect::from_points(&b.corners().into_iter().filter_map(screen).collect::<Vec<_>>()))
            .collect();
        let corner = Rect::from_min_size(pos2(rect.min.x + 12.0, rect.max.y - 12.0 - panel_size.y), panel_size);
        let places = [x - 14.0 - panel_size.x, right + 18.0].map(|left| Rect::from_min_size(pos2(left, middle - panel_size.y / 2.0), panel_size));
        let covers = |place: &Rect| shapes.iter().any(|s| s.intersects(*place));
        let panel = places.into_iter().find(|p| rect.shrink(8.0).contains_rect(*p) && !covers(p)).unwrap_or(corner);
        if panel == places[0] {
            painter.line_segment([pos2(panel.max.x, middle), pos2(x, middle)], Stroke::new(1.0, theme.text.gamma_multiply(0.4)));
        }
        ui.painter().rect(panel, 5.0, theme.raised, Stroke::new(1.0, theme.line), StrokeKind::Outside);
        for y in [ROW, ROW * 2.0, ROW * 2.0 + FILL + offer].map(|y| panel.min.y + y) {
            ui.painter().line_segment([pos2(panel.min.x, y), pos2(panel.max.x, y)], Stroke::new(1.0, theme.line));
        }

        let height = bounds.max.z - bounds.min.z;
        let Some(object) = tab.view().object_of(item).cloned() else { return };
        let units = edits::count_on_plate(self.document(), &object, &self.tabs[self.active].view().id);
        let unit = self.document().units.values().find(|unit| unit.members.iter().any(|member| member.object == object));
        let own = unit.map(|unit| (unit.id.clone(), unit.fills(&self.tabs[self.active].view().id)));
        let row = |i: f32| Rect::from_min_size(panel.min + vec2(0.0, i * ROW), vec2(panel_size.x, ROW));
        let step = if height >= 30.0 { 5.0 } else { 1.0 };
        self.cover(ui, panel, "measure");
        let mut wanted = None;
        if self.step_button(ui, row(0.0).left_center() + vec2(22.0, 0.0), "smaller", Icon::Minus, height > 3.0).clicked() {
            wanted = Some(((height / step - 1e-3).ceil() - 1.0) * step);
        }
        if self.step_button(ui, row(0.0).right_center() - vec2(22.0, 0.0), "bigger", Icon::Plus, height < 500.0).clicked() {
            wanted = Some(((height / step + 1e-3).floor() + 1.0) * step);
        }
        let middle_of = |i: f32| inset(row(i), 42.0, 5.0);
        if let Some(typed) = self.field(ui, middle_of(0.0), Field::Height, &fill("piece.height", &[("height", &millimeters(height))]), semibold(15.5), egui::Align::Center) {
            let number = slicer_language::plain_number(typed.trim().trim_end_matches("mm"));
            wanted = number.parse::<f64>().ok();
            if wanted.is_none() {
                self.ui.notice = Some(text("piece.wrong_height").to_owned());
            }
        }
        if let Some(target) = wanted.map(|w| w.clamp(1.0, 500.0)).filter(|w| (w - height).abs() > 1e-6) {
            let tab = &self.tabs[self.active];
            let command = edits::resize(self.document(), tab.plate, item, target / height);
            let objects: Vec<ObjectId> = edits::members(self.document(), &object).into_iter().map(|(member, _)| member).filter(|member| *member != object).collect();
            if self.run(text("step.size"), vec![command], None) && !objects.is_empty() {
                self.ui.offer = Some(Offer { what: Offered::Size { factor: target / height, objects }, revision: self.editor().revision() });
            }
        }
        let mut wanted = None;
        if self.step_button(ui, row(1.0).left_center() + vec2(22.0, 0.0), "fewer", Icon::Minus, units > 1).clicked() {
            wanted = Some(units - 1);
        }
        if self.step_button(ui, row(1.0).right_center() - vec2(22.0, 0.0), "more", Icon::Plus, true).clicked() {
            wanted = Some(units + 1);
        }
        let after = own.as_ref().filter(|(_, is_full)| *is_full).and_then(|(unit, _)| self.units_after(unit, item, height));
        if let Some((unit, is_full)) = &own {
            self.fill_button(ui, Rect::from_min_size(pos2(panel.min.x, panel.min.y + ROW * 2.0), vec2(panel.width(), FILL)), unit, *is_full);
        }
        if let (Some(known), Some((unit, object))) = (&loose, &joined) {
            let row = Rect::from_min_size(pos2(panel.min.x, panel.min.y + ROW * 2.0 + FILL - 4.0), vec2(panel.width(), offer));
            if self.loose_row(ui, row, known, unit) {
                let found = edits::set_units_on_plate(self.editor(), object, &self.tabs[self.active].view().id, units + 1);
                self.apply_units(found, units + 1);
                return;
            }
        }
        if let Some(count) = denser {
            self.denser_offer(ui, Rect::from_min_size(pos2(panel.min.x, panel.min.y + ROW * 2.0 + FILL - 4.0), vec2(panel.width(), offer)), count);
        }
        let paint = Rect::from_min_max(pos2(panel.min.x, panel.max.y - FILL), panel.max);
        let more = self.icon_button(ui, paint.right_center() - vec2(21.0, 0.0), 13.0, "piece menu", Icon::More, true);
        if more.clicked() {
            self.show_popup(Popup::PieceMenu { at: more.rect.right_top(), item });
        }
        let paint = Rect::from_min_max(paint.min, paint.max - vec2(34.0, 0.0));
        if self.button(ui, inset(paint, 8.0, 5.0), "paint", text("paint.open"), false) {
            return self.open_painting(item);
        }
        let shown = after.map_or(units, |after| after as usize);
        if let Some(text) = self.field(ui, middle_of(1.0), Field::Units, &count("piece.unit", shown), semibold(14.0), egui::Align::Center) {
            wanted = first_number(&text).filter(|n| (1..=500).contains(n));
        }
        if let Some(wanted) = wanted.filter(|wanted| *wanted != units) {
            let found = edits::set_units_on_plate(self.editor(), &object, &self.tabs[self.active].view().id, wanted);
            let is_short = found.1 < wanted;
            self.apply_units(found, wanted);
            if is_short {
                self.offer_loose(&object);
            }
        }
    }

    fn set_units(&mut self, object: &ObjectId, wanted: usize) {
        let tab = &self.tabs[self.active];
        let found = edits::set_units(self.editor(), &tab.plates, object, wanted);
        self.apply_units(found, wanted);
    }

    fn apply_units(&mut self, (commands, reached): (Option<Vec<Command>>, usize), wanted: usize) {
        let tab = &self.tabs[self.active];
        let item = tab.item();
        self.tabs[self.active].item = item;
        if let Some(commands) = commands
            && self.run(text("step.units"), commands, None)
        {
            let tab = &mut self.tabs[self.active];
            tab.show_if_hidden();
        }
        if reached < wanted {
            self.ui.notice = Some(count("plate.full", reached));
        }
    }

    fn shelf(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme;
        ui.painter().rect_filled(rect, 0.0, theme.panel);
        let totals = Rect::from_min_max(pos2(rect.max.x - TOTALS - 16.0, rect.min.y + 13.0), pos2(rect.max.x - 16.0, rect.max.y - 13.0));
        let quality = Rect::from_min_max(pos2(totals.min.x - 236.0, rect.min.y + 13.0), pos2(totals.min.x - 34.0, rect.max.y - 13.0));
        for x in [quality.min.x - 17.0, totals.min.x - 17.0] {
            ui.painter().line_segment([pos2(x, rect.min.y + 14.0), pos2(x, rect.max.y - 14.0)], Stroke::new(1.0, theme.line));
        }
        self.totals(ui, totals);
        self.quality(ui, quality);
        let now = settings::changed_count(self.document(), self.tabs[self.active].plate);
        let tab = &mut self.tabs[self.active];
        let id = tab.view().id.clone();
        let changed = now.saturating_sub(*tab.settings_at_open.entry(id).or_insert(now));
        let label = if changed > 0 { fill("totals.settings_changed", &[("count", &changed.to_string())]) } else { text("totals.settings").to_owned() };
        if self.button(ui, Rect::from_min_max(pos2(quality.min.x, quality.max.y - 40.0), quality.max), "settings", &label, false) {
            self.ui.editing = None;
            self.work.is_checking = false;
            self.ui.drawer = if self.ui.drawer.is_some() { None } else { Some(Drawer::default()) };
        }

        let view = self.tabs[self.active].view();
        let (rolls, places) = (view.rolls.clone(), view.places.clone());
        let room = Rect::from_min_max(rect.min + vec2(10.0, 8.0), pos2(quality.min.x - 22.0, rect.max.y - 8.0));
        let width = (room.width() / places.len().max(1) as f32).min(112.0);
        let open = match self.ui.popup {
            Some(Popup::Roll { place, .. }) => Some(place),
            _ => None,
        };
        if let Some(slot) = open.and_then(|place| places.get(place)?.slot) {
            self.hover_roll = Some(slot);
        }
        let mut offered: Vec<String> = Vec::new();
        for (place, known) in places.iter().enumerate() {
            let roll = known.slot.and_then(|slot| rolls.get(slot));
            let cell = Rect::from_min_size(room.min + vec2(place as f32 * width, 0.0), vec2(width - 2.0, room.height()));
            let response = self.click(ui, cell, format!("roll {}", place + 1));
            if open == Some(place) || response.hovered() {
                ui.painter().rect_filled(cell, 5.0, if open == Some(place) { theme.pressed } else { theme.hover });
            }
            if response.hovered() && self.ui.popup.is_none() && known.slot.is_some() {
                self.hover_roll = known.slot;
            }
            let center = cell.center().x;
            let spare = !known.exists;
            let position = if spare { text("roll.no_place") } else { &known.label };
            let line = |ui: &Ui, y: f32, text: &str, font, ink| theme.text(ui.painter(), pos2(center, cell.min.y + y), Align2::CENTER_TOP, text, font, ink, width - 6.0);
            line(ui, 9.0, position, regular(12.5), if spare { theme.warning } else { theme.muted });
            theme.spool(ui.painter(), pos2(center, cell.min.y + 67.0), 36.0, roll.map(|roll| roll.color));
            match roll {
                Some(roll) => {
                    line(ui, 112.0, color::name(roll.color), semibold(14.0), theme.text);
                    match self.desk.workspace().prices().of(&roll.kind, opaque(roll.color)) {
                        Some(price) => {
                            let price = fill("roll.price", &[("price", &price::plain(price))]);
                            line(ui, 133.0, &fill("roll.line", &[("kind", &roll.kind), ("price", &price)]), medium(12.5), theme.muted);
                        }
                        None if offered.contains(&material(&roll.kind)) => {
                            line(ui, 133.0, &roll.kind, medium(12.5), theme.muted);
                        }
                        None => {
                            offered.push(material(&roll.kind));
                            line(ui, 133.0, &fill("roll.set_price", &[("kind", &roll.kind)]), medium(12.5), theme.accent);
                        }
                    }
                }
                None => {
                    line(ui, 112.0, text("roll.empty"), regular(14.0), theme.muted);
                }
            }
            if response.clicked() && open != Some(place) {
                let own = roll.is_some_and(|r| self.desk.workspace().prices().own(&r.kind, opaque(r.color)).is_some());
                let text = roll.and_then(|r| self.desk.workspace().prices().of(&r.kind, opaque(r.color))).map(price::plain).unwrap_or_default();
                self.ui.offer = None;
                self.ui.popup = Some(Popup::Roll { place, text, own });
                self.ui.popup_rect = None;
            }
        }
    }

    fn quality(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme;
        let tab = &self.tabs[self.active];
        let target = self.target();
        let known = target.map(|target| edits::step_of(self.document(), tab.plate, &target.printer));
        let level = known.flatten();
        let ink = if target.is_some() { theme.text } else { theme.muted.gamma_multiply(0.7) };
        theme.text(ui.painter(), rect.left_top(), Align2::LEFT_TOP, text("quality.faster"), semibold(13.5), ink, 100.0);
        theme.text(ui.painter(), rect.right_top(), Align2::RIGHT_TOP, text("quality.prettier"), semibold(13.5), ink, 100.0);
        let track = Rect::from_min_max(pos2(rect.min.x, rect.min.y + 28.0), pos2(rect.max.x, rect.min.y + 68.0));
        let (sense, cursor) = if target.is_some() { (Sense::click_and_drag(), CursorIcon::PointingHand) } else { (Sense::hover(), CursorIcon::Default) };
        let response = ui.interact(track, Id::unique("quality"), sense).on_hover_cursor(cursor);
        self.ui.controls.push(("quality".into(), track, cursor));
        let (left, right, y) = (track.min.x + 11.0, track.max.x - 11.0, track.center().y);
        let stop = |i: usize| left + (right - left) * i as f32 / (STEP_COUNT - 1) as f32;
        ui.painter().line_segment([pos2(left, y), pos2(right, y)], Stroke::new(4.0, theme.strong_line));
        if let Some(level) = level {
            ui.painter().line_segment([pos2(left, y), pos2(stop(level), y)], Stroke::new(4.0, theme.accent));
        }
        for i in 0..STEP_COUNT {
            let tall = if i == NORMAL_STEP { 9.0 } else { 6.0 };
            ui.painter().line_segment([pos2(stop(i), y - tall), pos2(stop(i), y + tall)], Stroke::new(1.5, theme.strong_line));
        }
        if let Some(level) = level {
            let radius = if response.hovered() || response.dragged() { 11.5 } else { 10.5 };
            ui.painter().circle(pos2(stop(level), y), radius, theme.accent, Stroke::new(2.0, theme.panel));
        } else {
            let missing = self.tabs[self.active].view().machine.map(|machine| self.missing_app(machine));
            let words = match (&self.profiles, known, missing) {
                (_, Some(_), _) => text("quality.custom").to_owned(),
                (Profiles::Loading, None, _) => String::new(),
                (_, None, Some(missing)) => missing,
                (_, None, None) => String::new(),
            };
            theme.text(ui.painter(), pos2(rect.center().x, rect.min.y + 70.0), Align2::CENTER_TOP, &words, regular(12.5), theme.muted, rect.width());
        }
        if response.drag_started() || response.clicked() {
            self.gesture += 1;
        }
        if (response.dragged() || response.clicked() || response.drag_started()) && let Some(at) = response.interact_pointer_pos() {
            let wanted = ((at.x - left) / (right - left) * (STEP_COUNT - 1) as f32).round().clamp(0.0, (STEP_COUNT - 1) as f32) as usize;
            if Some(wanted) != level {
                let tab = &self.tabs[self.active];
                if let Some(command) = target.and_then(|target| edits::choose_step(self.document(), tab.plate, &target.printer, wanted)) {
                    self.run(text("step.quality"), vec![command], Some(self.gesture));
                }
            }
        }
    }

    fn totals(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme;
        let plates = self.tabs[self.active].plates.len();
        let has_switch = plates > 1;
        if has_switch {
            let frame = Rect::from_min_size(rect.min, vec2(rect.width(), 27.0));
            ui.painter().rect(frame, 6.0, theme.hover, Stroke::new(1.0, theme.line), StrokeKind::Inside);
            for (index, label) in [text("totals.this_plate").to_owned(), fill("totals.all_plates", &[("count", &plates.to_string())])].into_iter().enumerate() {
                let half = Rect::from_min_size(frame.min + vec2(index as f32 * frame.width() / 2.0, 0.0), vec2(frame.width() / 2.0, 27.0)).shrink(2.5);
                let selected = self.ui.whole_file == (index == 1);
                let response = self.click(ui, half, format!("totals {}", index + 1));
                if selected {
                    ui.painter().rect(half, 4.0, theme.raised, Stroke::new(1.0, theme.strong_line), StrokeKind::Inside);
                }
                let ink = if selected || response.hovered() { theme.text } else { theme.muted };
                theme.text(ui.painter(), half.center(), Align2::CENTER_CENTER, &label, if selected { semibold(13.0) } else { medium(13.0) }, ink, half.width());
                if response.clicked() {
                    self.ui.whole_file = index == 1;
                }
            }
        }
        let own = self.tabs[self.active].plate;
        let is_whole = self.ui.whole_file && has_switch;
        let shown: Vec<usize> = if is_whole { (0..plates).collect() } else { vec![own] };
        let sliced: Vec<Option<price::Sliced>> = shown.iter().map(|plate| self.cost_of(*plate)).collect();
        let is_ready = sliced.iter().all(Option::is_some);
        let figures_shown: Vec<Option<price::Sliced>> = shown.iter().zip(&sliced).map(|(plate, known)| known.clone().or_else(|| self.stale_cost(*plate))).collect();
        let is_updating = !is_whole && !is_ready && self.is_live() && figures_shown.iter().all(Option::is_some);
        let is_failed_first = !is_whole && !is_ready && !is_updating && self.has_failed(own);
        let is_first = !is_whole && !is_ready && (is_failed_first || self.is_first_slice());
        let button = if has_switch { 46.0 } else { 54.0 };
        let figures = Rect::from_min_max(rect.min + vec2(0.0, if has_switch { 31.0 } else { 2.0 }), pos2(rect.max.x, rect.max.y - button - 6.0));
        self.price_figures(ui, figures, &shown, &price::totals(&figures_shown), [is_ready, is_updating, is_first]);
        let button = Rect::from_min_max(pos2(rect.min.x, rect.max.y - button), rect.max);
        let (tab, plate) = self.place();
        if self.presence.marks_slice(&tab, &plate) {
            ui.painter().rect_stroke(button.expand(3.0), 8.0, Stroke::new(3.0, theme.claude), StrokeKind::Inside);
        }
        if let Some(progress) = self.shown_progress().or_else(|| self.claude_slice()).or_else(|| self.handing_over()) {
            return self.progress_bar(ui, button, &progress);
        }
        let has_machine = self.tabs[self.active].view().machine.is_some();
        let has_failed = !is_whole && self.has_failed(own);
        if is_updating && has_machine {
            if has_failed {
                if self.button(ui, button, "check", text("totals.check"), !self.work.is_checking) {
                    self.open_check();
                }
            } else if self.button(ui, button, "update now", text("live.update"), true) {
                self.update_now();
            }
        } else if is_failed_first {
            if self.button(ui, button, "check", text("totals.check"), !self.work.is_checking) {
                self.open_check();
            }
        } else if !is_ready {
            let is_empty = !is_whole && self.tabs[self.active].view().pieces.is_empty();
            let label = if is_whole { fill("totals.slice_plates", &[("count", &plates.to_string())]) } else { text("totals.slice").to_owned() };
            if self.button(ui, button, "slice", &label, has_machine && !is_empty) {
                if is_empty {
                    self.ui.notice = Some(text("totals.empty").to_owned());
                } else if has_machine {
                    self.slice_plates();
                } else {
                    self.show_popup(Popup::WhichPrinter { button });
                    self.ui.wants_slice = true;
                }
            }
        } else if self.has_open_issue() {
            if self.button(ui, button, "check", text("totals.check"), !self.work.is_checking) {
                self.open_check();
            }
        } else if self.print_button(ui, button, text(if is_whole { "totals.print_this" } else { "totals.print" }), true) {
            self.print_plate();
        }
    }

    fn print_button(&mut self, ui: &mut Ui, rect: Rect, label: &str, is_ready: bool) -> bool {
        const SETTLES: Duration = Duration::from_millis(700);
        self.ui.is_print_shown = true;
        if !self.ui.was_print_shown {
            self.ui.print_since = Some(Instant::now());
        }
        let words = if is_ready { self.check_words() } else { None };
        let age = self.ui.print_since.map_or(SETTLES, |since| since.elapsed());
        if age < SETTLES {
            let theme = self.theme;
            self.control(ui, rect, "print soon", false, CursorIcon::Default);
            ui.painter().rect(rect, 6.0, theme.hover, Stroke::new(1.0, theme.line), StrokeKind::Inside);
            theme.text(ui.painter(), rect.center(), Align2::CENTER_CENTER, label, semibold(17.0), theme.strong_line, rect.width() - 12.0);
            ui.ctx().request_repaint_after(SETTLES - age);
            return false;
        }
        let clicked = self.button(ui, rect, "print", if words.is_some() { "" } else { label }, is_ready);
        if let Some(words) = words {
            let theme = self.theme;
            let is_low = rect.height() < 50.0;
            let (up, down) = if is_low { (9.0, 11.0) } else { (10.0, 13.0) };
            theme.text(ui.painter(), rect.center() - vec2(0.0, up), Align2::CENTER_CENTER, label, semibold(if is_low { 15.0 } else { 17.0 }), theme.on_accent, rect.width() - 12.0);
            let galley = ui.painter().layout_no_wrap(words.to_owned(), medium(12.5), theme.on_accent);
            let at = pos2(rect.center().x + 8.0, rect.center().y + down);
            let left = at.x - galley.size().x / 2.0;
            let mark = pos2(left - 11.0, at.y);
            ui.painter().add(egui::Shape::line(vec![mark + vec2(-4.0, 0.0), mark + vec2(-1.2, 3.0), mark + vec2(4.4, -3.2)], Stroke::new(1.8, theme.on_accent)));
            ui.painter().galley(pos2(left, at.y - galley.size().y / 2.0), galley, theme.on_accent);
        }
        clicked
    }

    fn unit_popup(&mut self, ctx: &egui::Context, screen: Rect, shelf: Rect, object: &ObjectId) -> bool {
        const CELL: egui::Vec2 = vec2(118.0, 132.0);
        let tab = &self.tabs[self.active];
        let (document, objects) = (self.document(), tab.objects());
        let members = edits::members(document, object);
        let missing = edits::missing_pieces(document, object);
        let names: Vec<Option<String>> = objects.iter().map(|(_, _, object)| tab.piece_name(document, object)).collect();
        let rows = objects.len().div_ceil(3).clamp(1, 3) as f32;
        let note = if missing > 0 { 40.0 } else { 0.0 };
        let size = vec2(3.0 * CELL.x + 28.0, rows * CELL.y + 54.0 + note);
        let at = pos2(shelf.max.x - size.x - 14.0, shelf.min.y - size.y - 6.0);
        let (mut toggled, mut quantity, mut complete) = (None, None, false);
        self.popup_frame(ctx, screen, at, size, |app, ui, rect| {
            let theme = app.theme;
            theme.text(ui.painter(), rect.min + vec2(16.0, 14.0), Align2::LEFT_TOP, text("unit.title"), semibold(14.0), theme.text, 240.0);
            let list = Rect::from_min_size(rect.min + vec2(14.0, 42.0), vec2(3.0 * CELL.x, rows * CELL.y));
            let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(list));
            inner.set_clip_rect(list);
            egui::ScrollArea::vertical().auto_shrink(false).show(&mut inner, |ui| {
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                for (row, line) in objects.chunks(3).enumerate() {
                    let (_, space) = ui.allocate_space(vec2(list.width(), CELL.y));
                    for (column, (plate, item, other)) in line.iter().enumerate() {
                        let place = row * 3 + column;
                        let cell = Rect::from_min_size(space.min + vec2(column as f32 * CELL.x, 0.0), CELL).shrink(3.0);
                        if !ui.is_rect_visible(cell) {
                            continue;
                        }
                        let joined = members.iter().find(|(member, _)| member == other).map(|(_, quantity)| *quantity);
                        let own = other == object;
                        let button = Rect::from_min_max(cell.min, pos2(cell.max.x, cell.max.y - 30.0));
                        let response = app.control(ui, button, format!("member {}", place + 1), !own, CursorIcon::PointingHand);
                        let edge = match joined {
                            Some(_) => Stroke::new(2.0, theme.accent),
                            None => Stroke::new(1.0, if response.hovered() { theme.strong_line } else { theme.line }),
                        };
                        let scale = ui.ctx().pixels_per_point();
                        let caption = if names[place].is_some() { 20.0 } else { 0.0 };
                        let picture = Rect::from_min_max(button.min, pos2(button.max.x, button.max.y - caption));
                        let pixels = [(picture.width() * scale) as u32, (picture.height() * scale) as u32];
                        let texture = app.piece_picture(*plate, *item, place, pixels);
                        let whole = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
                        let tint = if joined.is_some() || response.hovered() { Color32::WHITE } else { Color32::from_white_alpha(150) };
                        ui.painter().rect_filled(button, 4.0, theme.panel);
                        ui.painter().add(egui::epaint::RectShape::filled(picture, 4.0, tint).with_texture(texture, whole));
                        ui.painter().rect_stroke(button, 4.0, edge, StrokeKind::Inside);
                        if let Some(name) = &names[place] {
                            let ink = if joined.is_some() { theme.text } else { theme.muted };
                            let at = pos2(button.center().x, button.max.y - 11.0);
                            theme.text(ui.painter(), at, Align2::CENTER_CENTER, name, regular(12.0), ink, button.width() - 10.0);
                        }
                        let below = pos2(cell.center().x, cell.max.y - 14.0);
                        match joined {
                            Some(amount) => {
                                theme.text(ui.painter(), below, Align2::CENTER_CENTER, &amount.to_string(), semibold(13.5), theme.text, 40.0);
                                let name = |change: &str| format!("{change} member {}", place + 1);
                                if app.icon_button(ui, below - vec2(32.0, 0.0), 11.0, &name("fewer"), Icon::Minus, amount > 1).clicked() {
                                    quantity = Some((other.clone(), amount - 1));
                                }
                                if app.icon_button(ui, below + vec2(32.0, 0.0), 11.0, &name("more"), Icon::Plus, true).clicked() {
                                    quantity = Some((other.clone(), amount + 1));
                                }
                            }
                            None => {
                                let ink = if response.hovered() { theme.accent } else { theme.muted };
                                theme.text(ui.painter(), below, Align2::CENTER_CENTER, text("unit.join"), medium(12.5), ink, 100.0);
                            }
                        }
                        if response.clicked() {
                            toggled = Some((other.clone(), joined.is_some()));
                        }
                    }
                }
            });
            if missing > 0 {
                let y = rect.max.y - 26.0;
                theme.text(ui.painter(), pos2(rect.min.x + 16.0, y), Align2::LEFT_CENTER, &count("unit.missing", missing), regular(12.5), theme.warning, 230.0);
                let button = Rect::from_min_max(pos2(rect.max.x - 110.0, y - 15.0), pos2(rect.max.x - 14.0, y + 15.0));
                complete = app.button(ui, button, "complete units", text("unit.complete"), false);
            }
        });
        let tab = &self.tabs[self.active];
        let (editor, views) = (self.editor(), &tab.plates);
        let edit = match (toggled, quantity) {
            (Some((other, true)), _) => Some((text("step.leave"), Some(vec![edits::leave(&other)]))),
            (Some((other, false)), _) => Some((text("step.join"), edits::join(editor, views, object, &other))),
            (None, Some((member, amount))) => Some((text("step.quantity"), edits::change_quantity(editor, views, &member, amount))),
            (None, None) if complete => Some((text("step.complete"), edits::complete_units(editor, views, object))),
            (None, None) => None,
        };
        match edit {
            Some((step, Some(commands))) => drop(self.run(step, commands, None)),
            Some((_, None)) => self.ui.notice = Some(text("unit.no_room").to_owned()),
            None => {}
        }
        self.document().objects.contains_key(object)
    }

    fn notices_bar(&mut self, ui: &mut Ui, rect: Rect) {
        let tab = &self.tabs[self.active];
        if tab.notices_hidden || self.ui.telling.alert.is_some() || matches!(self.ui.popup, Some(Popup::Notices)) {
            return;
        }
        let rows = notices::rows(self.document(), &self.file().notices, &self.file().file_filaments).len();
        if rows == 0 {
            return;
        }
        let theme = self.theme;
        let galley = ui.painter().layout_no_wrap(count("notice.bar", rows), regular(13.0), theme.on_bar);
        let bar = Rect::from_center_size(pos2(rect.center().x, rect.min.y + self.space_for_claude() + 32.0), vec2(galley.size().x + 128.0, 40.0));
        ui.interact(bar, Id::unique("notices bar"), Sense::click());
        ui.painter().rect_filled(bar, 6.0, theme.bar);
        ui.painter().galley(pos2(bar.min.x + 16.0, bar.center().y - galley.size().y / 2.0), galley, theme.on_bar);
        let see = Rect::from_center_size(pos2(bar.max.x - 66.0, bar.center().y), vec2(56.0, 28.0));
        let response = self.click(ui, see, "see notices");
        ui.painter().rect_filled(see, 4.0, theme.on_bar.gamma_multiply(if response.hovered() { 1.0 } else { 0.9 }));
        theme.text(ui.painter(), see.center(), Align2::CENTER_CENTER, text("notice.see"), semibold(13.0), theme.bar, 50.0);
        let close = pos2(bar.max.x - 20.0, bar.center().y);
        let dismiss = self.click(ui, Rect::from_center_size(close, vec2(22.0, 22.0)), "hide notices");
        if dismiss.hovered() {
            ui.painter().circle_filled(close, 11.0, theme.on_bar.gamma_multiply(0.22));
        }
        theme.icon(ui.painter(), close, Icon::Close, theme.on_bar);
        if response.clicked() {
            self.ui.close();
            self.ui.popup = Some(Popup::Notices);
            self.ui.popup_rect = None;
        } else if dismiss.clicked() {
            self.tabs[self.active].notices_hidden = true;
        }
    }

    fn notices_popup(&mut self, ctx: &egui::Context, screen: Rect) -> bool {
        const WIDTH: f32 = 460.0;
        let rows = notices::rows(self.document(), &self.file().notices, &self.file().file_filaments);
        let measure = |words: &str| ctx.fonts_mut(|fonts| fonts.layout(words.to_owned(), regular(13.0), Color32::BLACK, WIDTH - 50.0).size().y);
        let heights: Vec<f32> = rows.iter().map(|row| measure(&row.words) + if row.choices.is_empty() { 18.0 } else { 52.0 }).collect();
        let tall = heights.iter().sum::<f32>().min(screen.height() - 260.0);
        let size = vec2(WIDTH, tall + 100.0);
        let at = pos2(screen.center().x - WIDTH / 2.0, screen.min.y + TABS + 12.0);
        let (mut chosen, mut done) = (None, rows.is_empty());
        self.popup_frame(ctx, screen, at, size, |app, ui, rect| {
            let theme = app.theme;
            theme.text(ui.painter(), rect.min + vec2(16.0, 14.0), Align2::LEFT_TOP, text("notice.title"), semibold(14.0), theme.text, WIDTH - 32.0);
            let list = Rect::from_min_size(rect.min + vec2(0.0, 42.0), vec2(WIDTH, tall));
            let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(list));
            inner.set_clip_rect(list);
            egui::ScrollArea::vertical().auto_shrink(false).show(&mut inner, |ui| {
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                for (position, (row, height)) in rows.iter().zip(&heights).enumerate() {
                    let (_, space) = ui.allocate_space(vec2(WIDTH, *height));
                    ui.painter().line_segment([space.left_top() + vec2(16.0, 0.0), space.right_top() - vec2(16.0, 0.0)], Stroke::new(1.0, theme.line));
                    if row.needs_attention {
                        ui.painter().circle_filled(space.min + vec2(20.0, 17.0), 3.5, theme.warning);
                    }
                    let words = theme.paragraph(ui.painter(), space.min + vec2(32.0, 9.0), &row.words, regular(13.0), theme.text, WIDTH - 50.0);
                    let mut x = space.min.x + 32.0;
                    for (option, (label, choice)) in row.choices.iter().enumerate() {
                        let width = ui.painter().layout_no_wrap(label.clone(), semibold(13.0), theme.text).size().x + 24.0;
                        let button = Rect::from_min_size(pos2(x, words.max.y + 6.0), vec2(width, 27.0));
                        x += width + 8.0;
                        if app.button(ui, button, &format!("notice {} {}", position + 1, option + 1), label, false) {
                            chosen = Some((choice.clone(), row.notices.clone()));
                        }
                    }
                }
            });
            let button = Rect::from_min_max(rect.max - vec2(136.0, 46.0), rect.max - vec2(16.0, 14.0));
            done |= app.button(ui, button, "notices seen", text("notice.all_seen"), true);
        });
        if done {
            if let Some(file) = self.file_mut() {
                file.notices.clear();
            }
            return false;
        }
        let Some((choice, handled)) = chosen else { return true };
        let settled = match choice {
            notices::Choice::ShowPlate(plate) => {
                self.show_plate(plate);
                return false;
            }
            notices::Choice::Run(commands) => self.run(text("step.notice"), commands, None),
            notices::Choice::RestoreUnits { object, count } => {
                let before = edits::unit_count(self.document(), &object);
                self.set_units(&object, count);
                before != edits::unit_count(self.document(), &object)
            }
        };
        if settled {
            let mut position = 0;
            if let Some(file) = self.file_mut() {
                file.notices.retain(|_| {
                    position += 1;
                    !handled.contains(&(position - 1))
                });
            }
        }
        !self.file().notices.is_empty()
    }

    fn put_off_unsaved(&mut self) {
        let ids: Vec<String> = self.desk.workspace().recoverable().iter().map(|entry| entry.id.clone()).collect();
        ids.iter().for_each(|id| self.desk.workspace_mut().put_off_recovery(id));
    }

    fn recover_popup(&mut self, ctx: &egui::Context, screen: Rect, is_all: bool) -> bool {
        const LINE: f32 = 62.0;
        const MOST: usize = 6;
        let known = self.desk.workspace().recoverable().iter().filter(|entry| is_all || entry.is_new()).take(MOST);
        let found: Vec<(String, String, String, PathBuf)> = known
            .map(|entry| {
                let name = entry.path.as_deref().and_then(std::path::Path::file_name).map(|name| name.to_string_lossy().into_owned());
                let minutes = entry.at.elapsed().unwrap_or_default().as_secs() as usize / 60;
                let age = match minutes {
                    0 => text("recover.now").to_owned(),
                    1..60 => count("recover.minutes", minutes),
                    60..1440 => count("recover.hours", minutes / 60),
                    _ => count("recover.days", minutes / 1440),
                };
                (entry.id.clone(), name.unwrap_or_else(|| text("file.unnamed").to_owned()), age, entry.copy().to_path_buf())
            })
            .collect();
        if found.is_empty() {
            return false;
        }
        let size = vec2(580.0, 54.0 + found.len() as f32 * LINE + 50.0);
        let (mut restored, mut dropped, mut is_later) = (None, None, false);
        self.popup_frame(ctx, screen, screen.center() - vec2(size.x / 2.0, size.y / 2.0 + 60.0), size, |app, ui, rect| {
            let theme = app.theme;
            theme.text(ui.painter(), rect.min + vec2(18.0, 16.0), Align2::LEFT_TOP, text("recover.title"), semibold(15.0), theme.text, size.x - 36.0);
            for (row, (id, name, age, copy)) in found.iter().enumerate() {
                let top = rect.min.y + 50.0 + row as f32 * LINE;
                let picture = Rect::from_min_size(pos2(rect.min.x + 18.0, top), vec2(74.0, 54.0));
                app.start.small_picture(ui, picture, copy, &theme);
                theme.text(ui.painter(), pos2(picture.max.x + 12.0, top + 9.0), Align2::LEFT_TOP, name, medium(13.5), theme.text, 208.0);
                theme.text(ui.painter(), pos2(picture.max.x + 12.0, top + 29.0), Align2::LEFT_TOP, age, regular(12.0), theme.muted, 208.0);
                let button = |right: f32, width: f32| Rect::from_min_size(pos2(rect.max.x - right - width, top + 11.0), vec2(width, 32.0));
                if app.button(ui, button(16.0, 112.0), &format!("restore {}", row + 1), text("recover.restore"), true) {
                    restored = Some(id.clone());
                }
                if app.button(ui, button(136.0, 100.0), &format!("drop {}", row + 1), text("recover.discard"), false) {
                    dropped = Some(id.clone());
                }
            }
            let later = Rect::from_min_max(pos2(rect.max.x - 128.0, rect.max.y - 46.0), pos2(rect.max.x - 16.0, rect.max.y - 14.0));
            is_later = app.button(ui, later, "recover later", text(if is_all { "recover.close" } else { "recover.later" }), false);
            if !is_all {
                theme.text(ui.painter(), pos2(rect.min.x + 18.0, later.center().y), Align2::LEFT_CENTER, text("recover.where"), regular(12.5), theme.muted, 400.0);
            }
        });
        if let Some(id) = &restored {
            self.desk.restore(id);
            ctx.request_repaint();
        }
        if let Some(id) = &dropped {
            if is_all {
                self.desk.workspace_mut().discard_recovery(id);
            } else {
                self.desk.workspace_mut().put_off_recovery(id);
            }
        }
        if is_later && !is_all {
            self.put_off_unsaved();
        }
        !is_later && found.len() > usize::from(restored.is_some()) + usize::from(dropped.is_some())
    }

    pub fn ask_to_quit(&mut self) {
        self.ui.close();
        self.ui.popup = Some(Popup::Quit);
        self.ui.popup_rect = None;
    }

    fn quit_popup(&mut self, ctx: &egui::Context, screen: Rect) -> bool {
        const MOST: usize = 8;
        let unsaved = (0..self.tabs.len()).map(|index| self.file_at(index)).filter(|file| file.is_unsaved());
        let changed: Vec<String> = unsaved
            .map(|file| {
                let name = files::file_name(file);
                let new = files::safe_path(file).and_then(|path| Some(path.file_name()?.to_string_lossy().into_owned()));
                match new.filter(|new| *new != name) {
                    Some(new) => fill("file.quit_as", &[("name", &name), ("new", &new)]),
                    None => name,
                }
            })
            .collect();
        let shown = changed.len().min(MOST);
        let more = usize::from(changed.len() > MOST) as f32;
        let size = vec2(480.0, 104.0 + (shown as f32 + more) * 22.0);
        let mut chosen = None;
        self.popup_frame(ctx, screen, screen.center() - size / 2.0, size, |app, ui, rect| {
            let theme = app.theme;
            theme.text(ui.painter(), rect.min + vec2(18.0, 16.0), Align2::LEFT_TOP, text("file.quit_title"), semibold(14.0), theme.text, 440.0);
            let line = |ui: &Ui, row: usize, words: &str| {
                theme.text(ui.painter(), rect.min + vec2(18.0, 42.0 + row as f32 * 22.0), Align2::LEFT_TOP, words, regular(13.0), theme.muted, 444.0);
            };
            changed.iter().take(MOST).enumerate().for_each(|(row, words)| line(ui, row, words));
            if changed.len() > MOST {
                line(ui, MOST, "…");
            }
            let button = |x: f32, width: f32| Rect::from_min_size(pos2(rect.min.x + x, rect.max.y - 50.0), vec2(width, 34.0));
            for (rect, name, label, primary) in [
                (button(18.0, 90.0), "keep open", text("app.back"), false),
                (button(116.0, 160.0), "quit without saving", text("file.quit_discard"), false),
                (button(284.0, 178.0), "save all", text("file.quit_save"), true),
            ] {
                if app.button(ui, rect, name, label, primary) {
                    chosen = Some(name);
                }
            }
        });
        match chosen {
            None => return true,
            Some("save all") => self.save_all_and_quit(),
            Some("quit without saving") => self.leave(ctx),
            Some(_) => self.cancel_closing(),
        }
        false
    }

    pub fn ask_for_path(&mut self, save: Option<PathBuf>) {
        let typed = save.as_ref().map(|path| path.to_string_lossy().into_owned()).unwrap_or_default();
        self.ui.close();
        self.ui.popup = Some(Popup::Path { save, typed, problem: None });
        self.ui.popup_rect = None;
    }

    fn path_popup(&mut self, ctx: &egui::Context, screen: Rect, save: Option<PathBuf>, mut typed: String, mut problem: Option<&'static str>) -> Option<Popup> {
        let size = vec2(520.0, 158.0);
        let (mut cancelled, mut confirmed) = (false, false);
        self.popup_frame(ctx, screen, pos2(screen.center().x - size.x / 2.0, screen.min.y + 120.0), size, |app, ui, rect| {
            let theme = app.theme;
            let question = if save.is_some() { text("file.path_save") } else { text("file.path_open") };
            theme.paragraph(ui.painter(), rect.min + vec2(18.0, 14.0), question, regular(13.0), theme.text, size.x - 36.0);
            let field = Rect::from_min_size(rect.min + vec2(18.0, 54.0), vec2(size.x - 36.0, 32.0));
            let edge = if problem.is_some() { theme.warning } else { theme.accent };
            ui.painter().rect(field, 4.0, theme.raised, Stroke::new(1.5, edge), StrokeKind::Inside);
            let inner = inset(field, 6.0, 2.0);
            app.ui.controls.push(("path".into(), inner, CursorIcon::Text));
            let edit = egui::TextEdit::singleline(&mut typed).id(Id::unique("path field")).font(regular(13.0)).frame(egui::Frame::NONE).align(Align2::LEFT_CENTER);
            let response = ui.put(inner, edit);
            if response.changed() {
                problem = None;
            }
            confirmed = response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if !response.has_focus() && !confirmed {
                response.request_focus();
            }
            if let Some(problem) = problem {
                theme.text(ui.painter(), pos2(rect.min.x + 18.0, rect.max.y - 33.0), Align2::LEFT_CENTER, problem, regular(12.5), theme.warning, 260.0);
            }
            let button = |right: f32, width: f32| Rect::from_min_size(pos2(rect.max.x - right - width, rect.max.y - 48.0), vec2(width, 32.0));
            confirmed |= app.button(ui, button(18.0, 100.0), "path confirm", text("file.confirm"), true);
            cancelled = app.button(ui, button(126.0, 84.0), "path cancel", text("app.back"), false);
        });
        if cancelled {
            self.cancel_closing();
            return None;
        }
        if !confirmed {
            return Some(Popup::Path { save, typed, problem });
        }
        let path = dialogs::typed_path(&typed);
        let problem = if save.is_some() {
            let path = files::with_extension(&path.to_string_lossy());
            if !path.parent().is_some_and(slicer_guard::is_folder) {
                text("file.path_folder")
            } else if slicer_guard::may_exist(&path) {
                text("file.path_exists")
            } else {
                self.save_tab(self.active, Some(path), false);
                ctx.request_repaint();
                return None;
            }
        } else if slicer_guard::is_file(&path) {
            self.open(path, ctx);
            return None;
        } else {
            text("file.path_missing")
        };
        Some(Popup::Path { save, typed, problem: Some(problem) })
    }

    pub fn open_color_popup(&mut self, at: Pos2, hit: &Hit) {
        let view = self.tabs[self.active].view();
        let Some(from) = view.pieces[hit.piece].slot(hit.region) else { return };
        let regions = edits::visible_region(view, hit.piece, hit.region);
        self.hover = Some(Hover { piece: hit.piece, regions: regions.clone() });
        self.ui.offer = None;
        self.ui.popup = Some(Popup::Color { at, piece: hit.piece, regions, from });
        self.ui.popup_rect = None;
    }

    fn use_new_color(&mut self, piece: usize, regions: &[u32], from: usize, rgb: Rgb) {
        self.gesture += 1;
        let gesture = self.gesture;
        let tab = &self.tabs[self.active];
        let place = tab.view().places.iter().position(|place| place.slot.is_none()).unwrap_or(tab.view().places.len());
        let slot = self.document().plates[tab.plate].settings.palette.len();
        let Some(command) = edits::add_roll(self.document(), tab.plate, tab.view(), place, rgb) else { return };
        if !self.run(text("step.color"), vec![command], Some(gesture)) {
            return;
        }
        let tab = &self.tabs[self.active];
        let commands = edits::paint_region(self.document(), tab.plate, tab.view(), piece, regions, slot);
        let is_painted = commands.is_some_and(|commands| self.run(text("step.color"), commands, Some(gesture)));
        if is_painted && self.tabs[self.active].view().used.contains(&from) {
            self.ui.offer = Some(Offer { what: Offered::Color { from, to: slot }, revision: self.editor().revision() });
        }
    }

    pub fn open_piece_menu(&mut self, at: Pos2, hit: &Hit) {
        let item = self.tabs[self.active].view().pieces[hit.piece].item;
        self.tabs[self.active].item = Some(item);
        self.ui.popup = Some(Popup::PieceMenu { at, item });
        self.ui.popup_rect = None;
    }

    pub fn popup_frame(&mut self, ctx: &egui::Context, screen: Rect, at: Pos2, size: egui::Vec2, add: impl FnOnce(&mut Self, &mut Ui, Rect)) {
        let min = pos2(at.x.min(screen.max.x - size.x - 8.0).max(screen.min.x + 8.0), at.y.min(screen.max.y - size.y - 8.0).max(screen.min.y + 8.0));
        let rect = Rect::from_min_size(min, size);
        self.ui.popup_rect = Some(rect);
        egui::Area::new(Id::unique("popup")).order(egui::Order::Foreground).fixed_pos(rect.min).constrain(false).show(ctx, |ui| {
            ui.set_clip_rect(screen);
            ui.allocate_exact_size(size, Sense::click());
            self.theme.popup(ui.painter(), rect);
            add(self, ui, rect);
        });
    }

    fn popups(&mut self, ctx: &egui::Context, screen: Rect, shelf: Rect) {
        let Some(popup) = self.ui.popup.take() else { return };
        let mut keep = true;
        match &popup {
            Popup::Unit { object } => keep = self.unit_popup(ctx, screen, shelf, object),
            Popup::Loose(loose) => keep = self.loose_popup(ctx, screen, loose),
            Popup::Commands { plates, then_prints } => keep = self.commands_popup(ctx, screen, plates, *then_prints),
            Popup::NewColor { at, piece, regions, from } => {
                let chosen = self.color_grid(ctx, screen, *at);
                keep = chosen.is_none();
                if let Some(rgb) = chosen {
                    self.use_new_color(*piece, regions, *from, rgb);
                }
            }
            Popup::PaintRoll { at, place } => keep = self.paint_roll_popup(ctx, screen, *at, *place),
            Popup::Notices => keep = self.notices_popup(ctx, screen),
            Popup::TidyOver { plate, units, fit } => {
                let words = [fill("check.fit_only", &[("fit", &fit.to_string())]), count("check.rest", units - fit)];
                if let Some(chosen) = self.question(ctx, screen, [&words[0], &words[1]], [("tidy two", text("check.new_plate")), ("tidy cancel", text("app.cancel"))]) {
                    keep = false;
                    if chosen == "tidy two" {
                        self.tidy_over_two(plate, *units, *fit);
                    }
                }
            }
            Popup::PrinterMenu { at, id } => keep = self.printer_menu(ctx, screen, *at, id),
            Popup::WhichPrinter { button } => keep = self.which_printer(ctx, screen, *button),
            Popup::MyPrinters { at } => keep = self.printers_popup(ctx, screen, *at),
            Popup::PickPlate { tab, plate, other, plates } => keep = self.pick_plate_popup(ctx, screen, (tab, plate), other, plates),
            Popup::PickPart { swap, parts } => keep = self.pick_part_popup(ctx, screen, swap, parts),
            Popup::PickModel { swap, models } => keep = self.pick_model_popup(ctx, screen, swap, models),
            Popup::DropChoice { at, path, object } => keep = self.drop_choice(ctx, screen, *at, path, object),
            Popup::Merge { machine, merge } => keep = self.merge_popup(ctx, screen, *machine, merge.as_deref()),
            Popup::Quit => keep = self.quit_popup(ctx, screen),
            Popup::Recover { is_all } => keep = self.recover_popup(ctx, screen, *is_all),
            Popup::Theme { at } => {
                let labels = [text("app.theme_system"), text("app.theme_light"), text("app.theme_dark")];
                let rows: Vec<(&'static str, &str)> = ThemeChoice::ALL.iter().zip(labels).map(|((_, name), label)| (*name, label)).collect();
                let current = self.preferences.theme();
                if let Some(chosen) = self.marked_menu(ctx, screen, *at, &rows, Some(current.name())) {
                    keep = false;
                    let choice = ThemeChoice::ALL.iter().find(|(_, name)| *name == chosen).map_or(current, |(choice, _)| *choice);
                    self.preferences.set_theme(choice);
                    self.follow_theme(ctx);
                }
            }
            Popup::Language { at } => {
                let rows: Vec<(&'static str, &str)> = theme::shown_languages().map(|language| (language.code, language.name)).collect();
                if let Some(chosen) = self.marked_menu(ctx, screen, *at, &rows, Some(slicer_language::current().code)) {
                    keep = false;
                    self.speak(ctx, chosen);
                }
            }
            Popup::Price { at, kind } => {
                let had = self.desk.workspace().prices().normal(kind).is_some();
                self.popup_frame(ctx, screen, *at - vec2(300.0, 66.0), vec2(300.0, 56.0), |app, ui, rect| app.price_line(ui, pos2(rect.min.x + 16.0, rect.center().y), kind));
                if std::mem::take(&mut self.ui.wants_price_focus) {
                    ctx.memory_mut(|memory| memory.request_focus(Id::unique("missing price")));
                }
                keep = !had;
            }
            Popup::Path { .. } => {
                let Popup::Path { save, typed, problem } = popup else { return };
                self.ui.popup = self.path_popup(ctx, screen, save, typed, problem);
                return;
            }
            Popup::Color { at, piece, regions, from } => {
                let view = self.tabs[self.active].view();
                let loaded: Vec<(usize, Roll)> = view.places.iter().filter_map(|place| Some((place.slot?, view.rolls.get(place.slot?)?.clone()))).collect();
                let size = vec2(208.0, (loaded.len() + 1) as f32 * 38.0 + 12.0);
                let mut wants_new = None;
                let mut over = None;
                let tab = &self.tabs[self.active];
                let item = tab.view().pieces[*piece].item;
                let corners = tab.view().item_bounds(item).map(|b| b.corners()).unwrap_or_default();
                let edge = corners.iter().filter_map(|c| tab.camera.project(*c)).map(|p| p.x as f32 + screen.min.x + LEFT).fold(at.x, f32::max);
                let beside = pos2((edge + 6.0).min(at.x + 240.0).max(at.x + 14.0), at.y - size.y / 2.0);
                self.popup_frame(ctx, screen, beside, size, |app, ui, rect| {
                    for (row, (slot, roll)) in loaded.iter().enumerate() {
                        let line = Rect::from_min_size(rect.min + vec2(6.0, 6.0 + row as f32 * 38.0), vec2(size.x - 12.0, 38.0));
                        let response = app.click(ui, line, format!("use roll {}", slot + 1));
                        let theme = app.theme;
                        if response.hovered() {
                            ui.painter().rect_filled(line, 4.0, theme.hover);
                            over = Some(*slot);
                        }
                        let center = pos2(line.min.x + 21.0, line.center().y);
                        theme.swatch(ui.painter(), center, 12.0, roll.color);
                        if slot == from {
                            ui.painter().circle_stroke(center, 15.5, Stroke::new(2.0, theme.accent));
                        }
                        let font = if slot == from { semibold(14.5) } else { medium(14.5) };
                        theme.text(ui.painter(), pos2(line.min.x + 46.0, line.center().y), Align2::LEFT_CENTER, color::name(roll.color), font, theme.text, line.width() - 52.0);
                        if response.clicked() {
                            keep = false;
                        }
                    }
                    let line = Rect::from_min_size(rect.min + vec2(6.0, 6.0 + loaded.len() as f32 * 38.0), vec2(size.x - 12.0, 38.0));
                    let response = app.click(ui, line, "new color");
                    let theme = app.theme;
                    if response.hovered() {
                        ui.painter().rect_filled(line, 4.0, theme.hover);
                    }
                    theme.icon(ui.painter(), pos2(line.min.x + 21.0, line.center().y), Icon::Plus, theme.text);
                    theme.text(ui.painter(), pos2(line.min.x + 46.0, line.center().y), Align2::LEFT_CENTER, text("paint.other_color"), medium(14.5), theme.text, line.width() - 52.0);
                    if response.clicked() {
                        wants_new = Some(rect.left_bottom());
                    }
                });
                if let Some(at) = wants_new {
                    self.preview = None;
                    self.ui.popup = Some(Popup::NewColor { at, piece: *piece, regions: regions.clone(), from: *from });
                    self.ui.popup_rect = None;
                    return;
                }
                if self.preview.as_ref().map(|(_, slot, _)| *slot) != over {
                    self.preview = over.map(|slot| (*piece, slot, regions.clone()));
                }
                if !keep && let Some(slot) = over.filter(|slot| slot != from) {
                    let tab = &self.tabs[self.active];
                    let commands = edits::paint_region(self.document(), tab.plate, tab.view(), *piece, regions, slot);
                    let painted = commands.is_some_and(|commands| self.run(text("step.color"), commands, None));
                    let tab = &self.tabs[self.active];
                    if painted && tab.view().used.contains(from) {
                        self.ui.offer = Some(Offer { what: Offered::Color { from: *from, to: slot }, revision: self.editor().revision() });
                    }
                }
                if !keep {
                    self.preview = None;
                    self.hover = None;
                }
                ctx.request_repaint_after(std::time::Duration::from_millis(30));
            }
            Popup::Roll { .. } => {
                let Popup::Roll { place, text, own } = popup else { return };
                self.ui.popup = self.roll_popup(ctx, screen, shelf, place, text, own);
                return;
            }
            Popup::PieceMenu { at, item } => {
                let linked = self.tabs[self.active].view().copies(*item) > 1;
                let rows = [("separate", text("piece.separate")), ("replace", text("replace.open")), ("lay", text("lay.open")), ("cut", text("cut.open")), ("delete", text("piece.delete"))];
                if let Some(chosen) = self.menu(ctx, screen, *at, &rows[usize::from(!linked)..]) {
                    keep = false;
                    if let Some(task) = [("lay", crate::shaping::Task::Lay), ("cut", crate::shaping::Task::Cut)].into_iter().find(|(name, _)| *name == chosen) {
                        return self.start_shaping(*item, task.1);
                    }
                    if chosen == "replace" {
                        return self.choose_model(*item);
                    }
                    let piece = || self.tabs[self.active].view().items[*item].clone().into();
                    let (step, command) = match chosen {
                        "separate" => (text("step.separate"), Command::Separate { name: None, placements: vec![piece()] }),
                        _ => (text("step.delete_piece"), Command::RemovePieces { pieces: vec![piece()] }),
                    };
                    self.run(step, vec![command], None);
                }
            }
            Popup::PlateMenu { at, plate } => {
                let single = self.tabs[self.active].plates.len() == 1;
                let mut rows = vec![("organize", text("plate.organize")), ("join", text("join.open")), ("replace", text("replace.plate")), ("copy", text("plate.copy"))];
                if self.can_split(*plate) {
                    rows.push(("split", text("plate.split")));
                }
                if !single {
                    rows.extend([("gather", text("plate.gather")), ("delete", text("plate.delete"))]);
                }
                if let Some(chosen) = self.menu(ctx, screen, *at, &rows) {
                    keep = false;
                    if chosen == "organize" {
                        return self.organize_plate(*plate);
                    }
                    if chosen == "join" {
                        return self.choose_file_to_join(*plate);
                    }
                    if chosen == "replace" {
                        return self.choose_project(Some(self.tabs[self.active].plates[*plate].id.clone()));
                    }
                    if chosen == "split" {
                        return self.split_plate(*plate);
                    }
                    if chosen == "gather" {
                        return self.gather_plates(*plate);
                    }
                    let tab = &self.tabs[self.active];
                    let (target, label) = (tab.plates[*plate].id.clone().into(), fill("plate.copy_label", &[("label", &tab.label(*plate))]));
                    if chosen == "copy" {
                        let command = Command::DuplicatePlate { name: None, plate: target, at: Some(plate + 1), label, with_pieces: true };
                        if self.run(text("step.copy_plate"), vec![command], None) {
                            self.show_plate(plate + 1);
                        }
                    } else if self.run(text("step.delete_plate"), vec![Command::RemovePlate { plate: target }], None) {
                        self.show_plate(plate.saturating_sub(1));
                    }
                }
            }
            Popup::FileMenu { at } => keep = self.file_menu(ctx, screen, *at),
            Popup::FirstSave { new } => {
                let name = new.file_name().unwrap_or_default().to_string_lossy();
                let label = fill("file.save_new", &[("name", &name)]);
                let words = [text("file.foreign_title"), text("file.foreign_body")];
                if let Some(chosen) = self.question(ctx, screen, words, [("save new", &label), ("overwrite", text("file.overwrite"))]) {
                    keep = false;
                    match self.file().path.clone().filter(|_| chosen == "overwrite") {
                        Some(path) => self.save_tab(self.active, Some(path), true),
                        None => self.save_tab(self.active, Some(new.clone()), false),
                    }
                    ctx.request_repaint();
                }
            }
            Popup::FillOthers { unit, others } => {
                let body = fill("plate.fill_others", &[("plates", others)]);
                if let Some(chosen) = self.question(ctx, screen, [text("plate.fill_others_title"), &body], [("fill all", text("plate.fill")), ("fill cancel", text("app.cancel"))]) {
                    keep = false;
                    if chosen == "fill all" {
                        self.fill_plate(unit);
                    }
                }
            }
            Popup::ChangedOutside { path } => {
                let words = [text("file.changed_title"), text("file.changed_body")];
                if let Some(chosen) = self.question(ctx, screen, words, [("save as", text("file.save_as")), ("overwrite", text("file.overwrite"))]) {
                    keep = false;
                    if chosen == "save as" {
                        self.choose_new_name(ctx.clone());
                    } else {
                        self.save_tab(self.active, Some(path.clone()), true);
                        ctx.request_repaint();
                    }
                }
            }
            Popup::Options { at, entry, options } => {
                if let Some(chosen) = self.options_menu(ctx, screen, *at, options) {
                    keep = false;
                    self.set_entry(entry, &chosen);
                }
            }
            Popup::CloseTab { at, tab } => {
                let position = self.tabs.iter().position(|open| open.id == *tab);
                if position.is_none() {
                    return;
                }
                let mut chosen = None;
                self.popup_frame(ctx, screen, *at, vec2(346.0, 92.0), |app, ui, rect| {
                    let theme = app.theme;
                    theme.text(ui.painter(), rect.min + vec2(14.0, 14.0), Align2::LEFT_TOP, text("file.unsaved"), medium(13.5), theme.text, 320.0);
                    let button = |x: f32, width: f32| Rect::from_min_size(rect.min + vec2(x, 46.0), vec2(width, 32.0));
                    for (rect, name, label, primary) in [
                        (button(14.0, 84.0), "keep open", text("app.back"), false),
                        (button(106.0, 108.0), "discard", text("file.discard"), false),
                        (button(222.0, 110.0), "save and close", text("file.save"), true),
                    ] {
                        if app.button(ui, rect, name, label, primary) {
                            chosen = Some(name);
                        }
                    }
                });
                match chosen {
                    None => {}
                    Some("discard") => {
                        keep = false;
                        if let Some(at) = position {
                            self.close_tab(at);
                        }
                    }
                    Some("save and close") => {
                        if let Some(at) = position {
                            self.show_tab(at);
                            self.tabs[at].close_after_save = true;
                            return self.save(ctx);
                        }
                        keep = false;
                    }
                    Some(_) => {
                        keep = false;
                        self.cancel_closing();
                    }
                }
            }
        }
        if keep {
            self.ui.popup = Some(popup);
        }
    }

    fn question(&mut self, ctx: &egui::Context, screen: Rect, words: [&str; 2], answers: [(&'static str, &str); 2]) -> Option<&'static str> {
        let size = vec2(380.0, 170.0);
        let at = pos2(screen.max.x - size.x - 60.0, screen.min.y + TABS + 6.0);
        let mut chosen = None;
        self.popup_frame(ctx, screen, at, size, |app, ui, rect| {
            let theme = app.theme;
            let inner = inset(rect, 16.0, 14.0);
            theme.text(ui.painter(), inner.min, Align2::LEFT_TOP, words[0], semibold(14.0), theme.text, inner.width());
            theme.paragraph(ui.painter(), inner.min + vec2(0.0, 24.0), words[1], regular(13.0), theme.muted, inner.width());
            for (row, (name, label)) in answers.into_iter().enumerate() {
                let button = Rect::from_min_size(pos2(inner.min.x, inner.max.y - 72.0 + row as f32 * 38.0), vec2(inner.width(), 34.0));
                if app.button(ui, button, name, label, row == 0) {
                    chosen = Some(name);
                }
            }
        });
        chosen
    }

    pub fn menu(&mut self, ctx: &egui::Context, screen: Rect, at: Pos2, rows: &[(&'static str, &str)]) -> Option<&'static str> {
        self.marked_menu(ctx, screen, at, rows, None)
    }

    fn file_menu(&mut self, ctx: &egui::Context, screen: Rect, at: Pos2) -> bool {
        let reason = self.ahead.refusal();
        const WIDTH: f32 = 340.0;
        let own = if crate::remote::IS_AVAILABLE { 3.0 } else { 2.0 };
        let added = own;
        let (opens_links, links_note) = self.links_switch();
        let lay = |words: String, font: egui::FontId| ctx.fonts_mut(|fonts| fonts.layout(words, font, Color32::PLACEHOLDER, WIDTH - 30.0));
        let below = if reason.is_some() { 20.0 } else { 0.0 };
        let links_note = links_note.map(|note| lay(note, regular(11.5)));
        let noted = links_note.as_ref().map_or(0.0, |note| note.size().y + 6.0);
        let credit = self.credit();
        let page = credit.as_ref().and_then(slicer_links::Credit::search_page);
        let lines: Vec<_> = credit.iter().flat_map(Self::credit_lines).map(|(words, font, is_strong)| (lay(words, font), is_strong)).collect();
        let credited = if lines.is_empty() { 0.0 } else { lines.iter().map(|(line, _)| line.size().y + 5.0).sum::<f32>() + if page.is_some() { 42.0 } else { 18.0 } };
        let size = vec2(WIDTH, 170.0 + 32.0 * added + below + noted + credited);
        let is_on = reason.is_none() && self.preferences.slices_ahead();
        let mut keep = true;
        self.popup_frame(ctx, screen, at + vec2(170.0 - size.x, 4.0), size, |app, ui, rect| {
            let theme = app.theme;
            let line = |row: f32| Rect::from_min_size(rect.min + vec2(5.0, 5.0 + row * 32.0), vec2(size.x - 10.0, 32.0));
            let response = app.click(ui, line(0.0), "menu save as");
            if response.hovered() {
                ui.painter().rect_filled(line(0.0), 4.0, theme.hover);
            }
            theme.text(ui.painter(), line(0.0).left_center() + vec2(10.0, 0.0), Align2::LEFT_CENTER, text("file.save_as"), regular(13.0), theme.text, 200.0);
            if response.clicked() {
                keep = false;
                app.choose_new_name(ctx.clone());
            }
            let whole = app.click(ui, line(1.0), "menu replace project");
            if whole.hovered() {
                ui.painter().rect_filled(line(1.0), 4.0, theme.hover);
            }
            theme.text(ui.painter(), line(1.0).left_center() + vec2(10.0, 0.0), Align2::LEFT_CENTER, text("replace.project"), regular(13.0), theme.text, 260.0);
            if whole.clicked() {
                keep = false;
                app.choose_project(None);
            }
            if crate::remote::IS_AVAILABLE {
                let network = app.click(ui, line(2.0), "menu add printer");
                if network.hovered() {
                    ui.painter().rect_filled(line(2.0), 4.0, theme.hover);
                }
                theme.text(ui.painter(), line(2.0).left_center() + vec2(10.0, 0.0), Align2::LEFT_CENTER, text("direct.menu"), regular(13.0), theme.text, 300.0);
                if network.clicked() {
                    keep = false;
                    app.show_adding(None);
                }
            }
            let quit = app.click(ui, line(own), "menu quit");
            if quit.hovered() {
                ui.painter().rect_filled(line(own), 4.0, theme.hover);
            }
            theme.text(ui.painter(), line(own).left_center() + vec2(10.0, 0.0), Align2::LEFT_CENTER, text("closing.quit"), regular(13.0), theme.text, 300.0);
            if quit.clicked() {
                keep = false;
                app.quit(ctx);
            }
            let row = line(own + 1.0);
            let stays = app.preferences.stays_when_closed();
            let response = app.click(ui, row, "stay when closed");
            if response.hovered() {
                ui.painter().rect_filled(row, 4.0, theme.hover);
            }
            theme.text(ui.painter(), row.left_center() + vec2(10.0, 0.0), Align2::LEFT_CENTER, text("closing.stay"), regular(13.0), theme.text, 262.0);
            theme.switch(ui.painter(), pos2(row.max.x - 26.0, row.center().y), stays, true);
            if response.clicked() {
                app.preferences.set_stays_when_closed(!stays);
            }
            let row = line(2.0 + added);
            let response = app.control(ui, row, "slice ahead", reason.is_none(), CursorIcon::PointingHand);
            if reason.is_none() && response.hovered() {
                ui.painter().rect_filled(row, 4.0, theme.hover);
            }
            let ink = if reason.is_none() { theme.text } else { theme.muted };
            theme.text(ui.painter(), row.left_center() + vec2(10.0, 0.0), Align2::LEFT_CENTER, text("ahead.switch"), regular(13.0), ink, 246.0);
            theme.switch(ui.painter(), pos2(row.max.x - 26.0, row.center().y), is_on, reason.is_none());
            if let Some(reason) = &reason {
                theme.text(ui.painter(), pos2(row.min.x + 10.0, row.max.y + 6.0), Align2::LEFT_CENTER, reason, regular(11.5), theme.muted, 290.0);
            }
            if response.clicked() {
                app.preferences.set_slices_ahead(!is_on);
                app.ahead.allow(!is_on);
            }
            let row = line(3.0 + added).translate(vec2(0.0, below));
            let organizes = app.preferences.organizes();
            let response = app.click(ui, row, "organize switch");
            if response.hovered() {
                ui.painter().rect_filled(row, 4.0, theme.hover);
            }
            theme.text(ui.painter(), row.left_center() + vec2(10.0, 0.0), Align2::LEFT_CENTER, text("organize.switch"), regular(13.0), theme.text, 262.0);
            theme.switch(ui.painter(), pos2(row.max.x - 26.0, row.center().y), organizes, true);
            if response.clicked() {
                app.preferences.set_organizes(!organizes);
                app.desk.workspace_mut().set_organizes(!organizes);
            }
            let row = line(4.0 + added).translate(vec2(0.0, below));
            let response = app.click(ui, row, "open links").on_hover_text(slicer_links::text::text("menu.explain"));
            if response.hovered() {
                ui.painter().rect_filled(row, 4.0, theme.hover);
            }
            theme.text(ui.painter(), row.left_center() + vec2(10.0, 0.0), Align2::LEFT_CENTER, &slicer_links::text::text("menu.open_links"), regular(13.0), theme.text, 262.0);
            theme.switch(ui.painter(), pos2(row.max.x - 26.0, row.center().y), opens_links, true);
            if response.clicked() {
                app.flip_links_switch();
            }
            if let Some(note) = links_note {
                ui.painter().galley(pos2(row.min.x + 10.0, row.max.y), note, theme.muted);
            }
            if lines.is_empty() {
                return;
            }
            let mut y = row.max.y + noted + 6.0;
            ui.painter().line_segment([pos2(rect.min.x, y), pos2(rect.max.x, y)], Stroke::new(1.0, theme.line));
            y += 9.0;
            for (galley, is_strong) in lines {
                let height = galley.size().y;
                ui.painter().galley(pos2(row.min.x + 10.0, y), galley, if is_strong { theme.text } else { theme.muted });
                y += height + 5.0;
            }
            if let Some(page) = page
                && app.link(ui, pos2(row.min.x + 10.0, y + 3.0), "model page", &slicer_links::text::text("credit.find_page"))
            {
                app.open_page(&page);
                keep = false;
            }
        });
        keep
    }

    fn marked_menu(&mut self, ctx: &egui::Context, screen: Rect, at: Pos2, rows: &[(&'static str, &str)], marked: Option<&str>) -> Option<&'static str> {
        const LONGEST: usize = 14;
        const WIDTH: f32 = 154.0;
        let columns = rows.len().div_ceil(LONGEST).max(1);
        let lines = rows.len().div_ceil(columns);
        let size = vec2(columns as f32 * WIDTH + 10.0, lines as f32 * 30.0 + 10.0);
        let mut chosen = None;
        self.popup_frame(ctx, screen, at + vec2(4.0, 4.0), size, |app, ui, rect| {
            for (row, (name, label)) in rows.iter().enumerate() {
                let line = Rect::from_min_size(rect.min + vec2(5.0 + (row / lines) as f32 * WIDTH, 5.0 + (row % lines) as f32 * 30.0), vec2(WIDTH, 30.0));
                let response = app.click(ui, line, format!("menu {name}"));
                if response.hovered() {
                    ui.painter().rect_filled(line, 4.0, app.theme.hover);
                }
                app.theme.text(ui.painter(), line.left_center() + vec2(10.0, 0.0), Align2::LEFT_CENTER, label, regular(13.0), app.theme.text, line.width() - 16.0);
                if marked == Some(*name) {
                    ui.painter().circle_filled(line.right_center() - vec2(12.0, 0.0), 3.5, app.theme.accent);
                }
                if response.clicked() {
                    chosen = Some(*name);
                }
            }
        });
        chosen
    }

    fn roll_at(&self, place: usize) -> Option<Roll> {
        let view = self.tabs[self.active].view();
        view.rolls.get(view.places.get(place)?.slot?).cloned()
    }

    fn commit_price(&mut self, place: usize, text: &str, own: bool) {
        let Some(roll) = self.roll_at(place) else { return };
        let price = price::parse(text);
        let empty = text.trim().is_empty();
        let before = if own { self.desk.workspace().prices().own(&roll.kind, opaque(roll.color)) } else { self.desk.workspace().prices().normal(&roll.kind) };
        if price == before || (price.is_none() && (own || !empty)) {
            return;
        }
        let which = if own { own_price(&roll) } else { PriceFor::Material(roll.kind) };
        self.desk.set_price(which, price);
    }

    fn roll_popup(&mut self, ctx: &egui::Context, screen: Rect, shelf: Rect, place: usize, mut typed: String, mut own: bool) -> Option<Popup> {
        let view = self.tabs[self.active].view();
        let slot = view.places.get(place)?.slot;
        let used = slot.is_some_and(|slot| view.used.contains(&slot));
        let roll = self.roll_at(place);
        let columns = 9;
        let grid = FILAMENTS.len().div_ceil(columns) as f32 * 27.0;
        let above = if roll.is_some() { 134.0 } else { 40.0 };
        let below = if roll.is_some() && !used { 34.0 } else { 6.0 };
        let size = vec2(columns as f32 * 27.0 + 24.0, above + grid + 22.0 + below);
        let cell = self.ui.last_controls.iter().find(|(name, _, _)| *name == format!("roll {}", place + 1)).map_or(shelf, |c| c.1);
        let at = pos2(cell.center().x - size.x / 2.0, shelf.min.y - size.y - 6.0);
        let (mut keep, mut chosen, mut remove) = (true, None::<Rgb>, false);
        self.popup_frame(ctx, screen, at, size, |app, ui, rect| {
            let theme = app.theme;
            let left = rect.min.x + 14.0;
            let mut top = rect.min.y + 14.0;
            if let Some(roll) = &roll {
                let base = material(&roll.kind);
                theme.swatch(ui.painter(), pos2(left + 8.0, top + 8.0), 8.0, roll.color);
                theme.text(ui.painter(), pos2(left + 24.0, top), Align2::LEFT_TOP, color::name(roll.color), semibold(14.0), theme.text, 180.0);
                let question = if own { text("roll.own_question").to_owned() } else { fill("roll.default_question", &[("kind", &base)]) };
                theme.text(ui.painter(), pos2(left, top + 27.0), Align2::LEFT_TOP, &question, regular(13.0), theme.text, 220.0);
                let valid = price::parse(&typed);
                let wrong = valid.is_none() && !typed.trim().is_empty();
                let field = Rect::from_min_size(pos2(left, top + 48.0), vec2(118.0, 30.0));
                let id = Id::unique("price field");
                let focused = ui.memory(|m| m.has_focus(id));
                let edge = if wrong { Stroke::new(1.5, theme.warning) } else if focused { Stroke::new(1.5, theme.accent) } else { Stroke::new(1.0, theme.strong_line) };
                ui.painter().rect(field, 4.0, theme.raised, edge, StrokeKind::Inside);
                theme.text(ui.painter(), field.left_center() + vec2(9.0, 0.0), Align2::LEFT_CENTER, "$", semibold(14.0), theme.muted, 20.0);
                let inner = Rect::from_min_max(field.min + vec2(22.0, 2.0), field.max - vec2(4.0, 2.0));
                app.ui.controls.push(("price".into(), inner, CursorIcon::Text));
                let edit = egui::TextEdit::singleline(&mut typed).id(id).font(semibold(14.0)).frame(egui::Frame::NONE).align(Align2::LEFT_CENTER).char_limit(12);
                let response = ui.put(inner, edit);
                if app.ui.roll_focused != Some(place) {
                    app.ui.roll_focused = Some(place);
                    response.request_focus();
                    let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                    let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(typed.chars().count()));
                    state.cursor.set_char_range(Some(all));
                    state.store(ui.ctx(), id);
                }
                typed.retain(|c| c.is_ascii_digit() || c == ',' || c == '.');
                if response.lost_focus() && !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    app.commit_price(place, &typed, own);
                }
                if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !wrong {
                    keep = false;
                }
                if wrong {
                    theme.text(ui.painter(), field.right_center() + vec2(10.0, 0.0), Align2::LEFT_CENTER, text("roll.example"), regular(12.5), theme.warning, 120.0);
                }
                let link = if own { fill("roll.default_price", &[("kind", &base)]) } else { text("roll.own_price").to_owned() };
                if app.link(ui, pos2(left, top + 85.0), "price rule", &link) {
                    own = !own;
                    let default = app.desk.workspace().prices().normal(&roll.kind);
                    app.desk.set_price(own_price(roll), default.filter(|_| own));
                    typed = default.map(price::plain).unwrap_or_default();
                }
                top = rect.min.y + above;
                ui.painter().line_segment([pos2(rect.min.x, top - 10.0), pos2(rect.max.x, top - 10.0)], Stroke::new(1.0, theme.line));
            }
            let title = if roll.is_some() { text("roll.color_here").to_owned() } else { fill("roll.add_here", &[("kind", "PLA")]) };
            theme.text(ui.painter(), pos2(left, top), Align2::LEFT_TOP, &title, regular(12.5), theme.muted, 220.0);
            let mut named = None;
            for (index, (key, value)) in FILAMENTS.iter().enumerate() {
                let name = text(key);
                let center = pos2(left + 12.0 + (index % columns) as f32 * 27.0 - 2.0, top + 34.0 + (index / columns) as f32 * 27.0);
                let response = app.click(ui, Rect::from_center_size(center, vec2(26.0, 26.0)), format!("filament {key}"));
                if response.hovered() {
                    ui.painter().circle_stroke(center, 12.0, Stroke::new(1.5, theme.text));
                    named = Some(name);
                }
                theme.swatch(ui.painter(), center, 9.0, *value);
                if roll.as_ref().is_some_and(|r| r.color == *value) {
                    ui.painter().circle_stroke(center, 12.0, Stroke::new(2.0, theme.accent));
                }
                if response.clicked() {
                    chosen = Some(*value);
                }
            }
            if let Some(name) = named {
                theme.text(ui.painter(), pos2(rect.max.x - 14.0, top), Align2::RIGHT_TOP, name, medium(12.5), theme.text, 100.0);
            }
            if roll.is_some() && !used {
                remove = app.link(ui, pos2(left, rect.max.y - 28.0), "remove roll", text("roll.remove"));
            }
        });
        let tab = &self.tabs[self.active];
        let (document, view) = (self.document(), tab.view());
        let edit = match (chosen, slot) {
            (Some(color), Some(slot)) => Some((text("step.roll"), Some(edits::change_roll(view, slot, color)))),
            (Some(color), None) => Some((text("step.add_roll"), edits::add_roll(document, tab.plate, view, place, color))),
            (None, Some(slot)) if remove => Some((text("step.remove_roll"), Some(edits::remove_roll(view, slot)))),
            _ => None,
        };
        if let Some((step, command)) = edit {
            if chosen.is_none() || chosen != roll.as_ref().map(|roll| roll.color) {
                self.run(step, command.into_iter().collect(), None);
            }
            keep = false;
        }
        if !keep {
            ctx.memory_mut(|m| m.surrender_focus(Id::unique("price field")));
        }
        keep.then_some(Popup::Roll { place, text: typed, own })
    }
}

#[cfg(test)]
mod tests {
    use super::first_number;

    #[test]
    fn units_are_read_with_or_without_a_space() {
        assert_eq!(["12 units", "12個", " 7", "x 3", "none"].map(first_number), [Some(12), Some(12), Some(7), Some(3), None]);
    }
}
