#[path = "web/stores.rs"]
mod stores;

pub use stores::{Front, STORES};

use eframe::egui::{Rect, Ui};

use crate::app::App;

pub enum Web {}

impl Web {
    pub fn tabs(&self) -> Vec<(u32, String)> {
        match *self {}
    }

    pub fn active(&self) -> u32 {
        match *self {}
    }
}

impl App {
    pub fn open_store(&mut self, address: &str) {
        slicer_guard::open_page(address);
    }

    pub fn show_web(&mut self, _: u32) {}

    pub fn web_brings(&mut self, _: String) {}

    pub fn close_web(&mut self, _: u32) {}

    pub fn follow_web(&mut self) {}

    pub fn web_screen(&mut self, _: &mut Ui, _: Rect) {}

    pub fn describe_web(&self) -> String {
        format!("front={:?} web=None", self.front)
    }
}
