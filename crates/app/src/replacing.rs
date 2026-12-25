use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui::{self, Align2, Pos2, Rect, Stroke, Ui, pos2, vec2};
use glam::DVec3;
use slicer_editor::{Batch, Command, GestureId, Origin, Revision};
use slicer_import::{ProjectProblem, ProjectReplaced, ReplaceProblem, ReplaceReport, Replaced, Replacing as Wish, SizeFrom, SizeRule, as_it_came, replace_part, replace_piece, replace_project};
use slicer_mcp::{OpenError, Stamp, open_to_add};
use slicer_model::{Document, MachineId, ObjectId, PartId, PartKind, PlateId};

use crate::app::App;
use crate::dialogs::{self, Answer};
use crate::files::open_message;
use crate::report::Report;
use crate::text::{count, fill, text};
use crate::theme::{Icon, medium, regular, semibold};
use crate::workbench::Popup;

type Point = [f64; 3];

const RING: f32 = 13.0;
const MOST_RINGS: usize = 14;
const LINE: f32 = 32.0;
const WIDTH: f32 = 300.0;
const MOST_LISTED: usize = 12;
const NOTED: f64 = 0.995;

#[derive(Clone)]
pub struct Swap {
    tab: String,
    object: ObjectId,
    part: Option<PartId>,
    is_whole: bool,
    name: String,
    path: PathBuf,
    stamp: Option<Stamp>,
    other: Arc<Document>,
    model: Option<ObjectId>,
    size: SizeFrom,
}

struct Done {
    tab: String,
    revision: Revision,
    words: Vec<String>,
    lost: Vec<(Option<PlateId>, Point)>,
    smaller: Option<Swap>,
}

#[derive(Default)]
pub struct Replacing {
    working: Option<String>,
    done: Option<Done>,
}

fn as_written(path: &Path, machine: Option<&MachineId>) -> Result<Arc<Document>, OpenError> {
    let mut opened = open_to_add(path, machine)?;
    if let Some(report) = &opened.imported {
        let objects: Vec<ObjectId> = opened.editor.document().objects.keys().cloned().collect();
        let back: Vec<Command> = objects.iter().filter_map(|object| as_it_came(report, object)).collect();
        if !back.is_empty()
            && let Err(error) = opened.editor.run(Batch::new(Origin::Person, text("step.lay"), back))
        {
            eprintln!("the new model stays turned: {error}");
        }
    }
    Ok(Arc::new(opened.editor.document().clone()))
}

fn is_resized(report: &ReplaceReport) -> bool {
    report.size_rule == SizeRule::NewSize && (report.size_after[2] / report.size_before[2].max(0.001) - 1.0).abs() > 0.03
}

fn report_words(title: String, report: &ReplaceReport) -> Vec<String> {
    let mut words = vec![title];
    if !report.is_matched {
        words.push(text("replace.other_shape").to_owned());
    } else if report.paint_kept < NOTED {
        words.push(fill("replace.paint_kept", &[("share", &format!("{:.0}", (report.paint_kept * 100.0).floor()))]));
    }
    if report.is_matched && report.lost_places > 0 {
        words.push(count("replace.lost", report.lost_places));
    }
    if !report.colors_placed.is_empty() {
        words.push(count("replace.colors_placed", report.colors_placed.len()));
    }
    if is_resized(report) {
        let height = |size: Point| format!("{:.0}", size[2]);
        words.push(fill("replace.height", &[("before", &height(report.size_before)), ("after", &height(report.size_after))]));
    }
    words
}

fn work_out(document: &Document, swap: &Swap, wish: &Wish) -> Result<Replaced, ReplaceProblem> {
    match &swap.part {
        Some(part) => replace_part(document, &swap.object, part, &swap.other, swap.model.as_ref(), wish),
        None => replace_piece(document, &swap.object, &swap.other, swap.model.as_ref(), wish),
    }
}

impl Replacing {
    pub fn describe(&self) -> String {
        let done = self.done.as_ref().map(|done| (done.words.len(), done.lost.len(), done.smaller.is_some()));
        format!("{}/{done:?}", self.working.is_some()).replace(' ', "")
    }
}

