use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::crossing::{Body, Crossing, meetings};
use crate::gcode::{Kind, NO_OBJECT, Segment, Share, Sliced};
use crate::notes::Note;
use crate::prepare::{Asked, Family, Job, Piece};
use crate::problem::Problem;
use crate::report::ToolUse;
use crate::text::fill;
use slicer_profiles::{Danger, OwnCommand, without_effect};

const CELL: f32 = 1.0;
const OVERLAP: f32 = 0.02;
const EDGE: f32 = 0.05;
const MOST_CELLS: usize = 4096;
const SET_BY_VASE_MODE: [&str; 4] = ["enable_support", "sparse_infill_density", "top_shell_layers", "wall_loops"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Finding {
    MergedPieces { pieces: Vec<(usize, usize)>, names: Vec<(String, String)> },
    TowerCrosses { pieces: Vec<String>, spots: Vec<Spot> },
    PiecesCross { names: Vec<(String, String)>, spots: Vec<Spot> },
    TowerInSupport { spots: Vec<Spot> },
    TowerTouchesSupport { spots: Vec<Spot> },
    HeadHitsPiece { names: Vec<(String, String)>, spots: Vec<Spot> },
    TowerOutside(Beyond),
    SupportOutside(Beyond),
    PieceOutside(Beyond),
    UnknownPieces,
    UnusedColor { places: Vec<usize> },
    RollNotListed { place: usize },
    EngineNote { text: String },
    DrawnPictures,
    WeightDiffers { ours: String, official: String },
    SettingIgnored { settings: Vec<String> },
    OwnCommands { commands: Vec<String> },
    SettingUnused { settings: Vec<String> },
    LayerChangeLost { heights: Vec<String> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side {
    Left,
    Right,
    Front,
    Back,
    Below,
    Above,
}

impl Side {
    pub(crate) fn of(axis: usize, is_low: bool) -> Self {
        match (axis, is_low) {
            (0, true) => Self::Left,
            (0, false) => Self::Right,
            (1, true) => Self::Front,
            (1, false) => Self::Back,
            (_, true) => Self::Below,
            (_, false) => Self::Above,
        }
    }

    pub(crate) fn words(self) -> String {
        let key = match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Front => "front",
            Self::Back => "back",
            Self::Below => "below",
            Self::Above => "above",
        };
        fill(&format!("side.{key}"), &[])
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Beyond {
    pub side: Side,
    pub hundredths: u32,
    pub spots: Vec<Spot>,
}

impl Beyond {
    fn values(&self) -> Vec<(&'static str, String)> {
        let tenths = f64::from(self.hundredths.div_ceil(10).max(1)) / 10.0;
        vec![("side", self.side.words()), ("over", slicer_language::decimal(&format!("{tenths:.1}")))]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spot([i32; 3]);

impl Spot {
    fn new(place: [f32; 3]) -> Self {
        Self(place.map(|value| (value * 100.0).round() as i32))
    }

    pub fn place(self) -> [f32; 3] {
        self.0.map(|value| value as f32 / 100.0)
    }
}

impl Finding {
    pub fn spots(&self) -> &[Spot] {
        match self {
            Self::TowerCrosses { spots, .. } | Self::PiecesCross { spots, .. } | Self::TowerInSupport { spots } | Self::TowerTouchesSupport { spots } | Self::HeadHitsPiece { spots, .. } => spots,
            Self::TowerOutside(beyond) | Self::SupportOutside(beyond) | Self::PieceOutside(beyond) => &beyond.spots,
            _ => &[],
        }
    }

    pub fn key(&self) -> &'static str {
        match self {
            Self::MergedPieces { .. } => "merged_pieces",
            Self::TowerCrosses { .. } => "tower_crosses",
            Self::PiecesCross { .. } => "pieces_cross",
            Self::TowerInSupport { .. } => "tower_in_support",
            Self::TowerTouchesSupport { .. } => "tower_touches_support",
            Self::HeadHitsPiece { .. } => "head_hits_piece",
            Self::TowerOutside(_) => "tower_outside",
            Self::SupportOutside(_) => "support_outside",
            Self::PieceOutside(_) => "piece_outside",
            Self::UnknownPieces => "unknown_pieces",
            Self::UnusedColor { .. } => "unused_color",
            Self::RollNotListed { .. } => "roll_not_listed",
            Self::EngineNote { text } => Note::of(text).key(),
            Self::DrawnPictures => "drawn_pictures",
            Self::WeightDiffers { .. } => "weight_differs",
            Self::SettingIgnored { .. } => "setting_ignored",
            Self::OwnCommands { .. } => "own_commands",
            Self::SettingUnused { .. } => "setting_unused",
            Self::LayerChangeLost { .. } => "layer_change_lost",
        }
    }

    pub fn stops_printing(&self) -> bool {
        matches!(self, Self::TowerCrosses { .. } | Self::PiecesCross { .. } | Self::TowerInSupport { .. } | Self::HeadHitsPiece { .. } | Self::MergedPieces { .. } | Self::SettingIgnored { .. } | Self::LayerChangeLost { .. }) || self.is_outside()
    }

    pub fn is_asked_at_every_print(&self) -> bool {
        matches!(self, Self::RollNotListed { .. })
    }

    pub fn content(&self, tools: &[ToolUse]) -> String {
        let places: &[usize] = match self {
            Self::UnusedColor { places } => places,
            Self::RollNotListed { place } => std::slice::from_ref(place),
            _ => &[],
        };
        let colors: Vec<_> = places.iter().filter_map(|place| Some((tools.get(*place)?.tool.color, &tools.get(*place)?.tool.material))).collect();
        let bytes = serde_json::to_vec(&(self, colors)).unwrap_or_default();
        Sha256::digest(bytes).iter().take(16).map(|byte| format!("{byte:02x}")).collect()
    }

    pub fn is_outside(&self) -> bool {
        matches!(self, Self::TowerOutside(_) | Self::SupportOutside(_) | Self::PieceOutside(_))
    }

    fn values(&self, name: &dyn Fn(&str) -> String) -> Vec<(&'static str, String)> {
        match self {
            Self::TowerOutside(beyond) | Self::SupportOutside(beyond) | Self::PieceOutside(beyond) => beyond.values(),
            Self::TowerCrosses { pieces, .. } => vec![("pieces", pieces.join("; "))],
            Self::HeadHitsPiece { names, .. } => {
                let mut standing: Vec<&str> = names.iter().map(|(first, _)| first.as_str()).collect();
                standing.dedup();
                vec![("pieces", standing.join("; "))]
            }
            Self::MergedPieces { names, .. } | Self::PiecesCross { names, .. } => {
                let pairs: Vec<String> = names.iter().map(|(first, second)| format!("{first} + {second}")).collect();
                vec![("pieces", pairs.join("; "))]
            }
            Self::RollNotListed { place } => vec![("color", (place + 1).to_string())],
            Self::UnusedColor { places } => {
                vec![("colors", places.iter().map(|place| (place + 1).to_string()).collect::<Vec<_>>().join(", "))]
            }
            Self::LayerChangeLost { heights } => vec![("heights", heights.join("; "))],
            Self::OwnCommands { commands } => vec![("commands", commands.join(" "))],
            Self::WeightDiffers { ours, official } => vec![("ours", ours.clone()), ("official", official.clone())],
            Self::SettingIgnored { settings } | Self::SettingUnused { settings } => {
                vec![("settings", settings.iter().map(|key| name(key)).collect::<Vec<_>>().join(", "))]
            }
            _ => Vec::new(),
        }
    }

    pub fn original(&self) -> Option<&str> {
        if let Self::EngineNote { text } = self { Some(text) } else { None }
    }

    pub fn cause(&self) -> String {
        self.cause_naming(&str::to_owned)
    }

    pub fn cause_naming(&self, name: &dyn Fn(&str) -> String) -> String {
        fill(&format!("finding.{}.cause", self.key()), &self.values(name))
    }

    pub fn advice(&self) -> String {
        fill(&format!("finding.{}.advice", self.key()), &self.values(&str::to_owned))
    }
}

pub fn match_pieces(sliced: &Sliced, pieces: &[Piece]) -> Vec<Option<usize>> {
    let mut limits = vec![([f32::MAX; 2], [f32::MIN; 2]); sliced.objects.len()];
    for segment in &sliced.segments {
        if segment.object == NO_OBJECT || segment.kind.share() != Share::Piece || matches!(segment.kind, Kind::Brim | Kind::Skirt) {
            continue;
        }
        let (low, high) = &mut limits[usize::from(segment.object)];
        for point in [segment.from, segment.to] {
            for axis in 0..2 {
                low[axis] = low[axis].min(point[axis]);
                high[axis] = high[axis].max(point[axis]);
            }
        }
    }
    let mut pairs = Vec::new();
    for (object, (low, high)) in limits.iter().enumerate().filter(|(_, (low, high))| low[0] <= high[0]) {
        for (index, piece) in pieces.iter().enumerate() {
            let away: f64 = (0..2)
                .map(|axis| (f64::from(low[axis]) - piece.low[axis]).abs() + (f64::from(high[axis]) - piece.high[axis]).abs())
                .sum();
            pairs.push((away, object, index));
        }
    }
    pairs.sort_by(|first, second| first.0.total_cmp(&second.0).then((first.1, first.2).cmp(&(second.1, second.2))));
    let mut found = vec![None; sliced.objects.len()];
    let mut taken = vec![false; pieces.len()];
    for (_, object, piece) in pairs {
        if found[object].is_none() && !taken[piece] {
            found[object] = Some(piece);
            taken[piece] = true;
        }
    }
    found
}

pub(crate) fn distance(first: &Segment, second: &Segment) -> f32 {
    let cross = |origin: [f32; 2], first: [f32; 2], second: [f32; 2]| {
        (first[0] - origin[0]) * (second[1] - origin[1]) - (first[1] - origin[1]) * (second[0] - origin[0])
    };
    let sides = (
        cross(first.from, first.to, second.from) * cross(first.from, first.to, second.to),
        cross(second.from, second.to, first.from) * cross(second.from, second.to, first.to),
    );
    if sides.0 < 0.0 && sides.1 < 0.0 {
        return 0.0;
    }
    let to_line = |point: [f32; 2], line: &Segment| {
        let along = [line.to[0] - line.from[0], line.to[1] - line.from[1]];
        let length = along[0] * along[0] + along[1] * along[1];
        let place = if length > 0.0 {
            (((point[0] - line.from[0]) * along[0] + (point[1] - line.from[1]) * along[1]) / length).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (point[0] - line.from[0] - along[0] * place).hypot(point[1] - line.from[1] - along[1] * place)
    };
    [to_line(first.from, second), to_line(first.to, second), to_line(second.from, first), to_line(second.to, first)]
        .into_iter()
        .fold(f32::MAX, f32::min)
}

pub fn merged_in_first_layer(sliced: &Sliced) -> BTreeSet<(u16, u16)> {
    let is_piece = |segment: &&Segment| {
        segment.object != NO_OBJECT
            && segment.kind.share() == Share::Piece
            && !matches!(segment.kind, Kind::Brim | Kind::Skirt)
    };
    let lines: Vec<&Segment> = sliced.layer(0).iter().filter(is_piece).collect();
    let mut cells: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
    let mut merged = BTreeSet::new();
    let widest = lines.iter().map(|line| line.width).max().unwrap_or(0);
    let reach = f32::from(widest) / 1000.0;
    for (index, line) in lines.iter().enumerate() {
        let length = (line.to[0] - line.from[0]).hypot(line.to[1] - line.from[1]);
        let steps = ((length / CELL).ceil() as usize).clamp(1, MOST_CELLS);
        let mut visited = BTreeSet::new();
        for step in 0..=steps {
            let place = step as f32 / steps as f32;
            let point: [f32; 2] = std::array::from_fn(|axis| line.from[axis] + (line.to[axis] - line.from[axis]) * place);
            let low = point.map(|value| ((value - reach) / CELL).floor() as i32);
            let high = point.map(|value| ((value + reach) / CELL).floor() as i32);
            for column in low[0]..=high[0] {
                for row in low[1]..=high[1] {
                    if !visited.insert((column, row)) {
                        continue;
                    }
                    let cell = cells.entry((column, row)).or_default();
                    for other in cell.iter().map(|other| lines[*other as usize]) {
                        let pair = (line.object.min(other.object), line.object.max(other.object));
                        if pair.0 == pair.1 || merged.contains(&pair) {
                            continue;
                        }
                        let touch = (f32::from(line.width) + f32::from(other.width)) / 2000.0 - OVERLAP;
                        if distance(line, other) < touch {
                            merged.insert(pair);
                        }
                    }
                    cell.push(index as u32);
                }
            }
        }
    }
    merged
}

fn danger(sliced: &Sliced, job: &Job) -> Option<Danger> {
    let hot = job.safety.heat(sliced.hottest);
    let moves_by_file = job.own_commands.iter().any(OwnCommand::is_approved);
    let ends = || sliced.reach.iter().enumerate().filter(|(_, [low, high])| low <= high).flat_map(|(axis, ends)| ends.map(|to| (axis, to)));
    hot.or_else(|| if moves_by_file { ends().find_map(|(axis, to)| job.safety.reach(axis, to)) } else { None })
}

pub fn replaced_commands(job: &Job) -> Option<Finding> {
    let replaced = job.own_commands.iter().filter(|command| !command.is_approved());
    let mut commands: Vec<String> = replaced.map(OwnCommand::words).collect();
    commands.dedup();
    (!commands.is_empty()).then_some(Finding::OwnCommands { commands })
}

pub fn pauses_below_top(sliced: &Sliced, heights: &[f32]) -> usize {
    let top = sliced.layers.iter().map(|layer| layer.z).fold(0.0, f32::max);
    heights.iter().filter(|height| **height <= top + 0.001).count()
}

pub fn verify(sliced: &Sliced, job: &Job, heights: &[f32]) -> Result<(), Problem> {
    let bad = |reason: String| Err(Problem::BadResult { reason });
    if !sliced.is_complete {
        return bad("the G-code ends early".into());
    }
    if let Some(danger) = danger(sliced, job) {
        return Err(Problem::Dangerous { danger: danger.words() });
    }
    let pauses = pauses_below_top(sliced, heights);
    if sliced.pauses < pauses {
        return bad(format!("{} pauses instead of {pauses}", sliced.pauses));
    }
    let promised = ["total layer number", "total layers count"].iter().find_map(|key| sliced.setting(key)?.parse::<usize>().ok());
    if let Some(promised) = promised.filter(|promised| *promised != sliced.layers.len()) {
        return bad(format!("{} layers instead of {promised}", sliced.layers.len()));
    }
    let used: BTreeSet<u8> = sliced.colors_by_layer.iter().flatten().copied().collect();
    if let Some(foreign) = used.iter().find(|tool| usize::from(**tool) >= job.tools.len()) {
        return bad(format!("color {} of {} is used", foreign + 1, job.tools.len()));
    }
    let thickest = sliced.layers.iter().map(|layer| layer.height).fold(0.0, f32::max).max(0.1);
    let is_printed =
        |segment: &&Segment| segment.kind.share() == Share::Piece && !matches!(segment.kind, Kind::Brim | Kind::Skirt);
    let highest = sliced.segments.iter().filter(is_printed).map(|segment| segment.z).fold(0.0, f32::max);
    let tallest = job.pieces.iter().map(|piece| piece.high[2]).fold(0.0, f64::max) as f32;
    if highest + 2.0 * thickest < tallest {
        return bad(format!("printing stops at {highest} mm of {tallest} mm"));
    }
    let mut missing: Vec<&Piece> = job.pieces.iter().collect();
    for segment in sliced.segments.iter().filter(is_printed) {
        if missing.is_empty() {
            break;
        }
        let middle = [0, 1].map(|axis| f64::from(segment.from[axis] + segment.to[axis]) / 2.0);
        missing.retain(|piece| !(0..2).all(|axis| (piece.low[axis]..=piece.high[axis]).contains(&middle[axis])));
    }
    if missing.is_empty() { Ok(()) } else { bad(format!("{} pieces were not printed", missing.len())) }
}

pub fn is_same(wanted: &str, found: &str) -> bool {
    let number = |text: &str| text.trim_end_matches('%').trim().parse::<f64>().ok();
    let plain = |text: &str| if text.trim() == "zig-zag" { "zigzag" } else { text.trim() }.to_owned();
    plain(wanted) == plain(found) || number(wanted).zip(number(found)).is_some_and(|(wanted, found)| (wanted - found).abs() < 1e-6)
}

fn unused_settings(sliced: &Sliced, job: &Job, is_vase: bool) -> Vec<String> {
    let has_tower = sliced.setting("enable_prime_tower") == Some("1");
    let is_expected = |key: &str| {
        is_vase
            || key == "enable_prime_tower" && job.tools.iter().filter(|tool| tool.is_used).count() < 2
            || key == "independent_support_layer_height" && has_tower
    };
    let is_listed = |key: &str| without_effect(&job.machine.id, key).is_some();
    let has_brim = || sliced.segments.iter().any(|segment| segment.kind == Kind::Brim);
    let lost_ears = |key: &str, value: &str| {
        job.family == Family::Bambu && key == "brim_type" && matches!(value, "brim_ears" | "painted") && !has_brim()
    };
    let is_unused = |asked: &&Asked| match asked {
        Asked::OfPiece { key } | Asked::OfPlate { key, .. } | Asked::OfColor { key, .. } if is_listed(key) => true,
        Asked::OfPlate { key, value } if key == "brim_type" && value == "painted" => lost_ears(key, value),
        Asked::OfPlate { key, value } if lost_ears(key, value) => true,
        Asked::OfPiece { key } => sliced.setting(key).is_none(),
        Asked::OfPlate { key, value } => sliced.setting(key).is_none_or(|found| {
            let one = found.split([',', ';']).next().unwrap_or_default().trim_matches('"');
            !is_same(value, found.trim_matches('"')) && !is_same(value, one) && !is_expected(key)
        }),
        Asked::OfColor { key, tool, value } => {
            let found = sliced.numbers(key);
            sliced.setting(key).is_none() || found.get(*tool).or(found.last()).is_some_and(|found| (found - value).abs() > 1e-6)
        }
    };
    let keys = job.asked.iter().filter(is_unused).map(|asked| match asked {
        Asked::OfPlate { key, .. } | Asked::OfPiece { key } | Asked::OfColor { key, .. } => key.clone(),
    });
    keys.collect::<BTreeSet<_>>().into_iter().collect()
}

fn crossed_findings(crossed: &[Crossing], name: &dyn Fn(u16) -> String) -> Vec<Finding> {
    let (mut pieces, mut names, mut by_tower, mut by_piece, mut by_support) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for crossing in crossed {
        match (crossing.first, crossing.second) {
            (Body::Piece(first), Body::Piece(second)) => {
                names.push((name(first), name(second)));
                by_piece.push(Spot::new(crossing.spot));
            }
            (_, Body::Support) => by_support.push(Spot::new(crossing.spot)),
            (_, second) => {
                pieces.push(if let Body::Piece(object) = second { name(object) } else { "?".to_owned() });
                by_tower.push(Spot::new(crossing.spot));
            }
        }
    }
    pieces.dedup();
    names.dedup();
    let tower = (!pieces.is_empty()).then_some(Finding::TowerCrosses { pieces, spots: by_tower });
    let between = (!names.is_empty()).then_some(Finding::PiecesCross { names, spots: by_piece });
    let support = (!by_support.is_empty()).then_some(Finding::TowerInSupport { spots: by_support });
    tower.into_iter().chain(between).chain(support).collect()
}

fn loses_first_roll(sliced: &Sliced) -> bool {
    let mut others = sliced.changes.iter().filter(|change| change.from.is_some_and(|from| from != change.to));
    others.next().is_some_and(|change| change.from == Some(0)) && others.all(|change| change.to != 0)
}

pub fn check(sliced: &Sliced, job: &Job, matched: &[Option<usize>]) -> Vec<Finding> {
    let mut findings = Vec::new();
    let name = |object: u16| {
        let piece = matched[usize::from(object)].map(|piece| job.pieces[piece].name.clone());
        piece.unwrap_or_else(|| "?".to_owned())
    };
    let met = meetings(sliced);
    let crossed = met.crossed;
    findings.extend(crossed_findings(&crossed, &name));
    findings.extend(met.touched.map(|touched| Finding::TowerTouchesSupport { spots: vec![Spot::new(touched.spot)] }));
    if !met.hit_by_head.is_empty() {
        let named = |body: Body| if let Body::Piece(object) = body { name(object) } else { "?".to_owned() };
        findings.push(Finding::HeadHitsPiece {
            names: met.hit_by_head.iter().map(|hit| (named(hit.first), named(hit.second))).collect(),
            spots: met.hit_by_head.iter().map(|hit| Spot::new(hit.spot)).collect(),
        });
    }
    let is_crossed = |pair: &(u16, u16)| crossed.iter().any(|crossing| (crossing.first, crossing.second) == (Body::Piece(pair.0), Body::Piece(pair.1)));
    let mut merged = merged_in_first_layer(sliced);
    merged.retain(|pair| !is_crossed(pair));
    if !merged.is_empty() {
        let piece = |object: u16| matched[usize::from(object)];
        findings.push(Finding::MergedPieces {
            pieces: merged.iter().filter_map(|(first, second)| Some((piece(*first)?, piece(*second)?))).collect(),
            names: merged.iter().map(|(first, second)| (name(*first), name(*second))).collect(),
        });
    }
    let bed = [job.machine.bed[0] as f32, job.machine.bed[1] as f32];
    let mut outside: BTreeMap<Share, (f32, Beyond)> = BTreeMap::new();
    for segment in &sliced.segments {
        let half = f32::from(segment.width) / 2000.0 - EDGE;
        for point in [segment.from, segment.to] {
            for axis in 0..2 {
                let (low, high) = (half - point[axis], point[axis] + half - bed[axis]);
                let over = low.max(high);
                if over > 0.0 && outside.get(&segment.kind.share()).is_none_or(|(most, _)| over > *most) {
                    let spots = vec![Spot::new([point[0], point[1], segment.z])];
                    let beyond = Beyond { side: Side::of(axis, low > high), hundredths: ((over + EDGE) * 100.0).round() as u32, spots };
                    outside.insert(segment.kind.share(), (over, beyond));
                }
            }
        }
    }
    let kinds: [(Share, fn(Beyond) -> Finding); 3] =
        [(Share::Tower, Finding::TowerOutside), (Share::Support, Finding::SupportOutside), (Share::Piece, Finding::PieceOutside)];
    for (share, finding) in kinds {
        if let Some((_, beyond)) = outside.remove(&share) {
            findings.push(finding(beyond));
        }
    }
    let used: BTreeSet<u8> = sliced.colors_by_layer.iter().flatten().copied().collect();
    let places: Vec<usize> = job.printed_tools.difference(&used).map(|tool| usize::from(*tool)).filter(|tool| *tool < job.tools.len()).collect();
    if !places.is_empty() {
        findings.push(Finding::UnusedColor { places });
    }
    if job.family == Family::Anycubic
        && loses_first_roll(sliced)
    {
        findings.push(Finding::RollNotListed { place: 0 });
    }
    let is_vase = sliced.setting("spiral_mode") == Some("1");
    let ignored = job.wanted.iter().filter(|(key, wanted)| sliced.setting(key).is_some_and(|found| !is_same(wanted, found)));
    let settings: Vec<String> = ignored.map(|(key, _)| key.clone()).filter(|key| !(is_vase && SET_BY_VASE_MODE.contains(&key.as_str()))).collect();
    let mut unused = unused_settings(sliced, job, is_vase);
    unused.retain(|key| !settings.contains(key));
    if !settings.is_empty() {
        findings.push(Finding::SettingIgnored { settings });
    }
    if !unused.is_empty() {
        findings.push(Finding::SettingUnused { settings: unused });
    }
    if matched.iter().filter(|piece| piece.is_some()).count() != job.pieces.len() {
        findings.push(Finding::UnknownPieces);
    }
    findings
}
