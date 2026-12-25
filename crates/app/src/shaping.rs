use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, CursorIcon, Pos2, Rect, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use glam::{DAffine3, DMat3, DVec2, DVec3};
use slicer_editor::{Command, Revision};
use slicer_import::{Cutting, Pins, Plane, cut, lay_flat};
use slicer_model::{Document, Machine, PartKind, PlacementId};
use slicer_view::camera::{Bounds, Camera};
use slicer_view::scene::{PlateView, Shapes, affine};

use crate::app::{App, Message};
use crate::text::{fill, text};
use crate::theme::{Theme, medium, regular, semibold};

const EVEN_OUT: f64 = 2.0;
const TOUCHING: f64 = 0.35;
const MOST_TOUCHING: usize = 30_000;
const RESTED: Duration = Duration::from_millis(220);
const PIN_COUNT: usize = 2;
const CARD: f32 = 268.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Task {
    Lay,
    Cut,
}

#[derive(Clone, Copy, PartialEq)]
struct Face {
    piece: usize,
    part: usize,
    triangle: usize,
}

struct Standing {
    face: Face,
    command: Command,
    change: DAffine3,
    bounds: Bounds,
    touching: Vec<[DVec3; 3]>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    axis: usize,
    at: f64,
    has_pins: bool,
}

struct Ready {
    commands: Vec<Command>,
    pins: usize,
    is_too_large: bool,
    plates_added: usize,
    shapes: Shapes,
    document: Document,
}

struct Grip {
    from: DVec2,
    at: f64,
}

pub struct Shaping {
    task: Task,
    session: u64,
    tab: String,
    revision: Revision,
    placement: PlacementId,
    name: String,
    label: String,
    whole: Arc<Document>,
    shapes: Shapes,
    bounds: Bounds,
    camera_before: Camera,
    is_framed: bool,
    face: Option<Face>,
    standing: Option<Standing>,
    is_working: bool,
    place: Place,
    grip: Option<Grip>,
    moved: Instant,
    ready: Option<(Place, Option<Ready>)>,
    is_apart: bool,
    is_confirmed: bool,
    contour: Option<(Place, Vec<([DVec3; 2], bool)>)>,
}

fn axis_of(axis: usize) -> DVec3 {
    DVec3::from_array(std::array::from_fn(|other| if other == axis { 1.0 } else { 0.0 }))
}

fn millimeters(value: f64) -> String {
    fill("piece.height", &[("height", &format!("{value:.0}"))])
}

fn only_piece(document: &Document, plate: usize, placement: &PlacementId) -> Option<Document> {
    let mut whole = document.clone();
    let own = whole.plates.get_mut(plate)?;
    own.placements.retain(|other| other.id == *placement);
    let object = own.placements.first()?.object.clone();
    whole.objects.retain(|id, _| *id == object);
    Some(whole)
}

fn view_of(document: &Document, plate: usize, shapes: &Shapes, machines: &[Machine]) -> PlateView {
    PlateView::new(document, &document.plates[plate], shapes, machines, |slot| fill("roll.color_number", &[("number", &(slot + 1).to_string())]))
}

fn stand(document: &Document, plate: usize, face: Face) -> Option<Standing> {
    let placement = document.plates.get(plate)?.placements.first()?;
    let object = document.objects.get(&placement.object)?;
    let command = lay_flat(document, &placement.id, face.part, face.triangle, EVEN_OUT)?;
    let Command::Reshape { change, .. } = &command else { return None };
    let old = affine(&placement.transform);
    let turned = DAffine3::from_mat3_translation(DMat3::from_cols_slice(change) * old.matrix3, old.translation);
    let parts = || object.parts.iter().filter(|part| part.kind == PartKind::Normal);
    let mut bounds = Bounds { min: DVec3::INFINITY, max: DVec3::NEG_INFINITY };
    for part in parts() {
        let transform = turned * affine(&part.transform);
        for vertex in &part.mesh.vertices {
            let point = transform.transform_point3(DVec3::from_array(vertex.map(f64::from)));
            (bounds.min, bounds.max) = (bounds.min.min(point), bounds.max.max(point));
        }
    }
    let lift = DVec3::new(0.0, 0.0, -bounds.min.z);
    let mut touching = Vec::new();
    for part in parts() {
        let (before, after) = (old * affine(&part.transform), turned * affine(&part.transform));
        let point = |vertex: &u32| part.mesh.vertices.get(*vertex as usize).map(|vertex| DVec3::from_array(vertex.map(f64::from)));
        for triangle in &part.mesh.triangles {
            let [Some(a), Some(b), Some(c)] = [point(&triangle[0]), point(&triangle[1]), point(&triangle[2])] else { continue };
            if [a, b, c].iter().all(|corner| after.transform_point3(*corner).z - bounds.min.z < TOUCHING) && touching.len() < MOST_TOUCHING {
                touching.push([a, b, c].map(|corner| before.transform_point3(corner)));
            }
        }
    }
    let change = DAffine3::from_translation(lift) * turned * old.inverse();
    Some(Standing { face, command, change, bounds: Bounds { min: bounds.min + lift, max: bounds.max + lift }, touching })
}

