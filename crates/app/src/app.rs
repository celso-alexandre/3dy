use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use eframe::egui::{self, CursorIcon, Pos2, Rect, TextureId};
use glam::{DVec2, DVec3};
use slicer_editor::{Batch, Command, Editor, GestureId, Item as Touched, Origin, Revision, StepId};
use slicer_mcp::{Desk, Question, SaveFailure, WindowEvent};
use slicer_model::{Document, Machine, ObjectId, PlacementId, PlateId};
use slicer_profiles::{Catalog, CatalogError, Target};
use slicer_view::camera::{Bounds, Camera};
use slicer_view::picture::Painter;
use slicer_view::scene::{PlateView, Shapes};

use crate::dialogs::{self, Answer};
use crate::edits;
use crate::files::{open_message, safe_path, save_message};
use crate::gpu::{Item, Marks, PALETTE, Paths, Renderer, View};
use crate::navigation::{Action, Button, Held, Navigation};
use crate::notices::readable_name;
use crate::ahead::Ahead;
use crate::slicing::OwnSlicing;
use crate::preferences::{Preferences, SystemTheme, ThemeChoice};
use crate::text::{fill, text};
use crate::theme::{self, Theme};
use crate::workbench;

pub struct Tab {
    pub id: String,
    pub shapes: Shapes,
    pub plates: Vec<PlateView>,
    pub plate: usize,
    pub item: Option<usize>,
    pub camera: Camera,
    pub framed: bool,
    pub saving: bool,
    pub close_after_save: bool,
    pub geometry_key: u64,
    pub notices_hidden: bool,
    pub preparing: bool,
    pub purge_told: bool,
    pub only: Option<usize>,
    pub settings_at_open: std::collections::BTreeMap<PlateId, usize>,
    pub seen: Option<Revision>,
    last_step: Option<StepId>,
}

fn load_profiles(sender: &Sender<Message>, ctx: &egui::Context) {
    let (loaded, repaint) = (sender.clone(), ctx.clone());
    std::thread::spawn(move || {
        let _ = loaded.send(Message::Profiles(slicer_mcp::printer_catalog()));
        repaint.request_repaint();
        slicer_mcp::prepare_profiles();
    });
}

struct Reveal {
    tab: String,
    items: std::collections::HashMap<PlacementId, Bounds>,
    is_plate_changed: bool,
}

pub struct Hit {
    pub piece: usize,
    pub region: u32,
    pub point: DVec3,
}

fn box_faces(bounds: Bounds, eye: DVec3, color: [f32; 3]) -> Vec<[f32; 6]> {
    let mut points = Vec::new();
    for axis in 0..3 {
        let light = [0.86, 0.94, 1.08][axis];
        let shade = color.map(|channel| (channel * light).min(1.0));
        for (side, is_seen) in [(bounds.min[axis], eye[axis] < bounds.min[axis]), (bounds.max[axis], eye[axis] > bounds.max[axis])] {
            if !is_seen {
                continue;
            }
            let (first, second) = ((axis + 1) % 3, (axis + 2) % 3);
            for [along, across] in [[0, 0], [1, 0], [1, 1], [0, 0], [1, 1], [0, 1]] {
                let mut place = DVec3::ZERO;
                place[axis] = side;
                place[first] = [bounds.min, bounds.max][along][first];
                place[second] = [bounds.min, bounds.max][across][second];
                let [x, y, z] = place.as_vec3().to_array();
                points.push([x, y, z, shade[0], shade[1], shade[2]]);
            }
        }
    }
    points
}

impl Tab {
    fn new(id: String, shapes: Shapes, editor: &Editor, machines: &[Machine]) -> Self {
        let mut tab = Self {
            id,
            shapes,
            plates: Vec::new(),
            plate: 0,
            item: None,
            camera: Camera::new(Bounds { min: DVec3::ZERO, max: DVec3::splat(200.0) }, DVec2::new(1000.0, 700.0)),
            framed: false,
            saving: false,
            close_after_save: false,
            geometry_key: 0,
            notices_hidden: false,
            preparing: false,
            purge_told: false,
            only: None,
            settings_at_open: std::collections::BTreeMap::new(),
            seen: None,
            last_step: editor.undo_steps().next().map(|step| step.id),
        };
        tab.refresh(editor, machines);
        tab
    }

    pub fn refresh(&mut self, editor: &Editor, machines: &[Machine]) -> bool {
        let revision = editor.revision();
        if self.seen == Some(revision) {
            return false;
        }
        self.seen = Some(revision);
        self.geometry_key += 1;
        let document = editor.document();
        self.shapes.update(document);
        let shown = self.plates.get(self.plate).map(|view| view.id.clone());
        let chosen = self.item.and_then(|item| self.plates.get(self.plate)?.items.get(item).cloned());
        let unnamed = |slot: usize| fill("roll.color_number", &[("number", &(slot + 1).to_string())]);
        let view = |plate| PlateView::new(document, plate, &self.shapes, machines, unnamed);
        self.plates = document.plates.iter().map(view).collect();
        let kept = shown.and_then(|shown| self.plates.iter().position(|view| view.id == shown));
        self.plate = kept.unwrap_or(self.plate).min(self.plates.len().saturating_sub(1));
        self.item = chosen.and_then(|chosen| self.plates.get(self.plate)?.items.iter().position(|item| *item == chosen));
        self.camera.limits = self.plates.get(self.plate).map_or(self.camera.limits, PlateView::bounds);
        true
    }

    pub fn look_again(&mut self) {
        self.seen = None;
    }

    pub fn view(&self) -> &PlateView {
        &self.plates[self.plate]
    }

    pub fn label(&self, plate: usize) -> String {
        let label = self.plates[plate].label.trim();
        if label.is_empty() { fill("plate.numbered", &[("number", &(plate + 1).to_string())]) } else { label.to_owned() }
    }

    fn own_label(&self, plate: usize) -> Option<String> {
        let label = self.plates[plate].label.trim();
        let word = text("plate.numbered").split_whitespace().next().unwrap_or_default().to_lowercase();
        let numbered = label.to_lowercase().strip_prefix(&word).is_some_and(|rest| rest.trim().chars().all(|letter| letter.is_ascii_digit()));
        (!numbered).then(|| readable_name(label)).flatten()
    }

    pub fn piece_name(&self, document: &Document, object: &ObjectId) -> Option<String> {
        let mut homes = self.plates.iter().enumerate().filter(|(_, view)| view.pieces.iter().any(|piece| piece.object == *object));
        let home = homes.next().filter(|_| homes.next().is_none());
        let alone = home.filter(|(_, view)| view.pieces.iter().all(|piece| piece.object == *object));
        let label = alone.and_then(|(plate, _)| self.own_label(plate));
        label.or_else(|| readable_name(&document.objects.get(object)?.name))
    }

    pub fn objects(&self) -> Vec<(usize, usize, ObjectId)> {
        let mut found: Vec<(usize, usize, ObjectId)> = Vec::new();
        for (plate, view) in self.plates.iter().enumerate() {
            for piece in &view.pieces {
                if !found.iter().any(|(_, _, object)| *object == piece.object) {
                    found.push((plate, piece.item, piece.object.clone()));
                }
            }
        }
        found
    }

    pub fn item(&self) -> Option<usize> {
        let view = self.view();
        let height = |item: usize| view.item_bounds(item).map(|bounds| bounds.max.z - bounds.min.z);
        let known = self.item.filter(|item| height(*item).is_some());
        known.or_else(|| {
            let heights = (0..view.items.len()).rev().filter_map(|item| Some((item, height(item)?)));
            heights.max_by(|first, second| first.1.total_cmp(&second.1)).map(|(item, _)| item)
        })
    }

    pub fn select_plate(&mut self, plate: usize) {
        self.plate = plate.min(self.plates.len().saturating_sub(1));
        self.item = None;
        self.framed = false;
    }

    pub fn show_everything(&mut self, yaw: f64, pitch: f64) {
        let points: Vec<DVec3> = self.view().pieces.iter().flat_map(|piece| piece.bounds().corners()).collect();
        self.camera.limits = self.view().bounds();
        self.camera.look(yaw, pitch, self.camera.limits);
        self.camera.frame_points(&points, 0.3);
    }

    pub fn show_also(&mut self, other: Bounds) {
        if !self.is_in_view(other) {
            let points: Vec<DVec3> = self.view().pieces.iter().map(|piece| piece.bounds()).chain([other]).flat_map(|bounds| bounds.corners()).collect();
            self.camera.frame_points(&points, 0.3);
        }
    }

    pub fn is_in_view(&self, bounds: Bounds) -> bool {
        let inside = |point: DVec2| point.min_element() >= 0.0 && point.x <= self.camera.viewport.x && point.y <= self.camera.viewport.y;
        bounds.corners().into_iter().all(|corner| self.camera.project(corner).is_some_and(inside))
    }

    pub fn show_if_hidden(&mut self) {
        if !self.view().pieces.iter().all(|piece| self.is_in_view(piece.bounds())) {
            self.show_everything(self.camera.yaw.to_degrees(), self.camera.pitch.to_degrees());
        }
    }

    pub fn pick(&self, pixel: DVec2) -> Option<Hit> {
        let ray = self.camera.ray(pixel);
        let mut best: Option<(f64, usize, u32)> = None;
        for (index, piece) in self.view().pieces.iter().enumerate().filter(|(_, piece)| self.only.is_none_or(|item| piece.item == item)) {
            if let Some(found) = piece.shape.geometry.raycast(&piece.transform, self.camera.eye, ray, piece.bounds())
                && best.is_none_or(|(nearest, _, _)| found.depth < nearest)
            {
                best = Some((found.depth, index, found.region));
            }
        }
        best.map(|(depth, piece, region)| Hit { piece, region, point: self.camera.eye + ray * depth })
    }
}

fn near_first<'a>(visible: &[usize], budget: usize, of: impl Fn(usize) -> (f64, &'a Arc<slicer_view::geometry::Geometry>)) -> std::collections::HashMap<usize, usize> {
    let mut order: Vec<(f64, usize)> = visible.iter().map(|index| (of(*index).0, *index)).collect();
    order.sort_by(|first, second| first.0.total_cmp(&second.0));
    let least = budget / 2 / visible.len().max(1);
    let mut left = budget;
    let mut waiting = visible.len();
    let choose = |(_, index): (f64, usize)| {
        waiting -= 1;
        let geometry = of(index).1;
        let level = geometry.level_for(least.max(left.saturating_sub(least * waiting)));
        left = left.saturating_sub(geometry.levels[level].regions.len());
        (index, level)
    };
    order.into_iter().map(choose).collect()
}

