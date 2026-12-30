use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use eframe::egui::{self, Align2, Rect, Stroke, StrokeKind, Ui, pos2, vec2};
use slicer_editor::{Command, Revision};
use slicer_engine::Slice;
use slicer_guard::Handed;
use slicer_mcp::checks::{Doubt, OpenCheck};
use slicer_mcp::{Refusal, SliceResult};
use slicer_model::PlateId;

use crate::app::App;
use crate::color;
use crate::drawer::Drawer;
use crate::edits;
use crate::layers::Toolpaths;
use crate::price;
use crate::progress::{Shown, Turn};
use crate::slicing::is_worth_showing;
use crate::text::{count, fill, text};
use crate::theme::{Icon, medium, regular, semibold};
use crate::workbench::Popup;

pub const WIDTH: f32 = 344.0;

pub struct Failure {
    code: String,
    message: String,
}

#[derive(Default)]
pub struct Work {
    pub turns: Vec<Turn>,
    failed: Vec<(String, PlateId, slicer_editor::Revision, Failure)>,
    checked_once: Vec<(String, PlateId, String)>,
    pub is_checking: bool,
    has_details: bool,
    dismissed: Vec<(String, String, String)>,
    is_measuring: bool,
    floating: Option<(Arc<Slice>, Vec<[f32; 3]>)>,
    pub layers: Option<Layers>,
}

impl Work {
    pub fn forget(&mut self) {
        (self.layers, self.floating) = (None, None);
        (self.failed, self.checked_once) = (Vec::new(), Vec::new());
        self.is_checking = false;
    }
}

pub struct Layers {
    pub slice: Arc<Slice>,
    loading: Option<Receiver<Option<Toolpaths>>>,
    pub paths: Option<Arc<Toolpaths>>,
    pub at: usize,
    pub only_support: bool,
    stop_at: Option<usize>,
    playing: Option<std::time::Instant>,
    plays: bool,
}

fn played(share: f64) -> f64 {
    let share = share.clamp(0.0, 1.0);
    share.powf(1.9) * (1.0 + 0.9 * (1.0 - share))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Fix {
    Arrange,
    MergeColors,
    AdaptSettings,
    Purge,
    Settings,
    UnusedColors,
    Again,
    Support,
    SupportEverywhere,
    HybridSupport,
    Turn,
    Model,
}

struct Issue {
    key: String,
    content: String,
    is_asked_every_time: bool,
    words: String,
    details: Option<String>,
    piece: Option<String>,
    fix: Vec<Fix>,
    stops: bool,
    model: Option<OpenCheck>,
}

fn fix_for(key: &str) -> Vec<Fix> {
    vec![match key {
        "note_floating" | "note_overhang" | "note_unknown" | "note_empty_layer" => return vec![Fix::Support, Fix::Turn],
        "note_only_from_plate" => return vec![Fix::SupportEverywhere, Fix::Turn],
        "note_too_tall" => Fix::Turn,
        "note_wrong_plate" | "note_tower" => Fix::Settings,
        "note_too_close" | "note_keep_out" | "tower_crosses" | "tower_in_support" | "tower_touches_support" | "head_hits_piece" | "pieces_cross" | "merged_pieces" | "pieces_collide" | "tower_collides" | "tower_outside" | "support_outside" | "piece_outside" | "outside_plate" | "unreachable" => Fix::Arrange,
        "tower_without_place" => return vec![Fix::Arrange, Fix::MergeColors],
        "too_many_colors" => Fix::MergeColors,
        "other_printer" => Fix::AdaptSettings,
        "blank_purge" => Fix::Purge,
        "failed" | "settings_refused" | "setting_ignored" | "setting_unused" | "spiral_impossible" | "plate_type_unsuitable" | "temperatures_differ" => Fix::Settings,
        "layers_need_other_support" => return vec![Fix::HybridSupport, Fix::Settings],
        "unused_color" => Fix::UnusedColors,
        "crashed" | "bad_result" | "timed_out" | "busy" | "not_enough_memory" | "out_of_memory" | "disk_full" | "disk" | "no_protection" | "engine_missing" => Fix::Again,
        _ => return Vec::new(),
    }]
}

fn label_of(fix: Fix) -> &'static str {
    match fix {
        Fix::Arrange => text("check.arrange"),
        Fix::MergeColors => text("machine.merge_link"),
        Fix::AdaptSettings => text("check.adapt"),
        Fix::Purge => text("check.purge"),
        Fix::Settings => text("check.settings"),
        Fix::UnusedColors => text("check.unused"),
        Fix::Again => text("check.again"),
        Fix::Support | Fix::SupportEverywhere => text("check.support"),
        Fix::HybridSupport => text("check.hybrid_support"),
        Fix::Turn => text("check.turn"),
        Fix::Model => text("check.model_fix"),
    }
}

fn model_words(doubt: &Doubt) -> String {
    let number = |value: f64| slicer_language::decimal(&format!("{value:.1}"));
    match doubt {
        Doubt::Thin { width, needed, is_neck } => fill(if *is_neck { "check.model_neck" } else { "check.model_joint" }, &[("width", &number(*width)), ("needed", &number(*needed))]),
        Doubt::Specks { count, .. } => fill("check.model_specks", &[("count", &count.to_string())]),
        Doubt::Falls { is_aside: true, .. } => text("check.model_leans").to_owned(),
        Doubt::Falls { .. } => text("check.model_foot").to_owned(),
    }
}

fn model_fix(doubt: &Doubt) -> &'static str {
    match doubt {
        Doubt::Thin { .. } => text("check.reinforce"),
        Doubt::Specks { .. } => text("check.clean"),
        Doubt::Falls { .. } => text("check.brim"),
    }
}

pub fn duration(seconds: u64) -> String {
    let minutes = seconds.div_ceil(60);
    match (minutes / 60, minutes % 60) {
        (0, minutes) => fill("totals.minutes", &[("minutes", &minutes.to_string())]),
        (hours, minutes) => fill("totals.hours", &[("hours", &hours.to_string()), ("minutes", &format!("{minutes:02}"))]),
    }
}

