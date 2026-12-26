use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use eframe::egui::{self, Rect, Stroke, Ui, vec2};
use glam::DVec3;
use slicer_editor::{Item, Origin, Revision, StepId, effective};
use slicer_mcp::{Happening, Spot};
use slicer_model::{ObjectId, PlacementId, PlateId, SettingValue, SlotIndex};
use slicer_view::camera::{Bounds, Camera};

use crate::app::App;
use crate::drawer::Drawer;
use crate::text::{fill, text};
use crate::theme::semibold;

const GATHERS: Duration = Duration::from_millis(350);
const LONGEST_WAIT: Duration = Duration::from_millis(1500);
const STILL: Duration = Duration::from_millis(1500);
const FLIES: Duration = Duration::from_millis(650);
const MARKED: Duration = Duration::from_secs(6);
const SIGN: Duration = Duration::from_secs(12);
const LEAST_SHARE: f64 = 0.2;

type Values = BTreeMap<String, SettingValue>;

struct Known {
    revision: Revision,
    last_step: Option<StepId>,
    undone: usize,
    settings: HashMap<PlateId, Values>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Deed {
    #[default]
    Did,
    Undid,
    Redid,
}

#[derive(Clone, Default)]
struct Target {
    tab: String,
    plate: Option<PlateId>,
    pieces: Vec<PlacementId>,
    objects: Vec<ObjectId>,
    settings: Vec<(String, String)>,
    label: Option<String>,
    deed: Deed,
    spot: Option<Spot>,
    layer: Option<u32>,
    color: Option<SlotIndex>,
    is_person: bool,
}

struct Gathering {
    target: Target,
    first: Instant,
    last: Instant,
}

struct Flight {
    from: Camera,
    to: Camera,
    since: Instant,
}

struct Marked {
    plate: PlateId,
    before: Vec<(String, String)>,
    spot: Option<[f64; 3]>,
    color: Option<SlotIndex>,
    piece: Option<PlacementId>,
    is_person: bool,
    since: Instant,
}

#[derive(Default)]
pub struct Showing {
    known: HashMap<String, Known>,
    gathering: Option<Gathering>,
    sign: Option<(Target, Instant)>,
    flight: Option<Flight>,
    marked: Option<Marked>,
    asked: Option<Target>,
}

fn join<T: PartialEq>(all: &mut Vec<T>, more: Vec<T>) {
    for one in more {
        if !all.contains(&one) {
            all.push(one);
        }
    }
}

impl Target {
    fn add(&mut self, newer: Self) {
        let is_same_place = self.tab == newer.tab && (newer.plate.is_none() || self.plate == newer.plate);
        if !is_same_place {
            *self = newer;
            return;
        }
        join(&mut self.pieces, newer.pieces);
        join(&mut self.objects, newer.objects);
        for (key, before) in newer.settings {
            match self.settings.iter_mut().find(|(known, _)| *known == key) {
                Some((_, known)) if known.is_empty() => *known = before,
                Some(_) => {}
                None => self.settings.push((key, before)),
            }
        }
        self.label = newer.label.or(self.label.take());
        if newer.deed != Deed::Did {
            self.deed = newer.deed;
        }
        self.spot = newer.spot.or(self.spot.take());
        self.layer = newer.layer.or(self.layer);
        self.color = newer.color.or(self.color);
    }
}

impl Target {
    fn moves_pieces(&self) -> bool {
        self.settings.is_empty() || self.spot.is_some()
    }
}

fn words(value: Option<&SettingValue>) -> String {
    match value {
        None => text("claude.normal").to_owned(),
        Some(SettingValue::One(value)) => value.clone(),
        Some(SettingValue::Many(values)) => values.join(", "),
    }
}

fn steps(editor: &slicer_editor::Editor) -> (Option<StepId>, usize) {
    (editor.undo_steps().next().map(|step| step.id), editor.redo_steps().count())
}

fn eased(share: f64) -> f64 {
    share * share * (3.0 - 2.0 * share)
}

fn between(from: &Camera, to: &Camera, share: f64) -> Camera {
    let mix = |a: f64, b: f64| a + (b - a) * share;
    Camera { eye: from.eye.lerp(to.eye, share), yaw: mix(from.yaw, to.yaw), pitch: mix(from.pitch, to.pitch), focus_depth: mix(from.focus_depth, to.focus_depth), ..*to }
}

impl Showing {
    fn gather(&mut self, target: Target) {
        let now = Instant::now();
        match &mut self.gathering {
            Some(gathering) => {
                gathering.target.add(target);
                gathering.last = now;
            }
            None => self.gathering = Some(Gathering { target, first: now, last: now }),
        }
    }

