use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, Align2, Color32, ColorImage, Pos2, Rect, Shape, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, pos2, vec2};
use glam::DVec3;
use slicer_editor::Origin;
use slicer_mcp::{Look, ModelWish, USUAL_SIZE};
use slicer_model::{Mesh, Paint, PlateId};
use slicer_view::camera::Bounds;
use slicer_view::geometry::Geometry;
use slicer_view::scene::Colors;

use crate::app::App;
use crate::gpu::{Item, PALETTE, View};
use crate::text::{fill, text};
use crate::theme::{Icon, regular, semibold};

const PACE: Duration = Duration::from_millis(100);
const CLAY: f32 = 0.66;
const CARD: egui::Vec2 = egui::Vec2 { x: 308.0, y: 74.0 };
const GAP: f32 = 12.0;
const PICTURE_ROOM: f32 = 76.0;

struct Formed {
    id: String,
    mesh: Arc<Mesh>,
    shape: Option<(Arc<Geometry>, Colors)>,
}

#[derive(Default)]
pub struct Makings {
    formed: Vec<Formed>,
    photos: Vec<(String, TextureHandle)>,
    known: Vec<String>,
    framed: Vec<(String, [f64; 2])>,
}

struct Shown {
    id: String,
    name: String,
    center: [f64; 2],
    size: f64,
    look: Look,
}

pub fn is_picture(path: &Path) -> bool {
    path.extension().is_some_and(|ending| ["png", "jpg", "jpeg"].iter().any(|known| ending.eq_ignore_ascii_case(known)))
}

fn remaining(left: Duration) -> String {
    let seconds = left.as_secs();
    match seconds {
        0..10 => text("making.nearly").to_owned(),
        10..60 => text("making.under_a_minute").to_owned(),
        _ => fill("making.left", &[("minutes", &seconds.div_ceil(60).to_string())]),
    }
}

fn share(look: &Look) -> Option<f32> {
    let (left, passed) = (look.left()?.as_secs_f32(), look.began.elapsed().as_secs_f32());
    Some((passed / (passed + left.max(1.0))).min(0.99)).filter(|_| look.behind.is_none())
}

fn stage_words(look: &Look) -> String {
    let first = match &look.behind {
        Some(behind) => fill("making.waiting_for", &[("what", behind)]),
        None => look.stage.words(),
    };
    match look.left().filter(|_| look.behind.is_none()) {
        Some(left) => format!("{first} · {}", remaining(left)),
        None => first,
    }
}

fn highest(mesh: &Mesh) -> f64 {
    mesh.vertices.iter().map(|vertex| f64::from(vertex[2])).fold(0.0, f64::max)
}

impl Makings {
    pub fn geometries(&self) -> impl Iterator<Item = &Arc<Geometry>> {
        self.formed.iter().filter_map(|formed| formed.shape.as_ref().map(|(geometry, _)| geometry))
    }

    fn photo(&self, id: &str) -> Option<&TextureHandle> {
        self.photos.iter().find(|(known, _)| known == id).map(|(_, photo)| photo)
    }
}

impl App {
    pub fn make_from_picture(&mut self, tab: String, plate: PlateId, path: PathBuf) {
        let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let label = fill("making.step", &[("name", &name)]);
        self.desk.make_model(ModelWish { tab, plate, name, longest_side: USUAL_SIZE, origin: Origin::Person, label }, &path);
        self.ctx.request_repaint();
    }

