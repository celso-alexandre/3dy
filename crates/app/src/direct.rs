use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Rect, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, pos2, vec2};
use slicer_editor::Revision;
use slicer_guard::{AsOwn, Link};
use slicer_mcp::PrintState;
use slicer_model::PlateId;
use slicer_printers::{
    Added, Approved, Contact, Control, Deleted, Event, FileList, Following, Heard, JobState, Model, NotApproved, Pair, PersonsClick, Phase, Printer, Reason, Roll, Secret, Seen, Stored, propose,
};

use crate::app::App;
use crate::check::{WIDTH, duration};
use crate::color;
use crate::text::{count, fill, text};
use crate::theme::{Icon, inset, medium, regular, semibold};
use crate::workbench::Popup;

const MARGIN: f32 = 16.0;
const AGAIN: Duration = Duration::from_secs(20);
const LONGEST_FIELD: usize = 64;

struct Watch(Arc<AtomicBool>);

impl Drop for Watch {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

fn watch(following: &Following, ctx: egui::Context) -> io::Result<Watch> {
    const CALM: Duration = Duration::from_millis(120);
    let link = Link::from_file(following.wait_on().as_own().try_clone_to_owned()?)?;
    let is_over = Arc::new(AtomicBool::new(false));
    let is_stopped = Arc::clone(&is_over);
    std::thread::Builder::new().name("printer".to_owned()).spawn(move || {
        while !is_stopped.load(Ordering::Acquire) {
            match link.is_ready(Duration::from_millis(500)) {
                Ok(true) => {
                    ctx.request_repaint();
                    std::thread::sleep(CALM);
                }
                Ok(false) => {}
                Err(_) => return,
            }
        }
    })?;
    Ok(Watch(is_over))
}

struct Contacted {
    following: Following,
    _watch: Watch,
}

struct Sent {
    job: String,
    tab: String,
    plate: PlateId,
    revision: Revision,
    label: String,
    pairs: Vec<Pair>,
    sent: u64,
    of: u64,
    is_uploaded: bool,
    ended: Option<Instant>,
}

pub struct Own {
    pub printer: Printer,
    contact: Option<Contacted>,
    is_asking: bool,
    asked: Option<Instant>,
    seen: Option<Seen>,
    seen_at: Option<Instant>,
    last_here: Option<Seen>,
    refused: Option<Reason>,
    problem: Option<Reason>,
    sent: Option<Sent>,
    pub files: Option<FileList>,
    pub files_refused: Option<Reason>,
    pub deleting: Option<(usize, usize)>,
    pub deleted: Option<Deleted>,
    pub pictures: HashMap<Stored, Option<TextureHandle>>,
    tells_when_free: bool,
    noted: Option<(String, PrintState)>,
    pub asked_pictures: usize,
}

pub struct Ready {
    tab: String,
    plate: PlateId,
    revision: Revision,
    approved: Approved,
    places: Vec<Option<u8>>,
    choosing: Option<usize>,
}

#[derive(Clone, Default)]
pub struct Adding {
    model: usize,
    address: String,
    code: String,
    instead_of: Option<String>,
    is_working: bool,
    problem: Option<String>,
}

pub enum Panel {
    Print { printer: String, ready: Option<Box<Ready>>, is_clear: bool, problem: Option<String> },
    Follow { printer: String, is_stopping: bool },
    Add(Adding),
}

#[derive(Default)]
pub struct Direct {
    has_looked: bool,
    pub own: Vec<Own>,
    pub panel: Option<Panel>,
    pub shelf: Option<crate::stored::Shelf>,
}

pub const MODELS: [(Model, usize); 3] = [(Model::KobraX, 0), (Model::KobraXAce, 1), (Model::A1Mini, 2)];

fn print_state(is: &JobState) -> PrintState {
    match is {
        JobState::Sending => PrintState::Sending,
        JobState::Running => PrintState::Printing,
        JobState::Unclear => PrintState::Unclear,
        JobState::Finished => PrintState::Finished,
        JobState::Failed => PrintState::Failed,
        JobState::Stopped => PrintState::Stopped,
        JobState::Ended => PrintState::EndedUnknownHow,
        JobState::Refused(_) | JobState::NotStarted => PrintState::NotStarted,
    }
}

fn from_helper<T>(work: impl FnOnce(slicer_printers::Door) -> io::Result<T>) -> io::Result<T> {
    let door = slicer_printers::through(slicer_guard::helper().ok_or(io::ErrorKind::NotFound)?);
    work(&door)
}

fn megabytes(bytes: u64) -> String {
    slicer_language::decimal(&format!("{:.1}", bytes as f64 / 1e6))
}

impl Own {
    fn new(printer: Printer) -> Self {
        Self {
            printer,
            contact: None,
            is_asking: false,
            asked: None,
            seen: None,
            seen_at: None,
            last_here: None,
            refused: None,
            problem: None,
            sent: None,
            files: None,
            files_refused: None,
            deleting: None,
            deleted: None,
            pictures: HashMap::new(),
            tells_when_free: false,
            noted: None,
            asked_pictures: 0,
        }
    }

    pub fn is_here(&self) -> bool {
        self.contact.is_some() && self.seen.as_ref().is_some_and(|seen| seen.contact == Contact::Here)
    }

    pub fn phase(&self) -> Phase {
        self.seen.as_ref().map_or(Phase::Unknown, |seen| seen.state.phase)
    }

    pub fn is_printing(&self) -> bool {
        matches!(self.phase(), Phase::Printing | Phase::Paused | Phase::Preparing | Phase::Busy)
    }

    pub fn seen_file(&self) -> Option<String> {
        self.seen.as_ref()?.state.file.clone()
    }

    pub fn following(&self) -> Option<&Following> {
        self.contact.as_ref().map(|contact| &contact.following)
    }

    fn job(&self) -> Option<(&str, &JobState)> {
        self.seen.as_ref()?.job.as_ref().map(|job| (job.job.as_str(), &job.is))
    }

    fn news_for_the_log(&mut self) -> Option<(String, PrintState, bool, Option<u8>)> {
        let (job, is) = self.job()?;
        let state = print_state(is);
        let (job, before) = (job.to_owned(), self.noted.take());
        let is_same_job = before.as_ref().is_some_and(|(known, _)| *known == job);
        let was = before.filter(|_| is_same_job).map(|(_, state)| state);
        self.noted = Some((job.clone(), state));
        let percent = self.seen.as_ref().and_then(|seen| seen.state.percent);
        (was != Some(state)).then_some((job, state, was == Some(PrintState::Printing), percent))
    }

