use std::time::Duration;

use eframe::egui::{self, Align2, Rect, Ui, pos2, vec2};
use slicer_editor::Revision;
use slicer_mcp::Control;
use slicer_model::UnitId;

use crate::app::App;
use crate::text::{fill, text};
use crate::theme::{inset, medium};

const IDLE: Duration = Duration::from_secs(4);

pub struct Denser {
    tab: String,
    unit: UnitId,
    revision: Revision,
    control: Control,
    is_running: bool,
    found: Option<u32>,
}

impl App {
    pub fn look_for_denser(&mut self, tab: &str) {
        self.drop_denser();
        let Some(unit) = self.asked_to_fill.take() else { return };
        let is_shown = self.tabs.get(self.active).is_some_and(|shown| shown.id == tab);
        if is_shown && self.preferences.slices_ahead() && self.ahead.is_usable() && self.tabs[self.active].view().machine.is_some() {
            let revision = self.editor().revision();
            self.denser = Some(Denser { tab: tab.to_owned(), unit, revision, control: Control::default(), is_running: false, found: None });
        }
    }

    pub fn drop_denser(&mut self) {
        if let Some(denser) = self.denser.take() {
            denser.control.cancel();
        }
    }

    pub fn denser_found(&mut self, tab: &str, unit: &UnitId, count: Option<u32>) {
        if let Some(denser) = self.denser.as_mut().filter(|denser| denser.is_running && denser.tab == tab && denser.unit == *unit) {
            match count {
                Some(count) => (denser.is_running, denser.found) = (false, Some(count)),
                None => self.denser = None,
            }
        }
    }

    pub fn is_looking_for_denser(&self) -> bool {
        self.denser.as_ref().is_some_and(|denser| denser.found.is_none())
    }

    pub fn follow_denser(&mut self, ctx: &egui::Context) {
        let Some(denser) = &self.denser else { return };
        let file = self.desk.workspace().tabs().iter().find(|file| file.id == denser.tab);
        let is_same = file.is_some_and(|file| file.editor.revision() == denser.revision);
        let is_wanted = denser.found.is_some() || (self.preferences.slices_ahead() && self.work.turns.is_empty());
        if !is_same || !is_wanted {
            return self.drop_denser();
        }
        if denser.is_running || denser.found.is_some() {
            return;
        }
        let rest = IDLE.saturating_sub(self.ahead.touched.elapsed());
        if !rest.is_zero() {
            return ctx.request_repaint_after(rest);
        }
        let (tab, unit, control) = (denser.tab.clone(), denser.unit.clone(), denser.control.clone());
        if let Some(denser) = &mut self.denser {
            denser.is_running = true;
        }
        let Some(shown) = self.tabs.iter().find(|shown| shown.id == tab) else { return };
        let place = shown.plate;
        let file = self.desk.workspace().tabs().iter().find(|file| file.id == tab);
        let Some(plate) = file.and_then(|file| Some(file.editor.document().plates.get(place)?.id.clone())) else { return };
        self.desk.find_denser(&tab, (&unit, &plate), true, control);
    }

    pub fn denser_count(&self, unit: &UnitId) -> Option<u32> {
        let shown = self.tabs.get(self.active)?;
        self.denser.as_ref().filter(|denser| denser.tab == shown.id && denser.unit == *unit)?.found
    }

    pub fn denser_offer(&mut self, ui: &mut Ui, rect: Rect, count: u32) {
        let label = fill("plate.denser", &[("count", &count.to_string())]);
        self.theme.text(ui.painter(), pos2(rect.min.x + 14.0, rect.center().y), Align2::LEFT_CENTER, &label, medium(13.0), self.theme.text, 70.0);
        let button = inset(Rect::from_min_size(pos2(rect.max.x - 72.0, rect.min.y), vec2(72.0, rect.height())), 8.0, 6.0);
        if self.button(ui, button, "use denser", text("plate.use_denser"), false) {
            self.use_denser();
        }
    }

    fn use_denser(&mut self) {
        let Some(denser) = self.denser.take() else { return };
        let result = self.desk.workspace_mut().use_denser(&denser.tab);
        self.refresh_or_prepare();
        self.note_steps();
        if let Some(Err(error)) = &result {
            eprintln!("refused {error}");
        }
        if !matches!(result, Some(Ok(_))) {
            self.ui.notice = Some(text("alert.changed").to_owned());
        }
    }

    pub fn describe_denser(&self) -> String {
        self.denser.as_ref().map_or("none".to_owned(), |denser| match (denser.found, denser.is_running) {
            (Some(count), _) => format!("found:{count}"),
            (None, true) => "looking".to_owned(),
            (None, false) => "waiting".to_owned(),
        })
    }
}
