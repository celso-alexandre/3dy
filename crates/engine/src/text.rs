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

fn texts() -> &'static HashMap<String, String> {
    static TEXTS: OnceLock<HashMap<String, String>> = OnceLock::new();
    TEXTS.get_or_init(|| parse(PORTUGUESE))
}

pub(crate) fn outside(key: &str) -> &'static str {
    static NAMES: OnceLock<HashMap<String, String>> = OnceLock::new();
    NAMES.get_or_init(|| parse(OUTSIDE_NAMES)).get(key).map_or("", String::as_str)
}

pub(crate) fn known(key: &str) -> Option<&'static str> {
    texts().get(key).map(String::as_str)
}

pub(crate) fn fill(key: &str, values: &[(&str, String)]) -> String {
    let text = known(key).unwrap_or("?").to_owned();
    values.iter().fold(text, |text, (name, value)| text.replace(&format!("{{{name}}}"), value))
}