    pub fn happened(&mut self, happening: Happening) {
        let mut objects: Vec<ObjectId> = Vec::new();
        join(&mut objects, happening.parts.into_iter().map(|(object, _)| object).collect());
        let settings = happening.settings.into_iter().map(|key| (key, String::new())).collect();
        let label = Some(happening.label).filter(|label| happening.is_change && !label.is_empty());
        let Happening { tab, plate, pieces, spot, layer, color, .. } = Happening { parts: Vec::new(), settings: Vec::new(), label: String::new(), ..happening };
        self.gather(Target { tab, plate, pieces, objects, settings, label, deed: Deed::Did, spot, layer, color, is_person: false });
    }

    fn marked_now(&self) -> Option<&Marked> {
        self.marked.as_ref().filter(|marked| marked.since.elapsed() < MARKED)
    }

    pub fn waits_on(&self, tab: &str, plate: &PlateId) -> bool {
        self.sign.as_ref().is_some_and(|(target, _)| target.tab == tab && target.plate.as_ref() == Some(plate))
    }

    pub fn marked_color(&self, plate: &PlateId) -> Option<SlotIndex> {
        self.marked_now().filter(|marked| marked.plate == *plate)?.color
    }

    pub fn look_at(&mut self, tab: String, object: ObjectId) {
        self.asked = Some(Target { tab, objects: vec![object], is_person: true, ..Target::default() });
    }

    pub fn describe(&self) -> String {
        format!("{}{}{}{}", if self.gathering.is_some() { "gathering" } else { "" }, if self.flight.is_some() { "flying" } else { "" }, if self.sign.is_some() { "sign" } else { "" }, if self.marked.is_some() { "marked" } else { "" })
    }

