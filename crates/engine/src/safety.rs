use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use slicer_package::Package;

use crate::checks::Side;
use crate::gcode::{Kind, may_heat};
use crate::prepare::Family;
use crate::problem::Problem;
use crate::shown::{Face, ON_THE_BED, ShownColors};
use crate::text::fill;

pub const PROMISE: &str = "promise.json";
const PLATE_GCODE: &str = "Metadata/plate_1.gcode";
const PROJECT: &str = "Metadata/project_settings.config";
const INFORMATION: &str = "Metadata/slice_info.config";
const PLATE_FACTS: &str = "Metadata/plate_1.json";
const NEAR_A_WALL: f64 = 0.5;
const THICKEST_FIRST_LAYER: f64 = 0.5;
const THICKEST_LAYER: f64 = 0.4;
const MOST: f64 = 0.6;
const ALL: f64 = 0.9;
const LARGE_AREA: f64 = 100.0;
const DEGREE: f64 = 1.0;
const PURGE_DIFFERENCE: f64 = 0.51;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Promise {
    pub family: Family,
    pub layers: usize,
    pub pauses: usize,
    pub colors: Vec<u8>,
    pub materials: Vec<Material>,
    pub purge: Vec<Vec<f64>>,
    pub multiplier: f64,
    pub hottest_nozzle: f64,
    pub hottest_bed: f64,
    pub area: [[f64; 2]; 3],
    pub shown: ShownColors,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Material {
    pub name: String,
    pub range: Option<[f64; 2]>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Fault {
    key: &'static str,
    found: f64,
    wanted: f64,
    tool: usize,
    axis: usize,
    kind: Option<Kind>,
}

struct Scan<'a> {
    promise: &'a Promise,
    layers: usize,
    pauses: usize,
    colors: Vec<u8>,
    nozzle: f64,
    tool: usize,
    kind: Kind,
    is_relative: bool,
    is_running: bool,
    is_flushing: bool,
    at: [f64; 3],
    walls: Vec<Option<(f64, u8)>>,
    colors_told: bool,
    faults: Vec<Fault>,
    ending: Vec<Vec<u8>>,
}

fn number(text: &[u8]) -> Option<f64> {
    std::str::from_utf8(text).ok()?.parse::<f64>().ok().filter(|value| value.is_finite())
}

fn code_of(line: &[u8]) -> &[u8] {
    line.split(|byte| *byte == b';').next().unwrap_or_default().trim_ascii()
}

impl Scan<'_> {
    fn fault(&mut self, key: &'static str, found: f64, wanted: f64) {
        if !self.faults.iter().any(|known| known.key == key) {
            self.faults.push(Fault { key, found, wanted, tool: self.tool, axis: 0, kind: None });
        }
    }

    fn outside(&mut self, axis: usize, found: f64, wanted: f64, kind: Option<Kind>) {
        let fault = Fault { key: "outside", found, wanted, tool: self.tool, axis, kind };
        match self.faults.iter_mut().find(|known| known.key == fault.key) {
            Some(known) if (known.found - known.wanted).abs() < (found - wanted).abs() => *known = fault,
            Some(_) => {}
            None => self.faults.push(fault),
        }
    }

    fn command_heat(&mut self, line: &[u8]) {
        if !may_heat(line) {
            return;
        }
        let [nozzle, bed] = slicer_profiles::heat(&String::from_utf8_lossy(line));
        if let Some(nozzle) = nozzle.filter(|nozzle| *nozzle > self.promise.hottest_nozzle + DEGREE) {
            self.fault("hot_command", nozzle, self.promise.hottest_nozzle);
        }
        if let Some(bed) = bed.filter(|bed| *bed > self.promise.hottest_bed + DEGREE) {
            self.fault("hot_bed", bed, self.promise.hottest_bed);
        }
    }

    fn line(&mut self, line: &[u8]) {
        self.command_heat(line);
        if let Some(comment) = line.strip_prefix(b";") {
            self.told_colors(comment);
            match comment.trim_ascii() {
                b"EXECUTABLE_BLOCK_START" => self.is_running = true,
                b"EXECUTABLE_BLOCK_END" => self.is_running = false,
                b"LAYER_CHANGE" | b"CHANGE_LAYER" => self.layers += 1,
                b"PAUSE_PRINT" | b"PAUSE_PRINTING" => self.pauses += 1,
                b"FLUSH_START" => self.is_flushing = true,
                b"FLUSH_END" => self.is_flushing = false,
                other => {
                    let name = [&b"TYPE:"[..], b"FEATURE:"].iter().find_map(|start| other.strip_prefix(*start));
                    if let Some(name) = name {
                        self.kind = Kind::named(&String::from_utf8_lossy(name.trim_ascii()));
                    }
                }
            }
            return;
        }
        let code = code_of(line);
        if !self.is_running || code.is_empty() {
            return;
        }
        match code {
            b"G90" => self.is_relative = false,
            b"G91" => self.is_relative = true,
            [b'G', b'0'..=b'3', b' ', rest @ ..] => {
                if self.motion(rest) {
                    self.ending.clear();
                    return;
                }
            }
            [b'T', digits @ ..] if !digits.is_empty() && digits.iter().all(u8::is_ascii_digit) => {
                if let Some(tool) = number(digits).filter(|tool| *tool < 32.0) {
                    self.tool = tool as usize;
                }
            }
            [b'M' | b'G' | b'S' | b'T', ..] => self.heat(code),
            _ => {}
        }
        self.ending.push(code.to_vec());
    }

    fn heat(&mut self, code: &[u8]) {
        let is_heating = [&b"M104"[..], b"M109", b"M140", b"M190", b"G9111", b"SET_HEATER", b"TEMPERATURE_WAIT"].iter().any(|start| code.starts_with(start));
        let Some(text) = std::str::from_utf8(code).ok().filter(|_| is_heating) else { return };
        let [nozzle, _] = slicer_profiles::heat(text);
        self.nozzle = nozzle.unwrap_or(self.nozzle);
    }

    fn motion(&mut self, words: &[u8]) -> bool {
        let (mut is_moving, mut is_extruding) = (false, false);
        let mut beyond = Vec::new();
        let from = self.at;
        for word in words.split(|byte| *byte == b' ').filter(|word| word.len() > 1) {
            let axis = match word[0] {
                b'X' => 0,
                b'Y' => 1,
                b'Z' => 2,
                b'E' => {
                    is_extruding = number(&word[1..]).is_some_and(|laid| laid > 0.0);
                    continue;
                }
                _ => continue,
            };
            let Some(to) = number(&word[1..]) else {
                self.fault("unreadable", 0.0, 0.0);
                continue;
            };
            is_moving |= axis < 2;
            self.at[axis] = if self.is_relative { self.at[axis] + to } else { to };
            let [low, high] = self.promise.area[axis];
            if !self.is_relative && !(low..=high).contains(&to) {
                beyond.push((axis, to, if to < low { low } else { high }));
            }
        }
        for (axis, to, limit) in beyond {
            self.outside(axis, to, limit, is_extruding.then_some(self.kind));
        }
        let is_printing = is_moving && is_extruding && self.layers > 0 && !self.is_flushing;
        if is_printing {
            self.color();
            match self.kind {
                Kind::OuterWall | Kind::OverhangWall => self.passes(from, Face::Side),
                Kind::TopSurface => self.passes(from, Face::Top),
                Kind::BottomSurface => self.passes(from, Face::Bottom),
                _ => {}
            }
        }
        is_printing
    }

    fn told_colors(&mut self, comment: &[u8]) {
        let Some((key, value)) = std::str::from_utf8(comment).ok().and_then(|text| text.split_once('=')) else { return };
        if key.trim() == "filament_colour" {
            self.colors_told = true;
            self.has_places(value.split(';').map(str::trim));
        }
    }

    fn has_places<'a>(&mut self, found: impl Iterator<Item = &'a str>) {
        let found: Vec<&str> = found.collect();
        if let Some(place) = wrong_place(&found, &self.promise.shown) {
            self.fault("color_list", 0.0, 0.0);
            self.faults.iter_mut().filter(|fault| fault.key == "color_list").for_each(|fault| fault.tool = place);
        }
    }

    fn passes(&mut self, from: [f64; 3], face: Face) {
        let points = &self.promise.shown.points;
        let [to_x, to_y, height] = self.at;
        let [low, high] = match face {
            Face::Side => [height - THICKEST_LAYER, height + 0.01],
            Face::Top => [height - 0.15, height + 0.25],
            Face::Bottom if height <= THICKEST_FIRST_LAYER => [-ON_THE_BED, ON_THE_BED],
            Face::Bottom => return,
        };
        let start = points.partition_point(|point| point.at[2] < low);
        for (index, point) in points.iter().enumerate().skip(start).take_while(|(_, point)| point.at[2] <= high).filter(|(_, point)| point.face == face) {
            let (along, away) = ([to_x - from[0], to_y - from[1]], [point.at[0] - from[0], point.at[1] - from[1]]);
            let length = along[0] * along[0] + along[1] * along[1];
            let share = if length > 0.0 { ((along[0] * away[0] + along[1] * away[1]) / length).clamp(0.0, 1.0) } else { 0.0 };
            let distance = (away[0] - share * along[0]).hypot(away[1] - share * along[1]);
            if distance <= NEAR_A_WALL && self.walls[index].is_none_or(|(known, _)| distance < known) {
                self.walls[index] = Some((distance, self.tool as u8));
            }
        }
    }

    fn color(&mut self) {
        let tool = self.tool as u8;
        if !self.promise.shown.places.get(self.tool).is_some_and(Option::is_some) {
            self.fault("color_place", 0.0, 0.0);
        }
        if !self.colors.contains(&tool) {
            self.colors.push(tool);
        }
        let Some([low, high]) = self.promise.materials.get(self.tool).and_then(|material| material.range) else { return };
        if self.nozzle > high + DEGREE {
            self.fault("hot_nozzle", self.nozzle, high);
        } else if self.nozzle < low - DEGREE {
            self.fault("cold_nozzle", self.nozzle, low);
        }
    }
}

