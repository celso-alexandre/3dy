use std::collections::BTreeSet;

use eframe::egui::{self, Align2, Rect, Ui, pos2, vec2};
use slicer_model::PlateId;
use slicer_profiles::{CommandPlace, OwnCommand, Target, own_commands, use_file_commands, use_normal_commands};

use crate::app::{App, Profiles};
use crate::text::text;
use crate::theme::{Icon, medium, regular, semibold};
use crate::workbench::Popup;

const WIDTH: f32 = 520.0;

fn is_worth_asking(command: &OwnCommand) -> bool {
    command.danger_words().is_some() || matches!(command.place, CommandPlace::Layer(_))
}

fn together(lines: &[String]) -> String {
    let Some(first) = lines.first() else { return String::new() };
    let is_shared = |length: &usize| lines.iter().all(|line| line.get(..*length) == first.get(..*length));
    let start = first.match_indices(' ').map(|(at, _)| at + 1).take_while(is_shared).last().unwrap_or(0);
    let ends: Vec<&str> = lines.iter().map(|line| line[start..].trim_end_matches('.')).collect();
    format!("{}{}.", &first[..start], ends.join(", "))
}

impl App {
    fn target_of(&self, plate: usize) -> Option<&'static Target> {
        let Profiles::Ready(catalog) = self.profiles else { return None };
        catalog.target(&self.machines[self.tabs[self.active].plates.get(plate)?.machine?].id)
    }

    fn commands_of(&self, plate: usize) -> Vec<OwnCommand> {
        let (Some(target), Some(own)) = (self.target_of(plate), self.document().plates.get(plate)) else { return Vec::new() };
        let layers = self.file().source().map(|source| source.layer_codes(own)).unwrap_or_default();
        own_commands(self.document(), own, &layers, target)
    }

    fn is_answered(&self, tab: &str, code: &str) -> bool {
        self.preferences.wants_normal_commands(code) || self.ui.answered.iter().any(|(known, answered)| known == tab && answered == code)
    }

    pub fn asks_about_commands(&mut self, plates: &[usize], then_prints: bool) -> bool {
        let tab = self.tabs[self.active].id.clone();
        let is_new = |command: &OwnCommand| is_worth_asking(command) && !command.is_approved() && !self.is_answered(&tab, &command.code);
        if !plates.iter().any(|plate| self.commands_of(*plate).iter().any(is_new)) {
            return false;
        }
        let plates = plates.iter().map(|plate| self.tabs[self.active].plates[*plate].id.clone()).collect();
        self.show_popup(Popup::Commands { plates, then_prints });
        true
    }

    fn has_quiet_commands(&mut self) -> bool {
        let (tab, plate) = self.place();
        let key = (tab, plate.clone(), self.editor().plate_revision(&plate));
        if self.ui.commands_seen.as_ref().is_none_or(|(known, _)| *known != key) {
            let commands = self.commands_of(self.tabs[self.active].plate);
            let is_new = commands.iter().any(|command| !command.is_approved() && !self.is_answered(&key.0, &command.code)) && !commands.iter().any(is_worth_asking);
            self.ui.commands_seen = Some((key, is_new));
        }
        self.ui.commands_seen.as_ref().is_some_and(|(_, is_new)| *is_new)
    }

    pub fn commands_bar(&mut self, ui: &mut Ui, rect: Rect) {
        let plate = self.tabs[self.active].plate;
        if self.ui.telling.alert.is_some() || self.oversize().is_some() || self.result_of(plate).is_none() || !self.has_quiet_commands() {
            return;
        }
        let theme = self.theme;
        let galley = ui.painter().layout_no_wrap(text("commands.used_normal").to_owned(), medium(13.0), theme.on_bar);
        let label = text("commands.use_file");
        let wide = ui.painter().layout_no_wrap(label.to_owned(), semibold(13.0), theme.bar).size().x + 24.0;
        let bar = crate::oversize::above_views(rect, vec2(galley.size().x + wide + 74.0, 40.0));
        self.cover(ui, bar, "commands bar");
        ui.painter().rect_filled(bar, 6.0, theme.bar);
        ui.painter().galley(pos2(bar.min.x + 16.0, bar.center().y - galley.size().y / 2.0), galley, theme.on_bar);
        let button = Rect::from_center_size(pos2(bar.max.x - 40.0 - wide / 2.0, bar.center().y), vec2(wide, 28.0));
        let from_file = self.click(ui, button, "file commands");
        ui.painter().rect_filled(button, 4.0, theme.on_bar.gamma_multiply(if from_file.hovered() { 1.0 } else { 0.9 }));
        theme.text(ui.painter(), button.center(), Align2::CENTER_CENTER, label, semibold(13.0), theme.bar, wide);
        let close = pos2(bar.max.x - 20.0, bar.center().y);
        let dismiss = self.click(ui, Rect::from_center_size(close, vec2(24.0, 24.0)), "normal commands");
        theme.icon(ui.painter(), close, Icon::Close, theme.on_bar);
        if !from_file.clicked() && !dismiss.clicked() {
            return;
        }
        self.answer_commands(&[self.tabs[self.active].view().id.clone()], from_file.clicked());
        if from_file.clicked() {
            self.slice_plates();
        }
    }

    pub fn accept_normal_commands(&mut self) {
        if self.has_quiet_commands() {
            self.answer_commands(&[self.tabs[self.active].view().id.clone()], false);
        }
    }

    fn answer_commands(&mut self, plates: &[PlateId], from_file: bool) {
        let views = self.tabs[self.active].plates.iter().enumerate().filter(|(_, view)| plates.contains(&view.id));
        let commands: Vec<OwnCommand> = views.flat_map(|(at, _)| self.commands_of(at)).collect();
        if from_file {
            use_file_commands(&commands);
            self.forget_slices(plates);
        } else {
            use_normal_commands(&commands);
            self.preferences.remember_normal_commands(commands.iter().map(|command| command.code.as_str()));
        }
        let id = self.tabs[self.active].id.clone();
        self.ui.answered.extend(commands.iter().map(|command| (id.clone(), command.code.clone())));
        self.ui.commands_seen = None;
    }

    pub fn commands_popup(&mut self, ctx: &egui::Context, screen: Rect, plates: &[PlateId], then_prints: bool) -> bool {
        let views = self.tabs[self.active].plates.iter().enumerate().filter(|(_, view)| plates.contains(&view.id));
        let commands: Vec<OwnCommand> = views.flat_map(|(at, _)| self.commands_of(at)).collect();
        let dangers: BTreeSet<String> = commands.iter().filter_map(OwnCommand::danger_words).collect();
        let theme = self.theme;
        let painter = ctx.debug_painter();
        let words: BTreeSet<String> = commands.iter().map(OwnCommand::words).collect();
        let mut lines: Vec<(String, bool)> = vec![(together(&words.into_iter().collect::<Vec<_>>()), false)];
        lines.extend(dangers.iter().take(2).map(|danger| (danger.clone(), true)));
        let galleys: Vec<_> = lines.iter().map(|(words, is_danger)| painter.layout(words.clone(), regular(13.5), if *is_danger { theme.warning } else { theme.text }, WIDTH - 40.0)).collect();
        let tall: f32 = galleys.iter().map(|galley| galley.size().y + 8.0).sum();
        let size = vec2(WIDTH, 116.0 + tall);
        let mut chosen = None;
        self.popup_frame(ctx, screen, screen.center() - size / 2.0, size, |app, ui, rect| {
            theme.text(ui.painter(), rect.min + vec2(20.0, 18.0), Align2::LEFT_TOP, text("commands.title"), semibold(15.5), theme.text, WIDTH - 40.0);
            let mut y = rect.min.y + 50.0;
            for galley in galleys {
                let height = galley.size().y;
                ui.painter().galley(pos2(rect.min.x + 20.0, y), galley, theme.text);
                y += height + 8.0;
            }
            let button = |x: f32, width: f32| Rect::from_min_size(pos2(rect.min.x + x, rect.max.y - 54.0), vec2(width, 38.0));
            if dangers.is_empty() && app.button(ui, button(20.0, 200.0), "file commands", text("commands.use_file"), false) {
                chosen = Some(true);
            }
            if app.button(ui, button(WIDTH - 270.0, 250.0), "normal commands", text("commands.use_normal"), true) {
                chosen = Some(false);
            }
        });
        let Some(from_file) = chosen else { return true };
        self.answer_commands(plates, from_file);
        if then_prints { self.print_plate() } else { self.slice_plates() }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_beginnings_are_said_once() {
        let lines = ["It has commands for the start.", "It has commands for the end."].map(str::to_owned);
        assert_eq!(together(&lines), "It has commands for the start, end.");
        assert_eq!(together(&lines[..1]), "It has commands for the start.");
        assert_eq!(together(&[]), "");
    }
}