impl App {
    pub fn choose_model(&mut self, item: usize) {
        let Some(object) = self.tabs[self.active].view().object_of(item).cloned() else { return };
        let tab = self.tabs[self.active].id.clone();
        let beside = self.file().path.as_deref().and_then(Path::parent).map(PathBuf::from);
        let folder = beside.or_else(|| std::env::var_os("HOME").map(PathBuf::from)).unwrap_or_default();
        self.later(move || dialogs::choose_open(&folder), move |app, answer| match answer {
            Some(Answer::File(path)) => app.replace_from(tab, object, path),
            Some(Answer::Cancelled) => {}
            _ => app.ui.notice = Some(text("join.no_dialog").to_owned()),
        });
    }

    pub fn replace_from(&mut self, tab: String, object: ObjectId, path: PathBuf) {
        if self.replacing.working.is_some() {
            return;
        }
        let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        self.replacing.working = Some(name.clone());
        let machine = self.tabs.iter().find(|own| own.id == tab).and_then(|own| own.view().machine).map(|machine| self.machines[machine].id.clone());
        let read = move || {
            let stamp = Stamp::of(&path);
            (as_written(&path, machine.as_ref()), path, stamp)
        };
        self.later(read, move |app, opened| match opened {
            Some((Ok(other), path, stamp)) => app.ask_which_part(Swap { tab, object, part: None, is_whole: false, name, path, stamp, other, model: None, size: SizeFrom::default() }),
            Some((Err(error), path, _)) => app.swap_failed(open_message(&error, &path)),
            None => app.swap_failed(text("app.not_done").to_owned()),
        });
    }

    fn swap_failed(&mut self, words: String) {
        self.replacing.working = None;
        self.ui.notice = Some(words);
    }

    fn work_out_swap(&mut self, swap: Swap) {
        let Some(at) = self.tabs.iter().position(|tab| tab.id == swap.tab) else {
            self.replacing.working = None;
            return;
        };
        (self.replacing.working, self.replacing.done) = (Some(swap.name.clone()), None);
        let editor = &self.file_at(at).editor;
        let (document, revision, asked) = (editor.document().clone(), editor.revision(), swap.clone());
        let wish = Wish { size: swap.size, ..Wish::default() };
        self.later(move || work_out(&document, &asked, &wish), move |app, found| {
            let is_same = app.tabs.iter().position(|tab| tab.id == swap.tab).is_some_and(|at| app.file_at(at).editor.revision() == revision);
            match found {
                Some(Ok(_)) if !is_same => app.work_out_swap(swap),
                Some(Ok(replaced)) => app.swapped(swap, revision, replaced),
                Some(Err(ReplaceProblem::SeveralModels(models))) => {
                    app.replacing.working = None;
                    app.show_popup(Popup::PickModel { swap: Box::new(swap), models });
                }
                Some(Err(ReplaceProblem::NoShape)) => app.swap_failed(open_message(&OpenError::Empty, Path::new(&swap.name))),
                Some(Err(ReplaceProblem::NothingNew)) => app.swap_failed(text("replace.nothing_new").to_owned()),
                Some(Err(problem)) => {
                    eprintln!("not replaced: {problem:?}");
                    app.swap_failed(text("app.not_done").to_owned());
                }
                None => app.swap_failed(text("app.not_done").to_owned()),
            }
        });
    }

    fn swapped(&mut self, swap: Swap, worked_on: Revision, replaced: Replaced) {
        self.replacing.working = None;
        let Some(at) = self.tabs.iter().position(|tab| tab.id == swap.tab) else { return };
        if at != self.active {
            self.show_tab(at);
        }
        self.leave_painting();
        self.leave_shaping();
        if self.editor().revision() != worked_on {
            return self.work_out_swap(swap);
        }
        let Some(file) = self.file_mut() else { return };
        let batch = Batch::new(Origin::Person, text("step.replace"), replaced.commands);
        let batch = slicer_mcp::kept_clear(&file.editor, &slicer_mcp::default_machines(), batch);
        if let Err(error) = file.editor.run(batch) {
            eprintln!("refused {error}");
            self.ui.notice = Some(text("app.not_done").to_owned());
            return;
        }
        self.refresh_or_prepare();
        self.note_steps();
        (self.hover, self.preview, self.ui.claude) = (None, None, None);
        let revision = self.editor().revision();
        if swap.part.is_none() {
            self.desk.workspace_mut().follow_model(&swap.tab, swap.path.clone(), swap.stamp, swap.object.clone(), swap.model.clone());
        }
        self.showing.look_at(swap.tab.clone(), swap.object.clone());
        let title = if swap.part.is_some() { "replace.part_done" } else { "replace.done" };
        let words = report_words(text(title).to_owned(), &replaced.report);
        let lost = self.lost_on(&swap.object, &replaced.report);
        let tab = swap.tab.clone();
        self.replacing.done = Some(Done { tab, revision, words, lost, smaller: is_resized(&replaced.report).then_some(swap) });
    }

