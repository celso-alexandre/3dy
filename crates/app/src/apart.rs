use std::collections::BTreeSet;

use eframe::egui::{Align2, Pos2, Rect, Shape, Stroke, Ui, pos2, vec2};
use glam::DVec3;
use slicer_editor::Revision;
use slicer_layout::{bring_supports_in, overlapping, pull_apart, supports_beyond};
use slicer_model::{PlacementId, PlateId};

use crate::app::App;
use crate::text::text;
use crate::theme::{medium, semibold};

type Place = (String, PlateId, Revision);

#[derive(Default)]
pub struct Apart {
    asked: Option<Place>,
    found: Option<(Place, Vec<[PlacementId; 2]>)>,
    supports: Option<Place>,
}

impl App {
    fn look_for_overlaps(&mut self) {
        let tab = &self.tabs[self.active];
        let place = (tab.id.clone(), tab.view().id.clone(), self.editor().plate_revision(&tab.view().id));
        if self.is_dragging_piece() || self.apart.asked.is_some() || self.apart.found.as_ref().is_some_and(|(known, _)| *known == place) {
            return;
        }
        let (document, plate, machines) = (self.document().clone(), place.1.clone(), self.machines.clone());
        self.apart.asked = Some(place.clone());
        let look = move || (overlapping(&document, &plate), !supports_beyond(&document, &machines, &plate).is_empty());
        self.later(look, move |app, found| {
            app.apart.asked = None;
            let (pairs, is_beyond) = found.unwrap_or_default();
            app.apart.supports = is_beyond.then(|| place.clone());
            app.apart.found = Some((place, pairs));
        });
    }

    pub fn overlap_bar(&mut self, ui: &mut Ui, rect: Rect) {
        if self.work.layers.is_some() || self.oversize().is_some() {
            return;
        }
        self.look_for_overlaps();
        let theme = self.theme;
        let tab = &self.tabs[self.active];
        let revision = self.editor().plate_revision(&tab.view().id);
        let Some((place, pairs)) = &self.apart.found else { return };
        if pairs.is_empty() || place.0 != tab.id || place.1 != tab.view().id || place.2 != revision || self.is_dragging_piece() {
            return;
        }
        let pieces: BTreeSet<&PlacementId> = pairs.iter().flatten().collect();
        let painter = ui.painter().with_clip_rect(rect);
        for (item, _) in tab.view().items.iter().enumerate().filter(|(_, id)| pieces.contains(id)) {
            let Some(bounds) = tab.view().item_bounds(item) else { continue };
            let corners = [(bounds.min.x, bounds.min.y), (bounds.max.x, bounds.min.y), (bounds.max.x, bounds.max.y), (bounds.min.x, bounds.max.y)];
            let points: Vec<Pos2> = corners.iter().filter_map(|(x, y)| tab.camera.project(DVec3::new(*x, *y, 0.0))).map(|point| rect.min + vec2(point.x as f32, point.y as f32)).collect();
            if points.len() == 4 {
                painter.add(Shape::convex_polygon(points, theme.warning.gamma_multiply(0.22), Stroke::new(2.0, theme.warning)));
            }
        }
        let galley = ui.painter().layout_no_wrap(text("apart.found").to_owned(), medium(14.0), theme.on_bar);
        let bar = Rect::from_center_size(pos2(rect.center().x, rect.max.y - 34.0), vec2(galley.size().x + 140.0, 42.0));
        self.cover(ui, bar, "overlap bar");
        ui.painter().rect_filled(bar, 7.0, theme.bar);
        ui.painter().galley(pos2(bar.min.x + 18.0, bar.center().y - galley.size().y / 2.0), galley, theme.on_bar);
        let action = Rect::from_center_size(pos2(bar.max.x - 57.0, bar.center().y), vec2(94.0, 28.0));
        let response = self.click(ui, action, "pull apart");
        ui.painter().rect_filled(action, 4.0, theme.on_bar.gamma_multiply(if response.hovered() { 1.0 } else { 0.9 }));
        theme.text(ui.painter(), action.center(), Align2::CENTER_CENTER, text("apart.fix"), semibold(13.0), theme.bar, 90.0);
        if response.clicked() {
            self.pull_pieces_apart();
        }
    }

