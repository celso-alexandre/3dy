use std::time::Duration;

use eframe::egui;
use slicer_model::PlateId;

use crate::app::App;
use crate::text::text;

const PAUSE: Duration = Duration::from_secs(2);
const SOON: Duration = Duration::from_millis(100);

impl App {
    /// Gives the pieces left on a plate wider gaps once the person stops taking pieces out.
    pub fn follow_organizer(&mut self, ctx: &egui::Context) {
        let Some(waiting) = self.desk.workspace().waiting_to_organize() else { return };
        if self.tabs.get(self.active).is_none_or(|tab| tab.id != waiting.tab) {
            return;
        }
        let rest = PAUSE.saturating_sub(waiting.since.elapsed());
        let is_busy = self.is_dragging_piece() || self.painting.is_some() || self.filling || self.is_preparing() || ctx.input(|input| input.pointer.any_down());
        if is_busy || !rest.is_zero() {
            return ctx.request_repaint_after(rest.max(SOON));
        }
        if let Some(waiting) = self.desk.workspace_mut().take_waiting() {
            self.organize(waiting.plate, waiting.gesture, true);
        }
    }

    pub fn organize_plate(&mut self, plate: usize) {
        let plate = self.tabs[self.active].plates[plate].id.clone();
        self.organize(plate, None, false);
    }

    fn organize(&mut self, plate: PlateId, gesture: Option<u64>, is_quiet: bool) {
        let (id, revision) = (self.tabs[self.active].id.clone(), self.editor().revision());
        let (document, machines, own) = (self.document().clone(), self.machines.clone(), plate.clone());
        self.later(move || slicer_layout::spread_plate(&document, &machines, &own), move |app, found| {
            let is_same = app.tabs.get(app.active).is_some_and(|tab| tab.id == id) && app.editor().revision() == revision;
            match found.flatten() {
                _ if !is_same => {}
                Some(commands) => {
                    if app.run(text("step.organize"), commands, gesture) {
                        app.desk.workspace().remember_layout(&id, &plate);
                    }
                }
                None if is_quiet => {}
                None => app.ui.notice = Some(text("check.no_room").to_owned()),
            }
        });
    }
}
