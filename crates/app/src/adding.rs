use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui::{self, Align2, Rect, Stroke, StrokeKind, Ui, pos2, vec2};
use glam::{DAffine3, DVec3};
use slicer_editor::Revision;
use slicer_import::{Into, JoinProblem, Joined, Report as Imported, Units, as_it_came, join};
use slicer_mcp::{DoubtfulSize, OpenError, Stamp, doubtful_size, open_to_add};
use slicer_model::{Document, ObjectId};
use slicer_view::camera::Bounds;

use crate::app::App;
use crate::dialogs::{self, Answer};
use crate::edits;
use crate::files::open_message;
use crate::making::is_picture;
use crate::report::Report;
use crate::text::{count, fill, text};
use crate::theme::{Icon, medium, regular, semibold};

#[derive(Clone)]
struct Added {
    name: String,
    path: PathBuf,
    stamp: Option<Stamp>,
    other: Arc<Document>,
    tab: String,
    into: Into,
    has_attached: bool,
    doubtful: Option<DoubtfulSize>,
}

#[derive(Default)]
pub struct Adding {
    working: Option<String>,
    full: Option<(Added, Revision)>,
    size_closed: BTreeSet<String>,
}

enum Failure {
    Open(OpenError),
    Join(JoinProblem),
}

const MOST_SIZES: usize = 3;
const LEAST_SIZE: f64 = 5.0;
const TILE: egui::Vec2 = egui::Vec2 { x: 148.0, y: 128.0 };

fn millimeters(value: f64) -> String {
    let digits = if value < 10.0 { 1 } else { 0 };
    fill("piece.height", &[("height", &slicer_language::decimal(&format!("{value:.digits$}")))])
}

fn likely_sizes(report: &Imported, largest_that_fits: f64) -> Vec<f64> {
    let largest = report.size.into_iter().fold(0.0, f64::max);
    let written = report.written_size.into_iter().fold(0.0, f64::max);
    let others: Vec<f64> = match report.units {
        Units::NoUnit { .. } => vec![40.0, 100.0],
        _ => [1.0, 25.4, 10.0, 1000.0, 0.001].map(|factor| factor * written).to_vec(),
    };
    let mut sizes = vec![largest];
    for size in others {
        let is_new = sizes.iter().all(|known| (known / size - 1.0).abs() > 0.02);
        if is_new && (LEAST_SIZE..=largest_that_fits).contains(&size) && sizes.len() < MOST_SIZES {
            sizes.push(size);
        }
    }
    sizes.sort_by(f64::total_cmp);
    sizes
}

fn has_attached(opened: &slicer_mcp::Opened) -> bool {
    let source = opened.source.as_ref();
    source.is_some_and(|source| opened.editor.document().objects.values().any(|object| !source.attachments(object).is_empty()))
}

fn largest(bounds: Bounds) -> f64 {
    (bounds.max - bounds.min).max_element()
}

impl App {
    pub fn choose_file_to_join(&mut self, plate: usize) {
        let tab = &self.tabs[self.active];
        let (id, plate) = (tab.id.clone(), tab.plates[plate].id.clone());
        let into = Into::Plate(plate.clone());
        let beside = self.file().path.as_deref().and_then(Path::parent).map(PathBuf::from);
        let folder = beside.or_else(|| std::env::var_os("HOME").map(PathBuf::from)).unwrap_or_default();
        self.later(move || dialogs::choose_to_join(&folder), move |app, answer| match answer {
            Some(Answer::File(path)) if is_picture(&path) => app.make_from_picture(id, plate, path),
            Some(Answer::File(path)) => app.join_file(id, path, into),
            Some(Answer::Cancelled) => {}
            _ => app.alert(text("join.no_dialog").to_owned(), None),
        });
    }

    pub fn is_free_to_join(&self) -> bool {
        self.adding.working.is_none() && self.adding.full.is_none()
    }

    pub fn join_file(&mut self, tab: String, path: PathBuf, into: Into) {
        let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        self.adding.working = Some(name.clone());
        let machine = self.tabs.iter().find(|own| own.id == tab).and_then(|own| own.plates.iter().find(|plate| Into::Plate(plate.id.clone()) == into)?.machine);
        let machine = machine.map(|machine| self.machines[machine].id.clone());
        let read = move || {
            let stamp = Stamp::of(&path);
            (open_to_add(&path, machine.as_ref()).map(|opened| (Arc::new(opened.editor.document().clone()), has_attached(&opened), doubtful_size(&opened))), path, stamp)
        };
        self.later(read, move |app, opened| match opened {
            Some((Ok((other, has_attached, doubtful)), path, stamp)) => app.work_out_join(Added { name, path, stamp, other, tab, into, has_attached, doubtful }),
            Some((Err(error), path, _)) => app.joined(None, Some((Failure::Open(error), path))),
            None => app.joined(None, None),
        });
    }