    fn lost_on(&self, object: &ObjectId, report: &ReplaceReport) -> Vec<(Option<PlateId>, Point)> {
        if !report.is_matched {
            return Vec::new();
        }
        let plate = self.document().plates.iter().find(|plate| plate.placements.iter().any(|piece| piece.object == *object)).map(|plate| plate.id.clone());
        report.lost.iter().map(|lost| (plate.clone(), lost.center)).collect()
    }

    pub fn model_came_in(&mut self, tab: String, revision: Revision, name: &str, piece: &ObjectId, report: &ReplaceReport) {
        let words = report_words(fill("fresh.model_taken", &[("name", name)]), report);
        let is_here = self.tabs.get(self.active).is_some_and(|own| own.id == tab);
        let lost = if is_here { self.lost_on(piece, report) } else { Vec::new() };
        self.replacing.done = Some(Done { tab, revision, words, lost, smaller: None });
    }

    fn ask_which_part(&mut self, swap: Swap) {
        let file = self.desk.workspace().tabs().iter().find(|file| file.id == swap.tab);
        let parts: Vec<(PartId, String)> = file
            .and_then(|file| file.editor.document().objects.get(&swap.object))
            .map(|object| object.parts.iter().filter(|part| part.kind == PartKind::Normal).map(|part| (part.id.clone(), part.name.clone())).collect())
            .unwrap_or_default();
        if swap.is_whole || parts.len() < 2 {
            return self.work_out_swap(swap);
        }
        self.replacing.working = None;
        self.show_popup(Popup::PickPart { swap: Box::new(swap), parts });
    }

    pub fn pick_part_popup(&mut self, ctx: &egui::Context, screen: Rect, swap: &Swap, parts: &[(PartId, String)]) -> bool {
        let names: Vec<String> = std::iter::once(text("replace.whole").to_owned()).chain(parts.iter().map(|(_, name)| name.clone())).collect();
        let Some(chosen) = self.pick_from(ctx, screen, text("replace.what"), &names, "part") else { return true };
        let part = chosen.checked_sub(1).and_then(|at| parts.get(at)).map(|(part, _)| part.clone());
        self.work_out_swap(Swap { part, is_whole: true, ..swap.clone() });
        false
    }

    pub fn choose_project(&mut self, plate: Option<PlateId>) {
        let tab = self.tabs[self.active].id.clone();
        let beside = self.file().path.as_deref().and_then(Path::parent).map(PathBuf::from);
        let folder = beside.or_else(|| std::env::var_os("HOME").map(PathBuf::from)).unwrap_or_default();
        self.later(move || dialogs::choose_open(&folder), move |app, answer| match answer {
            Some(Answer::File(path)) => app.replace_project_from(tab, plate, path),
            Some(Answer::Cancelled) => {}
            _ => app.ui.notice = Some(text("join.no_dialog").to_owned()),
        });
    }