struct Request {
    document: Document,
    whole: Arc<Document>,
    plate: usize,
    placement: PlacementId,
    machines: Vec<Machine>,
    shapes: Shapes,
    bounds: Bounds,
    place: Place,
    names: [String; 3],
    new_plate: String,
}

impl Request {
    fn cut(self) -> Option<Ready> {
        let normal = axis_of(self.place.axis);
        let plane = Plane { point: (normal * self.place.at).to_array(), normal: normal.to_array() };
        let pins = self.place.has_pins.then_some(Pins { count: PIN_COUNT, diameter: None });
        let cutting = Cutting { plane, pins, lay: None, names: self.names, new_plate: self.new_plate };
        let found = cut(&self.document, &self.placement, &cutting, &self.machines).ok()?;
        let mut document = Document::clone(&self.whole);
        let plate = document.plates.get_mut(self.plate)?;
        let model = plate.placements.pop()?;
        let gap = (self.bounds.max - self.bounds.min).max_element() * 0.07 + if found.report.pins > 0 { found.report.pin_length * 0.35 } else { 0.0 };
        document.objects.clear();
        for (side, mut half) in found.halves.into_iter().enumerate() {
            let shift = normal * if side == 0 { -gap } else { gap };
            let mut transform = model.transform.clone();
            (0..3).for_each(|axis| transform.0[9 + axis] += shift[axis]);
            if side == 0 {
                let out = affine(&model.transform).matrix3.inverse() * (normal * found.report.pin_length * 0.5);
                let shown = half.parts.iter_mut().filter(|part| part.kind == PartKind::Negative && part.name == cutting.names[2]);
                for part in shown {
                    part.kind = PartKind::Normal;
                    (0..3).for_each(|axis| part.transform.0[9 + axis] += out[axis]);
                }
            }
            plate.placements.push(slicer_model::Placement { id: PlacementId(format!("half {side}")), object: half.id.clone(), transform, ..model.clone() });
            document.objects.insert(half.id.clone(), half);
        }
        let mut shapes = self.shapes;
        shapes.update(&document);
        let report = found.report;
        Some(Ready { commands: found.commands, pins: report.pins, is_too_large: report.is_too_large, plates_added: report.plates_added, shapes, document })
    }
}

fn plane_corners(bounds: Bounds, place: Place) -> [DVec3; 4] {
    let margin = (bounds.max - bounds.min).max_element() * 0.08;
    let (low, high) = (bounds.min - margin, bounds.max + margin);
    let (first, second) = ((place.axis + 1) % 3, (place.axis + 2) % 3);
    [(false, false), (true, false), (true, true), (false, true)].map(|(a, b)| {
        let mut point = axis_of(place.axis) * place.at;
        point[first] = if a { high[first] } else { low[first] };
        point[second] = if b { high[second] } else { low[second] };
        point
    })
}