pub(crate) fn plain_lines(code: &str) -> Vec<String> {
    let mut depth = 0_usize;
    let mut found = Vec::new();
    for line in code.lines().map(str::trim) {
        if line.contains("{if") {
            depth += 1;
        }
        let own = String::from_utf8_lossy(code_of(line.as_bytes())).into_owned();
        if depth == 0 && !own.is_empty() && !own.contains(['{', '}', '[']) {
            found.push(own);
        }
        if line.contains("{endif}") {
            depth = depth.saturating_sub(1);
        }
    }
    found
}

fn has_ending(ending: &[Vec<u8>], end_code: &str) -> bool {
    let mut rest = ending.iter();
    let is_cooled = |command: &[u8]| ending.iter().any(|line| line.starts_with(command) && line.windows(2).any(|part| part == b"S0"));
    is_cooled(b"M104") && is_cooled(b"M140") && plain_lines(end_code).iter().all(|wanted| rest.any(|line| line == wanted.as_bytes()))
}

fn texts(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(text)) => vec![text.clone()],
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        _ => Vec::new(),
    }
}

fn has_purge(settings: &Value, promise: &Promise) -> bool {
    let count = promise.purge.len();
    if promise.family != Family::Anycubic || count < 2 {
        return true;
    }
    let cells: Vec<f64> = texts(settings.get("flush_volumes_matrix")).iter().filter_map(|cell| cell.trim().parse().ok()).collect();
    let multiplier = texts(settings.get("printer_flush_multiplier")).first().and_then(|text| text.trim().parse::<f64>().ok());
    let side = (cells.len() as f64).sqrt() as usize;
    let is_equal = |from: usize, to: usize| (cells[from * side + to] - promise.purge[from][to]).abs() < PURGE_DIFFERENCE;
    side * side == cells.len()
        && side >= count
        && multiplier.is_some_and(|multiplier| (multiplier - promise.multiplier).abs() < 1e-6)
        && (0..count).all(|from| promise.purge[from].len() == count && (0..count).all(|to| from == to || is_equal(from, to)))
}