    pub fn value_before(&self, plate: &PlateId, key: &str) -> Option<(&str, f32)> {
        let marked = self.marked.as_ref().filter(|marked| marked.plate == *plate)?;
        let left = MARKED.checked_sub(marked.since.elapsed())?;
        let before = marked.before.iter().find(|(known, _)| known == key)?;
        Some((&before.1, (left.as_secs_f32() / 1.5).min(1.0)))
    }
}

impl App {
    fn gather_changes(&mut self) {
        let mut found = Vec::new();
        let files = self.desk.workspace().tabs();
        self.showing.known.retain(|id, _| files.iter().any(|file| file.id == *id));
        for file in self.desk.workspace().tabs() {
            let revision = file.editor.revision();
            let document = file.editor.document();
            let known = self.showing.known.get(&file.id);
            if known.is_some_and(|known| known.revision == revision) {
                continue;
            }
            if let Some(known) = known {
                let changes = file.editor.changed_since(known.revision);
                let mut target = Target { tab: file.id.clone(), ..Target::default() };
                for change in changes.into_iter().filter(|change| change.origin == Origin::Claude) {
                    target.label = Some(change.label);
                    let home = |object: &ObjectId| document.plates.iter().find(|plate| plate.placements.iter().any(|piece| piece.object == *object)).map(|plate| plate.id.clone());
                    match change.item {
                        Item::Piece(id) | Item::PieceColors(id) => {
                            target.plate = document.plates.iter().find(|plate| plate.placements.iter().any(|piece| piece.id == id)).map(|plate| plate.id.clone()).or(target.plate);
                            target.pieces.push(id);
                        }
                        Item::Object(id) | Item::Part(id, _) => {
                            target.plate = target.plate.or_else(|| home(&id));
                            join(&mut target.objects, vec![id]);
                        }
                        Item::Settings(id) => {
                            let now = document.plates.iter().find(|plate| plate.id == id).map(|plate| &plate.settings.process.changes);
                            let before = known.settings.get(&id);
                            for key in now.into_iter().chain(before).flat_map(|values| values.keys()) {
                                let old = before.and_then(|values| values.get(key));
                                let usual = || {
                                    let mut used = document.plates.iter().find(|plate| plate.id == id)?.settings.process.clone();
                                    used.changes.remove(key);
                                    effective(&document.profiles, &used, key).cloned()
                                };
                                if old != now.and_then(|values| values.get(key)) && !target.settings.iter().any(|(known, _)| known == key) {
                                    target.settings.push((key.clone(), words(old.cloned().or_else(usual).as_ref())));
                                }
                            }
                            target.plate.get_or_insert(id);
                        }
                        Item::Plate(id) | Item::Label(id) | Item::Machine(id) | Item::Palette(id) | Item::Pieces(id) | Item::Purge(id) => {
                            target.plate.get_or_insert(id);
                        }
                        _ => {}
                    }
                }
                let (last_step, undone) = steps(&file.editor);
                target.deed = if undone > known.undone && last_step < known.last_step {
                    Deed::Undid
                } else if undone < known.undone && last_step > known.last_step {
                    Deed::Redid
                } else {
                    Deed::Did
                };
                if target.label.is_some() {
                    found.push(target);
                }
            }
            let settings = document.plates.iter().map(|plate| (plate.id.clone(), plate.settings.process.changes.clone())).collect();
            let (last_step, undone) = steps(&file.editor);
            self.showing.known.insert(file.id.clone(), Known { revision, last_step, undone, settings });
        }
        found.into_iter().for_each(|target| self.showing.gather(target));
    }

    pub fn follow_showing(&mut self, ctx: &egui::Context) {
        self.gather_changes();
        self.fly(ctx);
        if self.showing.marked.as_ref().is_some_and(|marked| marked.since.elapsed() > MARKED) {
            self.showing.marked = None;
        }
        if self.showing.sign.as_ref().is_some_and(|(target, since)| since.elapsed() > SIGN || !self.tabs.iter().any(|tab| tab.id == target.tab)) {
            self.showing.sign = None;
        }
        if self.showing.flight.is_none()
            && !self.is_preparing()
            && let Some(target) = self.showing.asked.take()
            && self.tabs.get(self.active).is_some_and(|tab| tab.id == target.tab)
        {
            self.go_to(target);
        }
        let Some(gathering) = &self.showing.gathering else { return };
        let is_due = gathering.last.elapsed() >= GATHERS || gathering.first.elapsed() >= LONGEST_WAIT;
        let is_built = self.tabs.iter().any(|tab| tab.id == gathering.target.tab && !tab.preparing);
        if !is_due || !is_built || self.showing.flight.is_some() || self.filling {
            return ctx.request_repaint_after(Duration::from_millis(80));
        }
        let Some(gathering) = self.showing.gathering.take() else { return };
        let words = self.words_for(&gathering.target);
        let can_undo = gathering.target.label.is_some() && gathering.target.deed != Deed::Undid;
        self.presence.touched(Some(&gathering.target.tab), gathering.target.plate.as_ref());
        self.presence.say(words, can_undo.then(|| (gathering.target.tab.clone(), self.revision_of(&gathering.target.tab))));
        if self.is_person_busy() || self.ahead.touched.elapsed() < STILL {
            let is_in_sight = self.is_in_sight(&gathering.target);
            self.showing.sign = (!is_in_sight).then(|| (gathering.target, Instant::now()));
        } else {
            self.go_to(gathering.target);
        }
    }