fn contour(view: &PlateView, place: Place, eye: DVec3) -> Vec<([DVec3; 2], bool)> {
    const BUDGET: usize = 400_000;
    let mut lines = Vec::new();
    for piece in &view.pieces {
        let geometry = &piece.shape.geometry;
        let level = geometry.level_for(BUDGET / view.pieces.len().max(1));
        for triangle in 0..geometry.levels[level].regions.len() {
            let corners = geometry.corners(level, triangle).map(|corner| piece.transform.transform_point3(corner.as_dvec3()));
            let away = corners.map(|corner| corner[place.axis] - place.at);
            let crossing = |from: usize| {
                let to = (from + 1) % 3;
                ((away[from] < 0.0) != (away[to] < 0.0)).then(|| corners[from].lerp(corners[to], away[from] / (away[from] - away[to])))
            };
            let mut points = (0..3).filter_map(crossing);
            if let (Some(first), Some(second)) = (points.next(), points.next()) {
                let normal = (corners[1] - corners[0]).cross(corners[2] - corners[0]);
                lines.push(([first, second], normal.dot(eye - first) > 0.0));
            }
        }
    }
    lines
}

impl Shaping {
    pub fn describe(&self) -> String {
        let ready = self.ready.as_ref().map(|(_, ready)| ready.as_ref().map(|ready| (ready.pins, ready.is_too_large, ready.plates_added)));
        format!("{:?} face={} standing={:?} place={:?} ready={ready:?} apart={}", self.task, self.face.is_some(), self.standing.as_ref().map(|standing| (standing.bounds.max.z, standing.touching.len())), self.place, self.is_apart)
    }

    fn current(&self) -> Option<&Ready> {
        self.ready.as_ref().filter(|(place, _)| *place == self.place)?.1.as_ref()
    }

    fn is_refused(&self) -> bool {
        self.ready.as_ref().is_some_and(|(place, ready)| *place == self.place && ready.is_none())
    }
}

