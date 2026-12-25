use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};
use slicer_package::Package;

use crate::checks::is_same;
use crate::gcode::{self, Kind, NO_OBJECT, Share, Sliced};
use crate::problem::{Problem, disk};
use crate::text::{fill, known};

const VOLUME_PER_MILLIMETER: f64 = 2.405;
const LEAST_GRAMS: f64 = 0.1;
const LEAST_PART: f64 = 0.01;
const LEAST_PURGE: f64 = 1.0;
const LEAST_MOVE: f64 = 0.15;
const LEAST_SECONDS: f64 = 60.0;
const MOST_LINES: usize = 12;
const MOST_CAUSES: usize = 5;
const MOST_COMMANDS: usize = 40;
const NOT_COMPARED: [&str; 17] = [
    "compatible_printers",
    "compatible_prints",
    "default_filament_colour",
    "default_filament_profile",
    "default_print_profile",
    "different_settings_to_system",
    "extruder_colour",
    "filament_colour_info",
    "filament_colour_type",
    "filament_map",
    "filament_multi_colour",
    "filament_self_index",
    "filament_vendor",
    "filename_format",
    "inherits_group",
    "post_process",
    "wall_filament",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Topic {
    Settings,
    NozzleTemperature,
    BedTemperature,
    Purge,
    ColorOrder,
    Layers,
    Weight,
    Supports,
    Place,
    StartCommands,
    EndCommands,
    Time,
}

impl Topic {
    pub const ALL: [Self; 12] = [
        Self::Settings,
        Self::NozzleTemperature,
        Self::BedTemperature,
        Self::Purge,
        Self::ColorOrder,
        Self::Layers,
        Self::Weight,
        Self::Supports,
        Self::Place,
        Self::StartCommands,
        Self::EndCommands,
        Self::Time,
    ];

    fn key(self) -> &'static str {
        match self {
            Self::Settings => "settings",
            Self::NozzleTemperature => "nozzle",
            Self::BedTemperature => "bed",
            Self::Purge => "purge",
            Self::ColorOrder => "color_order",
            Self::Layers => "layers",
            Self::Weight => "weight",
            Self::Supports => "supports",
            Self::Place => "place",
            Self::StartCommands => "start",
            Self::EndCommands => "end",
            Self::Time => "time",
        }
    }

    fn causes(self) -> &'static [&'static str] {
        match self {
            Self::Settings => &[],
            Self::NozzleTemperature => &["nozzle_temperature", "filament_settings_id"],
            Self::BedTemperature => &["curr_bed_type", "*plate_temp", "filament_settings_id"],
            Self::Purge => &["flush_volumes", "flush_multiplier", "printer_flush_multiplier", "filament_prime_volume", "nozzle_volume"],
            Self::ColorOrder => &["flush_", "print_sequence", "first_layer_print_sequence", "other_layers_print_sequence", "wall_sequence"],
            Self::Layers => &["*layer_height", "initial_layer_print_height", "raft_layers", "adaptive_layer_height", "independent_support_layer_height"],
            Self::Weight => &["filament_density", "filament_flow_ratio"],
            Self::Supports => &["enable_support", "support_", "tree_support_", "raft_"],
            Self::Place => &["wipe_tower_x", "wipe_tower_y", "xy_contour_compensation", "elefant_foot_compensation"],
            Self::StartCommands => &["machine_start_gcode", "filament_start_gcode", "curr_bed_type", "nozzle_temperature", "*plate_temp"],
            Self::EndCommands => &["machine_end_gcode", "filament_end_gcode"],
            Self::Time => &["*speed", "*acceleration", "*jerk", "enable_arc_fitting", "*slow_down", "wall_generator", "*volumetric"],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pair<T> {
    pub ours: T,
    pub theirs: T,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Detail {
    Setting { key: String, values: Pair<Option<String>> },
    Temperatures(Pair<Vec<f64>>),
    Purge { from: String, to: String, volume: Pair<f64> },
    Changes { count: Pair<usize>, first_layer: Option<usize> },
    Layers { count: Pair<usize>, height: Pair<f64>, first: Pair<f64> },
    Weight { color: String, kind: Kind, grams: Pair<f64> },
    Colors(Pair<Vec<String>>),
    Moved { right: f64, back: f64 },
    Rearranged { farthest: f64 },
    Pieces(Pair<usize>),
    Commands { only_ours: Vec<String>, only_theirs: Vec<String> },
    Seconds(Pair<f64>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Difference {
    pub topic: Topic,
    pub detail: Detail,
    pub causes: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Comparison {
    pub differences: Vec<Difference>,
    pub equal: Vec<Topic>,
}

struct Print {
    sliced: Sliced,
    nozzle: Vec<f64>,
    bed: Vec<f64>,
    start: Vec<String>,
    end: Vec<String>,
    colors: Vec<String>,
}

fn bad(reason: impl ToString) -> Problem {
    Problem::BadResult { reason: reason.to_string() }
}

fn load(path: &Path) -> Result<Vec<u8>, Problem> {
    if path.extension().is_some_and(|extension| extension == "gcode") {
        return slicer_package::door::read(path).map_err(disk);
    }
    let package = Package::read(path).map_err(bad)?;
    let entry = package.entries().find(|entry| entry.starts_with("Metadata/plate_") && entry.ends_with(".gcode")).map(str::to_owned);
    let entry = entry.ok_or_else(|| bad("this package was not sliced"))?;
    package.bytes(&entry).map_err(bad)
}

fn is_noise(code: &str) -> bool {
    let picks_a_color = code.strip_prefix('T').is_some_and(|number| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()));
    matches!(code.split_whitespace().next(), None | Some("M73" | "M624" | "M625" | "M486")) || code.starts_with("EXCLUDE_OBJECT") || picks_a_color
}

fn heats(code: &str, nozzle: &mut Vec<f64>, bed: &mut Vec<f64>) {
    let mut words = code.split_whitespace();
    let command = words.next().unwrap_or_default();
    let note = |known: &mut Vec<f64>, text: &str| {
        if let Some(value) = text.parse::<f64>().ok().filter(|value| *value > 0.0 && !known.contains(value)) {
            known.push(value);
        }
    };
    for word in words {
        match command {
            "M104" | "M109" if word.starts_with('S') => note(nozzle, &word[1..]),
            "M140" | "M190" if word.starts_with('S') => note(bed, &word[1..]),
            "G9111" => {
                word.strip_prefix("extruderTemp=").into_iter().for_each(|text| note(nozzle, text));
                word.strip_prefix("bedTemp=").into_iter().for_each(|text| note(bed, text));
            }
            _ => {}
        }
    }
}

impl Print {
    fn read(path: &Path) -> Result<Self, Problem> {
        let bytes = load(path)?;
        let sliced = gcode::read(&bytes[..]).map_err(disk)?;
        if !sliced.is_complete {
            return Err(bad("the G-code ends early"));
        }
        let mut print = Self { nozzle: Vec::new(), bed: Vec::new(), start: Vec::new(), end: Vec::new(), colors: Vec::new(), sliced };
        let (mut has_layer, mut is_running) = (false, false);
        for line in bytes.split(|byte| *byte == b'\n') {
            let line = String::from_utf8_lossy(line.trim_ascii());
            match line.trim_start_matches([';', ' ']) {
                "EXECUTABLE_BLOCK_START" => is_running = true,
                "EXECUTABLE_BLOCK_END" => is_running = false,
                "LAYER_CHANGE" | "CHANGE_LAYER" => has_layer = true,
                _ => {}
            }
            let code = line.split(';').next().unwrap_or_default().trim();
            if !is_running || is_noise(code) {
                continue;
            }
            heats(code, &mut print.nozzle, &mut print.bed);
            if !has_layer {
                print.start.push(code.to_owned());
            } else if code.starts_with('G') && code.contains(" E") && !code.contains(" E-") && code.contains(" X") {
                print.end.clear();
            } else if !["G0 ", "G1 ", "G2 ", "G3 "].iter().any(|motion| code.starts_with(motion)) {
                print.end.push(code.to_owned());
            }
        }
        let colors = print.sliced.setting("filament_colour").unwrap_or_default();
        print.colors = colors.split([';', ',']).map(|color| color.trim().trim_matches('"').to_uppercase()).map(|color| color.strip_suffix("FF").filter(|short| short.len() == 7).map_or(color.clone(), str::to_owned)).collect();
        Ok(print)
    }

    fn used(&self) -> BTreeSet<u8> {
        self.sliced.laid.keys().map(|(tool, _)| *tool).collect()
    }

    fn color(&self, tool: u8) -> String {
        self.colors.get(usize::from(tool)).filter(|color| !color.is_empty()).cloned().unwrap_or_else(|| (tool + 1).to_string())
    }

    fn purges(&self, names: &BTreeMap<u8, String>) -> BTreeMap<(String, String), f64> {
        let mut found: BTreeMap<(String, String), (f64, f64)> = BTreeMap::new();
        for change in &self.sliced.changes {
            let Some(from) = change.from.filter(|from| *from != change.to) else { continue };
            let (total, count) = found.entry((name(names, from), name(names, change.to))).or_default();
            *total += change.purged * VOLUME_PER_MILLIMETER;
            *count += 1.0;
        }
        found.into_iter().map(|(pair, (total, count))| (pair, total / count)).collect()
    }

    fn weights(&self, names: &BTreeMap<u8, String>) -> BTreeMap<(String, Kind), f64> {
        let mut found = BTreeMap::new();
        for ((tool, kind), millimeters) in &self.sliced.laid_by_kind {
            if kind.share() != Share::Start {
                *found.entry((name(names, *tool), *kind)).or_default() += self.sliced.grams(*tool, *millimeters);
            }
        }
        found
    }

    fn order(&self, names: &BTreeMap<u8, String>) -> Vec<Vec<String>> {
        let layers = self.sliced.colors_by_layer.iter();
        layers.map(|tools| tools.iter().map(|tool| name(names, *tool)).collect()).collect()
    }

    fn centers(&self) -> Vec<[f64; 2]> {
        let mut limits = vec![([f32::MAX; 2], [f32::MIN; 2]); self.sliced.objects.len()];
        for segment in &self.sliced.segments {
            if segment.object == NO_OBJECT || segment.kind.share() != Share::Piece || matches!(segment.kind, Kind::Brim | Kind::Skirt) {
                continue;
            }
            let Some((low, high)) = limits.get_mut(usize::from(segment.object)) else { continue };
            for point in [segment.from, segment.to] {
                for axis in 0..2 {
                    low[axis] = low[axis].min(point[axis]);
                    high[axis] = high[axis].max(point[axis]);
                }
            }
        }
        let printed = limits.into_iter().filter(|(low, high)| low[0] <= high[0]);
        printed.map(|(low, high)| [0, 1].map(|axis| f64::from(low[axis] + high[axis]) / 2.0)).collect()
    }
}

fn name(names: &BTreeMap<u8, String>, tool: u8) -> String {
    names.get(&tool).cloned().unwrap_or_else(|| (tool + 1).to_string())
}

fn names(print: &Print) -> BTreeMap<u8, String> {
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut names = BTreeMap::new();
    for tool in print.used() {
        let color = print.color(tool);
        let count = seen.entry(color.clone()).or_default();
        *count += 1;
        names.insert(tool, if *count > 1 { format!("{color} ({count})") } else { color });
    }
    names
}

fn is_near(ours: f64, theirs: f64, least: f64) -> bool {
    (ours - theirs).abs() <= least.max(LEAST_PART * ours.abs().max(theirs.abs()))
}

fn paired<K: Ord + Clone>(ours: &BTreeMap<K, f64>, theirs: &BTreeMap<K, f64>, least: f64) -> Vec<(K, Pair<f64>)> {
    let keys: BTreeSet<&K> = ours.keys().chain(theirs.keys()).collect();
    let value = |known: &BTreeMap<K, f64>, key: &K| known.get(key).copied().unwrap_or(0.0);
    let pairs = keys.into_iter().map(|key| (key.clone(), Pair { ours: value(ours, key), theirs: value(theirs, key) }));
    let mut found: Vec<_> = pairs.filter(|(_, pair)| !is_near(pair.ours, pair.theirs, least)).collect();
    found.sort_by(|(_, first), (_, second)| (second.ours - second.theirs).abs().total_cmp(&(first.ours - first.theirs).abs()));
    found
}

fn is_setting(key: &str) -> bool {
    !key.is_empty()
        && key.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
        && !NOT_COMPARED.contains(&key)
        && !["_timestamp", "_notes", "_setting_id", "_ids"].iter().any(|ending| key.ends_with(ending))
}

fn cells(print: &Print, key: &str) -> Option<Vec<String>> {
    let text = print.sliced.setting(key)?;
    if key.ends_with("_gcode") {
        return Some(vec![text.trim_matches('"').replace("\\n", "\n").lines().map(str::trim).collect::<Vec<_>>().join(" ").trim().to_owned()]);
    }
    let parts: Vec<String> = text.split([',', ';']).map(|part| part.trim().trim_matches('"').to_owned()).collect();
    let (count, tools) = (print.colors.len(), print.used());
    if count < 2 && tools.len() < 2 || parts.len() < 2 {
        return Some(parts);
    }
    let at = |index: usize| parts.get(index).cloned().unwrap_or_default();
    let mut order: Vec<usize> = tools.iter().map(|tool| usize::from(*tool)).collect();
    order.sort_by_key(|tool| print.colors.get(*tool).cloned());
    if parts.len() == count {
        Some(order.into_iter().map(at).collect())
    } else if parts.len() == count * count && key.starts_with("flush_volumes") {
        Some(order.iter().flat_map(|from| order.iter().map(move |to| from * count + to)).map(at).collect())
    } else {
        Some(parts)
    }
}

fn are_same(ours: &[String], theirs: &[String]) -> bool {
    let at = |values: &[String], index: usize| values.get(index).or(values.first()).cloned().unwrap_or_default();
    let repeats = |values: &[String]| values.iter().all(|value| Some(value) == values.first());
    let is_whole = ours.len() == theirs.len() || repeats(ours) && repeats(theirs);
    is_whole && (0..ours.len().max(theirs.len())).all(|index| is_same(&at(ours, index), &at(theirs, index)))
}

fn plate_key(plate_type: &str) -> &'static str {
    match plate_type {
        "Textured PEI Plate" => "textured",
        "High Temp Plate" => "hot",
        "Engineering Plate" => "eng",
        "Supertack Plate" => "supertack",
        "Textured Cool Plate" => "textured_cool",
        _ => "cool",
    }
}

fn settings(ours: &Print, theirs: &Print) -> Vec<Difference> {
    let has_one_color = ours.used().len() < 2 && theirs.used().len() < 2;
    let is_idle = |key: &str| has_one_color && ["flush_", "wipe_tower", "prime_tower", "printer_flush"].iter().any(|start| key.starts_with(start));
    let is_other_plate = |key: &str| {
        let own = key.split_once("_plate_temp").map(|(plate, _)| plate);
        own.is_some_and(|plate| ![ours, theirs].iter().any(|print| print.sliced.setting("curr_bed_type").is_none_or(|used| plate_key(used) == plate)))
    };
    let keys: BTreeSet<&String> = ours.sliced.settings.keys().chain(theirs.sliced.settings.keys()).filter(|key| is_setting(key) && !is_idle(key) && !is_other_plate(key)).collect();
    let mut found = Vec::new();
    for key in keys {
        let (own, other) = (cells(ours, key), cells(theirs, key));
        let is_equal = match (&own, &other) {
            (Some(own), Some(other)) => are_same(own, other),
            (Some(values), None) | (None, Some(values)) => values.iter().all(|value| matches!(value.as_str(), "" | "0" | "nil" | "0%")),
            (None, None) => true,
        };
        if !is_equal {
            let text = |values: Option<Vec<String>>| values.map(|values| if are_same(&values, &values[..1]) { values[0].clone() } else { values.join(", ") });
            let detail = Detail::Setting { key: key.clone(), values: Pair { ours: text(own), theirs: text(other) } };
            found.push(Difference { topic: Topic::Settings, detail, causes: Vec::new() });
        }
    }
    let is_partial = |difference: &Difference| matches!(&difference.detail, Detail::Setting { values, .. } if values.ours.is_none() || values.theirs.is_none());
    found.sort_by_key(is_partial);
    found
}

fn kind_settings(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::OuterWall | Kind::InnerWall | Kind::OverhangWall | Kind::GapInfill => &["wall_", "outer_wall_line_width", "inner_wall_line_width", "*one_wall", "*layer_height"],
        Kind::SparseInfill => &["flush_into_infill", "sparse_infill_density", "sparse_infill_pattern", "sparse_infill_line_width", "skeleton_infill_density", "skin_infill_density", "wall_loops", "*shell_layers"],
        Kind::SolidInfill | Kind::TopSurface | Kind::BottomSurface | Kind::Bridge => &["flush_into_infill", "*shell_", "*surface_", "internal_solid_infill_line_width", "bridge_", "wall_loops"],
        Kind::Ironing => &["ironing_"],
        Kind::Brim | Kind::Skirt => &["brim_", "skirt_", "tree_support_auto_brim", "tree_support_brim_width"],
        Kind::Support | Kind::SupportInterface => Topic::Supports.causes(),
        Kind::Tower => &["prime_tower", "wipe_tower", "filament_prime_volume"],
        Kind::Purge => Topic::Purge.causes(),
        Kind::Start | Kind::Other => &[],
    }
}

fn traced(changed: &[String], hints: &[&str]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for hint in hints {
        let is_hinted = |key: &&String| hint.strip_prefix('*').map_or_else(|| key.starts_with(hint), |part| key.contains(part));
        for key in changed.iter().filter(is_hinted) {
            if !found.contains(key) {
                found.push(key.clone());
            }
        }
    }
    found.truncate(MOST_CAUSES);
    found
}

fn place(ours: &Print, theirs: &Print) -> Option<Detail> {
    let (own, mut other) = (ours.centers(), theirs.centers());
    if own.len() != other.len() {
        return Some(Detail::Pieces(Pair { ours: own.len(), theirs: other.len() }));
    }
    let middle = |centers: &[[f64; 2]], axis: usize| centers.iter().map(|center| center[axis]).sum::<f64>() / centers.len().max(1) as f64;
    let shift = [0, 1].map(|axis| middle(&own, axis) - middle(&other, axis));
    let mut farthest: f64 = 0.0;
    let mut direct: f64 = 0.0;
    for center in &own {
        let away = |place: &[f64; 2], shift: [f64; 2]| (center[0] - place[0] - shift[0]).hypot(center[1] - place[1] - shift[1]);
        let Some(nearest) = (0..other.len()).min_by(|first, second| away(&other[*first], shift).total_cmp(&away(&other[*second], shift))) else { break };
        let place = other.swap_remove(nearest);
        farthest = farthest.max(away(&place, shift));
        direct = direct.max(away(&place, [0.0; 2]));
    }
    if direct <= LEAST_MOVE {
        None
    } else if farthest <= LEAST_MOVE {
        Some(Detail::Moved { right: shift[0], back: shift[1] })
    } else {
        Some(Detail::Rearranged { farthest: direct })
    }
}

fn commands(ours: &[String], theirs: &[String]) -> Option<Detail> {
    let missing = |from: &[String], other: &[String]| {
        let mut rest: Vec<&String> = other.iter().collect();
        let mut found = Vec::new();
        for line in from {
            match rest.iter().position(|known| *known == line) {
                Some(place) => drop(rest.swap_remove(place)),
                None => found.push(line.clone()),
            }
        }
        found.truncate(MOST_COMMANDS);
        found
    };
    let (only_ours, only_theirs) = (missing(ours, theirs), missing(theirs, ours));
    (!only_ours.is_empty() || !only_theirs.is_empty()).then_some(Detail::Commands { only_ours, only_theirs })
}

pub fn compare(ours: &Path, theirs: &Path) -> Result<Comparison, Problem> {
    let (ours, theirs) = (Print::read(ours)?, Print::read(theirs)?);
    let mut differences = settings(&ours, &theirs);
    let changed: Vec<String> = differences
        .iter()
        .filter_map(|difference| match &difference.detail {
            Detail::Setting { key, .. } => Some(key.clone()),
            _ => None,
        })
        .collect();
    let mut add = |topic: Topic, detail: Detail, hints: &[&str]| {
        differences.push(Difference { topic, detail, causes: traced(&changed, hints) });
    };
    for (topic, own, other) in [(Topic::NozzleTemperature, &ours.nozzle, &theirs.nozzle), (Topic::BedTemperature, &ours.bed, &theirs.bed)] {
        if own != other {
            add(topic, Detail::Temperatures(Pair { ours: own.clone(), theirs: other.clone() }), topic.causes());
        }
    }
    let (own_names, other_names) = (names(&ours), names(&theirs));
    let list = |names: &BTreeMap<u8, String>| names.values().cloned().collect::<BTreeSet<_>>();
    if list(&own_names) != list(&other_names) {
        let texts = |names| list(names).into_iter().collect();
        add(Topic::ColorOrder, Detail::Colors(Pair { ours: texts(&own_names), theirs: texts(&other_names) }), &["filament_colour"]);
    }
    let (own_purges, other_purges) = (ours.purges(&own_names), theirs.purges(&other_names));
    let is_in_both = |pair: &(String, String)| own_purges.contains_key(pair) && other_purges.contains_key(pair);
    for ((from, to), volume) in paired(&own_purges, &other_purges, LEAST_PURGE).into_iter().filter(|(pair, _)| is_in_both(pair)) {
        add(Topic::Purge, Detail::Purge { from, to, volume }, Topic::Purge.causes());
    }
    let (own_order, other_order) = (ours.order(&own_names), theirs.order(&other_names));
    let count = Pair { ours: ours.sliced.changes.len(), theirs: theirs.sliced.changes.len() };
    let first_layer = own_order.iter().zip(&other_order).position(|(own, other)| own != other);
    if count.ours != count.theirs || first_layer.is_some() {
        add(Topic::ColorOrder, Detail::Changes { count, first_layer: first_layer.map(|layer| layer + 1) }, Topic::ColorOrder.causes());
    }
    let (own_layers, other_layers) = (&ours.sliced.layers, &theirs.sliced.layers);
    let height = |layers: &[gcode::Layer]| layers.iter().map(|layer| f64::from(layer.z)).fold(0.0, f64::max);
    let first = |layers: &[gcode::Layer]| layers.first().map_or(0.0, |layer| f64::from(layer.z));
    let is_level = own_layers.iter().zip(other_layers).all(|(own, other)| (own.z - other.z).abs() < 0.005);
    if own_layers.len() != other_layers.len() || !is_level {
        let detail = Detail::Layers {
            count: Pair { ours: own_layers.len(), theirs: other_layers.len() },
            height: Pair { ours: height(own_layers), theirs: height(other_layers) },
            first: Pair { ours: first(own_layers), theirs: first(other_layers) },
        };
        add(Topic::Layers, detail, Topic::Layers.causes());
    }
    for ((color, kind), grams) in paired(&ours.weights(&own_names), &theirs.weights(&other_names), LEAST_GRAMS) {
        let topic = if kind.share() == Share::Support { Topic::Supports } else { Topic::Weight };
        let hints: Vec<&str> = kind_settings(kind).iter().chain(Topic::Weight.causes()).copied().collect();
        add(topic, Detail::Weight { color, kind, grams }, &hints);
    }
    if let Some(detail) = place(&ours, &theirs) {
        add(Topic::Place, detail, &[]);
    }
    for (topic, own, other) in [(Topic::StartCommands, &ours.start, &theirs.start), (Topic::EndCommands, &ours.end, &theirs.end)] {
        if let Some(detail) = commands(own, other) {
            add(topic, detail, topic.causes());
        }
    }
    if let (Some(own), Some(other)) = (ours.sliced.seconds, theirs.sliced.seconds)
        && !is_near(own, other, LEAST_SECONDS)
    {
        add(Topic::Time, Detail::Seconds(Pair { ours: own, theirs: other }), Topic::Time.causes());
    }
    let behind: BTreeSet<String> = differences.iter().flat_map(|difference| difference.causes.clone()).collect();
    differences.sort_by_key(|difference| {
        let rank = match &difference.detail {
            Detail::Setting { key, .. } if key == "filament_settings_id" => 0,
            Detail::Setting { key, .. } if behind.contains(key) => 1,
            _ => 2,
        };
        (difference.topic, rank)
    });
    let is_equal = |topic: &Topic| differences.iter().all(|difference| difference.topic != *topic);
    let equal = Topic::ALL.into_iter().filter(is_equal).collect();
    Ok(Comparison { differences, equal })
}

fn decimal(value: f64, places: usize) -> String {
    let text = format!("{value:.places$}").replace('.', ",");
    if text.contains(',') { text.trim_end_matches('0').trim_end_matches(',').to_owned() } else { text }
}

fn short(text: &str) -> String {
    if text.chars().count() > 60 { text.chars().take(57).chain("...".chars()).collect() } else { text.to_owned() }
}

fn both<T>(pair: &Pair<T>, text: impl Fn(&T) -> String) -> [(&'static str, String); 2] {
    [("ours", text(&pair.ours)), ("theirs", text(&pair.theirs))]
}

impl Difference {
    pub fn text(&self, setting: &dyn Fn(&str) -> String) -> String {
        let line = |key: &str, values: &[(&str, String)]| fill(&format!("compare.{key}"), values);
        let count = |value: &usize| value.to_string();
        let mut text = match &self.detail {
            Detail::Setting { key, values } => {
                let or_absent = |value: &Option<String>| value.as_deref().map_or_else(|| line("absent", &[]), short);
                let [ours, theirs] = both(values, or_absent);
                line("setting", &[("setting", setting(key)), ours, theirs])
            }
            Detail::Temperatures(pair) => {
                let list = |values: &Vec<f64>| values.iter().map(|value| decimal(*value, 0)).collect::<Vec<_>>().join(", ");
                line(self.topic.key(), &both(pair, list))
            }
            Detail::Purge { from, to, volume } => {
                let [ours, theirs] = both(volume, |value| decimal(*value, 0));
                line("purge", &[("from", from.clone()), ("to", to.clone()), ours, theirs])
            }
            Detail::Changes { count: pair, first_layer } => match first_layer {
                Some(layer) if pair.ours == pair.theirs => line("order", &[("layer", layer.to_string())]),
                _ => line("changes", &both(pair, count)),
            },
            Detail::Layers { count: pair, height, first } => {
                let [ours, theirs] = both(pair, count);
                let [own_height, other_height] = [height.ours, height.theirs].map(|value| decimal(value, 2));
                let [own_first, other_first] = [first.ours, first.theirs].map(|value| decimal(value, 2));
                let values = [ours, theirs, ("own_height", own_height), ("other_height", other_height), ("own_first", own_first), ("other_first", other_first)];
                line("layers", &values)
            }
            Detail::Weight { color, kind, grams } => {
                let [ours, theirs] = both(grams, |value| decimal(*value, 1));
                line("weight", &[("color", color.clone()), ("kind", fill(&format!("compare.kind.{}", kind.key()), &[])), ours, theirs])
            }
            Detail::Colors(pair) => line("colors", &both(pair, |colors| colors.join(", "))),
            Detail::Moved { right, back } => {
                let side = |value: f64, positive: &str, negative: &str| line(if value < 0.0 { negative } else { positive }, &[("distance", decimal(value.abs(), 1))]);
                line("moved", &[("across", side(*right, "right", "left")), ("along", side(*back, "back", "front"))])
            }
            Detail::Rearranged { farthest } => line("rearranged", &[("distance", decimal(*farthest, 1))]),
            Detail::Pieces(pair) => line("pieces", &both(pair, count)),
            Detail::Commands { only_ours, only_theirs } => {
                let sample = |lines: &[String]| lines.first().map_or_else(|| "-".to_owned(), |line| short(line));
                let values = [("ours", only_ours.len().to_string()), ("theirs", only_theirs.len().to_string()), ("own_line", sample(only_ours)), ("other_line", sample(only_theirs))];
                line(self.topic.key(), &values)
            }
            Detail::Seconds(pair) => line("time", &both(pair, |seconds| format!("{} h {:02} min", *seconds as u64 / 3600, *seconds as u64 % 3600 / 60))),
        };
        if !self.causes.is_empty() {
            let causes: Vec<String> = self.causes.iter().map(|key| setting(key)).collect();
            text = format!("{text} {}", line("causes", &[("settings", causes.join(", "))]));
        }
        text
    }
}

impl Comparison {
    pub fn lines(&self, setting: &dyn Fn(&str) -> String) -> Vec<String> {
        let mut lines = Vec::new();
        for topic in Topic::ALL {
            let own: Vec<&Difference> = self.differences.iter().filter(|difference| difference.topic == topic).collect();
            lines.extend(own.iter().take(MOST_LINES).map(|difference| difference.text(setting)));
            if own.len() > MOST_LINES {
                lines.push(fill("compare.more", &[("count", (own.len() - MOST_LINES).to_string()), ("topic", topic.text())]));
            }
        }
        if !self.equal.is_empty() {
            let topics: Vec<String> = self.equal.iter().map(|topic| topic.text()).collect();
            lines.push(fill("compare.equal", &[("topics", topics.join(", "))]));
        }
        lines
    }
}

impl Topic {
    pub fn text(self) -> String {
        known(&format!("compare.topic.{}", self.key())).unwrap_or_default().to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Example {
        colors: &'static str,
        tools: [u8; 2],
        shift: f64,
        nozzle: u32,
        purge: u32,
        settings: &'static str,
    }

    const PLAIN: Example = Example { colors: "#111111;#EEEEEE", tools: [0, 1], shift: 0.0, nozzle: 205, purge: 60, settings: "; wall_loops = 2\n" };

    fn text(example: &Example) -> String {
        let Example { colors, tools, shift, nozzle, purge, settings } = example;
        let mut text = format!("; EXECUTABLE_BLOCK_START\nM83\nM104 S{nozzle}\nT{}\n", tools[0]);
        for layer in 1..=2 {
            let z = f64::from(layer) * 0.2;
            text += &format!(";LAYER_CHANGE\n;Z:{z}\n;HEIGHT:0.2\nG1 Z{z}\n;TYPE:Outer wall\n");
            for (at, tool) in tools.iter().enumerate() {
                text += &format!("; FLUSH_START\nT{tool}\n;;; G1 E1\n; 1 + 0\n;;; G1 E{purge} F300\n; FLUSH_END\nEXCLUDE_OBJECT_START NAME=piece_{at}\n");
                let (x, y) = (20.0 + 30.0 * at as f64 + shift, 20.0 + shift);
                text += &format!("G1 X{x} Y{y}\nG1 X{} Y{y} E5\nG1 X{} Y{} E5\nEXCLUDE_OBJECT_END\n", x + 10.0, x + 10.0, y + 10.0);
            }
        }
        text + &format!("G1 E-1\nM104 S0\n; EXECUTABLE_BLOCK_END\n; filament used [g] = 1\n; filament_colour = {colors}\n{settings}")
    }

    fn compared(name: &str, ours: &Example, theirs: &Example) -> Comparison {
        let folder = std::env::temp_dir().join(format!("slicer-compare-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("folder");
        let [first, second] = ["ours.gcode", "theirs.gcode"].map(|file| folder.join(file));
        std::fs::write(&first, text(ours)).expect("written");
        std::fs::write(&second, text(theirs)).expect("written");
        let result = compare(&first, &second);
        std::fs::remove_dir_all(folder).expect("removed");
        result.expect("compared")
    }

    #[test]
    fn the_same_print_with_colors_in_another_order_is_equal() {
        let other = Example { colors: "#EEEEEE;#111111", tools: [1, 0], settings: "; wall_loops = 2\n; print_timestamp = 9\n; ironing_flow = 0\n", ..PLAIN };
        let comparison = compared("same", &PLAIN, &other);
        assert_eq!(comparison.differences, []);
        assert_eq!(comparison.equal.len(), Topic::ALL.len());
    }

    #[test]
    fn differences_come_in_order_with_the_setting_behind_them() {
        let own = Example { shift: 2.0, nozzle: 220, purge: 90, settings: "; wall_loops = 3\n; nozzle_temperature = 220,220\n; flush_multiplier = 1.5\n", ..PLAIN };
        let other = Example { settings: "; wall_loops = 2\n; nozzle_temperature = 205,205\n; flush_multiplier = 1\n", ..PLAIN };
        let comparison = compared("different", &own, &other);
        let of = |topic: Topic| comparison.differences.iter().find(|difference| difference.topic == topic).expect("found");
        assert_eq!(of(Topic::NozzleTemperature).causes, ["nozzle_temperature"]);
        assert_eq!(of(Topic::Purge).causes, ["flush_multiplier"]);
        let Detail::Moved { right, back } = of(Topic::Place).detail else { panic!("{comparison:?}") };
        assert!((right - 2.0).abs() < 0.01 && (back - 2.0).abs() < 0.01);
        assert!(comparison.differences.is_sorted_by_key(|difference| difference.topic));
        let lines = comparison.lines(&str::to_owned);
        assert!(lines.iter().all(|line| !line.contains(['{', '?'])), "{lines:#?}");
    }
}
