use std::fmt;

use slicer_model::PlateId;

use crate::prepare::Family;
use crate::text::fill;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Problem {
    EngineMissing { family: Family },
    UnknownPlate(PlateId),
    NoMachine,
    OtherPrinter { settings: String, machine: String },
    EmptyPlate,
    BlankPurge { from: usize, to: usize },
    TooManyColors { colors: usize, places: usize },
    BrokenMesh { piece: String },
    OutsidePlate { pieces: Vec<String> },
    Unreachable,
    PiecesCollide,
    TowerCollides,
    NotEnoughMemory { needed: u64, available: u64 },
    OutOfMemory { limit: u64 },
    DiskFull { needed: u64, available: u64 },
    TimedOut { seconds: u64 },
    Busy { other: String, seconds: u64 },
    Cancelled,
    SettingsRefused { details: String },
    TemperaturesDiffer,
    PlateTypeUnsuitable,
    SpiralImpossible,
    LayersNeedOtherSupport,
    NothingInLayers { details: String },
    Crashed { code: Option<i32>, details: String },
    Failed { code: i32, details: String },
    BadResult { reason: String },
    Dangerous { danger: String },
    Unsafe { reasons: String },
    NoProtection { reason: String },
    Disk { reason: String },
}

const GIBIBYTE: f64 = (1_u64 << 30) as f64;

impl Problem {
    pub fn key(&self) -> &'static str {
        match self {
            Self::EngineMissing { .. } => "engine_missing",
            Self::UnknownPlate(_) => "unknown_plate",
            Self::NoMachine => "no_machine",
            Self::OtherPrinter { .. } => "other_printer",
            Self::EmptyPlate => "empty_plate",
            Self::BlankPurge { .. } => "blank_purge",
            Self::TooManyColors { .. } => "too_many_colors",
            Self::BrokenMesh { .. } => "broken_mesh",
            Self::OutsidePlate { .. } => "outside_plate",
            Self::Unreachable => "unreachable",
            Self::PiecesCollide => "pieces_collide",
            Self::TowerCollides => "tower_collides",
            Self::NotEnoughMemory { .. } => "not_enough_memory",
            Self::OutOfMemory { .. } => "out_of_memory",
            Self::DiskFull { .. } => "disk_full",
            Self::TimedOut { .. } => "timed_out",
            Self::Busy { .. } => "busy",
            Self::Cancelled => "cancelled",
            Self::SettingsRefused { .. } => "settings_refused",
            Self::TemperaturesDiffer => "temperatures_differ",
            Self::PlateTypeUnsuitable => "plate_type_unsuitable",
            Self::SpiralImpossible => "spiral_impossible",
            Self::LayersNeedOtherSupport => "layers_need_other_support",
            Self::NothingInLayers { .. } => "nothing_in_layers",
            Self::Crashed { .. } => "crashed",
            Self::Failed { .. } => "failed",
            Self::BadResult { .. } => "bad_result",
            Self::Dangerous { .. } => "dangerous",
            Self::Unsafe { .. } => "unsafe",
            Self::NoProtection { .. } => "no_protection",
            Self::Disk { .. } => "disk",
        }
    }

    fn values(&self) -> Vec<(&'static str, String)> {
        let memory = |bytes: &u64| slicer_language::decimal(&format!("{:.1}", *bytes as f64 / GIBIBYTE));
        match self {
            Self::EngineMissing { family } => vec![("program", family.program().to_owned())],
            Self::OtherPrinter { settings, machine } => vec![("settings", settings.clone()), ("machine", machine.clone())],
            Self::BlankPurge { from, to } => {
                vec![("from", (from + 1).to_string()), ("to", (to + 1).to_string())]
            }
            Self::TooManyColors { colors, places } => vec![("colors", colors.to_string()), ("places", places.to_string())],
            Self::BrokenMesh { piece } => vec![("piece", piece.clone())],
            Self::OutsidePlate { pieces } => vec![("pieces", pieces.join(", "))],
            Self::NotEnoughMemory { needed, available } | Self::DiskFull { needed, available } => vec![("needed", memory(needed)), ("available", memory(available))],
            Self::OutOfMemory { limit } => vec![("limit", memory(limit))],
            Self::TimedOut { seconds } => vec![("minutes", seconds.div_ceil(60).to_string())],
            Self::Busy { other, .. } => vec![("other", other.clone())],
            Self::SettingsRefused { details } | Self::NothingInLayers { details } => vec![("details", details.clone())],
            Self::Failed { code, .. } => vec![("code", code.to_string())],
            Self::Dangerous { danger } => vec![("danger", danger.clone())],
            Self::Unsafe { reasons } => vec![("reasons", reasons.clone())],
            _ => Vec::new(),
        }
    }

    pub fn cause(&self) -> String {
        fill(&format!("problem.{}.cause", self.key()), &self.values())
    }

    pub fn advice(&self) -> String {
        fill(&format!("problem.{}.advice", self.key()), &self.values())
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.key())?;
        match self {
            Self::Crashed { details, code } => write!(formatter, " (exit {code:?}): {details}"),
            Self::Failed { details, code } => write!(formatter, " (engine code {code}): {details}"),
            Self::BadResult { reason } | Self::NoProtection { reason } | Self::Disk { reason } => {
                write!(formatter, ": {reason}")
            }
            other => {
                let values: Vec<String> = other.values().into_iter().map(|(name, value)| format!("{name}={value}")).collect();
                if values.is_empty() { Ok(()) } else { write!(formatter, " ({})", values.join(", ")) }
            }
        }
    }
}

