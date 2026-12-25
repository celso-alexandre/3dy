use std::collections::BTreeMap;

use slicer_engine::gcode::{self, Kind, Segment, Share, Sliced};

use crate::Failure;

type Tally = BTreeMap<i64, f64>;

pub struct Facts {
    pub sliced: Sliced,
    feeds: BTreeMap<String, Tally>,
    travels: Tally,
    accelerations: Vec<f64>,
    nozzle: Vec<f64>,
    bed: Vec<f64>,
    arcs: usize,
    pause_height: f64,
    lines: Vec<String>,
}

fn word(line: &str, letter: char) -> Option<f64> {
    line.split_whitespace().skip(1).find_map(|word| word.strip_prefix(letter)?.parse().ok())
}

fn most(tally: Option<&Tally>) -> f64 {
    let found = tally.and_then(|tally| tally.iter().max_by(|first, second| first.1.total_cmp(second.1)));
    found.map_or(0.0, |(feed, _)| *feed as f64 / 60.0)
}

impl Facts {
    pub fn read(text: &str) -> Result<Self, Failure> {
        let mut facts = Self {
            sliced: gcode::read(text.as_bytes())?,
            feeds: BTreeMap::new(),
            travels: Tally::new(),
            accelerations: Vec::new(),
            nozzle: Vec::new(),
            bed: Vec::new(),
            arcs: 0,
            pause_height: 0.0,
            lines: Vec::new(),
        };
        let mut height = 0.0_f64;
        let (mut kind, mut feed, mut at, mut layer) = (String::new(), 0.0, [0.0_f64; 2], 0);
        for line in text.lines().map(str::trim) {
            if let Some(name) = line.strip_prefix(";TYPE:").or_else(|| line.strip_prefix("; FEATURE: ")) {
                kind = name.trim().to_owned();
            }
            if let Some(z) = line.strip_prefix(";Z:").or_else(|| line.strip_prefix("; Z_HEIGHT: ")) {
                height = z.trim().parse().unwrap_or(height);
            }
            if matches!(line, ";PAUSE_PRINT" | "; PAUSE_PRINTING") {
                facts.pause_height = height;
            }
            if matches!(line, ";LAYER_CHANGE" | "; CHANGE_LAYER") {
                layer += 1;
            }
            if line.starts_with(';') || line.is_empty() {
                continue;
            }
            facts.lines.push(line.to_owned());
            let code = line.split(';').next().unwrap_or_default();
            match code.split_whitespace().next().unwrap_or_default() {
                "G0" | "G1" | "G2" | "G3" => {
                    feed = word(code, 'F').unwrap_or(feed);
                    let to = [word(code, 'X').unwrap_or(at[0]), word(code, 'Y').unwrap_or(at[1])];
                    let length = (to[0] - at[0]).hypot(to[1] - at[1]);
                    at = to;
                    if layer == 0 || length == 0.0 {
                        continue;
                    }
                    facts.arcs += usize::from(code.starts_with("G2") || code.starts_with("G3"));
                    let tally = match word(code, 'E') {
                        Some(laid) if laid > 0.0 => facts.feeds.entry(if layer == 1 { format!("first {kind}") } else { kind.clone() }).or_default(),
                        Some(_) => continue,
                        None => &mut facts.travels,
                    };
                    *tally.entry(feed.round() as i64).or_default() += length;
                }
                "M204" => facts.accelerations.extend(word(code, 'S').or(word(code, 'P'))),
                "SET_VELOCITY_LIMIT" => {
                    let value: Option<f64> = code.split_whitespace().find_map(|word| word.strip_prefix("ACCEL=")?.parse().ok());
                    facts.accelerations.extend(value);
                }
                "G9111" => {
                    let value = |name: &str| code.split_whitespace().find_map(|word| word.strip_prefix(name)?.parse::<f64>().ok());
                    facts.bed.extend(value("bedTemp="));
                    facts.nozzle.extend(value("extruderTemp="));
                }
                "M104" | "M109" => facts.nozzle.extend(word(code, 'S')),
                "M140" | "M190" => facts.bed.extend(word(code, 'S')),
                _ => {}
            }
        }
        Ok(facts)
    }