    fn is_running_ours(&self) -> bool {
        self.is_printing() && matches!(self.job(), Some((_, JobState::Running)))
    }

    fn printed_on(&self) -> Option<&Seen> {
        let is_open = !matches!(self.job(), Some((_, is)) if !matches!(is, JobState::Running));
        self.last_here.as_ref().filter(|last| !self.is_here() && is_open && own_is_printing(last.state.phase))
    }

    fn why_official(&self) -> Option<&Reason> {
        self.seen.as_ref().and_then(|seen| seen.official_program.as_ref())
    }

    fn lost(&self) -> Option<&Reason> {
        match self.seen.as_ref().map(|seen| &seen.contact) {
            Some(Contact::Lost(reason)) => Some(reason),
            _ => self.refused.as_ref(),
        }
    }

    fn hear(&mut self, heard: Heard) -> Option<Reason> {
        match heard {
            Heard::Event(Event::Seen(seen)) => {
                if seen.contact == Contact::Here {
                    self.seen_at = Some(Instant::now());
                    self.last_here = Some(seen.clone());
                    self.refused = None;
                }
                let is_ended = seen.job.as_ref().is_some_and(|job| matches!(job.is, JobState::Finished | JobState::Failed | JobState::Stopped | JobState::Ended));
                if let Some(sent) = self.sent.as_mut().filter(|sent| is_ended && sent.ended.is_none() && seen.job.as_ref().is_some_and(|job| job.job == sent.job)) {
                    sent.ended = Some(Instant::now());
                }
                self.seen = Some(seen);
            }
            Heard::Event(Event::Upload { job, sent, of }) => {
                if let Some(own) = self.sent.as_mut().filter(|own| own.job == job) {
                    (own.sent, own.of) = (sent, of);
                }
            }
            Heard::Event(Event::Uploaded { job }) => {
                let (Some(own), Some(contact)) = (self.sent.as_mut().filter(|own| own.job == job && !own.is_uploaded), &self.contact) else { return None };
                own.is_uploaded = true;
                let by = PersonsClick { plate_is_clear: true, rolls_are_right: true };
                if contact.following.start(&job, own.pairs.clone(), by).is_err() {
                    self.sent = None;
                    return Some(Reason::ConnectionLost);
                }
            }
            Heard::Event(Event::UploadFailed { job, why }) => {
                if self.sent.take_if(|own| own.job == job).is_some() && why != Reason::Cancelled {
                    return Some(why);
                }
            }
            Heard::Event(Event::Refused { order, why }) => {
                if matches!(order.as_str(), "upload" | "start") {
                    self.sent = None;
                }
                if order == "list" {
                    self.files_refused = Some(why);
                    return None;
                }
                return Some(why);
            }
            Heard::Event(Event::Deleting { done, of }) => self.deleting = Some((done, of)),
            Heard::Files(files) => (self.files, self.files_refused) = (Some(files), None),
            Heard::Deleted(deleted) => {
                self.deleting = None;
                self.deleted = Some(deleted);
                self.files = None;
                if let Some(following) = self.following() {
                    let _ = following.list_files();
                }
            }
            Heard::Ended => (self.contact, self.refused, self.asked_pictures, self.deleting) = (None, Some(Reason::ConnectionLost), 0, None),
            Heard::Event(_) | Heard::Picture { .. } => {}
        }
        None
    }
}

impl App {
    pub fn own_printer(&self, machine: usize) -> Option<&Own> {
        let model = Model::of_machine(&self.machines.get(machine)?.id.0)?;
        self.direct.own.iter().find(|own| own.printer.model == model)
    }

    fn own_by_id(&mut self, id: &str) -> Option<&mut Own> {
        self.direct.own.iter_mut().find(|own| own.printer.id == id)
    }

    fn read_printers(&mut self) {
        self.later(|| from_helper(|door| slicer_printers::printers(door)), |app, answer| {
            let Some(Ok(printers)) = answer else { return };
            app.direct.own.retain(|own| printers.contains(&own.printer));
            for printer in printers {
                if app.own_by_id(&printer.id).is_none() {
                    app.direct.own.push(Own::new(printer));
                }
            }
        });
    }

    pub fn follow_direct(&mut self, ctx: &egui::Context) {
        if !std::mem::replace(&mut self.direct.has_looked, true) && slicer_guard::helper().is_some() {
            self.read_printers();
        }
        if self.direct.own.is_empty() {
            return;
        }
        let mut said = Vec::new();
        let mut news = Vec::new();
        for own in &mut self.direct.own {
            while let Some(heard) = own.contact.as_mut().and_then(|contact| contact.following.next(Duration::ZERO)) {
                if let Heard::Picture { file, picture } = heard {
                    let read = picture.ok().and_then(|mut picture| crate::stored::picture_of(&mut picture));
                    let shown = read.map(|image| ctx.load_texture("printer file", image, TextureOptions::LINEAR));
                    own.pictures.insert(file, shown);
                    own.asked_pictures = own.asked_pictures.saturating_sub(1);
                    continue;
                }
                let sending = own.sent.as_ref().map(|sent| sent.job.clone());
                own.problem = own.hear(heard).or(own.problem.take());
                news.extend(own.news_for_the_log());
                news.extend(sending.filter(|_| own.sent.is_none()).map(|job| (job, PrintState::NotSent, false, None)));
            }
            if own.tells_when_free && own.is_here() && own.phase().is_quiet() {
                own.tells_when_free = false;
                said.push(fill("direct.is_free", &[("printer", &own.printer.name)]));
            }
        }
        for (job, state, is_seen_ending, percent) in news {
            self.desk.workspace().note_print_state(&job, state, is_seen_ending, percent);
        }
        if let Some(words) = said.pop() {
            self.ui.notice = Some(words);
        }
        let waiting: Vec<String> =
            self.direct.own.iter().filter(|own| own.contact.is_none() && !own.is_asking && own.asked.is_none_or(|at| at.elapsed() > AGAIN)).map(|own| own.printer.id.clone()).collect();
        waiting.into_iter().for_each(|id| self.contact(&id));
        if self.direct.own.iter().any(|own| own.contact.is_none()) {
            ctx.request_repaint_after(AGAIN);
        }
        self.open_running_panel();
    }

