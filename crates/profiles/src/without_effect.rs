use std::collections::HashMap;
use std::sync::LazyLock;

use slicer_model::MachineId;

use crate::catalog::A1_MINI;
use crate::text::{fill, text};

const PURGE_TARGETS: [&str; 3] = ["flush_into_infill", "flush_into_objects", "flush_into_support"];
const BAMBU: &str = "bambu_lab_";
const ANYCUBIC: [&str; 2] = ["kobra_x", "anycubic_"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WithoutEffect {
    PrinterPurges,
    UnknownToProgram,
    OtherSetting(&'static str),
}

type List = LazyLock<HashMap<&'static str, WithoutEffect>>;

static KOBRA_X: List = LazyLock::new(|| {
    let mut list = read(include_str!("without_effect/kobra_x.txt"));
    list.extend(PURGE_TARGETS.map(|key| (key, WithoutEffect::PrinterPurges)));
    list
});
static MINI: List = LazyLock::new(|| read(include_str!("without_effect/a1_mini.txt")));

fn read(source: &'static str) -> HashMap<&'static str, WithoutEffect> {
    let lines = source.lines().filter(|line| !line.is_empty());
    lines.map(|line| line.split_once(' ').map_or((line, WithoutEffect::UnknownToProgram), |(key, other)| (key, WithoutEffect::OtherSetting(other)))).collect()
}

pub fn purges_by_itself(machine: &MachineId) -> bool {
    ANYCUBIC.iter().any(|start| machine.0.starts_with(start))
}

fn list(machine: &MachineId) -> Option<&'static HashMap<&'static str, WithoutEffect>> {
    if purges_by_itself(machine) {
        Some(&KOBRA_X)
    } else if machine.0 == A1_MINI || machine.0.starts_with(BAMBU) {
        Some(&MINI)
    } else {
        None
    }
}

pub fn without_effect(machine: &MachineId, setting: &str) -> Option<WithoutEffect> {
    list(machine)?.get(setting).copied()
}

pub fn settings_without_effect(machine: &MachineId) -> Vec<&'static str> {
    let mut keys: Vec<&str> = list(machine).into_iter().flat_map(|list| list.keys().copied()).collect();
    keys.sort_unstable();
    keys
}

impl WithoutEffect {
    pub fn label(printer: &str) -> String {
        fill("without_effect.label", &[("printer", printer)])
    }

    pub fn words(self, printer: &str, setting: &dyn Fn(&str) -> String) -> String {
        match self {
            Self::PrinterPurges => text("without_effect.printer_purges").to_owned(),
            Self::UnknownToProgram => fill("without_effect.unknown", &[("printer", printer)]),
            Self::OtherSetting(other) => fill("without_effect.other", &[("printer", printer), ("setting", &setting(other))]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_setting_has_a_reason_and_no_replacement_is_listed() {
        for name in ["kobra_x", "kobra_x7", "kobra_x_n06", "anycubic_kobra_s1_4", A1_MINI] {
            let machine = MachineId(name.into());
            let keys = settings_without_effect(&machine);
            assert!(keys.len() > 200);
            for key in keys {
                let reason = without_effect(&machine, key).expect("a reason");
                assert!(!reason.words("X", &str::to_owned).contains(['{', '?']));
                if let WithoutEffect::OtherSetting(other) = reason {
                    assert_eq!(without_effect(&machine, other), None, "{key}");
                }
            }
            assert_eq!(without_effect(&machine, "wall_loops"), None);
        }
        assert_eq!(without_effect(&MachineId(A1_MINI.into()), "flush_into_infill"), None);
        assert_eq!(without_effect(&MachineId("other".into()), "flush_into_infill"), None);
    }
}