    pub fn lacks_place_for_tower(&self) -> bool {
        let tab = &self.tabs[self.active];
        self.desk.workspace().lacks_place_for_tower(&tab.id, &tab.view().id)
    }

    pub fn tower_bar(&mut self, ui: &mut Ui, rect: Rect) {
        if self.work.layers.is_some() || self.work.is_checking || self.oversize().is_some() || self.is_dragging_piece() || !self.lacks_place_for_tower() {
            return;
        }
        let theme = self.theme;
        let has_overlap = self.apart.found.as_ref().is_some_and(|(place, pairs)| !pairs.is_empty() && place.1 == self.tabs[self.active].view().id);
        let galley = ui.painter().layout_no_wrap(text("apart.tower").to_owned(), medium(14.0), theme.on_bar);
        let middle = rect.max.y - if has_overlap { 84.0 } else { 34.0 };
        let bar = Rect::from_center_size(pos2(rect.center().x, middle), vec2(galley.size().x + 140.0, 42.0));
        self.cover(ui, bar, "tower bar");
        ui.painter().rect_filled(bar, 7.0, theme.bar);
        ui.painter().galley(pos2(bar.min.x + 18.0, bar.center().y - galley.size().y / 2.0), galley, theme.on_bar);
        let action = Rect::from_center_size(pos2(bar.max.x - 57.0, bar.center().y), vec2(94.0, 28.0));
        let response = self.click(ui, action, "tower options");
        ui.painter().rect_filled(action, 4.0, theme.on_bar.gamma_multiply(if response.hovered() { 1.0 } else { 0.9 }));
        theme.text(ui.painter(), action.center(), Align2::CENTER_CENTER, text("apart.tower_fix"), semibold(13.0), theme.bar, 90.0);
        if response.clicked() {
            self.open_check();
        }
    }

    pub fn supports_bar(&mut self, ui: &mut Ui, rect: Rect) {
        let tab = &self.tabs[self.active];
        let place = (tab.id.clone(), tab.view().id.clone(), self.editor().plate_revision(&tab.view().id));
        let has_other_bar = self.apart.found.as_ref().is_some_and(|(_, pairs)| !pairs.is_empty()) || self.lacks_place_for_tower();
        let is_hidden = self.work.layers.is_some() || self.work.is_checking || self.oversize().is_some() || self.is_dragging_piece();
        if is_hidden || has_other_bar || self.apart.supports.as_ref() != Some(&place) || self.result_of(tab.plate).is_some() {
            return;
        }
        let theme = self.theme;
        let galley = ui.painter().layout_no_wrap(text("apart.supports").to_owned(), medium(14.0), theme.on_bar);
        let bar = Rect::from_center_size(pos2(rect.center().x, rect.max.y - 34.0), vec2(galley.size().x + 140.0, 42.0));
        self.cover(ui, bar, "supports bar");
        ui.painter().rect_filled(bar, 7.0, theme.bar);
        ui.painter().galley(pos2(bar.min.x + 18.0, bar.center().y - galley.size().y / 2.0), galley, theme.on_bar);
        let action = Rect::from_center_size(pos2(bar.max.x - 57.0, bar.center().y), vec2(94.0, 28.0));
        let response = self.click(ui, action, "supports inside");
        ui.painter().rect_filled(action, 4.0, theme.on_bar.gamma_multiply(if response.hovered() { 1.0 } else { 0.9 }));
        theme.text(ui.painter(), action.center(), Align2::CENTER_CENTER, text("apart.supports_fix"), semibold(13.0), theme.bar, 90.0);
        if response.clicked() {
            match bring_supports_in(self.document(), &self.machines, &place.1) {
                Some(command) => drop(self.run(text("step.apart"), vec![command], None)),
                None => self.ui.notice = Some(text("check.no_room").to_owned()),
            }
        }
    }

    fn pull_pieces_apart(&mut self) {
        let tab = &self.tabs[self.active];
        let moved = tab.item.and_then(|item| tab.view().items.get(item)).cloned();
        match pull_apart(self.document(), &self.machines, &tab.view().id, moved.as_ref()) {
            Ok(commands) if !commands.is_empty() => {
                if self.run(text("step.apart"), commands, None) {
                    self.tabs[self.active].show_if_hidden();
                }
            }
            Ok(_) => {}
            Err(_) => self.ui.notice = Some(text("check.no_room").to_owned()),
        }
    }
}