    fn all(&self, kind: Kind) -> impl Iterator<Item = &Segment> {
        self.sliced.segments.iter().filter(move |segment| segment.kind == kind)
    }

    pub fn length(&self, kind: Kind) -> f64 {
        self.all(kind).map(long).sum()
    }

    pub fn length_in(&self, layer: usize, kind: Kind) -> f64 {
        self.sliced.layer(layer).iter().filter(|segment| segment.kind == kind).map(long).sum()
    }

    pub fn count(&self, kind: Kind) -> f64 {
        self.all(kind).count() as f64
    }

    pub fn mean(&self, kind: Kind) -> f64 {
        self.length(kind) / self.count(kind).max(1.0)
    }

    pub fn square(&self, kind: Kind) -> f64 {
        let is_square = |segment: &&Segment| (segment.from[0] - segment.to[0]).abs() < 0.02 || (segment.from[1] - segment.to[1]).abs() < 0.02;
        self.all(kind).filter(is_square).map(long).sum::<f64>() / self.length(kind).max(1.0)
    }

    pub fn feed(&self, kind: &str) -> f64 {
        most(self.feeds.get(kind))
    }

    pub fn travel_feed(&self) -> f64 {
        most(Some(&self.travels))
    }


    pub fn width(&self, layers: std::ops::Range<usize>, kind: Kind) -> f64 {
        let mut tally = Tally::new();
        for segment in layers.flat_map(|layer| self.sliced.layer(layer)).filter(|segment| segment.kind == kind) {
            *tally.entry(i64::from(segment.width)).or_default() += long(segment);
        }
        most(Some(&tally)) * 60.0 / 1000.0
    }

    pub fn widest(&self, kind: Kind) -> f64 {
        f64::from(self.all(kind).map(|segment| segment.width).max().unwrap_or(0)) / 1000.0
    }

    pub fn widths(&self, kinds: &[Kind]) -> f64 {
        let mut found: Vec<u16> = kinds.iter().flat_map(|kind| self.all(*kind)).map(|segment| segment.width / 10).collect();
        found.sort_unstable();
        found.dedup();
        found.len() as f64
    }

    pub fn reach(&self, layer: usize, kind: Kind) -> f64 {
        let own = || self.sliced.layer(layer).iter().filter(|segment| segment.kind == kind).flat_map(|segment| [segment.from[0], segment.to[0]]);
        f64::from(own().fold(f32::MIN, f32::max) - own().fold(f32::MAX, f32::min))
    }

    pub fn hole(&self, layer: usize) -> f64 {
        let lines = self.sliced.layer(layer).iter().filter(|segment| segment.kind == Kind::OuterWall);
        let crossing = lines.filter(|segment| (segment.from[1] - 90.0) * (segment.to[1] - 90.0) < 0.0 && (segment.from[0] - segment.to[0]).abs() < 0.1);
        f64::from(crossing.map(|segment| (segment.from[0] - 90.0).abs()).fold(20.0, f32::min))
    }

    pub fn inside(&self, kinds: &[Kind], half: f32, above: f32) -> impl Iterator<Item = &Segment> {
        let is_in = move |point: [f32; 2]| point.iter().all(|value| (value - 90.0).abs() < half);
        let own = self.sliced.segments.iter().filter(move |segment| segment.z > above && is_in(segment.from) && is_in(segment.to));
        own.filter(|segment| kinds.contains(&segment.kind)).collect::<Vec<_>>().into_iter()
    }

    pub fn highest(&self, kind: Kind, below: f32) -> f64 {
        f64::from(self.all(kind).map(|segment| segment.z).filter(|z| *z < below).fold(0.0, f32::max))
    }

    pub fn nearest(&self, layers: std::ops::Range<usize>, kinds: &[Kind], half: f32) -> f64 {
        let lines = layers.flat_map(|layer| self.sliced.layer(layer)).filter(|segment| kinds.contains(&segment.kind));
        let points = lines.flat_map(|segment| [segment.from, segment.to]);
        let away = points.map(|[x, y]| ((x - 90.0).abs() - half).max((y - 90.0).abs() - half));
        f64::from(away.fold(f32::MAX, f32::min))
    }

