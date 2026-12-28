mod catalog;
mod number;
mod system;

use std::sync::atomic::{AtomicUsize, Ordering};

pub use catalog::{Catalog, filled, parse};
pub use number::{decimal, grouped, plain_number, read_grouped};
pub use system::{VARIABLE, of_system, told_by_the_system};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Plural {
    One,
    ZeroOrOne,
    Never,
    Czech,
    Polish,
    Eastern,
    Romanian,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Script {
    Common,
    Japanese,
    Korean,
    SimplifiedChinese,
    TraditionalChinese,
    Thai,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Language {
    pub code: &'static str,
    pub name: &'static str,
    pub script: Script,
    decimal: char,
    group: char,
    plural: Plural,
}

const fn language(code: &'static str, name: &'static str, marks: [char; 2], plural: Plural) -> Language {
    Language { code, name, script: Script::Common, decimal: marks[0], group: marks[1], plural }
}

const NARROW: char = '\u{a0}';

pub static LANGUAGES: [Language; catalog::COUNT] = [
    language("pt-BR", "Português (Brasil)", [',', '.'], Plural::One),
    language("en", "English", ['.', ','], Plural::One),
    language("es", "Español", [',', '.'], Plural::One),
    language("fr", "Français", [',', NARROW], Plural::ZeroOrOne),
    language("de", "Deutsch", [',', '.'], Plural::One),
    language("it", "Italiano", [',', '.'], Plural::One),
    language("nl", "Nederlands", [',', '.'], Plural::One),
    language("pl", "Polski", [',', NARROW], Plural::Polish),
    language("cs", "Čeština", [',', NARROW], Plural::Czech),
    language("hu", "Magyar", [',', NARROW], Plural::One),
    language("ro", "Română", [',', '.'], Plural::Romanian),
    language("sv", "Svenska", [',', NARROW], Plural::One),
    language("tr", "Türkçe", [',', '.'], Plural::One),
    language("ru", "Русский", [',', NARROW], Plural::Eastern),
    language("uk", "Українська", [',', NARROW], Plural::Eastern),
    language("el", "Ελληνικά", [',', '.'], Plural::One),
    language("ca", "Català", [',', '.'], Plural::One),
    language("id", "Bahasa Indonesia", [',', '.'], Plural::Never),
    language("vi", "Tiếng Việt", [',', '.'], Plural::Never),
    Language { script: Script::Japanese, ..language("ja", "日本語", ['.', ','], Plural::Never) },
    Language { script: Script::Korean, ..language("ko", "한국어", ['.', ','], Plural::Never) },
    Language { script: Script::SimplifiedChinese, ..language("zh-CN", "简体中文", ['.', ','], Plural::Never) },
    Language { script: Script::TraditionalChinese, ..language("zh-TW", "繁體中文", ['.', ','], Plural::Never) },
    Language { script: Script::Thai, ..language("th", "ไทย", ['.', ','], Plural::Never) },
];

pub const PORTUGUESE: usize = 0;
pub const ENGLISH: usize = 1;

static CURRENT: AtomicUsize = AtomicUsize::new(PORTUGUESE);

pub fn position() -> usize {
    CURRENT.load(Ordering::Relaxed).min(LANGUAGES.len() - 1)
}

pub fn current() -> &'static Language {
    &LANGUAGES[position()]
}

pub fn named(code: &str) -> Option<&'static Language> {
    LANGUAGES.iter().find(|language| language.code == code)
}

pub fn start(saved: Option<&str>) {
    let asked = std::env::var(VARIABLE).ok().and_then(|code| named(&code));
    choose(asked.or_else(|| named(saved?)).unwrap_or_else(of_system));
}

pub fn choose(language: &Language) {
    if let Some(position) = LANGUAGES.iter().position(|known| known.code == language.code) {
        CURRENT.store(position, Ordering::Relaxed);
    }
}

pub fn inside_a_sentence(name: &str) -> String {
    if current().code == "de" { name.to_owned() } else { name.to_lowercase() }
}

impl Language {
    pub fn form(&self, count: usize) -> &'static str {
        let (last, last_two) = (count % 10, count % 100);
        let is_few = (2..=4).contains(&last) && !(12..=14).contains(&last_two);
        match self.plural {
            Plural::One if count == 1 => "one",
            Plural::ZeroOrOne if count <= 1 => "one",
            Plural::Czech | Plural::Polish | Plural::Romanian if count == 1 => "one",
            Plural::Czech if (2..=4).contains(&count) => "few",
            Plural::Polish if is_few => "few",
            Plural::Eastern if last == 1 && last_two != 11 => "one",
            Plural::Eastern if is_few => "few",
            Plural::Romanian if count == 0 || (1..=19).contains(&last_two) => "few",
            _ => "many",
        }
    }

    pub fn forms(&self) -> &'static [&'static str] {
        match self.plural {
            Plural::One | Plural::ZeroOrOne => &["one", "many"],
            Plural::Never => &["many"],
            Plural::Czech | Plural::Polish | Plural::Eastern | Plural::Romanian => &["one", "few", "many"],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn forms(plural: Plural, counts: &[usize]) -> Vec<&'static str> {
        let language = language("x", "x", ['.', ','], plural);
        counts.iter().map(|count| language.form(*count)).collect()
    }

    #[test]
    fn every_family_counts_its_own_way() {
        assert_eq!(forms(Plural::One, &[0, 1, 2, 21]), ["many", "one", "many", "many"]);
        assert_eq!(forms(Plural::ZeroOrOne, &[0, 1, 2]), ["one", "one", "many"]);
        assert_eq!(forms(Plural::Never, &[0, 1, 2]), ["many"; 3]);
        assert_eq!(forms(Plural::Czech, &[1, 2, 4, 5, 22]), ["one", "few", "few", "many", "many"]);
        assert_eq!(forms(Plural::Polish, &[1, 3, 5, 12, 21, 22]), ["one", "few", "many", "many", "many", "few"]);
        assert_eq!(forms(Plural::Eastern, &[1, 3, 5, 11, 12, 21, 22]), ["one", "few", "many", "many", "many", "one", "few"]);
        assert_eq!(forms(Plural::Romanian, &[0, 1, 2, 19, 20, 101]), ["few", "one", "few", "few", "many", "few"]);
    }

    #[test]
    fn the_first_two_are_the_ones_the_code_names() {
        assert_eq!((LANGUAGES[PORTUGUESE].code, LANGUAGES[ENGLISH].code), ("pt-BR", "en"));
        assert_eq!(catalog::CODES.to_vec(), LANGUAGES.iter().map(|language| language.code).collect::<Vec<_>>());
    }
}
