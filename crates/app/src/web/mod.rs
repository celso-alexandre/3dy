mod card;
mod display;

use std::collections::VecDeque;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, channel, sync_channel};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, Rect, Sense, Stroke, TextureId, Ui, pos2, vec2};
use eframe::egui_wgpu::RenderState;
use slicer_guard::Link;
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;

use crate::app::App;
use crate::text::{fill, text};
use crate::theme::{Icon, medium, regular, semibold};

const KEPT: usize = 2;
const WHEEL: f64 = 0.28;
const LINE: f64 = 45.0;
const BAR: f32 = 40.0;
const SLEEPS_AFTER: Duration = Duration::from_secs(5 * 60);
const TOLD_FOR: Duration = Duration::from_secs(8);

pub const STORES: [(&str, &str, [u8; 3]); 4] = [
    ("MakerWorld", "https://makerworld.com/pt", [63, 157, 87]),
    ("Printables", "https://www.printables.com/", [226, 112, 58]),
    ("Thangs", "https://thangs.com/", [79, 143, 214]),
    ("Creality Cloud", "https://www.crealitycloud.com/", [138, 123, 224]),
];

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Front {
    #[default]
    File,
    New,
    Web,
}

#[derive(Default)]
struct Page {
    id: u32,
    start: String,
    can_back: bool,
    can_forward: bool,
    windows: usize,
    address: String,
    title: String,
    problem: Option<(String, String)>,
    missing: Vec<String>,
}

pub struct Web {
    private: display::Private,
    pictures: card::Pictures,
    render: RenderState,
    link: Option<Arc<Link>>,
    news: Option<Receiver<String>>,
    brought: Vec<String>,
    pages: Vec<Page>,
    active: u32,
    next: u32,
    acknowledge: SyncSender<()>,
    shown: Option<TextureId>,
    in_use: VecDeque<WlBuffer>,
    is_awake: bool,
    has_ended: bool,
    hidden_since: Option<Instant>,
    zoom: f32,
    pending: f64,
    unsaid: usize,
    keys: VecDeque<(u32, bool, egui::Modifiers)>,
    note: Option<(String, Instant)>,
    started: Instant,
    ctx: egui::Context,
}

enum News {
    Link(String),
    File(PathBuf),
}

fn watch(file: OwnedFd, ctx: egui::Context) -> SyncSender<()> {
    use rustix::event::{PollFd, PollFlags, poll};
    let (sender, seen) = sync_channel(1);
    std::thread::spawn(move || {
        loop {
            let mut asked = [PollFd::new(&file, PollFlags::IN)];
            if poll(&mut asked, None).is_ok() {
                ctx.request_repaint();
            }
            if seen.recv().is_err() {
                return;
            }
        }
    });
    sender
}

fn shape(icon: Option<smithay::input::pointer::CursorIcon>) -> egui::CursorIcon {
    use egui::CursorIcon as Own;
    use smithay::input::pointer::CursorIcon as Web;
    match icon {
        None => Own::None,
        Some(Web::Pointer) => Own::PointingHand,
        Some(Web::Text) => Own::Text,
        Some(Web::VerticalText) => Own::VerticalText,
        Some(Web::Wait) => Own::Wait,
        Some(Web::Progress) => Own::Progress,
        Some(Web::Help) => Own::Help,
        Some(Web::ContextMenu) => Own::ContextMenu,
        Some(Web::Cell) => Own::Cell,
        Some(Web::Crosshair) => Own::Crosshair,
        Some(Web::Alias) => Own::Alias,
        Some(Web::Copy) => Own::Copy,
        Some(Web::Move | Web::AllScroll) => Own::Move,
        Some(Web::NoDrop) => Own::NoDrop,
        Some(Web::NotAllowed) => Own::NotAllowed,
        Some(Web::Grab) => Own::Grab,
        Some(Web::Grabbing) => Own::Grabbing,
        Some(Web::EwResize | Web::ColResize | Web::EResize | Web::WResize) => Own::ResizeHorizontal,
        Some(Web::NsResize | Web::RowResize | Web::NResize | Web::SResize) => Own::ResizeVertical,
        Some(Web::NeswResize | Web::NeResize | Web::SwResize) => Own::ResizeNeSw,
        Some(Web::NwseResize | Web::NwResize | Web::SeResize) => Own::ResizeNwSe,
        Some(Web::ZoomIn) => Own::ZoomIn,
        Some(Web::ZoomOut) => Own::ZoomOut,
        Some(_) => Own::Default,
    }
}

