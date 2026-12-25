use std::collections::BTreeSet;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

use eframe::egui::{self, Align2, Color32, Id, Order, Pos2, Rect, Stroke, StrokeKind, Ui, pos2, vec2};
use slicer_printers::{Phase, Reason, Stored, StoredFile};

use crate::app::App;
use crate::text::{count, fill, text};
use crate::theme::{Icon, Theme, medium, regular, semibold};

const MARGIN: f32 = 18.0;
const GAP: f32 = 14.0;
const LEAST_WIDTH: f32 = 190.0;
const HEADER: f32 = 48.0;
const LARGEST_PICTURE: u64 = 16 << 20;
const MOST_ASKED: usize = 4;

pub struct Shelf {
    printer: String,
    chosen: BTreeSet<Stored>,
    asks: Option<Vec<Stored>>,
    is_asked: bool,
}

pub fn picture_of(file: &mut File) -> Option<egui::ColorImage> {
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(0)).ok()?;
    file.take(LARGEST_PICTURE).read_to_end(&mut bytes).ok()?;
    crate::start::decode(&bytes)
}

fn size(bytes: u64) -> String {
    if bytes < 950_000 {
        return fill("stored.kilobytes", &[("size", &(bytes / 1000).max(1).to_string())]);
    }
    fill("stored.megabytes", &[("size", &format!("{:.0}", bytes as f64 / 1e6))])
}

fn day(seconds: u64) -> String {
    let days = (seconds / 86_400) as i64 + 719_468;
    let era = days / 146_097;
    let of_era = days - era * 146_097;
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let shifted = (5 * of_year + 2) / 153;
    let (day, month) = (of_year - (153 * shifted + 2) / 5 + 1, if shifted < 10 { shifted + 3 } else { shifted - 9 });
    format!("{day:02}/{month:02}")
}

fn shown_name(name: &str) -> &str {
    let base = [".gcode.3mf", ".gcode", ".3mf"].into_iter().find_map(|ending| name.strip_suffix(ending)).unwrap_or(name);
    base.rsplit_once("_3dy").map_or(base, |(stem, _)| stem)
}

fn sum(files: &[&StoredFile]) -> u64 {
    files.iter().filter_map(|file| file.bytes).sum()
}

impl App {
    pub fn show_stored(&mut self, printer: &str) {
        self.leave_painting();
        self.leave_shaping();
        self.ui.close();
        self.direct.shelf = Some(Shelf { printer: printer.to_owned(), chosen: BTreeSet::new(), asks: None, is_asked: false });
    }

