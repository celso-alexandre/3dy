use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui::{self, Align2, Id, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::{Value, json};
use slicer_guard::Link;
use slicer_links::Credit;

use crate::app::App;
use crate::courier::amount;
use crate::theme::{Icon, medium, regular, semibold};

const MOST_AT_ONCE: usize = 4;

struct Row {
    id: u64,
    name: String,
    address: String,
    received: u64,
    total: Option<u64>,
    failure: Option<String>,
    link: Option<Arc<Link>>,
}

pub struct Arriving {
    ctx: egui::Context,
    sender: Sender<(u64, Value)>,
    messages: Receiver<(u64, Value)>,
    rows: Vec<Row>,
    next: u64,
    switch: Option<(bool, Option<String>)>,
    credits: HashMap<String, Option<Credit>>,
}

impl Arriving {
    pub fn new(ctx: egui::Context) -> Self {
        let (sender, messages) = channel();
        Self { ctx, sender, messages, rows: Vec::new(), next: 1, switch: None, credits: HashMap::new() }
    }

    fn ask(&mut self, wish: &Value) -> Option<(u64, Arc<Link>)> {
        let link = Arc::new(slicer_guard::helper()?.links(wish.clone()).ok()?);
        let id = self.next;
        self.next += 1;
        let (sender, ctx, own) = (self.sender.clone(), self.ctx.clone(), Arc::clone(&link));
        std::thread::spawn(move || {
            while let Ok(Some((message, _))) = own.receive::<Value>() {
                if sender.send((id, message)).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
            let _ = sender.send((id, json!({"ended": true})));
            ctx.request_repaint();
        });
        Some((id, link))
    }

    pub fn describe(&self) -> String {
        let row = |row: &Row| format!("{}:{}/{}:{}", row.name, row.received, row.total.unwrap_or(0), row.failure.as_deref().unwrap_or("going"));
        format!("[{}]", self.rows.iter().map(row).collect::<Vec<_>>().join(";").replace(' ', "_"))
    }

    fn heard(&mut self, id: u64, message: &Value) {
        if message["ready"].is_string() || message["refused"].is_string() {
            self.rows.retain(|row| row.id != id);
        }
        let Some(row) = self.rows.iter_mut().find(|row| row.id == id) else { return };
        if let Some(received) = message["received"].as_u64() {
            (row.received, row.total) = (received, message["total"].as_u64().filter(|total| *total > 0));
        }
        if let Some(failure) = message["failure"].as_str() {
            (row.failure, row.link) = (Some(failure.to_owned()), None);
        } else if message["ended"] == true && row.failure.is_none() {
            (row.failure, row.link) = (Some(slicer_links::Failure::CutOff.message()), None);
        }
    }
}

impl App {
    pub fn accept_link(&mut self, address: &str) {
        let name = match slicer_links::Link::read(address) {
            Ok(link) => link.name().to_owned(),
            Err(refusal) => return self.ui.notice = Some(refusal.message()),
        };
        let rows = &mut self.arriving.rows;
        rows.retain(|row| row.failure.is_none() || row.name != name);
        let active = rows.iter().filter(|row| row.failure.is_none());
        if active.clone().any(|row| row.address == address) {
            return;
        }
        if active.count() >= MOST_AT_ONCE {
            return self.ui.notice = Some(slicer_links::Refusal::TooMany.message());
        }
        match self.arriving.ask(&json!({"accept": address})) {
            Some((id, link)) => self.arriving.rows.push(Row { id, name, address: address.to_owned(), received: 0, total: None, failure: None, link: Some(link) }),
            None => self.ui.notice = Some(crate::text::text("links.unavailable").to_owned()),
        }
    }

    pub fn follow_arriving(&mut self) {
        while let Ok((id, message)) = self.arriving.messages.try_recv() {
            let is_known = self.arriving.rows.iter().any(|row| row.id == id);
            if let Some(path) = message["ready"].as_str().filter(|_| is_known) {
                self.desk.open(PathBuf::from(path));
            }
            if let Some(words) = message["refused"].as_str() {
                self.ui.notice = Some(words.to_owned());
            }
            if let Some(is_on) = message["handler"]["on"].as_bool() {
                self.arriving.switch = Some((is_on, message["handler"]["note"].as_str().map(str::to_owned)));
            }
            self.arriving.heard(id, &message);
        }
    }

    pub fn file_menu_opened(&mut self) {
        let tabs = &self.tabs;
        self.arriving.credits.retain(|id, _| tabs.iter().any(|tab| tab.id == *id));
        self.arriving.ask(&json!({"status": true}));
        let (tab, source) = (self.tabs[self.active].id.clone(), self.file().source());
        let Some(source) = source else { return };
        self.later(move || Credit::of(source.package()), move |app, credit| {
            app.arriving.credits.insert(tab, credit.flatten());
        });
    }

    pub fn links_switch(&self) -> (bool, Option<String>) {
        self.arriving.switch.clone().unwrap_or_default()
    }

    pub fn flip_links_switch(&mut self) {
        let is_on = !self.links_switch().0;
        self.arriving.ask(&json!({"switch": is_on}));
    }

    pub fn credit(&self) -> Option<Credit> {
        self.arriving.credits.get(&self.tabs[self.active].id)?.clone()
    }

    pub fn open_page(&mut self, address: &str) {
        self.arriving.ask(&json!({"page": address}));
    }

    pub fn arriving_cards(&mut self, ctx: &egui::Context, rect: Rect) {
        const WIDTH: f32 = 330.0;
        if self.arriving.rows.is_empty() {
            return;
        }
        let theme = self.theme;
        let rows = std::mem::take(&mut self.arriving.rows);
        let mut bottom = rect.max.y - 46.0;
        let mut closed = None;
        for row in &rows {
            let words = row.failure.clone().unwrap_or_else(|| amount(row.received, row.total));
            let ink = if row.failure.is_some() { theme.text } else { theme.muted };
            let galley = ctx.fonts_mut(|fonts| fonts.layout(words, regular(12.5), ink, WIDTH - 28.0));
            let height = 40.0 + galley.size().y + if row.failure.is_some() { 6.0 } else { 18.0 };
            let card = Rect::from_min_max(pos2(rect.max.x - 14.0 - WIDTH, bottom - height), pos2(rect.max.x - 14.0, bottom));
            bottom = card.min.y - 8.0;
            egui::Area::new(Id::unique(("arriving", row.id))).order(egui::Order::Middle).fixed_pos(card.min).constrain(false).show(ctx, |ui: &mut Ui| {
                ui.allocate_exact_size(card.size(), Sense::click());
                let edge = if row.failure.is_some() { theme.warning } else { theme.strong_line };
                ui.painter().rect(card, 6.0, theme.raised, Stroke::new(1.0, edge), StrokeKind::Inside);
                let title = if row.failure.is_some() { row.name.clone() } else { slicer_links::text::fill("download.title", &[("name", &row.name)]) };
                theme.text(ui.painter(), card.min + vec2(14.0, 11.0), Align2::LEFT_TOP, &title, semibold(13.5), theme.text, WIDTH - 60.0);
                ui.painter().galley(card.min + vec2(14.0, 33.0), galley, ink);
                if row.failure.is_none() {
                    let track = Rect::from_min_max(pos2(card.min.x + 14.0, card.max.y - 15.0), pos2(card.max.x - 14.0, card.max.y - 10.0));
                    ui.painter().rect_filled(track, 2.5, theme.line);
                    if let Some(total) = row.total {
                        let share = (row.received as f32 / total.max(1) as f32).clamp(0.0, 1.0);
                        ui.painter().rect_filled(Rect::from_min_size(track.min, vec2(track.width() * share, track.height())), 2.5, theme.accent);
                    }
                }
                let close = self.icon_button(ui, pos2(card.max.x - 20.0, card.min.y + 19.0), 10.0, &format!("close download {}", row.id), Icon::Close, true);
                let close = if row.failure.is_none() { close.on_hover_text(slicer_links::text::text("download.cancel")) } else { close };
                if close.clicked() {
                    closed = Some(row.id);
                }
            });
        }
        self.arriving.rows = rows;
        if let Some(id) = closed {
            if let Some(link) = self.arriving.rows.iter().find(|row| row.id == id).and_then(|row| row.link.as_ref()) {
                let _ = link.send(&"stop", &[]);
            }
            self.arriving.rows.retain(|row| row.id != id);
        }
    }

    pub fn credit_lines(credit: &Credit) -> Vec<(String, egui::FontId, bool)> {
        let selling = credit.selling();
        let question = slicer_links::text::text("credit.question");
        let mut lines = vec![(credit.author_line(), medium(13.0), true)];
        lines.extend(credit.originals.iter().filter(|original| !original.author.is_empty() && original.author != credit.author).take(2).map(|original| {
            (slicer_links::text::fill("credit.original", &[("author", &original.author)]), regular(12.0), false)
        }));
        lines.push((credit.license_line(), regular(12.0), false));
        lines.push((format!("{question} {}.", selling.answer()), semibold(13.0), true));
        lines.push((selling.reason(), regular(12.0), false));
        lines
    }
}