fn code_of(key: egui::Key) -> Option<u32> {
    use egui::Key::*;
    let special = match key {
        ArrowUp => 103,
        ArrowDown => 108,
        ArrowLeft => 105,
        ArrowRight => 106,
        PageUp => 104,
        PageDown => 109,
        Home => 102,
        End => 107,
        Enter => 28,
        Backspace => 14,
        Tab => 15,
        Delete => 111,
        Escape => 1,
        _ => return None,
    };
    Some(special)
}

impl Page {
    fn host(&self) -> String {
        host_of(if self.address.is_empty() { &self.start } else { &self.address })
    }

    fn name(&self) -> String {
        let host = self.host();
        let store = STORES.iter().find(|(_, address, _)| host == host_of(address)).map(|(name, _, _)| *name);
        match (store, self.title.is_empty()) {
            (Some(store), _) if self.address.is_empty() || self.title.is_empty() || self.address.trim_end_matches('/') == self.start.trim_end_matches('/') => store.to_owned(),
            (_, true) => host,
            (_, false) => self.title.clone(),
        }
    }
}

impl Web {
    pub fn tabs(&self) -> Vec<(u32, String)> {
        self.pages.iter().map(|page| (page.id, page.name())).collect()
    }

    pub fn active(&self) -> u32 {
        self.active
    }

    fn new(render: RenderState, ctx: &egui::Context) -> Result<Self, String> {
        let (node, formats) = card::able(&render).filter(|(_, formats)| !formats.is_empty()).ok_or("the card cannot share pictures")?;
        let mut private = display::Private::new(node, formats).map_err(|error| error.to_string())?;
        let acknowledge = watch(private.wakes().map_err(|error| error.to_string())?, ctx.clone());
        Ok(Self {
            private,
            pictures: Default::default(),
            render,
            link: None,
            news: None,
            brought: Vec::new(),
            pages: Vec::new(),
            active: 0,
            next: 1,
            acknowledge,
            shown: None,
            in_use: VecDeque::new(),
            is_awake: true,
            has_ended: false,
            hidden_since: None,
            zoom: 0.0,
            pending: 0.0,
            unsaid: 0,
            keys: VecDeque::new(),
            note: None,
            started: Instant::now(),
            ctx: ctx.clone(),
        })
    }

