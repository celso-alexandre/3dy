use std::collections::HashSet;
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, Pos2, Rect, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use glam::{DAffine3, DVec2, DVec3};
use slicer_editor::{Command, StepId};
use slicer_model::{ColorId, ObjectId, PlacementId, PlateId, Transform};
use slicer_paint::{Found, Shades, Spot, Stop, main_shade};
use slicer_view::camera::{Bounds, Camera};
use slicer_view::geometry::Geometry;
use slicer_view::scene::rgb;

use crate::app::{App, Message};
use crate::canvas::{Kit, Look, Move, Outcome, Placed, Review, Same, Sticker, Taken, Work, inside, perform, review};
use crate::color::{self, FILAMENTS, Rgb};
use crate::workbench::Popup;
use crate::edits;
use crate::gpu::{Canvas, PALETTE};
use crate::text::{count, fill, text};
use crate::theme::{Icon, Theme, medium, semibold};

const BRUSH: f64 = 9.0;
const REPAIR_BRUSH: f64 = 13.0;
const LEAST_REPAIR: f64 = 0.9;
const SMALLEST_PART: f64 = 26.0;
const LARGEST_PART: f64 = 420.0;
const SAME_PLACE: f64 = 7.0;
const CLEANING_ROUNDS: u8 = 3;
const ROLL_COLORS: usize = slicer_package::paint::MAXIMUM_STATE as usize - 16;
const SHELF: f32 = 138.0;
const MOST_LOOKS: usize = 6;
const MOST_COUNTED: usize = 99;
const MOST_RINGS: usize = 80;
const CALM: Duration = Duration::from_millis(900);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hand {
    Roll(usize),
    Sticker(Sticker),
    Smooth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    Specks,
    Thin,
    Patches,
    Inside,
}

struct Offer {
    part: usize,
    taken: Taken,
}

#[derive(Clone)]
enum Act {
    Fill { stop: Arc<Stop>, clicked: u32 },
    Stroke { points: Vec<(u32, [f32; 3])>, radius: f32 },
    Repair { points: Vec<(u32, [f32; 3])>, radius: f32 },
    Changes(Arc<Vec<(u32, Shades)>>),
    Erase,
    Stick(Move),
}

#[derive(Clone)]
struct Task {
    part: usize,
    act: Act,
    slots: [Option<usize>; 2],
    gesture: u64,
    step: &'static str,
}

impl Task {
    fn can_be_redone(&self) -> bool {
        matches!(self.act, Act::Fill { .. } | Act::Stroke { .. } | Act::Repair { .. })
    }
}

struct Running {
    task: Task,
    gesture: u64,
    before: Vec<Command>,
    step: &'static str,
    part: usize,
    based_on: Arc<slicer_model::PartPaint>,
}

struct Part {
    index: usize,
    transform: DAffine3,
    bounds: Bounds,
    geometry: Arc<Geometry>,
    mesh: Arc<slicer_model::Mesh>,
    kit: Option<Arc<Kit>>,
    look: Option<Look>,
    review: Option<Review>,
    is_shown: Option<Arc<Vec<u32>>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Grip {
    Paint,
    New,
    Both,
    Partner,
}

struct Press {
    part: usize,
    grip: Grip,
    points: Vec<(u32, [f32; 3])>,
    trail: Vec<DVec2>,
    radius: f32,
    brush: f64,
    gesture: u64,
}

struct Click {
    part: usize,
    face: u32,
    at: DVec2,
    stops: Vec<Arc<Stop>>,
    stop: usize,
    slot: usize,
    gesture: u64,
}

struct Trail {
    gesture: u64,
    pixels: Vec<DVec2>,
    brush: f32,
    color: Color32,
}

struct Early {
    camera: Camera,
    hand: Option<Hand>,
    trail: Vec<DVec2>,
    travel: f32,
    gesture: u64,
    point: DVec3,
}

struct Cleaning {
    gesture: u64,
    rounds: u8,
}

type Filling = (usize, Arc<Stop>, usize, u32);

#[derive(Clone, Copy, PartialEq)]
struct PreviewKey {
    part: usize,
    face: u32,
    center: [f32; 3],
    kind: Sticker,
    slots: [Option<usize>; 2],
    size: f32,
    is_partner: bool,
    revision: u64,
}

#[derive(Default)]
struct Preview {
    wanted: Option<PreviewKey>,
    asked: Option<PreviewKey>,
    ready: Option<(PreviewKey, Arc<Vec<u32>>)>,
}

impl Preview {
    fn shown(&self) -> Option<(usize, &Arc<Vec<u32>>)> {
        self.ready.as_ref().filter(|(key, _)| self.wanted == Some(*key)).map(|(key, packed)| (key.part, packed))
    }
}

#[derive(Clone, PartialEq)]
struct MarksKey {
    lit: Option<Filling>,
    filling: Vec<Filling>,
    shown: Option<Shown>,
    revision: u64,
}

pub enum Done {
    Opened { part: usize, kit: Arc<Kit>, look: Look },
    Looked { part: usize, look: Look },
    Worked(Outcome),
    Reviewed { part: usize, review: Review },
    Failed,
}

pub struct Painting {
    session: u64,
    tab: String,
    plate: PlateId,
    placement: PlacementId,
    object: ObjectId,
    placed_as: Transform,
    name: String,
    scale: f32,
    parts: Vec<Part>,
    camera_before: Camera,
    bounds: Bounds,
    is_framed: bool,
    item_before: Option<usize>,
    opened_at: Option<StepId>,
    hand: Option<Hand>,
    press: Option<Press>,
    click: Option<Click>,
    sticker: Option<(usize, Placed)>,
    leftovers: Vec<Found>,
    offer: Option<Offer>,
    asks_partner: bool,
    sizes: [f32; 3],
    sticker_slots: [Option<usize>; 3],
    lit: Option<Filling>,
    over: bool,
    pointer: Option<DVec2>,
    preview: Preview,
    base: Option<(u64, usize, Look)>,
    known: VecDeque<(usize, Look)>,
    queue: VecDeque<Task>,
    running: Option<Running>,
    is_leaving: bool,
    early_press: Option<Early>,
    early: Vec<Early>,
    cleaning: Option<Cleaning>,
    is_reading: bool,
    is_reviewing: bool,
    left_stains: Vec<(usize, HashSet<u32>)>,
    trails: Vec<Trail>,
    shown: Option<Shown>,
    patch: usize,
    patch_face: Option<(usize, u32)>,
    turns_next: Option<u64>,
    changed_at: Instant,
    revision: u64,
    marks: Vec<u32>,
    marks_key: Option<MarksKey>,
    drawn: Option<(Canvas, egui::TextureId)>,
    outlined: Option<Canvas>,
    rings: Option<(glam::DMat4, Option<Shown>, u64, Vec<DVec2>)>,
}

struct Touch {
    part: usize,
    face: u32,
    local: [f32; 3],
    point: DVec3,
}

fn sticker_at(kind: Sticker) -> usize {
    match kind {
        Sticker::Eyes => 0,
        Sticker::Mouth => 1,
        Sticker::Cheeks => 2,
    }
}

fn sticker_name(kind: Sticker) -> &'static str {
    match kind {
        Sticker::Eyes => text("paint.eyes"),
        Sticker::Mouth => text("paint.mouth"),
        Sticker::Cheeks => text("paint.cheeks"),
    }
}

fn brightness([red, green, blue]: Rgb) -> u32 {
    u32::from(red) * 3 + u32::from(green) * 6 + u32::from(blue)
}

fn millimeters(value: f32) -> String {
    slicer_language::decimal(&format!("{value:.1}"))
}

fn away(first: [f32; 3], second: [f32; 3]) -> f32 {
    (0..3).map(|axis| (first[axis] - second[axis]).powi(2)).sum::<f32>().sqrt()
}

impl Painting {
    pub fn held_at(&self) -> Option<DVec2> {
        self.press.as_ref()?.trail.last().copied()
    }

    pub fn is_working(&self) -> bool {
        self.running.is_some() || !self.queue.is_empty() || !self.early.is_empty()
    }

    pub fn is_leaving(&self) -> bool {
        self.is_leaving
    }

    pub fn center(&self) -> DVec3 {
        self.bounds.center()
    }

    pub fn is_over(&self) -> bool {
        self.over
    }

    fn is_ready(&self) -> bool {
        self.parts.iter().all(|part| part.kit.is_some() && part.look.is_some())
    }

    fn surface(&self, camera: &Camera, pixel: DVec2) -> Option<DVec3> {
        let ray = camera.ray(pixel);
        let depths = self.parts.iter().filter_map(|part| Some(part.geometry.raycast(&part.transform, camera.eye, ray, part.bounds)?.depth));
        Some(camera.eye + ray * depths.min_by(f64::total_cmp)?)
    }

    fn touch(&self, camera: &Camera, pixel: DVec2) -> Option<Touch> {
        let ray = camera.ray(pixel);
        let hits = self.parts.iter().enumerate().filter_map(|(at, part)| Some((at, part.geometry.raycast(&part.transform, camera.eye, ray, part.bounds)?)));
        let (at, hit) = hits.min_by(|first, second| first.1.depth.total_cmp(&second.1.depth))?;
        let point = camera.eye + ray * hit.depth;
        let part = &self.parts[at];
        let local = part.transform.inverse().transform_point3(point).as_vec3().to_array();
        let face = part.kit.as_ref()?.face(part.geometry.triangle(hit.leaf), local)?;
        Some(Touch { part: at, face, local, point })
    }

    fn per_pixel(&self, camera: &Camera, point: DVec3) -> f64 {
        camera.units_per_pixel(camera.depth_of(point)) / f64::from(self.scale)
    }

    fn brush(&self, camera: &Camera, point: DVec3) -> f64 {
        let per_pixel = self.per_pixel(camera, point) * f64::from(self.scale);
        if self.hand == Some(Hand::Smooth) { REPAIR_BRUSH.max(LEAST_REPAIR / per_pixel) } else { BRUSH }
    }

    fn natural_part(&self, touch: &Touch, per_pixel: f64) -> Option<(u32, Arc<Stop>)> {
        let kit = self.parts[touch.part].kit.as_ref()?;
        let square = |pixels: f64| (pixels * per_pixel).powi(2) as f32;
        let node = kit.parts().natural(touch.face as usize, square(SMALLEST_PART)..=square(LARGEST_PART))?;
        Some((node, Arc::new(Stop { nodes: vec![node], area: kit.parts().areas[node as usize] })))
    }

    fn project(&self, camera: &Camera, part: usize, center: [f32; 3], face: u32) -> Option<DVec2> {
        let part = &self.parts[part];
        let normal = glam::Vec3::from(*part.kit.as_ref()?.surface().normals.get(face as usize)?).as_dvec3();
        let point = part.transform.transform_point3(glam::Vec3::from(center).as_dvec3());
        let is_facing = part.transform.transform_vector3(normal).dot(camera.eye - point) > 0.0;
        camera.project(point).filter(|_| is_facing)
    }

    fn is_visible(&self, camera: &Camera, part: usize, center: [f32; 3], pixel: DVec2) -> bool {
        let point = self.parts[part].transform.transform_point3(glam::Vec3::from(center).as_dvec3());
        let slack = 12.0 * camera.units_per_pixel(camera.depth_of(point));
        self.touch(camera, pixel).is_some_and(|touch| (touch.point - point).length() < slack)
    }

    fn rings(&mut self, camera: &Camera) -> Vec<DVec2> {
        let place = camera.view_projection();
        if let Some((known, shown, revision, rings)) = &self.rings
            && (*known, *shown, *revision) == (place, self.shown, self.revision)
        {
            return rings.clone();
        }
        let sticker = self.sticker.as_ref().map_or(0, |(part, _)| *part);
        let patch = self.patch_spot().filter(|_| self.shown == Some(Shown::Patches));
        let shown = self.shown.filter(|shown| *shown != Shown::Patches).into_iter().flat_map(|shown| self.found(shown)).chain(self.leftovers.iter().map(|found| (sticker, found)));
        let shown = patch.into_iter().chain(shown.map(|(part, found)| (part, found.face, found.center)));
        let rings: Vec<DVec2> = shown
            .take(MOST_RINGS)
            .filter_map(|(part, face, center)| {
                let pixel = self.project(camera, part, center, face)?;
                self.is_visible(camera, part, center, pixel).then_some(pixel)
            })
            .collect();
        self.rings = Some((place, self.shown, self.revision, rings.clone()));
        rings
    }

