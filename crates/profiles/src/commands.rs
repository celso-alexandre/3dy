use std::collections::BTreeSet;
use std::sync::{Mutex, MutexGuard, PoisonError};

use slicer_model::private::is_gcode;
use slicer_model::{Document, Plate, ProfileKind, ProfileUse, SettingValue, SlotIndex};
use slicer_threemf::LayerCode;

use crate::catalog::{Printer, Target, base_name};
use crate::number;
use crate::text::{fill, text};

const HOTTER_NOZZLE: f64 = 20.0;
const HOTTER_BED: f64 = 15.0;
const MARGIN: f64 = 1.0;
const HIDDEN: &str = ";;;";
const OLD_NAMES: [(&str, &str); 1] = [("[first_layer_bed_temperature]", "[bed_temperature_initial_layer_single]")];
const HIGHEST_NOZZLE: &str = "nozzle_temperature_range_high";
const BED_TEMPERATURES: [&str; 4] = ["hot_plate_temp", "textured_plate_temp", "cool_plate_temp", "eng_plate_temp"];

#[derive(Clone, Debug, PartialEq)]
pub enum CommandPlace {
    Printer,
    Process,
    Filament(SlotIndex),
    Layer(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Danger {
    Nozzle { celsius: f64, most: f64 },
    Bed { celsius: f64, most: f64 },
    Outside { axis: char, to: f64 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct OwnCommand {
    pub place: CommandPlace,
    pub setting: String,
    pub code: String,
    pub new_lines: Vec<String>,
    pub missing_lines: Vec<String>,
    pub danger: Option<Danger>,
    normal: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Safety {
    pub nozzle: f64,
    pub bed: f64,
    pub official: [f64; 2],
    pub area: [[f64; 2]; 3],
}

fn approved() -> MutexGuard<'static, BTreeSet<(String, String)>> {
    static APPROVED: Mutex<BTreeSet<(String, String)>> = Mutex::new(BTreeSet::new());
    APPROVED.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn use_file_commands(commands: &[OwnCommand]) {
    let safe = commands.iter().filter(|command| command.danger.is_none());
    approved().extend(safe.map(|command| (command.setting.clone(), command.code.clone())));
}

pub fn use_normal_commands(commands: &[OwnCommand]) {
    let mut approved = approved();
    for command in commands {
        approved.remove(&(command.setting.clone(), command.code.clone()));
    }
}

impl OwnCommand {
    pub fn is_approved(&self) -> bool {
        self.danger.is_none() && approved().contains(&(self.setting.clone(), self.code.clone()))
    }

    pub fn words(&self) -> String {
        let moment = match self.setting.as_str() {
            "machine_start_gcode" => "start",
            "machine_end_gcode" => "end",
            "layer_change_gcode" | "before_layer_change_gcode" | "time_lapse_gcode" => "layer",
            "change_filament_gcode" => "color",
            "machine_pause_gcode" => "pause",
            "filament_start_gcode" | "filament_end_gcode" => "filament",
            _ if matches!(self.place, CommandPlace::Layer(_)) => "one_layer",
            _ => "other",
        };
        let height = if let CommandPlace::Layer(height) = &self.place { slicer_language::decimal(&height) } else { String::new() };
        fill(&format!("commands.{moment}"), &[("height", &height)])
    }

    pub fn danger_words(&self) -> Option<String> {
        Some(self.danger.as_ref()?.words())
    }
}

impl Danger {
    pub fn words(&self) -> String {
        match self {
            Self::Nozzle { celsius, most } => fill("commands.hot_nozzle", &[("celsius", &format!("{celsius:.0}")), ("most", &format!("{most:.0}"))]),
            Self::Bed { celsius, most } => fill("commands.hot_bed", &[("celsius", &format!("{celsius:.0}")), ("most", &format!("{most:.0}"))]),
            Self::Outside { .. } => text("commands.outside").to_owned(),
        }
    }
}

fn joined(value: &SettingValue) -> String {
    let texts = match value {
        SettingValue::One(text) => std::slice::from_ref(text),
        SettingValue::Many(texts) => texts.as_slice(),
    };
    let mut texts: Vec<String> = texts.iter().map(|text| tidy(text)).collect();
    texts.dedup();
    texts.join("\n")
}

fn tidy(code: &str) -> String {
    code.replace("\r\n", "\n").replace('\r', "\n").lines().map(str::trim).filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n")
}

fn does_something(line: &str) -> bool {
    line.starts_with(HIDDEN) || !line.starts_with(';') || line.contains('{')
}

fn executed(code: &str) -> String {
    let lines = code.lines().filter(|line| does_something(line)).map(|line| {
        OLD_NAMES.iter().fold(line.to_owned(), |line, (old, new)| line.replace(old, new))
    });
    lines.collect::<Vec<_>>().join("\n")
}

fn numbers(values: impl Iterator<Item = SettingValue>) -> f64 {
    let texts = values.flat_map(|value| match value {
        SettingValue::One(text) => vec![text],
        SettingValue::Many(texts) => texts,
    });
    texts.filter_map(|text| number::parse(&text)).fold(0.0, f64::max)
}

struct Words<'a> {
    code: &'a str,
    rest: &'a str,
}

fn command(line: &str) -> Option<Words<'_>> {
    let line = line.trim();
    let line = line.strip_prefix(HIDDEN).unwrap_or(line).split(';').next()?.trim();
    let line = match line.strip_prefix(['N', 'n']) {
        Some(numbered) if numbered.starts_with(|next: char| next.is_ascii_digit()) => numbered.trim_start_matches(|next: char| next.is_ascii_digit()).trim_start(),
        _ => line,
    };
    let is_plain = line.starts_with(['G', 'M', 'g', 'm']) && line[1..].starts_with(|next: char| next.is_ascii_digit());
    let end = if is_plain {
        1 + line[1..].find(|next: char| !next.is_ascii_digit() && next != '.').unwrap_or(line.len() - 1)
    } else {
        line.find(char::is_whitespace).unwrap_or(line.len())
    };
    (end > 0).then(|| Words { code: &line[..end], rest: &line[end..] })
}

fn after(text: &str, name: &str) -> Option<f64> {
    let upper = text.to_ascii_uppercase();
    let start = upper.find(name)? + name.len();
    let digits = upper[start..].trim_start();
    let end = digits.find(|next: char| !next.is_ascii_digit() && !matches!(next, '.' | '-' | '+')).unwrap_or(digits.len());
    digits[..end].parse().ok()
}

pub fn heat(line: &str) -> [Option<f64>; 2] {
    let Some(Words { code, rest }) = command(line) else { return [None, None] };
    let plain = || [after(rest, "S"), after(rest, "R")].into_iter().flatten().reduce(f64::max);
    match code.to_ascii_uppercase().as_str() {
        "M104" | "M109" => [plain(), None],
        "M140" | "M190" => [None, plain()],
        "M620.1" | "M620.10" => [after(rest, "T"), None],
        "G9111" => [after(rest, "EXTRUDERTEMP="), after(rest, "BEDTEMP=")],
        "SET_HEATER_TEMPERATURE" | "TEMPERATURE_WAIT" => {
            let found = [after(rest, "TARGET="), after(rest, "MINIMUM=")].into_iter().flatten().reduce(f64::max);
            if rest.to_ascii_uppercase().contains("BED") { [None, found] } else { [found, None] }
        }
        _ => [None, None],
    }
}

pub fn hottest(code: &str) -> [f64; 2] {
    let found = code.lines().map(|line| heat(line).map(|celsius| celsius.unwrap_or(0.0)));
    found.fold([0.0; 2], |all, own| [0, 1].map(|index| f64::max(all[index], own[index])))
}

fn moves(line: &str) -> Vec<(usize, f64)> {
    let Some(Words { code, rest }) = command(line) else { return Vec::new() };
    if !matches!(code.to_ascii_uppercase().as_str(), "G0" | "G1" | "G2" | "G3" | "G00" | "G01" | "G02" | "G03") {
        return Vec::new();
    }
    ["X", "Y", "Z"].iter().enumerate().filter_map(|(axis, name)| Some((axis, after(rest, name)?))).collect()
}

impl Safety {
    pub fn of(target: &Target) -> Self {
        let printer = &target.printer;
        let highest = |keys: &[&str]| {
            numbers(printer.filaments.iter().flat_map(|own| keys.iter().filter_map(|key| own.profile.values.get(*key).cloned())))
        };
        let mut area = target.machine.bed.map(|size| [0.0, f64::from(size)]);
        let codes = printer.profiles().flat_map(|own| &own.profile.values).filter(|(key, _)| is_gcode(key));
        for (axis, to) in codes.flat_map(|(_, value)| joined(value).lines().flat_map(moves).collect::<Vec<_>>()) {
            area[axis] = [area[axis][0].min(to), area[axis][1].max(to)];
        }
        let area = area.map(|[low, high]| [low - MARGIN, high + MARGIN]);
        let codes = printer.profiles().flat_map(|own| &own.profile.values).filter(|(key, _)| is_gcode(key));
        let official = codes.map(|(_, value)| hottest(&joined(value))).fold([0.0; 2], |all, own| [0, 1].map(|index| f64::max(all[index], own[index])));
        Self { official, nozzle: highest(&[HIGHEST_NOZZLE]) + HOTTER_NOZZLE, bed: highest(&BED_TEMPERATURES) + HOTTER_BED, area }
    }

    pub fn heat(&self, [nozzle, bed]: [Option<f64>; 2]) -> Option<Danger> {
        let nozzle = nozzle.filter(|celsius| *celsius > self.nozzle).map(|celsius| Danger::Nozzle { celsius, most: self.nozzle });
        nozzle.or_else(|| bed.filter(|celsius| *celsius > self.bed).map(|celsius| Danger::Bed { celsius, most: self.bed }))
    }

    pub fn reach(&self, axis: usize, to: f64) -> Option<Danger> {
        let [low, high] = self.area[axis];
        (!(low..=high).contains(&to)).then(|| Danger::Outside { axis: ['X', 'Y', 'Z'][axis], to })
    }

    fn danger(&self, code: &str, is_known: &dyn Fn(&str) -> bool) -> Option<Danger> {
        let mut is_relative = false;
        for line in code.lines() {
            match command(line).map(|words| words.code.to_ascii_uppercase()).as_deref() {
                Some("G90") => is_relative = false,
                Some("G91") => is_relative = true,
                _ => {}
            }
            if is_known(line) {
                continue;
            }
            let is_far = |(axis, to): (usize, f64)| {
                let size = self.area[axis][1] - self.area[axis][0];
                if is_relative { (to.abs() > size).then_some(Danger::Outside { axis: ['X', 'Y', 'Z'][axis], to }) } else { self.reach(axis, to) }
            };
            if let Some(danger) = self.heat(heat(line)).or_else(|| moves(line).into_iter().find_map(is_far)) {
                return Some(danger);
            }
        }
        None
    }
}

fn known_codes(printer: &Printer, kind: ProfileKind, setting: &str) -> BTreeSet<String> {
    let own = printer.profiles().filter(|own| own.profile.kind == kind);
    own.map(|own| own.profile.values.get(setting).map(joined).map(|code| executed(&code)).unwrap_or_default()).collect()
}

fn normal_of(printer: &Printer, kind: ProfileKind, name: &str, setting: &str) -> String {
    let own = match kind {
        ProfileKind::Printer => &printer.installed,
        ProfileKind::Process => printer.normal_process(),
        ProfileKind::Filament => {
            let same = printer.filaments.iter().find(|own| base_name(&own.profile.name) == base_name(name));
            same.unwrap_or_else(|| printer.normal_filament())
        }
    };
    own.profile.values.get(setting).map(joined).unwrap_or_default()
}

fn difference(safety: &Safety, place: CommandPlace, setting: &str, code: String, normal: String) -> OwnCommand {
    let lines = |code: &str| code.lines().map(str::to_owned).collect::<BTreeSet<_>>();
    let (own, known) = (lines(&code), lines(&normal));
    let danger = safety.danger(&code, &|line| known.contains(line));
    let only = |code: &str, other: &BTreeSet<String>| code.lines().filter(|line| !other.contains(*line)).map(str::to_owned).collect();
    let (new_lines, missing_lines) = (only(&code, &known), only(&normal, &own));
    OwnCommand { place, setting: setting.to_owned(), code, new_lines, missing_lines, danger, normal }
}

fn in_profile(document: &Document, used: &ProfileUse, place: &CommandPlace, target: &Target, safety: &Safety) -> Vec<OwnCommand> {
    let kind = match place {
        CommandPlace::Printer => ProfileKind::Printer,
        CommandPlace::Filament(_) => ProfileKind::Filament,
        CommandPlace::Process | CommandPlace::Layer(_) => ProfileKind::Process,
    };
    let profile = document.profiles.get(&used.profile);
    let settings: BTreeSet<&String> = profile.into_iter().flat_map(|own| own.values.keys()).chain(used.changes.keys()).collect();
    let name = profile.map_or("", |own| own.name.as_str());
    let mut found = Vec::new();
    for setting in settings.into_iter().filter(|setting| is_gcode(setting)) {
        let Some(code) = slicer_project::effective(document, used, setting).map(joined) else { continue };
        let own = executed(&code);
        if own.is_empty() || known_codes(&target.printer, kind, setting).contains(&own) {
            continue;
        }
        let normal = normal_of(&target.printer, kind, name, setting);
        found.push(difference(safety, place.clone(), setting, code, normal));
    }
    found
}

pub fn own_commands(document: &Document, plate: &Plate, layers: &[LayerCode], target: &Target) -> Vec<OwnCommand> {
    let safety = Safety::of(target);
    let settings = &plate.settings;
    let mut found = in_profile(document, &settings.printer, &CommandPlace::Printer, target, &safety);
    found.extend(in_profile(document, &settings.process, &CommandPlace::Process, target, &safety));
    for (slot, own) in settings.palette.iter().enumerate() {
        found.extend(in_profile(document, &own.filament, &CommandPlace::Filament(SlotIndex(slot as u8)), target, &safety));
    }
    found.extend(layers.iter().map(|layer| difference(&safety, CommandPlace::Layer(layer.height.clone()), LAYER_CODE, layer.code.clone(), String::new())));
    found
}

pub const LAYER_CODE: &str = "layer code";

pub fn settle_commands(plate: &mut Plate, commands: &[OwnCommand]) {
    for command in commands.iter().filter(|command| !command.is_approved()) {
        let used = match command.place {
            CommandPlace::Printer => &mut plate.settings.printer,
            CommandPlace::Process => &mut plate.settings.process,
            CommandPlace::Filament(slot) => match plate.settings.palette.get_mut(usize::from(slot.0)) {
                Some(own) => &mut own.filament,
                None => continue,
            },
            CommandPlace::Layer(_) => continue,
        };
        let is_list = matches!(command.place, CommandPlace::Filament(_));
        let value = if is_list { SettingValue::Many(vec![command.normal.clone()]) } else { SettingValue::One(command.normal.clone()) };
        used.changes.insert(command.setting.clone(), value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temperatures_are_found_however_they_are_written() {
        for (line, wanted) in [
            ("M104 S999", [Some(999.0), None]),
            ("  m109s250 ; wait", [Some(250.0), None]),
            ("N12 M104 T0 S300", [Some(300.0), None]),
            ("M190 R120", [None, Some(120.0)]),
            (";;; M104 S400", [Some(400.0), None]),
            ("SET_HEATER_TEMPERATURE HEATER=heater_bed TARGET=150", [None, Some(150.0)]),
            ("SET_HEATER_TEMPERATURE HEATER=extruder TARGET=350", [Some(350.0), None]),
            ("G9111 bedTemp=60 extruderTemp=220", [Some(220.0), Some(60.0)]),
            ("; M104 S999", [None, None]),
            ("M1040 S999", [None, None]),
            ("M104 S[first_layer_temperature]", [None, None]),
            ("", [None, None]),
        ] {
            assert_eq!(heat(line), wanted, "{line}");
        }
    }

    #[test]
    fn comments_and_old_names_are_not_commands() {
        assert_eq!(executed("; filament start gcode\n; end"), "");
        assert_eq!(executed(";;; G1 X0\n; {local a = 1}"), ";;; G1 X0\n; {local a = 1}");
        assert_eq!(executed("G9111 bedTemp=[first_layer_bed_temperature]"), "G9111 bedTemp=[bed_temperature_initial_layer_single]");
    }

    #[test]
    fn only_new_lines_are_judged() {
        let safety = Safety { nozzle: 300.0, bed: 115.0, official: [0.0; 2], area: [[-20.0, 280.0], [-5.0, 261.0], [-1.0, 261.0]] };
        let known = |line: &str| line == "G1 X-90";
        assert_eq!(safety.danger("G1 X-90\nG1 X-13\nM104 S220", &known), None);
        assert_eq!(safety.danger("G1 Y400 F9000", &known), Some(Danger::Outside { axis: 'Y', to: 400.0 }));
        assert_eq!(safety.danger("G91\nG1 Z-20\nG90\nG1 Z5", &known), None);
        assert_eq!(safety.danger("G1 Z-5", &known), Some(Danger::Outside { axis: 'Z', to: -5.0 }));
        assert_eq!(safety.danger("M140 S160", &known), Some(Danger::Bed { celsius: 160.0, most: 115.0 }));
    }
}