    pub fn stored_screen(&mut self, ui: &mut Ui, body: Rect) {
        let theme = self.theme;
        ui.painter().rect_filled(body, 0.0, theme.canvas_color());
        let Some(mut shelf) = self.direct.shelf.take() else { return };
        let Some(at) = self.direct.own.iter().position(|own| own.printer.id == shelf.printer) else { return };
        if !shelf.is_asked && self.direct.own[at].is_here() {
            shelf.is_asked = true;
            let own = &mut self.direct.own[at];
            own.files_refused = None;
            if let Some(following) = own.following() {
                let _ = following.list_files();
            }
        }
        let own = &self.direct.own[at];
        let (name, list, refused, deleting, is_here) = (own.printer.name.clone(), own.files.clone(), own.files_refused.clone(), own.deleting, own.is_here());
        let is_locked = !matches!(own.phase(), Phase::Idle | Phase::Finished | Phase::Failed);
        let printing = own.seen_file().filter(|_| own.is_printing());
        let mut files = list.as_ref().map(|list| list.files.clone()).unwrap_or_default();
        files.sort_by_key(|file| std::cmp::Reverse(file.changed));
        shelf.chosen.retain(|chosen| files.iter().any(|file| file.file == *chosen));

        let header = Rect::from_min_size(body.min, vec2(body.width(), HEADER));
        ui.painter().rect_filled(header, 0.0, theme.panel);
        ui.painter().line_segment([header.left_bottom(), header.right_bottom()], Stroke::new(1.0, theme.line));
        let middle = header.center().y;
        let is_over = self.icon_button(ui, pos2(header.min.x + 22.0, middle), 13.0, "files back", Icon::Back, true).clicked() || shelf.asks.is_none() && ui.input(|input| input.key_pressed(egui::Key::Escape));
        let title = theme.text(ui.painter(), pos2(header.min.x + 44.0, middle), Align2::LEFT_CENTER, &fill("stored.title", &[("printer", &name)]), semibold(15.0), theme.text, 420.0);
        if let Some(free) = list.as_ref().and_then(|list| list.free) {
            theme.text(ui.painter(), pos2(title.max.x + 20.0, middle), Align2::LEFT_CENTER, &fill("stored.free", &[("size", &size(free))]), regular(12.5), theme.muted, 200.0);
        }
        let mut right = header.max.x - MARGIN;
        let picked: Vec<&StoredFile> = files.iter().filter(|file| shelf.chosen.contains(&file.file)).collect();
        if let Some((done, of)) = deleting {
            let words = fill("stored.deleting", &[("done", &done.to_string()), ("of", &of.to_string())]);
            let stop = Rect::from_min_max(pos2(right - 110.0, middle - 16.0), pos2(right, middle + 16.0));
            if self.button(ui, stop, "stop deleting", text("stored.stop"), false)
                && let Some(following) = self.direct.own[at].following()
            {
                let _ = following.stop_deleting();
            }
            theme.text(ui.painter(), pos2(stop.min.x - 14.0, middle), Align2::RIGHT_CENTER, &words, medium(13.5), theme.text, 300.0);
        } else if is_locked && !files.is_empty() {
            let words = text(if printing.is_some() { "stored.only_look" } else { "stored.unknown_state" });
            theme.text(ui.painter(), pos2(right, middle), Align2::RIGHT_CENTER, words, medium(13.5), theme.warning, 420.0);
        } else if !files.is_empty() && is_here {
            let all: Vec<&StoredFile> = files.iter().collect();
            let (label, asked) = if picked.is_empty() {
                (text("stored.delete_all").to_owned(), all)
            } else {
                (fill("stored.delete_some", &[("files", &count("stored.file", picked.len())), ("size", &size(sum(&picked)))]), picked.clone())
            };
            let width = ui.painter().layout_no_wrap(label.clone(), semibold(13.5), theme.text).size().x + 30.0;
            let button = Rect::from_min_max(pos2(right - width, middle - 16.0), pos2(right, middle + 16.0));
            right = button.min.x - 10.0;
            if self.button(ui, button, "delete files", &label, false) {
                shelf.asks = Some(asked.iter().map(|file| file.file.clone()).collect());
            }
            if !picked.is_empty() && self.button(ui, Rect::from_min_max(pos2(right - 110.0, middle - 16.0), pos2(right, middle + 16.0)), "choose none", text("stored.choose_none"), false) {
                shelf.chosen.clear();
            }
        }

        let area = Rect::from_min_max(pos2(body.min.x, header.max.y), body.max);
        if files.is_empty() {
            self.no_files(ui, area, &mut shelf, refused.as_ref(), list.is_some(), is_here);
        } else {
            self.file_cards(ui, area, at, &files, &mut shelf, printing.as_deref(), is_locked || deleting.is_some());
        }
        if let Some(asked) = shelf.asks.take() {
            shelf.asks = self.ask_to_delete(ui.ctx(), body, at, &files, asked, &mut shelf.chosen);
        } else if let Some(deleted) = self.direct.own[at].deleted.clone() {
            let all = deleted.gone.len() + deleted.kept.len() + deleted.unknown.len();
            if deleted.gone.len() == all {
                self.direct.own[at].deleted = None;
                self.ui.notice = Some(count("stored.gone", all));
            } else {
                let title = fill("stored.some_gone", &[("gone", &deleted.gone.len().to_string()), ("all", &all.to_string())]);
                let mut words: Vec<String> = deleted.ended.iter().map(Reason::words).collect();
                if !deleted.unknown.is_empty() {
                    words.push(count("stored.unknown", deleted.unknown.len()));
                }
                words.push(count("stored.stayed", deleted.kept.len()));
                if self.files_question(ui.ctx(), body, &title, &words.join(" "), &[("files done", text("direct.done"), false)]).is_some() {
                    self.direct.own[at].deleted = None;
                }
            }
        }
        self.notice_bubble(ui, area);
        if !is_over {
            self.direct.shelf = Some(shelf);
        }
    }