fn control_at(controls: &[(String, Rect, egui::CursorIcon)], at: egui::Pos2) -> Option<String> {
    controls.iter().rev().find(|(_, rect, _)| rect.contains(at)).map(|(name, _, _)| name.clone())
}

fn hold_clicks(later: &mut Vec<egui::Event>, held_on: &mut Vec<Option<String>>, input: &mut egui::RawInput, control: impl Fn(egui::Pos2) -> Option<String>) {
    let is_button = |event: &egui::Event| matches!(event, egui::Event::PointerButton { .. });
    let start = if later.is_empty() { input.events.iter().position(is_button) } else { Some(0) };
    let Some(start) = start else { return };
    let new = input.events.split_off(start);
    held_on.extend(new.iter().filter_map(|event| match event {
        egui::Event::PointerButton { pos, pressed: true, .. } => Some(control(*pos)),
        _ => None,
    }));
    input.events.extend(new.iter().rev().find(|event| matches!(event, egui::Event::PointerMoved(_))).cloned());
    later.extend(new);
}

fn drop_moved_clicks(later: &mut Vec<egui::Event>, held_on: Vec<Option<String>>, control: impl Fn(egui::Pos2) -> Option<String>) {
    let (mut held, mut is_dropped) = (held_on.into_iter(), false);
    later.retain(|event| match event {
        egui::Event::PointerButton { pos, pressed: true, .. } => {
            let before = held.next().flatten();
            is_dropped = before.is_none() || before != control(*pos);
            !is_dropped
        }
        egui::Event::PointerButton { pressed: false, .. } => !is_dropped,
        _ => true,
    });
}

const PASTED_SIDE: usize = 2048;
const MOST_PASTED: usize = 10;
const LONGEST_CLICK: f64 = 30.0;

fn one_button_at_a_time(later: &mut Vec<egui::Event>, input: &mut egui::RawInput) -> bool {
    let mut events = std::mem::take(later);
    events.append(&mut input.events);
    let button = events.iter().position(|event| matches!(event, egui::Event::PointerButton { .. }));
    if let Some(at) = button {
        *later = events.split_off(at + 1);
    }
    input.events = events;
    !later.is_empty()
}

fn pointer_trail(ui: &egui::Ui, rect: Rect) -> Vec<DVec2> {
    let mut trail = Vec::new();
    ui.input(|input| {
        for event in &input.raw.events {
            let at = match event {
                egui::Event::PointerMoved(at) => at,
                egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, .. } => {
                    if *pressed {
                        trail.clear();
                    }
                    pos
                }
                _ => continue,
            };
            trail.push(DVec2::new(f64::from(at.x - rect.min.x), f64::from(at.y - rect.min.y)));
        }
    });
    trail
}

pub(crate) enum Drag {
    Camera(Action, DVec3),
    Piece { placement: PlacementId, grabbed: DVec3 },
    Paint,
}

pub struct Hover {
    pub piece: usize,
    pub regions: Vec<u32>,
}

#[derive(Clone, PartialEq)]
enum MarkKey {
    Region { piece: usize, first: u32, count: usize },
    Roll(usize),
    Item(usize),
}

pub enum Message {
    Ready(String, Box<Shapes>),
    Prepared(String, Box<Shapes>),
    Profiles(Result<&'static Catalog, &'static CatalogError>),
    Choose(PathBuf),
    SaveAs(String, PathBuf, bool),
    NoDialog(Option<PathBuf>),
    Painting(u64, Box<crate::painting::Done>),
    Then(Box<dyn FnOnce(&mut App) + Send>),
}

pub enum Profiles {
    Loading,
    Ready(&'static Catalog),
    Missing,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Closing {
    #[default]
    Open,
    Asking,
    PutAway,
    ForGood,
}

fn come_forward(ctx: &egui::Context, attention: egui::UserAttentionType) {
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        if !slicer_guard::raise_window(text("app.title")) {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(attention));
            ctx.request_repaint();
        }
    });
}

pub struct App {
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub machines: Vec<Machine>,
    pub theme: Theme,
    pub desk: Desk,
    pub profiles: Profiles,
    pub ui: workbench::State,
    pub hover: Option<Hover>,
    pub hover_roll: Option<usize>,
    pub preview: Option<(usize, usize, Vec<u32>)>,
    pub gesture: u64,
    pub quitting: bool,
    pub leaving: bool,
    closing: Closing,
    undos_waiting: Vec<bool>,
    pub in_view: bool,
    pub opening: usize,
    pub ctx: egui::Context,
    pub is_focused: bool,
    recovery_offered: bool,
    is_unprotected: bool,
    prices_told: bool,
    pub preferences: Preferences,
    pub system_theme: SystemTheme,
    pub ahead: Ahead,
    pub filling: bool,
    pub live: crate::live::Live,
    pub asked_to_fill: Option<slicer_model::UnitId>,
    pub denser: Option<crate::denser::Denser>,
    pub web: Option<crate::web::Web>,
    pub front: crate::web::Front,
    pub render: Option<eframe::egui_wgpu::RenderState>,
    pub counting: bool,
    pub fits: Option<(String, Option<u32>)>,
    pub work: crate::check::Work,
    pub painting: Option<crate::painting::Painting>,
    pub start: crate::start::Start,
    pub shaping: Option<crate::shaping::Shaping>,
    pub adding: crate::adding::Adding,
    pub makings: crate::making::Makings,
    pub dropping: crate::dropping::Dropping,
    pub apart: crate::apart::Apart,
    pub painter: Arc<Painter>,
    pub programs: [bool; 2],
    pub printer_to_use: Option<((String, PlateId), slicer_model::MachineId)>,
    launches: crate::Launches,
    pub arriving: crate::arriving::Arriving,
    pub showing: crate::showing::Showing,
    pub presence: crate::presence::Presence,
    pub unit_prices: crate::unit_price::UnitPrices,
    pub handed: Vec<crate::check::HandedOver>,
    pub direct: crate::direct::Direct,
    pub known: crate::known::KnownResults,
    pub left_stains: std::collections::HashMap<(String, slicer_model::ObjectId), Vec<(usize, std::collections::HashSet<u32>)>>,
    pub replacing: crate::replacing::Replacing,
    pub refreshing: crate::refreshing::Refreshing,
    reveal: Option<Reveal>,
    building: BTreeSet<String>,
    waiting_to_show: Option<String>,
    first_shown: Option<String>,
    plate_to_show: Option<(String, PlateId)>,
    last_shown: Instant,
    turns_unseen: u32,
    pub renderer: Renderer,
    pub navigation: Navigation,
    pub(crate) drag: Option<Drag>,
    travel: f32,
    pressed_on: Option<Hit>,
    zoom_left: f64,
    zoom_anchor: Option<(DVec2, DVec3)>,
    moved_at: Instant,
    drawn: Vec<Option<(View, TextureId)>>,
    drawn_for: String,
    outlined: Option<View>,
    marked: Option<(MarkKey, u64, bool, TextureId)>,
    was_claude: bool,
    messages: Receiver<Message>,
    later_events: Vec<egui::Event>,
    held_on: Vec<Option<String>>,
    held: Vec<Message>,
    pub sender: Sender<Message>,
    remote: Option<Receiver<String>>,
}

impl App {
    pub fn new(creation: &eframe::CreationContext, mut desk: Desk, machines: Vec<Machine>, painter: Arc<Painter>, slicing: Arc<OwnSlicing>, launches: crate::Launches, listen: bool) -> Option<Self> {
        let first_shown = desk.workspace().active().map(|file| file.id.clone());
        let renderer = Renderer::new(creation.wgpu_render_state.clone()?);
        eprintln!("renderer {}", renderer.describe());
        let preferences = Preferences::standard();
        desk.workspace_mut().set_organizes(preferences.organizes());
        let theme = if preferences.theme() == ThemeChoice::Dark { theme::DARK } else { theme::LIGHT };
        theme::install_fonts(&creation.egui_ctx, false);
        theme.apply(&creation.egui_ctx);
        creation.egui_ctx.options_mut(|options| options.input_options.max_click_duration = LONGEST_CLICK);
        let (sender, messages) = channel();
        load_profiles(&sender, &creation.egui_ctx);
        let mut dropping = crate::dropping::Dropping::default();
        dropping.listen(crate::display::window_connection(creation), &creation.egui_ctx);
        dropping.point_with(crate::display::Pointer::of(creation));
        let was_dark = preferences.was_system_dark();
        Some(Self {
            tabs: Vec::new(),
            active: 0,
            machines,
            theme,
            desk,
            profiles: Profiles::Loading,
            ui: workbench::State::default(),
            hover: None,
            hover_roll: None,
            preview: None,
            gesture: 0,
            quitting: false,
            leaving: false,
            closing: Closing::default(),
            undos_waiting: Vec::new(),
            in_view: false,
            opening: 0,
            ctx: creation.egui_ctx.clone(),
            is_focused: true,
            work: crate::check::Work::default(),
            painting: None,
            start: crate::start::Start::standard(),
            shaping: None,
            adding: crate::adding::Adding::default(),
            makings: crate::making::Makings::default(),
            dropping,
            apart: crate::apart::Apart::default(),
            recovery_offered: first_shown.is_some(),
            is_unprotected: false,
            prices_told: false,
            preferences,
            system_theme: SystemTheme::follow(creation.egui_ctx.clone(), was_dark),
            ahead: Ahead::new(slicing, creation.egui_ctx.clone()),
            filling: false,
            live: crate::live::Live::default(),
            asked_to_fill: None,
            denser: None,
            web: None,
            front: crate::web::Front::default(),
            render: creation.wgpu_render_state.clone(),
            counting: false,
            fits: None,
            painter,
            programs: slicer_profiles::installed_programs(),
            printer_to_use: None,
            launches,
            reveal: None,
            showing: crate::showing::Showing::default(),
            presence: crate::presence::Presence::default(),
            unit_prices: crate::unit_price::UnitPrices::default(),
            handed: Vec::new(),
            direct: crate::direct::Direct::default(),
            known: crate::known::KnownResults::default(),
            left_stains: std::collections::HashMap::new(),
            replacing: crate::replacing::Replacing::default(),
            refreshing: crate::refreshing::Refreshing::default(),
            arriving: crate::arriving::Arriving::new(creation.egui_ctx.clone()),
            building: BTreeSet::new(),
            waiting_to_show: None,
            first_shown,
            plate_to_show: None,
            last_shown: Instant::now(),
            turns_unseen: 0,
            renderer,
            navigation: Navigation::new(Action::Pan),
            drag: None,
            travel: 0.0,
            pressed_on: None,
            zoom_left: 0.0,
            zoom_anchor: None,
            moved_at: Instant::now(),
            drawn: Vec::new(),
            drawn_for: String::new(),
            outlined: None,
            marked: None,
            was_claude: false,
            messages,
            later_events: Vec::new(),
            held_on: Vec::new(),
            held: Vec::new(),
            sender,
            remote: listen.then(|| crate::remote::listen(creation.egui_ctx.clone())),
        })
    }