fn wrong_place(found: &[&str], shown: &ShownColors) -> Option<usize> {
    let is_right = |place: usize, wanted: &Option<String>| match (wanted, found.get(place)) {
        (Some(wanted), Some(found)) => found.get(..7).is_some_and(|found| found.eq_ignore_ascii_case(wanted)),
        (Some(_), None) => false,
        (None, _) => true,
    };
    let wrong = shown.places.iter().enumerate().find(|(place, wanted)| !is_right(*place, wanted)).map(|(place, _)| place);
    wrong.or_else(|| (found.len() > shown.places.len()).then_some(shown.places.len()))
}

fn swapped(shown: &ShownColors, walls: &[Option<(f64, u8)>]) -> Option<(u8, u8)> {
    #[derive(Default)]
    struct Seen {
        by_tool: BTreeMap<u8, f64>,
        sure: f64,
        sure_and_wrong: f64,
    }
    let mut seen: BTreeMap<u8, Seen> = BTreeMap::new();
    for (point, (_, tool)) in shown.points.iter().zip(walls).filter_map(|(point, wall)| Some((point, (*wall)?))) {
        let known = seen.entry(point.place).or_default();
        *known.by_tool.entry(tool).or_default() += point.area;
        if point.is_sure {
            known.sure += point.area;
            known.sure_and_wrong += if tool == point.place { 0.0 } else { point.area };
        }
    }
    let main = |place: u8| {
        let known = seen.get(&place)?;
        let (tool, area) = known.by_tool.iter().max_by(|first, second| first.1.total_cmp(second.1))?;
        (*area >= MOST * known.by_tool.values().sum::<f64>()).then_some(*tool)
    };
    for (place, known) in &seen {
        let Some(tool) = main(*place).filter(|tool| tool != place) else { continue };
        let mut next = Some(tool);
        for _ in 0..seen.len() {
            if next == Some(*place) {
                return Some((*place, tool));
            }
            next = next.and_then(main);
        }
        if known.sure >= LARGE_AREA && known.sure_and_wrong >= ALL * known.sure {
            return Some((*place, tool));
        }
    }
    None
}