    fn start(&mut self) {
        (self.shown, self.zoom, self.is_awake, self.unsaid) = (None, 0.0, true, 0);
        self.in_use.clear();
        self.keys.clear();
        let socket: Option<OwnedFd> = self.private.connect().ok().map(Into::into);
        let link = socket.and_then(|socket| slicer_guard::helper()?.browse(socket).ok()).map(Arc::new);
        self.has_ended = link.is_none();
        self.news = link.clone().map(|link| {
            let (sender, news) = channel();
            let ctx = self.ctx.clone();
            std::thread::spawn(move || {
                while let Ok(Some((words, _))) = link.receive::<String>() {
                    if sender.send(words).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
                let _ = sender.send("ended".into());
                ctx.request_repaint();
            });
            news
        });
        self.link = link;
        for page in &mut self.pages {
            if page.address.starts_with("https://") {
                page.start = page.address.clone();
            }
            (page.can_back, page.can_forward, page.windows) = (false, false, 1);
        }
        self.pages.iter().filter(|page| page.id != self.active).chain(self.page()).for_each(|page| self.send(page.id, &format!("new {}", page.start)));
        self.private.show(Some(self.active));
    }

    fn page_of(&mut self, id: &str) -> Option<&mut Page> {
        let id: u32 = id.parse().ok()?;
        self.pages.iter_mut().find(|page| page.id == id)
    }

    fn page(&self) -> Option<&Page> {
        self.pages.iter().find(|page| page.id == self.active)
    }

    fn add(&mut self, address: &str) {
        let id = self.next;
        self.next += 1;
        self.pages.push(Page { id, start: address.into(), windows: 1, ..Default::default() });
        self.active = id;
        self.shown = None;
        if self.link.is_none() || self.has_ended {
            self.start();
        } else {
            self.send(id, &format!("new {address}"));
            (self.zoom, self.is_awake) = (0.0, true);
            self.private.show(Some(id));
        }
    }

    fn show(&mut self, id: u32) {
        if self.active != id {
            (self.active, self.shown, self.zoom, self.pending) = (id, None, 0.0, 0.0);
            self.is_awake = false;
            self.private.show(Some(id));
        }
    }

    fn close(&mut self, id: u32) {
        self.send(id, "close");
        let at = self.pages.iter().position(|page| page.id == id).unwrap_or(0);
        self.pages.retain(|page| page.id != id);
        if self.active == id
            && let Some(next) = self.pages.get(at.min(self.pages.len().saturating_sub(1))).map(|page| page.id)
        {
            self.show(next);
        }
    }

    fn retry(&mut self) {
        let id = self.active;
        let Some(page) = self.pages.iter_mut().find(|page| page.id == id) else { return };
        page.problem = None;
        let address = if page.address.starts_with("https://") { page.address.clone() } else { page.start.clone() };
        self.send(id, &format!("go {address}"));
    }

    fn send(&self, id: u32, words: &str) {
        if let Some(link) = &self.link {
            let _ = link.send(&format!("{id} {words}"), &[]);
        }
    }

    fn stop(&mut self) {
        (self.link, self.news, self.shown) = (None, None, None);
    }

    fn tell(&self, words: &str) {
        self.send(self.active, words);
    }

    fn time(&self) -> u32 {
        self.started.elapsed().as_millis() as u32
    }

    fn read_news(&mut self) -> Vec<News> {
        let lines: Vec<String> = self.news.iter().flat_map(Receiver::try_iter).chain(std::mem::take(&mut self.brought)).collect();
        let mut found = Vec::new();
        for line in lines {
            let parts: Vec<&str> = line.split('\t').collect();
            match parts[..] {
                ["at", id, back, forward, windows, address, title] => {
                    let id = id.parse().unwrap_or(0);
                    if let Some(page) = self.pages.iter_mut().find(|page| page.id == id) {
                        (page.can_back, page.can_forward, page.windows) = (back == "1", forward == "1", windows.parse().unwrap_or(1));
                        (page.address, page.title) = (address.into(), title.into());
                    }
                    if id == self.active {
                        self.zoom = 0.0;
                    }
                }
                ["link", link] => found.push(News::Link(link.to_owned())),
                ["file", path] => found.push(News::File(PathBuf::from(path))),
                ["stuck", id, reason, host] => {
                    if let Some(page) = self.page_of(id) {
                        page.problem = Some((reason.into(), host.into()));
                    }
                }
                ["fine", id] => {
                    if let Some(page) = self.page_of(id) {
                        (page.problem, page.missing) = (None, Vec::new());
                    }
                }
                ["missing", id, hosts] => {
                    if let Some(page) = self.page_of(id) {
                        page.missing = hosts.split_whitespace().map(str::to_owned).collect();
                    }
                }
                ["typed"] => {
                    self.unsaid = self.unsaid.saturating_sub(1);
                    let ready = if self.unsaid == 0 { std::mem::take(&mut self.keys) } else { VecDeque::new() };
                    ready.into_iter().for_each(|(code, is_down, modifiers)| self.special(code, is_down, modifiers));
                }
                ["copied", words] => self.ctx.copy_text(words.replace('\u{2028}', "\n")),
                ["coming", name] => self.note = Some((fill("web.coming", &[("name", name)]), Instant::now())),
                ["other", path] => self.note = Some((fill("web.saved", &[("name", &PathBuf::from(path).file_name().unwrap_or_default().to_string_lossy())]), Instant::now())),
                ["failed", _] => self.note = Some((text("web.failed").to_owned(), Instant::now())),
                ["ended"] => self.has_ended = true,
                _ => {}
            }
        }
        found
    }

    fn take_picture(&mut self) {
        while self.private.state.pictures.len() > 1 {
            if let Some(old) = self.private.state.pictures.pop_front() {
                old.release();
            }
        }
        let Some(buffer) = self.private.state.pictures.pop_front() else { return };
        if let Ok(id) = self.pictures.show(&self.render, &buffer) {
            self.shown = Some(id);
        }
        self.in_use.push_back(buffer);
        while self.in_use.len() > KEPT {
            if let Some(old) = self.in_use.pop_front() {
                old.release();
            }
        }
    }

    fn write(&mut self, words: &str) {
        let plain: String = words.chars().map(|letter| if letter == '\n' { '\u{2028}' } else { letter }).filter(|letter| !letter.is_control()).collect();
        if !plain.is_empty() {
            self.unsaid += 1;
            self.tell(&format!("text {plain}"));
        }
    }

    fn special(&mut self, code: u32, is_down: bool, modifiers: egui::Modifiers) {
        if self.unsaid > 0 {
            return self.keys.push_back((code, is_down, modifiers));
        }
        let time = self.time();
        let held: Vec<u32> = [(modifiers.shift, 42), (modifiers.ctrl, 29)].into_iter().filter(|(is_held, _)| *is_held).map(|(_, code)| code).collect();
        held.iter().for_each(|code| self.private.key(*code, true, time));
        self.private.key(code, is_down, time);
        held.iter().for_each(|code| self.private.key(*code, false, time));
    }

    fn draw(&mut self, ui: &mut Ui, place: Rect) {
        let density = ui.ctx().pixels_per_point();
        let scale = density.ceil() as i32;
        let pixels = [place.width(), place.height()].map(|side| (side * density) as i32 / scale * scale);
        self.private.resize((pixels[0], pixels[1]), scale);
        let zoom = density / scale as f32;
        if self.zoom != zoom && self.private.state.window.is_some() {
            self.zoom = zoom;
            self.tell(&format!("zoom {zoom}"));
        }
        self.take_picture();
        let shown = Rect::from_min_size(place.min, vec2(pixels[0] as f32, pixels[1] as f32) / density);
        let response = ui.interact(shown, egui::Id::unique("web page"), Sense::click_and_drag());
        if let Some(id) = self.shown {
            ui.painter().image(id, shown, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
        self.give_input(ui, shown, &response, zoom);
        let time = self.time();
        self.private.shown(time);
    }

    fn give_input(&mut self, ui: &Ui, shown: Rect, response: &egui::Response, zoom: f32) {
        let time = self.time();
        let is_over = response.contains_pointer();
        if is_over {
            ui.ctx().set_cursor_icon(shape(self.private.state.cursor));
        }
        for event in ui.input(|input| input.events.clone()) {
            match event {
                egui::Event::PointerMoved(at) if is_over || response.dragged() => {
                    let at = (at - shown.min) * zoom;
                    self.private.point((at.x.into(), at.y.into()), time);
                }
                egui::Event::PointerButton { button: button @ (egui::PointerButton::Primary | egui::PointerButton::Secondary | egui::PointerButton::Middle), pressed, .. } if is_over || !pressed => {
                    let code = match button {
                        egui::PointerButton::Primary => 0x110,
                        egui::PointerButton::Secondary => 0x111,
                        _ => 0x112,
                    };
                    self.private.press(code, pressed, time);
                }
                egui::Event::PointerButton { button: egui::PointerButton::Extra1, pressed: true, .. } => self.tell("back"),
                egui::Event::PointerButton { button: egui::PointerButton::Extra2, pressed: true, .. } => self.tell("forward"),
                egui::Event::MouseWheel { unit, delta, .. } if is_over => {
                    self.pending -= f64::from(delta.y) * if unit == egui::MouseWheelUnit::Line { LINE } else { 1.0 };
                }
                egui::Event::Text(words) | egui::Event::Paste(words) => self.write(&words),
                egui::Event::Copy => self.tell("Copy"),
                egui::Event::Cut => self.tell("Cut"),
                egui::Event::Key { key, pressed: true, modifiers, .. } if modifiers.command && key == egui::Key::A => self.tell("SelectAll"),
                egui::Event::Key { key, pressed: true, modifiers, .. } if modifiers.command && key == egui::Key::Z => self.tell(if modifiers.shift { "Redo" } else { "Undo" }),
                egui::Event::Key { key: egui::Key::ArrowLeft, pressed: true, modifiers, .. } if modifiers.alt => self.tell("back"),
                egui::Event::Key { key: egui::Key::ArrowRight, pressed: true, modifiers, .. } if modifiers.alt => self.tell("forward"),
                egui::Event::Key { key, pressed, modifiers, .. } if !modifiers.alt => {
                    if let Some(code) = code_of(key) {
                        self.special(code, pressed, modifiers);
                    }
                }
                _ => {}
            }
        }
        if self.pending.abs() > 0.3 {
            let step = if self.pending.abs() < 2.0 { self.pending } else { self.pending * WHEEL };
            self.pending -= step;
            self.private.wheel(step, time);
            ui.ctx().request_repaint();
        }
    }
}

fn host_of(address: &str) -> String {
    let rest = address.split_once("://").map_or("", |(_, rest)| rest);
    rest.split(['/', '?', '#']).next().unwrap_or_default().rsplit('@').next().unwrap_or_default().to_owned()
}

impl App {
    pub fn open_store(&mut self, address: &str) {
        self.front = Front::Web;
        self.ui.close();
        if self.web.is_none() {
            let Some(render) = self.render.clone() else { return };
            match Web::new(render, &self.ctx) {
                Ok(web) => self.web = Some(web),
                Err(problem) => {
                    eprintln!("no web tab: {problem}");
                    self.front = Front::New;
                    self.ui.notice = Some(text("web.not_here").to_owned());
                }
            }
        }
        if let Some(web) = &mut self.web {
            web.add(address);
        }
    }

    pub fn show_web(&mut self, id: u32) {
        if let Some(web) = &mut self.web {
            web.show(id);
            self.front = Front::Web;
            self.ui.close();
        }
    }

    pub fn web_brings(&mut self, words: String) {
        if let Some(web) = &mut self.web {
            web.brought.push(words);
        }
    }

    pub fn close_web(&mut self, id: u32) {
        let Some(web) = &mut self.web else { return };
        web.close(id);
        if !web.pages.is_empty() {
            return;
        }
        web.stop();
        self.web = None;
        if self.front == Front::Web {
            self.front = if self.tabs.is_empty() { Front::New } else { Front::File };
        }
    }

    pub fn follow_web(&mut self) {
        let is_front = self.front == Front::Web;
        let Some(web) = &mut self.web else { return };
        web.private.turn();
        let _ = web.acknowledge.try_send(());
        let news = web.read_news();
        if is_front != web.is_awake && web.link.is_some() {
            web.is_awake = is_front;
            web.tell(if is_front { "show" } else { "sleep" });
        }
        if is_front {
            web.hidden_since = None;
            if web.link.is_none() {
                web.start();
            }
        } else if web.link.is_some() {
            let since = *web.hidden_since.get_or_insert_with(Instant::now);
            if since.elapsed() > SLEEPS_AFTER {
                web.stop();
            } else {
                self.ctx.request_repaint_after(SLEEPS_AFTER - since.elapsed() + Duration::from_millis(50));
            }
        }
        for one in news {
            match one {
                News::Link(link) => self.accept_link(&link),
                News::File(path) => self.desk.open(path),
            }
        }
    }

    pub fn web_screen(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme;
        let bar = Rect::from_min_size(rect.min, vec2(rect.width(), BAR));
        ui.painter().rect_filled(bar, 0.0, theme.panel);
        ui.painter().line_segment([bar.left_bottom(), bar.right_bottom()], Stroke::new(1.0, theme.line));
        let Some(web) = &self.web else { return };
        let Some(page) = web.page() else { return };
        let (can_back, can_forward) = (page.can_back || page.windows > 1, page.can_forward);
        let (problem, missing) = (page.problem.clone(), page.missing.clone());
        let (host, title, is_safe) = (page.host(), page.title.clone(), page.address.starts_with("https://"));
        let note = web.note.as_ref().filter(|(_, at)| at.elapsed() < TOLD_FOR).map(|(note, _)| note.clone());
        let at = |index: f32| pos2(bar.min.x + 24.0 + index * 34.0, bar.center().y);
        let mut told = None;
        for (index, (name, icon, can, tip, words)) in [
            ("web back", Icon::Back, can_back, "web.back", "back"),
            ("web forward", Icon::Forward, can_forward, "web.forward", "forward"),
            ("web again", Icon::Redo, true, "web.again", "reload"),
        ].into_iter().enumerate() {
            if self.icon_button(ui, at(index as f32), 13.0, name, icon, can).on_hover_text(text(tip)).clicked() {
                told = Some(words);
            }
        }
        let start = at(3.0).x - 4.0;
        if is_safe {
            let place = pos2(start + 6.0, bar.center().y);
            ui.painter().rect_filled(Rect::from_center_size(place + vec2(0.0, 2.5), vec2(10.0, 7.5)), 1.5, theme.accent);
            ui.painter().circle_stroke(place + vec2(0.0, -2.0), 3.3, Stroke::new(1.5, theme.accent));
        }
        theme.text(ui.painter(), pos2(start + 20.0, bar.center().y), Align2::LEFT_CENTER, &host, semibold(14.0), theme.text, 260.0);
        theme.text(ui.painter(), pos2(start + 290.0, bar.center().y), Align2::LEFT_CENTER, &title, regular(13.0), theme.muted, (bar.width() - start - 720.0).max(60.0));
        if let Some(note) = note {
            theme.text(ui.painter(), pos2(bar.max.x - 16.0, bar.center().y), Align2::RIGHT_CENTER, &note, medium(13.5), theme.accent, 380.0);
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }
        else if !missing.is_empty() && problem.is_none() {
            let words = fill("web.missing", &[("site", &missing[0])]);
            let words = if missing.len() > 1 { format!("{words} (+{})", missing.len() - 1) } else { words };
            let place = Rect::from_min_max(pos2(bar.max.x - 420.0, bar.min.y), bar.max);
            theme.text(ui.painter(), pos2(bar.max.x - 16.0, bar.center().y), Align2::RIGHT_CENTER, &words, medium(13.0), theme.warning, 400.0);
            ui.interact(place, egui::Id::unique("web missing"), Sense::hover()).on_hover_text(format!("{}\n{}", text("web.missing_why"), missing.join("\n")));
        }
        let page = Rect::from_min_max(pos2(rect.min.x, bar.max.y + 1.0), rect.max);
        let is_covered = self.ui.popup.is_some();
        let Some(web) = &mut self.web else { return };
        if let Some(words) = told {
            web.tell(words);
        }
        if web.has_ended {
            theme.text(ui.painter(), page.center() - vec2(0.0, 40.0), Align2::CENTER_CENTER, text("web.ended"), medium(16.0), theme.text, 600.0);
            let button = Rect::from_center_size(page.center() + vec2(0.0, 10.0), vec2(200.0, 40.0));
            if self.button(ui, button, "web reopen", text("web.reopen"), true)
                && let Some(web) = &mut self.web
            {
                web.start();
            }
            return;
        }
        if let Some((reason, host)) = problem {
            let (title, why) = match reason.as_str() {
                "offline" => (text("web.offline").to_owned(), text("web.offline_why")),
                "unknown" => (fill("web.stuck", &[("site", &host)]), text("web.unknown_why")),
                "insecure" => (fill("web.insecure", &[("site", &host)]), text("web.insecure_why")),
                _ => (fill("web.stuck", &[("site", &host)]), text("web.silent_why")),
            };
            let center = page.center() - vec2(0.0, 60.0);
            theme.text(ui.painter(), center, Align2::CENTER_CENTER, &title, semibold(18.0), theme.text, page.width() - 80.0);
            for (index, line) in why.split('|').enumerate() {
                theme.text(ui.painter(), center + vec2(0.0, 34.0 + index as f32 * 23.0), Align2::CENTER_CENTER, line, regular(14.0), theme.muted, page.width() - 80.0);
            }
            let button = Rect::from_center_size(center + vec2(0.0, 134.0), vec2(200.0, 42.0));
            if self.button(ui, button, "web retry", text("web.retry"), true)
                && let Some(web) = &mut self.web
            {
                web.retry();
            }
            return;
        }
        if web.shown.is_none() {
            theme.text(ui.painter(), page.center(), Align2::CENTER_CENTER, text("app.loading"), medium(16.0), theme.muted, 400.0);
        }
        if !is_covered {
            web.draw(ui, page);
        } else if let Some(id) = web.shown {
            ui.painter().image(id, page, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
    }

    pub fn describe_web(&self) -> String {
        let page = self.web.as_ref().map(|web| {
            let pages: Vec<String> = web.pages.iter().map(|page| format!("{}{}:{} problem={:?} missing={:?}", if page.id == web.active { "*" } else { "" }, page.host(), page.title, page.problem, page.missing)).collect();
            format!("{pages:?} shown={} {}", web.shown.is_some(), if web.link.is_none() { "asleep" } else if web.has_ended { "ended" } else { "alive" })
        });
        format!("front={:?} web={page:?}", self.front)
    }
}
