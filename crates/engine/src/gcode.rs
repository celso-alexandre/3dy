use std::collections::{BTreeMap, HashMap};
use std::io::{self, BufRead};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[repr(u8)]
pub enum Kind {
    OuterWall,
    InnerWall,
    OverhangWall,
    SparseInfill,
    SolidInfill,
    TopSurface,
    BottomSurface,
    Bridge,
    GapInfill,
    Ironing,
    Skirt,
    Brim,
    Support,
    SupportInterface,
    Tower,
    Start,
    Purge,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Share {
    Piece,
    Support,
    Purge,
    Tower,
    Start,
}

impl Kind {
    pub const ALL: [Self; 18] = [
        Self::OuterWall,
        Self::InnerWall,
        Self::OverhangWall,
        Self::SparseInfill,
        Self::SolidInfill,
        Self::TopSurface,
        Self::BottomSurface,
        Self::Bridge,
        Self::GapInfill,
        Self::Ironing,
        Self::Skirt,
        Self::Brim,
        Self::Support,
        Self::SupportInterface,
        Self::Tower,
        Self::Start,
        Self::Purge,
        Self::Other,
    ];

    pub(crate) fn named(name: &str) -> Self {
        match name {
            "Outer wall" => Self::OuterWall,
            "Inner wall" => Self::InnerWall,
            "Overhang wall" => Self::OverhangWall,
            "Sparse infill" => Self::SparseInfill,
            "Internal solid infill" | "Solid infill" => Self::SolidInfill,
            "Top surface" => Self::TopSurface,
            "Bottom surface" => Self::BottomSurface,
            "Bridge" | "Internal Bridge" => Self::Bridge,
            "Gap infill" | "Gap fill" => Self::GapInfill,
            "Ironing" => Self::Ironing,
            "Skirt" => Self::Skirt,
            "Brim" => Self::Brim,
            "Support" | "Support transition" => Self::Support,
            "Support interface" => Self::SupportInterface,
            "Prime tower" | "Wipe tower" => Self::Tower,
            "Custom" => Self::Start,
            "Flush" => Self::Purge,
            _ => Self::Other,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::OuterWall => "outer_wall",
            Self::InnerWall => "inner_wall",
            Self::OverhangWall => "overhang_wall",
            Self::SparseInfill => "sparse_infill",
            Self::SolidInfill => "solid_infill",
            Self::TopSurface => "top_surface",
            Self::BottomSurface => "bottom_surface",
            Self::Bridge => "bridge",
            Self::GapInfill => "gap_infill",
            Self::Ironing => "ironing",
            Self::Skirt => "skirt",
            Self::Brim => "brim",
            Self::Support => "support",
            Self::SupportInterface => "support_interface",
            Self::Tower => "tower",
            Self::Start => "start",
            Self::Purge => "purge",
            Self::Other => "other",
        }
    }

