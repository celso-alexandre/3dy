use std::sync::Arc;

use eframe::egui::{self, Align2, Color32, CursorIcon, Id, Painter, Pos2, Rect, Stroke, StrokeKind, Ui, pos2, vec2};
use slicer_editor::Section;
use slicer_model::SettingValue;

use crate::app::App;
use crate::settings::{self, Editing, Entry};
use crate::text::{count, fill, text};
use crate::theme::{Icon, Theme, inset, medium, regular, semibold};
use crate::workbench::{Field, Popup};

pub const WIDTH: f32 = 344.0;
const MARGIN: f32 = 16.0;
const ROW: f32 = 54.0;
const FIRST: [&str; 6] = ["enable_support", "support_on_build_plate_only", "brim_type", "brim_width", "sparse_infill_density", "wall_loops"];

#[derive(Default)]
pub struct Drawer {
    query: String,
    apart: Option<String>,
    known: Option<(String, u64, usize, Arc<Vec<Entry>>)>,
}

#[derive(Clone, Copy)]
enum Drawing {
    Supports(u8),
    Brim(u8),
    Infill(f32),
    Walls(u32),
}

struct Tile {
    name: &'static str,
    label: &'static str,
    drawing: Drawing,
    values: &'static [(&'static str, &'static str)],
}

const SUPPORTS: [Tile; 3] = [
    Tile { name: "supports none", label: "settings.supports_none", drawing: Drawing::Supports(0), values: &[("enable_support", "0")] },
    Tile {
        name: "supports all",
        label: "settings.supports_all",
        drawing: Drawing::Supports(1),
        values: &[("enable_support", "1"), ("support_on_build_plate_only", "0")],
    },
    Tile {
        name: "supports plate",
        label: "settings.supports_plate",
        drawing: Drawing::Supports(2),
        values: &[("enable_support", "1"), ("support_on_build_plate_only", "1")],
    },
];
const BRIMS: [Tile; 3] = [
    Tile { name: "brim none", label: "settings.brim_none", drawing: Drawing::Brim(0), values: &[("brim_type", "no_brim")] },
    Tile { name: "brim automatic", label: "settings.brim_automatic", drawing: Drawing::Brim(1), values: &[("brim_type", "auto_brim")] },
    Tile { name: "brim always", label: "settings.brim_always", drawing: Drawing::Brim(2), values: &[("brim_type", "outer_only")] },
];

