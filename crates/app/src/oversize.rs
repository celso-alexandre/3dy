use eframe::egui::{Align2, Rect, Ui, Vec2, pos2, vec2};
use slicer_view::scene::Fit;

use crate::app::App;
use crate::edits;
use crate::shaping::Task;
use crate::text::{fill, text};
use crate::theme::{medium, semibold};

const MARGIN: f64 = 0.98;
const VIEWS: f32 = 190.0;

pub fn above_views(rect: Rect, size: Vec2) -> Rect {
    let is_narrow = rect.center().x + size.x / 2.0 > rect.max.x - VIEWS;
    Rect::from_center_size(pos2(rect.center().x, rect.max.y - if is_narrow { 72.0 } else { 34.0 }), size)
}

impl App {
    pub fn oversize(&self) -> Option<(usize, f64)> {
        let view = self.tabs[self.active].view();
        let machine = &self.machines[view.machine?];
        if !matches!(view.fit(machine), Fit::TooBig(_)) {
            return None;
        }
        let factor = |item: usize| {
            let bounds = view.item_bounds(item)?;
            let size = (bounds.max - bounds.min).to_array();
            Some((0..3).map(|axis| f64::from(machine.bed[axis]) / size[axis].max(0.001)).fold(f64::MAX, f64::min))
        };
        let smallest = (0..view.items.len()).filter_map(|item| Some((item, factor(item)?))).min_by(|a, b| a.1.total_cmp(&b.1))?;
        (smallest.1 < 1.0).then_some((smallest.0, smallest.1 * MARGIN))
    }

    pub fn too_big_bar(&mut self, ui: &mut Ui, rect: Rect) {
        if self.work.layers.is_some() || self.is_dragging_piece() {
            return;
        }
        let Some((item, factor)) = self.oversize() else { return };
        let theme = self.theme;
        let machine = self.tabs[self.active].view().machine.map(|machine| self.machines[machine].name.clone()).unwrap_or_default();
        let galley = ui.painter().layout_no_wrap(fill("plate.too_big", &[("machine", &machine)]), medium(14.0), theme.on_bar);
        let widths = [168.0, 134.0];
        let bar = above_views(rect, vec2(galley.size().x + widths[0] + widths[1] + 58.0, 44.0));
        self.cover(ui, bar, "too big bar");
        ui.painter().rect_filled(bar, 7.0, theme.bar);
        ui.painter().galley(pos2(bar.min.x + 18.0, bar.center().y - galley.size().y / 2.0), galley, theme.on_bar);
        let mut x = bar.max.x - 10.0;
        let mut chosen = None;
        for (name, label, width) in [("cut to fit", text("plate.cut_to_fit"), widths[1]), ("shrink to fit", text("plate.shrink_to_fit"), widths[0])] {
            let button = Rect::from_min_max(pos2(x - width, bar.min.y + 7.0), pos2(x, bar.max.y - 7.0));
            x = button.min.x - 8.0;
            let response = self.click(ui, button, name);
            ui.painter().rect_filled(button, 4.0, theme.on_bar.gamma_multiply(if response.hovered() { 1.0 } else { 0.9 }));
            theme.text(ui.painter(), button.center(), Align2::CENTER_CENTER, label, semibold(13.0), theme.bar, width - 8.0);
            if response.clicked() {
                chosen = Some(name);
            }
        }
        match chosen {
            Some("cut to fit") => self.start_shaping(item, Task::Cut),
            Some(_) => {
                let command = edits::resize(self.document(), self.tabs[self.active].plate, item, factor);
                self.run(text("step.size"), vec![command], None);
            }
            None => {}
        }
    }
}