#[derive(Clone)]
pub struct HandedOver {
    id: u64,
    tab: String,
    plate: PlateId,
    revision: Revision,
    program: &'static str,
    words: &'static str,
    is_open: bool,
}

pub fn weight(grams: f64) -> String {
    fill("totals.grams", &[("grams", &if grams < 100.0 { slicer_language::decimal(&format!("{grams:.1}")) } else { format!("{grams:.0}") })])
}

impl App {
    pub fn place(&self) -> (String, PlateId) {
        let tab = &self.tabs[self.active];
        (tab.id.clone(), tab.view().id.clone())
    }

    pub fn result_of(&self, plate: usize) -> Option<&SliceResult> {
        let tab = &self.tabs[self.active];
        self.desk.workspace().slice_of(&tab.id, &tab.plates.get(plate)?.id)
    }

    pub fn slice_details(&self) -> Option<Arc<Slice>> {
        let details = self.result_of(self.tabs[self.active].plate)?.details.0.clone()?;
        details.downcast::<Slice>().ok()
    }

    pub fn slice_plates(&mut self) {
        self.look_for_profiles();
        self.ui.report = None;
        let tab = &self.tabs[self.active];
        let wanted: Vec<usize> = if self.ui.is_whole_file() { (0..tab.plates.len()).collect() } else { vec![tab.plate] };
        let id = tab.id.clone();
        let plates: Vec<PlateId> = wanted.into_iter().filter(|plate| self.result_of(*plate).is_none()).map(|plate| self.tabs[self.active].plates[plate].id.clone()).collect();
        let positions: Vec<usize> = self.tabs[self.active].plates.iter().enumerate().filter(|(_, view)| plates.contains(&view.id)).map(|(at, _)| at).collect();
        if self.asks_about_commands(&positions, false) {
            return;
        }
        self.work.failed.retain(|(tab, known, _, _)| *tab != id || !plates.contains(known));
        self.ask_for_slices(plates);
    }

    pub fn has_failed(&self, plate: usize) -> bool {
        let tab = &self.tabs[self.active];
        let Some(view) = tab.plates.get(plate) else { return false };
        let revision = self.editor().plate_revision(&view.id);
        self.work.failed.iter().any(|(known, at, when, _)| (known, at, *when) == (&tab.id, &view.id, revision))
    }

    pub fn sliced(&mut self, tab: &str, plate: &PlateId, refusal: Option<Refusal>) {
        let was_cancelled = matches!(refusal, Some(Refusal::Cancelled));
        let was_live = self.live.ended(tab, plate, was_cancelled);
        let was_asked = self.turn_ended(tab, plate, was_cancelled);
        self.unit_prices.refresh();
        let (code, message) = match refusal {
            None => {
                let is_visible = !self.tabs.is_empty() && self.place() == (tab.to_owned(), plate.clone());
                if was_asked && is_visible {
                    self.show_layers(true);
                    let plays = !self.is_software() && !self.system_theme.is_still;
                    if let Some(layers) = &mut self.work.layers {
                        layers.plays = plays;
                    }
                }
                if was_asked {
                    self.tell_finished(tab, plate, None);
                }
                return;
            }
            Some(Refusal::Cancelled) => return,
            Some(Refusal::NotAvailable(_)) => ("engine_missing".to_owned(), text("slicing.no_profiles").to_owned()),
            Some(Refusal::Failed { code, message }) => (code, message),
        };
        eprintln!("slicing failed: {code}");
        if was_live && !was_asked && code == "engine_missing" {
            self.live.pause();
            return;
        }
        let Some(file) = self.desk.workspace().tabs().iter().find(|file| file.id == tab) else { return };
        let revision = file.editor.plate_revision(plate);
        if !was_live || was_asked {
            self.tell_finished(tab, plate, Some(&message));
        }
        self.work.failed.push((tab.to_owned(), plate.clone(), revision, Failure { code, message }));
        if (!was_live || was_asked) && !self.tabs.is_empty() && self.place() == (tab.to_owned(), plate.clone()) {
            self.open_check();
        }
    }

    pub fn open_check(&mut self) {
        self.ui.drawer = None;
        self.work.is_checking = true;
    }

    fn issues(&self) -> Vec<Issue> {
        let (tab, plate) = self.place();
        let revision = self.editor().plate_revision(&plate);
        let failed = self.work.failed.iter().filter(|(known, at, when, _)| (known, at, *when) == (&tab, &plate, revision));
        let mut issues: Vec<Issue> =
            failed.map(|(_, _, _, failure)| Issue { key: failure.code.clone(), content: String::new(), is_asked_every_time: false, words: failure.message.clone(), details: None, piece: None, fix: fix_for(&failure.code), stops: true, model: None }).collect();
        const TOWER: &str = "tower_without_place";
        if self.lacks_place_for_tower() && !issues.iter().any(|issue| issue.key == TOWER) {
            issues.push(Issue { key: TOWER.to_owned(), content: String::new(), is_asked_every_time: false, words: text("app.tower_without_place").to_owned(), details: None, piece: None, fix: fix_for(TOWER), stops: true, model: None });
        }
        if let Some(slice) = self.slice_details() {
            issues.extend(slice.report.findings.iter().filter(|finding| is_worth_showing(finding) && finding.key() != "own_commands").map(|finding| Issue {
                key: finding.key().to_owned(),
                content: finding.content(&slice.report.tools),
                is_asked_every_time: finding.is_asked_at_every_print(),
                words: format!("{} {}", finding.cause_naming(&crate::notices::setting_words), finding.advice()),
                details: finding.original().filter(|_| finding.key() == "note_unknown").map(str::to_owned),
                piece: finding.original().and_then(slicer_engine::named_piece).map(str::to_owned),
                fix: fix_for(finding.key()),
                stops: finding.stops_printing(),
                model: None,
            }));
        }
        let models = self.desk.workspace().checks(&tab).into_iter().filter(|open| open.plate == plate && !self.is_dismissed(&tab, open));
        issues.extend(models.map(|open| Issue { key: open.check.key().to_owned(), content: open.check.content(), is_asked_every_time: false, words: model_words(&open.check.doubt), details: None, piece: None, fix: vec![Fix::Model], stops: false, model: Some(open) }));
        issues.sort_by_key(|issue| !issue.stops);
        issues
    }

