use std::io::Read;
use std::sync::OnceLock;

use eframe::egui::{self, Align2, Rect, Stroke, StrokeKind, Ui, pos2, vec2};
use slicer_mcp::{Mine, has_chosen, mine, my_machines, save_mine, set_mine};
use slicer_model::{Machine, MachineId};
use slicer_profiles::{A1_MINI, Choice, KNOWN, KOBRA_X, KOBRA_X_ACE};

use crate::app::{App, Message};
use crate::text::{count, fill, text};
use crate::theme::{medium, regular, semibold};
use crate::workbench::Popup;

const ROW: f32 = 46.0;
const CHIP: f32 = 86.0;
const WIDTH: f32 = 400.0;
const HEAD: f32 = 66.0;
const FEEDER: usize = 4;

struct Row {
    name: String,
    options: Vec<(Mine, String)>,
}

fn built_in(id: &str) -> Mine {
    Mine::BuiltIn { id: id.to_owned() }
}

fn chosen(model: &str, places: usize) -> Mine {
    Mine::Chosen { model: model.to_owned(), places }
}

fn rows() -> Vec<Row> {
    let colors = |places| count("machine.places", places);
    let kobra = Row { name: text("machine.kobra_x").to_owned(), options: vec![(built_in(KOBRA_X), colors(4)), (built_in(KOBRA_X_ACE), "ACE".to_owned())] };
    let bambu = KNOWN.iter().map(|known| {
        let single = if known.model.ends_with("A1 mini") { built_in(A1_MINI) } else { chosen(known.model, 1) };
        Row { name: known.model.to_owned(), options: vec![(single, colors(1)), (chosen(known.model, FEEDER), "AMS".to_owned())] }
    });
    std::iter::once(kobra).chain(bambu).collect()
}

pub fn picture_of(machine: &Machine) -> usize {
    match machine.id.0.as_str() {
        KOBRA_X => 0,
        KOBRA_X_ACE => 1,
        _ if machine.printer_model.contains("A1") => 2,
        _ => 3,
    }
}

pub fn offered_for(model: &str, colors: usize) -> Option<Mine> {
    let known = KNOWN.iter().find(|known| known.model.eq_ignore_ascii_case(model))?;
    let wanted = if colors > 1 { chosen(known.model, FEEDER) } else { rows().into_iter().find(|row| row.name == known.model)?.options.into_iter().next()?.0 };
    (!mine().contains(&wanted)).then_some(wanted)
}

fn name_of(own: &Mine) -> String {
    let machine = own.choice().and_then(|choice: Choice| KNOWN.iter().find(|known| known.model == choice.model).map(|known| slicer_profiles::machine_of(&choice, known.bed)));
    machine.or_else(|| slicer_mcp::default_machines().into_iter().find(|machine| machine.id == own.id())).map(|machine| machine.name).unwrap_or_default()
}

const BAMBU_PROGRAM: &str = "com.bambulab.BambuStudio";
const ANYCUBIC_PROGRAM: &str = "com.anycubic.AnycubicSlicer";
const LARGEST_SETTINGS: u64 = 8 << 20;
const MOST_LIKELY_OWN: usize = 6;

static FIRST_START: OnceLock<bool> = OnceLock::new();

fn is_bambu(own: &Mine) -> bool {
    own.id().0 == A1_MINI || own.choice().is_some()
}

fn models_in(settings: &str) -> Vec<String> {
    let start = settings.find('{').unwrap_or(0);
    let Some(Ok(value)) = serde_json::Deserializer::from_str(&settings[start..]).into_iter::<serde_json::Value>().next() else { return Vec::new() };
    let listed: Vec<String> = value["models"].as_array().into_iter().flatten().filter_map(|model| model["model"].as_str()).map(str::to_owned).collect();
    if (1..=MOST_LIKELY_OWN).contains(&listed.len()) {
        return listed;
    }
    let chosen = value["presets"]["machine"].as_str().and_then(|name| name.rsplit_once(' ').and_then(|(name, _)| name.rsplit_once(' ')));
    chosen.map(|(model, _)| model.to_owned()).into_iter().collect()
}