impl std::error::Error for Problem {}

pub(crate) fn disk(error: std::io::Error) -> Problem {
    Problem::Disk { reason: error.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::known;

    #[test]
    fn every_problem_says_what_happened_and_what_to_do() {
        let all = [
            Problem::EngineMissing { family: Family::Anycubic },
            Problem::UnknownPlate(PlateId("a".into())),
            Problem::NoMachine,
            Problem::OtherPrinter { settings: "a".into(), machine: "b".into() },
            Problem::EmptyPlate,
            Problem::BlankPurge { from: 0, to: 1 },
            Problem::TooManyColors { colors: 5, places: 4 },
            Problem::BrokenMesh { piece: "a".into() },
            Problem::OutsidePlate { pieces: vec!["a".into()] },
            Problem::Unreachable,
            Problem::PiecesCollide,
            Problem::TowerCollides,
            Problem::NotEnoughMemory { needed: 1, available: 1 },
            Problem::OutOfMemory { limit: 1 },
            Problem::DiskFull { needed: 1, available: 1 },
            Problem::TimedOut { seconds: 1 },
            Problem::Busy { other: "a".into(), seconds: 1 },
            Problem::Cancelled,
            Problem::SettingsRefused { details: "a".into() },
            Problem::TemperaturesDiffer,
            Problem::PlateTypeUnsuitable,
            Problem::SpiralImpossible,
            Problem::LayersNeedOtherSupport,
            Problem::NothingInLayers { details: "a".into() },
            Problem::Crashed { code: None, details: String::new() },
            Problem::Failed { code: -5, details: String::new() },
            Problem::BadResult { reason: String::new() },
            Problem::Dangerous { danger: "a".into() },
            Problem::Unsafe { reasons: "a".into() },
            Problem::NoProtection { reason: String::new() },
            Problem::Disk { reason: String::new() },
        ];
        for problem in all {
            for (part, text) in [("cause", problem.cause()), ("advice", problem.advice())] {
                assert!(known(&format!("problem.{}.{part}", problem.key())).is_some(), "{} {part}", problem.key());
                assert!(!text.contains(['{', '}', '?']) && text.len() > 5, "{} {part}: {text}", problem.key());
            }
        }
    }
}