    fn is_dismissed(&self, tab: &str, open: &OpenCheck) -> bool {
        self.work.dismissed.iter().any(|(own, key, content)| (own.as_str(), key.as_str(), content) == (tab, open.check.key(), &open.check.content()))
    }

    fn measure_after(&mut self, tab: String, fixed: OpenCheck) {
        let Some(object) = self.document().objects.get(&fixed.object).cloned() else { return };
        self.work.is_measuring = true;
        let work = move || slicer_mcp::checks::measure(&object, &std::sync::atomic::AtomicBool::new(false));
        self.later(work, move |app, checks| {
            app.work.is_measuring = false;
            let left = app.desk.workspace_mut().measured_again(&tab, &fixed, checks.unwrap_or_default());
            app.ui.notice = Some(match (left.map(|left| left.doubt), &fixed.check.doubt) {
                (Some(Doubt::Thin { width, .. }), _) => fill("check.still_thin", &[("width", &slicer_language::decimal(&format!("{width:.1}")))]),
                (Some(_), _) => text("check.still_there").to_owned(),
                (None, Doubt::Falls { .. }) => text("check.brim_done").to_owned(),
                (None, _) => text("check.solved").to_owned(),
            });
        });
    }

    pub fn issue_count(&self) -> usize {
        self.issues().iter().filter(|issue| !self.is_accepted(issue)).count()
    }

    fn is_accepted(&self, issue: &Issue) -> bool {
        if issue.stops {
            return false;
        }
        let (tab, plate) = self.place();
        if issue.is_asked_every_time {
            return self.work.checked_once.iter().any(|(own, at, content)| (own, at, content) == (&tab, &plate, &issue.content));
        }
        self.document().plates.iter().find(|own| own.id == plate).is_some_and(|own| own.has_accepted(&issue.key, &issue.content))
    }

    fn accept(&mut self, issue: &Issue, is_accepted: bool) {
        if issue.stops {
            return;
        }
        let (tab, plate) = self.place();
        if issue.is_asked_every_time {
            self.work.checked_once.retain(|(own, at, content)| (own, at, content) != (&tab, &plate, &issue.content));
            if is_accepted {
                self.work.checked_once.push((tab, plate, issue.content.clone()));
            }
            return;
        }
        let acceptance = self.document().plates.iter().find(|own| own.id == plate).and_then(|own| own.acceptance(&issue.key, &issue.content));
        if let Some(acceptance) = acceptance {
            let step = text(if is_accepted { "step.accept_warning" } else { "step.ask_again" });
            self.run(step, vec![Command::AcceptWarning { plate: plate.into(), acceptance, is_accepted }], None);
        }
    }

    pub fn ask_again_after_print(&mut self) {
        let (tab, plate) = self.place();
        self.work.checked_once.retain(|(own, at, _)| (own, at) != (&tab, &plate));
    }

    fn item_named(&self, name: Option<&str>) -> Option<usize> {
        let (view, document) = (self.tabs[self.active].view(), self.document());
        let is_named = |item: &usize| view.object_of(*item).and_then(|object| document.objects.get(object)).is_some_and(|object| Some(object.name.as_str()) == name);
        (0..view.items.len()).find(is_named).or(self.tabs[self.active].item()).or((!view.items.is_empty()).then_some(0))
    }

    fn support(&self, is_everywhere: bool) -> Option<Command> {
        let mut set = std::collections::BTreeMap::from([("enable_support".to_owned(), slicer_model::SettingValue::One("1".to_owned()))]);
        if is_everywhere {
            set.insert("support_on_build_plate_only".to_owned(), slicer_model::SettingValue::One("0".to_owned()));
        }
        let plate = self.tabs[self.active].view().id.clone().into();
        Some(Command::ChangeSettings { plate, section: slicer_editor::Section::Process, set, reset: Default::default() })
    }

    pub fn tidy(&mut self) {
        let (_, plate) = self.place();
        self.tidy_plates(vec![plate], None);
    }

    fn tidy_plates(&mut self, mut plates: Vec<PlateId>, gesture: Option<u64>) {
        let Some(plate) = plates.pop() else { return };
        let (id, revision) = (self.tabs[self.active].id.clone(), self.editor().revision());
        let (document, machines) = (self.document().clone(), self.machines.clone());
        let own = plate.clone();
        self.later(move || slicer_layout::tidy_plate(&document, &machines, &own), move |app, found| {
            let is_same = app.tabs.get(app.active).is_some_and(|tab| tab.id == id) && app.editor().revision() == revision;
            match found {
                Some(_) if !is_same => {}
                Some(Ok(commands)) => {
                    if !commands.is_empty() {
                        app.run(label_of(Fix::Arrange), commands, gesture);
                    } else if gesture.is_none() {
                        app.ui.notice = Some(text("check.is_tidy").to_owned());
                    }
                    app.tidy_plates(plates, gesture);
                }
                Some(Err(slicer_layout::TidyProblem::TooFull { units, fit })) if fit > 0 && gesture.is_none() => {
                    app.show_popup(Popup::TidyOver { plate, units: units as usize, fit: fit as usize });
                }
                _ => app.ui.notice = Some(text("check.no_room").to_owned()),
            }
        });
    }

    pub fn tidy_over_two(&mut self, plate: &PlateId, units: usize, fit: usize) {
        let tab = &self.tabs[self.active];
        let Some(at) = tab.plates.iter().position(|view| view.id == *plate) else { return };
        let Some(object) = tab.plates[at].pieces.first().map(|piece| piece.object.clone()) else { return };
        let label = fill("plate.copy_label", &[("label", &tab.label(at))]);
        self.gesture += 1;
        let gesture = Some(self.gesture);
        let known: Vec<PlateId> = tab.plates.iter().map(|view| view.id.clone()).collect();
        let step = label_of(Fix::Arrange);
        if !self.run(step, vec![Command::DuplicatePlate { name: None, plate: plate.clone().into(), at: Some(at + 1), label, with_pieces: true }], gesture) {
            return;
        }
        let Some(new) = self.document().plates.iter().map(|own| own.id.clone()).find(|id| !known.contains(id)) else { return };
        for (own, wanted) in [(plate, fit), (&new, units - fit)] {
            if let (Some(commands), _) = edits::set_units_on_plate(self.editor(), &object, own, wanted) {
                self.run(step, commands, gesture);
            }
        }
        self.tidy_plates(vec![new, plate.clone()], gesture);
    }