    fn found(&self, shown: Shown) -> impl Iterator<Item = (usize, &Found)> {
        let of = move |review: &'_ Review| -> std::ops::Range<usize> {
            0..match shown {
                Shown::Specks => review.specks.len(),
                Shown::Thin => review.thin.len(),
                Shown::Patches => review.patches.len(),
                Shown::Inside => 0,
            }
        };
        self.parts.iter().enumerate().flat_map(move |(at, part)| {
            let review = part.review.as_ref();
            let range = review.map_or(0..0, of);
            range.filter_map(move |index| Some((at, match shown {
                Shown::Specks => &review?.specks[index],
                Shown::Thin => &review?.thin[index],
                Shown::Patches => &review?.patches[index].0,
                Shown::Inside => return None,
            })))
        })
    }

    fn current_patch(&self) -> Option<(usize, &Found, &Arc<Vec<(u32, Shades)>>)> {
        let all = || self.parts.iter().enumerate().flat_map(|(at, part)| part.review.iter().flat_map(move |review| review.patches.iter().map(move |(found, changes)| (at, found, changes))));
        all().nth(self.patch % all().count().max(1))
    }

    fn patch_spot(&self) -> Option<(usize, u32, [f32; 3])> {
        let (at, found, changes) = self.current_patch()?;
        let surface = self.parts[at].kit.as_ref()?.surface();
        let distance = |face: &u32| surface.centers.get(*face as usize).map_or(f32::INFINITY, |center| away(*center, found.center));
        let chosen = self.patch_face.filter(|(patch, face)| *patch == self.patch && changes.iter().any(|(own, _)| own == face)).map(|(_, face)| face);
        let nearest = || changes.iter().map(|(face, _)| *face).min_by(|a, b| distance(a).total_cmp(&distance(b)));
        let face = chosen.or_else(nearest)?;
        Some((at, face, *surface.centers.get(face as usize)?))
    }

    fn changes(&self, shown: Shown) -> Vec<(usize, Arc<Vec<(u32, Shades)>>)> {
        if shown == Shown::Inside {
            return self.offer.iter().map(|offer| (offer.part, Arc::clone(&offer.taken.changes))).collect();
        }
        if shown == Shown::Patches {
            let reviews = self.parts.iter().enumerate().filter_map(|(at, part)| Some((at, part.review.as_ref()?)));
            return reviews.flat_map(|(at, review)| review.patches.iter().map(move |(_, changes)| (at, Arc::clone(changes)))).collect();
        }
        let of = |review: &Review| Arc::clone(if shown == Shown::Specks { &review.changes } else { &review.wider });
        let all = self.parts.iter().enumerate().filter_map(|(at, part)| Some((at, of(part.review.as_ref()?))));
        all.filter(|(_, changes)| !changes.is_empty()).collect()
    }

    fn key(&self) -> MarksKey {
        let filling = self.queue.iter().filter_map(|task| match &task.act {
            Act::Fill { stop, clicked } => Some((task.part, Arc::clone(stop), task.slots[0]?, *clicked)),
            _ => None,
        });
        let click = self.click.as_ref().filter(|click| self.running.as_ref().is_some_and(|running| running.gesture == click.gesture));
        let current = click.map(|click| (click.part, Arc::clone(&click.stops[click.stop]), click.slot, click.face));
        MarksKey { lit: self.lit.clone(), filling: current.into_iter().chain(filling).collect(), shown: self.shown, revision: self.revision }
    }

    fn mark(&mut self) -> bool {
        const LIT: u32 = 1;
        const OUTLINED: u32 = 5;
        const FULL: u32 = 4;
        let key = self.key();
        if self.marks_key.as_ref() == Some(&key) {
            return false;
        }
        let starts = self.starts();
        let total = starts.last().map_or(0, |start| *start as usize) + self.parts.last().and_then(|part| part.kit.as_ref()).map_or(0, |kit| kit.surface().owners.len());
        self.marks.clear();
        self.marks.extend(&starts);
        self.marks.resize(total, 0);
        let mut set = |part: usize, stop: &Stop, slot: usize, clicked: u32, kind: u32| {
            let (Some(kit), Some(look)) = (&self.parts[part].kit, &self.parts[part].look) else { return };
            let open = look.open_to(kit, clicked);
            let (start, value) = (starts[part] as usize, kind | ((ROLL_COLORS + slot) as u32) << 8);
            kit.parts().reached(stop).filter(|face| open[**face as usize] != 0).for_each(|face| self.marks[start + *face as usize] = value);
        };
        for (part, stop, slot, clicked) in &key.filling {
            set(*part, stop, *slot, *clicked, FULL);
        }
        if let Some((part, stop, slot, clicked)) = &key.lit {
            set(*part, stop, *slot, *clicked, LIT);
        }
        if let Some(shown) = key.shown {
            for (part, changes) in self.changes(shown) {
                for (face, shades) in changes.iter() {
                    self.marks[starts[part] as usize + *face as usize] = OUTLINED | u32::from(main_shade(shades)) << 8;
                }
            }
        }
        self.marks_key = Some(key);
        true
    }

    fn starts(&self) -> Vec<u32> {
        let mut next = self.parts.len();
        let mut starts = Vec::with_capacity(next);
        for part in &self.parts {
            starts.push(next as u32);
            next += part.kit.as_ref().map_or(0, |kit| kit.surface().owners.len());
        }
        starts
    }

    fn forget(&mut self) {
        (self.click, self.sticker, self.base, self.shown, self.offer) = (None, None, None, None, None);
        self.leftovers.clear();
        self.trails.clear();
        self.queue.clear();
        self.early.clear();
        self.early_press = None;
        self.cleaning = None;
        self.asks_partner = false;
        self.lit = None;
    }

    fn set_look(&mut self, at: usize, look: Look) {
        let part = &mut self.parts[at];
        if let Some(old) = part.look.replace(look) {
            self.known.push_back((at, old));
            if self.known.len() > MOST_LOOKS {
                self.known.pop_front();
            }
        }
        part.review = None;
        (self.shown, self.offer) = (None, None);
        self.changed_at = Instant::now();
        self.revision += 1;
    }

    pub fn describe(&self) -> String {
        let found = |shown| self.found(shown).count();
        let click = self.click.as_ref().map(|click| (click.stop + 1, click.stops.len()));
        format!(
            "ready={} busy={} hand={:?} click={click:?} lit={} patches={} specks={} thin={} reviewed={} shown={:?} sticker={:?} leftovers={} partner={}",
            self.is_ready(),
            self.running.is_some() || !self.queue.is_empty() || self.is_reading,
            self.hand,
            self.lit.is_some(),
            found(Shown::Patches),
            found(Shown::Specks),
            found(Shown::Thin),
            self.parts.iter().all(|part| part.review.is_some()),
            self.shown,
            self.sticker.as_ref().map(|(_, placed)| (placed.kind, placed.size * self.scale)),
            self.leftovers.len(),
            self.asks_partner,
        )
    }
}

