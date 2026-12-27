use eframe::egui;

pub enum Connection {}

pub fn window_connection<T>(_: &T) -> Option<Connection> {
    None
}

pub fn reachable() -> std::io::Result<()> {
    Ok(())
}

pub enum Pointer {}

impl Pointer {
    pub fn of<T>(_: &T) -> Option<Self> {
        None
    }

    pub fn place(&self, _: f32) -> Option<egui::Pos2> {
        match *self {}
    }
}