    fn work_out_join(&mut self, added: Added) {
        let Some(at) = self.tabs.iter().position(|tab| tab.id == added.tab) else {
            self.adding.working = None;
            return;
        };
        if at != self.active {
            self.show_tab(at);
        }
        self.adding.working = Some(added.name.clone());
        let editor = &self.file_at(at).editor;
        let (document, revision, machines) = (editor.document().clone(), editor.revision(), self.machines.clone());
        let target = self.target();
        let asked = added.clone();
        self.later(move || join(&document, &asked.other, &asked.into, target, &machines), move |app, found| {
            let is_same = app.tabs.iter().position(|tab| tab.id == added.tab).is_some_and(|at| app.file_at(at).editor.revision() == revision);
            match found {
                Some(_) if !is_same => app.work_out_join(added),
                Some(Ok(joined)) => app.joined(Some((added, joined)), None),
                Some(Err(JoinProblem::NoRoom(_))) if added.into != Into::NewPlates => {
                    app.adding.working = None;
                    app.adding.full = Some((added, revision));
                }
                Some(Err(problem)) => app.joined(None, Some((Failure::Join(problem), PathBuf::from(&added.name)))),
                None => app.joined(None, None),
            }
        });
    }

    fn joined(&mut self, done: Option<(Added, Joined)>, failure: Option<(Failure, PathBuf)>) {
        self.adding.working = None;
        let Some((added, joined)) = done else {
            let words = match failure {
                Some((Failure::Open(error), path)) => open_message(&error, &path),
                Some((Failure::Join(JoinProblem::NothingToAdd), path)) => open_message(&OpenError::Empty, &path),
                _ => text("alert.refused").to_owned(),
            };
            self.alert(words, None);
            return;
        };
        let Some(at) = self.tabs.iter().position(|tab| tab.id == added.tab) else { return };
        if at != self.active {
            self.show_tab(at);
        }
        self.leave_painting();
        let known: BTreeSet<ObjectId> = self.document().objects.keys().cloned().collect();
        if !self.run(text("step.join_file"), joined.commands, None) {
            return;
        }
        let new: Vec<ObjectId> = self.document().objects.keys().filter(|object| !known.contains(*object)).cloned().collect();
        if let [object] = new.as_slice() {
            self.desk.workspace_mut().follow_model(&added.tab, added.path.clone(), added.stamp, object.clone(), None);
        }
        let carried = joined.carried;
        let tab = &mut self.tabs[self.active];
        let shown = match &added.into {
            Into::NewPlates => tab.plates.len().checked_sub(carried.plates_added),
            Into::Plate(plate) => tab.plates.iter().position(|view| view.id == *plate),
        };
        if let Some(plate) = shown.filter(|plate| *plate != tab.plate) {
            tab.select_plate(plate);
        }
        tab.show_if_hidden();
        let mut lines = Vec::new();
        if !carried.settings_left.is_empty() || carried.layer_changes_left {
            lines.push(text("join.settings_left").to_owned());
        }
        if added.has_attached {
            lines.push(text("join.heights_left").to_owned());
        }
        match added.doubtful {
            Some(DoubtfulSize::Small(size)) => lines.push(fill("join.size_small", &[("size", &millimeters(size))])),
            Some(DoubtfulSize::Guessed(size)) => lines.push(fill("join.size_guessed", &[("size", &millimeters(size))])),
            None => {}
        }
        if carried.kept_other_printer {
            lines.push(text("join.other_printer").to_owned());
        }
        if carried.pieces_left > 0 {
            lines.push(count("join.pieces_left", carried.pieces_left));
        }
        self.ui.report = (!lines.is_empty()).then(|| Report { title: fill("join.done", &[("name", &added.name)]), lines, revision: self.editor().revision() });
        let machine = self.tabs[self.active].view().machine;
        if let Some(machine) = machine.filter(|_| carried.places.is_some_and(|places| carried.colors_used > places)) {
            self.offer_merge(machine);
        }
    }

    pub fn adding_overlay(&mut self, ui: &mut Ui, rect: Rect) {
        self.makings_overlay(ui, rect);
        self.size_card(ui, rect);
        self.join_bar(ui, rect);
        self.overlap_bar(ui, rect);
        self.tower_bar(ui, rect);
        self.supports_bar(ui, rect);
    }