    fn no_files(&mut self, ui: &Ui, area: Rect, shelf: &mut Shelf, refused: Option<&Reason>, is_known: bool, is_here: bool) {
        let theme = self.theme;
        let words = match refused {
            Some(reason) => reason.words(),
            None if is_known => text("stored.none").to_owned(),
            None if is_here => text("stored.reading").to_owned(),
            None => text("direct.away_long").to_owned(),
        };
        let galley = ui.painter().layout(words, semibold(17.0), theme.text, area.width() * 0.7);
        ui.painter().galley(area.center() - galley.size() / 2.0 - vec2(0.0, 20.0), galley, theme.text);
        if (refused.is_some() || !is_here) && self.button(ui, Rect::from_center_size(area.center() + vec2(0.0, 32.0), vec2(150.0, 36.0)), "files again", text("direct.again"), false) {
            shelf.is_asked = false;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn file_cards(&mut self, ui: &mut Ui, area: Rect, at: usize, files: &[StoredFile], shelf: &mut Shelf, printing: Option<&str>, is_locked: bool) {
        let theme = self.theme;
        let inner = area.width() - 2.0 * MARGIN;
        let columns = (((inner + GAP) / (LEAST_WIDTH + GAP)) as usize).max(1);
        let width = (inner + GAP) / columns as f32 - GAP;
        let size_of_card = vec2(width, (width * 0.62).round() + 50.0);
        let mut wanted: Vec<Stored> = Vec::new();
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area).id_salt("stored files"));
        child.set_clip_rect(area);
        egui::ScrollArea::vertical().auto_shrink(false).show(&mut child, |ui| {
            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
            let rows = files.len().div_ceil(columns) as f32;
            let from = ui.allocate_space(vec2(area.width(), rows * (size_of_card.y + GAP) + 2.0 * MARGIN)).1.min + vec2(MARGIN, MARGIN);
            for (index, file) in files.iter().enumerate() {
                let card = Rect::from_min_size(from + vec2((index % columns) as f32 * (width + GAP), (index / columns) as f32 * (size_of_card.y + GAP)), size_of_card);
                if !ui.is_rect_visible(card) {
                    continue;
                }
                let is_chosen = shelf.chosen.contains(&file.file);
                let response = self.control(ui, card, format!("stored {}", index + 1), !is_locked, egui::CursorIcon::PointingHand);
                let edge = if is_chosen { Stroke::new(2.0, theme.accent) } else if response.hovered() && !is_locked { Stroke::new(1.5, theme.accent) } else { Stroke::new(1.0, theme.line) };
                ui.painter().rect(card, 7.0, theme.raised, edge, StrokeKind::Inside);
                let picture = Rect::from_min_max(card.min + vec2(5.0, 5.0), pos2(card.max.x - 5.0, card.max.y - 50.0));
                ui.painter().rect_filled(picture, 4.0, if theme.dark { theme.hover } else { theme.canvas_color() });
                match self.direct.own[at].pictures.get(&file.file) {
                    Some(Some(texture)) => {
                        let full = texture.size_vec2();
                        let shown = Rect::from_center_size(picture.center(), full * (picture.width() / full.x).min(picture.height() / full.y));
                        ui.painter().image(texture.id(), shown, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
                    }
                    Some(None) => {
                        let kind = if file.file.name.ends_with(".3mf") { "3MF" } else { "GCODE" };
                        theme.text(ui.painter(), picture.center(), Align2::CENTER_CENTER, kind, semibold(14.0), theme.muted.gamma_multiply(0.6), picture.width());
                    }
                    None => wanted.push(file.file.clone()),
                }
                if printing.is_some_and(|name| name.rsplit('/').next() == Some(file.file.name.as_str())) {
                    let galley = ui.painter().layout_no_wrap(text("direct.printing").to_owned(), semibold(12.0), theme.on_accent);
                    let pill = Rect::from_min_size(picture.min + vec2(5.0, 5.0), galley.size() + vec2(12.0, 6.0));
                    ui.painter().rect_filled(pill, 4.0, theme.accent);
                    ui.painter().galley(pill.min + vec2(6.0, 3.0), galley, theme.on_accent);
                }
                if is_chosen {
                    let mark = pos2(picture.max.x - 13.0, picture.min.y + 13.0);
                    ui.painter().circle_filled(mark, 9.0, theme.accent);
                    ui.painter().add(egui::Shape::line(vec![mark + vec2(-4.0, 0.0), mark + vec2(-1.2, 3.0), mark + vec2(4.4, -3.2)], Stroke::new(1.8, theme.on_accent)));
                }
                theme.text(ui.painter(), pos2(card.min.x + 9.0, picture.max.y + 14.0), Align2::LEFT_CENTER, shown_name(&file.file.name), medium(13.5), theme.text, width - 18.0);
                if let Some(bytes) = file.bytes {
                    theme.text(ui.painter(), pos2(card.min.x + 9.0, picture.max.y + 34.0), Align2::LEFT_CENTER, &size(bytes), regular(12.5), theme.muted, 90.0);
                }
                if let Some(changed) = file.changed {
                    theme.text(ui.painter(), pos2(card.max.x - 9.0, picture.max.y + 34.0), Align2::RIGHT_CENTER, &day(changed), regular(12.5), theme.muted, 60.0);
                }
                if response.clicked() && !is_locked && !shelf.chosen.remove(&file.file) {
                    shelf.chosen.insert(file.file.clone());
                }
                response.on_hover_text(&file.file.name);
            }
        });
        let own = &mut self.direct.own[at];
        let open = own.asked_pictures;
        for file in wanted.into_iter().take(MOST_ASKED.saturating_sub(open)) {
            if own.following().is_some_and(|following| following.picture(&file).is_ok()) {
                own.asked_pictures += 1;
                own.pictures.insert(file, None);
            }
        }
    }

    fn ask_to_delete(&mut self, ctx: &egui::Context, body: Rect, at: usize, files: &[StoredFile], asked: Vec<Stored>, chosen: &mut BTreeSet<Stored>) -> Option<Vec<Stored>> {
        let known: Vec<&StoredFile> = files.iter().filter(|file| asked.contains(&file.file)).collect();
        if known.is_empty() || known.len() != asked.len() {
            return None;
        }
        let is_all = known.len() == files.len();
        let number = count("stored.file", known.len());
        let title = fill(if is_all { "stored.sure_all" } else { "stored.sure" }, &[("files", &number), ("size", &size(sum(&known)))]);
        let label = text(if is_all { "stored.delete_all" } else { "stored.delete" });
        match self.files_question(ctx, body, &title, text("stored.no_undo"), &[("files delete", label, true), ("files keep", text("direct.cancel"), false)]) {
            Some("files delete") => {
                let own = &mut self.direct.own[at];
                own.deleted = None;
                if own.following().is_some_and(|following| following.delete(asked).is_ok()) {
                    chosen.clear();
                }
                None
            }
            Some(_) => None,
            None => Some(asked),
        }
    }

    fn files_question(&mut self, ctx: &egui::Context, body: Rect, title: &str, words: &str, buttons: &[(&'static str, &str, bool)]) -> Option<&'static str> {
        const WIDTH: f32 = 460.0;
        let theme = self.theme;
        let mut chosen = None;
        egui::Area::new(Id::unique("files question")).order(Order::Foreground).fixed_pos(body.min).constrain(false).fade_in(false).show(ctx, |ui: &mut Ui| {
            ui.allocate_exact_size(body.size(), egui::Sense::click_and_drag());
            ui.painter().rect_filled(body, 0.0, theme.canvas_color().gamma_multiply(0.7));
            let galley = ui.painter().layout(words.to_owned(), regular(14.0), theme.muted, WIDTH - 48.0);
            let size = vec2(WIDTH, 124.0 + galley.size().y);
            let card = Rect::from_center_size(body.center(), size);
            ui.painter().rect(card, 8.0, theme.raised, Stroke::new(1.0, theme.strong_line), StrokeKind::Inside);
            theme.text(ui.painter(), card.min + vec2(24.0, 22.0), Align2::LEFT_TOP, title, semibold(17.0), theme.text, WIDTH - 48.0);
            ui.painter().galley(card.min + vec2(24.0, 52.0), galley, theme.muted);
            let mut right = card.max.x - 20.0;
            for (name, label, is_final) in buttons {
                let width = ui.painter().layout_no_wrap((*label).to_owned(), semibold(13.5), theme.text).size().x + 34.0;
                let button = Rect::from_min_max(pos2(right - width, card.max.y - 52.0), pos2(right, card.max.y - 18.0));
                right = button.min.x - 10.0;
                let is_clicked = if *is_final {
                    let response = self.click(ui, button, *name);
                    ui.painter().rect(button, 5.0, if response.hovered() { theme.hover } else { theme.raised }, Stroke::new(1.5, theme.warning), StrokeKind::Inside);
                    theme.text(ui.painter(), button.center(), Align2::CENTER_CENTER, label, semibold(13.5), theme.warning, width);
                    response.clicked()
                } else {
                    self.button(ui, button, name, label, false)
                };
                if is_clicked {
                    chosen = Some(*name);
                }
            }
        });
        let is_escaped = ctx.input(|input| input.key_pressed(egui::Key::Escape));
        chosen.or_else(|| buttons.last().filter(|_| is_escaped).map(|(name, _, _)| *name))
    }
}

impl Theme {
    pub fn canvas_color(&self) -> Color32 {
        if self.dark { self.chrome } else { Self::color(self.canvas.map(|channel| (channel * 255.0) as u8)) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_and_names_are_plain() {
        assert_eq!([0, 86_399, 86_400, 951_782_400, 1_798_156_800].map(day), ["01/01", "01/01", "02/01", "29/02", "25/12"]);
        assert_eq!(["Vaso_3dyabcdefgh.gcode", "dog.gcode.3mf", "x"].map(shown_name), ["Vaso", "dog", "x"]);
    }
}
