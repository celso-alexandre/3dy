use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eframe::egui::{self, Align2, Color32, ColorImage, Pos2, Rect, Shape, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, pos2, vec2};
use slicer_mcp::{Folders, Prices, my_machines, open_project};
use slicer_model::Document;
use slicer_package::Package;
use slicer_view::picture::Painter;
use slicer_view::thumbnail::Thumbnail;

use crate::app::App;
use crate::text::{count, text};
use crate::theme::{Theme, medium, regular, semibold};

const MOST_RECENT: usize = 30;
const MOST_FOUND: usize = 24;
const MOST_CACHED: usize = 300;
const SIDE: usize = 384;
const LARGEST_SIDE: u32 = 4096;
const LARGEST_PICTURE: usize = 64 << 20;
const LARGEST_DRAWN: u64 = 60 << 20;
const EMBEDDED: [&str; 3] = ["Metadata/plate_1.png", "Metadata/thumbnail.png", "Metadata/plate_no_light_1.png"];
const USUAL_FOLDERS: [(&str, &str); 3] = [("XDG_DOWNLOAD_DIR", "Downloads"), ("XDG_DOCUMENTS_DIR", "Documents"), ("XDG_DESKTOP_DIR", "Desktop")];

const MARGIN: f32 = 32.0;
const GAP: f32 = 16.0;
const LEAST_WIDTH: f32 = 224.0;
const WORDS: f32 = 64.0;

#[derive(Clone, Debug, PartialEq)]
struct Entry {
    path: PathBuf,
    at: u64,
    is_pinned: bool,
}

enum Reply {
    Found(Vec<Entry>),
    Picture(PathBuf, Option<TextureHandle>),
}

struct Helper {
    jobs: Sender<PathBuf>,
    replies: Receiver<Reply>,
    is_stopped: Arc<AtomicBool>,
}

impl Drop for Helper {
    fn drop(&mut self) {
        self.is_stopped.store(true, Ordering::Relaxed);
    }
}

pub struct Start {
    list: Option<PathBuf>,
    recent: Vec<Entry>,
    found: Vec<Entry>,
    seen: HashSet<(String, PathBuf)>,
    pictures: HashMap<PathBuf, Option<TextureHandle>>,
    helper: Option<Helper>,
    advice: Option<Result<slicer_mcp::Advice, String>>,
    has_asked: bool,
}

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

fn read_list(text: &str) -> Vec<Entry> {
    let entry = |line: &str| {
        let mut fields = line.splitn(3, '\t');
        let (at, pinned, path) = (fields.next()?.parse().ok()?, fields.next()?, PathBuf::from(fields.next()?));
        path.is_absolute().then_some(Entry { path, at, is_pinned: pinned == "pinned" })
    };
    text.lines().filter_map(entry).collect()
}

fn write_list(entries: &[Entry]) -> String {
    let line = |entry: &Entry| {
        let path = entry.path.to_str().filter(|path| !path.contains(['\n', '\r']))?;
        Some(format!("{}\t{}\t{path}\n", entry.at, if entry.is_pinned { "pinned" } else { "recent" }))
    };
    entries.iter().filter_map(line).collect()
}

fn sort(entries: &mut Vec<Entry>) {
    entries.sort_by_key(|entry| (!entry.is_pinned, std::cmp::Reverse(entry.at)));
    let pinned = entries.iter().filter(|entry| entry.is_pinned).count();
    entries.truncate(pinned + MOST_RECENT);
}

fn usual_folders(home: &Path, own: &str) -> Vec<PathBuf> {
    let named = |key: &str| {
        let value = own.lines().find_map(|line| line.trim().strip_prefix(key)?.strip_prefix('='))?.trim_matches('"');
        Some(value.strip_prefix("$HOME/").map_or_else(|| PathBuf::from(value), |rest| home.join(rest)))
    };
    USUAL_FOLDERS.iter().map(|(key, usual)| named(key).unwrap_or_else(|| home.join(usual))).filter(|folder| folder != home && slicer_guard::is_folder(folder)).collect()
}