    fn join_bar(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme;
        if let Some(name) = &self.adding.working {
            let galley = ui.painter().layout_no_wrap(fill("join.working", &[("name", name)]), medium(13.0), theme.on_bar);
            let bar = Rect::from_center_size(pos2(rect.center().x, rect.max.y - 72.0), galley.size() + vec2(28.0, 18.0));
            ui.painter().rect_filled(bar, 6.0, theme.bar);
            ui.painter().galley(bar.min + vec2(14.0, 9.0), galley, theme.on_bar);
            return;
        }
        let Some((added, revision)) = &self.adding.full else { return };
        if added.tab != self.tabs[self.active].id || *revision != self.editor().revision() {
            self.adding.full = None;
            return;
        }
        let galley = ui.painter().layout_no_wrap(fill("join.no_room", &[("name", &added.name)]), medium(14.0), theme.on_bar);
        let bar = Rect::from_center_size(pos2(rect.center().x, rect.max.y - 72.0), vec2(galley.size().x + 240.0, 44.0));
        self.cover(ui, bar, "join bar");
        ui.painter().rect_filled(bar, 7.0, theme.bar);
        ui.painter().galley(pos2(bar.min.x + 18.0, bar.center().y - galley.size().y / 2.0), galley, theme.on_bar);
        let action = Rect::from_center_size(pos2(bar.max.x - 116.0, bar.center().y), vec2(156.0, 30.0));
        let accept = self.click(ui, action, "join new plate");
        ui.painter().rect_filled(action, 4.0, theme.on_bar.gamma_multiply(if accept.hovered() { 1.0 } else { 0.9 }));
        theme.text(ui.painter(), action.center(), Align2::CENTER_CENTER, text("join.new_plate"), semibold(13.0), theme.bar, 150.0);
        let close = pos2(bar.max.x - 20.0, bar.center().y);
        let dismiss = self.click(ui, Rect::from_center_size(close, vec2(24.0, 24.0)), "join close");
        if dismiss.hovered() {
            ui.painter().circle_filled(close, 11.0, theme.on_bar.gamma_multiply(0.22));
        }
        theme.icon(ui.painter(), close, Icon::Close, theme.on_bar);
        if accept.clicked() || dismiss.clicked() {
            let full = self.adding.full.take();
            if let Some((added, _)) = full.filter(|_| accept.clicked()) {
                self.work_out_join(Added { into: Into::NewPlates, ..added });
            }
        }
    }