    fn contact(&mut self, id: &str) {
        let Some(own) = self.own_by_id(id) else { return };
        (own.is_asking, own.asked, own.contact) = (true, Some(Instant::now()), None);
        let id = id.to_owned();
        let asked = id.clone();
        self.later(move || from_helper(|door| slicer_printers::follow(door, &asked)), move |app, answer| {
            let ctx = app.ctx.clone();
            let Some(own) = app.own_by_id(&id) else { return };
            own.is_asking = false;
            match answer {
                Some(Ok(Ok(following))) => match watch(&following, ctx) {
                    Ok(watch) => own.contact = Some(Contacted { following, _watch: watch }),
                    Err(_) => own.refused = Some(Reason::NoAnswer),
                },
                Some(Ok(Err(reason))) => own.refused = Some(reason),
                _ => own.refused = Some(Reason::NoAnswer),
            }
        });
    }

    fn open_running_panel(&mut self) {
        let Some(Panel::Print { printer, .. }) = &self.direct.panel else { return };
        let id = printer.clone();
        let is_sent = self.own_by_id(&id).is_some_and(|own| own.sent.is_some());
        if is_sent {
            self.direct.panel = Some(Panel::Follow { printer: id, is_stopping: false });
        }
    }

    fn needs_official(&self, own: &Own) -> bool {
        let several = self.result_of(self.tabs[self.active].plate).is_some_and(|result| result.filaments.iter().filter(|used| used.grams > 0.0).count() > 1);
        own.why_official().is_some() || several && !own.printer.are_several_colors_proven || own.printer.model == Model::KobraXAce
    }

    pub fn prints_directly(&self) -> bool {
        let own = self.tabs[self.active].view().machine.and_then(|machine| self.own_printer(machine));
        own.is_some_and(|own| !self.needs_official(own) && (own.is_here() || own.sent.is_some()))
    }

    pub fn print_directly(&mut self) -> bool {
        if !self.prints_directly() {
            return false;
        }
        let Some(own) = self.tabs[self.active].view().machine.and_then(|machine| self.own_printer(machine)) else { return false };
        let (id, model, is_following) = (own.printer.id.clone(), own.printer.model, own.sent.is_some() || own.is_running_ours());
        self.close_right();
        if is_following {
            self.direct.panel = Some(Panel::Follow { printer: id, is_stopping: false });
            return true;
        }
        let Some(slice) = self.slice_details() else { return false };
        let (tab, plate) = self.place();
        let revision = self.editor().plate_revision(&plate);
        self.direct.panel = Some(Panel::Print { printer: id.clone(), ready: None, is_clear: false, problem: None });
        if let Some(following) = self.own_by_id(&id).and_then(|own| own.following()) {
            let _ = following.refresh();
        }
        let work = move || {
            let folder = crate::print::folder().map_err(|_| NotApproved::Disk)?;
            Approved::of(&slice, model, &folder)
        };
        self.later(work, move |app, approved| {
            let rolls = app.own_by_id(&id).and_then(|own| own.seen.as_ref()).map(|seen| seen.rolls.clone()).unwrap_or_default();
            let Some(Panel::Print { printer, ready, problem, .. }) = &mut app.direct.panel else { return };
            if *printer != id {
                return;
            }
            match approved {
                Some(Ok(approved)) => {
                    let places = propose(&approved.load.tools, &rolls).into_iter().map(|(_, pair)| pair.map(|pair| pair.place)).collect();
                    *ready = Some(Box::new(Ready { tab, plate, revision, approved, places, choosing: None }));
                }
                other => {
                    eprintln!("not approved for direct printing: {other:?}");
                    *problem = Some(text("direct.not_approved").to_owned());
                }
            }
        });
        true
    }

    fn close_right(&mut self) {
        self.work.is_checking = false;
        self.ui.drawer = None;
        self.ui.close();
    }

    pub fn show_adding(&mut self, instead_of: Option<&str>) {
        self.close_right();
        let known = instead_of.and_then(|id| self.direct.own.iter().find(|own| own.printer.id == id)).map(|own| own.printer.clone());
        let machine = self.tabs[self.active].view().machine.unwrap_or(0);
        let model = known.as_ref().and_then(|known| MODELS.iter().position(|(model, _)| *model == known.model)).unwrap_or_else(|| self.machines.get(machine).and_then(|machine| Model::of_machine(&machine.id.0)).and_then(|own| MODELS.iter().position(|(model, _)| *model == own)).unwrap_or(0));
        let address = known.as_ref().map(|known| known.address.to_string()).unwrap_or_default();
        self.direct.panel = Some(Panel::Add(Adding { model, address, instead_of: known.map(|known| known.id), ..Adding::default() }));
    }

    pub fn remove_printer(&mut self, id: &str) {
        let id = id.to_owned();
        self.direct.own.retain(|own| own.printer.id != id);
        if !matches!(self.direct.panel, Some(Panel::Add(_))) {
            self.direct.panel = None;
        }
        self.later(move || from_helper(|door| slicer_printers::remove(door, &id)), |app, removed| {
            if !matches!(removed, Some(Ok(true))) {
                app.ui.notice = Some(text("app.not_done").to_owned());
            }
            app.read_printers();
        });
    }

    fn add_printer(&mut self, adding: &Adding) {
        let (model, machine) = MODELS[adding.model];
        let added = Added { name: slicer_mcp::default_machines()[machine].name.clone(), model, address: adding.address.clone(), code: Secret::new(adding.code.trim()) };
        let instead_of = adding.instead_of.clone();
        let work = move || {
            from_helper(|door| {
                let result = slicer_printers::add(door, added.clone())?;
                let is_known = matches!(result, Err(slicer_printers::AddProblem::AlreadyAdded));
                match (&instead_of, &result) {
                    (Some(old), Ok(_)) => drop(slicer_printers::remove(door, old)?),
                    (Some(old), Err(_)) if is_known => {
                        slicer_printers::remove(door, old)?;
                        return slicer_printers::add(door, added);
                    }
                    _ => {}
                }
                Ok(result)
            })
        };
        self.later(work, |app, answer| {
            let problem = match answer {
                Some(Ok(Ok(_))) => {
                    app.direct.panel = None;
                    return app.read_printers();
                }
                Some(Ok(Err(problem))) => problem.words(),
                _ => text("app.not_done").to_owned(),
            };
            if let Some(Panel::Add(adding)) = &mut app.direct.panel {
                (adding.is_working, adding.problem) = (false, Some(problem));
            }
        });
    }