    pub fn share(self) -> Share {
        match self {
            Self::Support | Self::SupportInterface => Share::Support,
            Self::Tower => Share::Tower,
            Self::Purge => Share::Purge,
            Self::Start => Share::Start,
            _ => Share::Piece,
        }
    }
}

pub const NO_OBJECT: u16 = u16::MAX;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    pub from: [f32; 2],
    pub to: [f32; 2],
    pub z: f32,
    pub width: u16,
    pub object: u16,
    pub kind: Kind,
    pub tool: u8,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layer {
    pub z: f32,
    pub height: f32,
    pub first: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrintedObject {
    pub name: String,
    pub label: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorChange {
    pub layer: usize,
    pub from: Option<u8>,
    pub to: u8,
    pub purged: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Sliced {
    pub segments: Vec<Segment>,
    pub layers: Vec<Layer>,
    pub objects: Vec<PrintedObject>,
    pub changes: Vec<ColorChange>,
    pub switches: usize,
    pub laid: BTreeMap<(u8, Share), f64>,
    pub primed: BTreeMap<u8, f64>,
    pub laid_by_kind: BTreeMap<(u8, Kind), f64>,
    pub laid_by_object: BTreeMap<(u16, u8), f64>,
    pub tower_by_layer: BTreeMap<(usize, u8), f64>,
    pub colors_by_layer: Vec<Vec<u8>>,
    pub settings: HashMap<String, String>,
    pub seconds: Option<f64>,
    pub generator: String,
    pub reached_end: bool,
    pub pauses: usize,
    pub hottest: [Option<f64>; 2],
    pub reach: [[f64; 2]; 3],
    pub is_complete: bool,
}

const MOST_TOOLS: usize = 32;
const MOST_SETTINGS: usize = 4096;
const MOST_LINE: u64 = 64 << 20;
const ARC_ERROR: f64 = 0.02;

fn number(bytes: &[u8]) -> Option<f64> {
    std::str::from_utf8(bytes).ok()?.trim().parse::<f64>().ok().filter(|value| value.is_finite())
}

pub fn duration(text: &str) -> Option<f64> {
    let mut total = 0.0;
    let mut found = false;
    for word in text.split_whitespace() {
        let unit = word.chars().last()?;
        let scale = match unit {
            'd' => 86400.0,
            'h' => 3600.0,
            'm' => 60.0,
            's' => 1.0,
            _ => break,
        };
        total += word[..word.len() - 1].parse::<f64>().ok()? * scale;
        found = true;
    }
    found.then_some(total)
}

#[derive(Default)]
struct Hidden {
    purged: f64,
    is_purging: bool,
    pushed: f64,
}

const SHORTEST_UNLOADING: f64 = 10.0;

struct Unseen {
    change: usize,
    hidden: Hidden,
}

impl Hidden {
    fn run(&mut self, line: &[u8]) {
        let first = line.split(|byte| *byte == b';').find(|part| !part.trim_ascii().is_empty()).unwrap_or_default();
        let mut words = first.split(|byte| *byte == b' ').filter(|word| !word.is_empty());
        if words.next() != Some(b"G1") {
            return;
        }
        let length = words.find_map(|word| number(word.strip_prefix(b"E")?)).unwrap_or(0.0);
        if self.is_purging {
            self.purged += length;
        }
        if length > 0.0 || length <= -SHORTEST_UNLOADING {
            self.pushed += length;
        }
    }
}

fn pulled_before_the_cut(text: &[u8]) -> Option<f64> {
    let words = text.strip_prefix(b"M620.11 S1")?.split(|byte| *byte == b' ');
    let length = words.filter_map(|word| number(word.strip_prefix(b"E")?)).next()?;
    (length < 0.0).then_some(-length)
}

struct Reader {
    sliced: Sliced,
    position: [f64; 3],
    extruder: f64,
    is_absolute: bool,
    is_extruder_absolute: bool,
    owed: f64,
    width: u16,
    kind: Kind,
    tool: Option<u8>,
    object: u16,
    names: HashMap<String, u16>,
    hidden: Option<Hidden>,
    flushed: f64,
    flush_from: Option<u8>,
    unseen: Vec<Unseen>,
}

pub fn read(mut input: impl BufRead) -> io::Result<Sliced> {
    let mut reader = Reader {
        sliced: Sliced { reach: [[f64::MAX, f64::MIN]; 3], ..Sliced::default() },
        position: [0.0; 3],
        extruder: 0.0,
        is_absolute: true,
        is_extruder_absolute: true,
        owed: 0.0,
        width: 0,
        kind: Kind::Start,
        tool: None,
        object: NO_OBJECT,
        names: HashMap::new(),
        hidden: None,
        flushed: 0.0,
        flush_from: None,
        unseen: Vec::new(),
    };
    let mut line = Vec::new();
    loop {
        line.clear();
        if io::Read::take(&mut input, MOST_LINE).read_until(b'\n', &mut line)? == 0 {
            break;
        }
        let text = line.trim_ascii();
        reader.heat(text);
        match text.strip_prefix(b";") {
            Some(comment) => reader.comment(comment),
            None => reader.command(text),
        }
    }
    reader.count_unseen();
    let mut sliced = reader.sliced;
    sliced.is_complete = sliced.settings.contains_key("total filament used [g]")
        || sliced.settings.contains_key("filament used [g]")
        || sliced.settings.contains_key("filament_diameter");
    sliced.is_complete &= sliced.reached_end && !sliced.layers.is_empty() && !sliced.segments.is_empty();
    Ok(sliced)
}

pub(crate) fn may_heat(text: &[u8]) -> bool {
    let text = text.strip_prefix(b";;;").unwrap_or(text).trim_ascii_start();
    let starts: [&[u8]; 10] = [b"M1", b"m1", b"M620", b"m620", b"G9111", b"g9111", b"SET_H", b"set_h", b"TEMP", b"N"];
    starts.iter().any(|start| text.starts_with(start))
}

impl Reader {
    fn heat(&mut self, text: &[u8]) {
        if !may_heat(text) {
            return;
        }
        let found = slicer_profiles::heat(&String::from_utf8_lossy(text));
        for (hottest, celsius) in self.sliced.hottest.iter_mut().zip(found) {
            *hottest = [*hottest, celsius].into_iter().flatten().reduce(f64::max);
        }
    }

    fn comment(&mut self, comment: &[u8]) {
        if let Some(hidden) = &mut self.hidden {
            if let Some(line) = comment.strip_prefix(b";;") {
                hidden.run(line);
                return;
            }
            let text = comment.trim_ascii();
            if text.first().is_some_and(u8::is_ascii_digit) && text.windows(3).any(|part| part == b" + ") {
                hidden.is_purging = true;
            }
        }
        let comment = comment.trim_ascii();
        let after = |names: [&[u8]; 2]| names.iter().find_map(|name| comment.strip_prefix(*name)).map(<[u8]>::trim_ascii);
        if let Some(name) = after([b"TYPE:", b"FEATURE:"]) {
            self.kind = Kind::named(&String::from_utf8_lossy(name));
        } else if let Some(width) = after([b"WIDTH:", b"LINE_WIDTH:"]) {
            self.width = (number(width).unwrap_or(0.0) * 1000.0).round() as u16;
        } else if comment == b"LAYER_CHANGE" || comment == b"CHANGE_LAYER" {
            self.sliced.layers.push(Layer { z: 0.0, height: 0.0, first: self.sliced.segments.len() });
            self.sliced.colors_by_layer.push(Vec::new());
        } else if let Some(z) = after([b"Z:", b"Z_HEIGHT:"]) {
            if let (Some(layer), Some(z)) = (self.sliced.layers.last_mut(), number(z)) {
                layer.z = z as f32;
            }
        } else if let Some(height) = after([b"HEIGHT:", b"LAYER_HEIGHT:"]) {
            if let (Some(layer), Some(height)) = (self.sliced.layers.last_mut(), number(height))
                && layer.height == 0.0
            {
                layer.height = height as f32;
            }
        } else if comment == b"PAUSE_PRINT" || comment == b"PAUSE_PRINTING" {
            self.sliced.pauses += 1;
        } else if comment == b"EXECUTABLE_BLOCK_END" {
            self.sliced.reached_end = true;
        } else if comment == b"FLUSH_START" {
            self.hidden = Some(Hidden::default());
            self.flushed = 0.0;
            self.flush_from = self.tool;
        } else if comment == b"FLUSH_END" {
            let Some(hidden) = self.hidden.take() else { return };
            let Some(to) = self.tool else { return };
            let layer = self.sliced.layers.len().saturating_sub(1);
            let change = ColorChange { layer, from: self.flush_from, to, purged: self.flushed };
            self.unseen.push(Unseen { change: self.sliced.changes.len(), hidden });
            self.sliced.changes.push(change);
        } else if let Some(name) = comment.strip_prefix(b"printing object ") {
            self.start_object(&String::from_utf8_lossy(name));
        } else if let Some(label) = comment.strip_prefix(b"start printing object, unique label id: ") {
            let label = number(label).map(|label| label as u32);
            if let Some(label) = label.filter(|_| self.object == NO_OBJECT) {
                self.start_object(&format!("label {label}"));
            }
            if let Some(object) = self.sliced.objects.get_mut(usize::from(self.object)) {
                object.label = label;
            }
        } else if let Some(label) = comment.strip_prefix(b"OBJECT_ID:").and_then(number) {
            self.object = NO_OBJECT;
            self.start_object(&format!("label {label}"));
            if let Some(object) = self.sliced.objects.get_mut(usize::from(self.object)) {
                object.label = Some(label as u32);
            }
        } else if comment.starts_with(b"stop printing object") {
            self.object = NO_OBJECT;
        } else if let Some(generator) = after([b"generated by ", b"BambuStudio "]).filter(|_| self.sliced.generator.is_empty()) {
            let text = String::from_utf8_lossy(generator);
            let text = text.split(" on ").next().unwrap_or_default().trim();
            let is_bambu = comment.starts_with(b"BambuStudio ");
            self.sliced.generator = if is_bambu { format!("BambuStudio {text}") } else { text.to_owned() };
        } else {
            self.setting(comment);
        }
    }

    fn setting(&mut self, comment: &[u8]) {
        if comment.len() > 1 << 20 {
            return;
        }
        let Ok(text) = std::str::from_utf8(comment) else { return };
        if let Some(total) = text.split_once("total estimated time:").map(|(_, total)| total) {
            self.sliced.seconds = duration(total);
            return;
        }
        let pair = text.split_once(" = ").or_else(|| text.strip_suffix(" =").map(|key| (key, "")));
        let Some((key, value)) = pair.or_else(|| text.split_once(": ")) else { return };
        if key == "estimated printing time (normal mode)" {
            if !value.contains('=') {
                self.sliced.seconds = duration(value);
            }
            return;
        }
        let settings = &mut self.sliced.settings;
        if settings.len() < MOST_SETTINGS && key.len() < 80 && !settings.contains_key(key) {
            settings.insert(key.to_owned(), value.trim().to_owned());
        }
    }

    fn count_unseen(&mut self) {
        let model = self.sliced.setting("printer_model").unwrap_or_default();
        let has_own_purge = model.contains("Kobra") && !model.contains("Kobra X");
        let table = if has_own_purge { self.sliced.numbers("flush_volumes_matrix") } else { Vec::new() };
        let side = (table.len() as f64).sqrt() as usize;
        let multiplier = self.sliced.numbers("printer_flush_multiplier").first().copied().unwrap_or(1.0);
        for Unseen { change, hidden } in std::mem::take(&mut self.unseen) {
            let ColorChange { from, to, .. } = self.sliced.changes[change];
            let by_table = || {
                let from = from.filter(|from| *from != to && !hidden.is_purging)?;
                let volume = table.get(usize::from(from) * side + usize::from(to)).filter(|_| usize::from(to) < side)?;
                let diameters = self.sliced.numbers("filament_diameter");
                let diameter = diameters.get(usize::from(to)).or_else(|| diameters.first()).copied().filter(|diameter| *diameter > 0.0).unwrap_or(1.75);
                Some(volume * multiplier / (std::f64::consts::PI / 4.0 * diameter * diameter))
            };
            let unseen = if has_own_purge { hidden.pushed + by_table().unwrap_or(0.0) } else { hidden.purged };
            if unseen > 0.01 {
                self.sliced.changes[change].purged += unseen;
                *self.sliced.laid.entry((to, Share::Purge)).or_default() += unseen;
                *self.sliced.laid_by_kind.entry((to, Kind::Purge)).or_default() += unseen;
            }
        }
    }

    fn start_object(&mut self, name: &str) {
        let next = self.sliced.objects.len();
        if self.object != NO_OBJECT {
            self.names.insert(name.to_owned(), self.object);
        } else if let Some(known) = self.names.get(name) {
            self.object = *known;
        } else if next < usize::from(NO_OBJECT) {
            self.object = next as u16;
            self.names.insert(name.to_owned(), next as u16);
            self.sliced.objects.push(PrintedObject { name: name.to_owned(), label: None });
        }
    }

    fn command(&mut self, text: &[u8]) {
        if let Some(pulled) = pulled_before_the_cut(text) {
            self.owed += pulled;
            return;
        }
        let code = text.split(|byte| *byte == b';').next().unwrap_or_default();
        let mut words = code.split(|byte| *byte == b' ').filter(|word| !word.is_empty());
        let Some(command) = words.next() else { return };
        match command {
            b"G0" | b"G1" | b"G2" | b"G3" => self.motion(command, words),
            b"G90" => self.is_absolute = true,
            b"G91" => self.is_absolute = false,
            b"M82" => self.is_extruder_absolute = true,
            b"M83" => self.is_extruder_absolute = false,
            b"G92" => {
                for word in words {
                    let Some(value) = number(&word[1..]) else { continue };
                    match word[0] {
                        b'X' => self.position[0] = value,
                        b'Y' => self.position[1] = value,
                        b'Z' => self.position[2] = value,
                        b'E' => self.extruder = value,
                        _ => {}
                    }
                }
            }
            b"EXCLUDE_OBJECT_START" => {
                let name = words.find_map(|word| word.strip_prefix(b"NAME=")).unwrap_or_default();
                let name = String::from_utf8_lossy(name);
                self.start_object(&name);
                if let Some(object) = self.sliced.objects.get_mut(usize::from(self.object))
                    && object.name != name
                {
                    object.name = name.into_owned();
                }
            }
            b"EXCLUDE_OBJECT_END" => self.object = NO_OBJECT,
            _ if command[0] == b'T' => {
                let tool = number(&command[1..]).filter(|tool| tool.fract() == 0.0 && (0.0..MOST_TOOLS as f64).contains(tool));
                if let Some(tool) = tool {
                    self.sliced.switches += usize::from(self.tool.is_some_and(|own| own != tool as u8));
                    self.tool = Some(tool as u8);
                }
            }
            _ => {}
        }
    }

    fn motion<'a>(&mut self, command: &[u8], words: impl Iterator<Item = &'a [u8]>) {
        let (mut target, mut extruded, mut center) = (self.position, 0.0, [0.0; 2]);
        for word in words {
            let Some(value) = number(&word[1..]) else { continue };
            let axis = match word[0] {
                b'X' => 0,
                b'Y' => 1,
                b'Z' => 2,
                b'I' => {
                    center[0] = value;
                    continue;
                }
                b'J' => {
                    center[1] = value;
                    continue;
                }
                b'E' => {
                    if self.is_extruder_absolute {
                        extruded = value - self.extruder;
                        self.extruder = value;
                    } else {
                        extruded = value;
                    }
                    continue;
                }
                _ => continue,
            };
            target[axis] = if self.is_absolute { value } else { self.position[axis] + value };
        }
        for (reach, to) in self.sliced.reach.iter_mut().zip(target) {
            *reach = [reach[0].min(to), reach[1].max(to)];
        }
        let start = std::mem::replace(&mut self.position, target);
        let mut laid = extruded;
        if extruded < 0.0 {
            self.owed -= extruded;
            return;
        } else if self.owed > 0.0 {
            laid = (extruded - self.owed).max(0.0);
            self.owed = (self.owed - extruded).max(0.0);
        }
        if laid <= 1e-9 {
            return;
        }
        let kind = if self.hidden.is_some() { Kind::Purge } else { self.kind };
        let tool = self.tool.unwrap_or(0);
        *self.sliced.laid.entry((tool, kind.share())).or_default() += laid;
        *self.sliced.laid_by_kind.entry((tool, kind)).or_default() += laid;
        if self.hidden.is_some() {
            self.flushed += laid;
        } else if self.object != NO_OBJECT && matches!(kind.share(), Share::Piece | Share::Support) {
            *self.sliced.laid_by_object.entry((self.object, tool)).or_default() += laid;
        }
        if self.hidden.is_none() && kind.share() == Share::Tower {
            let layer = self.sliced.layers.len().saturating_sub(1);
            *self.sliced.tower_by_layer.entry((layer, tool)).or_default() += laid;
        }
        let is_arc = matches!(command, b"G2" | b"G3");
        if start[0] == target[0] && start[1] == target[1] && !is_arc {
            return;
        }
        if kind.share() == Share::Start {
            *self.sliced.primed.entry(tool).or_default() += laid;
        }
        if !matches!(kind.share(), Share::Purge | Share::Start)
            && let Some(colors) = self.sliced.colors_by_layer.last_mut()
            && !colors.contains(&tool)
        {
            colors.push(tool);
        }
        let mut previous = [start[0] as f32, start[1] as f32];
        let (width, object, z) = (self.width, self.object, target[2] as f32);
        let mut push = |to: [f64; 2]| {
            let to = [to[0] as f32, to[1] as f32];
            self.sliced.segments.push(Segment { from: previous, to, z, width, object, kind, tool });
            previous = to;
        };
        if is_arc {
            let (x, y) = (start[0] + center[0], start[1] + center[1]);
            let radius = center[0].hypot(center[1]).max(1e-6);
            let angle = (start[1] - y).atan2(start[0] - x);
            let mut sweep = (target[1] - y).atan2(target[0] - x) - angle;
            let turn = std::f64::consts::TAU;
            if command == b"G2" {
                if sweep >= -1e-9 {
                    sweep -= turn;
                }
            } else if sweep <= 1e-9 {
                sweep += turn;
            }
            let step = 2.0 * (1.0 - (ARC_ERROR / radius).min(1.0)).acos();
            let count = (sweep.abs() / step.max(0.02)).ceil().clamp(1.0, 512.0) as usize;
            for index in 1..count {
                let angle = angle + sweep * index as f64 / count as f64;
                push([x + radius * angle.cos(), y + radius * angle.sin()]);
            }
        }
        push([target[0], target[1]]);
    }
}

impl Sliced {
    pub fn layer(&self, index: usize) -> &[Segment] {
        let Some(layer) = self.layers.get(index) else { return &[] };
        let end = self.layers.get(index + 1).map_or(self.segments.len(), |next| next.first);
        &self.segments[layer.first..end]
    }

    pub fn setting(&self, key: &str) -> Option<&str> {
        self.settings.get(key).map(String::as_str)
    }

    pub fn numbers(&self, key: &str) -> Vec<f64> {
        let text = self.setting(key).unwrap_or_default();
        text.split([',', ';']).filter_map(|part| part.trim().parse().ok()).collect()
    }

    pub fn grams(&self, tool: u8, millimeters: f64) -> f64 {
        let pick = |key: &str, otherwise: f64| {
            let values = self.numbers(key);
            values.get(usize::from(tool)).or_else(|| values.first()).copied().unwrap_or(otherwise)
        };
        let (diameter, density) = (pick("filament_diameter", 1.75), pick("filament_density", 1.24));
        std::f64::consts::PI / 4.0 * diameter * diameter * density / 1000.0 * millimeters
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plastic_pulled_back_before_a_cut_is_not_counted_twice() {
        assert_eq!(pulled_before_the_cut(b"M620.11 S1 I1 E-18 F1200"), Some(18.0));
        for other in [&b"M620.11 S1 I1 E18 F523.843"[..], b"M620.11 S0", b"M620.1 E F523.843 T240", b"G1 E-2 F1800"] {
            assert_eq!(pulled_before_the_cut(other), None);
        }
        let laid = |pull: &str| {
            let text = format!("; CHANGE_LAYER\nT0\nM83\n{pull}T1\nG1 E18 F500\n; FLUSH_START\nG1 E30 F500\n; FLUSH_END\n");
            read(text.as_bytes()).expect("read").laid.values().sum::<f64>()
        };
        assert_eq!((laid(""), laid("M620.11 S1 I1 E-18 F1200\n")), (48.0, 30.0));
    }

    #[test]
    fn a_printer_that_purges_by_itself_uses_the_table_of_the_file() {
        let table = "; flush_volumes_matrix = 0,240.528,120.264,0\n; printer_flush_multiplier = 1\n; filament_diameter = 1.75,1.75\n";
        let read_for = |model: &str, block: &str| {
            let text = format!("; CHANGE_LAYER\nT0\nM83\n; FLUSH_START\n{block}; FLUSH_END\n{table}; printer_model = {model}\n");
            read(text.as_bytes()).expect("read").changes[0].purged
        };
        let near = |found: f64, wanted: f64| assert!((found - wanted).abs() < 0.01, "{found} instead of {wanted}");
        near(read_for("Anycubic Kobra S1", ";;; M400 P0\nT1 ; change extruder\n"), 100.0);
        near(read_for("Anycubic Kobra 3", "T1 ; change extruder\n;;; G1 E-2 F2400\n;;; G1 E-5 F600\n;;; G1 E2 F300\n;;; G1 E2 F300\n;;; G1 E2 F300\n"), 106.0);
        let spelled = ";;; G1 E-3 F3600\n;;; G1 E-30 F300\n;;; G1 E-30;;; G1 E-30 F300\nT1\n;;; G1 E30 F300\n;;; G1 E34.65 F300\n; 1 + 0 => 50\n;;; G1 E50 F300\n;;; G1 E-2 F3600\n;;; G1 E2 F1800\n";
        near(read_for("Anycubic Kobra 4", spelled), 56.65);
        near(read_for("Anycubic Kobra X", spelled), 50.0);
    }

    #[test]
    fn a_color_change_purged_in_several_steps_is_counted_once() {
        let step = "; FLUSH_START\nG1 E10 F500\n; FLUSH_END\n";
        let text = format!("; CHANGE_LAYER\nT0\nM83\nT1\n{step}{step}{step}T1\nT0\n{step}{step}");
        let sliced = read(text.as_bytes()).expect("read");
        assert_eq!((sliced.switches, sliced.changes.len()), (2, 5));
    }

    #[test]
    fn plastic_laid_on_the_bed_before_the_print_is_known_apart_from_loading() {
        let sliced = read(b"T0\nM83\nG1 E50 F200\nG0 X240 E15 F4800\nG0 Y15 E1.5 F1200\n; FEATURE: Outer wall\n; CHANGE_LAYER\nG1 X10 Y10 E3\n".as_slice()).expect("read");
        assert_eq!(sliced.primed.get(&0), Some(&16.5));
    }
}