impl App {
    pub fn later<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static, then: impl FnOnce(&mut App, Option<T>) + Send + 'static) {
        let (sender, ctx) = (self.sender.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).ok();
            let _ = sender.send(Message::Then(Box::new(move |app: &mut App| then(app, done))));
            ctx.request_repaint();
        });
    }

    pub fn start_shaping(&mut self, item: usize, task: Task) {
        self.leave_painting();
        let tab = &self.tabs[self.active];
        let Some(placement) = tab.view().items.get(item).cloned() else { return };
        let Some(bounds) = tab.view().item_bounds(item) else { return };
        let Some(whole) = only_piece(self.document(), tab.plate, &placement) else { return };
        let name = whole.objects.keys().next().and_then(|object| tab.piece_name(self.document(), object)).unwrap_or_default();
        let middle = (bounds.min.z + bounds.max.z) / 2.0;
        self.gesture += 1;
        let shaping = Shaping {
            task,
            session: self.gesture,
            tab: tab.id.clone(),
            revision: self.editor().revision(),
            placement,
            name,
            label: tab.label(tab.plate),
            whole: Arc::new(whole),
            shapes: tab.shapes.clone(),
            bounds,
            camera_before: tab.camera,
            is_framed: false,
            face: None,
            standing: None,
            is_working: false,
            place: Place { axis: 2, at: middle, has_pins: true },
            grip: None,
            moved: Instant::now(),
            ready: None,
            is_apart: false,
            is_confirmed: false,
            contour: None,
        };
        self.shaping = Some(shaping);
        self.ui.close();
        (self.ui.drawer, self.ui.report, self.hover, self.preview) = (None, None, None, None);
        self.show_whole();
        self.tabs[self.active].item = Some(0);
    }

    fn show_in_place(&mut self, document: &Document, shapes: Shapes) {
        let machines = &self.machines;
        let tab = &mut self.tabs[self.active];
        tab.plates[tab.plate] = view_of(document, tab.plate, &shapes, machines);
        tab.shapes = shapes;
        tab.geometry_key += 1;
        self.forget_pictures();
    }

    fn show_whole(&mut self) {
        let Some(shaping) = &mut self.shaping else { return };
        shaping.is_apart = false;
        let (document, shapes) = (Arc::clone(&shaping.whole), shaping.shapes.clone());
        self.show_in_place(&document, shapes);
    }

    pub fn leave_shaping(&mut self) {
        let Some(shaping) = self.shaping.take() else { return };
        self.forget_pictures();
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == shaping.tab) {
            (tab.shapes, tab.camera, tab.seen) = (shaping.shapes, shaping.camera_before, None);
        }
        self.refresh_or_prepare();
    }

    pub fn shaping_screen(&mut self, ui: &mut Ui, rect: Rect, had_popup: bool) {
        let revision = self.editor().revision();
        let Some(shaping) = &mut self.shaping else { return };
        if shaping.revision != revision || shaping.tab != self.tabs[self.active].id {
            return self.leave_shaping();
        }
        let task = shaping.task;
        if !std::mem::replace(&mut shaping.is_framed, true) {
            let camera = &mut self.tabs[self.active].camera;
            camera.viewport = DVec2::new(f64::from(rect.width()), f64::from(rect.height()));
            let shift = if task == Task::Cut { 0.36 } else { 0.3 };
            camera.frame_points(&shaping.bounds.corners(), shift);
        }
        let pointer = ui.input(|input| input.pointer.latest_pos());
        let pixel = pointer.map(|at| DVec2::new(f64::from(at.x - rect.min.x), f64::from(at.y - rect.min.y)));
        if task == Task::Cut {
            self.drag_plane(ui, pixel);
        }
        self.canvas(ui, rect);
        let is_free = self.in_view && !ui.input(|input| input.key_down(egui::Key::Space));
        match task {
            Task::Lay => self.lay_overlay(ui, rect, pixel.filter(|_| is_free)),
            Task::Cut => self.cut_overlay(ui, rect),
        }
        self.notice_bubble(ui, rect);
        let back = Rect::from_min_size(pos2(rect.max.x - 116.0, rect.min.y + 12.0), vec2(102.0, 34.0));
        let is_escape = !had_popup && self.ui.popup.is_none() && ui.input(|input| input.key_pressed(egui::Key::Escape));
        if self.shaping.is_some() && (self.button(ui, back, "shape back", text("app.back"), false) || is_escape) {
            self.leave_shaping();
        }
    }

    fn face_at(&self, pixel: DVec2) -> Option<Face> {
        let tab = &self.tabs[self.active];
        let ray = tab.camera.ray(pixel);
        let hits = tab.view().pieces.iter().enumerate();
        let hits = hits.filter_map(|(piece, own)| Some((piece, own, own.shape.geometry.raycast(&own.transform, tab.camera.eye, ray, own.bounds())?)));
        let (piece, own, hit) = hits.min_by(|first, second| first.2.depth.total_cmp(&second.2.depth))?;
        Some(Face { piece, part: own.part, triangle: own.shape.geometry.triangle(hit.leaf) })
    }

    fn work_out_standing(&mut self) {
        let plate = self.tabs[self.active].plate;
        let Some(shaping) = self.shaping.as_mut().filter(|shaping| !shaping.is_working) else { return };
        let Some(face) = shaping.face.filter(|face| shaping.standing.as_ref().is_none_or(|standing| standing.face != *face)) else { return };
        shaping.is_working = true;
        let (session, document) = (shaping.session, Arc::clone(&shaping.whole));
        self.later(move || stand(&document, plate, face), move |app, standing| {
            let Some(shaping) = app.shaping.as_mut().filter(|shaping| shaping.session == session) else { return };
            shaping.is_working = false;
            match standing.flatten() {
                Some(standing) => shaping.standing = Some(standing),
                None => shaping.face = None,
            }
        });
    }

    fn lay_overlay(&mut self, ui: &mut Ui, rect: Rect, pixel: Option<DVec2>) {
        let theme = self.theme;
        theme.text(ui.painter(), rect.min + vec2(18.0, 16.0), Align2::LEFT_TOP, text("lay.title"), semibold(16.0), theme.text, rect.width() * 0.6);
        let is_turning = ui.input(|input| input.pointer.is_decidedly_dragging());
        let face = pixel.filter(|_| !is_turning).and_then(|pixel| self.face_at(pixel));
        if let Some(shaping) = &mut self.shaping {
            shaping.face = face;
        }
        self.work_out_standing();
        let Some(standing) = self.shaping.as_ref().and_then(|shaping| shaping.standing.as_ref()).filter(|_| face.is_some()) else { return };
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        let camera = self.tabs[self.active].camera;
        let mut mesh = egui::Mesh::default();
        let color = theme.accent.gamma_multiply(0.62);
        for corners in &standing.touching {
            let normal = (corners[1] - corners[0]).cross(corners[2] - corners[0]);
            let points = corners.map(|corner| camera.project(corner));
            if let ([Some(a), Some(b), Some(c)], true) = (points, normal.dot(camera.eye - corners[0]) > 0.0) {
                let start = mesh.vertices.len() as u32;
                [a, b, c].iter().for_each(|point| mesh.colored_vertex(rect.min + vec2(point.x as f32, point.y as f32), color));
                mesh.add_triangle(start, start + 1, start + 2);
            }
        }
        ui.painter().with_clip_rect(rect).add(Shape::mesh(mesh));
        let (change, bounds, command, is_current) = (standing.change, standing.bounds, standing.command.clone(), Some(standing.face) == face);
        let card = Rect::from_min_size(pos2(rect.max.x - 314.0, rect.min.y + 60.0), vec2(300.0, 300.0));
        theme.popup(ui.painter(), card);
        let picture = Rect::from_min_max(card.min + vec2(6.0, 6.0), card.max - vec2(6.0, 36.0));
        self.changed_picture(ui, picture, 20, bounds, false, change);
        theme.text(ui.painter(), pos2(card.center().x, card.max.y - 18.0), Align2::CENTER_CENTER, &fill("lay.height", &[("height", &millimeters(bounds.max.z))]), medium(14.0), theme.text, 280.0);
        if is_current && ui.input(|input| input.pointer.primary_clicked()) {
            self.leave_shaping();
            self.run(text("step.lay"), vec![command], None);
        }
    }

    pub fn changed_picture(&mut self, ui: &Ui, rect: Rect, place: usize, bounds: Bounds, shows_bed: bool, change: DAffine3) {
        let scale = f64::from(ui.ctx().pixels_per_point());
        let size = DVec2::new(f64::from(rect.width()) * scale, f64::from(rect.height()) * scale);
        let tab = &self.tabs[self.active];
        let bed = tab.view().bed;
        let whole = Bounds { min: DVec3::ZERO, max: DVec3::new(bed[0], bed[1], 1.0) }.union(bounds);
        let mut camera = Camera::new(whole, size);
        camera.look(66.0, 24.0, whole);
        camera.frame_points(&if shows_bed { whole } else { bounds }.corners(), if shows_bed { 0.04 } else { 0.22 });
        let (slot, budget) = (tab.plates.len() + 1 + place, if self.is_software() { 60_000 } else { 400_000 });
        let mut view = self.picture(tab.plate, &camera, [size.x.max(16.0) as u32, size.y.max(16.0) as u32], budget, false, None);
        let change = glam::Mat4::from(change.as_affine3a());
        view.items.iter_mut().for_each(|item| item.model = change * item.model);
        let texture = self.draw(slot, view);
        let whole = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
        ui.painter().add(egui::epaint::RectShape::filled(rect, 5.0, Color32::WHITE).with_texture(texture, whole));
    }

    fn is_on_plane(&self, pixel: DVec2) -> bool {
        let Some(shaping) = &self.shaping else { return false };
        let camera = &self.tabs[self.active].camera;
        let (ray, axis) = (camera.ray(pixel), shaping.place.axis);
        let depth = (shaping.place.at - camera.eye[axis]) / ray[axis];
        let point = camera.eye + ray * depth;
        let corners = plane_corners(shaping.bounds, shaping.place);
        depth.is_finite() && depth > 0.0 && (0..3).filter(|other| *other != axis).all(|other| (corners[0][other]..=corners[2][other]).contains(&point[other]))
    }

    fn drag_plane(&mut self, ui: &Ui, pixel: Option<DVec2>) {
        let (is_pressed, is_down, has_space) = ui.input(|input| (input.pointer.primary_pressed(), input.pointer.primary_down(), input.key_down(egui::Key::Space)));
        let Some(pixel) = pixel else { return };
        let is_over = self.in_view && !has_space && (self.is_on_plane(pixel) || self.face_at(pixel).is_some());
        if is_pressed && is_over && !self.ui.swallow {
            self.ui.swallow = true;
            if self.shaping.as_ref().is_some_and(|shaping| shaping.is_apart) {
                self.show_whole();
            }
            if let Some(shaping) = &mut self.shaping {
                shaping.grip = Some(Grip { from: pixel, at: shaping.place.at });
            }
        }
        let camera = self.tabs[self.active].camera;
        let Some(shaping) = &mut self.shaping else { return };
        if !is_down {
            shaping.grip = None;
        }
        if let Some(grip) = &shaping.grip {
            let (axis, middle) = (shaping.place.axis, shaping.bounds.center());
            let step = camera.units_per_pixel(camera.depth_of(middle)) * 40.0;
            let along = camera.project(middle + axis_of(axis) * step).zip(camera.project(middle)).map_or(DVec2::ZERO, |(end, start)| end - start);
            let moved = pixel - grip.from;
            let distance = if along.length() > 8.0 { moved.dot(along) / along.length_squared() * step } else { -moved.y * step / 40.0 };
            let margin = (shaping.bounds.max[axis] - shaping.bounds.min[axis]) * 0.01;
            let at = (grip.at + distance).clamp(shaping.bounds.min[axis] + margin, shaping.bounds.max[axis] - margin);
            if (at - shaping.place.at).abs() > 1e-6 {
                (shaping.place.at, shaping.moved) = (at, Instant::now());
            }
        }
        if shaping.grip.is_some() {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        } else if is_over && !is_down {
            ui.ctx().set_cursor_icon(CursorIcon::Grab);
        }
    }

    fn work_out_cut(&mut self, ctx: &egui::Context) {
        let Some(shaping) = &self.shaping else { return };
        if shaping.is_working || shaping.ready.as_ref().is_some_and(|(place, _)| *place == shaping.place) {
            return;
        }
        if shaping.grip.is_some() || shaping.moved.elapsed() < RESTED {
            return ctx.request_repaint_after(RESTED);
        }
        let piece = if shaping.name.is_empty() { text("cut.piece") } else { &shaping.name };
        let name = |key: &str| fill(key, &[("name", piece)]);
        let request = Request {
            document: self.document().clone(),
            whole: Arc::clone(&shaping.whole),
            plate: self.tabs[self.active].plate,
            placement: shaping.placement.clone(),
            machines: self.machines.clone(),
            shapes: shaping.shapes.clone(),
            bounds: shaping.bounds,
            place: shaping.place,
            names: [name("cut.first"), name("cut.second"), text("cut.pin").to_owned()],
            new_plate: fill("cut.plate", &[("label", &shaping.label)]),
        };
        let (session, place) = (shaping.session, shaping.place);
        if let Some(shaping) = &mut self.shaping {
            shaping.is_working = true;
        }
        self.later(move || request.cut(), move |app, ready| {
            let Some(shaping) = app.shaping.as_mut().filter(|shaping| shaping.session == session) else { return };
            shaping.is_working = false;
            shaping.ready = Some((place, ready.flatten()));
            shaping.is_confirmed &= shaping.current().is_some();
        });
    }

    fn cut_overlay(&mut self, ui: &mut Ui, rect: Rect) {
        self.work_out_cut(ui.ctx());
        let Some(shaping) = &self.shaping else { return };
        if shaping.is_confirmed && shaping.current().is_some() {
            return self.commit_cut();
        }
        if !shaping.is_apart
            && shaping.grip.is_none()
            && let Some(ready) = shaping.current()
        {
            let (document, shapes) = (ready.document.clone(), ready.shapes.clone());
            self.show_in_place(&document, shapes);
            if let Some(shaping) = &mut self.shaping {
                shaping.is_apart = true;
            }
            ui.ctx().request_repaint();
        }
        let camera = self.tabs[self.active].camera;
        let theme = self.theme;
        let Some(shaping) = &mut self.shaping else { return };
        let screen = |point: DVec3| camera.project(point).map(|point| rect.min + vec2(point.x as f32, point.y as f32));
        let painter = ui.painter().with_clip_rect(rect);
        let corners: Vec<Pos2> = plane_corners(shaping.bounds, shaping.place).into_iter().filter_map(screen).collect();
        if corners.len() == 4 {
            painter.add(Shape::convex_polygon(corners, theme.accent.gamma_multiply(0.14), Stroke::new(1.5, theme.accent)));
        }
        if !shaping.is_apart {
            if shaping.contour.as_ref().is_none_or(|(place, _)| *place != shaping.place) {
                let tab = &self.tabs[self.active];
                shaping.contour = Some((shaping.place, contour(tab.view(), shaping.place, camera.eye)));
            }
            for (ends, is_front) in shaping.contour.iter().flat_map(|(_, lines)| lines) {
                if let (Some(first), Some(second)) = (screen(ends[0]), screen(ends[1])) {
                    painter.line_segment([first, second], Stroke::new(if *is_front { 2.5 } else { 1.0 }, theme.accent.gamma_multiply(if *is_front { 1.0 } else { 0.3 })));
                }
            }
        }
        self.cut_card(ui, rect);
    }

    fn cut_card(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme;
        let Some(shaping) = &self.shaping else { return };
        let (place, bounds, is_confirmed, is_refused) = (shaping.place, shaping.bounds, shaping.is_confirmed, shaping.is_refused());
        let title = if shaping.name.is_empty() { text("cut.open").to_owned() } else { fill("cut.title", &[("name", &shaping.name)]) };
        let trouble = shaping.current().and_then(|ready| {
            if ready.is_too_large {
                Some(text("cut.too_large"))
            } else {
                (place.has_pins && ready.pins == 0).then(|| text("cut.no_pins"))
            }
        });
        theme.text(ui.painter(), rect.min + vec2(18.0, 16.0), Align2::LEFT_TOP, &title, semibold(16.0), theme.text, rect.width() * 0.5);
        let card = Rect::from_min_size(pos2(rect.max.x - CARD - 14.0, rect.min.y + 60.0), vec2(CARD, 238.0));
        theme.popup(ui.painter(), card);
        self.cover(ui, card, "cut card");
        let mut wanted = place;
        for (at, axis) in [2, 0, 1].into_iter().enumerate() {
            let tile = Rect::from_min_size(card.min + vec2(14.0 + at as f32 * 82.0, 14.0), vec2(76.0, 66.0));
            let response = self.click(ui, tile, format!("cut axis {axis}"));
            let is_chosen = place.axis == axis;
            let edge = if is_chosen { Stroke::new(2.0, theme.accent) } else { Stroke::new(1.0, theme.line) };
            ui.painter().rect(tile, 6.0, if response.hovered() { theme.hover } else { theme.panel }, edge, StrokeKind::Inside);
            direction_mark(ui, theme, tile.center(), axis);
            if response.clicked() && !is_chosen {
                (wanted.axis, wanted.at) = (axis, bounds.center()[axis]);
            }
        }
        let size = |from: f64, to: f64| format!("{:.0}", (to - from).abs());
        let words = fill("cut.sizes", &[("first", &size(bounds.min[place.axis], place.at)), ("second", &size(place.at, bounds.max[place.axis]))]);
        theme.text(ui.painter(), card.min + vec2(16.0, 104.0), Align2::LEFT_CENTER, &words, medium(14.0), theme.text, CARD - 30.0);
        let row = Rect::from_min_size(card.min + vec2(8.0, 120.0), vec2(CARD - 16.0, 34.0));
        let response = self.click(ui, row, "cut pins");
        if response.hovered() {
            ui.painter().rect_filled(row, 4.0, theme.hover);
        }
        theme.text(ui.painter(), row.left_center() + vec2(8.0, 0.0), Align2::LEFT_CENTER, text("cut.pins"), medium(14.0), theme.text, 180.0);
        theme.switch(ui.painter(), row.right_center() - vec2(28.0, 0.0), place.has_pins, true);
        if response.clicked() {
            wanted.has_pins = !place.has_pins;
        }
        if let Some(trouble) = trouble {
            theme.text(ui.painter(), card.min + vec2(16.0, 168.0), Align2::LEFT_CENTER, trouble, regular(13.0), theme.warning, CARD - 28.0);
        }
        let button = Rect::from_min_max(pos2(card.min.x + 14.0, card.max.y - 52.0), card.max - vec2(14.0, 14.0));
        if is_confirmed || is_refused {
            self.control(ui, button, "cut confirm", false, CursorIcon::Default);
            ui.painter().rect_filled(button, 4.0, theme.pressed);
            let words = if is_confirmed { text("cut.working") } else { text("cut.open") };
            theme.text(ui.painter(), button.center(), Align2::CENTER_CENTER, words, semibold(14.0), theme.muted, button.width());
        } else if self.button(ui, button, "cut confirm", text("cut.open"), true)
            && let Some(shaping) = &mut self.shaping
        {
            shaping.is_confirmed = true;
            ui.ctx().request_repaint();
        }
        if wanted != place {
            self.show_whole();
            if let Some(shaping) = &mut self.shaping {
                (shaping.place, shaping.is_confirmed) = (wanted, false);
            }
            ui.ctx().request_repaint();
        }
    }

    fn commit_cut(&mut self) {
        let Some((_, Some(ready))) = self.shaping.as_mut().and_then(|shaping| shaping.ready.take()) else { return };
        self.leave_shaping();
        if self.document().objects.len() == 1 {
            self.tabs[self.active].shapes = ready.shapes;
        }
        let source = self.file().source();
        let attached = self.document().objects.values().filter(|object| source.as_ref().is_some_and(|source| !source.attachments(object).is_empty()));
        let attached: Vec<_> = attached.map(|object| object.id.clone()).collect();
        if self.run(text("step.cut"), ready.commands, None) {
            self.tabs[self.active].show_if_hidden();
            if attached.iter().any(|object| !self.document().objects.contains_key(object)) {
                self.ui.notice = Some(text("cut.heights_left").to_owned());
            } else if ready.plates_added > 0 {
                self.ui.notice = Some(text("cut.other_plate").to_owned());
            }
        }
    }
}

