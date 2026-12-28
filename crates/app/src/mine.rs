use std::io::Read;
use std::sync::OnceLock;

use eframe::egui::{self, Align2, Rect, Stroke, StrokeKind, Ui, pos2, vec2};
use slicer_mcp::{Mine, has_chosen, mine, my_machines, save_mine, set_mine};
use slicer_model::{Machine, MachineId, USUAL_NOZZLE};
use slicer_profiles::{A1_MINI, KNOWN, Known};

use crate::app::{App, Message};
use crate::text::{count, fill, text};
use crate::theme::{medium, regular, semibold};
use crate::workbench::Popup;

const ROW: f32 = 40.0;
const CHIP: f32 = 86.0;
const WIDTH: f32 = 400.0;
const HEAD: f32 = 66.0;
const SIZES: f32 = 46.0;
const NOTE: f32 = 58.0;
const LEAST_LIST: f32 = 3.5 * ROW;
const NOZZLES: [&str; 5] = ["0.2", "0.25", "0.4", "0.6", "0.8"];
const USUAL: usize = 2;

struct Row {
    name: String,
    options: Vec<(Mine, String)>,
}

fn built_in(id: &str) -> Mine {
    Mine::BuiltIn { id: id.to_owned() }
}

fn chosen(known: &Known, places: usize, nozzle: &str) -> Mine {
    if known.model.ends_with("A1 mini") && places == 1 && nozzle == USUAL_NOZZLE {
        return built_in(A1_MINI);
    }
    known.choice(places, nozzle).into()
}

fn rows(nozzle: &str) -> Vec<Row> {
    let with = |known: &Known| if known.model.starts_with("Bambu") { "AMS" } else { "ACE" };
    let row = |known: &Known| {
        let [few, many] = known.places;
        let options = vec![(chosen(known, few, nozzle), count("machine.places", few)), (chosen(known, many, nozzle), with(known).to_owned())];
        Row { name: known.model.trim_start_matches("Anycubic ").to_owned(), options }
    };
    KNOWN.iter().filter(|known| known.nozzles.contains(&nozzle)).map(row).collect()
}

fn has_nozzle_of(own: &Mine, nozzle: &str) -> bool {
    own.choice().map_or(nozzle == USUAL_NOZZLE, |choice| choice.nozzle == nozzle)
}

pub fn picture_of(machine: &Machine) -> usize {
    let model = machine.printer_model.as_str();
    let is_enclosed = !model.contains("A1") && !model.contains("Kobra") || model.contains("Kobra S");
    match (is_enclosed, model.contains("Kobra X"), machine.places.len()) {
        (true, ..) => 3,
        (_, true, 0..=4) => 0,
        (_, true, _) => 1,
        (_, _, 2..) if model.contains("Kobra") => 1,
        _ => 2,
    }
}

pub fn unusual_nozzle(machine: &Machine) -> Option<String> {
    (!machine.has_nozzle(USUAL_NOZZLE)).then(|| format!("{} mm", slicer_language::decimal(&machine.nozzle)))
}

pub fn name_without_nozzle(machine: &Machine) -> &str {
    let nozzle = unusual_nozzle(machine);
    nozzle.and_then(|nozzle| machine.name.strip_suffix(&nozzle)?.strip_suffix(", ")).unwrap_or(&machine.name)
}

pub fn offered_for(model: &str, nozzle: &str, colors: usize) -> Option<Mine> {
    let known = Known::named(model)?;
    let size = |text: &str| text.trim().parse::<f64>().ok();
    let nozzle = known.nozzles.iter().find(|own| size(own) == size(nozzle) || nozzle.is_empty() && **own == USUAL_NOZZLE)?;
    let [few, many] = known.places;
    let wanted = chosen(known, if colors > few { many } else { few }, nozzle);
    (!mine().contains(&wanted)).then_some(wanted)
}

fn name_of(own: &Mine) -> String {
    let machine = own.choice().and_then(|choice| Known::named(&choice.model).map(|known| slicer_profiles::machine_of(&choice, known.bed)));
    machine.or_else(|| slicer_mcp::default_machines().into_iter().find(|machine| machine.id == own.id())).map(|machine| machine.name).unwrap_or_default()
}

const BAMBU_PROGRAM: &str = "com.bambulab.BambuStudio";
const ANYCUBIC_PROGRAM: &str = "com.anycubic.AnycubicSlicer";
const LARGEST_SETTINGS: u64 = 8 << 20;
const MOST_LIKELY_OWN: usize = 6;

static FIRST_START: OnceLock<bool> = OnceLock::new();

fn is_bambu(own: &Mine) -> bool {
    own.choice().map_or(own.id().0 == A1_MINI, |choice| choice.model.starts_with("Bambu"))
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
    let own = |model: &String| Known::named(model).map(|known| chosen(known, known.places[0], USUAL_NOZZLE));
    models.iter().filter_map(own).collect()
}

#[cfg(windows)]
const TOLD: &str = "THREEDY_FIRST_PRINTERS";