    fn items_of(&self, target: &Target) -> Vec<usize> {
        let view = self.tabs[self.active].view();
        let is_meant = |at: &usize| target.pieces.contains(&view.items[*at]) || view.object_of(*at).is_some_and(|object| target.objects.contains(object));
        (0..view.items.len()).filter(is_meant).collect()
    }

    fn is_in_sight(&self, target: &Target) -> bool {
        let Some(tab) = self.tabs.get(self.active).filter(|tab| tab.id == target.tab) else { return false };
        let is_here = target.plate.as_ref().is_none_or(|plate| tab.view().id == *plate);
        let bounds = self.items_of(target).into_iter().filter_map(|item| tab.view().item_bounds(item));
        is_here && target.settings.is_empty() && target.spot.is_none() && target.layer.is_none() && bounds.into_iter().all(|bounds| tab.is_in_view(bounds))
    }

    fn go_to(&mut self, target: Target) {
        let Some(at) = self.tabs.iter().position(|tab| tab.id == target.tab) else { return };
        self.showing.sign = None;
        if at != self.active || self.painting.is_some() || self.shaping.is_some() {
            self.leave_shaping();
            self.show_tab(at);
        }
        let tab = &mut self.tabs[self.active];
        if let Some(plate) = target.plate.as_ref().and_then(|plate| tab.plates.iter().position(|view| view.id == *plate)).filter(|plate| *plate != tab.plate) {
            tab.select_plate(plate);
            self.ui.close();
            self.ui.drop_positions();
        }
        let items = self.items_of(&target);
        let has_name = |key: &&(String, String)| crate::notices::setting_words(&key.0) != key.0;
        let is_own_doing = |key: &&(String, String)| !matches!(key.0.as_str(), "wipe_tower_x" | "wipe_tower_y");
        let named = || target.settings.iter().filter(is_own_doing);
        let setting = named().find(has_name).or(named().next());
        if let Some((key, _)) = setting.filter(|_| items.is_empty() || !target.moves_pieces()) {
            self.work.is_checking = false;
            self.ui.drawer = Some(Drawer::searching(&crate::notices::setting_words(key)));
        }
        if let Some(layer) = target.layer {
            self.show_layer(layer as usize);
        } else if (target.spot.is_some() || !items.is_empty()) && self.work.layers.is_some() {
            self.show_layers(false);
        }
        match &target.spot {
            Some(spot) => self.look_at_spot(spot, target.label.is_some()),
            None if !items.is_empty() => self.look_at_pieces(&items),
            None => {}
        }
        let plate = self.tabs[self.active].view().id.clone();
        let spot = target.spot.filter(|_| target.label.is_none()).map(|spot| spot.point);
        let piece = items.first().and_then(|item| self.tabs[self.active].view().items.get(*item)).cloned();
        let color = target.color.filter(|_| target.settings.is_empty() && items.is_empty());
        self.showing.marked = Some(Marked { plate, is_person: target.is_person, before: target.settings, spot, color, piece, since: Instant::now() });
    }

    pub fn zoom_to(&mut self, spot: &Spot) {
        self.look_at_spot(spot, false);
    }

    fn look_at_spot(&mut self, spot: &Spot, is_change: bool) {
        const LEAST: f64 = 9.0;
        let tab = &mut self.tabs[self.active];
        let item = tab.view().items.iter().position(|item| *item == spot.piece);
        let bounds = item.and_then(|item| tab.view().item_bounds(item));
        tab.item = item.or(tab.item);
        let point = DVec3::from(spot.point);
        let around = DVec3::splat(bounds.map_or(LEAST, |bounds| (bounds.diagonal() * if is_change { 0.3 } else { 0.12 }).max(LEAST)));
        let mut to = tab.camera;
        to.limits = tab.view().bounds();
        let outward = spot.from.map(DVec3::from).or_else(|| Some(point - bounds?.center())).unwrap_or(-to.forward()).normalize_or(-to.forward());
        let sees_it = spot.from.is_none() && outward.dot(-to.forward()) > 0.2;
        if !sees_it {
            let turned = outward.y.atan2(outward.x) + std::f64::consts::PI;
            let nearest = turned + ((to.yaw - turned) / std::f64::consts::TAU).round() * std::f64::consts::TAU;
            (to.yaw, to.pitch) = (nearest, outward.z.clamp(-1.0, 1.0).asin().clamp(-0.4, 1.4));
        }
        to.frame_points(&Bounds { min: point - around, max: point + around }.corners(), 0.3);
        self.fly_to(to);
    }