fn likely(models: &[String]) -> Vec<Mine> {
    let own = |model: &String| match model.as_str() {
        "Anycubic Kobra X" => Some(built_in(KOBRA_X)),
        model => rows().into_iter().find(|row| row.name == model).and_then(|row| row.options.into_iter().next()).map(|(own, _)| own),
    };
    models.iter().filter_map(own).collect()
}

pub fn look_for_first_start() {
    let folder = slicer_mcp::Prices::standard_path().and_then(|path| path.parent().map(std::path::Path::to_path_buf));
    let is_first = !slicer_mcp::load_mine() && folder.is_some_and(|folder| !folder.exists());
    let _ = FIRST_START.set(is_first);
    if !is_first {
        return;
    }
    let read = |folder: std::path::PathBuf| {
        let file = std::fs::File::open(folder.join(format!("{}.conf", folder.file_name()?.to_str()?))).ok()?;
        let mut text = String::new();
        std::io::Read::take(file, LARGEST_SETTINGS).read_to_string(&mut text).ok()?;
        Some(models_in(&text))
    };
    let models: Vec<String> = slicer_profiles::settings_folders().into_iter().filter_map(read).flatten().collect();
    set_mine(likely(&models));
}

impl App {
    pub fn ask_for_printers(&mut self, ctx: &egui::Context) {
        if FIRST_START.get() == Some(&true) && self.tabs.is_empty() && self.opening == 0 {
            self.show_my_printers(ctx.content_rect().center());
        }
    }

    pub fn needed_program(&self, machine: &Machine) -> Option<(&'static str, &'static str)> {
        let [has_anycubic, has_bambu] = self.programs;
        match machine.printer_model.starts_with("Bambu") {
            true if !has_bambu => Some((BAMBU_PROGRAM, text("machine.bambu_app"))),
            false if !has_anycubic => Some((ANYCUBIC_PROGRAM, text("machine.anycubic_app"))),
            _ => None,
        }
    }

    pub fn install_program(&mut self, program: &'static str) {
        self.later(move || slicer_guard::open_page_of(program), |app, opened| {
            if opened != Some(true) {
                app.ui.notice = Some(text("app.not_done").to_owned());
            }
        });
    }

    pub fn look_for_programs(&mut self) {
        let programs = slicer_profiles::installed_programs();
        if programs != std::mem::replace(&mut self.programs, programs) {
            slicer_mcp::forget_catalog();
            self.reload_profiles();
        }
    }