fn listed<'a>(information: &'a str, plate: &'a Value) -> [Vec<(usize, &'a str)>; 2] {
    let attribute = |line: &'a str, name: &str| line.split_once(&format!(" {name}=\""))?.1.split('"').next();
    let filaments = information.lines().filter(|line| line.trim_start().starts_with("<filament "));
    let of_plate = |line: &'a str| Some((attribute(line, "id")?.parse::<usize>().ok()?.checked_sub(1)?, attribute(line, "color")?));
    let items = |key: &str| plate.get(key).and_then(Value::as_array).into_iter().flatten();
    let numbers = items("filament_ids").filter_map(|number| usize::try_from(number.as_u64()?).ok());
    [filaments.filter_map(of_plate).collect(), numbers.zip(items("filament_colors").filter_map(Value::as_str)).collect()]
}

fn wrong_in_lists(information: &str, plate: &Value, shown: &ShownColors) -> Option<usize> {
    let is_right = |(place, found): &(usize, &str)| {
        let wanted = shown.places.get(*place).and_then(Option::as_ref);
        wanted.is_some_and(|wanted| found.get(..7).is_some_and(|found| found.eq_ignore_ascii_case(wanted)))
    };
    let lists = listed(information, plate);
    if lists[0].is_empty() {
        return Some(0);
    }
    lists.into_iter().flatten().find(|own| !is_right(own)).map(|(place, _)| place)
}