    fn fly_to(&mut self, to: Camera) {
        if self.system_theme.is_still {
            self.tabs[self.active].camera = to;
        } else {
            self.showing.flight = Some(Flight { from: self.tabs[self.active].camera, to, since: Instant::now() });
        }
    }

    pub fn claude_spot(&self, ui: &Ui, rect: Rect) {
        const RING: f32 = 18.0;
        let tab = &self.tabs[self.active];
        let Some(marked) = self.showing.marked_now().filter(|marked| !marked.is_person && marked.plate == tab.view().id) else { return };
        let strength = ((MARKED - marked.since.elapsed().min(MARKED)).as_secs_f32() / 1.5).min(1.0);
        let painter = ui.painter().with_clip_rect(rect);
        let item = marked.piece.as_ref().and_then(|piece| tab.view().items.iter().position(|item| item == piece));
        if let Some(bounds) = item.and_then(|item| tab.view().item_bounds(item)) {
            let above = bounds.corners().into_iter().filter_map(|corner| tab.camera.project(corner)).fold((f64::INFINITY, 0.0, 0.0), |(top, sum, count), at| (at.y.min(top), sum + at.x, count + 1.0));
            if above.2 > 0.0 {
                let at = rect.min + vec2((above.1 / above.2) as f32, (above.0 as f32 - 16.0).max(16.0));
                let galley = painter.layout_no_wrap("Claude".to_owned(), semibold(12.5), self.theme.on_claude.gamma_multiply(strength));
                let tag = Rect::from_center_size(at, galley.size() + vec2(18.0, 8.0));
                painter.rect_filled(tag, 5.0, self.theme.claude.gamma_multiply(strength));
                painter.galley(tag.min + vec2(9.0, 4.0), galley, self.theme.on_claude);
            }
            ui.ctx().request_repaint_after(Duration::from_millis(60));
        }
        let Some(at) = marked.spot.and_then(|spot| tab.camera.project(DVec3::from(spot))) else { return };
        let at = rect.min + vec2(at.x as f32, at.y as f32);
        painter.circle_stroke(at, RING, Stroke::new(6.0, self.theme.panel.gamma_multiply(strength)));
        painter.circle_stroke(at, RING, Stroke::new(3.0, self.theme.claude.gamma_multiply(strength)));
        ui.ctx().request_repaint_after(Duration::from_millis(60));
    }

    fn look_at_pieces(&mut self, items: &[usize]) {
        let tab = &mut self.tabs[self.active];
        let objects: Vec<Option<&ObjectId>> = items.iter().map(|item| tab.view().object_of(*item)).collect();
        if objects.iter().all(|object| *object == objects[0]) {
            tab.item = Some(items[0]);
        }
        let points: Vec<DVec3> = items.iter().filter_map(|item| tab.view().item_bounds(*item)).flat_map(|bounds| bounds.corners()).collect();
        let seen: Vec<_> = points.iter().filter_map(|point| tab.camera.project(*point)).collect();
        let (low, high) = seen.iter().fold((glam::DVec2::INFINITY, glam::DVec2::NEG_INFINITY), |(low, high), point| (low.min(*point), high.max(*point)));
        let is_whole = seen.len() == points.len() && low.min_element() >= 0.0 && high.x <= tab.camera.viewport.x && high.y <= tab.camera.viewport.y;
        if points.is_empty() || (is_whole && ((high - low) / tab.camera.viewport).max_element() >= LEAST_SHARE) {
            return;
        }
        let mut to = tab.camera;
        to.limits = tab.view().bounds();
        to.frame_points(&points, 0.62);
        self.fly_to(to);
    }

