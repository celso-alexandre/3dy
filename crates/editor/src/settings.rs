use std::collections::BTreeMap;

use slicer_model::{Profile, ProfileId, ProfileUse, SettingValue};

pub fn effective<'a>(
    profiles: &'a BTreeMap<ProfileId, Profile>,
    used: &'a ProfileUse,
    key: &str,
) -> Option<&'a SettingValue> {
    used.changes.get(key).or_else(|| profiles.get(&used.profile)?.values.get(key))
}

pub(crate) fn same_shape(first: &SettingValue, second: &SettingValue) -> bool {
    std::mem::discriminant(first) == std::mem::discriminant(second)
}

pub(crate) fn closest<'a>(key: &str, known: impl Iterator<Item = &'a String>) -> Vec<String> {
    let mut ranked: Vec<(usize, &String)> = known
        .map(|candidate| {
            let related = !key.is_empty() && (candidate.contains(key) || key.contains(candidate.as_str()));
            (if related { 1 } else { edit_distance(key, candidate) }, candidate)
        })
        .filter(|(distance, _)| *distance <= key.len() / 2)
        .collect();
    ranked.sort();
    ranked.dedup();
    ranked.into_iter().take(5).map(|(_, candidate)| candidate.clone()).collect()
}

fn edit_distance(first: &str, second: &str) -> usize {
    if first.len().abs_diff(second.len()) > first.len() / 2 {
        return usize::MAX;
    }
    let second: Vec<char> = second.chars().collect();
    let mut row: Vec<usize> = (0..=second.len()).collect();
    for (line, left) in first.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = line + 1;
        for (column, right) in second.iter().enumerate() {
            let replaced = diagonal + usize::from(left != *right);
            diagonal = row[column + 1];
            row[column + 1] = replaced.min(diagonal + 1).min(row[column] + 1);
        }
    }
    row[second.len()]
}