fn examine(gcode: &[u8], settings: &Value, promise: &Promise) -> Vec<Fault> {
    let mut scan = Scan {
        promise,
        layers: 0,
        pauses: 0,
        colors: Vec::new(),
        nozzle: 0.0,
        tool: 0,
        kind: Kind::Start,
        is_relative: false,
        is_running: false,
        is_flushing: false,
        at: [0.0; 3],
        walls: vec![None; promise.shown.points.len()],
        colors_told: false,
        faults: Vec::new(),
        ending: Vec::new(),
    };
    gcode.split(|byte| *byte == b'\n').for_each(|line| scan.line(line.trim_ascii()));
    let mut colors = std::mem::take(&mut scan.colors);
    colors.sort_unstable();
    let (layers, pauses) = (scan.layers, scan.pauses);
    if layers != promise.layers {
        scan.fault("layers", layers as f64, promise.layers as f64);
    }
    if pauses < promise.pauses {
        scan.fault("pauses", pauses as f64, promise.pauses as f64);
    }
    if colors != promise.colors {
        scan.fault("colors", colors.len() as f64, promise.colors.len() as f64);
    }
    let end_code = texts(settings.get("machine_end_gcode")).join("\n");
    if scan.is_running || !has_ending(&scan.ending, &end_code) {
        scan.fault("ending", 0.0, 0.0);
    }
    let listed = texts(settings.get("filament_colour"));
    scan.has_places(listed.iter().map(String::as_str));
    if !scan.colors_told {
        scan.fault("color_list", 0.0, 0.0);
    }
    if let Some((place, tool)) = swapped(&promise.shown, &scan.walls) {
        scan.tool = usize::from(place);
        scan.fault("color_swapped", f64::from(tool) + 1.0, 0.0);
    }
    if !has_purge(settings, promise) {
        scan.fault("purge", 0.0, 0.0);
    }
    if scan.faults.iter().any(|fault| fault.key == "hot_nozzle") {
        scan.faults.retain(|fault| fault.key != "hot_command");
    }
    scan.faults
}

impl Fault {
    fn words(self, promise: &Promise) -> String {
        let number = |value: f64| format!("{value:.0}");
        let material = promise.materials.get(self.tool).map_or("?", |material| material.name.as_str());
        let mut values = vec![("material", material.to_owned()), ("color", (self.tool + 1).to_string())];
        if self.key == "outside" {
            let digits = (1..6).find(|digits| (self.found - self.wanted).abs() * 10_f64.powi(*digits) >= 1.0).unwrap_or(6) as usize;
            let exact = |value: f64| slicer_language::decimal(&format!("{value:.digits$}"));
            let what = self.kind.map_or_else(|| fill("safety.movement", &[]), |kind| fill(&format!("compare.kind.{}", kind.key()), &[]));
            let side = Side::of(self.axis, self.found < self.wanted).words();
            values.extend([("what", what), ("side", side), ("axis", ["X", "Y", "Z"][self.axis].to_owned()), ("found", exact(self.found)), ("wanted", exact(self.wanted))]);
        } else {
            values.extend([("found", number(self.found)), ("wanted", number(self.wanted))]);
        }
        fill(&format!("safety.{}", self.key), &values)
    }
}

pub fn before_printing(package: &Path, promise: &Promise) -> Result<(), Problem> {
    after_slicing(package, promise, false)
}