    pub fn file_at(&self, index: usize) -> &slicer_mcp::Tab {
        let id = &self.tabs[index].id;
        self.desk.workspace().tabs().iter().find(|file| file.id == *id).expect("a shown tab is open in the workspace")
    }

    pub fn file(&self) -> &slicer_mcp::Tab {
        self.file_at(self.active)
    }

    pub fn file_mut(&mut self) -> Option<&mut slicer_mcp::Tab> {
        let id = &self.tabs.get(self.active)?.id;
        self.desk.workspace_mut().tab_mut(id)
    }

    pub fn editor(&self) -> &Editor {
        &self.file().editor
    }

    pub fn document(&self) -> &Document {
        self.editor().document()
    }

    pub fn target(&self) -> Option<&'static Target> {
        let Profiles::Ready(catalog) = self.profiles else { return None };
        catalog.target(&self.machines[self.tabs[self.active].view().machine?].id)
    }

    pub fn forget_pictures(&mut self) {
        self.drawn.clear();
        (self.outlined, self.marked) = (None, None);
    }

    fn refresh(&mut self) -> bool {
        if self.painting.is_some() {
            return false;
        }
        let Some(tab) = self.tabs.get_mut(self.active) else { return false };
        let file = self.desk.workspace().tabs().iter().find(|file| file.id == tab.id);
        file.is_some_and(|file| tab.refresh(&file.editor, &self.machines))
    }

    pub fn refresh_or_prepare(&mut self) -> bool {
        const MOST_AT_ONCE: usize = 60_000;
        if self.painting.is_some() {
            return false;
        }
        let Some(tab) = self.tabs.get_mut(self.active) else { return false };
        let Some(file) = self.desk.workspace().tabs().iter().find(|file| file.id == tab.id) else { return false };
        if tab.preparing {
            return false;
        }
        if tab.seen == Some(file.editor.revision()) || tab.shapes.new_triangles(file.editor.document()) <= MOST_AT_ONCE {
            return tab.refresh(&file.editor, &self.machines);
        }
        tab.preparing = true;
        let (id, document) = (tab.id.clone(), file.editor.document().clone());
        self.build(id, document, Message::Prepared);
        false
    }

    pub fn build(&self, id: String, document: Document, message: fn(String, Box<Shapes>) -> Message) {
        let (sender, ctx, painter) = (self.sender.clone(), self.ctx.clone(), Arc::clone(&self.painter));
        std::thread::spawn(move || {
            let shapes = painter.shapes(&document);
            let _ = sender.send(message(id, Box::new(shapes)));
            ctx.request_repaint();
        });
    }

    pub fn has_heavy_full_plate(&self) -> bool {
        const HEAVY: usize = 150_000;
        let document = self.document();
        let full = document.units.values().filter(|unit| unit.full.is_some()).flat_map(|unit| &unit.members);
        let parts = full.filter_map(|member| document.objects.get(&member.object)).flat_map(|object| &object.parts);
        parts.map(|part| part.mesh.triangles.len()).sum::<usize>() > HEAVY
    }

    pub fn is_preparing(&self) -> bool {
        self.tabs.get(self.active).is_some_and(|tab| tab.preparing) && self.painting.as_ref().is_none_or(crate::painting::Painting::is_leaving)
    }

    fn folder(&self) -> PathBuf {
        let beside = self.tabs.get(self.active).and_then(|_| self.file().path.as_deref()?.parent()).map(PathBuf::from);
        beside.or_else(|| std::env::var_os("HOME").map(PathBuf::from)).unwrap_or_else(|| ".".into())
    }

    pub fn choose_file(&self, ctx: egui::Context) {
        self.choose_with(ctx, dialogs::choose_open);
    }

    pub fn choose_picture(&self, ctx: egui::Context) {
        self.choose_with(ctx, dialogs::choose_picture);
    }

    fn choose_with(&self, ctx: egui::Context, choose: fn(&std::path::Path) -> Answer) {
        let (sender, folder) = (self.sender.clone(), self.folder());
        std::thread::spawn(move || {
            let message = match choose(&folder) {
                Answer::File(path) => Message::Choose(path),
                Answer::Unavailable => Message::NoDialog(None),
                Answer::Cancelled => return,
            };
            let _ = sender.send(message);
            ctx.request_repaint();
        });
    }

    pub fn open(&mut self, path: PathBuf, ctx: &egui::Context) {
        self.desk.open(path);
        ctx.request_repaint();
    }

    pub fn reload_profiles(&mut self) {
        self.profiles = Profiles::Loading;
        load_profiles(&self.sender, &self.ctx);
    }

    pub fn look_for_profiles(&mut self) {
        if matches!(self.profiles, Profiles::Missing) {
            self.profiles = Profiles::Loading;
            load_profiles(&self.sender, &self.ctx);
        }
    }

    pub fn show_tab(&mut self, tab: usize) {
        self.front = crate::web::Front::File;
        self.ui.start_with_one_plate(tab == self.active);
        self.end_drag();
        self.leave_painting();
        self.undos_waiting.clear();
        self.active = tab;
        (self.work.is_checking, self.ui.drawer, self.ui.wants_slice) = (false, None, false);
        (self.direct.panel, self.direct.shelf) = (None, None);
        if let Some(tab) = self.tabs.get(tab) {
            self.desk.workspace_mut().show(&tab.id);
        }
        self.waiting_to_show = None;
        self.refresh_or_prepare();
        self.note_steps();
        self.ui.close();
        self.ui.notice = None;
        self.ui.report = None;
        self.ui.claude = None;
        self.hover = None;
        self.preview = None;
    }

    fn give_memory_back(&mut self) {
        self.forget_pictures();
        self.drawn = Vec::new();
        self.renderer.forget();
        self.painter.forget();
        self.work.forget();
        self.live.forget();
        self.replacing = crate::replacing::Replacing::default();
        (self.fits, self.hover, self.preview, self.reveal) = (None, None, None, None);
        self.ui.forget_files();
    }

    pub fn close_tab(&mut self, tab: usize) {
        self.end_drag();
        self.leave_painting();
        let closed = self.tabs.remove(tab);
        self.desk.workspace_mut().close(&closed.id);
        drop(closed);
        if self.tabs.is_empty() && self.opening == 0 {
            self.give_memory_back();
        }
        let active = if self.active > tab || self.active >= self.tabs.len() { self.active.saturating_sub(1) } else { self.active };
        self.show_tab(active);
    }

    pub fn choose_new_name(&self, ctx: egui::Context) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let suggested = self.file().path.as_deref().map(slicer_mcp::free_name);
        let suggested = suggested.unwrap_or_else(|| self.folder().join(text("file.new_name")));
        let (sender, id) = (self.sender.clone(), tab.id.clone());
        std::thread::spawn(move || {
            let message = match dialogs::choose_save(&suggested) {
                Answer::File(path) => {
                    let full = crate::files::with_extension(&path.to_string_lossy());
                    let was_confirmed = full == path;
                    Message::SaveAs(id, full, was_confirmed)
                }
                Answer::Unavailable => Message::NoDialog(Some(suggested)),
                Answer::Cancelled => return,
            };
            let _ = sender.send(message);
            ctx.request_repaint();
        });
    }

    pub fn save_tab(&mut self, index: usize, path: Option<PathBuf>, may_replace: bool) {
        self.finish_painting();
        let Some(tab) = self.tabs.get_mut(index).filter(|tab| !tab.saving) else { return };
        tab.saving = true;
        self.desk.save(&tab.id, path, may_replace);
    }

    pub fn is_saving(&self, index: usize) -> bool {
        self.tabs[index].saving || self.file_at(index).is_saving()
    }

    fn receive(&mut self, ctx: &egui::Context) {
        let held = std::mem::take(&mut self.held);
        let arrived: Vec<Message> = held.into_iter().chain(self.messages.try_iter()).collect();
        for message in arrived {
            match message {
                Message::Choose(path) => self.open(path, ctx),
                Message::NoDialog(suggested) => self.ask_for_path(suggested),
                Message::SaveAs(id, path, was_confirmed) => {
                    if let Some(tab) = self.tabs.iter().position(|tab| tab.id == id) {
                        self.show_tab(tab);
                        self.save_tab(tab, Some(path), was_confirmed);
                    }
                }
                Message::Profiles(Ok(catalog)) => {
                    self.profiles = Profiles::Ready(catalog);
                    self.use_added_printer();
                }
                Message::Profiles(Err(error)) => {
                    eprintln!("no printer profiles: {error}");
                    self.profiles = Profiles::Missing;
                }
                Message::Painting(session, done) => self.painted(session, *done),
                Message::Then(work) => work(self),
                Message::Ready(id, shapes) => self.show_new(id, *shapes),
                Message::Prepared(id, shapes) => {
                    if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) {
                        (tab.shapes, tab.preparing) = (*shapes, false);
                    }
                    if self.tabs.get(self.active).is_some_and(|tab| tab.id == id) {
                        std::mem::take(&mut self.undos_waiting).into_iter().for_each(|back| self.undo(back));
                    }
                }
            }
        }
        if let Some(next) = self.desk.turn(Instant::now()) {
            ctx.request_repaint_after(next.saturating_duration_since(Instant::now()));
        }
        for event in self.desk.workspace_mut().take_events() {
            if self.closing == Closing::PutAway && matches!(event, WindowEvent::Opened { .. } | WindowEvent::Shown { .. }) {
                come_forward(ctx, egui::UserAttentionType::Informational);
            }
            self.follow_event(event, ctx);
        }
        for launch in std::mem::take(&mut self.desk.workspace_mut().launches) {
            eprintln!("launched again with {} files", launch.files.len());
            launch.links.iter().for_each(|link| self.accept_link(link));
            if let Ok(mut launches) = self.launches.lock() {
                launches.push((Instant::now(), launch));
            }
            come_forward(ctx, egui::UserAttentionType::Informational);
        }
        self.follow_arriving();
        self.build_new_tabs();
        let is_settled = self.opening == 0 && self.desk.workspace().opening().is_empty();
        if !self.recovery_offered && is_settled && self.waiting_to_show.is_none() {
            self.recovery_offered = true;
            if self.desk.workspace().recoverable().iter().any(slicer_mcp::Recoverable::is_new) {
                self.show_popup(workbench::Popup::Recover { is_all: false });
            }
        }
        self.follow_painting();
        self.follow_reveal();
        self.follow_layers();
        self.follow_live(ctx);
        self.follow_denser(ctx);
        self.follow_organizer(ctx);
        self.tell_unprotected();
        self.follow_ahead();
        self.tell_purge();
        self.follow_turns(ctx);
        self.follow_makings(ctx);
        self.follow_claude(ctx);
        self.follow_showing(ctx);
        self.follow_presence(ctx);
        self.follow_direct(ctx);
        self.look_for_known_slices();
    }

    fn tell_unprotected(&mut self) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        if !std::mem::replace(&mut self.prices_told, true) && self.desk.workspace().damaged_prices().is_some() {
            self.alert(text("error.prices_damaged").to_owned(), None);
            return;
        }
        let problem = self.desk.workspace().unprotected(&tab.id);
        if std::mem::replace(&mut self.is_unprotected, problem.is_some()) || problem.is_none() {
            return;
        }
        let key = if matches!(problem, Some(slicer_mcp::Unprotected::DiskFull)) { text("recover.disk_full") } else { text("recover.not_written") };
        self.alert(key.to_owned(), Some(crate::telling::Remedy::SaveElsewhere));
    }

    fn tell_purge(&mut self) {
        if self.tabs.get(self.active).is_none_or(|tab| tab.purge_told) {
            return;
        }
        self.tabs[self.active].purge_told = true;
        if !self.file().purge_raised.is_empty() {
            self.ui.claude = Some((text("app.purge_raised").to_owned(), self.editor().revision(), Instant::now()));
        }
        let towers = &self.file().towers;
        if !towers.without_place.is_empty() {
            self.alert(text("app.tower_without_place").to_owned(), None);
        } else if !towers.moved.is_empty() {
            self.tell(text("app.tower_moved").to_owned(), None);
        }
    }

    fn build_new_tabs(&mut self) {
        for file in self.desk.workspace().tabs() {
            if self.tabs.iter().any(|tab| tab.id == file.id) || !self.building.insert(file.id.clone()) {
                continue;
            }
            self.build(file.id.clone(), file.editor.document().clone(), Message::Ready);
        }
        self.opening = self.desk.workspace().opening().len() + self.building.len();
    }

    fn show_new(&mut self, id: String, shapes: Shapes) {
        self.building.remove(&id);
        let workspace = self.desk.workspace();
        let Some(file) = workspace.tabs().iter().find(|file| file.id == id) else { return };
        eprintln!("opened with {} notices, {} warnings", file.notices.len(), file.warnings.len());
        let repeated = file.warnings.iter().find_map(|warning| match warning {
            slicer_threemf::Warning::RepeatedEntry { is_recovered, .. } => Some(*is_recovered),
            _ => None,
        });
        let is_current = workspace.active().is_some_and(|active| active.id == id);
        let order: Vec<&str> = workspace.tabs().iter().map(|file| file.id.as_str()).collect();
        let place = order.iter().position(|own| *own == id).unwrap_or(order.len());
        let is_before = |tab: &Tab| order.iter().position(|own| *own == tab.id).is_some_and(|own| own < place);
        let at = self.tabs.iter().take_while(|tab| is_before(tab)).count();
        let tab = Tab::new(id.clone(), shapes, &file.editor, &self.machines);
        self.tabs.insert(at, tab);
        self.know_printers_of(&id);
        if self.tabs.len() > 1 && at <= self.active {
            self.active += 1;
        }
        if self.tabs.len() == 1 || self.first_shown.as_ref() == Some(&id) {
            self.show_tab(at);
        } else if is_current && self.first_shown.is_none() {
            self.waiting_to_show = Some(id.clone());
        }
        self.first_shown.take_if(|first| *first == id);
        if let Some(is_recovered) = repeated {
            self.alert(text(if is_recovered { "app.repeated_recovered" } else { "app.repeated_unclear" }).to_owned(), None);
        }
    }

    pub fn is_dragging_piece(&self) -> bool {
        matches!(self.drag, Some(Drag::Piece { .. }))
    }

    pub fn is_person_busy(&self) -> bool {
        self.drag.is_some() || self.painting.is_some() || self.shaping.is_some() || self.ui.popup.is_some() || self.ui.is_editing()
    }

    fn follow_claude(&mut self, ctx: &egui::Context) {
        if !self.is_person_busy()
            && let Some(id) = self.waiting_to_show.take()
            && let Some(tab) = self.tabs.iter().position(|tab| tab.id == id)
        {
            self.show_tab(tab);
        }
        let on_screen = self.tabs.get(self.active).map(|tab| tab.id.as_str());
        self.desk.workspace_mut().note_on_screen(on_screen);
        let place = |app: &Self| app.tabs.get(app.active).and_then(|tab| Some((tab.plates.get(tab.plate)?.id.clone(), tab.item.and_then(|item| tab.view().items.get(item).cloned()))));
        let before = place(self);
        let is_changed = self.refresh_or_prepare();
        if before.is_some() && place(self) != before {
            self.ui.close();
        }
        self.show_asked_plate();
        if self.tabs.is_empty() || !is_changed {
            return;
        }
        self.hover = None;
        self.preview = None;
        self.ui.drop_positions();
        if self.note_steps().is_some() {
            ctx.request_repaint();
        }
    }

    pub fn lead_to_plate(&mut self, tab: String, plate: PlateId) {
        self.plate_to_show = Some((tab, plate));
    }

    fn show_asked_plate(&mut self) {
        let Some((id, plate)) = self.plate_to_show.as_ref().filter(|_| self.drag.is_none() && self.painting.is_none()) else { return };
        let Some(tab) = self.tabs.get_mut(self.active).filter(|tab| tab.id == *id) else { return };
        if let Some(at) = tab.plates.iter().position(|view| view.id == *plate)
            && at != tab.plate
        {
            tab.select_plate(at);
            self.ui.drop_positions();
        }
        self.plate_to_show = None;
    }

    pub fn speak(&mut self, ctx: &egui::Context, code: &str) {
        let Some(language) = slicer_language::named(code) else { return };
        slicer_language::choose(language);
        theme::install_fonts(ctx, false);
        self.preferences.set_language(slicer_language::current().code);
        self.desk.workspace_mut().follow_language();
        ctx.request_repaint();
    }

    pub fn follow_theme(&mut self, ctx: &egui::Context) {
        self.system_theme.update();
        self.preferences.remember_system_dark(self.system_theme.is_dark);
        let is_dark = match self.preferences.theme() {
            ThemeChoice::System => self.system_theme.is_dark,
            choice => choice == ThemeChoice::Dark,
        };
        if is_dark != self.theme.dark {
            self.theme = if is_dark { theme::DARK } else { theme::LIGHT };
            self.theme.apply(ctx);
        }
    }

    fn follow_remote(&mut self, ctx: &egui::Context) {
        let lines: Vec<String> = self.remote.iter().flat_map(Receiver::try_iter).collect();
        lines.iter().for_each(|line| self.remote_command(line, ctx));
    }

    fn let_go_when_hidden(&mut self) {
        const HIDDEN: Duration = Duration::from_secs(1);
        self.turns_unseen += 1;
        if self.drag.is_some() && self.turns_unseen > 2 && self.last_shown.elapsed() > HIDDEN {
            self.navigation.focus_lost();
            self.end_drag();
        }
    }

    pub fn finish_painting(&mut self) {
        const PATIENCE: Duration = Duration::from_secs(20);
        let deadline = Instant::now() + PATIENCE;
        if let Some(pixel) = self.painting.as_ref().and_then(crate::painting::Painting::held_at) {
            self.painting_release(pixel, self.travel);
        }
        self.read_paint_again();
        self.start_painting_task();
        while self.painting.as_ref().is_some_and(crate::painting::Painting::is_working) {
            let Ok(message) = self.messages.recv_timeout(deadline.saturating_duration_since(Instant::now())) else { return };
            match message {
                Message::Painting(session, done) => {
                    self.painted(session, *done);
                    self.read_paint_again();
                    self.start_painting_task();
                }
                other => self.held.push(other),
            }
        }
    }

    pub fn note_steps(&mut self) -> Option<String> {
        let last = self.tabs.get(self.active).and_then(|_| self.editor().undo_steps().next());
        let tab = self.tabs.get_mut(self.active)?;
        let id = last.as_ref().map(|step| step.id);
        let is_new = std::mem::replace(&mut tab.last_step, id) < id;
        last.filter(|step| is_new && step.origin == Origin::Claude).map(|step| step.label)
    }

    fn follow_event(&mut self, event: WindowEvent, ctx: &egui::Context) {
        let position = |app: &Self, id: &str| app.tabs.iter().position(|tab| tab.id == id);
        match event {
            WindowEvent::Opened { tab, was_open, .. } => {
                self.ui.telling.solved(|remedy| *remedy == crate::telling::Remedy::ChooseFile);
                if was_open && position(self, &tab).is_some() {
                    self.waiting_to_show = Some(tab);
                }
            }
            WindowEvent::Shown { tab, plate } => {
                self.plate_to_show = plate.map(|plate| (tab.clone(), plate));
                let is_starting = self.first_shown.take().is_some();
                match position(self, &tab) {
                    Some(at) if at == self.active => {}
                    Some(at) if self.drag.is_none() && self.painting.is_none() && !self.ui.is_editing() => self.show_tab(at),
                    None if is_starting => self.first_shown = Some(tab),
                    _ => self.waiting_to_show = Some(tab),
                }
            }
            event @ (WindowEvent::FileTaken { .. } | WindowEvent::FileChanged { .. } | WindowEvent::ModelChanged { .. }) => self.file_news(event),
            WindowEvent::ClaudeBegan(_) | WindowEvent::ClaudeEnded { .. } | WindowEvent::ClaudeLeft { .. } | WindowEvent::TakenOver { .. } => {}
            WindowEvent::Claude(happening) => self.showing.happened(happening),
            WindowEvent::ClaudeDid(deed) => self.claude_did(deed),
            WindowEvent::DenserFound { tab, unit, count } => self.denser_found(&tab, &unit, count),
            WindowEvent::Closed { tab } => {
                match position(self, &tab) {
                    Some(at) => {
                        let is_shown = at == self.active;
                        self.tabs.remove(at);
                        self.active = self.active.min(self.tabs.len()).saturating_sub(usize::from(at < self.active || at == self.tabs.len()));
                        if is_shown {
                            self.show_tab(self.active);
                        }
                    }
                    None => {}
                }
            }
            WindowEvent::OpenFailed { path, error } => {
                eprintln!("open failed: {error:?}");
                self.alert(open_message(&error, &path), Some(crate::telling::Remedy::ChooseFile));
            }
            WindowEvent::Filled { tab, count } => {
                self.filling = false;
                self.refresh();
                self.note_steps();
                if position(self, &tab) == Some(self.active) {
                    match count {
                        Some(_) => self.tabs[self.active].show_if_hidden(),
                        None => {
                            self.ui.notice = None;
                            let unit = self.asked_to_fill.take().and_then(|unit| self.document().units.get(&unit).cloned());
                            let object = unit.and_then(|unit| Some(unit.members.first()?.object.clone()));
                            match object {
                                Some(object) => self.offer_loose(&object),
                                None => self.ui.notice = Some(text("plate.cannot_fill").to_owned()),
                            }
                        }
                    }
                }
                if count.is_some() {
                    let unit = self.asked_to_fill.clone();
                    self.look_for_denser(&tab);
                    let had_loose = std::mem::take(&mut self.ui.had_loose);
                    let is_same = self.ui.pieces_before.take() == self.tabs.get(self.active).map(|tab| tab.view().items.len());
                    if (had_loose || is_same) && position(self, &tab) == Some(self.active) {
                        let object = unit.and_then(|unit| Some(self.document().units.get(&unit)?.members.first()?.object.clone()));
                        object.into_iter().for_each(|object| self.offer_loose(&object));
                    }
                }
            }
            WindowEvent::Counted { tab, key, count } => {
                if position(self, &tab) == Some(self.active) {
                    self.fits = Some((key, count));
                }
                self.counting = false;
            }
            WindowEvent::Sliced { tab, plate } => self.sliced(&tab, &plate, None),
            WindowEvent::SliceFailed { tab, plate, refusal } => self.sliced(&tab, &plate, Some(refusal)),
            WindowEvent::PricesNotSaved { error } => {
                eprintln!("prices not saved: {error}");
                self.alert(text("error.price").to_owned(), None);
            }
            WindowEvent::Saved { tab, path } => {
                self.start.redraw(&self.painter, self.desk.workspace().tabs().iter().find(|file| file.id == tab).map(|file| file.editor.document()), &path);
                let Some(at) = position(self, &tab) else { return };
                self.tabs[at].saving = false;
                if std::mem::take(&mut self.tabs[at].close_after_save) && !self.file_at(at).is_unsaved() {
                    self.close_tab(at);
                }
                self.ui.telling.saved = Some(Instant::now());
                self.ui.telling.solved(|remedy| *remedy == crate::telling::Remedy::SaveElsewhere);
            }
            WindowEvent::SaveNeedsAnswer { tab, question, .. } => {
                let Some(at) = position(self, &tab) else { return };
                let close = self.tabs[at].close_after_save;
                self.show_tab(at);
                (self.tabs[at].saving, self.tabs[at].close_after_save) = (false, close);
                self.quitting = false;
                let (Question::ReplaceFile(path) | Question::ChangedOutside(path)) = question;
                self.ask_to_replace(path);
            }
            WindowEvent::SaveFailed { tab, error, .. } => {
                eprintln!("save failed: {error:?}");
                self.quitting = false;
                let Some(at) = position(self, &tab) else { return };
                (self.tabs[at].saving, self.tabs[at].close_after_save) = (false, false);
                if matches!(error, SaveFailure::NameNeeded) {
                    self.show_tab(at);
                    return self.choose_new_name(ctx.clone());
                }
                self.alert(save_message(&error), Some(crate::telling::Remedy::SaveElsewhere));
            }
        }
    }

    pub fn run(&mut self, step: &str, commands: Vec<Command>, gesture: Option<u64>) -> bool {
        if self.is_preparing() {
            return false;
        }
        let Some(id) = self.tabs.get(self.active).map(|tab| tab.id.clone()) else { return false };
        let takes_pieces = commands.iter().any(|command| matches!(command, Command::SetUnitCount { .. } | Command::SetPlateUnitCount { .. } | Command::RemovePieces { .. }));
        let batch = Batch::new(Origin::Person, step, commands);
        let batch = match gesture {
            Some(gesture) => batch.in_gesture(GestureId(gesture)),
            None if takes_pieces && self.painting.is_none() => {
                self.gesture += 1;
                batch.in_gesture(GestureId(self.gesture))
            }
            None => batch,
        };
        if gesture.is_none() && self.has_heavy_full_plate() {
            self.filling = true;
            self.desk.run_batch(&id, batch);
            (self.ui.claude, self.hover, self.preview) = (None, None, None);
            return true;
        }
        if gesture.is_none() {
            self.watch_places();
        }
        let Some(result) = self.desk.workspace_mut().run(&id, batch) else { return false };
        self.refresh();
        self.note_steps();
        self.ui.claude = None;
        self.hover = None;
        self.preview = None;
        if let Err(error) = &result {
            eprintln!("refused {error}");
            self.ui.notice = Some(crate::telling::refusal(&error.kind));
        }
        result.is_ok()
    }

    fn watch_places(&mut self) {
        if self.painting.is_some() {
            return;
        }
        let tab = &self.tabs[self.active];
        let view = tab.view();
        let items = view.items.iter().enumerate().filter_map(|(at, id)| Some((id.clone(), view.item_bounds(at)?))).collect();
        self.reveal = Some(Reveal { tab: tab.id.clone(), items, is_plate_changed: false });
    }

    fn follow_reveal(&mut self) {
        if self.is_preparing() || self.shaping.is_some() || self.filling || self.drag.is_some() {
            return;
        }
        let Some(reveal) = self.reveal.take() else { return };
        let Some(tab) = self.tabs.get_mut(self.active).filter(|tab| tab.id == reveal.tab) else { return };
        let is_moved = |known: &Bounds, now: &Bounds| (known.min - now.min).abs().max_element() > 0.01 || (known.max - now.max).abs().max_element() > 0.01;
        let view = tab.view();
        let changed = view.items.iter().enumerate().filter_map(|(at, id)| {
            let now = view.item_bounds(at)?;
            (reveal.is_plate_changed || reveal.items.get(id).is_none_or(|known| is_moved(known, &now))).then_some(now)
        });
        let changed: Vec<Bounds> = changed.collect();
        if !changed.is_empty() && !changed.iter().all(|bounds| tab.is_in_view(*bounds)) {
            tab.show_everything(tab.camera.yaw.to_degrees(), tab.camera.pitch.to_degrees());
        }
    }

    pub fn undo(&mut self, back: bool) {
        if self.is_preparing() {
            return self.undos_waiting.push(back);
        }
        if !self.may_undo_painting(back) {
            return;
        }
        self.watch_places();
        let Some(file) = self.file_mut() else { return };
        let result = if back { file.editor.undo(Origin::Person) } else { file.editor.redo(Origin::Person) };
        self.refresh();
        self.note_steps();
        self.ui.claude = None;
        self.ui.report = None;
        if self.painting.is_some() {
            return self.painting_undone();
        }
        if let Ok(outcome) = result {
            let tab = &mut self.tabs[self.active];
            let shown = &tab.plates[tab.plate].id;
            if !outcome.plates.is_empty() && !outcome.plates.contains(shown) {
                let changed = tab.plates.iter().position(|view| view.id == outcome.plates[0]);
                changed.into_iter().for_each(|plate| tab.select_plate(plate));
                if let Some(reveal) = &mut self.reveal {
                    reveal.is_plate_changed = true;
                }
            }
        }
        self.ui.close();
        self.hover = None;
        self.preview = None;
    }

    pub fn picture(&self, plate: usize, camera: &Camera, size: [u32; 2], budget: usize, preview: bool, only: Option<usize>) -> View {
        let tab = &self.tabs[self.active];
        let view = &tab.plates[plate];
        let geometries = tab.shapes.geometries();
        let visible: Vec<usize> = (0..view.pieces.len())
            .filter(|index| only.is_none_or(|item| view.pieces[*index].item == item))
            .filter(|index| {
                let corners = view.pieces[*index].bounds().corners().map(|corner| camera.project(corner));
                let all = |test: &dyn Fn(DVec2) -> bool| corners.iter().all(|corner| corner.is_some_and(test));
                let (width, height) = (camera.viewport.x, camera.viewport.y);
                !(all(&|p| p.x < 0.0) || all(&|p| p.y < 0.0) || all(&|p| p.x > width) || all(&|p| p.y > height))
            })
            .collect();
        let levels = near_first(&visible, budget, |index| {
            let piece = &view.pieces[index];
            let distance = if tab.item == Some(piece.item) { 0.0 } else { piece.bounds().center().distance(camera.eye) };
            (distance, &piece.shape.geometry)
        });
        let theme = &self.theme;
        let shade = |slot: Option<u8>| {
            let color = slot.and_then(|slot| view.rolls.get(usize::from(slot))).map_or([200; 3], |roll| roll.color);
            let [r, g, b] = color.map(|channel| f32::from(channel) / 255.0);
            [r, g, b, 1.0]
        };
        let mut palettes: Vec<(&[Option<u8>], Arc<Vec<[f32; 4]>>)> = Vec::new();
        let mut items = Vec::new();
        for index in visible {
            let piece = &view.pieces[index];
            let palette = match palettes.iter().find(|(slots, _)| *slots == piece.slots) {
                Some((_, palette)) => Arc::clone(palette),
                None => {
                    let palette: Arc<Vec<[f32; 4]>> = Arc::new((0..PALETTE).map(|color| shade(piece.slots.get(color).copied().flatten())).collect());
                    palettes.push((&piece.slots, Arc::clone(&palette)));
                    palette
                }
            };
            let Some(mesh) = geometries.iter().position(|known| Arc::ptr_eq(known, &piece.shape.geometry)) else { continue };
            let mut item = Item {
                piece: index,
                mesh,
                level: levels.get(&index).copied().unwrap_or(0),
                model: glam::Mat4::from(piece.transform.as_affine3a()),
                colors: piece.shape.colors.clone(),
                palette,
            };
            if let Some((chosen, slot, regions)) = self.preview.as_ref().filter(|_| preview) {
                let source = &view.pieces[*chosen];
                if source.object == piece.object && source.part == piece.part {
                    const PREVIEW: usize = PALETTE - 1;
                    let mut colors = piece.shape.colors.0.to_vec();
                    regions.iter().for_each(|region| colors[*region as usize] = PREVIEW as u32);
                    let mut palette = item.palette.to_vec();
                    palette[PREVIEW] = shade(u8::try_from(*slot).ok());
                    item.colors = slicer_view::scene::Colors(Arc::new(colors));
                    item.palette = Arc::new(palette);
                }
            }
            items.push(item);
        }
        let bed = [view.bed[0] as f32, view.bed[1] as f32];
        let point = |x: f32, y: f32, color: [f32; 3]| [x, y, 0.0, color[0], color[1], color[2]];
        let corner = |x: f32, y: f32| point(x * bed[0], y * bed[1], theme.bed);
        let mut lines = Vec::new();
        for (length, across, swap) in [(bed[0], bed[1], false), (bed[1], bed[0], true)] {
            let inner = (1..=(length / 20.0) as u32).map(|step| step as f32 * 20.0).filter(|at| *at < length).map(|at| (at, theme.bed_line));
            for (at, color) in inner.chain([(0.0, theme.bed_edge), (length, theme.bed_edge)]) {
                for end in [0.0, across] {
                    let (x, y) = if swap { (end, at) } else { (at, end) };
                    lines.push(point(x, y, color));
                }
            }
        }
        let bed_shown = only.is_none();
        if !bed_shown {
            lines.clear();
        }
        View {
            scan: None,
            paths: None,
            size,
            view_projection: camera.view_projection().as_mat4(),
            eye: camera.eye.as_vec3().to_array(),
            background: theme.canvas,
            shadow: theme.bed_shadow,
            bed,
            items,
            plate: if bed_shown { vec![corner(0., 0.), corner(1., 0.), corner(1., 1.), corner(0., 0.), corner(1., 1.), corner(0., 1.)] } else { Vec::new() },
            lines,
            ghost: view.tower.filter(|_| bed_shown).map(|tower| box_faces(tower, camera.eye, theme.tower)).unwrap_or_default(),
        }
    }

    fn budget(&self, interacting: bool) -> usize {
        match (self.renderer.software(), interacting) {
            (true, true) => 100_000,
            (true, false) => 1_500_000,
            (false, true) => 4_000_000,
            (false, false) => 12_000_000,
        }
    }

    pub fn measure_frames(&mut self) -> String {
        const FRAMES: usize = 120;
        if self.tabs.is_empty() {
            return "nothing open".to_owned();
        }
        let mut measured = Vec::new();
        for interacting in [true, false] {
            let mut times = Vec::with_capacity(FRAMES);
            let (mut camera, plate) = (self.tabs[self.active].camera, self.tabs[self.active].plate);
            let pivot = camera.limits.center();
            for _ in 0..FRAMES {
                camera.orbit(pivot, DVec2::new(0.05, 0.0));
                let start = Instant::now();
                let mut picture = self.picture(plate, &camera, [1920, 1080], self.budget(interacting), false, None);
                self.add_layers(&mut picture);
                self.renderer.render(0, &picture);
                self.renderer.finish();
                times.push(start.elapsed().as_secs_f64() * 1000.0);
            }
            times.sort_by(f64::total_cmp);
            measured.push(format!("interacting={interacting} median={:.2} ms slowest={:.2} ms", times[FRAMES / 2], times[FRAMES - 1]));
        }
        self.drawn.clear();
        self.outlined = None;
        self.marked = None;
        format!("{}, {}", self.renderer.describe(), measured.join(", "))
    }

    pub fn is_software(&self) -> bool {
        self.renderer.software()
    }

    pub fn draw(&mut self, slot: usize, view: View) -> TextureId {
        let owner = self.tabs[self.active].id.clone();
        if self.drawn_for != owner {
            self.drawn.clear();
            self.outlined = None;
            self.marked = None;
            self.drawn_for = owner;
        }
        self.drawn.resize_with(self.drawn.len().max(slot + 1), || None);
        if let Some((old, texture)) = &self.drawn[slot]
            && *old == view
        {
            return *texture;
        }
        let texture = self.renderer.render(slot, &view);
        if slot == 0 {
            self.marked = None;
        }
        self.drawn[slot] = Some((view, texture));
        texture
    }

    pub fn thumbnail(&mut self, plate: usize, size: [u32; 2]) -> TextureId {
        let view = &self.tabs[self.active].plates[plate];
        let points: Vec<DVec3> = view.pieces.iter().flat_map(|piece| piece.bounds().corners()).collect();
        let mut camera = Camera::new(view.bounds(), DVec2::new(f64::from(size[0]), f64::from(size[1])));
        camera.look(76.0, 30.0, camera.limits);
        camera.frame_points(&points, 0.16);
        let budget = if self.renderer.software() { 24_000 } else { 200_000 };
        let picture = self.picture(plate, &camera, size, budget, false, None);
        self.draw(plate + 1, picture)
    }

    pub fn piece_picture(&mut self, plate: usize, item: usize, place: usize, size: [u32; 2]) -> TextureId {
        let tab = &self.tabs[self.active];
        let points: Vec<DVec3> = tab.plates[plate].item_bounds(item).map(|bounds| bounds.corners().to_vec()).unwrap_or_default();
        let mut camera = Camera::new(tab.plates[plate].bounds(), DVec2::new(f64::from(size[0]), f64::from(size[1])));
        camera.look(76.0, 24.0, camera.limits);
        camera.frame_points(&points, 0.1);
        let (slot, budget) = (tab.plates.len() + 1 + place, if self.renderer.software() { 24_000 } else { 200_000 });
        let picture = self.picture(plate, &camera, size, budget, false, Some(item));
        self.draw(slot, picture)
    }

    fn add_layers(&self, view: &mut View) {
        if let Some(layers) = &self.work.layers
            && let Some(paths) = &layers.paths
        {
            let shade = |rgb: [f32; 3]| [rgb[0], rgb[1], rgb[2], 1.0];
            let accent = self.theme.accent;
            let mut palette: Vec<[f32; 4]> = layers.slice.report.tools.iter().map(|used| shade(slicer_view::scene::rgb(used.tool.color).map(|channel| f32::from(channel) / 255.0))).collect();
            palette.resize(PALETTE, shade([0.8; 3]));
            palette[PALETTE - 2] = shade([accent.r(), accent.g(), accent.b()].map(|channel| f32::from(channel) / 255.0));
            palette[PALETTE - 1][0] = if layers.only_support { 1.0 } else { 0.0 };
            view.items.clear();
            view.ghost.clear();
            view.paths = Some(Paths { source: Arc::clone(paths), shown: paths.shown(layers.at), palette: Arc::new(palette) });
        }
    }

    pub fn canvas(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let response = ui.interact(rect, egui::Id::unique("canvas"), egui::Sense::click_and_drag());
        let scale = ui.ctx().pixels_per_point();
        let size = [(rect.width() * scale).max(16.0) as u32, (rect.height() * scale).max(16.0) as u32];
        let is_covered = ui.input(|input| input.pointer.latest_pos()).is_some_and(|at| self.ui.is_over_control(at));
        self.in_view = response.contains_pointer() && !is_covered;
        let mut meshes = self.tabs[self.active].shapes.geometries();
        let own_meshes = meshes.len();
        meshes.extend(self.makings.geometries().cloned());
        self.renderer.set_meshes(&meshes);
        let tab = &mut self.tabs[self.active];
        tab.camera.viewport = DVec2::new(f64::from(rect.width()), f64::from(rect.height()));
        if !tab.framed {
            tab.framed = true;
            tab.show_everything(76.0, 26.0);
        }
        self.frame_painting();
        self.frame_makings();
        self.navigate(ui, rect);
        let dragging = self.drag.is_some() && self.travel > 0.0;
        let interacting = dragging || self.moved_at.elapsed() < Duration::from_millis(180);
        if interacting {
            ui.ctx().request_repaint_after(Duration::from_millis(190));
        }
        let whole = Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0));
        let only = self.tabs[self.active].only;
        if let Some(texture) = self.painting_texture(size, scale, interacting && !matches!(self.drag, Some(Drag::Paint))) {
            ui.painter().image(texture, rect, whole, egui::Color32::WHITE);
            return;
        }
        let (plate, camera) = (self.tabs[self.active].plate, self.tabs[self.active].camera);
        let mut view = self.picture(plate, &camera, size, self.budget(interacting), true, only);
        self.add_layers(&mut view);
        view.scan = if view.paths.is_none() { self.scan() } else { None };
        let mut shown = view.clone();
        self.add_makings(&mut shown, own_meshes);
        let mut texture = self.draw(0, shown);
        if !interacting && let Some(marked) = self.mark(&view, scale) {
            texture = marked;
        }
        ui.painter().image(texture, rect, whole, egui::Color32::WHITE);
        self.makings_photos(ui, rect);
    }

    fn mark(&mut self, view: &View, scale: f32) -> Option<TextureId> {
        let tab = &self.tabs[self.active];
        let pieces = &tab.view().pieces;
        let key = match (self.hover_roll, &self.hover) {
            (Some(slot), _) => MarkKey::Roll(slot),
            (None, Some(hover)) => MarkKey::Region { piece: hover.piece, first: *hover.regions.first()?, count: hover.regions.len() },
            _ => MarkKey::Item(tab.item().filter(|_| tab.view().items.len() > 1 && self.work.layers.is_none())?),
        };
        let revision = tab.geometry_key;
        let is_claude = match &key {
            MarkKey::Item(item) => self.marks_item(*item),
            MarkKey::Region { piece, .. } => self.presence.is_here() && self.tabs[self.active].view().pieces.get(*piece).is_some_and(|piece| self.marks_item(piece.item)),
            MarkKey::Roll(_) => false,
        };
        if let Some((old, at, dark, texture)) = &self.marked
            && self.was_claude == is_claude
            && *old == key
            && *at == revision
            && *dark == self.theme.dark
        {
            return Some(*texture);
        }
        let mut flags = vec![0u32; pieces.len()];
        for (index, piece) in pieces.iter().enumerate() {
            let from = flags.len();
            flags[index] = from as u32;
            match (&key, &self.hover) {
                (MarkKey::Item(item), _) => flags.resize(from + piece.shape.colors.0.len(), u32::from(piece.item == *item)),
                (MarkKey::Roll(slot), _) => flags.extend(piece.regions_of(*slot).into_iter().map(u32::from)),
                (_, Some(hover)) => {
                    flags.resize(from + piece.shape.colors.0.len(), 0);
                    let shown = &pieces[hover.piece];
                    if piece.object == shown.object && piece.part == shown.part {
                        let flag = if index == hover.piece { 1 } else { 2 };
                        hover.regions.iter().for_each(|region| flags[from + *region as usize] = flag);
                    }
                }
                _ => {}
            }
        }
        let same_outlines = self.outlined.as_ref().is_some_and(|old| {
            let shape = |item: &Item| (item.piece, item.mesh, item.level, item.model);
            old.size == view.size
                && old.view_projection == view.view_projection
                && old.items.len() == view.items.len()
                && old.items.iter().zip(&view.items).all(|(first, second)| shape(first) == shape(second))
        });
        if !same_outlines {
            self.renderer.render_ids(view);
            self.outlined = Some(view.clone());
        }
        let accent = if is_claude { self.theme.claude } else { self.theme.accent };
        let marks = Marks {
            only: matches!(key, MarkKey::Roll(_)),
            background: self.theme.canvas,
            line: [accent.r(), accent.g(), accent.b()].map(|channel| f32::from(channel) / 255.0),
            halo: [1.0; 3],
            width: 1.5 * scale,
            flags: Arc::new(flags),
        };
        let texture = self.renderer.mark(0, &marks)?;
        self.was_claude = is_claude;
        self.marked = Some((key, revision, self.theme.dark, texture));
        Some(texture)
    }

    fn hover_at(&mut self, pixel: DVec2) {
        let tab = &self.tabs[self.active];
        let hit = tab.pick(pixel).filter(|_| self.work.layers.is_none() && self.shaping.is_none());
        let same = |hover: &Hover, hit: &Hit| hover.piece == hit.piece && hover.regions.binary_search(&hit.region).is_ok();
        self.hover = match (self.hover.take(), hit) {
            (_, None) => None,
            (Some(hover), Some(hit)) if same(&hover, &hit) => Some(hover),
            (_, Some(hit)) => Some(Hover { piece: hit.piece, regions: edits::visible_region(tab.view(), hit.piece, hit.region) }),
        };
    }

    fn press(&mut self, button: Button, pixel: DVec2, modifiers: egui::Modifiers) {
        if self.is_preparing() {
            return;
        }
        self.gesture += 1;
        self.travel = 0.0;
        let shows_layers = self.shaping.is_some() || self.work.layers.is_some() && self.painting.is_none();
        let is_painting = self.painting.is_some();
        let tab = &mut self.tabs[self.active];
        let hit = tab.pick(pixel).filter(|_| !shows_layers);
        let held = Held { space: false, shift: modifiers.shift, control: modifiers.ctrl, alt: modifiers.alt };
        let surface = hit.as_ref().map(|hit| hit.point).or_else(|| tab.camera.bed_point(pixel));
        let Some(action) = self.navigation.press(button, held, hit.is_some()) else { return };
        self.drag = match action {
            Action::Edit if is_painting => Some(Drag::Paint),
            Action::Edit => hit.as_ref().map(|hit| {
                let item = tab.view().pieces[hit.piece].item;
                Drag::Piece { placement: tab.view().items[item].clone(), grabbed: hit.point }
            }),
            Action::Orbit => {
                let middle = tab.item().and_then(|item| tab.view().item_bounds(item)).map(|bounds| bounds.center());
                let pivot = hit.as_ref().map(|hit| hit.point).or(middle).or(surface).unwrap_or(tab.camera.limits.center());
                Some(Drag::Camera(Action::Orbit, pivot))
            }
            action => Some(Drag::Camera(action, surface.unwrap_or_else(|| tab.camera.fallback_anchor(pixel)))),
        };
        self.pressed_on = hit;
        if matches!(self.drag, Some(Drag::Paint)) {
            return self.painting_press(pixel);
        }
        if let Some(Drag::Piece { placement, .. }) = &self.drag {
            tab.item = tab.view().items.iter().position(|item| item == placement);
            let held = Touched::Piece(placement.clone());
            if let Some(file) = self.file_mut() {
                file.editor.hold([held]);
            }
        }
    }

    fn end_drag(&mut self) {
        if matches!(self.drag.take(), Some(Drag::Piece { .. }))
            && let Some(file) = self.file_mut()
        {
            file.editor.release();
        }
    }

    fn navigate(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let ctx = ui.ctx().clone();
        let (pointer, delta, modifiers, elapsed) =
            ui.input(|input| (input.pointer.latest_pos(), input.pointer.delta(), input.modifiers, f64::from(input.stable_dt.min(0.05))));
        let Some(position) = pointer else {
            self.hover = None;
            return;
        };
        let local = position - rect.min;
        let pixel = DVec2::new(f64::from(local.x), f64::from(local.y));
        let buttons = [
            (Button::Left, egui::PointerButton::Primary),
            (Button::Middle, egui::PointerButton::Middle),
            (Button::Right, egui::PointerButton::Secondary),
        ];
        let trail = self.painting.as_ref().map(|_| pointer_trail(ui, rect)).unwrap_or_default();
        let mut is_pressed_now = false;
        for (button, native) in buttons {
            let pressed_at = ui.input(|input| {
                input.raw.events.iter().rev().find_map(|event| match event {
                    egui::Event::PointerButton { pos, button, pressed: true, modifiers } if *button == native => Some((*pos, *modifiers)),
                    _ => None,
                })
            });
            let held = pressed_at.map_or(modifiers, |(_, held)| held);
            let is_here = pressed_at.map_or(self.in_view, |(at, _)| rect.contains(at) && ctx.layer_id_at(at) == Some(ui.layer_id()) && !self.ui.is_over_control(at));
            if is_here && !self.ui.swallow && ui.input(|input| input.pointer.button_pressed(native)) {
                is_pressed_now = true;
                self.press(button, trail.first().copied().filter(|_| button == Button::Left).unwrap_or(pixel), held);
            }
            if ui.input(|input| input.pointer.button_released(native)) && let Some(action) = self.navigation.release(button) {
                if matches!(self.drag, Some(Drag::Paint)) {
                    self.travel += delta.length();
                    trail.iter().for_each(|at| self.painting_follow(*at));
                    self.drag = None;
                    self.painting_release(trail.last().copied().unwrap_or(pixel), self.travel);
                    continue;
                }
                self.end_drag();
                if self.painting.is_some() {
                    self.moved_at = Instant::now();
                } else if self.travel > 4.0 {
                    self.moved_at = Instant::now();
                } else if let Some(hit) = self.pressed_on.take() {
                    match (button, action) {
                        (Button::Left, Action::Edit) => self.open_color_popup(position, &hit),
                        (Button::Right, _) => self.open_piece_menu(position, &hit),
                        _ => {}
                    }
                }
            }
        }
        if self.navigation.active().is_none() {
            self.end_drag();
        }
        let pixels = DVec2::new(f64::from(delta.x), f64::from(delta.y));
        if pixels != DVec2::ZERO && self.drag.is_some() && !is_pressed_now {
            self.travel += delta.length();
            if matches!(self.drag, Some(Drag::Paint)) {
                trail.iter().for_each(|at| self.painting_follow(*at));
            } else {
                self.follow(pixel, pixels);
            }
            self.moved_at = Instant::now();
        }
        if self.in_view {
            self.wheel(ui, pixel);
        }
        self.zoom(&ctx, pixel, pixels, elapsed);
        if !ctx.text_edit_focused() && ui.input(|input| input.key_pressed(egui::Key::F) && input.modifiers.is_none()) {
            let tab = &mut self.tabs[self.active];
            match tab.item.and_then(|item| tab.view().item_bounds(item)) {
                Some(target) => tab.camera.frame_points(&target.corners(), 0.3),
                None => tab.show_everything(tab.camera.yaw.to_degrees(), tab.camera.pitch.to_degrees()),
            }
        }
        self.point(&ctx, pixel, pixels);
    }

    fn follow(&mut self, pixel: DVec2, pixels: DVec2) {
        let tab = &mut self.tabs[self.active];
        let mut command = None;
        match &mut self.drag {
            Some(Drag::Camera(Action::Pan, anchor)) => tab.camera.pan(*anchor, pixels),
            Some(Drag::Camera(Action::Orbit, pivot)) => tab.camera.orbit(*pivot, pixels * tab.camera.radians_per_pixel()),
            Some(Drag::Camera(Action::Zoom, anchor)) => tab.camera.zoom(*anchor, (-pixels.y * 0.008).exp()),
            Some(Drag::Piece { placement, grabbed }) => {
                let ray = tab.camera.ray(pixel);
                let file = self.desk.workspace().tabs().iter().find(|file| file.id == tab.id);
                let document = file.map(|file| file.editor.document());
                if self.travel > 4.0
                    && ray.z < -0.02
                    && let Some(document) = document
                    && let Some(item) = tab.view().items.iter().position(|item| item == placement)
                {
                    let at = tab.camera.eye + ray * ((grabbed.z - tab.camera.eye.z) / ray.z);
                    command = Some(edits::move_item(document, tab.plate, item, at - *grabbed));
                    *grabbed = at;
                }
            }
            _ => {}
        }
        self.painting_moved();
        if let Some(command) = command {
            self.run(text("step.move"), vec![command], Some(self.gesture));
        }
    }

    fn zoom(&mut self, ctx: &egui::Context, pixel: DVec2, pixels: DVec2, elapsed: f64) {
        if self.zoom_left == 0.0 {
            if pixels != DVec2::ZERO {
                self.zoom_anchor = None;
            }
            return;
        }
        let software = self.renderer.software();
        let tab = &mut self.tabs[self.active];
        let anchor = match self.zoom_anchor.filter(|(at, _)| (*at - pixel).length() <= 2.0) {
            Some((_, anchor)) => anchor,
            None => {
                let beside = self.painting.as_ref().map(crate::painting::Painting::center);
                tab.pick(pixel).map(|hit| hit.point).or(beside).unwrap_or_else(|| tab.camera.fallback_anchor(pixel))
            }
        };
        self.zoom_anchor = Some((pixel, anchor));
        let all_at_once = software || self.zoom_left.abs() < 0.004;
        let step = if all_at_once { self.zoom_left } else { self.zoom_left * (1.0 - (-elapsed / 0.045).exp()) };
        tab.camera.zoom(anchor, step.exp());
        self.zoom_left -= step;
        self.painting_moved();
        self.moved_at = Instant::now();
        ctx.request_repaint();
    }

    fn point(&mut self, ctx: &egui::Context, pixel: DVec2, pixels: DVec2) {
        let rest = self.navigation.shown().drags().filter(|_| self.in_view && self.ui.popup.is_none());
        let idle = self.navigation.active().is_none() && !self.navigation.space && rest.is_none() && self.in_view;
        if self.painting.is_some() {
            if idle && self.ui.popup.is_none() {
                self.painting_hover(Some(pixel));
            } else {
                self.painting_hover(None);
            }
        } else if self.ui.popup.is_none() {
            if !idle {
                let pressing = matches!(self.drag, Some(Drag::Piece { .. })) && self.travel <= 4.0;
                self.hover = self.hover.take().filter(|_| pressing);
            } else if pixels != DVec2::ZERO || self.hover.is_none() || self.zoom_left != 0.0 {
                self.hover_at(pixel);
            }
        }
        let icon = match (self.navigation.active(), rest) {
            (Some(Action::Pan), _) => Some(CursorIcon::Grabbing),
            (Some(Action::Orbit), _) => Some(CursorIcon::AllScroll),
            (Some(Action::Zoom), _) => Some(CursorIcon::ZoomIn),
            (Some(Action::Edit), _) if self.painting.is_some() => Some(CursorIcon::Crosshair),
            (Some(Action::Edit), _) if self.travel > 4.0 => Some(CursorIcon::Grabbing),
            (Some(Action::Edit), _) => Some(CursorIcon::PointingHand),
            (None, Some(Action::Pan)) => Some(CursorIcon::Grab),
            _ if self.painting.as_ref().is_some_and(crate::painting::Painting::is_over) => Some(CursorIcon::Crosshair),
            _ => (idle && self.ui.popup.is_none() && self.hover.is_some()).then_some(CursorIcon::PointingHand),
        };
        if let Some(icon) = icon {
            ctx.set_cursor_icon(icon);
        }
    }

    fn wheel(&mut self, ui: &egui::Ui, pixel: DVec2) {
        let events = ui.input(|input| input.raw.events.clone());
        let tab = &mut self.tabs[self.active];
        for event in events {
            match event {
                egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta, modifiers, .. } if !modifiers.ctrl => {
                    let pixels = DVec2::new(f64::from(delta.x), f64::from(delta.y));
                    let anchor = tab.pick(pixel).map_or_else(|| tab.camera.fallback_anchor(pixel), |hit| hit.point);
                    if modifiers.shift {
                        tab.camera.orbit(anchor, pixels * tab.camera.radians_per_pixel());
                    } else {
                        tab.camera.pan(anchor, pixels);
                    }
                }
                egui::Event::MouseWheel { unit, delta, .. } => {
                    let notches = if unit == egui::MouseWheelUnit::Point { delta.y / 50.0 } else { delta.y };
                    self.zoom_left += f64::from(notches) * 1.18f64.ln();
                }
                egui::Event::Zoom(factor) => self.zoom_left += f64::from(factor).ln(),
                _ => continue,
            }
            self.moved_at = Instant::now();
            self.ui.popup = None;
            self.preview = None;
        }
    }

    fn keys(&mut self, ui: &egui::Ui) {
        let pressed: Vec<(egui::Key, egui::Modifiers)> = ui.input(|input| {
            let command = |event: &egui::Event| match event {
                egui::Event::Key { key, pressed: true, modifiers, .. } if modifiers.command => Some((*key, *modifiers)),
                _ => None,
            };
            input.events.iter().filter_map(command).collect()
        });
        let typing = ui.ctx().text_edit_focused();
        if !typing {
            self.take_pasted(ui);
        }
        for (key, modifiers) in pressed {
            match key {
                egui::Key::Z if !typing => self.undo(!modifiers.shift),
                egui::Key::Y if !typing => self.undo(false),
                egui::Key::S if modifiers.shift => self.choose_new_name(ui.ctx().clone()),
                egui::Key::S => self.save(ui.ctx()),
                egui::Key::O => self.choose_file(ui.ctx().clone()),
                egui::Key::W => self.ask_to_close(self.active),
                egui::Key::Q => self.quit(ui.ctx()),
                _ => {}
            }
        }
    }

    fn take_pasted(&mut self, ui: &egui::Ui) {
        let events = ui.input(|input| input.events.iter().filter(|event| matches!(event, egui::Event::Paste(_) | egui::Event::PasteImage(_))).cloned().collect::<Vec<_>>());
        for event in events {
            match event {
                egui::Event::PasteImage(image) => {
                    let pixels = image.pixels.iter().map(|pixel| pixel.to_srgba_unmultiplied()).collect();
                    let photo = slicer_import::Photo { width: image.size[0], height: image.size[1], pixels };
                    self.desk.open_pasted(photo.within(PASTED_SIDE), &crate::start::own_folder());
                }
                egui::Event::Paste(words) => {
                    let files = words.lines().map(dialogs::typed_path).filter(|path| path.is_absolute() && crate::dropping::is_ours(path) && slicer_guard::is_file(path)).take(MOST_PASTED);
                    let files: Vec<PathBuf> = files.collect();
                    files.into_iter().for_each(|path| self.open(path, ui.ctx()));
                }
                _ => {}
            }
        }
    }

    fn share_selection(&mut self) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let selected: Vec<Touched> = match tab.item.and_then(|item| tab.view().items.get(item)) {
            Some(placement) => vec![Touched::Piece(placement.clone())],
            None => vec![Touched::Plate(tab.view().id.clone())],
        };
        if let Some(file) = self.file_mut().filter(|file| file.selected != selected) {
            file.selected = selected;
        }
    }

    fn follow_quit(&mut self, ctx: &egui::Context) {
        if ctx.input(|input| input.viewport().close_requested()) {
            self.finish_painting();
            if !self.leaving && self.preferences.stays_when_closed() && matches!(self.closing, Closing::Open | Closing::Asking) {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.put_away(ctx);
                return;
            }
        }
        let busy = (0..self.tabs.len()).any(|index| self.is_saving(index));
        let changed = (0..self.tabs.len()).any(|index| self.file_at(index).is_unsaved());
        if ctx.input(|input| input.viewport().close_requested()) && !self.leaving && (busy || changed) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if !self.quitting {
                self.ask_to_quit();
                come_forward(ctx, egui::UserAttentionType::Critical);
            }
            self.closing = Closing::Open;
            return;
        }
        if self.quitting && !busy {
            self.quitting = false;
            if !changed {
                self.leave(ctx);
            }
        }
    }

    fn put_away(&mut self, ctx: &egui::Context) {
        if self.closing == Closing::Asking {
            return;
        }
        self.closing = Closing::Asking;
        let (sender, ctx) = (self.sender.clone(), ctx.clone());
        std::thread::spawn(move || {
            let stays = slicer_guard::stays_when_closed();
            let screen = ctx.clone();
            let _ = sender.send(Message::Then(Box::new(move |app| {
                if stays {
                    app.closing = Closing::PutAway;
                    screen.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                } else {
                    app.quit(&screen);
                }
            })));
            ctx.request_repaint();
        });
    }

    pub fn quit(&mut self, ctx: &egui::Context) {
        self.closing = Closing::ForGood;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    pub fn leave(&mut self, ctx: &egui::Context) {
        self.leaving = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    pub fn save_all_and_quit(&mut self) {
        self.quitting = true;
        for index in 0..self.tabs.len() {
            if self.file_at(index).is_unsaved() {
                let path = safe_path(self.file_at(index)).filter(|_| self.file_at(index).is_own_file());
                self.save_tab(index, path, false);
            }
        }
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        if self.is_preparing() {
            let controls = self.ui.controls();
            hold_clicks(&mut self.later_events, &mut self.held_on, input, |at| control_at(controls, at));
        } else if !self.held_on.is_empty() {
            let controls = self.ui.controls();
            let held = std::mem::take(&mut self.held_on);
            drop_moved_clicks(&mut self.later_events, held, |at| control_at(controls, at));
        }
        if !self.is_preparing() && one_button_at_a_time(&mut self.later_events, input) {
            ctx.request_repaint();
        }
        let text_focused = ctx.text_edit_focused();
        let mut taken = self.navigation.space;
        input.events.retain(|event| match event {
            egui::Event::Key { key: egui::Key::Space, pressed, .. } => {
                let ours = self.navigation.space_key(*pressed, text_focused, self.in_view);
                taken |= ours;
                !ours
            }
            egui::Event::Text(text) if text == " " => !taken,
            egui::Event::WindowFocused(is_focused) => {
                self.is_focused = *is_focused;
                if *is_focused {
                    if self.closing == Closing::PutAway {
                        self.closing = Closing::Open;
                    }
                    self.look_for_programs();
                }
                if !is_focused {
                    self.navigation.focus_lost();
                }
                true
            }
            _ => true,
        });
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.let_go_when_hidden();
        if self.turns_unseen > 2 {
            self.follow_remote(ctx);
        }
        self.receive(ctx);
        self.follow_web();
        self.follow_quit(ctx);
    }

    fn on_exit(&mut self) {
        self.dropping.stop();
        let has_changes = self.desk.workspace().tabs().iter().any(slicer_mcp::Tab::is_unsaved);
        if self.leaving || !has_changes {
            self.desk.workspace_mut().end_recovery();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        (self.turns_unseen, self.last_shown) = (0, Instant::now());
        self.follow_theme(&ctx);
        self.play_layers(&ctx);
        if ui.input(|input| !input.events.is_empty()) {
            self.ahead.touched = Instant::now();
        }
        self.follow_remote(&ctx);
        self.follow_drops(&ctx);
        self.workbench(ui);
        self.follow_start(&ctx);
        if self.front == crate::web::Front::Web {
            self.in_view = false;
        } else {
            self.keys(ui);
        }
        self.share_selection();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_clicks_in_one_frame_become_four_frames() {
        let button = |pressed| egui::Event::PointerButton {
            pos: egui::pos2(1.0, 1.0),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let moved = |x| egui::Event::PointerMoved(egui::pos2(x, 1.0));
        let all = vec![moved(0.0), button(true), button(false), moved(2.0), button(true), button(false), moved(3.0)];
        let mut input = egui::RawInput { events: all.clone(), ..Default::default() };
        let (mut later, mut seen, mut frames) = (Vec::new(), Vec::new(), 0);
        while one_button_at_a_time(&mut later, &mut input) {
            assert_eq!(input.events.iter().filter(|event| matches!(event, egui::Event::PointerButton { .. })).count(), 1);
            seen.append(&mut input.events);
            frames += 1;
        }
        seen.append(&mut input.events);
        assert_eq!((frames, seen), (4, all));
    }

    #[test]
    fn clicks_wait_while_a_piece_is_prepared_and_never_hit_something_else() {
        let button = |x, pressed| egui::Event::PointerButton { pos: egui::pos2(x, 1.0), button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        let before = |at: egui::Pos2| (at.x < 20.0).then(|| if at.x < 10.0 { "close" } else { "slice" }.to_owned());
        let after = |at: egui::Pos2| (at.x < 20.0).then(|| if at.x < 10.0 { "close" } else { "print" }.to_owned());
        let (mut later, mut held) = (Vec::new(), Vec::new());
        for x in [5.0, 15.0, 30.0] {
            let mut input = egui::RawInput { events: vec![egui::Event::PointerMoved(egui::pos2(x, 1.0)), button(x, true), button(x, false)], ..Default::default() };
            hold_clicks(&mut later, &mut held, &mut input, before);
            assert_eq!(input.events, [egui::Event::PointerMoved(egui::pos2(x, 1.0))]);
        }
        drop_moved_clicks(&mut later, held, after);
        later.retain(|event| !matches!(event, egui::Event::PointerMoved(_)));
        assert_eq!(later, [button(5.0, true), button(5.0, false)]);
    }
}