    pub fn follow_makings(&mut self, ctx: &egui::Context) {
        if let Some(problem) = self.desk.workspace_mut().take_never_begun().pop() {
            self.alert(problem, None);
        }
        if let Some(made) = self.desk.workspace_mut().take_made().pop() {
            let is_here = self.tabs.get(self.active).is_some_and(|tab| tab.id == made.tab);
            let words = match made.doubts {
                0 => fill("making.ready", &[("name", &made.name)]),
                _ => fill("making.ready_check", &[("name", &made.name)]),
            };
            self.tell(words, (!is_here).then(|| crate::telling::Remedy::ShowTab(made.tab.clone())));
            if made.doubts > 0 && is_here {
                self.open_check();
            }
        }
        let going: Vec<_> = self
            .desk
            .workspace()
            .makings()
            .iter()
            .map(|making| (making.id.clone(), making.wish.tab.clone(), making.wish.plate.clone(), Arc::clone(&making.photo), making.look().shape))
            .collect();
        let is_going = |id: &str| going.iter().any(|(known, ..)| known == id);
        self.makings.formed.retain(|formed| is_going(&formed.id));
        self.makings.photos.retain(|(id, _)| is_going(id));
        self.makings.known.retain(|id| is_going(id));
        self.makings.framed.retain(|(id, _)| is_going(id));
        for (id, tab, plate, photo, shape) in going {
            if !self.makings.known.contains(&id) {
                self.makings.known.push(id.clone());
                let pixels: Vec<u8> = photo.pixels.iter().flatten().copied().collect();
                let image = ColorImage::from_rgba_unmultiplied([photo.width, photo.height], &pixels);
                self.makings.photos.push((id.clone(), ctx.load_texture("photo of a model", image, TextureOptions::LINEAR)));
                if self.tabs.get(self.active).is_some_and(|own| own.id == tab) {
                    self.lead_to_plate(tab, plate);
                }
            }
            if let Some(mesh) = shape {
                self.form(id, mesh);
            }
        }
        if !self.makings.known.is_empty() {
            ctx.request_repaint_after(PACE);
        }
    }

    fn form(&mut self, id: String, mesh: Arc<Mesh>) {
        if let Some(formed) = self.makings.formed.iter_mut().find(|formed| formed.id == id) {
            if Arc::ptr_eq(&formed.mesh, &mesh) {
                return;
            }
            formed.mesh = Arc::clone(&mesh);
        } else {
            self.makings.formed.push(Formed { id: id.clone(), mesh: Arc::clone(&mesh), shape: None });
        }
        let own = Arc::clone(&mesh);
        let build = move || {
            let paint = Paint::default();
            let geometry = Geometry::build(&own, &paint);
            let colors = geometry.colors(&own, &paint, 1)?;
            Some((Arc::new(geometry), Colors(Arc::new(colors))))
        };
        self.later(build, move |app, built| {
            let is_same = |formed: &&mut Formed| formed.id == id && Arc::ptr_eq(&formed.mesh, &mesh);
            if let (Some(formed), Some(Some(shape))) = (app.makings.formed.iter_mut().find(is_same), built) {
                formed.shape = Some(shape);
            }
        });
    }

    fn makings_here(&self) -> Vec<Shown> {
        let (tab, plate) = self.place();
        let makings = self.desk.workspace().makings().iter().filter(|making| making.wish.tab == tab && making.wish.plate == plate);
        makings.map(|making| Shown { id: making.id.clone(), name: making.wish.name.clone(), center: making.center, size: making.wish.longest_side, look: making.look() }).collect()
    }

    pub fn is_making_here(&self) -> bool {
        !self.makings_here().is_empty()
    }

    pub fn add_makings(&self, view: &mut View, first_mesh: usize) {
        if self.work.layers.is_some() || self.makings.formed.is_empty() {
            return;
        }
        let palette = Arc::new(vec![[CLAY, CLAY, CLAY, 1.0]; PALETTE]);
        let meshes: Vec<&Arc<Geometry>> = self.makings.geometries().collect();
        for shown in self.makings_here() {
            let Some((geometry, colors)) = self.makings.formed.iter().find(|formed| formed.id == shown.id).and_then(|formed| formed.shape.as_ref()) else { continue };
            let Some(mesh) = meshes.iter().position(|known| Arc::ptr_eq(known, geometry)) else { continue };
            let model = glam::Mat4::from_translation(DVec3::new(shown.center[0], shown.center[1], 0.0).as_vec3());
            view.items.push(Item { piece: 0, mesh: first_mesh + mesh, level: 0, model, colors: colors.clone(), palette: Arc::clone(&palette) });
        }
    }

