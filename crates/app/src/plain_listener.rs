use std::path::PathBuf;

use eframe::egui::{self, Pos2};

use crate::display::Connection;

#[allow(dead_code)]
#[derive(Debug, PartialEq)]
pub enum Heard {
    Over(Pos2),
    Left,
    Dropped(Pos2, Vec<PathBuf>),
}

pub enum Listener {}

impl Listener {
    pub fn start(connection: Connection, _: egui::Context) -> Result<Self, String> {
        match connection {}
    }

    pub fn heard(&self) -> Vec<Heard> {
        match *self {}
    }
}