    pub fn replace_project_from(&mut self, tab: String, plate: Option<PlateId>, path: PathBuf) {
        let Some(at) = self.tabs.iter().position(|own| own.id == tab).filter(|_| self.replacing.working.is_none()) else { return };
        let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        (self.replacing.working, self.replacing.done) = (Some(name), None);
        let machine = self.file_at(at).editor.document().plates.iter().find_map(|plate| plate.machine.clone());
        self.later(move || as_written(&path, machine.as_ref()).map_err(|error| open_message(&error, &path)), move |app, opened| {
            app.replacing.working = None;
            let other = match opened {
                Some(Ok(other)) => other,
                Some(Err(words)) => return app.ui.notice = Some(words),
                None => return app.ui.notice = Some(text("app.not_done").to_owned()),
            };
            let filled = || other.plates.iter().filter(|own| !own.placements.is_empty());
            match plate {
                Some(plate) if filled().count() > 1 => {
                    let label = |(at, own): (usize, &slicer_model::Plate)| if own.label.trim().is_empty() { fill("replace.plate_number", &[("number", &(at + 1).to_string())]) } else { own.label.clone() };
                    let plates = other.plates.iter().enumerate().filter(|(_, own)| !own.placements.is_empty()).map(|(at, own)| (own.id.clone(), label((at, own)))).collect();
                    app.show_popup(Popup::PickPlate { tab, plate, other, plates });
                }
                plate => app.work_out_project(tab, plate, other),
            }
        });
    }

    pub fn pick_plate_popup(&mut self, ctx: &egui::Context, screen: Rect, (tab, plate): (&str, &PlateId), other: &Document, plates: &[(PlateId, String)]) -> bool {
        let names: Vec<String> = plates.iter().map(|(_, name)| name.clone()).collect();
        let Some(chosen) = self.pick_from(ctx, screen, text("replace.which_plate"), &names, "other plate") else { return true };
        let mut other = other.clone();
        other.plates.retain(|own| own.id == plates[chosen].0);
        self.work_out_project(tab.to_owned(), Some(plate.clone()), Arc::new(other));
        false
    }

    fn work_out_project(&mut self, tab: String, plate: Option<PlateId>, other: Arc<Document>) {
        let Some(at) = self.tabs.iter().position(|own| own.id == tab) else { return };
        self.replacing.working = Some(crate::files::file_name(self.file_at(at)));
        let editor = &self.file_at(at).editor;
        let (document, revision, machines) = (editor.document().clone(), editor.revision(), self.machines.clone());
        let is_one_plate = plate.is_some();
        let work = move || {
            let machine = document.plates.iter().find_map(|plate| plate.machine.clone());
            let target = slicer_mcp::printer_catalog().ok().zip(machine.as_ref()).and_then(|(catalog, machine)| catalog.target(machine));
            replace_project(&document, plate.as_ref(), &other, &Wish::default(), target, &machines).map_err(|problem| {
                let key = if problem == ProjectProblem::NothingAlike { "replace.nothing_alike" } else { "app.not_done" };
                text(key).to_owned()
            })
        };
        self.later(work, move |app, found| {
            app.replacing.working = None;
            let is_same = app.tabs.iter().position(|own| own.id == tab).is_some_and(|at| app.file_at(at).editor.revision() == revision);
            match found {
                Some(Ok(replaced)) if is_same => app.project_replaced(&tab, is_one_plate, replaced),
                Some(Err(words)) => app.ui.notice = Some(words),
                _ => app.ui.notice = Some(text("app.not_done").to_owned()),
            }
        });
    }

