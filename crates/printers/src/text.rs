use std::collections::HashMap;
use std::sync::LazyLock;

static TEXTS: LazyLock<HashMap<String, String>> = LazyLock::new(|| parse(include_str!("../text/pt-BR.toml")));

fn parse(source: &str) -> HashMap<String, String> {
    let mut section = String::new();
    let mut texts = HashMap::new();
    for line in source.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|line| line.strip_suffix(']')) {
            section = format!("{name}.");
        } else if let Some((key, value)) = line.split_once(" = ") {
            let value = value.trim().trim_matches('"');
            texts.insert(format!("{section}{key}"), value.to_owned());
        }
    }
    texts
}

pub(crate) fn text(key: &str) -> String {
    TEXTS.get(key).cloned().unwrap_or_else(|| key.to_owned())
}

pub(crate) fn fill(key: &str, values: &[(&str, &str)]) -> String {
    values.iter().fold(text(key), |text, (name, value)| text.replace(&format!("{{{name}}}"), value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_reason_has_words() {
        let source = include_str!("model.rs");
        let keys = source.lines().filter_map(|line| line.trim().strip_prefix("Self::")?.split_once("=> \"")).map(|(_, key)| key.trim_end_matches("\","));
        let keys: Vec<&str> = keys.collect();
        assert!(keys.len() > 40);
        for key in &keys {
            assert!(TEXTS.contains_key(&format!("reason.{key}")), "{key}");
        }
        assert_eq!(TEXTS.keys().filter(|key| key.starts_with("reason.")).count(), keys.len());
    }
}