    fn apply(&mut self, fix: Fix, piece: Option<&str>) {
        let tab = &self.tabs[self.active];
        let (plate, view) = (tab.plate, tab.view());
        let machine = view.machine;
        let command = match fix {
            Fix::Arrange => return self.tidy(),
            Fix::Purge => edits::calculate_purge(self.document(), plate),
            Fix::UnusedColors => Some(Command::RemoveUnusedColors { plate: view.id.clone().into() }),
            Fix::MergeColors => return machine.into_iter().for_each(|machine| self.offer_merge(machine)),
            Fix::AdaptSettings => return machine.into_iter().for_each(|machine| self.choose_printer(machine)),
            Fix::Settings => {
                self.work.is_checking = false;
                self.ui.drawer = Some(Drawer::default());
                return;
            }
            Fix::Support => self.support(false),
            Fix::SupportEverywhere => self.support(true),
            Fix::HybridSupport => Some(Command::ChangeSettings {
                plate: view.id.clone().into(),
                section: slicer_editor::Section::Process,
                set: [("support_style".to_owned(), slicer_model::SettingValue::One("tree_hybrid".to_owned()))].into(),
                reset: Default::default(),
            }),
            Fix::Turn => {
                let Some(item) = self.item_named(piece) else { return };
                self.work.is_checking = false;
                return self.start_shaping(item, crate::shaping::Task::Lay);
            }
            Fix::Model => return,
            Fix::Again => {
                let (tab, plate) = self.place();
                self.work.failed.retain(|(known, at, _, _)| (known, at) != (&tab, &plate));
                return self.slice_plates();
            }
        };
        match command {
            Some(command) => drop(self.run(label_of(fix), vec![command], None)),
            None => self.ui.notice = Some(text("check.no_room").to_owned()),
        }
    }

    pub fn cost_of(&self, plate: usize) -> Option<price::Sliced> {
        let result = self.result_of(plate)?;
        let rolls = &self.tabs[self.active].plates[plate].rolls;
        let prices = self.desk.workspace().prices();
        let of = |slot: usize| rolls.get(slot).and_then(|roll| prices.of(&roll.kind, crate::workbench::opaque(roll.color)));
        let filaments = result.filaments.iter().map(|used| (used.grams, of(usize::from(used.slot.0)))).collect();
        Some(price::Sliced { seconds: result.seconds, energy: 0, filaments })
    }