pub(crate) fn after_slicing(package: &Path, promise: &Promise, is_outside_told: bool) -> Result<(), Problem> {
    let bad = |error: slicer_package::PackageError| Problem::BadResult { reason: format!("package: {error}") };
    let package = Package::read(package).map_err(bad)?;
    let settings: Value = serde_json::from_slice(&package.bytes(PROJECT).map_err(bad)?).map_err(|error| Problem::BadResult { reason: error.to_string() })?;
    let mut faults = examine(&package.bytes(PLATE_GCODE).map_err(bad)?, &settings, promise);
    let information = package.bytes(INFORMATION).map_err(bad)?;
    let plate = package.bytes(PLATE_FACTS).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or(Value::Null);
    if let Some(place) = wrong_in_lists(&String::from_utf8_lossy(&information), &plate, &promise.shown)
        && !faults.iter().any(|fault| fault.key == "color_list")
    {
        faults.push(Fault { key: "color_list", found: 0.0, wanted: 0.0, tool: place, axis: 0, kind: None });
    }
    faults.retain(|fault| !(is_outside_told && fault.key == "outside" && fault.kind.is_some()));
    if faults.is_empty() {
        return Ok(());
    }
    let reasons: Vec<String> = faults.into_iter().map(|fault| fault.words(promise)).collect();
    Err(Problem::Unsafe { reasons: reasons.join(" ") })
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use slicer_model::{MachineId, SettingValue};
    use slicer_profiles::{A1_MINI, Catalog, KOBRA_X};

    use super::*;

    const GOOD: &str = "; filament_colour = #FF8000;#000000\n; EXECUTABLE_BLOCK_START\nM140 S60\nM109 S220\nG90\nG1 X-13 Y0 F9000\n;LAYER_CHANGE\nG1 X10 Y10 E1\nM104 S205\nT1\nG1 X20 Y10 E1\n;PAUSE_PRINT\nM600\n;LAYER_CHANGE\nG91\nG1 Z-900\nG90\nG1 X20 Y20 E1\nT0\nG1 X10 Y20 E1\nG1 E-1\nM400\nM140 S0 ; off\nM104 S0 ; off\nM84; motors\n; EXECUTABLE_BLOCK_END\n";

    fn promise() -> Promise {
        let material = Material { name: "PLA".into(), range: Some([190.0, 230.0]) };
        Promise {
            family: Family::Anycubic,
            layers: 2,
            pauses: 1,
            colors: vec![0, 1],
            materials: vec![material.clone(), material],
            purge: vec![vec![0.0, 144.0], vec![180.0, 0.0]],
            multiplier: 1.0,
            hottest_nozzle: 230.0,
            hottest_bed: 65.0,
            area: [[-14.0, 261.0], [-6.0, 261.0], [-1.0, 261.0]],
            shown: ShownColors { places: vec![Some("#FF8000".into()), Some("#000000".into()), None, None], purge: Vec::new(), points: Vec::new() },
        }
    }

    fn settings() -> Value {
        json!({
            "machine_end_gcode": "M400\n{if spiral_mode}\nM999\n{endif}\nM140 S0 ; off\nM104 S0\nM84",
            "flush_volumes_matrix": ["0", "144", "180", "0"],
            "printer_flush_multiplier": "1",
            "filament_colour": ["#FF8000", "#000000FF"],
        })
    }

    fn keys(gcode: &str, settings: &Value) -> Vec<&'static str> {
        let faults = examine(gcode.as_bytes(), settings, &promise());
        for fault in &faults {
            assert!(!fault.words(&promise()).contains(['{', '?']), "{fault:?}");
        }
        faults.into_iter().map(|fault| fault.key).collect()
    }

    #[test]
    fn a_good_file_passes_and_every_fault_is_found() {
        assert_eq!(keys(GOOD, &settings()), [""; 0]);
        assert_eq!(keys(&GOOD.replacen("M109 S220", "M104 S140\nM109 S220 ; M104 S400", 1), &settings()), [""; 0]);
        for (from, to, wanted) in [
            ("M104 S205", "M104 S245", "hot_nozzle"),
            ("M104 S205", "M104 S150", "cold_nozzle"),
            ("M140 S60", "M140 S160", "hot_bed"),
            ("M140 S60", "M140 S70", "hot_bed"),
            ("M109 S220", "M104 S400\nM109 S220", "hot_command"),
            ("M109 S220", "G9111 bedTemp=60 extruderTemp=300\nM109 S220", "hot_command"),
            ("M109 S220", ";;; M104 S400\nM109 S220", "hot_command"),
            ("; EXECUTABLE_BLOCK_START", "M104 S400\n; EXECUTABLE_BLOCK_START", "hot_command"),
            ("M84; motors", "M104 S400\nM104 S0\nM84; motors", "hot_command"),
            ("G1 X20 Y20 E1", "G1 X20 Y300 E1", "outside"),
            ("G1 X20 Y20 E1", "G1 X20 Ynan E1", "unreadable"),
            (";LAYER_CHANGE\nG91", "G91", "layers"),
            (";PAUSE_PRINT\n", "", "pauses"),
            ("\nT1\n", "\n", "colors"),
            ("M84; motors\n", "", "ending"),
            ("M104 S0 ; off\n", "", "ending"),
            ("; EXECUTABLE_BLOCK_END\n", "", "ending"),
        ] {
            assert!(GOOD.contains(from), "{from}");
            assert_eq!(keys(&GOOD.replacen(from, to, 1), &settings()), [wanted], "{from} -> {to}");
        }
    }

    #[test]
    fn a_color_with_another_number_is_never_let_out() {
        for (from, to, wanted) in [
            ("#FF8000;#000000", "#000000;#FF8000", "color_list"),
            ("#FF8000;#000000", "#FF8000", "color_list"),
            ("; filament_colour = #FF8000;#000000\n", "", "color_list"),
        ] {
            assert_eq!(keys(&GOOD.replacen(from, to, 1), &settings()), [wanted], "{from} -> {to}");
        }
        assert_eq!(keys(&GOOD.replacen("T1\n", "T2\n", 1), &settings()), ["color_place", "colors"]);
        let mut other = settings();
        other["filament_colour"] = json!(["#000000", "#FF8000"]);
        assert_eq!(keys(GOOD, &other), ["color_list"]);

        let lists = |information: &str, ids: Value, colors: Value| wrong_in_lists(information, &json!({"filament_ids": ids, "filament_colors": colors}), &promise().shown);
        let line = |id: usize, color: &str| format!("<filament id=\"{id}\" type=\"PLA\" color=\"{color}\"/>\n");
        let right = line(1, "#FF8000") + &line(2, "#000000");
        assert_eq!(lists(&right, json!([0, 1]), json!(["#FF8000", "#000000"])), None);
        assert_eq!(lists(&line(2, "#000000"), json!([1]), json!(["#000000"])), None);
        assert_eq!(lists(&right, json!([0, 1]), json!(["#000000", "#FF8000"])), Some(0));
        assert_eq!(lists(&(line(1, "#000000") + &line(2, "#FF8000")), Value::Null, Value::Null), Some(0));
        assert_eq!(lists(&line(3, "#000000"), Value::Null, Value::Null), Some(2));
        assert_eq!(lists("", Value::Null, Value::Null), Some(0));
    }

    #[test]
    fn the_color_at_a_point_of_the_model_is_compared_with_the_number_that_prints_there() {
        use crate::shown::ColorPoint;
        let shown = |is_sure: bool| ShownColors {
            points: (0..3).map(|place| ColorPoint { face: Face::Side, at: [10.0 * f64::from(place), 0.0, 1.0], place, area: 200.0, is_sure }).collect(),
            ..ShownColors::default()
        };
        let walls = |tools: [u8; 3]| tools.map(|tool| Some((0.1, tool)));
        for (tools, wanted) in [([0, 1, 2], None), ([1, 0, 2], Some((0, 1))), ([1, 2, 0], Some((0, 1))), ([0, 0, 2], None)] {
            assert_eq!(swapped(&shown(false), &walls(tools)), wanted, "{tools:?}");
        }
        assert_eq!(swapped(&shown(true), &walls([0, 0, 2])), Some((1, 0)));
        let point = |x: f64, z: f64, place: u8| ColorPoint { face: Face::Side, at: [x, 10.0, z], place, area: 5.0, is_sure: false };
        let gcode = |first: u8, second: u8| {
            let wall = |tool: u8, x: u8| format!("T{tool}\nG1 X{x} Y0 F9000\n;TYPE:Outer wall\nG1 X{x} Y20 E1\n");
            format!("{}{}", wall(first, 10), wall(second, 20))
        };
        let own = Promise { shown: ShownColors { points: vec![point(10.0, 0.95, 0), point(20.0, 0.95, 1), point(20.0, 5.0, 0)], ..promise().shown }, ..promise() };
        for (first, second, wanted) in [(0, 1, vec![]), (1, 0, vec!["color_swapped"])] {
            let gcode = GOOD.replacen("M104 S205\n", &format!("G1 Z1\n{}M104 S205\n", gcode(first, second)), 1);
            let found = examine(gcode.as_bytes(), &settings(), &own);
            assert_eq!(found.iter().map(|fault| fault.key).collect::<Vec<_>>(), wanted);
            assert!(found.into_iter().all(|fault| !fault.words(&own).contains(['{', '?'])));
        }
    }

    #[test]
    fn what_goes_outside_is_named_with_its_side_and_numbers_that_differ() {
        let wanted = |what: &str, side: Side, found: &str, limit: &str| {
            let values = [("what", what), ("side", &side.words()), ("axis", "Y"), ("found", found), ("wanted", limit)];
            fill("safety.outside", &values.map(|(name, value)| (name, value.to_owned())))
        };
        let words = |gcode: String| -> Vec<String> {
            examine(gcode.as_bytes(), &settings(), &promise()).into_iter().map(|fault| fault.words(&promise())).collect()
        };
        let support = GOOD.replacen("G1 X20 Y20 E1", ";TYPE:Support\nG1 X20 Y-6.011 E1\nG1 X20 Y-6.0004 E1", 1);
        assert_eq!(words(support), [wanted(&fill("compare.kind.support", &[]), Side::Front, "-6,01", "-6,00")]);
        let travel = GOOD.replacen("G1 X20 Y20 E1", "G1 X20 Y275 F9000\nG1 X20 Y20 E1", 1);
        assert_eq!(words(travel), [wanted(&fill("safety.movement", &[]), Side::Back, "275,0", "261,0")]);
    }

    #[test]
    fn the_real_start_commands_of_both_printers_pass_and_a_wrong_heat_in_them_does_not() {
        let Ok(catalog) = Catalog::installed() else { return };
        for (name, family) in [(KOBRA_X, Family::Anycubic), (A1_MINI, Family::Bambu)] {
            let target = catalog.target(&MachineId(name.into())).expect("the printer");
            let code = |key: &str| {
                let value = target.printer.profiles().find_map(|own| own.profile.values.get(key)).expect("the commands");
                match value {
                    SettingValue::One(text) => text.clone(),
                    SettingValue::Many(texts) => texts.join("\n"),
                }
            };
            let filled = |code: &str| {
                let line = |line: &str| {
                    let heat = if line.to_lowercase().contains("bed") { "60" } else { "220" };
                    let Some(start) = line.find(['{', '[']) else { return line.to_owned() };
                    let end = line.rfind(['}', ']']).map_or(line.len(), |end| end + 1);
                    if line[..start].contains("bedTemp=") { "G9111 bedTemp=60 extruderTemp=220".to_owned() } else { format!("{}{heat}{}", &line[..start], line.get(end..).unwrap_or_default()) }
                };
                code.lines().map(line).collect::<Vec<_>>().join("\n")
            };
            let safety = slicer_profiles::Safety::of(target);
            let own = Promise { family, hottest_nozzle: safety.official[0].max(230.0), hottest_bed: safety.official[1].max(65.0), ..promise() };
            let faults = |start: &str| {
                let gcode = format!("{}\n{GOOD}", filled(start));
                let found = examine(gcode.as_bytes(), &settings(), &own);
                found.into_iter().map(|fault| fault.key).filter(|key| key.starts_with("hot")).collect::<Vec<_>>()
            };
            let start = code("machine_start_gcode");
            assert!(slicer_profiles::hottest(&filled(&start))[0] >= 220.0, "{name}");
            assert_eq!(faults(&start), [""; 0], "{name}");
            assert_eq!(faults(&format!("M104 S400\n{start}")), ["hot_command"], "{name}");
            assert_eq!(faults(&format!("{start}\nM190 S100")), ["hot_bed"], "{name}");
        }
    }

    #[test]
    fn the_purge_table_must_be_there_and_equal() {
        for (key, value) in [
            ("flush_volumes_matrix", json!(["0", "144", "120", "0"])),
            ("flush_volumes_matrix", json!(["0"])),
            ("flush_volumes_matrix", Value::Null),
            ("printer_flush_multiplier", json!("0.5")),
            ("printer_flush_multiplier", Value::Null),
        ] {
            let mut settings = settings();
            settings[key] = value;
            assert_eq!(keys(GOOD, &settings), ["purge"], "{key}");
        }
        let mut larger = settings();
        larger["flush_volumes_matrix"] = json!(["0", "144", "9", "180", "0", "9", "9", "9", "0"]);
        assert_eq!(keys(GOOD, &larger), [""; 0]);
    }
}
