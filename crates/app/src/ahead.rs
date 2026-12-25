use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::Instant;

use eframe::egui;

use crate::app::App;
use crate::slicing::OwnSlicing;
use crate::text::text;

pub struct Ahead {
    slicing: Arc<OwnSlicing>,
    support: Option<Result<(), String>>,
    answer: Receiver<Result<(), String>>,
    pub touched: Instant,
}

impl Ahead {
    pub fn slicing(&self) -> Arc<OwnSlicing> {
        Arc::clone(&self.slicing)
    }

    pub fn new(slicing: Arc<OwnSlicing>, ctx: egui::Context) -> Self {
        let (sender, answer) = channel();
        let own = Arc::clone(&slicing);
        std::thread::spawn(move || {
            let support = own.support();
            if let Err(reason) = &support {
                eprintln!("no slicing ahead: {reason}");
            }
            let _ = sender.send(support);
            ctx.request_repaint();
        });
        Self { slicing, support: None, answer, touched: Instant::now() }
    }

    pub fn is_supported(&self) -> bool {
        matches!(self.support, Some(Ok(())))
    }

    pub fn is_usable(&self) -> bool {
        self.is_supported() || self.slicing.is_fake()
    }

    pub fn refusal(&self) -> Option<String> {
        matches!(self.support, Some(Err(_))).then(|| text("ahead.unsupported").to_owned())
    }

    pub fn allow(&self, is_allowed: bool) {
        self.slicing.allow_ahead(is_allowed);
    }

    pub fn describe(&self) -> &'static str {
        match &self.support {
            None => "unknown",
            Some(Err(_)) => "unsupported",
            Some(Ok(())) => "supported",
        }
    }
}

impl App {
    pub fn follow_ahead(&mut self) {
        if let Ok(support) = self.ahead.answer.try_recv() {
            self.ahead.support = Some(support);
            self.ahead.allow(self.preferences.slices_ahead());
        }
    }
}