    pub fn frame_makings(&mut self) {
        if self.is_person_busy() || self.work.layers.is_some() {
            return;
        }
        for shown in self.makings_here() {
            let key = (shown.id, shown.center);
            if self.makings.framed.contains(&key) {
                continue;
            }
            let (foot, half) = (DVec3::new(shown.center[0], shown.center[1], 0.0), shown.size / 2.0);
            let around = Bounds { min: foot - DVec3::new(half, half, 0.0), max: foot + DVec3::new(half, half, shown.size) };
            self.tabs[self.active].show_also(around);
            self.makings.framed.push(key);
        }
    }

    fn ends_on_screen(&self, rect: Rect, shown: &Shown) -> Option<[Pos2; 2]> {
        let formed = self.makings.formed.iter().find(|formed| formed.id == shown.id && formed.shape.is_some());
        let height = formed.map_or(shown.size, |formed| highest(&formed.mesh));
        let camera = &self.tabs[self.active].camera;
        let screen = |z: f64| camera.project(DVec3::new(shown.center[0], shown.center[1], z)).map(|at| rect.min + vec2(at.x as f32, at.y as f32));
        Some([screen(height)?, screen(0.0)?])
    }

    pub fn makings_photos(&self, ui: &Ui, rect: Rect) {
        if self.work.layers.is_some() {
            return;
        }
        for shown in self.makings_here() {
            let is_drawn = self.makings.formed.iter().any(|formed| formed.id == shown.id && formed.shape.is_some());
            if let Some([top, foot]) = self.ends_on_screen(rect, &shown).filter(|_| !is_drawn) {
                self.photo_standing(ui, rect, &shown, top, foot);
            }
        }
    }

    pub fn makings_overlay(&mut self, ui: &mut Ui, rect: Rect) {
        if self.work.layers.is_some() || self.painting.is_some() || self.shaping.is_some() {
            return;
        }
        let mut taken: Vec<Rect> = Vec::new();
        for shown in self.makings_here() {
            let Some([top, _]) = self.ends_on_screen(rect, &shown) else { continue };
            let room = rect.shrink(GAP);
            let low = pos2(room.min.x, room.min.y + self.space_for_claude());
            let size = self.card_size(ui, &shown);
            let mut card = Rect::from_min_size(pos2(top.x - size.x / 2.0, top.y - size.y - GAP), size);
            let into = |card: Rect| Rect::from_min_size(pos2(card.min.x.min(room.max.x - size.x).max(low.x), card.min.y.min(room.max.y - size.y).max(low.y)), size);
            card = into(card);
            while let Some(other) = taken.iter().find(|other| other.intersects(card)) {
                card = card.translate(vec2(0.0, other.max.y + 6.0 - card.min.y));
            }
            taken.push(card);
            self.making_card(ui, card, &shown);
        }
    }

    fn failure_words(&self, ui: &Ui, failure: &str) -> Arc<egui::Galley> {
        ui.painter().layout(failure.to_owned(), regular(12.0), self.theme.warning, CARD.x - PICTURE_ROOM - 10.0)
    }

    fn card_size(&self, ui: &Ui, shown: &Shown) -> egui::Vec2 {
        let words = shown.look.failure.as_ref().map_or(0.0, |failure| self.failure_words(ui, failure).size().y);
        vec2(CARD.x, CARD.y.max(33.0 + words + 10.0))
    }

    fn photo_standing(&self, ui: &Ui, rect: Rect, shown: &Shown, top: Pos2, foot: Pos2) {
        let Some(photo) = self.makings.photo(&shown.id) else { return };
        let [wide, high] = photo.size().map(|side| side as f32);
        let tall = (foot.y - top.y).abs().max(48.0);
        let size = vec2(tall * wide / high.max(1.0), tall);
        let place = Rect::from_min_max(pos2(foot.x - size.x / 2.0, foot.y - size.y), pos2(foot.x + size.x / 2.0, foot.y));
        let painter = ui.painter().with_clip_rect(rect);
        let whole = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
        painter.image(photo.id(), place, whole, Color32::WHITE.gamma_multiply(0.72));
        painter.rect_stroke(place, 3.0, Stroke::new(1.5, self.theme.accent), StrokeKind::Outside);
    }