pub fn own_folder() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let own = std::env::var_os("XDG_CONFIG_HOME").map_or_else(|| home.join(".config"), PathBuf::from).join("user-dirs.dirs");
    usual_folders(&home, &std::fs::read_to_string(own).unwrap_or_default()).into_iter().next().unwrap_or(home)
}

fn find_files() -> Vec<Entry> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else { return Vec::new() };
    let own = std::env::var_os("XDG_CONFIG_HOME").map_or_else(|| home.join(".config"), PathBuf::from).join("user-dirs.dirs");
    let folders = usual_folders(&home, &std::fs::read_to_string(own).unwrap_or_default());
    let files = Folders::new(folders).search("").into_iter();
    let is_sliced = |path: &Path| path.to_string_lossy().to_lowercase().ends_with(".gcode.3mf");
    let files = files.filter(|file| !is_sliced(&file.path)).take(MOST_FOUND + MOST_RECENT);
    files.map(|file| Entry { at: seconds(file.changed), path: file.path, is_pinned: false }).collect()
}

pub fn decode(bytes: &[u8]) -> Option<ColorImage> {
    let mut decoder = png::Decoder::new_with_limits(Cursor::new(bytes), png::Limits { bytes: LARGEST_PICTURE });
    decoder.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().ok()?;
    let (width, height) = (reader.info().width, reader.info().height);
    if width == 0 || height == 0 || width.max(height) > LARGEST_SIDE {
        return None;
    }
    let mut data = vec![0; reader.output_buffer_size().filter(|size| *size <= LARGEST_PICTURE)?];
    let samples = reader.next_frame(&mut data).ok()?.color_type.samples();
    let (width, height) = (width as usize, height as usize);
    if data.len() < width * height * samples {
        return None;
    }
    let step = width.max(height).div_ceil(SIDE);
    let size = [(width / step).max(1), (height / step).max(1)];
    let mut pixels = Vec::with_capacity(size[0] * size[1]);
    for (row, column) in (0..size[1]).flat_map(|row| (0..size[0]).map(move |column| (row, column))) {
        let mut sum = [0_u32; 4];
        let mut known = 0;
        for (y, x) in (0..step).flat_map(|y| (0..step).map(move |x| (row * step + y, column * step + x))).filter(|(y, x)| *y < height && *x < width) {
            let at = (y * width + x) * samples;
            let pixel = &data[at..at + samples];
            let alpha = u32::from(pixel[samples - 1]);
            let color = if samples < 3 { [pixel[0]; 3] } else { [pixel[0], pixel[1], pixel[2]] };
            (0..3).for_each(|channel| sum[channel] += u32::from(color[channel]) * alpha / 255);
            sum[3] += alpha;
            known += 1;
        }
        let [red, green, blue, alpha] = sum.map(|value| (value / known.max(1)) as u8);
        pixels.push(Color32::from_rgba_premultiplied(red, green, blue, alpha));
    }
    Some(ColorImage::new(size, pixels))
}

fn draw(path: &Path) -> Option<Vec<u8>> {
    let details = slicer_guard::details(path).ok()?;
    if details.size > LARGEST_DRAWN {
        return None;
    }
    let opened = open_project(path).ok()?;
    let document = opened.editor.document();
    let plate = document.plates.iter().find(|plate| !plate.placements.is_empty())?;
    Painter::new(my_machines()).thumbnail(document, &plate.id, &Thumbnail { size: SIDE, from_above: false, has_light: true })
}

fn embedded(path: &Path) -> Option<Vec<u8>> {
    if !path.extension()?.eq_ignore_ascii_case("3mf") {
        return None;
    }
    let package = Package::read(path).ok()?;
    let is_small = |name: &&&str| package.size(name).is_some_and(|size| size <= LARGEST_PICTURE as u64);
    EMBEDDED.iter().filter(is_small).filter_map(|name| package.bytes(name).ok()).find(|bytes| decode(bytes).is_some_and(|image| image.pixels.iter().any(|pixel| pixel.a() > 0)))
}

