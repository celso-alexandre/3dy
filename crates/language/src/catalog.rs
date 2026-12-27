use std::collections::HashMap;
use std::sync::OnceLock;

use crate::{ENGLISH, current, position};

macro_rules! languages {
    ($($code:literal),* $(,)?) => {
        pub const CODES: &[&str] = &[$($code),*];
        pub const COUNT: usize = CODES.len();

        #[macro_export]
        macro_rules! catalog {
            () => {
                $crate::Catalog::new($crate::every_language!("text/", ".toml"))
            };
        }

        #[macro_export]
        macro_rules! every_language {
            ($start:literal, $end:literal) => {
                [$(include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/", $start, $code, $end))),*]
            };
        }
    };
}

languages!("pt-BR", "en", "es", "fr", "de", "it", "nl", "pl", "cs", "hu", "ro", "sv", "tr", "ru", "uk", "el", "ca", "id", "vi", "ja", "ko", "zh-CN", "zh-TW", "th");

type Texts = HashMap<String, String>;

pub struct Catalog {
    sources: [&'static str; COUNT],
    read: [OnceLock<Texts>; COUNT],
}

pub fn parse(source: &str) -> Texts {
    let mut section = String::new();
    let mut texts = HashMap::new();
    for line in source.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#')) {
        if let Some(name) = line.strip_prefix('[').and_then(|line| line.strip_suffix(']')) {
            section = format!("{name}.");
        } else if let Some((key, value)) = line.split_once(" = ") {
            let value = value.trim();
            let value = value.strip_prefix('"').and_then(|value| value.strip_suffix('"')).unwrap_or(value);
            texts.insert(format!("{section}{key}"), value.replace("\\n", "\n").replace("\\\"", "\""));
        }
    }
    texts
}

fn placeholders(text: &str) -> Vec<&str> {
    let mut found: Vec<&str> = text.split('{').skip(1).filter_map(|rest| Some(rest.split_once('}')?.0)).collect();
    found.sort_unstable();
    found.dedup();
    found
}

impl Catalog {
    pub const fn new(sources: [&'static str; COUNT]) -> Self {
        Self { sources, read: [const { OnceLock::new() }; COUNT] }
    }

    fn of(&self, position: usize) -> &Texts {
        self.read[position].get_or_init(|| parse(self.sources[position]))
    }

    pub fn known(&self, key: &str) -> Option<&str> {
        self.of(position()).get(key).or_else(|| self.of(ENGLISH).get(key)).map(String::as_str)
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.of(ENGLISH).keys().map(String::as_str)
    }

    pub fn fill<T: AsRef<str>>(&self, key: &str, values: &[(&str, T)]) -> Option<String> {
        self.known(key).map(|text| filled(text, values))
    }

    pub fn count_key(&self, key: &str, count: usize) -> String {
        let own = format!("{key}.{}", current().form(count));
        if self.of(position()).contains_key(&own) { own } else { format!("{key}.many") }
    }

    pub fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        let model = self.of(ENGLISH);
        for (position, language) in crate::LANGUAGES.iter().enumerate() {
            let own = self.of(position);
            let mut wanted: HashMap<String, Vec<&str>> = HashMap::new();
            for (key, text) in model {
                match key.strip_suffix(".many") {
                    Some(stem) => wanted.extend(language.forms().iter().map(|form| (format!("{stem}.{form}"), placeholders(text)))),
                    None if key.strip_suffix(".one").is_some_and(|stem| model.contains_key(&format!("{stem}.many"))) => {}
                    None => {
                        wanted.insert(key.clone(), placeholders(text));
                    }
                }
            }
            for (key, names) in &wanted {
                match own.get(key) {
                    None => problems.push(format!("{}: {key} is missing", language.code)),
                    Some(text) if text.is_empty() => problems.push(format!("{}: {key} is empty", language.code)),
                    Some(text) if placeholders(text) != *names && !is_fewer(key, &placeholders(text), names) => {
                        problems.push(format!("{}: {key} has {:?}, not {names:?}", language.code, placeholders(text)));
                    }
                    Some(_) => {}
                }
            }
            problems.extend(own.keys().filter(|key| !wanted.contains_key(*key)).map(|key| format!("{}: {key} is not used", language.code)));
        }
        problems.sort();
        problems
    }
}

fn is_fewer(key: &str, own: &[&str], names: &[&str]) -> bool {
    key.ends_with(".one") && own.iter().all(|name| names.contains(name)) && names.iter().all(|name| own.contains(name) || *name == "count")
}

pub fn filled<T: AsRef<str>>(text: &str, values: &[(&str, T)]) -> String {
    values.iter().fold(text.to_owned(), |text, (name, value)| text.replace(&format!("{{{name}}}"), value.as_ref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_escapes_and_notes() {
        let texts = parse("# note\n[a]\nkey = \"one \\\"two\\\"\\nthree\"\n\n[b.c]\nkey = \"x {name}\"\n");
        assert_eq!((&*texts["a.key"], &*texts["b.c.key"]), ("one \"two\"\nthree", "x {name}"));
        assert_eq!(filled("x {name}", &[("name", "y")]), "x y");
    }
}