    fn project_replaced(&mut self, tab: &str, is_one_plate: bool, replaced: ProjectReplaced) {
        if replaced.steps.is_empty() {
            self.ui.notice = Some(text("replace.nothing_new").to_owned());
            return;
        }
        let Some(at) = self.tabs.iter().position(|own| own.id == tab) else { return };
        if at != self.active {
            self.show_tab(at);
        }
        self.leave_painting();
        self.leave_shaping();
        self.gesture += 1;
        let gesture = GestureId(self.gesture);
        for commands in replaced.steps {
            let Some(file) = self.file_mut() else { return };
            let batch = Batch::new(Origin::Person, text("step.replace_project"), commands).in_gesture(gesture);
            let batch = slicer_mcp::kept_clear(&file.editor, &slicer_mcp::default_machines(), batch);
            if let Err(error) = file.editor.run(batch) {
                eprintln!("refused {error}");
                self.ui.notice = Some(text("app.not_done").to_owned());
                break;
            }
        }
        self.refresh_or_prepare();
        self.note_steps();
        (self.hover, self.preview) = (None, None);
        let report = &replaced.report;
        let revision = self.editor().revision();
        let mut words = vec![text(if is_one_plate { "replace.plate_done" } else { "replace.project_done" }).to_owned()];
        let counted = |key: &str, amount: usize| (amount > 0).then(|| count(key, amount));
        words.extend(counted("replace.swapped", report.swapped.len()));
        words.extend(counted("replace.added", report.added.len()));
        words.extend(counted("replace.colors_placed", report.swapped.iter().map(|piece| piece.report.colors_placed.len()).sum()));
        words.extend(counted("replace.lost", report.swapped.iter().map(|piece| piece.report.lost_places).sum()));
        let lost = report.swapped.iter().flat_map(|piece| self.lost_on(&piece.object, &piece.report)).collect();
        let named = |names: Vec<&String>| names.into_iter().map(|name| if name.trim().is_empty() { text("replace.nameless").to_owned() } else { name.clone() }).collect::<Vec<_>>().join(", ");
        let mut lines = Vec::new();
        if !report.gone.is_empty() {
            lines.push(fill("replace.only_old", &[("names", &named(report.gone.iter().map(|piece| &piece.name).collect()))]));
        }
        let failed: Vec<&String> = report.failed.iter().map(|(_, name, _)| name).chain(report.not_added.iter().map(|(_, name, _)| name)).collect();
        if !failed.is_empty() {
            lines.push(fill("replace.left_out", &[("names", &named(failed))]));
        }
        if !report.settings_left.is_empty() {
            lines.push(text("replace.settings_stay").to_owned());
        }
        self.ui.report = (!lines.is_empty()).then(|| Report { title: words[0].clone(), lines, revision });
        self.tabs[self.active].show_if_hidden();
        self.replacing.done = Some(Done { tab: tab.to_owned(), revision, words, lost, smaller: None });
    }

    pub fn pick_model_popup(&mut self, ctx: &egui::Context, screen: Rect, swap: &Swap, models: &[(ObjectId, String)]) -> bool {
        let names: Vec<String> = models.iter().map(|(_, name)| name.clone()).collect();
        let Some(chosen) = self.pick_from(ctx, screen, text("replace.which"), &names, "model") else { return true };
        self.work_out_swap(Swap { model: Some(models[chosen].0.clone()), ..swap.clone() });
        false
    }