    pub fn direct_panel(&mut self, ui: &mut Ui, rect: Rect) {
        ui.painter().rect_filled(rect, 0.0, self.theme.panel);
        let Some(panel) = self.direct.panel.take() else { return };
        let title = match &panel {
            Panel::Add(_) => text("direct.add").to_owned(),
            Panel::Print { .. } => fill("direct.print_title", &[("plate", &self.tabs[self.active].label(self.tabs[self.active].plate))]),
            Panel::Follow { printer, .. } => {
                let own = self.own_by_id(printer);
                own.map(|own| own.sent.as_ref().map_or_else(|| own.printer.name.clone(), |sent| format!("{}: {}", own.printer.name, sent.label))).unwrap_or_default()
            }
        };
        self.theme.text(ui.painter(), rect.min + vec2(MARGIN, 14.0), Align2::LEFT_TOP, &title, semibold(14.5), self.theme.text, WIDTH - 60.0);
        if self.icon_button(ui, pos2(rect.max.x - 22.0, rect.min.y + 22.0), 13.0, "direct close", Icon::Close, true).clicked() {
            return;
        }
        let area = Rect::from_min_max(rect.min + vec2(MARGIN, 50.0), rect.max - vec2(MARGIN, 10.0));
        let next = match panel {
            Panel::Add(adding) => self.adding_panel(ui, area, adding),
            Panel::Print { printer, ready, is_clear, problem } => self.rolls_panel(ui, area, printer, ready, is_clear, problem),
            Panel::Follow { printer, is_stopping } => self.follow_panel(ui, area, printer, is_stopping),
        };
        if self.direct.panel.is_none() {
            self.direct.panel = next;
        }
    }