fn draw(theme: &Theme, painter: &Painter, rect: Rect, drawing: Drawing) {
    let line = Stroke::new(1.5, theme.text.gamma_multiply(0.8));
    let thin = Stroke::new(1.2, theme.accent);
    let body = theme.strong_line.gamma_multiply(0.45);
    let point = |x: f32, y: f32| pos2(rect.min.x + rect.width() * x, rect.min.y + rect.height() * y);
    match drawing {
        Drawing::Supports(kind) => {
            painter.line_segment([point(0.08, 0.94), point(0.92, 0.94)], line);
            let shape = [(0.40, 0.94), (0.40, 0.34), (0.12, 0.34), (0.12, 0.12), (0.88, 0.12), (0.88, 0.34), (0.60, 0.34), (0.60, 0.72), (0.84, 0.72), (0.84, 0.94)];
            painter.rect_filled(Rect::from_min_max(point(0.12, 0.12), point(0.88, 0.34)), 0.0, body);
            painter.rect_filled(Rect::from_min_max(point(0.40, 0.34), point(0.60, 0.94)), 0.0, body);
            painter.rect_filled(Rect::from_min_max(point(0.60, 0.72), point(0.84, 0.94)), 0.0, body);
            painter.add(egui::Shape::closed_line(shape.map(|(x, y)| point(x, y)).to_vec(), line));
            if kind > 0 {
                for x in (0..4).map(|step| 0.16 + step as f32 * 0.065) {
                    painter.line_segment([point(x, 0.38), point(x, 0.92)], thin);
                }
            }
            if kind == 1 {
                for x in (0..4).map(|step| 0.65 + step as f32 * 0.055) {
                    painter.line_segment([point(x, 0.38), point(x, 0.70)], thin);
                }
            }
        }
        Drawing::Brim(kind) => {
            let block = Rect::from_min_max(point(0.30, 0.16), point(0.70, 0.90));
            painter.line_segment([point(0.05, 0.94), point(0.95, 0.94)], line);
            painter.rect(block, 0.0, body, line, StrokeKind::Inside);
            let brim = [Rect::from_min_max(point(0.12, 0.84), point(0.30, 0.92)), Rect::from_min_max(point(0.70, 0.84), point(0.88, 0.92))];
            for brim in brim.into_iter().filter(|_| kind > 0) {
                painter.rect(brim, 0.0, if kind == 2 { theme.accent } else { Color32::TRANSPARENT }, thin, StrokeKind::Inside);
            }
        }
        Drawing::Infill(percent) => {
            painter.rect(rect, 2.0, theme.raised, line, StrokeKind::Inside);
            let inside = painter.with_clip_rect(rect.shrink(1.5));
            if percent >= 99.5 {
                inside.rect_filled(rect, 2.0, theme.accent);
            } else if percent > 0.0 {
                let gap = (200.0 / percent).max(2.4);
                let lines = (2.0 * rect.width() / gap) as usize + 1;
                for step in 0..lines {
                    let shift = step as f32 * gap;
                    inside.line_segment([rect.left_top() + vec2(shift, 0.0), rect.left_top() + vec2(0.0, shift)], thin);
                    inside.line_segment([rect.right_top() + vec2(-shift, 0.0), rect.right_top() + vec2(0.0, shift)], thin);
                }
            }
        }
        Drawing::Walls(walls) => {
            painter.rect(rect, 2.0, theme.raised, Stroke::NONE, StrokeKind::Inside);
            for wall in 0..walls.min(7) {
                painter.rect_stroke(rect.shrink(1.0 + wall as f32 * 3.4), 1.0, Stroke::new(2.0, theme.accent), StrokeKind::Inside);
            }
        }
    }
}

fn number(text: &str) -> Option<f64> {
    text.trim_end_matches('%').trim().parse().ok()
}

fn identity(entry: &Entry) -> String {
    match entry.section {
        Section::Process => entry.key.clone(),
        Section::Printer => format!("printer/{}", entry.key),
        Section::Filament(slot) => format!("roll {}/{}", slot.0 + 1, entry.key),
    }
}

impl Drawer {
    pub fn searching(words: &str) -> Self {
        Self { query: words.to_owned(), ..Self::default() }
    }
}

impl App {
    fn process_value(&self, key: &str) -> Option<String> {
        settings::process_value(self.document(), self.tabs[self.active].plate, key)
    }

    fn change_settings(&mut self, section: Section, values: Vec<(String, SettingValue)>) {
        let plate = self.tabs[self.active].view().id.clone();
        if let Some(command) = settings::change(&plate, self.document(), section, values) {
            self.run(text("step.settings"), vec![command], None);
        }
    }

    pub fn set_entry(&mut self, entry: &Entry, typed: &str) {
        match settings::typed(entry, typed) {
            Some(value) => {
                let is_apart = self.ui.drawer.as_ref().is_some_and(|drawer| drawer.apart.as_deref() == Some(&entry.key));
                let entries = self.entries();
                let alike = entries.iter().filter(|other| other.key == entry.key && (other.section == entry.section || !is_apart && matches!(entry.section, Section::Filament(_)) && matches!(other.section, Section::Filament(_))));
                let plate = self.tabs[self.active].view().id.clone();
                let commands = alike.filter_map(|other| settings::change(&plate, self.document(), other.section, vec![(entry.key.clone(), value.clone())])).collect();
                self.run(text("step.settings"), commands, None);
            }
            None => {
                let number = |value: f64| slicer_language::decimal(&value.to_string());
                self.ui.notice = Some(match settings::limits(&entry.key) {
                    Some((least, most)) => fill("settings.limits", &[("least", &number(least)), ("most", &number(most))]),
                    None => text("settings.wrong").to_owned(),
                });
            }
        }
    }