    pub fn check_panel(&mut self, ui: &mut Ui, rect: Rect) {
        const MARGIN: f32 = 16.0;
        let theme = self.theme;
        ui.painter().rect_filled(rect, 0.0, theme.panel);
        let tab = &self.tabs[self.active];
        let title = fill("check.title", &[("plate", &tab.label(tab.plate))]);
        theme.text(ui.painter(), rect.min + vec2(MARGIN, 14.0), Align2::LEFT_TOP, &title, semibold(14.5), theme.text, WIDTH - 60.0);
        if self.icon_button(ui, pos2(rect.max.x - 22.0, rect.min.y + 22.0), 13.0, "check close", Icon::Close, true).clicked() {
            self.work.is_checking = false;
            return;
        }
        let (left, width) = (rect.min.x + MARGIN, WIDTH - 2.0 * MARGIN);
        let wide = |y: f32| Rect::from_min_size(pos2(left, y), vec2(width, 38.0));
        if let Some(shown) = self.shown_progress() {
            theme.text(ui.painter(), pos2(left, rect.min.y + 52.0), Align2::LEFT_TOP, &shown.title, semibold(15.0), theme.text, width);
            theme.text(ui.painter(), pos2(left, rect.min.y + 76.0), Align2::LEFT_TOP, &shown.detail, regular(13.0), theme.muted, width);
            return;
        }
        if self.work.is_measuring {
            theme.text(ui.painter(), pos2(left, rect.min.y + 52.0), Align2::LEFT_TOP, text("check.measuring"), semibold(15.0), theme.text, width);
            return;
        }
        let (accepted, left_over): (Vec<Issue>, Vec<Issue>) = self.issues().into_iter().partition(|issue| self.is_accepted(issue));
        if let Some(issue) = left_over.first() {
            let mut y = rect.min.y + 52.0;
            if left_over.len() > 1 {
                theme.text(ui.painter(), pos2(left, y), Align2::LEFT_TOP, &count("check.left", left_over.len()), regular(12.5), theme.muted, width);
                y += 22.0;
            }
            let galley = ui.painter().layout(issue.words.clone(), regular(14.5), theme.text, width - 28.0);
            let height = galley.size().y + 28.0;
            let card = Rect::from_min_size(pos2(left, y), vec2(width, height));
            ui.painter().rect(card, 5.0, theme.raised, Stroke::new(1.5, if issue.stops { theme.warning } else { theme.strong_line }), StrokeKind::Inside);
            ui.painter().galley(card.min + vec2(14.0, 14.0), galley, theme.text);
            y = card.max.y + 12.0;
            let (mut chosen, mut is_passed) = (None, false);
            if let Some(open) = &issue.model {
                if self.button(ui, wide(y), "zoom", text("check.zoom"), false) {
                    self.zoom_to(&open.spot);
                }
                y += 46.0;
            }
            for (at, fix) in issue.fix.iter().enumerate() {
                let name = if at == 0 { "fix".to_owned() } else { format!("fix {}", at + 1) };
                if self.button(ui, wide(y), &name, issue.model.as_ref().map_or(label_of(*fix), |open| model_fix(&open.check.doubt)), at == 0) {
                    chosen = Some((*fix, issue.piece.clone()));
                }
                y += 46.0;
            }
            if !issue.stops {
                is_passed = self.button(ui, wide(y), "pass issue", text("check.accept"), issue.fix.is_empty());
            }
            if let Some(open) = &issue.model {
                y += 52.0;
                if self.link(ui, pos2(left, y), "dismiss issue", text("check.dismiss")) {
                    let (tab, _) = self.place();
                    self.work.dismissed.push((tab, open.check.key().to_owned(), open.check.content()));
                }
            }
            if let Some(details) = &issue.details {
                y += if issue.stops { 4.0 } else { 52.0 };
                if self.link(ui, pos2(left, y), "issue details", text("check.details")) {
                    self.work.has_details = !self.work.has_details;
                }
                if self.work.has_details {
                    theme.paragraph(ui.painter(), pos2(left, y + 24.0), details, regular(12.0), theme.muted, width);
                }
            }
            if is_passed {
                self.accept(issue, true);
            }
            if let (Some(_), Some(open)) = (&chosen, &issue.model) {
                let (tab, _) = self.place();
                match self.desk.workspace_mut().fix_of(&tab, open) {
                    Some(commands) => {
                        if self.run(model_fix(&open.check.doubt), commands, None) {
                            self.measure_after(tab, open.clone());
                        }
                    }
                    None => self.ui.notice = Some(text("alert.changed").to_owned()),
                }
                return;
            }
            chosen.into_iter().for_each(|(fix, piece)| self.apply(fix, piece.as_deref()));
            return;
        }
        let plate = self.tabs[self.active].plate;
        let Some(cost) = self.cost_of(plate) else {
            self.work.is_checking = false;
            return;
        };
        let mut y = rect.min.y + 58.0;
        let mark = pos2(left + 9.0, y);
        ui.painter().circle_filled(mark, 9.0, theme.accent);
        ui.painter().add(egui::Shape::line(vec![mark + vec2(-4.0, 0.0), mark + vec2(-1.2, 3.2), mark + vec2(4.4, -3.4)], Stroke::new(1.8, theme.on_accent)));
        theme.text(ui.painter(), pos2(left + 27.0, y), Align2::LEFT_CENTER, text(if accepted.is_empty() { "check.all_good" } else { "check.accepted" }), semibold(14.0), theme.text, width);
        y += 24.0;
        let view = self.tabs[self.active].view();
        let (places, rolls, machine) = (view.places.clone(), view.rolls.clone(), view.machine);
        let missing = self.missing_price(&[plate]);
        let card = Rect::from_min_size(pos2(left, y), vec2(width, if missing.is_some() { 176.0 } else { 122.0 }));
        ui.painter().rect(card, 6.0, theme.raised, Stroke::new(1.0, theme.line), StrokeKind::Inside);
        if let Some(machine) = machine {
            theme.printer(ui.painter(), Rect::from_min_size(card.min + vec2(12.0, 9.0), vec2(46.0, 46.0)), crate::mine::picture_of(&self.machines[machine]), theme.muted);
            theme.text(ui.painter(), pos2(card.min.x + 68.0, card.min.y + 32.0), Align2::LEFT_CENTER, &self.machines[machine].name, medium(13.0), theme.muted, width - 80.0);
        }
        let numbers = card.min.y + 88.0;
        theme.text(ui.painter(), pos2(card.min.x + 14.0, numbers), Align2::LEFT_CENTER, &duration(cost.seconds), semibold(30.0), theme.text, 150.0);
        let grams: f64 = cost.filaments.iter().map(|(grams, _)| grams).sum();
        theme.text(ui.painter(), pos2(card.max.x - 14.0, numbers), Align2::RIGHT_CENTER, &weight(grams), semibold(20.0), theme.text, 130.0);
        if let Some(kind) = &missing {
            self.price_line(ui, pos2(card.min.x + 14.0, numbers + 50.0), kind);
        }
        y = self.checked_prices(ui, pos2(left, card.max.y + 12.0), width, plate);
        let used: Vec<(usize, f64)> =
            self.result_of(plate).into_iter().flat_map(|result| &result.filaments).map(|used| (usize::from(used.slot.0), used.grams)).collect();
        let most = used.iter().map(|(_, grams)| *grams).fold(0.01, f64::max);
        for place in &places {
            let Some((roll, (_, grams))) = place.slot.and_then(|slot| Some((rolls.get(slot)?, used.iter().find(|(known, _)| *known == slot)?))) else { continue };
            theme.swatch(ui.painter(), pos2(left + 9.0, y + 8.0), 8.5, roll.color);
            theme.text(ui.painter(), pos2(left + 27.0, y + 3.0), Align2::LEFT_CENTER, color::name(roll.color), medium(13.0), theme.text, 120.0);
            theme.text(ui.painter(), pos2(left + 152.0, y + 3.0), Align2::LEFT_CENTER, &place.label, regular(12.5), theme.muted, 80.0);
            theme.text(ui.painter(), pos2(left + width, y + 3.0), Align2::RIGHT_CENTER, &weight(*grams), medium(13.0), theme.text, 80.0);
            let bar = Rect::from_min_size(pos2(left + 27.0, y + 14.0), vec2((width - 27.0) * (grams / most) as f32, 6.0));
            ui.painter().rect(bar, 2.0, crate::theme::Theme::color(roll.color), Stroke::new(1.0, theme.text.gamma_multiply(0.22)), StrokeKind::Inside);
            y += 34.0;
        }
        let mut again = None;
        for (at, issue) in accepted.iter().enumerate() {
            let galley = ui.painter().layout(issue.words.clone(), regular(12.5), theme.muted, width);
            let height = galley.size().y;
            ui.painter().galley(pos2(left, y + 6.0), galley, theme.muted);
            if self.link(ui, pos2(left, y + height + 10.0), &format!("ask again {}", at + 1), text("check.ask_again")) {
                again = Some(issue);
            }
            y += height + 42.0;
        }
        if let Some(issue) = again {
            self.accept(issue, false);
        }
    }

