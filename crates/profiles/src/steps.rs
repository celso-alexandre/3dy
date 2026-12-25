use slicer_model::{Profile, SettingValue, Settings};
use slicer_project::same_value;

use crate::catalog::Printer;
use crate::shape::{shaped_like, used_shape};

pub const COUNT: usize = 5;
pub const NORMAL: usize = 2;

const SHAPE: [&str; 6] = [
    "bottom_color_penetration_layers",
    "bottom_shell_layers",
    "layer_height",
    "support_bottom_z_distance",
    "support_top_z_distance",
    "top_shell_layers",
];

fn follows_quality(key: &str) -> bool {
    let is_motion = (key.ends_with("_speed") || key.ends_with("_acceleration")) && !key.starts_with("travel");
    SHAPE.contains(&key) || key == "top_color_penetration_layers" || (is_motion && !key.starts_with("ironing"))
}

pub(crate) fn values(normal: &Settings, wanted: &Settings) -> Settings {
    wanted
        .iter()
        .filter(|(key, value)| {
            follows_quality(key) && normal.get(*key).is_some_and(|normal| !same_value(key, normal, value))
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

pub(crate) fn complete(mut steps: [Settings; COUNT], normal: &Settings) -> [Settings; COUNT] {
    let keys: std::collections::BTreeSet<String> = steps.iter().flat_map(|step| step.keys().cloned()).collect();
    for step in &mut steps {
        for key in &keys {
            if let Some(value) = normal.get(key) {
                step.entry(key.clone()).or_insert_with(|| value.clone());
            }
        }
    }
    steps
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StepChange {
    pub set: Settings,
    pub reset: Vec<String>,
}

impl Printer {
    pub fn step_values(&self, step: usize) -> Option<&Settings> {
        self.steps.get(step)
    }

    pub fn step_change(&self, step: usize, process: &Profile, changes: &Settings) -> Option<StepChange> {
        let mut change = StepChange::default();
        for (key, value) in self.steps.get(step)? {
            if process.values.get(key).is_some_and(|normal| same_value(key, normal, value)) {
                if changes.contains_key(key) {
                    change.reset.push(key.clone());
                }
            } else {
                change.set.insert(key.clone(), shaped_like(used_shape(&process.values, changes, key), value.clone()));
            }
        }
        Some(change)
    }

    pub fn step_of(&self, process: &Profile, changes: &Settings) -> Option<usize> {
        let current = |key: &str| changes.get(key).or_else(|| process.values.get(key));
        let matches = |step: &Settings| {
            step.iter().all(|(key, value): (&String, &SettingValue)| {
                current(key).is_some_and(|current| same_value(key, current, value))
            })
        };
        self.steps.iter().position(matches)
    }
}