    fn making_card(&mut self, ui: &mut Ui, card: Rect, shown: &Shown) {
        let theme = self.theme;
        self.cover(ui, card, &format!("making {}", shown.id));
        theme.popup(ui.painter(), card);
        let picture = Rect::from_min_size(card.min + vec2(9.0, 9.0), vec2(56.0, 56.0));
        ui.painter().rect_filled(picture, 4.0, theme.panel);
        if let Some(photo) = self.makings.photo(&shown.id) {
            let [wide, high] = photo.size().map(|side| side as f32);
            let size = vec2(wide, high) * (picture.width() / wide.max(high).max(1.0));
            let whole = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
            ui.painter().image(photo.id(), Rect::from_center_size(picture.center(), size), whole, Color32::WHITE);
        }
        let left = picture.max.x + 11.0;
        let has_failed = shown.look.failure.is_some();
        let beside = if has_failed { 66.0 } else { 38.0 };
        let width = card.max.x - beside - left;
        theme.text(ui.painter(), pos2(left, card.min.y + 19.0), Align2::LEFT_CENTER, &shown.name, semibold(14.0), theme.text, width);
        let close = pos2(card.max.x - 20.0, card.min.y + 20.0);
        if let Some(failure) = &shown.look.failure {
            let words = self.failure_words(ui, failure);
            ui.painter().with_clip_rect(card.shrink(4.0)).galley(pos2(left, card.min.y + 33.0), words, theme.warning);
            let again = self.icon_button(ui, close - vec2(28.0, 0.0), 13.0, "make again", Icon::Undo, true);
            if again.on_hover_text(text("making.again")).clicked() {
                self.desk.make_again(&shown.id);
            }
        } else {
            theme.text(ui.painter(), pos2(left, card.min.y + 38.0), Align2::LEFT_CENTER, &stage_words(&shown.look), regular(12.5), theme.text, card.max.x - left - 10.0);
            self.making_line(ui, Rect::from_min_max(pos2(left, card.max.y - 18.0), pos2(card.max.x - 12.0, card.max.y - 12.0)), share(&shown.look));
        }
        let label = if has_failed { "making.close" } else { "making.cancel" };
        if self.icon_button(ui, close, 13.0, "cancel making", Icon::Close, true).on_hover_text(text(label)).clicked() {
            self.desk.workspace_mut().stop_making(&shown.id);
        }
    }

    fn making_line(&self, ui: &Ui, line: Rect, share: Option<f32>) {
        let theme = self.theme;
        ui.painter().rect_filled(line, 3.0, theme.line);
        let clock = ui.input(|input| input.time);
        let done = match share {
            Some(share) => Rect::from_min_size(line.min, vec2(line.width() * share, line.height())),
            None => {
                let at = line.min.x + (line.width() * 0.75) * (0.5 - 0.5 * (clock * std::f64::consts::TAU / 2.4).cos()) as f32;
                Rect::from_min_size(pos2(at, line.min.y), vec2(line.width() * 0.25, line.height()))
            }
        };
        ui.painter().add(Shape::rect_filled(done, 3.0, theme.accent));
    }

    pub fn describe_makings(&self) -> String {
        let making = |making: &slicer_mcp::Making| {
            let look = making.look();
            let triangles = look.shape.as_ref().map_or(0, |shape| shape.triangles.len());
            let is_drawn = self.makings.formed.iter().any(|formed| formed.id == making.id && formed.shape.is_some());
            format!("{}:{:?}:{triangles}:{is_drawn}:{:?}", making.wish.name, look.stage, look.failure)
        };
        format!("{:?}", self.desk.workspace().makings().iter().map(making).collect::<Vec<_>>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_are_known_by_their_ending() {
        assert!(["/a.png", "/a.JPG", "/a.jpeg"].iter().all(|path| is_picture(Path::new(path))));
        assert!(!["/a.stl", "/png", "/a.png.part"].iter().any(|path| is_picture(Path::new(path))));
    }

    #[test]
    fn the_time_left_is_said_in_whole_minutes() {
        let words = |seconds| remaining(Duration::from_secs(seconds));
        assert!(words(61).contains('2') && words(120).contains('2') && words(121).contains('3'));
        assert_ne!(words(30), words(3));
    }
}
