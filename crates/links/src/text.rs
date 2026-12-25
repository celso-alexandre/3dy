use std::collections::HashMap;
use std::sync::LazyLock;

static TEXTS: LazyLock<HashMap<String, String>> =
    LazyLock::new(|| parse(include_str!("../text/pt-BR.toml")));

fn parse(source: &str) -> HashMap<String, String> {
    let mut section = String::new();
    let mut texts = HashMap::new();
    for line in source.lines().map(str::trim) {
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|line| line.strip_suffix(']'))
        {
            section = format!("{name}.");
        } else if let Some((key, value)) = line.split_once(" = ") {
            let value = value.trim();
            let value = value
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
                .unwrap_or(value);
            texts.insert(format!("{section}{key}"), value.replace("\\\"", "\""));
        }
    }
    texts
}

pub fn text(key: &str) -> String {
    TEXTS.get(key).cloned().unwrap_or_else(|| key.to_owned())
}

pub fn fill(key: &str, values: &[(&str, &str)]) -> String {
    values.iter().fold(text(key), |text, (name, value)| {
        text.replace(&format!("{{{name}}}"), value)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_in_the_code_has_text() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        let mut used = 0;
        for entry in std::fs::read_dir(folder).unwrap() {
            let source = std::fs::read_to_string(entry.unwrap().path()).unwrap();
            for word in source.split('"').skip(1).step_by(2) {
                let is_key = [
                    "menu.",
                    "download.",
                    "refusal.",
                    "failure.",
                    "handler.",
                    "credit.",
                    "selling.",
                ]
                .iter()
                .any(|start| word.starts_with(start) && word.len() > start.len());
                if is_key
                    && word
                        .bytes()
                        .all(|letter| letter.is_ascii_lowercase() || b"._".contains(&letter))
                {
                    assert!(TEXTS.contains_key(word), "{word}");
                    used += 1;
                }
            }
        }
        assert!(used > 30, "{used}");
    }
}
