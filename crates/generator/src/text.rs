use std::collections::HashMap;
use std::sync::OnceLock;

const PORTUGUESE: &str = include_str!("../text/pt-BR.toml");
const OUTSIDE_NAMES: &str = include_str!("../text/outside.toml");

fn parse(source: &str) -> HashMap<String, String> {
    let mut section = String::new();
    let mut texts = HashMap::new();
    for line in source.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|line| line.strip_suffix(']')) {
            section = format!("{name}.");
        } else if let Some((key, value)) = line.split_once(" = ") {
            texts.insert(format!("{section}{key}"), value.trim().trim_matches('"').to_owned());
        }
    }
    texts
}

pub(crate) fn outside(key: &str) -> Vec<&'static str> {
    static NAMES: OnceLock<HashMap<String, String>> = OnceLock::new();
    let names = NAMES.get_or_init(|| parse(OUTSIDE_NAMES)).get(key);
    names.map_or_else(Vec::new, |names| names.split(':').collect())
}

pub(crate) fn fill(key: &str, values: &[(&str, String)]) -> String {
    static TEXTS: OnceLock<HashMap<String, String>> = OnceLock::new();
    let text = TEXTS.get_or_init(|| parse(PORTUGUESE)).get(key).cloned().unwrap_or_else(|| key.to_owned());
    values.iter().fold(text, |text, (name, value)| text.replace(&format!("{{{name}}}"), value))
}