fn cache_folder() -> Option<PathBuf> {
    let own = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|path| path.is_absolute());
    let base = own.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache")))?;
    Some(base.join("3dy/pictures"))
}

fn cached_name(path: &Path) -> Option<String> {
    let details = slicer_guard::details(path).ok()?;
    let mut hasher = DefaultHasher::new();
    (path, details.size, details.changed?).hash(&mut hasher);
    Some(format!("{:016x}.png", hasher.finish()))
}

fn keep(cached: &Path, bytes: &[u8]) {
    let partial = cached.with_extension("partial");
    let folder = cached.parent().map_or(Ok(()), std::fs::create_dir_all);
    if let Err(error) = folder.and_then(|()| std::fs::write(&partial, bytes)).and_then(|()| std::fs::rename(&partial, cached)) {
        eprintln!("picture not kept: {error}");
    }
}

fn wait_for_drawing(path: &Path) {
    const PATIENCE: Duration = Duration::from_secs(8);
    let started = std::time::Instant::now();
    while DRAWING.lock().unwrap_or_else(PoisonError::into_inner).contains(path) && started.elapsed() < PATIENCE {
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn picture(path: &Path, cache: Option<&Path>) -> Option<ColorImage> {
    wait_for_drawing(path);
    let cached = cache.zip(cached_name(path)).map(|(folder, name)| folder.join(name));
    if let Some(image) = cached.as_ref().and_then(|cached| decode(&std::fs::read(cached).ok()?)) {
        return Some(image);
    }
    let bytes = embedded(path).or_else(|| draw(path))?;
    let image = decode(&bytes)?;
    if let Some(cached) = cached {
        keep(&cached, &bytes);
    }
    Some(image)
}

fn prune(folder: &Path) {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut files: Vec<(SystemTime, PathBuf)> = files.filter_map(|file| Some((file.metadata().ok()?.modified().ok()?, file.path()))).collect();
    files.sort();
    let extra = files.len().saturating_sub(MOST_CACHED);
    files.into_iter().take(extra).for_each(|(_, path)| drop(std::fs::remove_file(path)));
}

impl Helper {
    fn start(ctx: &egui::Context) -> Self {
        let ((jobs, waiting), (sender, replies)) = (channel::<PathBuf>(), channel());
        let is_stopped = Arc::new(AtomicBool::new(false));
        let (stopped, ctx) = (Arc::clone(&is_stopped), ctx.clone());
        let (search, repaint) = (sender.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = search.send(Reply::Found(find_files()));
            repaint.request_repaint();
        });
        std::thread::spawn(move || {
            let cache = cache_folder();
            cache.iter().for_each(|folder| prune(folder));
            for path in waiting {
                if stopped.load(Ordering::Relaxed) {
                    return;
                }
                let image = std::panic::catch_unwind(|| picture(&path, cache.as_deref())).ok().flatten();
                let texture = image.map(|image| ctx.load_texture("start", image, TextureOptions::LINEAR));
                if sender.send(Reply::Picture(path, texture)).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
        });
        Self { jobs, replies, is_stopped }
    }
}

static DRAWING: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Mutex::default);

impl Start {
    pub fn standard() -> Self {
        Self::load(Prices::standard_path().map(|prices| prices.with_file_name("recent.tsv")))
    }

    fn load(list: Option<PathBuf>) -> Self {
        let mut recent = read_list(&list.as_ref().and_then(|path| std::fs::read_to_string(path).ok()).unwrap_or_default());
        sort(&mut recent);
        Self { list, recent, found: Vec::new(), seen: HashSet::new(), pictures: HashMap::new(), helper: None, advice: None, has_asked: false }
    }

    fn save(&self) {
        let Some(path) = &self.list else { return };
        let partial = path.with_extension("partial");
        let folder = path.parent().map_or(Ok(()), std::fs::create_dir_all);
        if let Err(error) = folder.and_then(|()| std::fs::write(&partial, write_list(&self.recent))).and_then(|()| std::fs::rename(&partial, path)) {
            eprintln!("recent files not saved: {error}");
        }
    }

    fn remember(&mut self, path: PathBuf, at: u64) {
        let known = self.recent.iter().position(|entry| entry.path == path).map(|known| self.recent.remove(known));
        self.recent.push(Entry { path, at, is_pinned: known.is_some_and(|known| known.is_pinned) });
        sort(&mut self.recent);
        self.save();
    }

    fn pin(&mut self, entry: &Entry) {
        self.recent.retain(|known| known.path != entry.path);
        self.recent.push(Entry { is_pinned: !entry.is_pinned, ..entry.clone() });
        sort(&mut self.recent);
        self.save();
    }

    fn follow(&mut self, open: impl Iterator<Item = (String, PathBuf)>, is_empty: bool, ctx: &egui::Context) {
        for (tab, path) in open {
            if self.seen.insert((tab, path.clone())) {
                self.remember(path, seconds(SystemTime::now()));
            }
        }
        if !is_empty {
            self.helper = None;
            self.pictures.clear();
            return;
        }
        for reply in self.helper.get_or_insert_with(|| Helper::start(ctx)).replies.try_iter() {
            match reply {
                Reply::Found(found) => self.found = found,
                Reply::Picture(path, picture) => drop(self.pictures.insert(path, picture)),
            }
        }
    }

    pub fn redraw(&mut self, painter: &Arc<Painter>, document: Option<&Document>, path: &Path) {
        self.pictures.remove(path);
        let Some(document) = document.cloned() else { return };
        let Some(plate) = document.plates.iter().find(|plate| !plate.placements.is_empty()).map(|plate| plate.id.clone()) else { return };
        let (painter, path) = (Arc::clone(painter), path.to_owned());
        DRAWING.lock().unwrap_or_else(PoisonError::into_inner).insert(path.clone());
        std::thread::spawn(move || {
            let draw = || painter.thumbnail(&document, &plate, &Thumbnail { size: SIDE, from_above: false, has_light: true });
            let drawn = std::panic::catch_unwind(std::panic::AssertUnwindSafe(draw)).ok().flatten();
            if let (Some(bytes), Some(folder), Some(name)) = (drawn, cache_folder(), cached_name(&path)) {
                keep(&folder.join(name), &bytes);
            }
            DRAWING.lock().unwrap_or_else(PoisonError::into_inner).remove(&path);
        });
    }

    fn shown(&self) -> [Vec<Entry>; 2] {
        let recent: Vec<Entry> = self.recent.iter().filter(|entry| slicer_guard::is_file(&entry.path)).cloned().collect();
        let is_new = |entry: &&Entry| recent.iter().all(|known| known.path != entry.path);
        let found = self.found.iter().filter(is_new).take(MOST_FOUND).cloned().collect();
        [recent, found]
    }

    pub fn small_picture(&mut self, ui: &Ui, place: Rect, path: &Path, theme: &Theme) {
        ui.painter().rect_filled(place, 4.0, theme.hover);
        let Some(texture) = self.picture(path) else { return };
        let size = texture.size_vec2();
        let shown = Rect::from_center_size(place.center(), size * (place.width() / size.x).min(place.height() / size.y));
        ui.painter().image(texture.id(), shown, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
    }

    fn picture(&mut self, path: &Path) -> Option<TextureHandle> {
        if let Some(known) = self.pictures.get(path) {
            return known.clone();
        }
        self.helper.as_ref()?.jobs.send(path.to_owned()).ok()?;
        self.pictures.insert(path.to_owned(), None);
        None
    }
}

fn age(at: u64) -> String {
    let minutes = (seconds(SystemTime::now()).saturating_sub(at) / 60) as usize;
    match minutes {
        0 => text("recover.now").to_owned(),
        1..60 => count("recover.minutes", minutes),
        60..1440 => count("recover.hours", minutes / 60),
        1440..86_400 => count("recover.days", minutes / 1440),
        _ => count("start.months", minutes / 43_200),
    }
}

fn pin_mark(ui: &Ui, center: Pos2, color: Color32, is_filled: bool) {
    let at = |x: f32, y: f32| center + vec2(x, y);
    let head = vec![at(-3.5, -6.0), at(3.5, -6.0), at(2.5, -0.5), at(5.0, 2.0), at(-5.0, 2.0), at(-2.5, -0.5)];
    let stroke = Stroke::new(1.4, color);
    if is_filled {
        ui.painter().add(Shape::convex_polygon(vec![at(-3.5, -6.0), at(3.5, -6.0), at(2.5, 0.5), at(-2.5, 0.5)], color, Stroke::NONE));
        ui.painter().rect_filled(Rect::from_min_max(at(-5.0, 0.0), at(5.0, 2.0)), 0.0, color);
    } else {
        ui.painter().add(Shape::closed_line(head, stroke));
    }
    ui.painter().line_segment([at(0.0, 2.0), at(0.0, 7.0)], stroke);
}

fn drawing(ui: &Ui, center: Pos2, is_folder: bool, ink: Color32) {
    let at = |x: f32, y: f32| center + vec2(x, y);
    let stroke = Stroke::new(1.6, ink);
    if is_folder {
        ui.painter().add(Shape::closed_line(vec![at(-8.0, -5.5), at(-2.5, -5.5), at(-0.5, -3.0), at(8.0, -3.0), at(8.0, 6.5), at(-8.0, 6.5)], stroke));
    } else {
        ui.painter().rect_stroke(Rect::from_center_size(center, vec2(17.0, 13.5)), 2.0, stroke, StrokeKind::Middle);
        ui.painter().circle_filled(at(-3.6, -2.2), 1.7, ink);
        ui.painter().add(Shape::line(vec![at(-7.0, 5.0), at(-2.0, 0.8), at(0.8, 3.2), at(3.6, 0.6), at(7.6, 4.4)], stroke));
    }
}

impl App {
    pub fn follow_start(&mut self, ctx: &egui::Context) {
        let files = self.desk.workspace().tabs();
        let open = files.iter().filter_map(|file| Some((file.id.clone(), file.path.clone()?)));
        self.start.follow(open, (files.is_empty() || self.front == crate::web::Front::New) && self.opening == 0, ctx);
    }

    pub fn start_screen(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme;
        let [recent, found] = self.start.shown();
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        child.set_clip_rect(rect);
        ui.ctx().request_repaint_after(Duration::from_secs(60));
        egui::ScrollArea::vertical().auto_shrink(false).show(&mut child, |ui| {
            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
            let inner = rect.width() - MARGIN * 2.0;
            let columns = (((inner + GAP) / (LEAST_WIDTH + GAP)) as usize).max(1);
            let width = (inner + GAP) / columns as f32 - GAP;
            let size = vec2(width, (width * 0.72).round() + WORDS);
            let place = |ui: &mut Ui, count: usize| {
                let rows = count.div_ceil(columns) as f32;
                ui.allocate_space(vec2(rect.width(), rows * (size.y + GAP))).1.min + vec2(MARGIN, 0.0)
            };
            let card = |from: Pos2, at: usize| Rect::from_min_size(from + vec2((at % columns) as f32 * (width + GAP), (at / columns) as f32 * (size.y + GAP)), size);
            ui.add_space(MARGIN - 4.0);
            let unsaved = self.desk.workspace().recoverable().len();
            if unsaved > 0 {
                let row = ui.allocate_space(vec2(rect.width(), 62.0)).1;
                let bar = Rect::from_min_size(row.min + vec2(MARGIN, 0.0), vec2(inner, 46.0));
                ui.painter().rect(bar, 7.0, theme.raised, Stroke::new(1.5, theme.accent), StrokeKind::Inside);
                theme.text(ui.painter(), bar.left_center() + vec2(18.0, 0.0), Align2::LEFT_CENTER, &count("start.unsaved", unsaved), semibold(15.0), theme.text, inner - 180.0);
                let button = Rect::from_min_max(pos2(bar.max.x - 128.0, bar.min.y + 7.0), pos2(bar.max.x - 10.0, bar.max.y - 7.0));
                if self.button(ui, button, "unsaved work", text("notice.see"), true) {
                    self.show_popup(crate::workbench::Popup::Recover { is_all: true });
                }
            }
            self.first_row(ui, rect.width());
            if !recent.is_empty() {
                let title = ui.allocate_space(vec2(rect.width(), 36.0)).1;
                theme.text(ui.painter(), title.min + vec2(MARGIN, 0.0), Align2::LEFT_TOP, text("web.recent"), semibold(16.0), theme.text, inner);
                let from = place(ui, recent.len());
                for (at, entry) in recent.iter().enumerate() {
                    self.file_card(ui, card(from, at), entry, "recent", at);
                }
            }
            if !found.is_empty() {
                ui.add_space(12.0);
                let title = ui.allocate_space(vec2(rect.width(), 34.0)).1;
                theme.text(ui.painter(), title.min + vec2(MARGIN, 0.0), Align2::LEFT_TOP, text("start.found"), semibold(16.0), theme.text, inner);
                let from = place(ui, found.len());
                for (at, entry) in found.iter().enumerate() {
                    self.file_card(ui, card(from, at), entry, "found", at);
                }
            }
            ui.add_space(MARGIN - GAP);
        });
    }

    fn first_row(&mut self, ui: &mut Ui, width: f32) {
        const TALL: f32 = 46.0;
        const LETTER: f32 = 28.0;
        let theme = self.theme;
        let wide = |ui: &Ui, words: &str, font: egui::FontId| ui.painter().layout_no_wrap(words.to_owned(), font, theme.text).size().x;
        let is_target = self.is_dragging_file();
        let words = [if is_target { text("start.drop") } else { text("app.open_file") }, text("start.photo")];
        let buttons = words.map(|words| wide(ui, words, semibold(14.5)) + 68.0);
        let pills = crate::web::STORES.map(|(name, _, _)| wide(ui, name, medium(14.0)) + LETTER + 35.0);
        let title = wide(ui, text("web.stores"), regular(13.5)) + 16.0;
        let needed = buttons.iter().sum::<f32>() + pills.iter().sum::<f32>() + title + 12.0 * 6.0;
        let is_one_line = needed + MARGIN * 2.0 <= width;
        let row = ui.allocate_space(vec2(width, TALL + if is_one_line { 0.0 } else { TALL + 14.0 } + 28.0)).1;
        let mut x = row.min.x + MARGIN;
        for (index, (words, long)) in words.into_iter().zip(buttons).enumerate() {
            let place = Rect::from_min_size(pos2(x, row.min.y), vec2(long, TALL));
            x += long + 12.0;
            let is_first = index == 0;
            let is_clicked = self.button(ui, place, if is_first { "open file" } else { "make from photo" }, "", is_first);
            let ink = if is_first { theme.on_accent } else { theme.text };
            drawing(ui, pos2(place.min.x + 29.0, place.center().y), is_first, ink);
            theme.text(ui.painter(), pos2(place.min.x + 48.0, place.center().y), Align2::LEFT_CENTER, words, semibold(14.5), ink, long);
            if is_clicked && is_first {
                self.choose_file(ui.ctx().clone());
            } else if !is_first {
                self.photo(ui, place, is_clicked);
            }
        }
        let (mut x, y) = if is_one_line { (row.max.x - MARGIN - pills.iter().sum::<f32>() - 12.0 * 3.0, row.min.y) } else { (row.min.x + MARGIN + title, row.min.y + TALL + 14.0) };
        theme.text(ui.painter(), pos2(x - title, y + TALL / 2.0), Align2::LEFT_CENTER, text("web.stores"), regular(13.5), theme.muted, title);
        for (index, ((name, address, color), long)) in crate::web::STORES.into_iter().zip(pills).enumerate() {
            let place = Rect::from_min_size(pos2(x, y), vec2(long, TALL));
            x += long + 12.0;
            let response = self.click(ui, place, format!("store {}", index + 1));
            let edge = if response.hovered() { theme.accent } else { theme.line };
            ui.painter().rect(place, TALL / 2.0, if response.hovered() { theme.hover } else { theme.raised }, Stroke::new(1.0, edge), StrokeKind::Inside);
            let letter = Rect::from_center_size(pos2(place.min.x + 10.0 + LETTER / 2.0, place.center().y), vec2(LETTER, LETTER));
            ui.painter().rect_filled(letter, 7.0, Color32::from_rgb(color[0], color[1], color[2]));
            theme.text(ui.painter(), letter.center(), Align2::CENTER_CENTER, &name[..1], semibold(13.5), Color32::from_rgb(11, 20, 20), LETTER);
            theme.text(ui.painter(), pos2(letter.max.x + 9.0, place.center().y), Align2::LEFT_CENTER, name, medium(14.0), theme.text, long);
            if response.clicked() {
                self.open_store(address);
            }
        }
    }

    fn photo(&mut self, ui: &Ui, place: Rect, is_clicked: bool) {
        self.ask_for_advice();
        let tip = match &self.start.advice {
            Some(Ok(advice)) if advice.is_installed => {
                let key = if advice.is_fine { "start.photo_fine" } else { "start.photo_plain" };
                crate::text::fill(key, &[("minutes", &advice.time.as_secs().div_ceil(60).to_string())])
            }
            Some(Ok(_)) => text("start.photo_missing").to_owned(),
            Some(Err(_)) => text("start.photo_weak").to_owned(),
            None => text("start.photo_tip").to_owned(),
        };
        if ui.rect_contains_pointer(place) {
            self.theme.text(ui.painter(), pos2(place.min.x + 4.0, place.max.y + 5.0), Align2::LEFT_TOP, &tip, regular(12.0), self.theme.muted, 400.0);
        }
        if is_clicked {
            if let Some(Err(reason)) = &self.start.advice {
                self.ui.notice = Some(reason.clone());
                return;
            }
            self.choose_picture(ui.ctx().clone());
        }
    }

    fn ask_for_advice(&mut self) {
        if std::mem::replace(&mut self.start.has_asked, true) {
            return;
        }
        let generator = self.desk.workspace().generator();
        self.later(move || generator.advice(), |app, advice| {
            app.start.advice = match advice {
                Some(Err(slicer_mcp::Refusal::Failed { code, message })) if code == "computer_too_weak" => Some(Err(message)),
                Some(Ok(advice)) => Some(Ok(advice)),
                _ => None,
            };
        });
    }

    fn file_card(&mut self, ui: &mut Ui, card: Rect, entry: &Entry, group: &str, at: usize) {
        if !ui.is_rect_visible(card) {
            return;
        }
        let theme = self.theme;
        let response = self.click(ui, card, format!("{group} {}", at + 1));
        let is_over = ui.rect_contains_pointer(card);
        let fill = if response.is_pointer_button_down_on() { theme.pressed } else if is_over { theme.hover } else { theme.raised };
        let edge = if is_over { Stroke::new(1.5, theme.accent) } else { Stroke::new(1.0, theme.line) };
        ui.painter().rect(card, 8.0, fill, edge, StrokeKind::Inside);
        let picture = Rect::from_min_max(card.min + vec2(6.0, 6.0), pos2(card.max.x - 6.0, card.max.y - WORDS));
        let ground = Theme::color((if theme.dark { theme.bed_edge } else { theme.canvas }).map(|channel| (channel * 255.0) as u8));
        ui.painter().rect_filled(picture, 5.0, ground);
        match self.start.picture(&entry.path) {
            Some(texture) => {
                let size = texture.size_vec2();
                let room = picture.shrink(6.0).size();
                let shown = Rect::from_center_size(picture.center(), size * (room.x / size.x).min(room.y / size.y));
                ui.painter().image(texture.id(), shown, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
            }
            None => {
                let kind = entry.path.extension().unwrap_or_default().to_string_lossy().to_uppercase();
                theme.text(ui.painter(), picture.center(), Align2::CENTER_CENTER, &kind, semibold(15.0), theme.muted.gamma_multiply(0.6), picture.width());
            }
        }
        let name = entry.path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let mut job = egui::text::LayoutJob::simple(name, medium(14.0), theme.text, card.width() - 20.0);
        job.wrap.max_rows = 2;
        job.wrap.break_anywhere = false;
        let galley = ui.painter().layout_job(job);
        let top = picture.max.y + 6.0;
        ui.painter().galley(pos2(card.min.x + 10.0, top), galley.clone(), theme.text);
        theme.text(ui.painter(), pos2(card.min.x + 10.0, top + galley.size().y + 2.0), Align2::LEFT_TOP, &age(entry.at), regular(12.5), theme.muted, card.width() - 20.0);
        if is_over || entry.is_pinned {
            let center = picture.right_top() + vec2(-18.0, 18.0);
            let pin = self.click(ui, Rect::from_center_size(center, vec2(30.0, 30.0)), format!("pin {group} {}", at + 1));
            ui.painter().circle(center, 14.0, if pin.hovered() { theme.pressed } else { theme.raised }, Stroke::new(1.0, theme.line));
            pin_mark(ui, center, if entry.is_pinned { theme.accent } else { theme.muted }, entry.is_pinned);
            if pin.on_hover_text(text(if entry.is_pinned { "start.unpin" } else { "start.pin" })).clicked() {
                return self.start.pin(entry);
            }
        }
        if response.clicked() {
            self.open(entry.path.clone(), &ui.ctx().clone());
        }
        response.on_hover_text(entry.path.to_string_lossy());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, at: u64, is_pinned: bool) -> Entry {
        Entry { path: path.into(), at, is_pinned }
    }

    #[test]
    fn the_list_survives_writing_and_ignores_damage() {
        let entries = vec![entry("/a/b c\td.3mf", 5, true), entry("/e.stl", 9, false)];
        assert_eq!(read_list(&write_list(&entries)), entries);
        assert_eq!(read_list("x\trecent\t/a\n5\n7\trecent\trelative.3mf\n\n8\trecent\t/ok.3mf"), [entry("/ok.3mf", 8, false)]);
    }

    #[test]
    fn pinned_files_come_first_and_are_never_pushed_out() {
        let mut start = Start::load(None);
        start.remember("/old.3mf".into(), 1);
        start.pin(&start.recent[0].clone());
        (2..100).for_each(|at| start.remember(format!("/{at}.3mf").into(), at));
        start.remember("/old.3mf".into(), 200);
        assert_eq!((start.recent.len(), &start.recent[0]), (MOST_RECENT + 1, &entry("/old.3mf", 200, true)));
        assert_eq!(start.recent[1].path, PathBuf::from("/99.3mf"));
    }

    #[test]
    fn folders_follow_the_names_of_the_system() {
        let home = std::env::temp_dir().join(format!("3dy-start-{}", std::process::id()));
        for folder in ["Plate", "Downloads"] {
            std::fs::create_dir_all(home.join(folder)).expect("made");
        }
        let found = usual_folders(&home, "XDG_DESKTOP_DIR=\"$HOME/Plate\"\nXDG_DOCUMENTS_DIR=\"$HOME/\"\n");
        assert_eq!(found, [home.join("Downloads"), home.join("Plate")]);
        std::fs::remove_dir_all(home).expect("removed");
    }

    #[test]
    fn hostile_pictures_are_refused() {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 900, 300);
        encoder.set_color(png::ColorType::Rgba);
        encoder.write_header().and_then(|mut writer| writer.write_image_data(&[200; 900 * 300 * 4])).expect("written");
        assert_eq!(decode(&bytes).map(|image| image.size), Some([300, 100]));
        for end in (0..bytes.len()).step_by(7) {
            decode(&bytes[..end]);
        }
        let mut huge = bytes.clone();
        huge[16..24].copy_from_slice(&[0x7f, 0xff, 0xff, 0xff, 0x7f, 0xff, 0xff, 0xff]);
        assert!(decode(&huge).is_none() && decode(b"").is_none());
    }
}
