use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Id, LayerId, Order, Pos2, Rect, Stroke, StrokeKind, pos2, vec2};
use slicer_import::{Into, Kind};
use slicer_model::{ObjectId, PlateId};

use crate::app::App;
use crate::listener::{Heard, Listener};
use crate::making::is_picture;
use crate::text::text;
use crate::theme::semibold;
use crate::workbench::{LEFT, Popup, TABS};

const MOST_FILES: usize = 60;
const PATIENCE: Duration = Duration::from_millis(400);

#[derive(Default)]
pub struct Dropping {
    listener: Option<Listener>,
    pointer: Option<crate::display::Pointer>,
    dropped_at: Option<Pos2>,
    over: Option<Pos2>,
    late: Option<(Vec<PathBuf>, Instant)>,
    waiting: VecDeque<(String, PathBuf, Into)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    Tab,
    Plate,
}

pub fn is_ours(path: &Path) -> bool {
    path.extension().is_some_and(|ending| ending.eq_ignore_ascii_case("3mf")) || Kind::of(path).is_some() || is_picture(path)
}

#[cfg(unix)]
fn path_of(bytes: Vec<u8>) -> PathBuf {
    <std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(bytes).into()
}

#[cfg(windows)]
fn path_of(bytes: Vec<u8>) -> PathBuf {
    String::from_utf8_lossy(&bytes).into_owned().into()
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn decoded(text: &str) -> Option<PathBuf> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.bytes();
    while let Some(byte) = rest.next() {
        if byte != b'%' {
            bytes.push(byte);
            continue;
        }
        let digit = |byte: Option<u8>| char::from(byte?).to_digit(16);
        bytes.push((digit(rest.next())? * 16 + digit(rest.next())?) as u8);
    }
    (bytes.starts_with(b"/") && !bytes.contains(&0)).then(|| path_of(bytes))
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn paths_in(list: &str) -> Vec<PathBuf> {
    let addresses = list.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#'));
    let path = |address: &str| {
        let rest = address.strip_prefix("file://")?;
        decoded(rest.strip_prefix("localhost").unwrap_or(rest))
    };
    addresses.filter_map(path).take(MOST_FILES).collect()
}

impl Dropping {
    pub fn listen(&mut self, connection: Option<crate::display::Connection>, ctx: &egui::Context) {
        let Some(connection) = connection else { return };
        match Listener::start(connection, ctx.clone()) {
            Ok(listener) => self.listener = Some(listener),
            Err(error) => eprintln!("dropped files will not arrive: {error}"),
        }
    }

    pub fn point_with(&mut self, pointer: Option<crate::display::Pointer>) {
        self.pointer = pointer;
    }

    pub fn arrive(&mut self, files: Vec<PathBuf>, ctx: &egui::Context) {
        self.dropped_at = self.pointer.as_ref().and_then(|pointer| pointer.place(ctx.pixels_per_point()));
        self.late = Some((files, Instant::now()));
    }

    pub fn stop(&mut self) {
        self.listener = None;
    }
}

impl App {
    pub fn is_dragging_file(&self) -> bool {
        self.dropping.over.is_some() || self.ctx.input(|input| !input.raw.hovered_files.is_empty())
    }

    fn drop_target(&self, at: Pos2) -> Target {
        let can_join = !self.tabs.is_empty() && self.painting.is_none() && self.shaping.is_none();
        if can_join && at.y > TABS { Target::Plate } else { Target::Tab }
    }

    pub fn follow_drops(&mut self, ctx: &egui::Context) {
        let heard = self.dropping.listener.as_ref().map(Listener::heard).unwrap_or_default();
        for heard in heard {
            match heard {
                Heard::Over(at) => self.dropping.over = Some(at),
                Heard::Left => self.dropping.over = None,
                Heard::Dropped(at, files) => {
                    self.dropping.over = None;
                    self.take_files(files, Some(at), ctx);
                }
            }
        }
        let files: Vec<PathBuf> = ctx.input(|input| input.raw.dropped_files.iter().map(|file| file.path().to_path_buf()).filter(|path| !path.as_os_str().is_empty()).collect());
        if !files.is_empty() {
            self.dropping.arrive(files, ctx);
        } else if let Some((files, since)) = self.dropping.late.take() {
            let at = self.dropping.dropped_at.take();
            let at = at.or_else(|| ctx.input(|input| input.events.iter().rev().find_map(|event| if let egui::Event::PointerMoved(at) = event { Some(*at) } else { None })));
            if at.is_some() || since.elapsed() > PATIENCE {
                self.take_files(files, at, ctx);
            } else {
                self.dropping.late = Some((files, since));
            }
        }
        if self.dropping.late.is_some() {
            ctx.request_repaint_after(Duration::from_millis(30));
        }
        self.join_next();
        self.show_drop_target(ctx);
    }

    pub fn take_files(&mut self, files: Vec<PathBuf>, at: Option<Pos2>, ctx: &egui::Context) {
        let (ours, others): (Vec<PathBuf>, Vec<PathBuf>) = files.into_iter().partition(|path| is_ours(path) && slicer_guard::is_file(path));
        if ours.is_empty() || !others.is_empty() {
            self.ui.notice = Some(text("app.unreadable_drop").to_owned());
        }
        let unknown = Pos2::new(LEFT, TABS + 1.0);
        let target = self.drop_target(at.unwrap_or(unknown));
        let (pictures, ours): (Vec<PathBuf>, Vec<PathBuf>) = ours.into_iter().partition(|path| target == Target::Plate && is_picture(path));
        if !pictures.is_empty() {
            let (tab, plate) = self.place();
            pictures.into_iter().for_each(|path| self.make_from_picture(tab.clone(), plate.clone(), path));
        }
        if ours.is_empty() {
            return ctx.request_repaint();
        }
        if target == Target::Tab {
            return ours.into_iter().for_each(|path| self.open(path, ctx));
        }
        self.ui.close();
        if let ([path], Some(at)) = (ours.as_slice(), at)
            && let Some(object) = self.piece_under(at)
        {
            self.show_popup(Popup::DropChoice { at, path: path.clone(), object });
            return ctx.request_repaint();
        }
        let tab = &self.tabs[self.active];
        let (id, plate) = (tab.id.clone(), tab.view().id.clone());
        self.dropping.waiting.extend(ours.into_iter().map(|path| (id.clone(), path, Into::Plate(plate.clone()))));
        ctx.request_repaint();
    }

    fn piece_under(&self, at: Pos2) -> Option<ObjectId> {
        if self.work.layers.is_some() {
            return None;
        }
        let tab = &self.tabs[self.active];
        let hit = tab.pick(glam::DVec2::new(f64::from(at.x - LEFT), f64::from(at.y - TABS)))?;
        Some(tab.view().pieces[hit.piece].object.clone())
    }

    pub fn join_dropped(&mut self, tab: String, path: PathBuf, plate: PlateId) {
        self.dropping.waiting.push_back((tab, path, Into::Plate(plate)));
    }

    fn join_next(&mut self) {
        if self.dropping.waiting.is_empty() || !self.is_free_to_join() || self.is_preparing() {
            return;
        }
        while let Some((tab, path, into)) = self.dropping.waiting.pop_front() {
            if self.tabs.iter().any(|own| own.id == tab) {
                return self.join_file(tab, path, into);
            }
        }
    }

    fn show_drop_target(&self, ctx: &egui::Context) {
        if !self.is_dragging_file() || self.tabs.is_empty() {
            return;
        }
        let whole = ctx.content_rect();
        let tabs = Rect::from_min_size(whole.min, vec2(whole.width(), TABS));
        let size = self.tabs[self.active].camera.viewport;
        let is_shaping = self.painting.is_some() || self.shaping.is_some();
        let plate = Rect::from_min_size(pos2(whole.min.x + LEFT, whole.min.y + TABS), vec2(size.x as f32, size.y as f32));
        let lit = self.dropping.over.map(|at| self.drop_target(at));
        let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::unique("drop target")));
        let theme = self.theme;
        for (target, rect, label) in [(Target::Tab, tabs, text("join.drop_tab")), (Target::Plate, plate, text("join.drop_plate"))] {
            if lit.is_some_and(|lit| lit != target) || is_shaping && target == Target::Plate {
                continue;
            }
            painter.rect(rect.shrink(2.0), 6.0, theme.accent.gamma_multiply(0.14), Stroke::new(3.0, theme.accent), StrokeKind::Inside);
            let galley = painter.layout_no_wrap(label.to_owned(), semibold(if target == Target::Plate { 17.0 } else { 14.0 }), theme.on_accent);
            let at = pos2(rect.center().x, if target == Target::Plate { rect.min.y + 40.0 } else { rect.center().y });
            let pill = Rect::from_center_size(at, galley.size() + vec2(32.0, if target == Target::Plate { 18.0 } else { 10.0 }));
            painter.rect_filled(pill, 7.0, theme.accent);
            painter.galley(Align2::CENTER_CENTER.anchor_size(at, galley.size()).min, galley, theme.on_accent);
        }
    }

    pub fn describe_drop(&self) -> String {
        format!("over={:?} listening={} waiting={}", self.dropping.over.map(|at| (at, self.drop_target(at))), self.dropping.listener.is_some(), self.dropping.waiting.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_local_paths_come_out_of_a_dropped_list() {
        let list = "# from a file manager\r\nfile:///home/a/pe%C3%A7a%20um.3mf\r\nfile://localhost/b.STL\r\nhttps://example.com/c.3mf\r\nfile://other/d.3mf\r\nfile:///e%00.obj\r\nfile:///f%2\r\n/g.3mf\r\n\r\n";
        let found = paths_in(list);
        assert_eq!(found, [PathBuf::from("/home/a/pe\u{e7}a um.3mf"), PathBuf::from("/b.STL")]);
        assert!(paths_in(&"file:///x.3mf\n".repeat(5000)).len() == MOST_FILES);
        assert!(paths_in("").is_empty() && paths_in("file://").is_empty() && paths_in("file:///%").is_empty());
    }

    #[test]
    fn only_files_we_can_open_are_ours() {
        let ours = ["/a.3mf", "/a.3MF", "/a.stl", "/a.Obj", "/a.png"].map(|path| is_ours(Path::new(path)));
        assert_eq!(ours, [true; 5]);
        assert!(!["/a.gif", "/a", "/3mf", "/a.3mf.crdownload"].iter().any(|path| is_ours(Path::new(path))));
    }
}