    fn size_card(&mut self, ui: &mut Ui, rect: Rect) {
        let tab = &self.tabs[self.active];
        let file = self.file();
        let Some(report) = file.imported.as_ref().filter(|_| !self.adding.size_closed.contains(&tab.id) && self.work.layers.is_none()) else { return };
        if file.editor.undo_steps().any(|step| step.label != text("step.size")) {
            return;
        }
        let Some((item, bounds)) = tab.item().and_then(|item| Some((item, tab.view().item_bounds(item)?))) else { return };
        let bed = tab.view().bed;
        let sizes = likely_sizes(report, bed[0].max(bed[1]).max(bed[2]));
        let now = largest(bounds);
        self.size_lines(ui, rect, bounds);
        let back = tab.view().object_of(item).filter(|_| file.editor.undo_steps().next().is_none()).and_then(|object| as_it_came(report, object));
        if let Some(back) = back {
            let galley = ui.painter().layout_no_wrap(text("size.turned").to_owned(), medium(14.0), self.theme.on_bar);
            let bar = Rect::from_center_size(pos2(rect.center().x, rect.max.y - 34.0), vec2(galley.size().x + 188.0, 42.0));
            self.cover(ui, bar, "turned bar");
            ui.painter().rect_filled(bar, 7.0, self.theme.bar);
            ui.painter().galley(pos2(bar.min.x + 18.0, bar.center().y - galley.size().y / 2.0), galley, self.theme.on_bar);
            let action = Rect::from_center_size(pos2(bar.max.x - 80.0, bar.center().y), vec2(140.0, 28.0));
            let response = self.click(ui, action, "as it came");
            ui.painter().rect_filled(action, 4.0, self.theme.on_bar.gamma_multiply(if response.hovered() { 1.0 } else { 0.9 }));
            self.theme.text(ui.painter(), action.center(), Align2::CENTER_CENTER, text("size.as_it_came"), semibold(13.0), self.theme.bar, 134.0);
            if response.clicked() {
                self.run(text("step.lay"), vec![back], None);
                return;
            }
        }
        if sizes.len() < 2 || rect.width() < 420.0 {
            return;
        }
        let theme = self.theme;
        let size = vec2(sizes.len() as f32 * (TILE.x + 8.0) + 20.0, TILE.y + 50.0);
        let card = Rect::from_min_size(pos2(rect.max.x - 12.0 - size.x, rect.min.y + 12.0), size);
        theme.popup(ui.painter(), card);
        self.cover(ui, card, "size card");
        theme.text(ui.painter(), card.min + vec2(14.0, 20.0), Align2::LEFT_CENTER, text("size.question"), semibold(14.0), theme.text, size.x - 50.0);
        if self.icon_button(ui, card.right_top() + vec2(-20.0, 20.0), 11.0, "size close", Icon::Close, true).clicked() {
            let id = self.tabs[self.active].id.clone();
            self.adding.size_closed.insert(id);
            return;
        }
        let foot = DVec3::new(bounds.center().x, bounds.center().y, bounds.min.z);
        let mut chosen = None;
        for (at, wanted) in sizes.into_iter().enumerate() {
            let tile = Rect::from_min_size(card.min + vec2(14.0 + at as f32 * (TILE.x + 8.0), 38.0), TILE);
            let response = self.click(ui, tile, format!("size {}", at + 1));
            let is_current = (now / wanted - 1.0).abs() < 0.01;
            let edge = if is_current { Stroke::new(2.0, theme.accent) } else { Stroke::new(1.0, theme.line) };
            ui.painter().rect(tile, 6.0, if response.hovered() { theme.hover } else { theme.panel }, edge, StrokeKind::Inside);
            let factor = wanted / now;
            let change = DAffine3::from_translation(foot) * DAffine3::from_scale(DVec3::splat(factor)) * DAffine3::from_translation(-foot);
            let grown = Bounds { min: foot + (bounds.min - foot) * factor, max: foot + (bounds.max - foot) * factor };
            let picture = Rect::from_min_max(tile.min + vec2(4.0, 4.0), tile.max - vec2(4.0, 28.0));
            self.changed_picture(ui, picture, 21 + at, grown, true, change);
            theme.text(ui.painter(), pos2(tile.center().x, tile.max.y - 14.0), Align2::CENTER_CENTER, &millimeters((bounds.max.z - bounds.min.z) * factor), semibold(14.0), theme.text, TILE.x);
            if response.clicked() && !is_current {
                chosen = Some(factor);
            }
        }
        if let Some(factor) = chosen {
            let command = edits::resize(self.document(), self.tabs[self.active].plate, item, factor);
            if self.run(text("step.size"), vec![command], None) {
                self.tabs[self.active].show_if_hidden();
            }
        }
    }

    fn size_lines(&self, ui: &Ui, rect: Rect, bounds: Bounds) {
        let (theme, camera) = (self.theme, &self.tabs[self.active].camera);
        let painter = ui.painter().with_clip_rect(rect);
        let away = largest(bounds) * 0.06;
        let (low, high) = (bounds.min, bounds.max);
        let near = |axis: usize| if camera.eye[axis] > bounds.center()[axis] { high[axis] + away } else { low[axis] - away };
        let lines = [
            ([DVec3::new(low.x, near(1), low.z), DVec3::new(high.x, near(1), low.z)], high.x - low.x),
            ([DVec3::new(near(0), low.y, low.z), DVec3::new(near(0), high.y, low.z)], high.y - low.y),
        ];
        let screen = |point: DVec3| camera.project(point).map(|point| rect.min + vec2(point.x as f32, point.y as f32));
        for (ends, size) in lines {
            let (Some(first), Some(second)) = (screen(ends[0]), screen(ends[1])) else { continue };
            if (0..=10).any(|step| self.ui.is_over_control(first + (second - first) * (step as f32 / 10.0))) {
                continue;
            }
            painter.line_segment([first, second], Stroke::new(1.5, theme.text.gamma_multiply(0.75)));
            for end in [first, second] {
                painter.circle_filled(end, 2.5, theme.text);
            }
            let galley = painter.layout_no_wrap(millimeters(size), regular(13.0), theme.text);
            let label = Rect::from_center_size(first + (second - first) / 2.0, galley.size() + vec2(12.0, 6.0));
            painter.rect(label, 4.0, theme.raised, Stroke::new(1.0, theme.line), StrokeKind::Outside);
            painter.galley(label.min + vec2(6.0, 3.0), galley, theme.text);
        }
    }

    pub fn describe_adding(&self) -> String {
        format!("joining={:?} full={} {}", self.adding.working, self.adding.full.is_some(), self.describe_drop())
    }
}