#[cfg(windows)]
pub fn tell_first_start(tell: impl FnOnce(&'static str, String)) {
    if let (Some(true), Ok(list)) = (FIRST_START.get(), serde_json::to_string(&if has_chosen() { mine() } else { Vec::new() })) {
        tell(TOLD, list);
    }
}

pub fn look_for_first_start() {
    #[cfg(windows)]
    if let Some(list) = std::env::var(TOLD).ok().and_then(|told| serde_json::from_str(&told).ok()) {
        let _ = FIRST_START.set(true);
        return set_mine(list);
    }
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
        self.later(move || slicer_guard::open_page_of(program), move |app, opened| {
            if opened != Some(true) {
                let app_name = text(if program == BAMBU_PROGRAM { "machine.bambu_app" } else { "machine.anycubic_app" });
                app.alert(fill("alert.page", &[("app", app_name)]), None);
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
        let nozzle = NOZZLES[self.ui.nozzle.map_or(USUAL, |at| at.min(NOZZLES.len() - 1))];
        let rows = rows(nozzle);
        let is_first = FIRST_START.get() == Some(&true) && self.tabs.is_empty();
        let list = if is_first && !has_chosen() { Vec::new() } else { mine() };
        let [has_anycubic, has_bambu] = self.programs;
        let missing = [(!has_bambu && list.iter().any(is_bambu), BAMBU_PROGRAM, "machine.bambu_app"), (!has_anycubic && list.iter().any(|own| !is_bambu(own)), ANYCUBIC_PROGRAM, "machine.anycubic_app")];
        let missing: Vec<(&'static str, &'static str)> = missing.into_iter().filter(|(is_missing, ..)| *is_missing).map(|(_, program, name)| (program, text(name))).collect();
        let foot = if missing.is_empty() { 0.0 } else { 30.0 + 30.0 * missing.len() as f32 };
        let end = if is_first { 50.0 } else { 8.0 };
        let head = if is_first { HEAD - 20.0 } else { HEAD };
        let head = head + SIZES;
        let all = ROW * rows.len() as f32;
        let around = head + foot + NOTE + end;
        let shown = all.min((screen.height() - 24.0 - around).max(LEAST_LIST));
        let size = vec2(WIDTH, around + shown);
        let mut is_done = false;
        let at = if is_first { screen.center() - size / 2.0 } else { at };
        let mut wanted = None;
        self.popup_frame(ctx, screen, at, size, |app, ui, rect| {
            let theme = app.theme;
            theme.text(ui.painter(), rect.min + vec2(16.0, 13.0), Align2::LEFT_TOP, text(if is_first { "machine.which" } else { "machine.mine" }), semibold(16.0), theme.text, WIDTH - 32.0);
            if !is_first {
                theme.text(ui.painter(), rect.min + vec2(16.0, 36.0), Align2::LEFT_TOP, text("machine.mine_hint"), regular(13.0), theme.muted, WIDTH - 32.0);
            }
            let top = rect.min.y + head;
            theme.text(ui.painter(), pos2(rect.min.x + 16.0, top - 27.0), Align2::LEFT_CENTER, text("machine.nozzle"), medium(14.0), theme.text, 86.0);
            for (at, size) in NOZZLES.iter().enumerate() {
                let left = rect.max.x - 12.0 - (NOZZLES.len() - at) as f32 * 57.0 + 5.0;
                let chip = Rect::from_min_size(pos2(left, top - 42.0), vec2(52.0, 30.0));
                if app.choice_chip(ui, chip, format!("nozzle {size}"), &slicer_language::decimal(size), *size == nozzle) {
                    app.ui.nozzle = Some(at);
                }
                if *size != nozzle && list.iter().any(|own| has_nozzle_of(own, size)) {
                    ui.painter().circle_filled(chip.right_top() + vec2(-6.0, 5.0), 4.0, theme.accent);
                }
            }
            let place = Rect::from_min_size(pos2(rect.min.x, top), vec2(WIDTH, shown));
            let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(place));
            inner.set_clip_rect(place.intersect(ui.clip_rect()));
            egui::ScrollArea::vertical().id_salt(("printers", nozzle)).auto_shrink(false).show(&mut inner, |ui| {
                let (_, space) = ui.allocate_space(vec2(WIDTH - 2.0, all));
                for (number, row) in rows.iter().enumerate() {
                    let y = space.min.y + ROW * number as f32;
                    ui.painter().line_segment([pos2(rect.min.x + 12.0, y), pos2(rect.max.x - 12.0, y)], Stroke::new(1.0, theme.line));
                    theme.text(ui.painter(), pos2(rect.min.x + 16.0, y + ROW / 2.0), Align2::LEFT_CENTER, &row.name, medium(14.0), theme.text, WIDTH - 2.0 * CHIP - 44.0);
                    for (place, (own, label)) in row.options.iter().enumerate() {
                        let left = rect.max.x - 12.0 - (row.options.len() - place) as f32 * (CHIP + 6.0) + 6.0;
                        let chip = Rect::from_min_size(pos2(left, y + 5.0), vec2(CHIP, ROW - 10.0));
                        if app.choice_chip(ui, chip, format!("own {}", own.id().0), label, list.contains(own)) {
                            wanted = Some(own.clone());
                        }
                    }
                }
            });
            let mut y = top + shown;
            ui.painter().line_segment([pos2(rect.min.x + 12.0, y), pos2(rect.max.x - 12.0, y)], Stroke::new(1.0, theme.line));
            let note = ui.painter().layout(text("machine.untried").to_owned(), regular(12.5), theme.muted, WIDTH - 32.0);
            ui.painter().galley(pos2(rect.min.x + 16.0, y + 9.0), note, theme.muted);
            y += NOTE;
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

    fn choice_chip(&mut self, ui: &mut Ui, chip: Rect, name: String, label: &str, is_mine: bool) -> bool {
        let theme = self.theme;
        let response = self.click(ui, chip, name);
        let fill = if is_mine { theme.accent } else if response.hovered() { theme.hover } else { theme.panel };
        ui.painter().rect(chip, 15.0, fill, Stroke::new(1.0, if is_mine { theme.accent } else { theme.strong_line }), StrokeKind::Inside);
        theme.text(ui.painter(), chip.center(), Align2::CENTER_CENTER, label, medium(13.0), if is_mine { theme.on_accent } else { theme.text }, chip.width() - 8.0);
        response.clicked()
    }

    pub fn offer_printer(&mut self, ui: &mut Ui, left: f32, y: f32, width: f32) -> f32 {
        let view = self.tabs[self.active].view();
        let Some(own) = offered_for(&view.model, &view.nozzle, view.used.len()) else { return y };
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
    use slicer_profiles::KOBRA_X;

    use super::*;

    fn own(model: &str, places: usize) -> Mine {
        chosen(Known::named(model).expect("known"), places, USUAL_NOZZLE)
    }

    #[test]
    fn a_file_for_another_nozzle_is_offered_that_printer() {
        let offered = |model, nozzle, colors| offered_for(model, nozzle, colors).map(|own| own.id().0);
        assert_eq!(offered("Anycubic Kobra X", "0.6", 5).as_deref(), Some("kobra_x7_n06"));
        assert_eq!(offered("Anycubic Kobra S1", "0.4", 1).as_deref(), Some("anycubic_kobra_s1_1"));
        assert_eq!((offered("Anycubic Kobra X", "0.4", 1), offered("Anycubic Kobra 3", "0.6", 1)), (None, None));
        let machine = |nozzle| slicer_profiles::machine_of(&Known::named("Anycubic Kobra S1").expect("known").choice(1, nozzle), [250; 3]);
        assert_eq!((name_without_nozzle(&machine("0.6")), name_without_nozzle(&machine("0.4"))), ("Kobra S1", "Kobra S1"));
        assert!(unusual_nozzle(&machine("0.6")).is_some() && unusual_nozzle(&machine("0.4")).is_none());
        for nozzle in NOZZLES {
            assert!(rows(nozzle).len() >= 5 && rows(nozzle).iter().all(|row| row.options.iter().all(|(own, _)| has_nozzle_of(own, nozzle) && !name_of(own).is_empty())));
        }
    }

    #[test]
    fn every_printer_is_offered_once_and_has_a_name() {
        let all: Vec<Mine> = rows(USUAL_NOZZLE).into_iter().flat_map(|row| row.options).map(|(own, _)| own).collect();
        assert_eq!(all.len(), 2 * KNOWN.len());
        assert!(all.iter().enumerate().all(|(at, own)| !all[..at].contains(own) && !name_of(own).is_empty() && Mine::of(&own.id()).as_ref() == Some(own)));
    }

    #[test]
    fn the_printers_of_the_slicers_are_suggested() {
        let few = r##"# note
{"app":{"token":"x"},"models":[{"vendor":"BBL","model":"Bambu Lab A1","nozzle_diameter":"0.4"},{"vendor":"BBL","model":"Bambu Lab A1 mini"}],"presets":{"machine":"Bambu Lab A1 mini 0.4 nozzle"}}
# MD5 checksum 1"##;
        assert_eq!(likely(&models_in(few)), [own("Bambu Lab A1", 1), built_in(A1_MINI)]);
        let all = format!(r#"{{"models":[{}],"presets":{{"machine":"Anycubic Kobra X 0.4 nozzle"}}}}"#, vec![r#"{"model":"Anycubic Kobra 4"}"#; 16].join(","));
        assert_eq!(likely(&models_in(&all)), [built_in(KOBRA_X)]);
        assert!(models_in("").is_empty() && models_in("{").is_empty() && likely(&["Prusa MK4".to_owned()]).is_empty());
    }

    #[test]
    fn a_file_of_a_known_printer_offers_it_with_enough_colors() {
        assert_eq!(offered_for("Bambu Lab A1", "0.4", 4), Some(own("Bambu Lab A1", 4)));
        assert_eq!(offered_for("Bambu Lab A1", "0.4", 1), Some(own("Bambu Lab A1", 1)));
        assert_eq!((offered_for("Bambu Lab A1 mini", "0.4", 1), offered_for("Prusa MK4", "0.4", 1)), (None, None));
    }
}