    pub fn missing_price(&self, plates: &[usize]) -> Option<String> {
        let prices = self.desk.workspace().prices();
        plates.iter().find_map(|plate| {
            let rolls = &self.tabs[self.active].plates[*plate].rolls;
            let used = self.result_of(*plate)?.filaments.iter().filter(|used| used.grams > 0.0);
            let mut rolls = used.filter_map(|used| rolls.get(usize::from(used.slot.0)));
            let roll = rolls.find(|roll| prices.of(&roll.kind, crate::workbench::opaque(roll.color)).is_none())?;
            Some(slicer_mcp::material(&roll.kind))
        })
    }

    pub fn price_line(&mut self, ui: &mut Ui, at: egui::Pos2, kind: &str) {
        let theme = self.theme;
        let words = theme.text(ui.painter(), at, Align2::LEFT_CENTER, &fill("roll.default_question", &[("kind", kind)]), regular(13.0), theme.text, 190.0);
        let field = Rect::from_min_size(pos2(words.max.x + 10.0, at.y - 16.0), vec2(104.0, 32.0));
        let id = egui::Id::unique("missing price");
        let typed = self.ui.missing_price.get_or_insert_default();
        let valid = price::parse(typed);
        let has_focus = ui.memory(|memory| memory.has_focus(id));
        let edge = if valid.is_none() && !typed.trim().is_empty() && !has_focus { theme.warning } else { theme.accent };
        ui.painter().rect(field, 4.0, theme.panel, Stroke::new(1.5, edge), StrokeKind::Inside);
        theme.text(ui.painter(), field.left_center() + vec2(9.0, 0.0), Align2::LEFT_CENTER, "$", semibold(14.0), theme.muted, 20.0);
        let inner = Rect::from_min_max(field.min + vec2(22.0, 2.0), field.max - vec2(4.0, 2.0));
        self.ui.controls.push(("missing price".into(), inner, egui::CursorIcon::Text));
        let edit = egui::TextEdit::singleline(typed).id(id).font(semibold(14.0)).frame(egui::Frame::NONE).align(Align2::LEFT_CENTER).char_limit(12);
        let response = ui.put(inner, edit);
        if response.changed() {
            typed.retain(|letter| letter.is_ascii_digit() || letter == ',' || letter == '.');
        }
        if response.lost_focus()
            && let Some(price) = price::parse(typed)
        {
            self.ui.missing_price = None;
            self.desk.set_price(slicer_mcp::PriceFor::Material(kind.to_owned()), Some(price));
            self.unit_prices.refresh();
        }
    }

    fn ring_marks(&self, ui: &Ui, rect: Rect, spots: impl Iterator<Item = [f32; 3]>) {
        const RING: f32 = 15.0;
        let painter = ui.painter().with_clip_rect(rect);
        let camera = &self.tabs[self.active].camera;
        for spot in spots {
            let Some(at) = camera.project(glam::DVec3::from(spot.map(f64::from))) else { continue };
            let at = rect.min + vec2(at.x as f32, at.y as f32);
            painter.circle_stroke(at, RING, Stroke::new(6.0, self.theme.panel));
            painter.circle_stroke(at, RING, Stroke::new(3.0, self.theme.warning));
        }
    }

    pub fn floating_marks(&mut self, ui: &Ui, rect: Rect) {
        if self.work.is_checking {
            let first = self.issues().into_iter().find(|issue| !self.is_accepted(issue)).and_then(|issue| issue.model);
            self.ring_marks(ui, rect, first.into_iter().map(|open| open.spot.point.map(|value| value as f32)));
        }
        if let Some(slice) = self.slice_details().filter(|_| self.work.is_checking) {
            let spots = slice.report.findings.iter().flat_map(slicer_engine::Finding::spots);
            self.ring_marks(ui, rect, spots.map(|spot| spot.place()));
        }
        let is_open = |issue: &Issue| issue.key == "note_floating" && !self.is_accepted(issue);
        if !self.work.is_checking || !self.issues().iter().any(is_open) {
            return;
        }
        let Some(slice) = self.slice_details() else { return };
        let Some((_, spots)) = self.work.floating.as_ref().filter(|(known, _)| Arc::ptr_eq(known, &slice)) else {
            self.work.floating = Some((Arc::clone(&slice), Vec::new()));
            let own = Arc::clone(&slice);
            return self.later(move || own.toolpaths().map(|sliced| slicer_engine::floating(&sliced)).unwrap_or_default(), move |app, spots| {
                app.work.floating = Some((slice, spots.unwrap_or_default()));
            });
        };
        self.ring_marks(ui, rect, spots.iter().copied());
    }

