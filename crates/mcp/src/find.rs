use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use slicer_language::LANGUAGES;

use crate::knowledge::{Knowledge, plain};

type Everyday = Vec<(Vec<String>, Vec<&'static str>)>;

static SOURCES: [&str; LANGUAGES.len()] = slicer_language::every_language!("text/everyday.", ".tsv");
static EVERYDAY: [OnceLock<Everyday>; LANGUAGES.len()] = [const { OnceLock::new() }; LANGUAGES.len()];

fn everyday_of(position: usize) -> &'static Everyday {
    EVERYDAY[position].get_or_init(|| {
        let lines = SOURCES[position].lines().filter_map(|line| line.split_once('\t'));
        lines.map(|(words, keys)| (words.split('|').map(plain).collect(), keys.split(' ').collect())).collect()
    })
}

const PLATES: [(&str, &str); 9] = [
    ("Cool Plate", "cool"),
    ("Engineering Plate", "eng"),
    ("High Temp Plate", "hot"),
    ("Textured PEI Plate", "textured"),
    ("Supertack Plate", "supertack"),
    ("Bambu Cool Plate SuperTack", "supertack"),
    ("Textured Cool Plate", "textured_cool"),
    ("Effect Plate", "effect"),
    ("Customized Plate", "customized"),
];
const PLATE_ENDS: [&str; 2] = ["plate_temp", "plate_temp_initial_layer"];
const OWN_NOZZLES: [&str; 2] = ["_BRASS", "_HS"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingRow {
    pub key: String,
    pub places: Vec<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SettingRows {
    pub rows: Vec<SettingRow>,
    pub clear: usize,
}

fn plate_prefix(plate_type: &str) -> Option<&'static str> {
    PLATES.iter().find(|(name, _)| name.eq_ignore_ascii_case(plate_type.trim())).map(|(_, prefix)| *prefix)
}

pub fn fits_plate(key: &str, plate_type: &str) -> bool {
    let own = PLATE_ENDS.iter().find_map(|end| key.strip_suffix(end)?.strip_suffix('_'));
    match (own, plate_prefix(plate_type)) {
        (Some(own), Some(prefix)) => own == prefix,
        _ => true,
    }
}

fn everyday(query: &str, plate_type: &str) -> Vec<String> {
    let query = plain(query.trim());
    let found = everyday_of(slicer_language::position()).iter().filter(|(phrases, _)| phrases.contains(&query)).flat_map(|(_, keys)| keys);
    let named = |key: &&str| match key.strip_prefix('@') {
        Some(end) => plate_prefix(plate_type).map(|prefix| format!("{prefix}_{end}")),
        None => Some((*key).to_owned()),
    };
    found.filter_map(named).collect()
}

fn loose_everyday(query: &str, plate_type: &str) -> Vec<String> {
    let query = plain(query);
    let own: Vec<&str> = query.split_whitespace().collect();
    let has = |phrase: &&String| {
        !crate::knowledge::has_spaces() && query.contains(phrase.as_str()) || phrase.split(' ').all(|word| own.contains(&word))
    };
    let phrases = everyday_of(slicer_language::position()).iter().flat_map(|(phrases, _)| phrases).filter(has);
    let longest = phrases.max_by_key(|phrase| (phrase.split(' ').count(), if crate::knowledge::has_spaces() { 0 } else { phrase.chars().count() }));
    longest.map(|phrase| everyday(phrase, plate_type)).unwrap_or_default()
}

impl Knowledge {
    pub fn rows(&self, query: &str, keys: &[&str], plate_type: &str) -> SettingRows {
        let mut places: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        let shown = |key: &str| fits_plate(key, plate_type) && !OWN_NOZZLES.iter().any(|end| key.ends_with(end));
        for (place, key) in keys.iter().enumerate().filter(|(_, key)| shown(key)) {
            places.entry((*key).to_owned()).or_default().push(place);
        }
        let is_empty = query.trim().is_empty();
        let mut order: Vec<String> = Vec::new();
        if is_empty {
            order.extend(keys.iter().map(|key| (*key).to_owned()));
        } else {
            let exact = everyday(query, plate_type);
            order.extend(if exact.is_empty() { loose_everyday(query, plate_type) } else { exact });
        }
        let mut seen = BTreeSet::new();
        order.retain(|key| places.contains_key(key) && seen.insert(key.clone()));
        let mut clear = order.len();
        if !is_empty {
            let known: Vec<String> = places.keys().cloned().collect();
            let words = plain(query.trim());
            let scored = self.search(query, known.iter());
            let exact = |key: &str| key == query.trim() || self.get(key).is_some_and(|known| plain(known.name) == words);
            if let Some((_, key)) = scored.first().filter(|(_, key)| exact(key)) {
                order.retain(|other| other != *key);
                order.insert(0, (*key).clone());
                clear = if seen.insert((*key).clone()) { clear + 1 } else { clear };
            }
            order.extend(scored.into_iter().map(|(_, key)| key.clone()).filter(|key| seen.insert(key.clone())));
            let contains = |key: &&String| {
                key.contains(&words.replace(' ', "_")) || self.get(key).is_some_and(|known| plain(known.name).contains(&words))
            };
            order.extend(known.iter().filter(contains).filter(|key| seen.insert((*key).clone())).cloned());
        }
        let rows = order.into_iter().map(|key| SettingRow { places: places.remove(&key).unwrap_or_default(), key });
        SettingRows { rows: rows.collect(), clear }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn four_rolls() -> Vec<String> {
        let knowledge = Knowledge::standard();
        let mut keys = Vec::new();
        for key in knowledge.keys() {
            let is_roll = knowledge.get(&key).is_some_and(|known| known.owner == crate::knowledge::Owner::Filament);
            keys.extend(std::iter::repeat_n(key, if is_roll { 4 } else { 1 }));
        }
        keys
    }

    fn clear(query: &str, plate_type: &str) -> Vec<String> {
        let keys = four_rolls();
        let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
        let found = Knowledge::standard().rows(query, &keys, plate_type);
        found.rows[..found.clear].iter().map(|row| row.key.clone()).collect()
    }

    #[test]
    fn temperature_gives_a_handful_of_rows_for_the_plate_in_use() {
        let keys = four_rolls();
        let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
        let found = Knowledge::standard().rows("temperatura", &keys, "Textured PEI Plate");
        let first: Vec<&str> = found.rows[..found.clear].iter().map(|row| row.key.as_str()).collect();
        assert_eq!(first, ["nozzle_temperature", "nozzle_temperature_initial_layer", "textured_plate_temp", "textured_plate_temp_initial_layer"]);
        assert!(found.rows[..found.clear].iter().all(|row| row.places.len() == 4));
        let unique: BTreeSet<&String> = found.rows.iter().map(|row| &row.key).collect();
        assert_eq!(unique.len(), found.rows.len());
        assert!(!unique.iter().any(|key| key.starts_with("cool_plate") || key.starts_with("eng_plate")));
        assert!(unique.contains(&"chamber_temperature".to_owned()));
    }

    #[test]
    fn words_of_the_shop_find_something() {
        let asked = |name: &str| {
            let lines = include_str!("../text/questions.toml").lines();
            let own = lines.filter_map(|line| line.split_once(" = ")).find(|(key, _)| *key == name).expect("a question");
            own.1.trim_matches('"').to_owned()
        };
        assert_eq!(clear(&asked("sticks"), "High Temp Plate")[..3], ["brim_type", "brim_width", "hot_plate_temp_initial_layer"]);
        assert_eq!(clear(&asked("ironing"), "Cool Plate")[0], "ironing_type");
        assert_eq!(clear(&asked("breaks"), "Cool Plate")[0], "wall_loops");
        assert_eq!(clear("brim_width", "Cool Plate"), ["brim_width"]);
        assert!(clear("zzzz", "Cool Plate").is_empty());
    }

    #[test]
    fn every_everyday_word_leads_to_known_settings() {
        let knowledge = Knowledge::standard();
        for key in (0..LANGUAGES.len()).flat_map(everyday_of).flat_map(|(_, keys)| keys) {
            let is_known = match key.strip_prefix('@') {
                Some(end) => PLATES.iter().all(|(_, prefix)| knowledge.get(&format!("{prefix}_{end}")).is_some()),
                None => knowledge.get(key).is_some(),
            };
            assert!(is_known, "{key}");
        }
    }

    #[test]
    fn without_a_question_every_setting_is_one_row() {
        let found = Knowledge::standard().rows(" ", &["b", "a", "b", "eng_plate_temp"], "Cool Plate");
        let row = |key: &str, places: &[usize]| SettingRow { key: key.into(), places: places.to_vec() };
        assert_eq!(found.rows, [row("b", &[0, 2]), row("a", &[1])]);
    }
}