    fn pick_from(&mut self, ctx: &egui::Context, screen: Rect, title: &str, names: &[String], control: &str) -> Option<usize> {
        let size = vec2(WIDTH, 48.0 + names.len().min(MOST_LISTED) as f32 * LINE);
        let mut chosen = None;
        self.popup_frame(ctx, screen, screen.center() - size / 2.0, size, |app, ui, rect| {
            let theme = app.theme;
            theme.text(ui.painter(), rect.min + vec2(16.0, 14.0), Align2::LEFT_TOP, title, semibold(14.0), theme.text, WIDTH - 32.0);
            let list = Rect::from_min_max(rect.min + vec2(6.0, 40.0), rect.max - vec2(6.0, 8.0));
            let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(list));
            inner.set_clip_rect(list);
            egui::ScrollArea::vertical().auto_shrink(false).show(&mut inner, |ui| {
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                for (at, name) in names.iter().enumerate() {
                    let (_, row) = ui.allocate_space(vec2(WIDTH - 12.0, LINE));
                    if !ui.is_rect_visible(row) {
                        continue;
                    }
                    let response = app.click(ui, row, format!("{control} {}", at + 1));
                    if response.hovered() {
                        ui.painter().rect_filled(row, 4.0, theme.hover);
                    }
                    let label = if name.trim().is_empty() { fill("replace.numbered", &[("number", &(at + 1).to_string())]) } else { name.clone() };
                    theme.text(ui.painter(), row.left_center() + vec2(10.0, 0.0), Align2::LEFT_CENTER, &label, regular(13.5), theme.text, WIDTH - 40.0);
                    if response.clicked() {
                        chosen = Some(at);
                    }
                }
            });
        });
        chosen
    }

    pub fn has_replaced(&self) -> bool {
        self.replacing.done.is_some()
    }

    pub fn replace_overlay(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme;
        if let Some(name) = &self.replacing.working {
            let galley = ui.painter().layout_no_wrap(fill("replace.working", &[("name", name)]), medium(13.0), theme.on_bar);
            let bar = Rect::from_center_size(pos2(rect.center().x, rect.max.y - 72.0), galley.size() + vec2(28.0, 18.0));
            ui.painter().rect_filled(bar, 6.0, theme.bar);
            ui.painter().galley(bar.min + vec2(14.0, 9.0), galley, theme.on_bar);
            return;
        }
        let is_current = |done: &Done| done.tab == self.tabs[self.active].id && done.revision == self.editor().revision();
        if !self.replacing.done.as_ref().is_some_and(is_current) {
            self.replacing.done = None;
            return;
        }
        let Some(done) = &self.replacing.done else { return };
        let (words, smaller) = (done.words.clone(), done.smaller.clone());
        let is_resized = smaller.is_some();
        let own = self.tabs[self.active].view().id.clone();
        let is_shown = self.work.layers.is_none();
        let painter = ui.painter().with_clip_rect(rect);
        let mut shown: Vec<Pos2> = Vec::new();
        for (_, spot) in done.lost.iter().filter(|(plate, _)| is_shown && plate.as_ref().is_none_or(|plate| *plate == own)) {
            let Some(at) = self.tabs[self.active].camera.project(DVec3::from(*spot)) else { continue };
            let at = rect.min + vec2(at.x as f32, at.y as f32);
            if shown.len() >= MOST_RINGS || shown.iter().any(|other| other.distance(at) < RING * 2.4) {
                continue;
            }
            shown.push(at);
            painter.circle_stroke(at, RING, Stroke::new(5.0, theme.panel));
            painter.circle_stroke(at, RING, Stroke::new(2.5, theme.warning));
        }
        let galley = ui.painter().layout(words.join(" · "), medium(13.0), theme.on_bar, (rect.width() - 340.0).max(200.0));
        let wide = if is_resized { 158.0 } else { 0.0 };
        let bar = Rect::from_center_size(pos2(rect.center().x, rect.max.y - 78.0), vec2(galley.size().x + wide + 158.0, galley.size().y + 26.0));
        self.cover(ui, bar, "replace bar");
        ui.painter().rect_filled(bar, 7.0, theme.bar);
        ui.painter().galley(pos2(bar.min.x + 16.0, bar.center().y - galley.size().y / 2.0), galley, theme.on_bar);
        let mut right = bar.max.x - 40.0;
        let mut chosen = None;
        for (name, label, wide) in [("undo replace", text("app.undo_short"), 88.0), ("old size", text("replace.old_size"), 150.0)] {
            if name == "old size" && !is_resized {
                continue;
            }
            let button = Rect::from_min_max(pos2(right - wide, bar.center().y - 14.0), pos2(right, bar.center().y + 14.0));
            right = button.min.x - 8.0;
            let response = self.click(ui, button, name);
            ui.painter().rect_filled(button, 4.0, theme.on_bar.gamma_multiply(if response.hovered() { 1.0 } else { 0.9 }));
            theme.text(ui.painter(), button.center(), Align2::CENTER_CENTER, label, semibold(13.0), theme.bar, wide - 6.0);
            if response.clicked() {
                chosen = Some(name);
            }
        }
        let close = pos2(bar.max.x - 20.0, bar.center().y);
        let dismiss = self.click(ui, Rect::from_center_size(close, vec2(24.0, 24.0)), "replace close");
        theme.icon(ui.painter(), close, Icon::Close, theme.on_bar);
        if dismiss.clicked() {
            self.replacing.done = None;
        }
        match chosen {
            Some("undo replace") => self.undo(true),
            Some(_) => {
                self.undo(true);
                smaller.into_iter().for_each(|swap| self.work_out_swap(Swap { size: SizeFrom::Old, ..swap }));
            }
            None => {}
        }
    }

    pub fn drop_choice(&mut self, ctx: &egui::Context, screen: Rect, at: Pos2, path: &Path, object: &ObjectId) -> bool {
        let rows = [("replace", text("replace.this_piece")), ("join", text("replace.add"))];
        let Some(chosen) = self.menu(ctx, screen, at, &rows) else { return true };
        let (tab, plate) = self.place();
        if chosen == "replace" {
            self.replace_from(tab, object.clone(), path.to_owned());
        } else {
            self.join_dropped(tab, path.to_owned(), plate);
        }
        false
    }
}