    pub fn check_words(&self) -> Option<&'static str> {
        let issues = self.issues();
        if issues.iter().any(|issue| !self.is_accepted(issue)) {
            return None;
        }
        Some(if issues.is_empty() { text("check.all_good") } else { text("check.accepted") })
    }

    pub fn has_open_issue(&self) -> bool {
        let issues = self.issues();
        issues.iter().any(|issue| !self.is_accepted(issue))
    }

    fn handed_over(&self, plate: usize) -> Option<&HandedOver> {
        let tab = &self.tabs[self.active];
        let id = &tab.plates[plate].id;
        let given = self.handed.iter().find(|given| given.tab == tab.id && given.plate == *id)?;
        (given.revision == self.editor().plate_revision(id)).then_some(given)
    }

    pub fn handed_words(&self, plate: usize) -> Option<&'static str> {
        self.handed_over(plate).filter(|given| given.is_open).map(|given| given.words)
    }

    pub fn handing_over(&self) -> Option<Shown> {
        let given = self.handed_over(self.tabs[self.active].plate).filter(|given| !given.is_open)?;
        Some(Shown { title: fill("check.handing", &[("app", given.program)]), detail: String::new(), share: None, is_claude: false, can_cancel: false })
    }

    pub fn hand_to_program(&mut self) {
        let (Some(slice), Some(machine)) = (self.slice_details(), self.tabs[self.active].view().machine) else { return };
        let is_bambu = self.machines[machine].printer_model.starts_with("Bambu");
        let (program, name) =
            if is_bambu { ("com.bambulab.BambuStudio", text("machine.bambu_app")) } else { ("com.anycubic.AnycubicSlicer", text("machine.anycubic_app")) };
        let tab = &self.tabs[self.active];
        let label = tab.label(tab.plate);
        let view = tab.view();
        let loaded = view.places.iter().filter_map(|place| {
            let slot = place.slot.filter(|slot| view.used.contains(slot))?;
            Some(format!("{}: {}", place.label, color::name(view.rolls.get(slot)?.color)))
        });
        let rolls = loaded.collect::<Vec<_>>().join(", ");
        let (at, plate) = self.place();
        let words = text(if is_bambu { "check.in_bambu" } else { "check.in_anycubic" });
        let revision = self.editor().plate_revision(&plate);
        self.gesture += 1;
        let id = self.gesture;
        self.handed.retain(|known| (&known.tab, &known.plate) != (&at, &plate));
        self.handed.push(HandedOver { id, tab: at, revision, plate, program: name, words, is_open: false });
        let file = if is_bambu { self.file().path.as_deref().and_then(|path| Some(path.file_stem()?.to_string_lossy().into_owned())).unwrap_or(label) } else { label };
        let (sender, ctx) = (self.sender.clone(), self.ctx.clone());
        let work = move || {
            crate::print::hand_over(&slice, &file, program, &mut |step| {
                let rolls = rolls.clone();
                let _ = sender.send(crate::app::Message::Then(Box::new(move |app| app.handed_step(id, step, name, &rolls))));
                ctx.request_repaint();
            });
        };
        self.later(work, move |app, done| {
            if done.is_none() {
                app.handed_step(id, Handed::Failed { reason: "it crashed".to_owned() }, name, "");
            }
        });
    }

    fn handed_step(&mut self, id: u64, step: Handed, name: &str, rolls: &str) {
        let key = match step {
            Handed::Opening => return,
            Handed::Opened => "check.handed",
            Handed::Unconfirmed => "check.handed_unsure",
            Handed::Missing => "check.no_program",
            Handed::AlreadyOpen => "check.program_open",
            Handed::Failed { reason } => {
                eprintln!("not handed over: {reason}");
                "check.not_handed"
            }
        };
        if key == "check.handed" {
            self.handed.iter_mut().filter(|given| given.id == id).for_each(|given| given.is_open = true);
            if let Some(given) = self.handed.iter().find(|given| given.id == id) {
                let tab = self.tabs.iter().find(|tab| tab.id == given.tab);
                let view = tab.and_then(|tab| Some((tab, tab.plates.iter().position(|plate| plate.id == given.plate)?)));
                if let Some((tab, plate)) = view {
                    let printer = tab.plates[plate].machine.and_then(|machine| self.machines.get(machine)).map_or("", |machine| machine.name.as_str());
                    let id = format!("official-{}-{id}", slicer_mcp::now());
                    self.desk.workspace().note_print(&id, &given.tab, &given.plate, &tab.label(plate), printer, slicer_mcp::PrintState::OpenedInOfficialProgram);
                }
            }
        } else {
            self.handed.retain(|given| given.id != id);
        }
        let next = text(if name == text("machine.bambu_app") { "check.next_bambu" } else { "check.next_anycubic" });
        let words = fill(key, &[("app", name), ("next", next), ("rolls", rolls)]);
        if ["check.handed", "check.handed_unsure"].contains(&key) { self.tell(words, None) } else { self.alert(words, None) }
    }

    pub fn show_layer(&mut self, layer: usize) {
        self.show_layers(true);
        if let Some(layers) = &mut self.work.layers {
            layers.stop_at = Some(layer);
            self.ui.drawer = None;
            self.work.is_checking = true;
        }
    }

    pub fn show_layers(&mut self, shown: bool) {
        self.work.layers = None;
        let Some(slice) = self.slice_details().filter(|_| shown) else { return };
        let (sender, loading) = channel();
        let (own, ctx) = (Arc::clone(&slice), self.ctx.clone());
        std::thread::spawn(move || {
            let paths = own.toolpaths().ok().map(|sliced| Toolpaths::new(&sliced));
            let _ = sender.send(paths);
            ctx.request_repaint();
        });
        let is_joined = slice.report.findings.iter().any(|finding| finding.key() == "merged_pieces");
        let crossed = slice.report.findings.iter().flat_map(slicer_engine::Finding::spots).map(|spot| spot.place()[2]).reduce(f32::min);
        let layer = |height: f32| (height / slice.report.height.max(0.01) * slice.report.layers as f32).round().max(1.0) as usize - 1;
        let stop_at = crossed.map(layer).or(is_joined.then_some(0));
        self.work.layers = Some(Layers { slice, loading: Some(loading), paths: None, at: 0, only_support: false, stop_at, playing: None, plays: false });
        (self.hover, self.preview) = (None, None);
    }

    pub fn follow_layers(&mut self) {
        let current = if self.tabs.is_empty() { None } else { self.slice_details() };
        let Some(layers) = &mut self.work.layers else { return };
        if !current.is_some_and(|current| Arc::ptr_eq(&current, &layers.slice)) {
            self.work.layers = None;
            return;
        }
        let Some(found) = layers.loading.as_ref().and_then(|loading| loading.try_recv().ok()) else { return };
        layers.loading = None;
        match found {
            Some(paths) => {
                layers.at = layers.stop_at.unwrap_or(usize::MAX).min(paths.count().saturating_sub(1));
                layers.paths = Some(Arc::new(paths));
                if std::mem::take(&mut layers.plays) && layers.stop_at.is_none() {
                    (layers.at, layers.playing) = (0, Some(std::time::Instant::now()));
                }
            }
            None => {
                self.work.layers = None;
                self.alert(text("layers.unreadable").to_owned(), None);
            }
        }
    }

    pub fn play_layers(&mut self, ctx: &egui::Context) {
        const LENGTH: f64 = 3.0;
        let Some(layers) = &mut self.work.layers else { return };
        let (Some(started), Some(paths)) = (layers.playing, &layers.paths) else { return };
        let last = paths.count().saturating_sub(1);
        let is_skipped = ctx.input(|input| input.pointer.any_pressed() || input.events.iter().any(|event| matches!(event, egui::Event::Key { pressed: true, .. })));
        let share = started.elapsed().as_secs_f64() / LENGTH;
        if share >= 1.0 || is_skipped {
            (layers.at, layers.playing) = (last, None);
        } else {
            layers.at = (played(share) * last as f64).round() as usize;
        }
        ctx.request_repaint();
    }

    pub fn layer_controls(&mut self, ui: &mut Ui, rect: Rect) {
        if self.slice_details().is_none() {
            return;
        }
        let theme = self.theme;
        let is_shown = self.work.layers.is_some();
        let bar = Rect::from_min_size(rect.min + vec2(12.0, 12.0), vec2(176.0, 30.0));
        ui.interact(bar, egui::Id::unique("layer switch"), egui::Sense::click());
        ui.painter().rect(bar, 5.0, theme.hover, Stroke::new(1.0, theme.line), StrokeKind::Inside);
        for (index, (name, label)) in [("pieces", text("layers.pieces")), ("layers", text("layers.layers"))].into_iter().enumerate() {
            let half = Rect::from_min_size(bar.min + vec2(index as f32 * 88.0, 0.0), vec2(88.0, 30.0)).shrink(2.5);
            let selected = is_shown == (index == 1);
            let response = self.click(ui, half, format!("show {name}"));
            if selected {
                ui.painter().rect(half, 3.5, theme.raised, Stroke::new(1.0, theme.strong_line), StrokeKind::Inside);
            }
            theme.text(ui.painter(), half.center(), Align2::CENTER_CENTER, label, medium(12.5), if selected { theme.text } else { theme.muted }, 84.0);
            if response.clicked() && !selected {
                self.show_layers(index == 1);
            }
        }
        let Some(layers) = &self.work.layers else { return };
        let Some(paths) = layers.paths.clone() else {
            theme.text(ui.painter(), rect.center(), Align2::CENTER_CENTER, text("app.loading"), medium(15.0), theme.muted, 200.0);
            return;
        };
        let (at, only_support, last) = (layers.at, layers.only_support, paths.count().saturating_sub(1));
        if paths.outside.iter().any(|bead| bead.color & crate::layers::SUPPORT != 0) {
            let button = Rect::from_min_size(bar.right_top() + vec2(8.0, 0.0), vec2(90.0, 30.0));
            let response = self.click(ui, button, "show supports");
            let edge = if only_support { Stroke::new(2.0, theme.accent) } else { Stroke::new(1.0, theme.strong_line) };
            ui.painter().rect(button, 5.0, theme.raised, edge, StrokeKind::Inside);
            theme.text(ui.painter(), button.center(), Align2::CENTER_CENTER, text("settings.supports"), medium(12.5), theme.text, 84.0);
            if response.clicked()
                && let Some(layers) = &mut self.work.layers
            {
                layers.only_support = !only_support;
            }
        }
        let track = Rect::from_min_max(pos2(rect.max.x - 46.0, rect.min.y + 66.0), pos2(rect.max.x - 18.0, rect.max.y - 90.0));
        let repeat = self.icon_button(ui, pos2(track.max.x - 9.0, track.max.y + 24.0), 13.0, "play layers", Icon::Play, !self.is_software());
        if repeat.on_hover_text(text("layers.play")).clicked()
            && let Some(layers) = &mut self.work.layers
        {
            layers.playing = Some(std::time::Instant::now());
        }
        let response = ui.interact(track, egui::Id::unique("layer slider"), egui::Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::PointingHand);
        self.ui.controls.push(("layer slider".into(), track, egui::CursorIcon::PointingHand));
        let x = track.max.x - 9.0;
        let y = |layer: usize| track.max.y - track.height() * layer as f32 / last.max(1) as f32;
        ui.painter().line_segment([pos2(x, track.min.y), pos2(x, track.max.y)], Stroke::new(3.0, theme.strong_line));
        let mut drawn = f32::MAX;
        for change in &paths.changes {
            if (y(*change) - drawn).abs() >= 3.0 {
                drawn = y(*change);
                ui.painter().line_segment([pos2(x - 7.0, drawn), pos2(x - 2.0, drawn)], Stroke::new(1.5, theme.accent));
            }
        }
        ui.painter().circle(pos2(x, y(at)), 8.0, theme.accent, Stroke::new(2.0, theme.raised));
        let height = slicer_language::decimal(&format!("{:.2}", paths.heights.get(at).copied().unwrap_or(0.0)));
        let words = fill("layers.at", &[("layer", &(at + 1).to_string()), ("count", &paths.count().to_string()), ("height", &height)]);
        let galley = ui.painter().layout_no_wrap(words, medium(12.5), theme.text);
        let label = Rect::from_min_size(pos2(x - 22.0 - galley.size().x - 16.0, y(at) - 13.0), galley.size() + vec2(16.0, 11.0));
        ui.painter().rect(label, 4.0, theme.raised, Stroke::new(1.0, theme.line), StrokeKind::Outside);
        ui.painter().galley(label.min + vec2(8.0, 5.5), galley, theme.text);
        if (response.dragged() || response.clicked() || response.drag_started())
            && let Some(pointer) = response.interact_pointer_pos()
            && let Some(layers) = &mut self.work.layers
        {
            layers.playing = None;
            layers.at = ((track.max.y - pointer.y) / track.height() * last as f32).round().clamp(0.0, last as f32) as usize;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_animation_starts_slowly_and_ends_at_the_top() {
        assert_eq!((played(0.0), played(1.0), played(7.0)), (0.0, 1.0, 1.0));
        let steps: Vec<f64> = (0..=60).map(|step| played(f64::from(step) / 60.0)).collect();
        assert!(steps.windows(2).all(|pair| pair[0] <= pair[1]) && steps[15] < 0.13 && steps[45] > 0.6);
    }

    #[test]
    fn times_and_weights_read_naturally() {
        assert!(duration(27_600).contains('7') && duration(27_600).contains("40"));
        assert!(duration(59).contains('1') && !duration(59).contains('0'));
        assert!(weight(3.12).contains("3,1") && weight(124.4).contains("124"));
    }
}