impl App {
    fn paint_in_background(&self, work: impl FnOnce() -> Done + Send + 'static) {
        let Some(painting) = &self.painting else { return };
        let (session, sender, ctx) = (painting.session, self.sender.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let done = catch_unwind(AssertUnwindSafe(work)).unwrap_or(Done::Failed);
            let _ = sender.send(Message::Painting(session, Box::new(done)));
            ctx.request_repaint();
        });
    }

    pub fn open_painting(&mut self, item: usize) {
        let tab = &self.tabs[self.active];
        let (view, document) = (tab.view(), self.document());
        let Some(placement) = document.plates.get(tab.plate).and_then(|plate| plate.placements.iter().find(|placement| placement.id == view.items[item])) else { return };
        let Some(object) = document.objects.get(&placement.object) else { return };
        let Some(bounds) = view.item_bounds(item) else { return };
        let pieces = view.pieces.iter().filter(|piece| piece.item == item);
        let parts: Vec<Part> = pieces
            .filter_map(|piece| {
                let part = object.parts.get(piece.part)?;
                Some(Part {
                    index: piece.part,
                    transform: piece.transform,
                    bounds: piece.bounds(),
                    geometry: Arc::clone(&piece.shape.geometry),
                    mesh: Arc::clone(&part.mesh),
                    kit: None,
                    look: None,
                    review: None,
                    is_shown: None,
                })
            })
            .collect();
        let Some(first) = parts.first() else { return };
        let scale = first.transform.matrix3.determinant().abs().cbrt() as f32;
        let height = (bounds.max.z - bounds.min.z) as f32;
        let eye = ((height * 0.1).clamp(1.6, 8.0) * 2.0).round() / 2.0;
        let session = self.gesture + 1;
        let painting = Painting {
            session,
            tab: tab.id.clone(),
            plate: document.plates[tab.plate].id.clone(),
            placement: placement.id.clone(),
            object: placement.object.clone(),
            placed_as: placement.transform.clone(),
            name: tab.piece_name(document, &placement.object).unwrap_or_default(),
            scale: if scale > 0.0 { scale } else { 1.0 },
            parts,
            camera_before: tab.camera,
            bounds,
            is_framed: false,
            item_before: tab.item,
            opened_at: self.editor().undo_steps().next().map(|step| step.id),
            hand: None,
            press: None,
            click: None,
            sticker: None,
            patch: 0,
            patch_face: None,
            turns_next: None,
            leftovers: Vec::new(),
            offer: None,
            asks_partner: false,
            sizes: [eye, eye * 1.5, eye * 1.2],
            sticker_slots: [None; 3],
            lit: None,
            over: false,
            pointer: None,
            preview: Preview::default(),
            base: None,
            known: VecDeque::new(),
            queue: VecDeque::new(),
            running: None,
            is_leaving: false,
            early_press: None,
            early: Vec::new(),
            cleaning: None,
            is_reading: true,
            is_reviewing: false,
            left_stains: self.left_stains.get(&(tab.id.clone(), placement.object.clone())).cloned().unwrap_or_default(),
            trails: Vec::new(),
            shown: None,
            changed_at: Instant::now(),
            revision: 0,
            marks: Vec::new(),
            marks_key: None,
            drawn: None,
            outlined: None,
            rings: None,
        };
        let jobs: Vec<_> = painting
            .parts
            .iter()
            .enumerate()
            .map(|(at, part)| {
                let source = &object.parts[part.index];
                let base = source.color.filter(|color| color.0 != 0).unwrap_or(object.color).0;
                let up = part.transform.matrix3.inverse().mul_vec3(DVec3::Z).normalize_or(DVec3::Z).as_vec3().to_array();
                (at, Arc::clone(&part.mesh), Arc::clone(&source.paint), base, Same::new(base, &placement.color_map), up)
            })
            .collect();
        self.gesture = session;
        let scale = painting.scale;
        self.painting = Some(painting);
        self.ui.close();
        self.ui.drawer = None;
        self.hover = None;
        self.preview = None;
        let tab = &mut self.tabs[self.active];
        (tab.only, tab.item) = (Some(item), Some(item));
        for (part, mesh, paint, base, same, up) in jobs {
            self.paint_in_background(move || {
                let kit = Kit::new(&mesh, &paint, &same).with_details(scale).standing(up);
                let look = Look::read(&kit, paint, base, same);
                Done::Opened { part, kit: Arc::new(kit), look }
            });
        }
    }

    pub fn frame_painting(&mut self) {
        let Some(painting) = self.painting.as_mut().filter(|painting| !painting.is_framed) else { return };
        painting.is_framed = true;
        const MOST_POINTS: usize = 4_000;
        let points: Vec<DVec3> = painting
            .parts
            .iter()
            .flat_map(|part| {
                let every = (part.geometry.positions.len() / MOST_POINTS).max(1);
                part.geometry.positions.iter().step_by(every).map(|point| part.transform.transform_point3(glam::Vec3::from(*point).as_dvec3()))
            })
            .collect();
        let camera = &mut self.tabs[self.active].camera;
        camera.look(76.0, 14.0, painting.bounds);
        camera.frame_points(&points, 0.04);
    }

    pub fn leave_painting(&mut self) {
        self.leave_shaping();
        self.finish_painting();
        let Some(painting) = self.painting.take() else { return };
        self.renderer.clear_canvas();
        self.forget_pictures();
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == painting.tab) {
            (tab.only, tab.item, tab.camera) = (None, painting.item_before, painting.camera_before);
        }
        self.refresh_or_prepare();
        self.note_steps();
    }

    fn rolls_of(&self, plate: usize) -> Vec<Rgb> {
        self.document().plates.get(plate).map(|plate| plate.settings.palette.iter().map(|slot| rgb(slot.color)).collect()).unwrap_or_default()
    }

    fn paint_places(&self) -> Vec<Option<usize>> {
        const USUAL: usize = 4;
        let tab = &self.tabs[self.active];
        let (view, loaded) = (tab.view(), self.rolls_of(tab.plate).len());
        let mut fresh = view.rolls.len()..loaded;
        let mut places: Vec<Option<usize>> = view.places.iter().map(|place| place.slot.filter(|slot| *slot < loaded).or_else(|| fresh.next())).collect();
        places.extend(fresh.map(Some));
        if places.len() < USUAL && !places.contains(&None) {
            places.push(None);
        }
        places
    }

    pub fn color_grid(&mut self, ctx: &egui::Context, screen: Rect, at: Pos2) -> Option<Rgb> {
        const ACROSS: usize = 9;
        const STEP: f32 = 34.0;
        let size = vec2(ACROSS as f32 * STEP + 16.0, FILAMENTS.len().div_ceil(ACROSS) as f32 * STEP + 44.0);
        let (mut chosen, mut named) = (None, None);
        self.popup_frame(ctx, screen, at - vec2(0.0, size.y), size, |app, ui, rect| {
            for (index, (_, rgb)) in FILAMENTS.iter().enumerate() {
                let center = rect.min + vec2(8.0 + STEP * ((index % ACROSS) as f32 + 0.5), 8.0 + STEP * ((index / ACROSS) as f32 + 0.5));
                let response = app.click(ui, Rect::from_center_size(center, vec2(STEP, STEP)), format!("paint color {}", index + 1));
                app.theme.swatch(ui.painter(), center, 11.0, *rgb);
                if response.hovered() {
                    ui.painter().circle_stroke(center, 14.5, Stroke::new(2.0, app.theme.accent));
                    named = Some(*rgb);
                }
                if response.clicked() {
                    chosen = Some(*rgb);
                }
            }
            let label = named.map_or("", color::name);
            app.theme.text(ui.painter(), pos2(rect.center().x, rect.max.y - 18.0), Align2::CENTER_CENTER, label, medium(13.0), app.theme.text, size.x);
        });
        chosen
    }

    pub fn paint_roll_popup(&mut self, ctx: &egui::Context, screen: Rect, at: Pos2, place: usize) -> bool {
        let chosen = self.color_grid(ctx, screen, at);
        let Some(rgb) = chosen else { return true };
        let tab = &self.tabs[self.active];
        let slot = self.rolls_of(tab.plate).len();
        let command = edits::add_roll(self.document(), tab.plate, tab.view(), place, rgb);
        if self.run(text("step.add_roll"), command.into_iter().collect(), None) {
            self.take(Hand::Roll(slot));
        }
        false
    }

    fn choose_first_roll(&mut self) {
        let places: Vec<usize> = self.paint_places().into_iter().flatten().collect();
        let Some(painting) = &mut self.painting else { return };
        if painting.hand.is_some() {
            return;
        }
        let mut areas = [0.0_f32; 256];
        for part in &painting.parts {
            let (Some(kit), Some(look)) = (&part.kit, &part.look) else { return };
            kit.surface().areas.iter().zip(look.packed.iter()).for_each(|(area, shades)| areas[usize::from(shades.to_le_bytes()[0])] += area);
        }
        let main = (0..256).max_by(|first, second| areas[*first].total_cmp(&areas[*second])).unwrap_or(0);
        let document = self.desk.workspace().tabs().iter().find(|file| file.id == painting.tab).map(|file| file.editor.document());
        let placement = document.and_then(|document| document.plates.iter().flat_map(|plate| &plate.placements).find(|placement| placement.id == painting.placement));
        let main = placement.and_then(|placement| placement.color_map.get(&ColorId(main as u8))).map(|slot| usize::from(slot.0));
        painting.hand = places.iter().copied().find(|slot| Some(*slot) != main).or(places.first().copied()).map(Hand::Roll);
    }

    pub fn painted(&mut self, session: u64, done: Done) {
        let Some(painting) = self.painting.as_mut().filter(|painting| painting.session == session) else { return };
        match done {
            Done::Opened { part, kit, look } => {
                (painting.parts[part].kit, painting.parts[part].look) = (Some(kit), Some(look));
                painting.revision += 1;
                painting.changed_at = Instant::now();
                if !painting.is_ready() {
                    return;
                }
                painting.is_reading = false;
                painting.mark();
                let parts: Vec<(&[f32], &[u32], &[u32])> = painting
                    .parts
                    .iter()
                    .filter_map(|part| part.kit.as_ref().zip(part.look.as_ref()))
                    .map(|(kit, look)| (kit.surface().vertices.as_flattened(), kit.surface().corners.as_flattened(), &look.packed[..]))
                    .collect();
                self.renderer.set_canvas(&parts, &painting.marks);
                painting.parts.iter_mut().for_each(|part| part.is_shown = part.look.as_ref().map(|look| Arc::clone(&look.packed)));
                self.choose_first_roll();
                self.paint_early_clicks();
            }
            Done::Looked { part, look } => {
                painting.is_reading = false;
                painting.set_look(part, look);
            }
            Done::Reviewed { part, mut review } => {
                painting.is_reviewing = false;
                let left = painting.left_stains.iter().filter(|(own, _)| *own == part).map(|(_, faces)| faces).collect::<Vec<_>>();
                review.patches.retain(|(_, changes)| !left.iter().any(|faces| changes.iter().filter(|(face, _)| faces.contains(face)).count() * 5 > changes.len() * 4));
                let part = &mut painting.parts[part];
                if part.look.as_ref().is_some_and(|look| Arc::ptr_eq(&look.paint, &review.of)) {
                    part.review = Some(review);
                }
            }
            Done::Worked(outcome) => self.commit_painting(outcome),
            Done::Failed => {
                eprintln!("painting work failed");
                (painting.running, painting.is_reading, painting.is_reviewing) = (None, false, false);
                painting.forget();
                self.ui.notice = Some(text("app.not_done").to_owned());
            }
        }
    }

    fn commit_painting(&mut self, outcome: Outcome) {
        let Some(painting) = &mut self.painting else { return };
        let Some(running) = painting.running.take() else { return };
        painting.trails.retain(|trail| trail.gesture != running.gesture);
        painting.revision += 1;
        let index = painting.parts[running.part].index;
        let object = painting.object.clone();
        let document = self.desk.workspace().tabs().iter().find(|file| file.id == painting.tab).map(|file| file.editor.document());
        let Some(part) = document.and_then(|document| document.objects.get(&object)?.parts.get(index)) else { return };
        if !Arc::ptr_eq(&part.paint, &running.based_on) {
            let waiting: Vec<Task> = std::iter::once(running.task).chain(painting.queue.drain(..)).filter(Task::can_be_redone).collect();
            painting.forget();
            painting.queue.extend(waiting);
            return;
        }
        let part_id = part.id.clone();
        let is_same = Arc::ptr_eq(&part.paint, &outcome.look.paint) || part.paint == outcome.look.paint;
        let is_sticker = outcome.placed.is_some();
        let filled = if let Act::Fill { clicked, .. } = running.task.act { Some((running.part, clicked)) } else { None };
        if let Some(placed) = outcome.placed {
            painting.sticker = Some((running.part, placed));
            painting.leftovers = outcome.leftovers;
            painting.asks_partner = !outcome.has_partner;
        } else {
            (painting.sticker, painting.asks_partner) = (None, false);
            painting.leftovers.clear();
        }
        if is_same {
            if Arc::ptr_eq(&part.paint, &outcome.look.paint) {
                painting.parts[running.part].look = Some(outcome.look);
            }
            if let Some((part, clicked)) = filled {
                self.look_inside(part, clicked);
            }
            return;
        }
        let paint = Arc::clone(&outcome.look.paint);
        let mut commands = running.before;
        commands.push(Command::ApplyPaint { object: object.into(), part: part_id.into(), paint, colors: outcome.look.colors() });
        painting.set_look(running.part, outcome.look);
        if !self.run(text(running.step), commands, Some(running.gesture)) && is_sticker
            && let Some(painting) = &mut self.painting
        {
            painting.forget();
        }
        if let Some((part, clicked)) = filled {
            self.look_inside(part, clicked);
        }
    }

    fn look_inside(&mut self, part: usize, clicked: u32) {
        let Some(painting) = &self.painting else { return };
        let own = &painting.parts[part];
        let (Some(kit), Some(look)) = (own.kit.clone(), own.look.clone()) else { return };
        let (session, paint) = (painting.session, Arc::clone(&look.paint));
        self.later(move || inside(&kit, &look, clicked), move |app, taken| {
            let Some(painting) = app.painting.as_mut().filter(|painting| painting.session == session) else { return };
            let is_current = painting.parts[part].look.as_ref().is_some_and(|look| Arc::ptr_eq(&look.paint, &paint));
            let is_free = painting.running.is_none() && painting.queue.is_empty() && painting.press.is_none() && painting.shown.is_none();
            if let Some(taken) = taken.flatten().filter(|_| is_current && is_free && matches!(painting.hand, Some(Hand::Roll(_)))) {
                painting.offer = Some(Offer { part, taken });
                painting.shown = Some(Shown::Inside);
                painting.lit = None;
                painting.revision += 1;
            }
        });
    }

    pub fn follow_painting(&mut self) {
        let Some(painting) = &self.painting else { return };
        let is_shown = self.tabs.get(self.active).is_some_and(|tab| tab.id == painting.tab);
        let file = self.desk.workspace().tabs().iter().find(|file| file.id == painting.tab).filter(|_| is_shown);
        let place = file.and_then(|file| {
            let document = file.editor.document();
            let plate = document.plates.iter().find(|plate| plate.id == painting.plate)?;
            let placement = plate.placements.iter().find(|placement| placement.id == painting.placement)?;
            let object = document.objects.get(&placement.object)?;
            let is_same = placement.transform == painting.placed_as && placement.object == painting.object;
            let has_parts = painting.parts.iter().all(|part| object.parts.get(part.index).is_some_and(|other| Arc::ptr_eq(&other.mesh, &part.mesh)));
            (is_same && has_parts).then_some((placement, object))
        });
        if place.is_none() {
            if let Some(painting) = &mut self.painting {
                painting.forget();
                painting.running = None;
            }
            return self.leave_painting();
        };
        self.read_paint_again();
        self.start_painting_task();
        self.start_review();
    }

    pub fn read_paint_again(&mut self) {
        let Some(painting) = &self.painting else { return };
        let file = self.desk.workspace().tabs().iter().find(|file| file.id == painting.tab);
        let place = file.and_then(|file| {
            let document = file.editor.document();
            let placement = document.plates.iter().flat_map(|plate| &plate.placements).find(|placement| placement.id == painting.placement)?;
            Some((placement, document.objects.get(&placement.object)?))
        });
        let Some((placement, object)) = place else { return };
        if painting.parts.iter().any(|part| part.index >= object.parts.len()) {
            return;
        }
        if painting.is_ready() && !painting.is_reading && painting.running.is_none() {
            let stale = painting.parts.iter().enumerate().find_map(|(at, part)| {
                let source = &object.parts[part.index];
                let base = source.color.filter(|color| color.0 != 0).unwrap_or(object.color).0;
                let same = Same::new(base, &placement.color_map);
                let look = part.look.as_ref()?;
                (!Arc::ptr_eq(&look.paint, &source.paint) || look.same != same).then(|| (at, Arc::clone(&source.paint), base, same))
            });
            if let Some((at, paint, base, same)) = stale {
                let known = painting.known.iter().find(|(part, look)| *part == at && Arc::ptr_eq(&look.paint, &paint) && look.same == same);
                let known = known.map(|(_, look)| look.clone());
                let kit = painting.parts[at].kit.clone();
                let Some(painting) = &mut self.painting else { return };
                let waiting: VecDeque<Task> = painting.queue.drain(..).filter(Task::can_be_redone).collect();
                painting.forget();
                painting.queue = waiting;
                match (known, kit) {
                    (Some(look), _) => painting.set_look(at, look),
                    (None, Some(kit)) => {
                        painting.is_reading = true;
                        self.paint_in_background(move || Done::Looked { part: at, look: Look::read(&kit, paint, base, same) });
                    }
                    _ => {}
                }
            }
        }
    }

    fn start_review(&mut self) {
        let Some(painting) = &mut self.painting else { return };
        let is_calm = painting.running.is_none() && painting.queue.is_empty() && !painting.is_reading && painting.press.is_none();
        if !is_calm || painting.is_reviewing || !painting.is_ready() {
            return;
        }
        let Some(at) = painting.parts.iter().position(|part| part.review.is_none()) else {
            if painting.cleaning.is_some() {
                self.clean_on();
            } else {
                self.is_plate_behind();
            }
            return;
        };
        let rest = CALM.saturating_sub(painting.changed_at.elapsed());
        if !rest.is_zero() {
            return self.ctx.request_repaint_after(rest);
        }
        let (Some(kit), Some(look)) = (painting.parts[at].kit.clone(), painting.parts[at].look.clone()) else { return };
        painting.is_reviewing = true;
        let scale = painting.scale;
        self.paint_in_background(move || Done::Reviewed { part: at, review: review(&kit, &look, scale) });
    }

    fn clean_on(&mut self) {
        let Some(painting) = &mut self.painting else { return };
        let Some(Cleaning { gesture, rounds }) = painting.cleaning.take() else { return };
        let changes = painting.changes(Shown::Specks);
        if rounds > 0 && !changes.is_empty() {
            self.clean_specks(changes, gesture, rounds - 1);
        }
    }

    fn clean_specks(&mut self, changes: Vec<(usize, Arc<Vec<(u32, Shades)>>)>, gesture: u64, rounds: u8) {
        if let Some(painting) = &mut self.painting {
            painting.base = None;
        }
        for (part, changes) in changes {
            self.do_painting(Task { part, act: Act::Changes(changes), slots: [None; 2], gesture, step: "step.clean" });
        }
        if let Some(painting) = &mut self.painting {
            painting.cleaning = Some(Cleaning { gesture, rounds });
        }
    }

    fn do_painting(&mut self, task: Task) {
        let Some(painting) = &mut self.painting else { return };
        painting.cleaning = None;
        (painting.shown, painting.offer) = (None, None);
        let is_replaced = |last: &Task| last.gesture == task.gesture && last.part == task.part && matches!((&last.act, &task.act), (Act::Fill { .. }, Act::Fill { .. }) | (Act::Repair { .. }, Act::Repair { .. }) | (Act::Stick(Move::Both { .. }), Act::Stick(Move::Both { .. })) | (Act::Stick(Move::Partner { .. }), Act::Stick(Move::Partner { .. })) | (Act::Stick(Move::Size(_)), Act::Stick(Move::Size(_))));
        if painting.queue.back().is_some_and(is_replaced) {
            painting.queue.pop_back();
        }
        painting.queue.push_back(task);
        self.start_painting_task();
    }

    pub fn start_painting_task(&mut self) {
        let Some(painting) = &mut self.painting else { return };
        if painting.running.is_some() || painting.is_reading {
            return;
        }
        let Some(part) = painting.queue.front().map(|task| &painting.parts[task.part]) else { return };
        let (Some(kit), Some(look)) = (part.kit.clone(), part.look.clone()) else { return };
        let Some(task) = painting.queue.pop_front() else { return };
        let file = self.desk.workspace().tabs().iter().find(|file| file.id == painting.tab);
        let Some(document) = file.map(|file| file.editor.document()) else { return };
        let Some((plate, placement)) = document.plates.iter().enumerate().find_map(|(at, plate)| Some((at, plate.placements.iter().find(|placement| placement.id == painting.placement)?))) else { return };
        let mut highest = look.colors().last().map_or(0, |color| color.0);
        let (mut colors, mut before) = ([0; 2], Vec::new());
        for (color, slot) in colors.iter_mut().zip(task.slots) {
            let Some(slot) = slot else { continue };
            let Some((id, commands)) = edits::color_for(document, plate, placement, slot, highest, ColorId(look.same.0[0])) else {
                self.ui.notice = Some(text("app.not_done").to_owned());
                return;
            };
            *color = id.0;
            highest = highest.max(id.0);
            before.extend(commands);
        }
        let from = match &painting.base {
            Some((gesture, part, known)) if (*gesture, *part) == (task.gesture, task.part) => known.clone(),
            _ => {
                painting.base = Some((task.gesture, task.part, look.clone()));
                look.clone()
            }
        };
        let placed = painting.sticker.as_ref().filter(|(part, placed)| *part == task.part && placed.gesture == task.gesture).map(|(_, placed)| placed.clone());
        let again = task.clone();
        let work = match task.act {
            Act::Fill { stop, clicked } => Some(Work::Fill { stop, clicked, color: 0 }),
            Act::Stroke { points, radius } => Some(Work::Stroke(slicer_paint::Stroke { points, radius, color: 0 })),
            Act::Repair { points, radius } => Some(Work::Repair(slicer_paint::Stroke { points, radius, color: 0 })),
            Act::Changes(changes) => Some(Work::Changes(changes)),
            Act::Erase => painting.sticker.clone().map(|(_, placed)| Work::Erase { leftovers: painting.leftovers.clone(), placed }),
            Act::Stick(change) => {
                let kind = match painting.hand {
                    Some(Hand::Sticker(kind)) => kind,
                    _ => placed.as_ref().map_or(Sticker::Eyes, |placed| placed.kind),
                };
                let start = match &change {
                    Move::New { face, center } => {
                        let size = painting.sizes[sticker_at(kind)] / painting.scale;
                        let first = Spot::new(kit.surface(), *face, *center, size, kit.up);
                        Some(Placed { kind, before: from.clone(), gesture: task.gesture, first, pair: None, second: None, size })
                    }
                    _ => placed,
                };
                start.map(|placed| Work::Stick { placed, change, colors: [0; 2] })
            }
        };
        let Some(mut work) = work else { return };
        work.paint_with(colors);
        painting.running = Some(Running { task: again, gesture: task.gesture, before, step: task.step, part: task.part, based_on: Arc::clone(&look.paint) });
        self.paint_in_background(move || Done::Worked(perform(&kit, &from, work)));
    }

    pub fn painting_press(&mut self, pixel: DVec2) {
        let gesture = self.gesture;
        let camera = self.tabs[self.active].camera;
        let Some(painting) = &mut self.painting else { return };
        if !painting.is_ready() {
            painting.early_press = painting.surface(&camera, pixel).map(|point| Early { camera, hand: painting.hand, trail: vec![pixel], travel: 0.0, gesture, point });
            return;
        }
        let (Some(hand), Some(touch)) = (painting.hand, painting.touch(&camera, pixel)) else { return };
        let grip = match hand {
            Hand::Roll(_) | Hand::Smooth => Grip::Paint,
            Hand::Sticker(_) => match &painting.sticker {
                Some((part, _)) if painting.asks_partner && *part == touch.part => Grip::Partner,
                Some((part, placed)) if *part == touch.part => {
                    let reach = (placed.size * 0.75).max((12.0 * painting.per_pixel(&camera, touch.point)) as f32);
                    let is_near = |spot: &Spot| away(spot.center, touch.local) < reach;
                    if is_near(&placed.first) {
                        Grip::Both
                    } else if placed.second.as_ref().is_some_and(is_near) {
                        Grip::Partner
                    } else {
                        Grip::New
                    }
                }
                _ => Grip::New,
            },
        };
        let brush = painting.brush(&camera, touch.point);
        let radius = (brush * painting.per_pixel(&camera, touch.point)) as f32;
        painting.lit = None;
        painting.press = Some(Press { part: touch.part, grip, points: vec![(touch.face, touch.local)], trail: vec![pixel], radius, brush, gesture });
    }

    pub fn painting_follow(&mut self, pixel: DVec2) {
        let camera = self.tabs[self.active].camera;
        let Some(painting) = &mut self.painting else { return };
        if let Some(early) = &mut painting.early_press {
            early.trail.push(pixel);
        }
        let Some(mut press) = painting.press.take() else { return };
        let last = press.trail.last().copied().unwrap_or(pixel);
        let steps = ((pixel - last).length() / (press.brush * 0.5)).ceil().clamp(1.0, 24.0) as usize;
        for step in 1..=steps {
            let at = last.lerp(pixel, step as f64 / steps as f64);
            if let Some(touch) = painting.touch(&camera, at).filter(|touch| touch.part == press.part) {
                press.points.push((touch.face, touch.local));
            }
            press.trail.push(at);
        }
        let is_rubbing = painting.hand == Some(Hand::Smooth) && press.grip == Grip::Paint;
        let is_moving = matches!(press.grip, Grip::Both | Grip::Partner) && !painting.asks_partner;
        painting.press = Some(press);
        if painting.running.is_none() {
            if is_moving {
                self.move_sticker();
            } else if is_rubbing {
                self.rub();
            }
        }
    }

    fn rub(&mut self) {
        let Some(press) = self.painting.as_ref().and_then(|painting| painting.press.as_ref()) else { return };
        let act = Act::Repair { points: press.points.clone(), radius: press.radius };
        self.do_painting(Task { part: press.part, act, slots: [None; 2], gesture: press.gesture, step: "step.smooth" });
    }

    fn move_sticker(&mut self) {
        let Some(painting) = &self.painting else { return };
        let (Some(press), Some((part, placed))) = (&painting.press, &painting.sticker) else { return };
        let Some((face, center)) = press.points.last().copied() else { return };
        let change = if press.grip == Grip::Partner { Move::Partner { face, center } } else { Move::Both { face, center } };
        self.stick(*part, change, placed.gesture, placed.kind);
    }

    fn stick(&mut self, part: usize, change: Move, gesture: u64, kind: Sticker) {
        let slots = self.sticker_colors(kind);
        let step = match kind {
            Sticker::Eyes => "step.eyes",
            Sticker::Mouth => "step.mouth",
            Sticker::Cheeks => "step.cheeks",
        };
        self.do_painting(Task { part, act: Act::Stick(change), slots, gesture, step });
    }

    fn sticker_colors(&self, kind: Sticker) -> [Option<usize>; 2] {
        let rolls = self.rolls_of(self.tabs[self.active].plate);
        let slots: Vec<usize> = self.paint_places().into_iter().flatten().collect();
        let darkest = slots.iter().copied().min_by_key(|slot| brightness(rolls[*slot]));
        let lightest = slots.iter().copied().max_by_key(|slot| brightness(rolls[*slot]));
        let pink = |slot: &usize| rolls[*slot].iter().zip([240_i32, 140, 145]).map(|(own, wanted)| (i32::from(*own) - wanted).pow(2)).sum::<i32>();
        let usual = if kind == Sticker::Cheeks { slots.iter().copied().min_by_key(pink) } else { darkest };
        let chosen = self.painting.as_ref().and_then(|painting| painting.sticker_slots[sticker_at(kind)]);
        [chosen.or(usual), lightest.filter(|_| kind == Sticker::Eyes)]
    }

    pub fn painting_release(&mut self, pixel: DVec2, travel: f32) {
        let rolls = self.rolls_of(self.tabs[self.active].plate);
        let Some(painting) = &mut self.painting else { return };
        if let Some(mut early) = painting.early_press.take() {
            early.travel = travel;
            let is_same = |known: &Early| known.travel <= 4.0 && travel <= 4.0 && known.hand == early.hand && known.camera.view_projection() == early.camera.view_projection() && (known.trail[0] - early.trail[0]).length() < SAME_PLACE;
            if !painting.early.iter().any(is_same) {
                painting.early.push(early);
            }
            if painting.is_ready() {
                self.paint_early_clicks();
            }
            return;
        }
        let Some(hand) = painting.hand else { return };
        let is_click = travel <= 4.0;
        if painting.press.as_ref().is_some_and(|press| matches!(press.grip, Grip::Both | Grip::Partner)) && !painting.asks_partner {
            if !is_click {
                self.move_sticker();
            }
            if let Some(painting) = &mut self.painting {
                painting.press = None;
            }
            return;
        }
        let Some(press) = painting.press.take() else { return };
        let Some((face, center)) = press.points.last().copied() else { return };
        match hand {
            Hand::Sticker(kind) => {
                let known = painting.sticker.as_ref().map(|(_, placed)| placed.gesture);
                let (change, gesture) = match known {
                    Some(gesture) if press.grip == Grip::Partner => (Move::Partner { face, center }, gesture),
                    Some(gesture) => (Move::New { face, center }, gesture),
                    None => (Move::New { face, center }, press.gesture),
                };
                self.stick(press.part, change, gesture, kind);
            }
            _ if is_click && painting.shown == Some(Shown::Patches) => self.clean_patch(press.part, center, press.gesture),
            Hand::Roll(slot) if is_click => self.click_part(press.part, face, center, pixel, slot, press.gesture),
            Hand::Roll(_) | Hand::Smooth => {
                painting.click = None;
                let (slot, act, step) = match hand {
                    Hand::Roll(slot) => (Some(slot), Act::Stroke { points: press.points, radius: press.radius }, "step.paint"),
                    _ => (None, Act::Repair { points: press.points, radius: press.radius }, "step.smooth"),
                };
                if let Some(color) = slot.and_then(|slot| rolls.get(slot)) {
                    painting.trails.push(Trail { gesture: press.gesture, pixels: press.trail, brush: press.brush as f32, color: Theme::color(*color) });
                }
                self.do_painting(Task { part: press.part, act, slots: [slot, None], gesture: press.gesture, step });
            }
        }
    }

    fn paint_early_clicks(&mut self) {
        let Some(painting) = &mut self.painting else { return };
        let (early, chosen) = (std::mem::take(&mut painting.early), painting.hand);
        if early.is_empty() {
            return;
        }
        let (gesture, camera) = (self.gesture, self.tabs[self.active].camera);
        for Early { camera, hand, trail, travel, gesture, .. } in early {
            (self.gesture, self.tabs[self.active].camera) = (gesture, camera);
            if let Some(painting) = &mut self.painting {
                painting.hand = hand.or(chosen);
            }
            let (Some(first), Some(last)) = (trail.first().copied(), trail.last().copied()) else { continue };
            self.painting_press(first);
            trail.iter().skip(1).for_each(|at| self.painting_follow(*at));
            self.painting_release(last, travel);
        }
        (self.gesture, self.tabs[self.active].camera) = (gesture, camera);
        if let Some(painting) = &mut self.painting {
            painting.hand = chosen;
        }
    }

    fn clean_patch(&mut self, part: usize, local: [f32; 3], gesture: u64) {
        const NEAR: f64 = 16.0;
        let camera = self.tabs[self.active].camera;
        let Some(painting) = &mut self.painting else { return };
        let own = &painting.parts[part];
        let point = own.transform.transform_point3(glam::Vec3::from(local).as_dvec3());
        let reach = (NEAR * painting.per_pixel(&camera, point)) as f32;
        let nearest = |changes: &Arc<Vec<(u32, Shades)>>| {
            let centers = own.kit.as_ref().map(|kit| &kit.surface().centers);
            changes.iter().filter_map(|(face, _)| Some(away(*centers?.get(*face as usize)?, local))).fold(f32::INFINITY, f32::min)
        };
        let patches = own.review.iter().flat_map(|review| &review.patches).map(|(_, changes)| (nearest(changes), changes));
        let found = patches.filter(|(away, _)| *away < reach).min_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, changes)| Arc::clone(changes));
        match found {
            Some(changes) => {
                painting.turns_next = Some(painting.revision);
                self.do_painting(Task { part, act: Act::Changes(changes), slots: [None; 2], gesture, step: "step.clean" });
            }
            None => painting.shown = None,
        }
    }

    fn click_part(&mut self, part: usize, face: u32, local: [f32; 3], pixel: DVec2, slot: usize, gesture: u64) {
        let camera = self.tabs[self.active].camera;
        let Some(painting) = &mut self.painting else { return };
        if let Some(click) = &painting.click
            && (click.part, click.slot) == (part, slot)
            && (click.at - pixel).length() < SAME_PLACE
        {
            return self.resize_part(true);
        }
        let point = painting.parts[part].transform.transform_point3(glam::Vec3::from(local).as_dvec3());
        let per_pixel = painting.per_pixel(&camera, point);
        let Some((node, natural)) = painting.natural_part(&Touch { part, face, local, point }, per_pixel) else { return };
        let Some(kit) = &painting.parts[part].kit else { return };
        let stops: Vec<Arc<Stop>> = kit.parts().reach(face as usize, Some(node)).into_iter().map(Arc::new).collect();
        let Some(stop) = stops.iter().position(|stop| **stop == *natural) else { return };
        painting.click = Some(Click { part, face, at: pixel, stops, stop, slot, gesture });
        self.fill_part();
    }

    fn resize_part(&mut self, larger: bool) {
        let Some(click) = self.painting.as_mut().and_then(|painting| painting.click.as_mut()) else { return };
        let stop = if larger { (click.stop + 1).min(click.stops.len() - 1) } else { click.stop.saturating_sub(1) };
        if stop != click.stop {
            click.stop = stop;
            self.fill_part();
        }
    }

    fn fill_part(&mut self) {
        let Some(click) = self.painting.as_ref().and_then(|painting| painting.click.as_ref()) else { return };
        let task = Task { part: click.part, act: Act::Fill { stop: Arc::clone(&click.stops[click.stop]), clicked: click.face }, slots: [Some(click.slot), None], gesture: click.gesture, step: "step.paint" };
        self.do_painting(task);
    }

    pub fn painting_hover(&mut self, pixel: Option<DVec2>) {
        let camera = self.tabs[self.active].camera;
        let Some(painting) = &mut self.painting else { return };
        let touch = pixel.and_then(|pixel| painting.touch(&camera, pixel));
        painting.over = touch.is_some();
        painting.pointer = pixel;
        let is_clicked = pixel.is_some_and(|pixel| painting.click.as_ref().is_some_and(|click| (click.at - pixel).length() < SAME_PLACE));
        painting.lit = match (painting.hand, touch) {
            (Some(Hand::Roll(slot)), Some(touch)) if !is_clicked && matches!(painting.shown, None | Some(Shown::Inside)) => {
                let per_pixel = painting.per_pixel(&camera, touch.point);
                painting.natural_part(&touch, per_pixel).map(|(_, stop)| {
                    let own = &painting.parts[touch.part];
                    let clicked = touch.face;
                    let is_alike = |known: u32| own.look.as_ref().zip(own.kit.as_ref()).is_some_and(|(look, kit)| look.is_alike(kit, known, clicked));
                    let known = painting.lit.take().filter(|lit| (lit.0, &*lit.1, lit.2) == (touch.part, &*stop, slot) && is_alike(lit.3));
                    known.unwrap_or((touch.part, stop, slot, clicked))
                })
            }
            _ => None,
        };
        self.preview_sticker(pixel.is_some());
    }

    fn preview_sticker(&mut self, is_over: bool) {
        let camera = self.tabs[self.active].camera;
        let Some(kind) = self.painting.as_ref().and_then(|painting| if let Some(Hand::Sticker(kind)) = painting.hand { Some(kind) } else { None }) else {
            if let Some(painting) = &mut self.painting {
                painting.preview.wanted = None;
            }
            return;
        };
        let slots = self.sticker_colors(kind);
        let Some(painting) = &mut self.painting else { return };
        let is_free = painting.press.is_none() && painting.running.is_none() && painting.queue.is_empty() && (painting.sticker.is_none() || painting.asks_partner);
        let touch = painting.pointer.filter(|_| is_over && is_free).and_then(|pixel| painting.touch(&camera, pixel));
        painting.preview.wanted = touch.map(|touch| PreviewKey {
            part: touch.part,
            face: touch.face,
            center: touch.local,
            kind,
            slots,
            size: painting.sizes[sticker_at(kind)] / painting.scale,
            is_partner: painting.asks_partner,
            revision: painting.revision,
        });
        self.work_out_preview();
    }

    fn work_out_preview(&mut self) {
        let Some(painting) = &mut self.painting else { return };
        let Some(key) = painting.preview.wanted.filter(|key| painting.preview.asked.is_none() && painting.preview.ready.as_ref().is_none_or(|(ready, _)| ready != key)) else { return };
        let part = &painting.parts[key.part];
        let (Some(kit), Some(look)) = (part.kit.clone(), part.look.clone()) else { return };
        let known = painting.sticker.as_ref().filter(|(part, _)| *part == key.part).map(|(_, placed)| placed.clone());
        let session = painting.session;
        painting.preview.asked = Some(key);
        let work = move || {
            let first = Spot::new(kit.surface(), key.face, key.center, key.size, kit.up);
            let place = (key.face, key.center);
            let (placed, from, change) = match known.filter(|_| key.is_partner) {
                Some(placed) => (placed.clone(), placed.before.clone(), Move::Partner { face: place.0, center: place.1 }),
                None => (Placed { kind: key.kind, before: look.clone(), gesture: 0, first, pair: None, second: None, size: key.size }, look, Move::New { face: place.0, center: place.1 }),
            };
            let colors = key.slots.map(|slot| slot.and_then(|slot| u8::try_from(ROLL_COLORS + slot).ok()).unwrap_or(0));
            perform(&kit, &from, Work::Stick { placed, change, colors }).look.packed
        };
        self.later(work, move |app, packed| {
            let Some(painting) = app.painting.as_mut().filter(|painting| painting.session == session) else { return };
            painting.preview.asked = None;
            painting.preview.ready = packed.map(|packed| (key, packed));
            app.work_out_preview();
        });
    }

    pub fn painting_moved(&mut self) {
        if let Some(painting) = &mut self.painting {
            painting.click = None;
            painting.trails.clear();
            painting.lit = None;
        }
    }

    pub fn may_undo_painting(&self, back: bool) -> bool {
        let Some(painting) = &self.painting else { return true };
        let step = if back { self.editor().undo_steps().next() } else { self.editor().redo_steps().next() };
        step.is_some_and(|step| painting.opened_at.is_none_or(|opened| step.id > opened))
    }

    pub fn painting_undone(&mut self) {
        if let Some(painting) = &mut self.painting {
            painting.forget();
        }
        self.follow_painting();
    }

    fn painting_view(&self, size: [u32; 2]) -> Option<Canvas> {
        let painting = self.painting.as_ref().filter(|painting| painting.is_ready())?;
        let tab = &self.tabs[self.active];
        let rolls = self.rolls_of(tab.plate);
        let placement = self.document().plates.iter().flat_map(|plate| &plate.placements).find(|placement| placement.id == painting.placement)?;
        let shade = |slot: usize| rolls.get(slot).map_or([0.78, 0.78, 0.78, 1.0], |color| [f32::from(color[0]) / 255.0, f32::from(color[1]) / 255.0, f32::from(color[2]) / 255.0, 1.0]);
        let palette = (0..PALETTE).map(|color| match color.checked_sub(ROLL_COLORS) {
            Some(slot) => shade(slot),
            None => shade(placement.color_map.get(&ColorId(color as u8)).map_or(usize::MAX, |slot| usize::from(slot.0))),
        });
        Some(Canvas {
            size,
            view_projection: tab.camera.view_projection().as_mat4(),
            eye: tab.camera.eye.as_vec3().to_array(),
            background: self.theme.canvas.map(|channel| if self.theme.dark { channel * 1.45 } else { channel }),
            models: painting.parts.iter().map(|part| glam::Mat4::from(part.transform.as_affine3a())).collect(),
            starts: painting.starts(),
            palette: palette.collect(),
        })
    }

    pub fn painting_texture(&mut self, size: [u32; 2], scale: f32, interacting: bool) -> Option<egui::TextureId> {
        let view = self.painting_view(size)?;
        let accent = self.theme.accent;
        let painting = self.painting.as_mut()?;
        let is_marked = painting.mark();
        if is_marked {
            self.renderer.mark_canvas(0, &painting.marks);
        }
        let mut is_painted = false;
        for (at, part) in painting.parts.iter_mut().enumerate() {
            let Some(look) = &part.look else { continue };
            let packed = painting.preview.shown().filter(|(part, _)| *part == at).map_or(&look.packed, |(_, packed)| packed);
            if part.is_shown.as_ref().is_none_or(|shown| !Arc::ptr_eq(shown, packed)) {
                self.renderer.paint_canvas(at, packed);
                part.is_shown = Some(Arc::clone(packed));
                is_painted = true;
            }
        }
        let known = painting.drawn.take().filter(|(old, _)| !is_marked && !is_painted && *old == view);
        if let Some((_, texture)) = &known
            && !interacting
        {
            let texture = *texture;
            painting.drawn = known;
            return Some(texture);
        }
        let plain = self.renderer.render_canvas(&view);
        let has_outline = painting.lit.is_some() || painting.shown.is_some();
        if interacting || !has_outline {
            painting.drawn = (!interacting).then_some((view, plain));
            return Some(plain);
        }
        if painting.outlined.as_ref() != Some(&view) {
            self.renderer.render_canvas_ids(&view);
            painting.outlined = Some(view.clone());
        }
        let line = [accent.r(), accent.g(), accent.b()].map(|channel| f32::from(channel) / 255.0);
        let texture = self.renderer.outline_canvas(line, [1.0; 3], 1.5 * scale)?;
        painting.drawn = Some((view, texture));
        Some(texture)
    }

    pub fn measure_painting(&mut self) -> String {
        const FRAMES: usize = 60;
        let camera = self.tabs[self.active].camera;
        let mut lines = vec![self.renderer.describe()];
        for interacting in [true, false] {
            let mut times = Vec::with_capacity(FRAMES);
            for _ in 0..FRAMES {
                let start = Instant::now();
                let tab = &mut self.tabs[self.active];
                tab.camera.orbit(tab.camera.limits.center(), DVec2::new(0.05, 0.0));
                let middle = tab.camera.viewport * 0.5;
                self.painting_hover((!interacting).then_some(middle));
                self.painting_texture([1920, 1080], 1.0, interacting);
                self.renderer.finish();
                times.push(start.elapsed().as_secs_f64() * 1000.0);
            }
            times.sort_by(f64::total_cmp);
            lines.push(format!("interacting={interacting} median={:.2} ms slowest={:.2} ms", times[FRAMES / 2], times[FRAMES - 1]));
        }
        self.tabs[self.active].camera = camera;
        lines.join(", ")
    }

    pub fn painting_screen(&mut self, ui: &mut Ui, body: Rect, had_popup: bool) {
        let shelf = Rect::from_min_max(pos2(body.min.x, body.max.y - SHELF), body.max);
        let canvas = Rect::from_min_max(body.min, shelf.right_top());
        self.canvas(ui, canvas);
        self.painting_overlay(ui, canvas);
        self.painting_shelf(ui, shelf);
        ui.painter().line_segment([shelf.left_top(), shelf.right_top()], Stroke::new(1.0, self.theme.line));
        self.notice_bubble(ui, canvas);
        self.view_buttons(ui, canvas);
        let theme = self.theme;
        let Some(painting) = &self.painting else { return };
        let title = if painting.name.is_empty() { text("paint.open").to_owned() } else { fill("paint.title", &[("name", &painting.name)]) };
        theme.text(ui.painter(), canvas.min + vec2(18.0, 16.0), Align2::LEFT_TOP, &title, semibold(16.0), theme.text, canvas.width() * 0.4);
        let is_ready = painting.is_ready();
        if !is_ready {
            self.waiting_sign(ui, pos2(canvas.center().x, canvas.max.y - 34.0), text("paint.preparing"));
        }
        let done = Rect::from_min_size(pos2(canvas.max.x - 116.0, canvas.min.y + 12.0), vec2(102.0, 34.0));
        let is_escape = !had_popup && self.ui.popup.is_none() && ui.input(|input| input.key_pressed(egui::Key::Escape));
        let is_done = self.button(ui, done, "paint done", text("paint.done"), true);
        if is_escape && let Some(painting) = &mut self.painting && (painting.shown.take().is_some() || painting.press.take().is_some()) {
            return;
        }
        let Some(painting) = &mut self.painting else { return };
        painting.is_leaving |= is_done || is_escape;
        if !painting.is_leaving {
            return;
        }
        if !painting.is_working() && !self.is_plate_behind() {
            return self.leave_painting();
        }
        if is_ready {
            self.waiting_sign(ui, pos2(canvas.center().x, canvas.max.y - 34.0), text("paint.leaving"));
        }
    }

    fn is_plate_behind(&mut self) -> bool {
        const MOST_AT_ONCE: usize = 60_000;
        let Some(tab) = self.tabs.get_mut(self.active) else { return false };
        let Some(file) = self.desk.workspace().tabs().iter().find(|file| file.id == tab.id) else { return false };
        if tab.preparing {
            return true;
        }
        if tab.shapes.new_triangles(file.editor.document()) <= MOST_AT_ONCE {
            return false;
        }
        tab.preparing = true;
        let (id, document) = (tab.id.clone(), file.editor.document().clone());
        self.build(id, document, Message::Prepared);
        true
    }

    fn waiting_sign(&mut self, ui: &Ui, center: Pos2, words: &str) {
        let theme = self.theme;
        let wide = ui.painter().layout_no_wrap(words.to_owned(), semibold(14.0), theme.text).size().x;
        let pill = Rect::from_center_size(center, vec2(wide + 56.0, 36.0));
        ui.painter().rect(pill, 18.0, theme.raised, Stroke::new(1.0, theme.line), StrokeKind::Inside);
        self.ring(ui, pos2(pill.min.x + 20.0, center.y), 7.0, &crate::progress::State::Waiting { ahead: None, who: None }, 0.0);
        theme.text(ui.painter(), pos2(pill.min.x + 38.0, center.y), Align2::LEFT_CENTER, words, semibold(14.0), theme.text, wide + 4.0);
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(if self.is_software() { 300 } else { 33 }));
    }

    fn painting_overlay(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme;
        let camera = self.tabs[self.active].camera;
        let rolls = self.rolls_of(self.tabs[self.active].plate);
        let painter = ui.painter().with_clip_rect(rect);
        let screen = |pixel: DVec2| rect.min + vec2(pixel.x as f32, pixel.y as f32);
        let pointer = ui.input(|input| input.pointer.latest_pos()).filter(|_| self.in_view);
        let rings = self.painting.as_mut().map(|painting| painting.rings(&camera)).unwrap_or_default();
        let Some(painting) = &self.painting else { return };
        let ink = |slot: usize| rolls.get(slot).map_or(theme.accent, |color| Theme::color(*color));
        let trail = |pixels: &[DVec2], brush: f32, color: Color32| {
            let points: Vec<Pos2> = pixels.iter().map(|pixel| screen(*pixel)).collect();
            for (width, color) in [(brush + 1.5, if theme.dark { Color32::from_gray(210) } else { Color32::from_gray(40) }), (brush, color)] {
                painter.add(Shape::line(points.clone(), Stroke::new(width * 2.0, color)));
                points.iter().for_each(|point| {
                    painter.circle_filled(*point, width, color);
                });
            }
        };
        painting.trails.iter().for_each(|known| trail(&known.pixels, known.brush, known.color));
        if let Some(press) = painting.press.as_ref().filter(|press| press.grip == Grip::Paint && press.trail.len() > 1) {
            if let Some(Hand::Roll(slot)) = painting.hand {
                trail(&press.trail, press.brush as f32, ink(slot));
            }
        }
        let ring = |at: Pos2, radius: f32, color: Color32| {
            painter.circle_stroke(at, radius, Stroke::new(3.5, theme.raised.gamma_multiply(0.85)));
            painter.circle_stroke(at, radius, Stroke::new(1.5, color));
        };
        rings.iter().for_each(|at| ring(screen(*at), 12.0, theme.warning));
        for early in painting.early.iter().chain(&painting.early_press) {
            let Some(at) = camera.project(early.point) else { continue };
            let color = if let Some(Hand::Roll(slot)) = early.hand.or(painting.hand) { ink(slot) } else { theme.accent };
            painter.circle_filled(screen(at), 6.0, color);
            ring(screen(at), 10.0, theme.accent);
        }
        if let (Some(Hand::Sticker(_)), Some((part, placed))) = (painting.hand, &painting.sticker) {
            for spot in [Some(placed.first), placed.second].into_iter().flatten() {
                if let Some(at) = painting.project(&camera, *part, spot.center, spot.face) {
                    let point = painting.parts[*part].transform.transform_point3(glam::Vec3::from(spot.center).as_dvec3());
                    let radius = f64::from(placed.size) * 0.5 / painting.per_pixel(&camera, point);
                    ring(screen(at), (radius as f32 + 5.0).max(9.0), theme.accent);
                }
            }
        }
        let is_idle = painting.press.is_none() || painting.hand == Some(Hand::Smooth);
        let brush = pointer.and_then(|at| painting.touch(&camera, DVec2::new(f64::from(at.x - rect.min.x), f64::from(at.y - rect.min.y)))).map_or(BRUSH, |touch| painting.brush(&camera, touch.point)) as f32;
        if let (Some(at), Some(hand), true) = (pointer, painting.hand, painting.over && is_idle) {
            match hand {
                Hand::Roll(slot) => {
                    ring(at, brush, theme.text);
                    painter.circle_filled(at, 3.5, ink(slot));
                }
                Hand::Smooth => ring(at, brush, theme.accent),
                Hand::Sticker(_) if painting.preview.shown().is_some() => {}
                Hand::Sticker(kind) if painting.sticker.is_none() || painting.asks_partner => {
                    let touch = painting.touch(&camera, DVec2::new(f64::from(at.x - rect.min.x), f64::from(at.y - rect.min.y)));
                    if let Some(touch) = touch {
                        let size = f64::from(painting.sizes[sticker_at(kind)] / painting.scale) / painting.per_pixel(&camera, touch.point);
                        let slots = self.sticker_colors(kind);
                        self.draw_sticker(&painter, at, size as f32, kind, slots.map(|slot| slot.map_or(theme.text, ink)));
                    }
                }
                Hand::Sticker(_) => {}
            }
        }
        self.part_buttons(ui, rect, pointer);
        self.sticker_bar(ui, rect);
        self.inside_bar(ui, rect);
    }

    fn draw_sticker(&self, painter: &egui::Painter, at: Pos2, size: f32, kind: Sticker, [color, light]: [Color32; 2]) {
        let edge = Stroke::new(1.5, self.theme.muted);
        match kind {
            Sticker::Eyes => {
                painter.add(egui::epaint::EllipseShape { center: at, radius: vec2(size * 0.43, size * 0.5), fill: color, stroke: edge, angle: 0.0 });
                painter.circle_filled(at + vec2(size * 0.15, -size * 0.18), (size * 0.12).max(1.0), light);
            }
            Sticker::Mouth => {
                let points = (0..=16).map(|step| {
                    let x = step as f32 / 8.0 - 1.0;
                    at + vec2(x * size * 0.5, size * 0.3 * (0.5 - x * x))
                });
                let points: Vec<Pos2> = points.collect();
                painter.add(Shape::line(points.clone(), Stroke::new((size * 0.12).max(2.0) + 3.0, self.theme.muted)));
                painter.add(Shape::line(points, Stroke::new((size * 0.12).max(2.0), color)));
            }
            Sticker::Cheeks => {
                painter.add(egui::epaint::EllipseShape { center: at, radius: vec2(size * 0.5, size * 0.36), fill: color, stroke: edge, angle: 0.0 });
            }
        }
    }

    fn part_buttons(&mut self, ui: &mut Ui, rect: Rect, pointer: Option<Pos2>) {
        const NEAR: f32 = 110.0;
        let theme = self.theme;
        let latest = ui.input(|input| input.pointer.latest_pos());
        let Some(painting) = self.painting.as_ref().filter(|painting| painting.press.is_none()) else { return };
        let Some(click) = &painting.click else { return };
        let at = rect.min + vec2(click.at.x as f32, click.at.y as f32);
        if pointer.or(latest).is_none_or(|pointer| pointer.distance(at) > NEAR) || click.stops.len() < 2 {
            return;
        }
        let (stop, last) = (click.stop, click.stops.len() - 1);
        let side = if at.x + 90.0 > rect.max.x { -1.0 } else { 1.0 };
        let middle = pos2(at.x + side * 52.0, (at.y - 30.0).max(rect.min.y + 60.0));
        let pill = Rect::from_center_size(middle, vec2(60.0, 30.0));
        self.cover(ui, pill, "part size");
        ui.painter().rect(pill, 15.0, theme.raised, Stroke::new(1.0, theme.strong_line), StrokeKind::Outside);
        if self.icon_button(ui, middle - vec2(15.0, 0.0), 12.0, "paint smaller", Icon::Minus, stop > 0).clicked() {
            self.resize_part(false);
        }
        if self.icon_button(ui, middle + vec2(15.0, 0.0), 12.0, "paint larger", Icon::Plus, stop < last).clicked() {
            self.resize_part(true);
        }
    }

    fn inside_bar(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme;
        let Some(offer) = self.painting.as_ref().filter(|painting| painting.shown == Some(Shown::Inside)).and_then(|painting| painting.offer.as_ref()) else { return };
        let (part, patches, changes) = (offer.part, offer.taken.patches, Arc::clone(&offer.taken.changes));
        let bar = self.bar(ui, rect, 424.0, 0.0);
        theme.text(ui.painter(), bar.left_center() + vec2(14.0, 0.0), Align2::LEFT_CENTER, &count("paint.inside", patches), medium(13.0), theme.text, 196.0);
        let take = Rect::from_center_size(bar.right_center() - vec2(140.0, 0.0), vec2(114.0, 30.0));
        let leave = Rect::from_center_size(bar.right_center() - vec2(43.0, 0.0), vec2(72.0, 30.0));
        if self.button(ui, take, "take inside", text("paint.take_inside"), true) {
            self.gesture += 1;
            self.do_painting(Task { part, act: Act::Changes(changes), slots: [None; 2], gesture: self.gesture, step: "step.paint" });
        } else if self.button(ui, leave, "leave inside", text("paint.leave_this"), false)
            && let Some(painting) = &mut self.painting
        {
            (painting.shown, painting.offer) = (None, None);
        }
    }

    fn bar(&mut self, ui: &Ui, rect: Rect, width: f32, row: f32) -> Rect {
        let bar = Rect::from_center_size(pos2(rect.center().x, rect.max.y - 34.0 - row * 50.0), vec2(width, 42.0));
        ui.painter().rect(bar, 6.0, self.theme.raised, Stroke::new(1.0, self.theme.strong_line), StrokeKind::Outside);
        self.cover(ui, bar, if row > 0.0 { "upper bar" } else { "lower bar" });
        bar
    }

    fn sticker_bar(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme;
        let rolls = self.rolls_of(self.tabs[self.active].plate);
        let places: Vec<usize> = self.paint_places().into_iter().flatten().collect();
        let Some(painting) = &self.painting else { return };
        let (Some(Hand::Sticker(kind)), Some((part, placed))) = (painting.hand, &painting.sticker) else { return };
        let (part, gesture, size) = (*part, placed.gesture, painting.sizes[sticker_at(kind)]);
        let (leftovers, asks_partner, scale) = (painting.leftovers.len(), painting.asks_partner, painting.scale);
        let bar = self.bar(ui, rect, 226.0 + 28.0 * places.len() as f32, 0.0);
        let mut change = None;
        if self.icon_button(ui, bar.left_center() + vec2(22.0, 0.0), 13.0, "sticker smaller", Icon::Minus, size > 0.8).clicked() {
            change = Some(size - if size > 3.0 { 0.5 } else { 0.2 });
        }
        let label = fill("paint.size", &[("name", sticker_name(kind)), ("size", &millimeters(size))]);
        theme.text(ui.painter(), bar.left_center() + vec2(114.0, 0.0), Align2::CENTER_CENTER, &label, semibold(13.5), theme.text, 146.0);
        if self.icon_button(ui, bar.left_center() + vec2(206.0, 0.0), 13.0, "sticker larger", Icon::Plus, size < 40.0).clicked() {
            change = Some(size + if size >= 3.0 { 0.5 } else { 0.2 });
        }
        let current = self.sticker_colors(kind)[0];
        let mut chosen = None;
        for (at, slot) in places.iter().enumerate() {
            let center = bar.left_center() + vec2(240.0 + 28.0 * at as f32, 0.0);
            let response = self.click(ui, Rect::from_center_size(center, vec2(26.0, 30.0)), format!("sticker color {}", at + 1));
            ui.painter().circle(center, 9.0, Theme::color(rolls[*slot]), Stroke::new(1.0, theme.strong_line));
            if current == Some(*slot) || response.hovered() {
                ui.painter().circle_stroke(center, 12.0, Stroke::new(2.0, if current == Some(*slot) { theme.accent } else { theme.strong_line }));
            }
            if response.clicked() {
                chosen = Some(*slot);
            }
        }
        if let Some(size) = change.map(|size| (size.max(0.6) * 10.0).round() / 10.0) {
            if let Some(painting) = &mut self.painting {
                painting.sizes[sticker_at(kind)] = size;
            }
            self.stick(part, Move::Size(size / scale), gesture, kind);
        }
        if let Some(slot) = chosen {
            if let Some(painting) = &mut self.painting {
                painting.sticker_slots[sticker_at(kind)] = Some(slot);
            }
            self.stick(part, Move::Again, gesture, kind);
        }
        if asks_partner {
            let bar = self.bar(ui, rect, 210.0, 1.0);
            let label = if kind == Sticker::Eyes { text("paint.other_eye") } else { text("paint.other_cheek") };
            theme.text(ui.painter(), bar.center(), Align2::CENTER_CENTER, label, medium(13.0), theme.text, 200.0);
        } else if leftovers > 0 {
            let bar = self.bar(ui, rect, 316.0, 1.0);
            theme.text(ui.painter(), bar.left_center() + vec2(14.0, 0.0), Align2::LEFT_CENTER, text("paint.leftovers"), medium(13.0), theme.text, 200.0);
            let clean = Rect::from_center_size(bar.right_center() - vec2(50.0, 0.0), vec2(86.0, 30.0));
            if self.button(ui, clean, "clean leftovers", text("paint.clean"), true) {
                self.gesture += 1;
                self.do_painting(Task { part, act: Act::Erase, slots: [None; 2], gesture: self.gesture, step: "step.clean" });
            }
        }
    }

    fn take(&mut self, hand: Hand) {
        let Some(painting) = &mut self.painting else { return };
        painting.hand = Some(hand);
        (painting.sticker, painting.click, painting.lit, painting.shown, painting.offer) = (None, None, None, None, None);
        painting.leftovers.clear();
        painting.asks_partner = false;
    }

    fn painting_shelf(&mut self, ui: &mut Ui, rect: Rect) {
        const CELL: f32 = 94.0;
        const TOOL: f32 = 88.0;
        const REVIEW: f32 = 290.0;
        let theme = self.theme;
        ui.painter().rect_filled(rect, 0.0, theme.panel);
        ui.interact(rect, egui::Id::unique("paint shelf"), egui::Sense::click());
        let (places, rolls) = (self.paint_places(), self.rolls_of(self.tabs[self.active].plate));
        if let Some(painting) = &mut self.painting
            && matches!(painting.hand, Some(Hand::Roll(slot)) if slot >= rolls.len())
        {
            painting.hand = None;
            self.choose_first_roll();
        }
        let Some(hand) = self.painting.as_ref().map(|painting| painting.hand) else { return };
        let left = rect.min.x + 10.0;
        let tools = [("paint eyes", Hand::Sticker(Sticker::Eyes)), ("paint mouth", Hand::Sticker(Sticker::Mouth)), ("paint cheeks", Hand::Sticker(Sticker::Cheeks)), ("paint smooth", Hand::Smooth)];
        let width = ((rect.width() - REVIEW - TOOL * tools.len() as f32 - 50.0) / places.len().max(1) as f32).min(CELL);
        let cell = |x: f32, width: f32| Rect::from_min_size(pos2(x, rect.min.y + 12.0), vec2(width - 4.0, rect.height() - 24.0));
        for (at, place) in places.iter().enumerate() {
            let area = cell(left + at as f32 * width, width);
            let slot = *place;
            let is_held = slot.is_some() && hand == slot.map(Hand::Roll);
            let color = slot.map(|slot| rolls[slot]);
            let response = self.control(ui, area, format!("paint roll {}", at + 1), true, egui::CursorIcon::PointingHand);
            self.held_cell(ui, area, is_held, response.hovered());
            theme.spool(ui.painter(), pos2(area.center().x, area.min.y + 45.0), 28.0, color);
            if color.is_none() {
                theme.icon(ui.painter(), pos2(area.center().x, area.min.y + 45.0), Icon::Plus, theme.text);
            }
            let name = color.map_or(text("paint.other_color"), color::name);
            theme.text(ui.painter(), pos2(area.center().x, area.max.y - 13.0), Align2::CENTER_CENTER, name, if is_held { semibold(12.5) } else { medium(12.5) }, if color.is_some() { theme.text } else { theme.muted }, width - 10.0);
            if response.clicked() {
                match slot {
                    Some(slot) => self.take(Hand::Roll(slot)),
                    None => self.show_popup(Popup::PaintRoll { at: area.left_top(), place: at }),
                }
            }
        }
        let line = left + places.len() as f32 * width + 8.0;
        ui.painter().line_segment([pos2(line, rect.min.y + 18.0), pos2(line, rect.max.y - 18.0)], Stroke::new(1.0, theme.line));
        for (at, (name, tool)) in tools.into_iter().enumerate() {
            let area = cell(line + 12.0 + at as f32 * TOOL, TOOL);
            let response = self.click(ui, area, name);
            self.held_cell(ui, area, hand == Some(tool), response.hovered());
            let middle = pos2(area.center().x, area.min.y + 45.0);
            let label = match tool {
                Hand::Sticker(kind) => {
                    let inks = self.sticker_colors(kind).map(|slot| slot.and_then(|slot| rolls.get(slot)).map_or(theme.text, |color| Theme::color(*color)));
                    match kind {
                        Sticker::Mouth => self.draw_sticker(ui.painter(), middle, 38.0, kind, inks),
                        _ => [-13.0, 13.0].iter().for_each(|x| self.draw_sticker(ui.painter(), middle + vec2(*x, 0.0), 21.0, kind, inks)),
                    }
                    sticker_name(kind)
                }
                _ => {
                    let wave = |rough: f32, y: f32| -> Vec<Pos2> { (0..=20).map(|step| middle + vec2(step as f32 * 2.2 - 22.0, y + rough * [0.0, 5.0, -3.0, 4.0, -5.0][step % 5])).collect() };
                    ui.painter().add(Shape::line(wave(1.0, -8.0), Stroke::new(1.5, theme.strong_line)));
                    ui.painter().add(Shape::line(wave(0.0, 8.0), Stroke::new(2.5, theme.text)));
                    text("paint.smooth")
                }
            };
            theme.text(ui.painter(), pos2(area.center().x, area.max.y - 13.0), Align2::CENTER_CENTER, label, if hand == Some(tool) { semibold(12.5) } else { medium(12.5) }, theme.text, TOOL - 6.0);
            if response.clicked() {
                self.take(tool);
            }
        }
        self.review_buttons(ui, Rect::from_min_max(pos2(rect.max.x - REVIEW, rect.min.y + 18.0), rect.max - vec2(14.0, 18.0)));
    }

    fn held_cell(&self, ui: &Ui, area: Rect, is_held: bool, is_hovered: bool) {
        let theme = self.theme;
        if is_held {
            ui.painter().rect(area, 6.0, theme.raised, Stroke::new(2.0, theme.accent), StrokeKind::Inside);
        } else if is_hovered {
            ui.painter().rect_filled(area, 6.0, theme.hover);
        }
    }

    fn turn_to_patch(&mut self) {
        const LEAST: f64 = 14.0;
        let mut camera = self.tabs[self.active].camera;
        let Some(painting) = &mut self.painting else { return };
        (painting.rings, painting.patch_face) = (None, None);
        let Some((at, _, changes)) = painting.current_patch() else { return };
        let Some((_, face, center)) = painting.patch_spot() else { return };
        let part = &painting.parts[at];
        let Some(kit) = &part.kit else { return };
        let surface = kit.surface();
        let faces = || changes.iter().map(|(face, _)| *face as usize).filter(|face| *face < surface.areas.len());
        let sum: glam::DVec3 = faces().map(|face| glam::Vec3::from(surface.normals[face]).as_dvec3() * f64::from(surface.areas[face])).sum();
        let placed = |point: [f32; 3]| part.transform.transform_point3(glam::Vec3::from(point).as_dvec3());
        let own = glam::Vec3::from(surface.normals[face as usize]).as_dvec3();
        let turned = |normal: DVec3| part.transform.transform_vector3(normal).normalize_or(DVec3::Y);
        let middle = placed(center);
        let mut points: Vec<DVec3> = faces().map(|face| placed(surface.centers[face])).collect();
        points.extend([DVec3::X, DVec3::Y, DVec3::Z].into_iter().flat_map(|axis| [middle - axis * LEAST, middle + axis * LEAST]));
        const MOST_SAMPLES: usize = 24;
        let every = (changes.len() / MOST_SAMPLES).max(1);
        let samples: Vec<(u32, [f32; 3])> = std::iter::once((face, center)).chain(faces().step_by(every).map(|face| (face as u32, surface.centers[face]))).collect();
        let mut best: Option<(usize, Camera, u32)> = None;
        for normal in [turned(sum), turned(own)] {
            for (yaw_away, pitch_away) in [(0.0, 0.0), (0.0, 25.0), (30.0, 10.0), (-30.0, 10.0), (0.0, -25.0), (60.0, 15.0), (-60.0, 15.0), (0.0, 50.0), (90.0, 20.0), (-90.0, 20.0)] {
                let yaw = normal.y.atan2(normal.x).to_degrees() + 180.0 + yaw_away;
                let pitch = (normal.z.clamp(-1.0, 1.0).asin().to_degrees() + pitch_away).clamp(-80.0, 80.0);
                camera.look(yaw, pitch, painting.bounds);
                camera.frame_points(&points, 0.5);
                let is_seen = |(face, center): &&(u32, [f32; 3])| painting.project(&camera, at, *center, *face).is_some_and(|pixel| painting.is_visible(&camera, at, *center, pixel));
                let mut seen = samples.iter().filter(is_seen);
                let Some(first) = seen.next() else { continue };
                let count = 1 + seen.count();
                if best.as_ref().is_none_or(|(most, _, _)| count > most + 2) {
                    best = Some((count, camera, first.0));
                }
            }
        }
        if let Some((_, best, face)) = best {
            painting.patch_face = Some((painting.patch, face));
            self.tabs[self.active].camera = best;
            self.painting_moved();
        } else {
            self.turn_to_hidden();
        }
    }

    fn leave_patch(&mut self) {
        let Some(painting) = &mut self.painting else { return };
        let Some((part, faces)) = painting.current_patch().map(|(part, _, changes)| (part, changes.iter().map(|(face, _)| *face).collect::<HashSet<u32>>())) else { return };
        let key = (painting.tab.clone(), painting.object.clone());
        if let Some(review) = &mut painting.parts[part].review {
            review.patches.retain(|(_, changes)| !changes.iter().all(|(face, _)| faces.contains(face)));
        }
        painting.left_stains.push((part, faces));
        self.left_stains.insert(key, painting.left_stains.clone());
        let count = painting.found(Shown::Patches).count();
        painting.revision += 1;
        painting.patch = painting.patch.min(count.saturating_sub(1));
        painting.shown = (count > 0).then_some(Shown::Patches);
        if count > 0 {
            self.turn_to_patch();
        }
    }

    fn next_patch(&mut self) {
        let Some(painting) = &mut self.painting else { return };
        let count = painting.found(Shown::Patches).count();
        if painting.shown == Some(Shown::Patches) && painting.patch + 1 >= count {
            (painting.shown, painting.patch) = (None, 0);
            return;
        }
        painting.patch = if painting.shown == Some(Shown::Patches) { painting.patch + 1 } else { 0 };
        painting.shown = Some(Shown::Patches);
        (painting.lit, painting.click) = (None, None);
        self.turn_to_patch();
    }

    fn turn_to_hidden(&mut self) {
        let camera = self.tabs[self.active].camera;
        let Some(painting) = &mut self.painting else { return };
        let Some(shown) = painting.shown else { return };
        if !painting.rings(&camera).is_empty() {
            return;
        }
        let first = painting.found(shown).next().and_then(|(at, found)| {
            let part = &painting.parts[at];
            let normal = glam::Vec3::from(*part.kit.as_ref()?.surface().normals.get(found.face as usize)?).as_dvec3();
            Some(part.transform.transform_vector3(normal).normalize_or(DVec3::Y))
        });
        let Some(normal) = first else { return };
        let bounds = painting.bounds;
        let (yaw, pitch) = (normal.y.atan2(normal.x).to_degrees(), normal.z.asin().to_degrees().clamp(-80.0, 80.0));
        let tab = &mut self.tabs[self.active];
        for yaw in [yaw, yaw + 180.0] {
            tab.camera.look(yaw, pitch, bounds);
            if tab.camera.forward().dot(normal) < 0.0 {
                break;
            }
        }
        tab.camera.frame_points(&bounds.corners(), 0.0);
        self.painting_moved();
    }

    pub fn painting_views(&mut self, yaw: f64, pitch: f64) {
        let Some(bounds) = self.painting.as_ref().map(|painting| painting.bounds) else { return };
        let camera = &mut self.tabs[self.active].camera;
        camera.look(yaw, pitch, bounds);
        camera.frame_points(&bounds.corners(), 0.0);
        self.painting_moved();
    }

    fn review_buttons(&mut self, ui: &mut Ui, rect: Rect) {
        let theme = self.theme;
        let Some(painting) = &self.painting else { return };
        let current = painting.shown;
        let rows = [
            (Shown::Specks, painting.found(Shown::Specks).count(), "show specks", "clean specks", text("paint.clean"), "step.clean"),
            (Shown::Patches, painting.found(Shown::Patches).count(), "show patches", "", "", ""),
            (Shown::Thin, painting.found(Shown::Thin).count(), "show thin", "widen thin", text("paint.widen"), "step.widen"),
        ];
        let mut y = rect.min.y + 8.0;
        let is_reviewed = painting.is_ready() && painting.parts.iter().all(|part| part.review.is_some());
        let turns_next = is_reviewed && painting.queue.is_empty() && painting.running.is_none() && painting.turns_next.is_some_and(|revision| revision != painting.revision);
        let too_thin: usize = painting.parts.iter().filter_map(|part| part.review.as_ref()).map(|review| review.too_thin).sum();
        let is_clean = is_reviewed && rows.iter().all(|row| row.1 == 0);
        if painting.is_ready() && (!is_reviewed || painting.cleaning.is_some()) {
            let words = text(if painting.cleaning.is_some() { "paint.cleaning" } else { "paint.counting" });
            self.ring(ui, pos2(rect.min.x + 12.0, y + 17.0), 7.0, &crate::progress::State::Waiting { ahead: None, who: None }, 0.0);
            theme.text(ui.painter(), pos2(rect.min.x + 30.0, y + 17.0), Align2::LEFT_CENTER, words, medium(13.5), theme.muted, rect.width() - 40.0);
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(if self.is_software() { 300 } else { 33 }));
            return;
        }
        if is_clean {
            let mark = pos2(rect.min.x + 12.0, y + 17.0);
            ui.painter().add(Shape::line(vec![mark + vec2(-5.0, 0.0), mark + vec2(-1.5, 4.0), mark + vec2(5.5, -4.0)], Stroke::new(2.0, theme.accent)));
            theme.text(ui.painter(), pos2(mark.x + 14.0, mark.y), Align2::LEFT_CENTER, text("paint.is_clean"), semibold(14.0), theme.accent, rect.width() - 30.0);
        }
        if is_reviewed && too_thin > 0 && rows.iter().filter(|row| row.1 > 0).count() < 2 {
            theme.text(ui.painter(), pos2(rect.min.x, rect.max.y - 6.0), Align2::LEFT_BOTTOM, &count("paint.too_thin", too_thin), medium(12.5), theme.muted, rect.width());
        }
        if turns_next && let Some(painting) = &mut self.painting {
            painting.turns_next = None;
            let count = painting.found(Shown::Patches).count();
            painting.patch = painting.patch.min(count.saturating_sub(1));
            painting.shown = (count > 0).then_some(Shown::Patches);
            if count > 0 {
                self.turn_to_patch();
            }
        }
        for (shown, found, name, action, action_label, step) in rows {
            if found == 0 {
                continue;
            }
            let is_shown = current == Some(shown);
            let row = Rect::from_min_size(pos2(rect.min.x, y), vec2(rect.width(), 34.0));
            y += 44.0;
            let label = match (shown, found > MOST_COUNTED) {
                (Shown::Specks, false) => count("paint.speck", found),
                (Shown::Patches, _) if is_shown => fill("paint.patch_at", &[("at", &(self.painting.as_ref().map_or(0, |painting| painting.patch) + 1).min(found).to_string()), ("count", &found.to_string())]),
                (Shown::Patches, _) => count("paint.patch", found),
                (Shown::Thin, false) => count("paint.thin", found),
                (Shown::Inside, _) => count("paint.inside", found),
                (Shown::Specks, true) => fill("paint.speck.many", &[("count", "99+")]),
                (Shown::Thin, true) => fill("paint.thin.many", &[("count", "99+")]),
            };
            let show = Rect::from_min_max(row.min, pos2(row.min.x + match (shown, is_shown) { (Shown::Patches, true) => 118.0, (Shown::Patches, false) => 166.0, _ => 138.0 }, row.max.y));
            if shown == Shown::Patches {
                if self.button(ui, show, name, &label, false) {
                    self.next_patch();
                }
            } else if self.button(ui, show, name, &label, false)
                && let Some(painting) = &mut self.painting
            {
                painting.shown = (!is_shown).then_some(shown);
                (painting.lit, painting.click) = (None, None);
                self.turn_to_hidden();
            }
            if is_shown {
                ui.painter().rect_stroke(show, 4.0, Stroke::new(2.0, theme.warning), StrokeKind::Inside);
            }
            let go = Rect::from_min_max(pos2(show.max.x + 8.0, row.min.y), row.max);
            let go = if shown == Shown::Patches && is_shown { Rect::from_min_max(go.min, pos2(row.max.x - 72.0, row.max.y)) } else { go };
            if shown == Shown::Patches && is_shown {
                let patch = self.painting.as_ref().and_then(|painting| painting.current_patch()).map(|(part, _, changes)| (part, Arc::clone(changes)));
                if let Some((part, changes)) = patch
                    && self.button(ui, go, "clean patch", text("paint.clean_this"), true)
                {
                    self.gesture += 1;
                    if let Some(painting) = &mut self.painting {
                        painting.turns_next = Some(painting.revision);
                    }
                    self.do_painting(Task { part, act: Act::Changes(changes), slots: [None; 2], gesture: self.gesture, step: "step.clean" });
                }
                let leave = Rect::from_min_max(pos2(row.max.x - 66.0, row.min.y), row.max);
                if self.button(ui, leave, "leave patch", text("paint.leave_this"), false) {
                    self.leave_patch();
                }
            }
            let changes = self.painting.as_ref().map(|painting| painting.changes(shown)).unwrap_or_default();
            if shown != Shown::Patches && !changes.is_empty() && self.button(ui, go, action, action_label, is_shown) {
                self.gesture += 1;
                if shown == Shown::Specks {
                    self.clean_specks(changes, self.gesture, CLEANING_ROUNDS);
                    continue;
                }
                for (part, changes) in changes {
                    self.do_painting(Task { part, act: Act::Changes(changes), slots: [None; 2], gesture: self.gesture, step });
                }
            }
        }
    }
}