    fn entries(&mut self) -> Arc<Vec<Entry>> {
        let tab = &self.tabs[self.active];
        let (id, revision, plate) = (tab.id.clone(), tab.geometry_key, tab.plate);
        let known = self.ui.drawer.as_ref().and_then(|drawer| drawer.known.as_ref());
        if let Some((known_id, known_revision, known_plate, entries)) = known
            && (known_id, *known_revision, *known_plate) == (&id, revision, plate)
        {
            return Arc::clone(entries);
        }
        let entries = Arc::new(settings::entries(self.document(), plate));
        if let Some(drawer) = &mut self.ui.drawer {
            drawer.known = Some((id, revision, plate, Arc::clone(&entries)));
        }
        entries
    }

    pub fn settings_drawer(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme;
        ui.painter().rect_filled(rect, 0.0, theme.panel);
        let tab = &self.tabs[self.active];
        let title = fill("settings.title", &[("plate", &tab.label(tab.plate))]);
        theme.text(ui.painter(), rect.min + vec2(MARGIN, 14.0), Align2::LEFT_TOP, &title, semibold(14.5), theme.text, WIDTH - 60.0);
        if self.icon_button(ui, pos2(rect.max.x - 22.0, rect.min.y + 22.0), 13.0, "drawer close", Icon::Close, true).clicked() {
            self.ui.drawer = None;
            return;
        }
        let field = Rect::from_min_size(rect.min + vec2(MARGIN, 42.0), vec2(WIDTH - 2.0 * MARGIN, 32.0));
        let id = Id::unique("setting search");
        let focused = ui.memory(|memory| memory.has_focus(id));
        ui.painter().rect(field, 4.0, theme.raised, Stroke::new(1.0, if focused { theme.accent } else { theme.strong_line }), StrokeKind::Inside);
        let inner = inset(field, 9.0, 2.0);
        self.ui.controls.push(("setting search".into(), inner, CursorIcon::Text));
        let Some(drawer) = &mut self.ui.drawer else { return };
        let hint = egui::RichText::new(text("settings.search")).color(theme.muted);
        let edit = egui::TextEdit::singleline(&mut drawer.query).id(id).font(regular(13.0)).frame(egui::Frame::NONE).align(Align2::LEFT_CENTER).hint_text(hint);
        ui.put(inner, edit);
        let query = drawer.query.trim().to_owned();
        let entries = self.entries();
        let keys: Vec<&str> = entries.iter().map(|entry| entry.key.as_str()).collect();
        let plate_type = self.document().plates[self.tabs[self.active].plate].settings.plate_type.clone();
        let found = slicer_mcp::Knowledge::standard().rows(&query, &keys, &plate_type);
        let is_other = |entry: &Entry| {
            let is_first = entry.section == Section::Process && FIRST.contains(&entry.key.as_str());
            !is_first && (entry.section == Section::Process || entry.is_changed)
        };
        let is_shown = |places: &[usize]| places.iter().any(|place| (!query.is_empty() || is_other(&entries[*place])) && (entries[*place].name != entries[*place].key || entries[*place].is_changed));
        let clear = if query.is_empty() { usize::MAX } else { found.clear };
        let shown: Vec<(usize, Vec<usize>)> = found.rows.into_iter().enumerate().map(|(at, row)| (at, row.places)).filter(|(_, places)| is_shown(places)).collect();
        let list = Rect::from_min_max(pos2(rect.min.x, field.max.y + 8.0), rect.max);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(list).id_salt(("settings", query.is_empty())));
        child.set_clip_rect(list);
        egui::ScrollArea::vertical().auto_shrink(false).show(&mut child, |ui| {
            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
            if query.is_empty() {
                self.first_settings(ui, &entries);
            } else if shown.is_empty() {
                let (_, space) = ui.allocate_space(vec2(WIDTH, 60.0));
                theme.text(ui.painter(), space.center(), Align2::CENTER_CENTER, text("settings.none_found"), regular(13.0), theme.muted, WIDTH - 40.0);
            }
            let mut is_past = false;
            for (at, places) in shown {
                if at >= clear && !std::mem::replace(&mut is_past, true) {
                    let (_, space) = ui.allocate_space(vec2(WIDTH, 34.0));
                    theme.text(ui.painter(), space.min + vec2(MARGIN, 14.0), Align2::LEFT_TOP, text("settings.alike"), semibold(13.0), theme.muted, 200.0);
                }
                let own: Vec<&Entry> = places.iter().map(|place| &entries[*place]).collect();
                let is_apart = own.len() > 1 && self.ui.drawer.as_ref().is_some_and(|drawer| drawer.apart.as_deref() == Some(&own[0].key));
                let is_mixed = own.iter().any(|entry| entry.value != own[0].value);
                let (_, row) = ui.allocate_space(vec2(WIDTH, ROW));
                if ui.is_rect_visible(row) {
                    if is_mixed || is_apart {
                        self.mixed_row(ui, row, own[0], is_apart);
                    } else {
                        self.setting_row(ui, row, &own);
                    }
                }
                for entry in own.iter().filter(|_| is_apart) {
                    let (_, row) = ui.allocate_space(vec2(WIDTH, ROW));
                    if ui.is_rect_visible(row) {
                        self.setting_row(ui, row, &[entry]);
                    }
                }
            }
            ui.add_space(12.0);
        });
    }

    fn mixed_row(&mut self, ui: &mut Ui, row: Rect, entry: &Entry, is_apart: bool) {
        let theme = self.theme;
        let response = self.click(ui, row, format!("by roll {}", entry.key));
        if response.hovered() {
            ui.painter().rect_filled(row, 0.0, theme.hover);
        }
        theme.text(ui.painter(), row.left_center() + vec2(MARGIN, 0.0), Align2::LEFT_CENTER, &entry.name, regular(13.5), theme.text, WIDTH - 190.0);
        theme.text(ui.painter(), row.right_center() - vec2(MARGIN, 0.0), Align2::RIGHT_CENTER, text("settings.by_roll"), medium(12.5), theme.accent, 150.0);
        if response.clicked()
            && let Some(drawer) = &mut self.ui.drawer
        {
            drawer.apart = (!is_apart).then(|| entry.key.clone());
        }
    }

    fn heading(&mut self, ui: &mut Ui, label: &str, keys: &[&str], entries: &[Entry]) {
        let theme = self.theme;
        let (_, space) = ui.allocate_space(vec2(WIDTH, 32.0));
        let name = theme.text(ui.painter(), space.min + vec2(MARGIN, 11.0), Align2::LEFT_TOP, text(label), semibold(13.0), theme.text, 200.0);
        let changed: Vec<&Entry> = entries.iter().filter(|entry| entry.section == Section::Process && entry.is_changed && keys.contains(&entry.key.as_str())).collect();
        if changed.is_empty() {
            return;
        }
        ui.painter().circle_filled(name.right_center() + vec2(9.0, 0.0), 3.0, theme.accent);
        if !changed.iter().any(|entry| entry.can_reset) {
            theme.text(ui.painter(), space.right_top() + vec2(-MARGIN, 12.0), Align2::RIGHT_TOP, text("settings.unknown_normal"), regular(11.5), theme.muted, 170.0);
            return;
        }
        let width = ui.painter().layout_no_wrap(text("settings.back").into(), medium(12.5), theme.accent).size().x;
        if self.link(ui, space.right_top() + vec2(-MARGIN - width, 11.0), &format!("back {}", keys[0]), text("settings.back")) {
            let plate = self.tabs[self.active].view().id.clone();
            let changed: Vec<Entry> = changed.into_iter().cloned().collect();
            let (commands, _) = settings::put_back(&plate, &changed);
            self.run(text("step.settings_back"), commands, None);
        }
    }

    fn tiles(&mut self, ui: &mut Ui, tiles: &'static [Tile; 3]) {
        let theme = self.theme;
        let (_, space) = ui.allocate_space(vec2(WIDTH, 92.0));
        let width = (WIDTH - 2.0 * MARGIN - 16.0) / 3.0;
        for (position, tile) in tiles.iter().enumerate() {
            let cell = Rect::from_min_size(space.min + vec2(MARGIN + position as f32 * (width + 8.0), 0.0), vec2(width, 86.0));
            let selected = tile.values.iter().all(|(key, value)| self.process_value(key).as_deref() == Some(*value));
            let response = self.click(ui, cell, tile.name);
            let edge = if selected { Stroke::new(2.0, theme.accent) } else { Stroke::new(1.0, if response.hovered() { theme.strong_line } else { theme.line }) };
            ui.painter().rect(cell, 5.0, if selected || response.hovered() { theme.raised } else { theme.panel }, edge, StrokeKind::Inside);
            draw(&theme, ui.painter(), Rect::from_center_size(pos2(cell.center().x, cell.min.y + 34.0), vec2(58.0, 44.0)), tile.drawing);
            let ink = if selected { theme.text } else { theme.muted };
            theme.text(ui.painter(), pos2(cell.center().x, cell.max.y - 13.0), Align2::CENTER_CENTER, text(tile.label), medium(11.5), ink, width - 6.0);
            if response.clicked() && !selected {
                let values = tile.values.iter().map(|(key, value)| ((*key).to_owned(), SettingValue::One((*value).to_owned()))).collect();
                self.change_settings(Section::Process, values);
            }
        }
    }

    fn stepper(&mut self, ui: &mut Ui, key: &str, unit: &str, step: f64, range: (f64, f64), drawing: Option<fn(f64) -> Drawing>) {
        let Some(current) = self.process_value(key) else { return };
        let (value, theme) = (number(&current), self.theme);
        let (_, space) = ui.allocate_space(vec2(WIDTH, if drawing.is_some() { 58.0 } else { 36.0 }));
        let mut x = space.min.x + MARGIN;
        if let Some(drawing) = drawing {
            let picture = Rect::from_min_size(pos2(x, space.min.y + 1.0), vec2(50.0, 50.0));
            draw(&theme, ui.painter(), picture, drawing(value.unwrap_or(0.0)));
            x += 66.0;
        }
        let middle = space.min.y + if drawing.is_some() { 26.0 } else { 15.0 };
        let mut wanted = None;
        let stepped = |value: f64, up: bool| if up { ((value / step + 1e-6).floor() + 1.0) * step } else { ((value / step - 1e-6).ceil() - 1.0) * step };
        for (name, center, icon, up) in [("less", x + 14.0, Icon::Minus, false), ("more", x + 126.0, Icon::Plus, true)] {
            let next = value.map(|value| stepped(value, up).clamp(range.0, range.1)).filter(|next| Some(*next) != value);
            if self.icon_button(ui, pos2(center, middle), 12.0, &format!("{name} {key}"), icon, next.is_some()).clicked() {
                wanted = next.map(|next| next.to_string());
            }
        }
        let place = Rect::from_center_size(pos2(x + 70.0, middle), vec2(78.0, 28.0));
        let shown = format!("{}{unit}", slicer_language::decimal(current.trim_end_matches('%')));
        if let Some(typed) = self.field(ui, place, Field::Setting(key.to_owned()), &shown, semibold(13.5), egui::Align::Center) {
            wanted = Some(typed.trim().trim_end_matches(unit.trim()).trim().to_owned());
        }
        if let Some(wanted) = wanted {
            let entry = self.entries().iter().find(|entry| entry.section == Section::Process && entry.key == key).cloned();
            entry.into_iter().for_each(|entry| self.set_entry(&entry, &wanted));
        }
    }

    fn first_settings(&mut self, ui: &mut Ui, entries: &[Entry]) {
        let theme = self.theme;
        self.heading(ui, "settings.supports", &FIRST[..2], entries);
        self.tiles(ui, &SUPPORTS);
        self.heading(ui, "settings.brim", &FIRST[2..4], entries);
        self.tiles(ui, &BRIMS);
        if self.process_value("brim_type").is_some_and(|kind| kind != "no_brim" && kind != "auto_brim") {
            self.stepper(ui, "brim_width", " mm", 1.0, (0.0, 100.0), None);
        }
        self.heading(ui, "settings.infill", &FIRST[4..5], entries);
        self.stepper(ui, "sparse_infill_density", "%", 5.0, (0.0, 100.0), Some(|value| Drawing::Infill(value as f32)));
        self.heading(ui, "settings.walls", &FIRST[5..], entries);
        self.stepper(ui, "wall_loops", "", 1.0, (0.0, 50.0), Some(|value| Drawing::Walls(value.max(0.0) as u32)));
        let (_, space) = ui.allocate_space(vec2(WIDTH, 44.0));
        ui.painter().line_segment([space.left_top() + vec2(MARGIN, 6.0), space.right_top() + vec2(-MARGIN, 6.0)], Stroke::new(1.0, theme.line));
        theme.text(ui.painter(), space.min + vec2(MARGIN, 20.0), Align2::LEFT_TOP, text("settings.others"), semibold(13.0), theme.text, 160.0);
        if !entries.iter().any(|entry| entry.is_changed && entry.can_reset) {
            return;
        }
        let width = ui.painter().layout_no_wrap(text("settings.all_back").into(), medium(12.5), theme.accent).size().x;
        if self.link(ui, space.right_top() + vec2(-MARGIN - width, 20.0), "all back", text("settings.all_back")) {
            let plate = self.tabs[self.active].view().id.clone();
            let (commands, left) = settings::put_back(&plate, entries);
            if self.run(text("step.settings_back"), commands, None) && left > 0 {
                self.ui.notice = Some(count("settings.left", left));
            }
        }
    }

    fn setting_row(&mut self, ui: &mut Ui, row: Rect, own: &[&Entry]) {
        let entry = own[0];
        let (theme, name) = (self.theme, identity(entry));
        ui.painter().line_segment([row.left_bottom() + vec2(MARGIN, 0.0), row.right_bottom() - vec2(MARGIN, 0.0)], Stroke::new(1.0, theme.line));
        let control = Rect::from_min_max(pos2(row.max.x - 148.0, row.min.y + 9.0), pos2(row.max.x - 40.0, row.max.y - 9.0));
        let left = row.min.x + MARGIN;
        if entry.is_changed {
            ui.painter().circle_filled(pos2(left - 8.0, row.min.y + 16.0), 3.0, theme.accent);
        }
        let width = control.min.x - left - 8.0;
        let marked = self.showing.value_before(&self.tabs[self.active].view().id, &entry.key).map(|(before, strength)| (before.to_owned(), strength));
        let control = if marked.is_some() { control.translate(vec2(0.0, -7.0)) } else { control };
        if let Some((before, strength)) = &marked {
            ui.painter().rect_filled(row, 0.0, theme.claude.gamma_multiply(0.2 * strength));
            if !before.is_empty() {
                let words = fill("claude.was", &[("before", &settings::unit_words(entry, before))]);
                theme.text(ui.painter(), pos2(control.center().x, row.max.y - 9.0), Align2::CENTER_CENTER, &words, medium(12.0), theme.muted, control.width() + 30.0);
            }
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(60));
        }
        let place = settings::section_words(self.document(), self.tabs[self.active].plate, entry.section);
        let top = if place.is_none() && (!entry.is_changed || entry.can_reset) { 15.0 } else { 7.0 };
        let font = if entry.is_changed { semibold(13.5) } else { regular(13.5) };
        let natural = ui.painter().layout_no_wrap(entry.name.clone(), font.clone(), theme.text).size().x;
        let is_long = natural > width;
        let words = if is_long {
            let mut job = egui::text::LayoutJob::simple(entry.name.clone(), font, theme.text, width);
            job.wrap.max_rows = 2;
            let galley = ui.painter().layout_job(job);
            let at = pos2(left, row.center().y - galley.size().y / 2.0);
            let own = Rect::from_min_size(at, galley.size());
            ui.painter().galley(at, galley, theme.text);
            own
        } else {
            theme.text(ui.painter(), pos2(left, row.min.y + top + 2.0), Align2::LEFT_TOP, &entry.name, font, theme.text, width)
        };
        let below = match (place, entry.is_changed && !entry.can_reset) {
            (_, true) => text("settings.unknown_normal").to_owned(),
            (Some(_), false) if own.len() > 1 => text("settings.all_rolls").to_owned(),
            (Some(place), false) => place,
            (None, false) => String::new(),
        };
        if !is_long {
            theme.text(ui.painter(), pos2(left, row.min.y + 29.0), Align2::LEFT_TOP, &below, regular(12.0), theme.muted, width);
        }
        let hover = Rect::from_min_max(words.min, pos2(control.min.x - 8.0, row.max.y));
        ui.interact(hover, Id::unique(("setting name", &name)), egui::Sense::hover()).on_hover_text(format!("{}\n{}", entry.name, entry.key));
        if let Some(reason) = settings::no_effect(self.document(), self.tabs[self.active].plate, &entry.key) {
            let own = self.document().plates.get(self.tabs[self.active].plate).and_then(|plate| plate.machine.clone());
            let printer = self.machines.iter().find(|machine| Some(&machine.id) == own.as_ref()).map(|machine| machine.name.clone()).unwrap_or_default();
            let whole = Rect::from_min_max(row.min, pos2(row.max.x, row.max.y - 1.0));
            let response = self.click(ui, whole, format!("why {name}"));
            ui.painter().rect_filled(whole, 0.0, if response.hovered() { theme.hover } else { theme.panel });
            theme.text(ui.painter(), pos2(left, row.min.y + 8.0), Align2::LEFT_TOP, &entry.name, regular(13.0), theme.muted, width);
            theme.text(ui.painter(), pos2(left, row.min.y + 26.0), Align2::LEFT_TOP, &slicer_profiles::WithoutEffect::label(&printer), medium(12.0), theme.warning, width);
            theme.switch(ui.painter(), pos2(control.max.x - 20.0, control.center().y), false, false);
            if response.clicked() {
                self.ui.why = if self.ui.why.as_ref() == Some(&name) { None } else { Some(name.clone()) };
            } else if ui.input(|input| input.pointer.any_pressed()) && !response.hovered() && self.ui.why.as_ref() == Some(&name) {
                self.ui.why = None;
            }
            if self.ui.why.as_ref() == Some(&name) {
                let words = reason.words(&printer, &crate::notices::setting_words);
                let galley = ui.painter().layout(words, regular(13.0), theme.text, whole.width() - 40.0);
                let card = Rect::from_min_size(pos2(whole.min.x + 8.0, whole.max.y - 2.0), vec2(whole.width() - 16.0, galley.size().y + 22.0));
                egui::Area::new(Id::unique("why card")).order(egui::Order::Foreground).fixed_pos(card.min).constrain(true).show(ui.ctx(), |ui| {
                    let card = ui.allocate_exact_size(card.size(), egui::Sense::hover()).0;
                    theme.popup(ui.painter(), card);
                    ui.painter().galley(card.min + vec2(12.0, 11.0), galley, theme.text);
                });
            }
            return;
        }
        match settings::editing(entry) {
            Editing::Switch(is_on) => {
                let track = Rect::from_center_size(pos2(control.max.x - 20.0, control.center().y), vec2(38.0, 21.0));
                let response = self.click(ui, track, format!("set {name}"));
                let surface = if is_on { theme.accent } else { theme.strong_line };
                ui.painter().rect_filled(track, 10.5, if response.hovered() { surface.gamma_multiply(0.85) } else { surface });
                let x = if is_on { track.max.x - 10.5 } else { track.min.x + 10.5 };
                ui.painter().circle_filled(pos2(x, track.center().y), 7.5, if is_on { theme.on_accent } else { Color32::WHITE });
                if response.clicked() {
                    self.set_entry(entry, if is_on { "0" } else { "1" });
                }
            }
            Editing::Options(options) => {
                let options = options.iter().map(|(value, label)| ((*value).to_owned(), (*label).to_owned())).collect();
                self.choice(ui, control, entry, &settings::shown(entry), options);
            }
            Editing::Roll => {
                let rolls = &self.tabs[self.active].view().rolls;
                let mut options = vec![("0".to_owned(), text("notice.piece_color").to_owned())];
                options.extend(rolls.iter().enumerate().map(|(slot, roll)| ((slot + 1).to_string(), format!("{} {}", crate::color::name(roll.color), roll.kind))));
                let value = slicer_view::scene::first(&entry.value);
                let shown = options.iter().find(|(number, _)| number == value).map_or_else(String::new, |(_, label)| label.clone());
                self.choice(ui, control, entry, &shown, options);
            }
            Editing::Text => {
                let field = Field::Setting(name.clone());
                let unit = settings::unit(entry);
                let shown = if unit.is_empty() { settings::shown(entry) } else { format!("{} {unit}", settings::shown(entry)) };
                if let Some(typed) = self.field(ui, control, field, &shown, medium(13.0), egui::Align::Center) {
                    self.set_entry(entry, typed.trim().trim_end_matches(unit).trim());
                }
            }
            Editing::TooLong => {
                theme.text(ui.painter(), control.center(), Align2::CENTER_CENTER, text("settings.long"), regular(12.5), theme.muted, control.width());
            }
        }
        if entry.is_changed && entry.can_reset {
            let back = self.icon_button(ui, pos2(row.max.x - 22.0, row.center().y), 12.0, &format!("back {name}"), Icon::Undo, true);
            if back.on_hover_text(text("settings.back")).clicked() {
                let plate = self.tabs[self.active].view().id.clone();
                let entries: Vec<Entry> = own.iter().map(|entry| (*entry).clone()).collect();
                let (commands, _) = settings::put_back(&plate, &entries);
                self.run(text("step.settings_back"), commands, None);
            }
        }
    }

    fn choice(&mut self, ui: &mut Ui, rect: Rect, entry: &Entry, shown: &str, options: Vec<(String, String)>) {
        let theme = self.theme;
        let response = self.click(ui, rect, format!("set {}", identity(entry)));
        ui.painter().rect(rect, 4.0, if response.hovered() { theme.hover } else { theme.raised }, Stroke::new(1.0, theme.line), StrokeKind::Inside);
        theme.text(ui.painter(), rect.center(), Align2::CENTER_CENTER, shown, medium(12.5), theme.text, rect.width() - 10.0);
        if response.clicked() {
            self.show_popup(Popup::Options { at: rect.left_bottom(), entry: Box::new(entry.clone()), options });
        }
    }

    pub fn options_menu(&mut self, ctx: &egui::Context, screen: Rect, at: Pos2, options: &[(String, String)]) -> Option<String> {
        const LINE: f32 = 28.0;
        let height = (options.len() as f32 * LINE + 10.0).min(320.0);
        let size = vec2(230.0, height);
        let mut chosen = None;
        self.popup_frame(ctx, screen, at + vec2(108.0 - size.x, 4.0), size, |app, ui, rect| {
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink(5.0)));
            child.set_clip_rect(rect.shrink(5.0));
            egui::ScrollArea::vertical().auto_shrink(false).show(&mut child, |ui| {
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                for (value, label) in options {
                    let (_, line) = ui.allocate_space(vec2(size.x - 10.0, LINE));
                    let response = app.click(ui, line, format!("option {value}"));
                    if response.hovered() {
                        ui.painter().rect_filled(line, 4.0, app.theme.hover);
                    }
                    app.theme.text(ui.painter(), line.left_center() + vec2(10.0, 0.0), Align2::LEFT_CENTER, label, regular(13.0), app.theme.text, line.width() - 16.0);
                    if response.clicked() {
                        chosen = Some(value.clone());
                    }
                }
            });
        });
        chosen
    }
}