    fn typed(&mut self, ui: &mut Ui, field: Rect, name: &str, value: &mut String) -> bool {
        let theme = self.theme;
        let id = egui::Id::unique(("direct", name));
        let has_focus = ui.memory(|memory| memory.has_focus(id));
        ui.painter().rect(field, 4.0, theme.raised, Stroke::new(1.0, if has_focus { theme.accent } else { theme.strong_line }), StrokeKind::Inside);
        let inner = inset(field, 9.0, 2.0);
        self.ui.controls.push((name.to_owned(), inner, egui::CursorIcon::Text));
        let edit = egui::TextEdit::singleline(value).id(id).font(regular(14.0)).frame(egui::Frame::NONE).align(Align2::LEFT_CENTER).char_limit(LONGEST_FIELD);
        ui.put(inner, edit).lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter))
    }

    fn warning_line(&self, ui: &Ui, area: Rect, y: f32, words: &str) -> f32 {
        let theme = self.theme;
        let mark = pos2(area.min.x + 9.0, y + 9.0);
        ui.painter().circle_stroke(mark, 8.0, Stroke::new(1.6, theme.warning));
        theme.text(ui.painter(), mark, Align2::CENTER_CENTER, "!", semibold(11.5), theme.warning, 16.0);
        theme.paragraph(ui.painter(), pos2(area.min.x + 26.0, y), words, medium(13.5), theme.warning, area.width() - 26.0).max.y + 12.0
    }

    fn adding_panel(&mut self, ui: &mut Ui, area: Rect, mut adding: Adding) -> Option<Panel> {
        let theme = self.theme;
        let mut y = area.min.y;
        if let Some(problem) = &adding.problem {
            y = self.warning_line(ui, area, y, problem);
        }
        let width = (area.width() - 16.0) / 3.0;
        for (at, (_, machine)) in MODELS.iter().enumerate() {
            let card = Rect::from_min_size(pos2(area.min.x + at as f32 * (width + 8.0), y), vec2(width, 92.0));
            let response = self.click(ui, card, format!("model {}", at + 1));
            let is_chosen = adding.model == at;
            let edge = if is_chosen { Stroke::new(2.0, theme.accent) } else { Stroke::new(1.0, theme.line) };
            ui.painter().rect(card, 6.0, if is_chosen { theme.raised } else if response.hovered() { theme.hover } else { theme.panel }, edge, StrokeKind::Inside);
            theme.printer(ui.painter(), Rect::from_center_size(card.center() - vec2(0.0, 12.0), vec2(54.0, 54.0)), *machine, theme.muted);
            theme.text(ui.painter(), pos2(card.center().x, card.max.y - 14.0), Align2::CENTER_CENTER, &slicer_mcp::default_machines()[*machine].name, semibold(12.0), theme.text, width - 6.0);
            if response.clicked() {
                adding.model = at;
            }
        }
        y += 106.0;
        theme.text(ui.painter(), pos2(area.min.x, y), Align2::LEFT_TOP, text("direct.address"), semibold(13.0), theme.text, area.width());
        let mut is_given = self.typed(ui, Rect::from_min_size(pos2(area.min.x, y + 20.0), vec2(area.width(), 34.0)), "printer address", &mut adding.address);
        y += 66.0;
        if MODELS[adding.model].0.needs_code() {
            theme.text(ui.painter(), pos2(area.min.x, y), Align2::LEFT_TOP, text("direct.code"), semibold(13.0), theme.text, area.width());
            is_given |= self.typed(ui, Rect::from_min_size(pos2(area.min.x, y + 20.0), vec2(area.width(), 34.0)), "printer code", &mut adding.code);
            y += 66.0;
        }
        let label = text(if adding.is_working { "direct.adding" } else if adding.problem.is_some() { "direct.again" } else { "direct.add_button" });
        let is_clicked = self.button(ui, Rect::from_min_size(pos2(area.min.x, y + 4.0), vec2(area.width(), 40.0)), "add printer", label, true);
        if (is_clicked || is_given) && !adding.is_working {
            (adding.is_working, adding.problem) = (true, None);
            self.add_printer(&adding);
        }
        Some(Panel::Add(adding))
    }

    #[allow(clippy::too_many_arguments)]
    fn rolls_panel(&mut self, ui: &mut Ui, area: Rect, printer: String, mut ready: Option<Box<Ready>>, mut is_clear: bool, problem: Option<String>) -> Option<Panel> {
        let theme = self.theme;
        let own = self.own_by_id(&printer)?;
        let (seen, refusal, name) = (own.seen.clone(), own.problem.clone(), own.printer.name.clone());
        let (is_here, is_printing) = (own.is_here(), own.is_printing());
        let official = own.why_official().cloned();
        let unclear = own.job().filter(|(_, is)| **is == JobState::Unclear).map(|(job, _)| job.to_owned());
        if is_printing || unclear.is_some() {
            return self.busy_panel(ui, area, printer, ready, is_clear, problem);
        }
        let mut y = area.min.y;
        let words = official.as_ref().or(refusal.as_ref()).map(Reason::words).or_else(|| problem.clone());
        if let Some(words) = &words {
            y = self.warning_line(ui, area, y, words);
        } else {
            theme.text(ui.painter(), pos2(area.min.x, y + 8.0), Align2::LEFT_CENTER, &fill(if is_here { "direct.free" } else { "direct.looking" }, &[("printer", &name)]), medium(13.5), theme.muted, area.width());
            y += 28.0;
        }
        let goes_official = official.is_some() || refusal.as_ref().is_some_and(Reason::is_for_official_program) || problem.is_some();
        if goes_official {
            if self.button(ui, Rect::from_min_size(pos2(area.min.x, y), vec2(area.width(), 40.0)), "official program", text("direct.official"), true) {
                self.hand_to_program();
                return None;
            }
            return Some(Panel::Print { printer, ready, is_clear, problem });
        }
        let Some(own_ready) = &mut ready else {
            theme.text(ui.painter(), pos2(area.min.x, y + 8.0), Align2::LEFT_CENTER, text("direct.checking"), regular(13.5), theme.muted, area.width());
            return Some(Panel::Print { printer, ready, is_clear, problem });
        };
        let (tab, plate) = self.place();
        if (&own_ready.tab, &own_ready.plate, own_ready.revision) != (&tab, &plate, self.editor().plate_revision(&plate)) {
            return None;
        }
        let rolls: Vec<Roll> = seen.map(|seen| seen.rolls).unwrap_or_default();
        let place_words = |place: u8| fill("direct.roll", &[("number", &(place + 1).to_string())]);
        let grams: Vec<(u8, f64)> = self.slice_details().map(|slice| (0_u8..).zip(&slice.report.tools).map(|(tool, used)| (tool, used.grams.total())).collect()).unwrap_or_default();
        for (at, wanted) in own_ready.approved.load.tools.clone().iter().enumerate() {
            let row = Rect::from_min_size(pos2(area.min.x, y), vec2(area.width(), 34.0));
            y += 40.0;
            theme.swatch(ui.painter(), pos2(row.min.x + 9.0, row.center().y), 8.5, wanted.color);
            theme.text(ui.painter(), pos2(row.min.x + 27.0, row.center().y), Align2::LEFT_CENTER, color::name(wanted.color), medium(13.5), theme.text, 110.0);
            if let Some((_, grams)) = grams.iter().find(|(tool, _)| *tool == wanted.tool) {
                theme.text(ui.painter(), pos2(row.max.x - 140.0, row.center().y), Align2::RIGHT_CENTER, &crate::check::weight(*grams), regular(12.5), theme.muted, 60.0);
            }
            let button = Rect::from_min_max(pos2(row.max.x - 128.0, row.min.y + 2.0), pos2(row.max.x, row.max.y - 2.0));
            let place = own_ready.places.get(at).copied().flatten();
            let response = self.click(ui, button, format!("choose roll {}", at + 1));
            let edge = if place.is_none() { theme.warning } else { theme.strong_line };
            ui.painter().rect(button, 4.0, if response.hovered() { theme.hover } else { theme.raised }, Stroke::new(1.0, edge), StrokeKind::Inside);
            let roll = place.and_then(|place| rolls.iter().find(|roll| roll.place == place));
            if let Some(color) = roll.and_then(|roll| roll.color) {
                theme.swatch(ui.painter(), pos2(button.min.x + 16.0, button.center().y), 7.0, color);
            }
            let label = place.map_or_else(|| text("direct.choose").to_owned(), place_words);
            theme.text(ui.painter(), pos2(button.min.x + 30.0, button.center().y), Align2::LEFT_CENTER, &label, medium(13.0), if place.is_none() { theme.warning } else { theme.text }, 92.0);
            if response.clicked() {
                own_ready.choosing = if own_ready.choosing == Some(at) { None } else { Some(at) };
            }
            if own_ready.choosing == Some(at) {
                y = self.roll_choices(ui, pos2(area.min.x, y), area.width(), at, &wanted.material, &rolls, own_ready);
            }
        }
        y += 4.0;
        let row = Rect::from_min_size(pos2(area.min.x, y), vec2(area.width(), 34.0));
        let response = self.click(ui, row, "plate is clear");
        theme.switch(ui.painter(), pos2(row.min.x + 20.0, row.center().y), is_clear, true);
        theme.text(ui.painter(), pos2(row.min.x + 50.0, row.center().y), Align2::LEFT_CENTER, text("direct.is_clear"), medium(13.5), theme.text, area.width() - 52.0);
        if response.clicked() {
            is_clear = !is_clear;
        }
        y += 44.0;
        let is_whole = own_ready.places.iter().all(Option::is_some) && !own_ready.places.is_empty();
        let can_start = is_here && is_clear && is_whole;
        let button = Rect::from_min_size(pos2(area.min.x, y), vec2(area.width(), 52.0));
        let is_clicked = if can_start {
            let is_clicked = self.button(ui, button, "print directly", "", true);
            theme.text(ui.painter(), button.center() - vec2(0.0, 10.0), Align2::CENTER_CENTER, text("totals.print"), semibold(16.0), theme.on_accent, button.width());
            theme.text(ui.painter(), button.center() + vec2(0.0, 11.0), Align2::CENTER_CENTER, &fill("direct.where", &[("printer", &name)]), medium(12.5), theme.on_accent, button.width() - 12.0);
            is_clicked
        } else {
            ui.painter().rect(button, 6.0, theme.hover, Stroke::new(1.0, theme.line), StrokeKind::Inside);
            theme.text(ui.painter(), button.center(), Align2::CENTER_CENTER, text("totals.print"), semibold(16.0), theme.strong_line, button.width());
            false
        };
        if is_clicked && let Some(ready) = ready.take() {
            let refused = self.send(&printer, *ready, &rolls);
            return if refused.is_some() { Some(Panel::Print { printer, ready: None, is_clear, problem: refused }) } else { Some(Panel::Follow { printer, is_stopping: false }) };
        }
        Some(Panel::Print { printer, ready, is_clear, problem })
    }

    #[allow(clippy::too_many_arguments)]
    fn roll_choices(&mut self, ui: &Ui, at: egui::Pos2, width: f32, tool: usize, material: &str, rolls: &[Roll], ready: &mut Ready) -> f32 {
        const LINE: f32 = 32.0;
        let theme = self.theme;
        for (index, roll) in rolls.iter().enumerate() {
            let row = Rect::from_min_size(at + vec2(18.0, index as f32 * LINE), vec2(width - 18.0, LINE - 2.0));
            let is_same = roll.material.as_deref().is_some_and(|loaded| slicer_printers::is_same_material(material, loaded));
            let can_use = roll.is_ready && is_same;
            let response = self.control(ui, row, format!("roll choice {}", index + 1), can_use, egui::CursorIcon::PointingHand);
            if can_use && response.hovered() {
                ui.painter().rect_filled(row, 4.0, theme.hover);
            }
            if let Some(color) = roll.color {
                theme.swatch(ui.painter(), pos2(row.min.x + 14.0, row.center().y), 7.0, color);
            }
            let name = roll.color.map_or("", color::name);
            let words = [fill("direct.roll", &[("number", &(roll.place + 1).to_string())]), name.to_owned(), roll.material.clone().unwrap_or_default()];
            let words: Vec<String> = words.into_iter().filter(|word| !word.is_empty()).collect();
            let words = if roll.is_ready { words.join(" · ") } else { fill("direct.empty_roll", &[("number", &(roll.place + 1).to_string())]) };
            theme.text(ui.painter(), pos2(row.min.x + 30.0, row.center().y), Align2::LEFT_CENTER, &words, regular(13.0), if can_use { theme.text } else { theme.muted.gamma_multiply(0.7) }, row.width() - 34.0);
            if response.clicked() && can_use {
                ready.places.iter_mut().filter(|place| **place == Some(roll.place)).for_each(|place| *place = None);
                ready.places[tool] = Some(roll.place);
                ready.choosing = None;
            }
        }
        at.y + rolls.len() as f32 * LINE + 8.0
    }

    fn send(&mut self, printer: &str, ready: Ready, rolls: &[Roll]) -> Option<String> {
        let label = self.tabs[self.active].label(self.tabs[self.active].plate);
        let pairs = ready.approved.load.tools.iter().zip(&ready.places).filter_map(|(wanted, place)| {
            let roll = rolls.iter().find(|roll| Some(roll.place) == *place)?;
            Some(Pair { tool: wanted.tool, color: wanted.color, material: wanted.material.clone(), place: roll.place, roll_color: roll.color })
        });
        let pairs: Vec<Pair> = pairs.collect();
        let load = &ready.approved.load;
        if pairs.len() != load.tools.len() {
            return Some(Reason::WrongMapping.words());
        }
        let own = self.own_by_id(printer)?;
        own.problem = None;
        let sent = Sent { job: load.job.clone(), tab: ready.tab, plate: ready.plate, revision: ready.revision, label, pairs, sent: 0, of: load.bytes, is_uploaded: false, ended: None };
        let is_asked = own.following().is_some_and(|following| following.upload(&ready.approved).is_ok());
        if !is_asked {
            return Some(Reason::ConnectionLost.words());
        }
        let (job, tab, plate, label, name) = (sent.job.clone(), sent.tab.clone(), sent.plate.clone(), sent.label.clone(), own.printer.name.clone());
        own.sent = Some(sent);
        self.desk.workspace().note_print(&job, &tab, &plate, &label, &name, PrintState::Sending);
        None
    }

    fn print_bar(&self, ui: &Ui, area: Rect, y: f32, share: f32, is_dim: bool) {
        let track = Rect::from_min_size(pos2(area.min.x, y), vec2(area.width(), 6.0));
        ui.painter().rect_filled(track, 3.0, self.theme.line);
        let fill = Rect::from_min_size(track.min, vec2(track.width() * share.clamp(0.0, 1.0), 6.0));
        ui.painter().rect_filled(fill, 3.0, self.theme.accent.gamma_multiply(if is_dim { 0.45 } else { 1.0 }));
    }

    fn progress_lines(&self, ui: &Ui, area: Rect, mut y: f32, seen: &Seen, is_dim: bool) -> f32 {
        let theme = self.theme;
        let ink = if is_dim { theme.text.gamma_multiply(0.45) } else { theme.text };
        let state = &seen.state;
        let title = match (state.phase, state.minutes_left) {
            (Phase::Preparing, _) => text("direct.preparing").to_owned(),
            (_, Some(minutes)) => fill("direct.left", &[("time", &duration(u64::from(minutes) * 60))]),
            _ => text("direct.printing").to_owned(),
        };
        theme.text(ui.painter(), pos2(area.min.x, y + 11.0), Align2::LEFT_CENTER, &title, semibold(20.0), ink, area.width() - 60.0);
        if let Some(percent) = state.percent {
            theme.text(ui.painter(), pos2(area.max.x, y + 12.0), Align2::RIGHT_CENTER, &format!("{percent}%"), semibold(14.5), ink, 56.0);
        }
        y += 30.0;
        self.print_bar(ui, area, y, f32::from(state.percent.unwrap_or(0)) / 100.0, is_dim);
        y += 20.0;
        if let (Some(layer), Some(layers)) = (state.layer, state.layers.filter(|layers| *layers > 0)) {
            let words = fill("direct.layer", &[("layer", &layer.to_string()), ("layers", &layers.to_string())]);
            theme.text(ui.painter(), pos2(area.min.x, y), Align2::LEFT_CENTER, &words, regular(12.5), theme.muted, area.width());
        }
        y + 20.0
    }

    fn busy_panel(&mut self, ui: &mut Ui, area: Rect, printer: String, ready: Option<Box<Ready>>, is_clear: bool, problem: Option<String>) -> Option<Panel> {
        let own = self.own_by_id(&printer)?;
        if own.is_running_ours() || matches!(own.job(), Some((_, JobState::Unclear))) {
            return self.follow_panel(ui, area, printer, false);
        }
        let (seen, tells) = (own.seen.clone()?, own.tells_when_free);
        let mut y = self.warning_line(ui, area, area.min.y, text("direct.other_file"));
        y = self.progress_lines(ui, area, y, &seen, false);
        if let Some(file) = &seen.state.file {
            self.theme.text(ui.painter(), pos2(area.min.x, y), Align2::LEFT_CENTER, file, regular(12.5), self.theme.muted, area.width());
            y += 20.0;
        }
        let label = text(if tells { "direct.will_tell" } else { "direct.tell" });
        if self.button(ui, Rect::from_min_size(pos2(area.min.x, y), vec2(area.width(), 38.0)), "tell when free", label, false)
            && let Some(own) = self.own_by_id(&printer)
        {
            own.tells_when_free = !tells;
        }
        Some(Panel::Print { printer, ready, is_clear, problem })
    }

    fn follow_panel(&mut self, ui: &mut Ui, area: Rect, printer: String, mut is_stopping: bool) -> Option<Panel> {
        let theme = self.theme;
        let own = self.own_by_id(&printer)?;
        let seen = own.seen.clone();
        let phase = own.phase();
        let job = own.job().map(|(job, is)| (job.to_owned(), is.clone()));
        let sending = own.sent.as_ref().filter(|sent| !sent.is_uploaded).map(|sent| (sent.sent, sent.of));
        let since = own.sent.as_ref().and_then(|sent| sent.ended).map(|at| at.elapsed().as_secs() / 60);
        let (problem, lost) = (own.problem.clone(), own.lost().cloned());
        let is_here = own.is_here();
        let printed_on = own.printed_on().cloned();
        let away = own.seen_at.map(|at| at.elapsed().as_secs() / 60);
        let mut y = area.min.y;
        let place = |y: f32| Rect::from_min_size(pos2(area.min.x, y), vec2(area.width(), 38.0));
        if let Some(problem) = &problem {
            y = self.warning_line(ui, area, y, &problem.words());
        }
        let is_unclear = matches!(job, Some((_, JobState::Unclear)));
        if !is_here && sending.is_none() && !is_unclear {
            let words = if printed_on.is_some() { text("direct.no_contact").to_owned() } else { lost.map_or_else(|| text("direct.looking_here").to_owned(), |lost| lost.words()) };
            y = self.warning_line(ui, area, y, &words);
            if let Some(minutes) = away.filter(|minutes| *minutes > 0) {
                theme.text(ui.painter(), pos2(area.min.x, y + 6.0), Align2::LEFT_CENTER, &count("direct.seen_ago", minutes as usize), regular(12.5), theme.muted, area.width());
                y += 22.0;
            }
            if let Some(last) = printed_on {
                y = self.progress_lines(ui, area, y, &last, true);
            }
            if self.button(ui, place(y), "contact again", text("direct.contact_again"), false) {
                self.contact(&printer);
            }
            return Some(Panel::Follow { printer, is_stopping });
        }
        if let Some((sent, of)) = sending {
            let share = sent as f32 / of.max(1) as f32;
            theme.text(ui.painter(), pos2(area.min.x, y + 11.0), Align2::LEFT_CENTER, text("direct.sending"), semibold(20.0), theme.text, area.width() - 60.0);
            theme.text(ui.painter(), pos2(area.max.x, y + 12.0), Align2::RIGHT_CENTER, &format!("{:.0}%", share * 100.0), semibold(14.5), theme.text, 56.0);
            self.print_bar(ui, area, y + 30.0, share, false);
            theme.text(ui.painter(), pos2(area.min.x, y + 50.0), Align2::LEFT_CENTER, &fill("links.amount", &[("received", &megabytes(sent)), ("total", &megabytes(of))]), regular(12.5), theme.muted, area.width());
            if self.button(ui, place(y + 68.0), "cancel sending", text("direct.cancel"), false)
                && let Some(following) = self.own_by_id(&printer).and_then(|own| own.following())
            {
                let _ = following.cancel_upload();
            }
            return Some(Panel::Follow { printer, is_stopping });
        }
        let Some((job, is)) = job else {
            if problem.is_some() || !own_is_printing(phase) {
                if self.button(ui, place(y), "direct done", text("direct.done"), true) {
                    self.forget_sent(&printer);
                    return None;
                }
                return Some(Panel::Follow { printer, is_stopping });
            }
            theme.text(ui.painter(), pos2(area.min.x, y + 11.0), Align2::LEFT_CENTER, text("direct.starting"), semibold(18.0), theme.text, area.width());
            return Some(Panel::Follow { printer, is_stopping });
        };
        let order = |app: &mut Self, control: Control| {
            let Some(own) = app.own_by_id(&printer) else { return };
            own.problem = None;
            if own.following().is_none_or(|following| following.control(&job, control).is_err()) {
                own.problem = Some(Reason::ConnectionLost);
            }
        };
        match is {
            JobState::Sending => {
                theme.text(ui.painter(), pos2(area.min.x, y + 11.0), Align2::LEFT_CENTER, text("direct.starting"), semibold(18.0), theme.text, area.width());
            }
            JobState::Unclear => {
                y = self.warning_line(ui, area, y, text("direct.unclear"));
                if self.button(ui, place(y), "it started", text("direct.started"), false)
                    && let Some(following) = self.own_by_id(&printer).and_then(|own| own.following())
                {
                    let _ = following.refresh();
                }
                if self.button(ui, place(y + 46.0), "it did not start", text("direct.not_started"), false) {
                    if let Some(following) = self.own_by_id(&printer).and_then(|own| own.following()) {
                        let _ = following.it_did_not_start(&job);
                    }
                    self.forget_sent(&printer);
                    return None;
                }
            }
            JobState::Running => {
                if is_stopping {
                    y = self.warning_line(ui, area, y, text("direct.stop_loses"));
                } else if phase == Phase::Paused {
                    theme.text(ui.painter(), pos2(area.min.x, y + 8.0), Align2::LEFT_CENTER, text("direct.paused"), semibold(14.0), theme.accent, area.width());
                    y += 28.0;
                }
                if let Some(seen) = &seen {
                    y = self.progress_lines(ui, area, y, seen, false);
                }
                if is_stopping {
                    if self.button(ui, place(y), "keep printing", text("direct.keep_printing"), true) {
                        is_stopping = false;
                    }
                    if self.button(ui, place(y + 46.0), "stop for real", text("direct.stop_for_real"), false) {
                        order(self, Control::Stop);
                        is_stopping = false;
                    }
                } else {
                    let is_paused = phase == Phase::Paused;
                    if self.button(ui, place(y), if is_paused { "resume print" } else { "pause print" }, text(if is_paused { "direct.resume" } else { "direct.pause" }), is_paused) {
                        order(self, if is_paused { Control::Resume } else { Control::Pause });
                    }
                    if self.button(ui, place(y + 46.0), "stop print", text("direct.stop"), false) {
                        is_stopping = true;
                    }
                }
            }
            JobState::Finished | JobState::Failed | JobState::Stopped | JobState::Ended | JobState::NotStarted | JobState::Refused(_) => {
                let (key, is_good) = match is {
                    JobState::Finished => ("direct.finished", true),
                    JobState::Stopped => ("direct.stopped", true),
                    JobState::Ended => ("direct.ended", true),
                    JobState::NotStarted | JobState::Refused(_) => ("direct.refused", false),
                    _ => ("direct.failed", false),
                };
                if is_good {
                    let ago = since.filter(|minutes| is == JobState::Finished && *minutes > 0).map(|minutes| count("direct.ago", minutes as usize)).unwrap_or_default();
                    theme.text(ui.painter(), pos2(area.min.x, y + 8.0), Align2::LEFT_CENTER, [text(key), &ago].join(" ").trim(), semibold(15.0), theme.text, area.width());
                    y += 32.0;
                } else {
                    y = self.warning_line(ui, area, y, text(key));
                }
                if self.button(ui, place(y), "direct done", text("direct.done"), true) {
                    self.forget_sent(&printer);
                    return None;
                }
                let is_same = self.own_by_id(&printer).and_then(|own| own.sent.as_ref()).map(|sent| (sent.tab.clone(), sent.plate.clone(), sent.revision));
                let (tab, plate) = self.place();
                let now = self.editor().plate_revision(&plate);
                if is_same == Some((tab, plate, now)) && self.button(ui, place(y + 46.0), "print again", text("direct.same_again"), false) {
                    self.forget_sent(&printer);
                    self.print_directly();
                    return None;
                }
            }
        }
        Some(Panel::Follow { printer, is_stopping })
    }

    fn forget_sent(&mut self, printer: &str) {
        if let Some(own) = self.own_by_id(printer) {
            (own.sent, own.problem) = (None, None);
        }
    }

    pub fn printer_line(&self, machine: usize) -> Option<(String, Option<f32>)> {
        let own = self.own_printer(machine)?;
        if let Some(sent) = own.sent.as_ref().filter(|sent| !sent.is_uploaded) {
            return Some((text("direct.sending").to_owned(), Some(sent.sent as f32 / sent.of.max(1) as f32)));
        }
        if let Some(last) = own.printed_on() {
            return Some((text("direct.away").to_owned(), Some(f32::from(last.state.percent.unwrap_or(0)) / 100.0)));
        }
        let seen = own.seen.as_ref()?;
        if !own.is_printing() {
            return Some((text(if own.is_here() { "direct.idle" } else { "direct.away" }).to_owned(), None));
        }
        let time = seen.state.minutes_left.map(|minutes| fill("direct.left_small", &[("time", &duration(u64::from(minutes) * 60))]));
        let words = if seen.state.phase == Phase::Paused { text("direct.paused").to_owned() } else { time.unwrap_or_else(|| text("direct.printing").to_owned()) };
        Some((words, Some(f32::from(seen.state.percent.unwrap_or(0)) / 100.0)))
    }

    pub fn plate_print(&self, plate: usize) -> Option<(f32, u8)> {
        let tab = &self.tabs[self.active];
        let id = &tab.plates[plate].id;
        let own = self.direct.own.iter().find(|own| own.sent.as_ref().is_some_and(|sent| sent.tab == tab.id && sent.plate == *id && sent.is_uploaded))?;
        let percent = own.seen.as_ref()?.state.percent.filter(|_| own.is_running_ours())?;
        Some((f32::from(percent) / 100.0, percent))
    }

    pub fn show_print(&mut self, machine: usize) {
        let Some(id) = self.own_printer(machine).map(|own| own.printer.id.clone()) else { return };
        self.close_right();
        self.direct.panel = Some(Panel::Follow { printer: id, is_stopping: false });
    }

    pub fn printer_menu(&mut self, ctx: &egui::Context, screen: Rect, at: egui::Pos2, id: &str) -> bool {
        let rows = [("printer files", text("stored.menu")), ("printer address", text("direct.change_address")), ("printer remove", text("direct.remove"))];
        let Some(chosen) = self.menu(ctx, screen, at, &rows) else { return true };
        match chosen {
            "printer files" => self.show_stored(id),
            "printer address" => self.show_adding(Some(id)),
            _ => self.remove_printer(id),
        }
        false
    }

    pub fn open_printer_menu(&mut self, at: egui::Pos2, machine: usize) {
        if let Some(id) = self.own_printer(machine).map(|own| own.printer.id.clone()) {
            self.show_popup(Popup::PrinterMenu { at, id });
        }
    }

    pub fn describe_direct(&self) -> String {
        let own = |own: &Own| {
            let seen = own.seen.as_ref().map(|seen| (seen.contact.clone(), seen.state.phase, seen.official_program.clone(), seen.job.as_ref().map(|job| job.is.clone())));
            format!("{}:{:?}:sent={:?}:problem={:?}:refused={:?}:files={:?}", own.printer.name, seen, own.sent.as_ref().map(|sent| (sent.sent, sent.is_uploaded)), own.problem, own.refused, own.files.as_ref().map(|files| files.files.len()))
        };
        let panel = match &self.direct.panel {
            None => "none".to_owned(),
            Some(Panel::Add(adding)) => format!("add:{:?}", adding.problem),
            Some(Panel::Print { ready, problem, is_clear, .. }) => format!("print:{}:{is_clear}:{problem:?}", ready.as_ref().map_or_else(|| "checking".to_owned(), |ready| format!("{:?}", ready.places))),
            Some(Panel::Follow { is_stopping, .. }) => format!("follow:{is_stopping}"),
        };
        format!("[{}]/{panel}/{}", self.direct.own.iter().map(own).collect::<Vec<_>>().join(";"), self.direct.shelf.is_some()).replace(' ', "_")
    }
}

fn own_is_printing(phase: Phase) -> bool {
    matches!(phase, Phase::Printing | Phase::Paused | Phase::Preparing | Phase::Busy)
}