    fn fly(&mut self, ctx: &egui::Context) {
        let Some(flight) = &self.showing.flight else { return };
        if self.ahead.touched > flight.since || self.tabs.is_empty() {
            self.showing.flight = None;
            return;
        }
        let share = (flight.since.elapsed().as_secs_f64() / FLIES.as_secs_f64()).min(1.0);
        self.tabs[self.active].camera = between(&flight.from, &flight.to, eased(share));
        if share >= 1.0 {
            self.showing.flight = None;
        }
        ctx.request_repaint();
    }

    pub fn marks_item(&self, item: usize) -> bool {
        let view = self.tabs[self.active].view();
        self.showing.marked_now().is_some_and(|marked| !marked.is_person && marked.plate == view.id && marked.piece.as_ref() == view.items.get(item))
    }

    fn revision_of(&self, tab: &str) -> Revision {
        self.desk.workspace().tabs().iter().find(|file| file.id == tab).map_or(Revision(0), |file| file.editor.revision())
    }

    pub fn has_claude_sign(&self) -> bool {
        self.showing.sign.is_some()
    }

    pub fn drop_claude_sign(&mut self) {
        (self.showing.sign, self.showing.marked, self.showing.gathering) = (None, None, None);
    }

    pub fn see_claude(&mut self) {
        if let Some((target, _)) = self.showing.sign.take() {
            self.go_to(target);
        }
    }

    fn words_for(&self, target: &Target) -> String {
        let place = self.tabs.iter().find(|tab| tab.id == target.tab).and_then(|tab| {
            let at = tab.plates.iter().position(|view| Some(&view.id) == target.plate.as_ref())?;
            (tab.plates.len() > 1).then(|| tab.label(at))
        });
        match (&target.label, place) {
            (None, Some(place)) => fill("claude.points_at", &[("place", &place)]),
            (None, None) => text("claude.points").to_owned(),
            (Some(label), place) => {
                let key = match target.deed {
                    Deed::Did => "claude.changed",
                    Deed::Undid => "claude.undid",
                    Deed::Redid => "claude.redid",
                };
                let words = fill(key, &[("step", label)]);
                place.map_or(words.clone(), |place| fill("claude.in_place", &[("words", &words), ("place", &place)]))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_changes_in_one_place_become_one() {
        let target = |plate: &str, piece: &str| Target { tab: "d1".into(), plate: Some(PlateId(plate.into())), pieces: vec![PlacementId(piece.into())], settings: vec![("wall_loops".into(), "2".into())], ..Target::default() };
        let mut showing = Showing::default();
        showing.gather(target("p1", "a"));
        showing.gather(Target { settings: vec![("wall_loops".into(), "3".into())], ..target("p1", "b") });
        let gathered = &showing.gathering.as_ref().expect("gathered").target;
        assert_eq!((gathered.pieces.len(), gathered.settings.as_slice()), (2, &[("wall_loops".to_owned(), "2".to_owned())][..]));
        showing.gather(target("p2", "c"));
        assert_eq!(showing.gathering.expect("gathered").target.pieces, [PlacementId("c".into())]);
    }

    #[test]
    fn a_flight_starts_and_ends_where_it_should() {
        let limits = slicer_view::camera::Bounds { min: DVec3::ZERO, max: DVec3::splat(100.0) };
        let from = Camera::new(limits, glam::DVec2::new(800.0, 600.0));
        let mut to = from;
        to.eye += DVec3::X * 50.0;
        assert_eq!(between(&from, &to, eased(0.0)).eye, from.eye);
        assert_eq!(between(&from, &to, eased(1.0)).eye, to.eye);
    }
}