fn direction_mark(ui: &Ui, theme: Theme, center: Pos2, axis: usize) {
    let at = |x: f32, y: f32, z: f32| center + vec2((x - y) * 15.0, (x + y) * 7.5 - z * 17.0);
    let line = |from: Pos2, to: Pos2| {
        ui.painter().line_segment([from, to], Stroke::new(1.2, theme.muted));
    };
    let sides = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)];
    for (index, (x, y)) in sides.iter().enumerate() {
        let (next_x, next_y) = sides[(index + 1) % 4];
        line(at(*x, *y, -1.0), at(next_x, next_y, -1.0));
        line(at(*x, *y, 1.0), at(next_x, next_y, 1.0));
        line(at(*x, *y, -1.0), at(*x, *y, 1.0));
    }
    let plane = sides.map(|(a, b)| match axis {
        2 => at(a * 1.2, b * 1.2, 0.0),
        0 => at(0.0, a * 1.2, b * 1.2),
        _ => at(a * 1.2, 0.0, b * 1.2),
    });
    ui.painter().add(Shape::convex_polygon(plane.to_vec(), theme.accent.gamma_multiply(0.5), Stroke::new(1.5, theme.accent)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use slicer_editor::{Batch, Editor, Origin};

    #[test]
    fn the_picture_of_a_laid_piece_is_what_the_click_does() {
        let sample = crate::edits::tests::sample();
        let plate = sample.plates.iter().position(|plate| !plate.placements.is_empty()).expect("a piece");
        let placement = sample.plates[plate].placements[0].id.clone();
        let whole = only_piece(&sample, plate, &placement).expect("the piece");
        let part = whole.objects.values().next().expect("an object").parts.iter().position(|part| part.kind == PartKind::Normal).expect("a part");
        let count = whole.objects.values().next().expect("an object").parts[part].mesh.triangles.len();
        for triangle in (0..count).step_by((count / 9).max(1)) {
            let Some(standing) = stand(&whole, plate, Face { piece: 0, part, triangle }) else { continue };
            assert!(!standing.touching.is_empty() && standing.bounds.min.z.abs() < 1e-9);
            let mut editor = Editor::new(sample.clone());
            editor.run(Batch::new(Origin::Person, "lay", vec![standing.command.clone()])).expect("laid");
            let height = |document: &Document| {
                let mut shapes = Shapes::default();
                shapes.update(document);
                let view = view_of(document, plate, &shapes, &[]);
                view.item_bounds(0).map(|bounds| bounds.max.z - bounds.min.z).expect("a size")
            };
            let laid = height(&only_piece(editor.document(), plate, &placement).expect("still there"));
            assert!((laid - standing.bounds.max.z).abs() < 0.01, "{laid} {}", standing.bounds.max.z);
        }
    }
}