    pub fn use_printers(&mut self, list: Vec<Mine>) {
        set_mine(list);
        if let Err(error) = save_mine() {
            eprintln!("the printers were not saved: {error}");
        }
        self.machines = my_machines();
        self.desk.workspace_mut().use_machines(self.machines.clone());
        self.painter.use_machines(self.machines.clone());
        self.tabs.iter_mut().for_each(crate::app::Tab::look_again);
        let (sender, ctx) = (self.sender.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let _ = sender.send(Message::Profiles(slicer_mcp::follow_mine()));
            ctx.request_repaint();
        });
    }

    fn is_in_use(&self, id: &MachineId) -> bool {
        self.desk.workspace().tabs().iter().any(|file| file.editor.document().plates.iter().any(|plate| plate.machine.as_ref() == Some(id)))
    }

    pub fn know_printers_of(&mut self, tab: &str) {
        let list = mine();
        let workspace = self.desk.workspace();
        let Some(file) = workspace.tabs().iter().find(|file| file.id == tab) else { return };
        let plates = file.editor.document().plates.iter().filter_map(|plate| plate.machine.as_ref());
        let mut added: Vec<Mine> = plates.filter_map(Mine::of).filter(|own| !list.contains(own)).collect();
        added.dedup();
        if !added.is_empty() {
            self.use_printers([list, added].concat());
        }
    }

    pub fn printers_popup(&mut self, ctx: &egui::Context, screen: Rect, at: egui::Pos2) -> bool {
        let rows = rows();
        let is_first = FIRST_START.get() == Some(&true) && self.tabs.is_empty();
        let list = if is_first && !has_chosen() { Vec::new() } else { mine() };
        let [has_anycubic, has_bambu] = self.programs;
        let missing = [(!has_bambu && list.iter().any(is_bambu), BAMBU_PROGRAM, "machine.bambu_app"), (!has_anycubic && list.iter().any(|own| !is_bambu(own)), ANYCUBIC_PROGRAM, "machine.anycubic_app")];
        let missing: Vec<(&'static str, &'static str)> = missing.into_iter().filter(|(is_missing, ..)| *is_missing).map(|(_, program, name)| (program, text(name))).collect();
        let foot = if missing.is_empty() { 0.0 } else { 30.0 + 30.0 * missing.len() as f32 };
        let end = if is_first { 50.0 } else { 8.0 };
        let head = if is_first { HEAD - 20.0 } else { HEAD };
        let size = vec2(WIDTH, head + ROW * rows.len() as f32 + foot + end);
        let mut is_done = false;
        let at = if is_first { screen.center() - size / 2.0 } else { at };
        let mut wanted = None;
        self.popup_frame(ctx, screen, at, size, |app, ui, rect| {
            let theme = app.theme;
            theme.text(ui.painter(), rect.min + vec2(16.0, 13.0), Align2::LEFT_TOP, text(if is_first { "machine.which" } else { "machine.mine" }), semibold(16.0), theme.text, WIDTH - 32.0);
            if !is_first {
                theme.text(ui.painter(), rect.min + vec2(16.0, 36.0), Align2::LEFT_TOP, text("machine.mine_hint"), regular(13.0), theme.muted, WIDTH - 32.0);
            }
            for (number, row) in rows.iter().enumerate() {
                let y = rect.min.y + head + ROW * number as f32;
                ui.painter().line_segment([pos2(rect.min.x + 12.0, y), pos2(rect.max.x - 12.0, y)], Stroke::new(1.0, theme.line));
                theme.text(ui.painter(), pos2(rect.min.x + 16.0, y + ROW / 2.0), Align2::LEFT_CENTER, &row.name, medium(14.0), theme.text, WIDTH - 2.0 * CHIP - 44.0);
                for (place, (own, label)) in row.options.iter().enumerate() {
                    let left = rect.max.x - 12.0 - (row.options.len() - place) as f32 * (CHIP + 6.0) + 6.0;
                    let chip = Rect::from_min_size(pos2(left, y + 8.0), vec2(CHIP, ROW - 16.0));
                    if app.printer_chip(ui, chip, own, label, list.contains(own)) {
                        wanted = Some(own.clone());
                    }
                }
            }
            let mut y = rect.min.y + head + ROW * rows.len() as f32;
            if !missing.is_empty() {
                ui.painter().line_segment([pos2(rect.min.x + 12.0, y), pos2(rect.max.x - 12.0, y)], Stroke::new(1.0, theme.line));
                theme.text(ui.painter(), pos2(rect.min.x + 16.0, y + 17.0), Align2::LEFT_CENTER, text("machine.to_slice"), regular(13.0), theme.muted, WIDTH - 32.0);
                y += 32.0;
                for (program, name) in &missing {
                    if app.link(ui, pos2(rect.min.x + 16.0, y + 2.0), &format!("install {program}"), &fill("machine.install", &[("app", name)])) {
                        app.install_program(program);
                    }
                    y += 30.0;
                }
            }
            if is_first {
                is_done = app.button(ui, Rect::from_min_size(pos2(rect.max.x - 132.0, rect.max.y - 44.0), vec2(120.0, 34.0)), "printers done", text("file.confirm"), true);
            }
        });
        if is_done {
            let _ = save_mine();
            return false;
        }
        if let Some(own) = wanted {
            let mut list = list;
            if !list.contains(&own) {
                list.push(own);
            } else if list.len() > 1 && !self.is_in_use(&own.id()) {
                list.retain(|known| *known != own);
            } else {
                self.ui.notice = Some(fill("machine.in_use", &[("machine", &name_of(&own))]));
            }
            self.use_printers(list);
        }
        true
    }

    fn printer_chip(&mut self, ui: &mut Ui, chip: Rect, own: &Mine, label: &str, is_mine: bool) -> bool {
        let theme = self.theme;
        let response = self.click(ui, chip, format!("own {}", own.id().0));
        let fill = if is_mine { theme.accent } else if response.hovered() { theme.hover } else { theme.panel };
        ui.painter().rect(chip, 15.0, fill, Stroke::new(1.0, if is_mine { theme.accent } else { theme.strong_line }), StrokeKind::Inside);
        theme.text(ui.painter(), chip.center(), Align2::CENTER_CENTER, label, medium(13.0), if is_mine { theme.on_accent } else { theme.text }, CHIP - 10.0);
        response.clicked()
    }

    pub fn offer_printer(&mut self, ui: &mut Ui, left: f32, y: f32, width: f32) -> f32 {
        let view = self.tabs[self.active].view();
        let Some(own) = offered_for(&view.model, view.used.len()) else { return y };
        let button = Rect::from_min_size(pos2(left, y), vec2(width, 36.0));
        if self.button(ui, button, "add its printer", &fill("machine.add", &[("machine", &name_of(&own))]), true) {
            self.printer_to_use = Some((self.place(), own.id()));
            self.use_printers([mine(), vec![own]].concat());
        }
        button.max.y + 12.0
    }

    pub fn use_added_printer(&mut self) {
        let Some((place, id)) = self.printer_to_use.take() else { return };
        self.refresh_or_prepare();
        let index = self.machines.iter().position(|machine| machine.id == id);
        if let Some(index) = index.filter(|_| !self.tabs.is_empty() && self.place() == place) {
            self.choose_printer(index);
        }
    }

    pub fn show_my_printers(&mut self, at: egui::Pos2) {
        self.show_popup(Popup::MyPrinters { at });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_printer_is_offered_once_and_has_a_name() {
        let all: Vec<Mine> = rows().into_iter().flat_map(|row| row.options).map(|(own, _)| own).collect();
        assert_eq!(all.len(), 2 + 2 * KNOWN.len());
        assert!(all.iter().enumerate().all(|(at, own)| !all[..at].contains(own) && !name_of(own).is_empty() && Mine::of(&own.id()).as_ref() == Some(own)));
    }

    #[test]
    fn the_printers_of_the_slicers_are_suggested() {
        let few = r##"# note
{"app":{"token":"x"},"models":[{"vendor":"BBL","model":"Bambu Lab A1","nozzle_diameter":"0.4"},{"vendor":"BBL","model":"Bambu Lab A1 mini"}],"presets":{"machine":"Bambu Lab A1 mini 0.4 nozzle"}}
# MD5 checksum 1"##;
        assert_eq!(likely(&models_in(few)), [chosen("Bambu Lab A1", 1), built_in(A1_MINI)]);
        let all = format!(r#"{{"models":[{}],"presets":{{"machine":"Anycubic Kobra X 0.4 nozzle"}}}}"#, vec![r#"{"model":"Anycubic Kobra 2"}"#; 16].join(","));
        assert_eq!(likely(&models_in(&all)), [built_in(KOBRA_X)]);
        assert!(models_in("").is_empty() && models_in("{").is_empty() && likely(&["Prusa MK4".to_owned()]).is_empty());
    }

    #[test]
    fn a_file_of_a_known_printer_offers_it_with_enough_colors() {
        assert_eq!(offered_for("Bambu Lab A1", 4), Some(chosen("Bambu Lab A1", 4)));
        assert_eq!(offered_for("Bambu Lab A1", 1), Some(chosen("Bambu Lab A1", 1)));
        assert_eq!((offered_for("Bambu Lab A1 mini", 1), offered_for("Prusa MK4", 1)), (None, None));
    }
}
