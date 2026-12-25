use std::collections::HashMap;
use std::sync::OnceLock;

const PORTUGUESE: &str = include_str!("../text/pt-BR.toml");

fn texts() -> &'static HashMap<String, String> {
    static TEXTS: OnceLock<HashMap<String, String>> = OnceLock::new();
    TEXTS.get_or_init(|| {
        let mut section = String::new();
        let mut texts = HashMap::new();
        for line in PORTUGUESE.lines().map(str::trim) {
            if let Some(name) = line.strip_prefix('[').and_then(|line| line.strip_suffix(']')) {
                section = format!("{name}.");
            } else if let Some((key, value)) = line.split_once(" = ") {
                texts.insert(format!("{section}{key}"), value.trim().trim_matches('"').to_owned());
            }
        }
        texts
    })
}

pub(crate) fn text(key: &str) -> &'static str {
    texts().get(key).map_or("?", String::as_str)
}

pub(crate) fn fill(key: &str, values: &[(&str, &str)]) -> String {
    values.iter().fold(text(key).to_owned(), |text, (name, value)| text.replace(&format!("{{{name}}}"), value))
}
