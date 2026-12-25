use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

static SOURCE: &str = include_str!("../text/settings.pt-BR.tsv");
static STANDARD: LazyLock<Knowledge> = LazyLock::new(|| Knowledge::parse(SOURCE));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    Printer,
    Process,
    Filament,
}

#[derive(Clone, Debug, PartialEq)]
pub struct KnownSetting {
    pub key: &'static str,
    pub owner: Owner,
    pub kind: &'static str,
    pub name: &'static str,
    pub english: &'static str,
    pub category: &'static str,
    pub unit: &'static str,
    pub least: Option<f64>,
    pub most: Option<f64>,
    pub options: Vec<(&'static str, &'static str)>,
    pub fits_pieces: bool,
}

#[derive(Debug, Default)]
pub struct Knowledge {
    settings: BTreeMap<&'static str, KnownSetting>,
}

impl KnownSetting {
    fn parse(line: &'static str) -> Option<Self> {
        let fields: Vec<&'static str> = line.split('\t').collect();
        let [key, owner, kind, name, english, category, unit, least, most, options, pieces] = fields[..] else {
            return None;
        };
        let owner = match owner {
            "M" => Owner::Printer,
            "F" => Owner::Filament,
            _ => Owner::Process,
        };
        Some(Self {
            key,
            owner,
            kind,
            name,
            english,
            category,
            unit,
            least: least.parse().ok(),
            most: most.parse().ok(),
            options: options.split('|').filter_map(|option| option.split_once('=')).collect(),
            fits_pieces: pieces == "o",
        })
    }

    pub fn is_list(&self) -> bool {
        matches!(
            self.kind,
            "Floats" | "Ints" | "Strings" | "Bools" | "Percents" | "FloatsOrPercents" | "Enums" | "Points"
        )
    }

    pub fn is_switch(&self) -> bool {
        self.kind.starts_with("Bool")
    }

    pub fn is_number(&self) -> bool {
        self.kind.starts_with("Float") || self.kind.starts_with("Int") || self.kind.starts_with("Percent")
    }

    pub fn allows_percent(&self) -> bool {
        self.kind.contains("Percent")
    }

    pub fn accepts(&self, text: &str) -> bool {
        if self.is_switch() {
            return matches!(text, "0" | "1");
        }
        if !self.options.is_empty() {
            return self.options.iter().any(|(option, _)| *option == text);
        }
        if !self.is_number() || text == "nil" {
            return !text.chars().any(char::is_control) || self.kind.starts_with("String");
        }
        let is_percent = text.ends_with('%');
        let Ok(number) = text.trim_end_matches('%').parse::<f64>() else { return false };
        let in_range = self.least.is_none_or(|least| number >= least) && self.most.is_none_or(|most| number <= most);
        number.is_finite() && (!is_percent || self.allows_percent()) && (in_range || is_percent)
    }
}

pub fn plain(text: &str) -> String {
    let letters = text.chars().flat_map(char::to_lowercase).map(|letter| match letter {
        'á' | 'à' | 'â' | 'ã' => 'a',
        'é' | 'ê' => 'e',
        'í' => 'i',
        'ó' | 'ô' | 'õ' => 'o',
        'ú' | 'ü' => 'u',
        'ç' => 'c',
        '_' | '-' | '/' => ' ',
        other => other,
    });
    letters.collect()
}

impl Knowledge {
    fn parse(source: &'static str) -> Self {
        let settings = source.lines().filter_map(KnownSetting::parse).map(|setting| (setting.key, setting)).collect();
        Self { settings }
    }

    pub fn standard() -> &'static Self {
        &STANDARD
    }

    pub fn get(&self, key: &str) -> Option<&KnownSetting> {
        self.settings.get(key)
    }

    pub fn keys(&self) -> BTreeSet<String> {
        self.settings.keys().map(|key| (*key).to_owned()).collect()
    }

    pub fn search<'a>(&self, query: &str, keys: impl Iterator<Item = &'a String>) -> Vec<(usize, &'a String)> {
        let query = plain(query.trim());
        let words: Vec<&str> = query.split_whitespace().filter(|word| word.len() > 1).collect();
        if words.is_empty() {
            return Vec::new();
        }
        let mut found: Vec<(usize, &String)> = keys
            .filter_map(|key| {
                let known = self.get(key);
                let names = known.map(|known| (plain(known.name), plain(known.english), plain(known.category)));
                let (name, english, category) = names.unwrap_or_default();
                let own = plain(key);
                if own == query || name == query || english == query {
                    return Some((1000, key));
                }
                let score = |word: &&str| {
                    let starts = |text: &str| text.split_whitespace().any(|other| other.starts_with(stem(word)));
                    let points = [(starts(&name), 5), (starts(&own), 4), (starts(&english), 4), (starts(&category), 2)];
                    points.iter().filter(|(fits, _)| *fits).map(|(_, points)| points).max().copied().unwrap_or(0)
                };
                let scores: Vec<usize> = words.iter().map(score).collect();
                let hits = scores.iter().filter(|score| **score > 0).count();
                let total: usize = scores.iter().sum();
                (hits * 2 > words.len()).then(|| (hits * 100 + total * 4 - key.len().min(40) / 8, key))
            })
            .collect();
        found.sort_by_key(|(score, key)| (std::cmp::Reverse(*score), *key));
        found.dedup_by_key(|(_, key)| *key);
        found
    }
}

fn stem(word: &str) -> &str {
    let end = word.len().saturating_sub(if word.len() > 5 { 2 } else { usize::from(word.len() > 4) });
    word.get(..end).unwrap_or(word)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_found_by_key_and_by_words_in_both_languages() {
        let knowledge = Knowledge::standard();
        let keys: Vec<String> = knowledge.keys().into_iter().collect();
        assert!(keys.len() > 700);
        let first = |query: &str| knowledge.search(query, keys.iter()).first().map(|(_, key)| key.as_str());
        assert_eq!(first("brim_width"), Some("brim_width"));
        assert_eq!(first("wall loops"), Some("wall_loops"));
        assert_eq!(first(&knowledge.get("layer_height").expect("known").name.to_uppercase()), Some("layer_height"));
        assert_eq!(first(knowledge.get("brim_width").expect("known").name), Some("brim_width"));
        assert_eq!(first(""), None);
        assert_eq!(first("zzzz qqqq"), None);
        let brims = knowledge.search("brim", keys.iter());
        assert!(brims.iter().take(5).all(|(_, key)| key.contains("brim")), "{brims:?}");
    }

    #[test]
    fn the_table_has_ranges_and_options() {
        let knowledge = Knowledge::standard();
        let brim = knowledge.get("brim_type").expect("known");
        assert!(brim.options.iter().any(|(value, _)| *value == "outer_only"));
        assert_eq!(knowledge.get("brim_width").and_then(|known| known.most), Some(100.0));
        assert!(knowledge.get("nozzle_temperature").is_some_and(KnownSetting::is_list));
    }
}
