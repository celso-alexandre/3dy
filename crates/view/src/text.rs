use std::collections::HashMap;
use std::sync::LazyLock;

static TEXTS: LazyLock<HashMap<String, String>> = LazyLock::new(|| parse(include_str!("../text/pt-BR.toml")));

pub fn parse(source: &str) -> HashMap<String, String> {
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

pub fn text(key: &str) -> String {
    TEXTS.get(key).cloned().unwrap_or_else(|| key.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_escapes_and_placeholders() {
        let texts = parse("# note\n[a]\nkey = \"one \\\"two\\\"\"\n\n[b.c]\nkey = \"x {name}\"\n");
        assert_eq!((&*texts["a.key"], &*texts["b.c.key"]), ("one \"two\"", "x {name}"));
    }
}