    pub fn height_of(&self, what: &str) -> f64 {
        if what == "pause" {
            return self.pause_height;
        }
        let of_second = self.sliced.segments.iter().find(|segment| segment.tool == 1 && segment.kind.share() == Share::Piece);
        of_second.map_or(0.0, |segment| f64::from(segment.z))
    }

    pub fn inlay(&self) -> f64 {
        let is_in = |point: [f32; 2]| point.iter().all(|value| (value - 90.0).abs() < 6.05);
        let printed = |segment: &&Segment| segment.kind.share() == Share::Piece;
        let lines: Vec<&Segment> = (0..5).flat_map(|layer| self.sliced.layer(layer)).filter(printed).collect();
        let tool_where = |is_inside: bool| {
            let mut tally: BTreeMap<u8, f64> = BTreeMap::new();
            lines.iter().filter(|line| (is_in(line.from) && is_in(line.to)) == is_inside).for_each(|line| *tally.entry(line.tool).or_default() += long(line));
            tally
        };
        let (inside, outside) = (tool_where(true), tool_where(false));
        println!("  inside {inside:?} outside {outside:?} first layer order {:?}", self.sliced.colors_by_layer.first());
        let is_clean = inside.len() == 1 && outside.len() == 1 && inside.keys().ne(outside.keys());
        if is_clean { inside.values().sum::<f64>() + outside.values().sum::<f64>() } else { 0.0 }
    }

    pub fn seams(&self) -> Vec<[f32; 2]> {
        let mut found = Vec::new();
        let mut last: Option<&Segment> = None;
        for segment in &self.sliced.segments {
            let goes_on = last.is_some_and(|last| last.kind == Kind::OuterWall && last.to == segment.from && last.z == segment.z);
            if segment.kind == Kind::OuterWall && !goes_on {
                found.push(segment.from);
            }
            last = Some(segment);
        }
        found
    }

    pub fn seam(&self) -> f64 {
        let seams = self.seams();
        f64::from(seams.iter().map(|[_, y]| y - 90.0).sum::<f32>()) / seams.len().max(1) as f64
    }

    pub fn walls_from_outside(&self) -> f64 {
        let first = |layer: usize| self.sliced.layer(layer).iter().map(|segment| segment.kind).find(|kind| matches!(kind, Kind::OuterWall | Kind::InnerWall));
        let count = self.sliced.layers.len();
        (0..count).filter(|layer| first(*layer) == Some(Kind::OuterWall)).count() as f64 / count.max(1) as f64
    }

    pub fn layers(&self) -> f64 {
        self.sliced.layers.len() as f64
    }

    pub fn falls(&self) -> f64 {
        self.sliced.layers.windows(2).filter(|pair| pair[1].z < pair[0].z).count() as f64
    }

    pub fn laid(&self, share: Share) -> f64 {
        self.sliced.laid.iter().filter(|((_, own), _)| *own == share).map(|(_, laid)| laid).sum()
    }

    pub fn by_tool(&self, tool: u8, kinds: &[Kind]) -> f64 {
        kinds.iter().flat_map(|kind| self.all(*kind)).filter(|segment| segment.tool == tool).map(long).sum()
    }

    pub fn layers_with(&self, tool: u8) -> f64 {
        let has = |layer: &usize| {
            self.sliced.layer(*layer).iter().any(|segment| segment.tool == tool && segment.kind.share() == Share::Piece)
        };
        (0..self.sliced.layers.len()).filter(has).count() as f64
    }

    pub fn arcs(&self) -> f64 {
        self.arcs as f64
    }

    pub fn times(&self, line: &str) -> f64 {
        self.lines.iter().filter(|own| own.trim() == line).count() as f64
    }

    pub fn accelerates(&self, value: f64) -> f64 {
        self.accelerations.iter().filter(|own| **own == value).count() as f64
    }

    pub fn heats_nozzle(&self, value: f64) -> f64 {
        self.nozzle.iter().filter(|own| **own == value).count() as f64
    }

    pub fn heats_bed(&self, value: f64) -> f64 {
        self.bed.iter().filter(|own| **own == value).count() as f64
    }
}

pub fn long(segment: &Segment) -> f64 {
    f64::from((segment.to[0] - segment.from[0]).hypot(segment.to[1] - segment.from[1]))
}
