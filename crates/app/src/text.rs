use std::collections::HashMap;
use std::sync::OnceLock;

const PORTUGUESE: &str = include_str!("../text/pt-BR.toml");

fn texts() -> &'static HashMap<String, String> {
    static TEXTS: OnceLock<HashMap<String, String>> = OnceLock::new();
    TEXTS.get_or_init(|| slicer_view::text::parse(PORTUGUESE))
}

pub fn text(key: &str) -> &'static str {
    match texts().get(key) {
        Some(text) => text,
        None => {
            eprintln!("missing text {key}");
            "?"
        }
    }
}

pub fn fill(key: &str, values: &[(&str, &str)]) -> String {
    values.iter().fold(text(key).to_owned(), |text, (name, value)| text.replace(&format!("{{{name}}}"), value))
}

pub fn count(key: &str, count: usize) -> String {
    let form = if count == 1 { "one" } else { "many" };
    fill(&format!("{key}.{form}"), &[("count", &count.to_string())])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn sources() -> String {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        let files = std::fs::read_dir(folder).expect("the source folder").flatten().filter(|file| file.path().is_file());
        files.map(|file| std::fs::read_to_string(file.path()).expect("a source file")).collect()
    }

    fn keys_used(source: &str) -> BTreeSet<String> {
        let mut keys = BTreeSet::new();
        for (call, forms) in [("text(\"", &[""][..]), ("fill(\"", &[""]), ("count(\"", &[".one", ".many"]), ("key(\"", &[""])] {
            for (position, _) in source.match_indices(call) {
                let key = source[position + call.len()..].split('"').next().unwrap_or_default();
                if key.contains('.') && !key.contains('{') {
                    keys.extend(forms.iter().map(|form| format!("{key}{form}")));
                }
            }
        }
        keys
    }

    #[test]
    fn every_key_in_the_code_has_a_text() {
        let missing: Vec<String> = keys_used(&sources()).into_iter().filter(|key| !texts().contains_key(key) && slicer_links::text::text(key) == *key).collect();
        assert!(missing.is_empty(), "{missing:?}");
    }

    #[test]
    fn portuguese_stays_out_of_the_code() {
        let source = sources();
        let accents = "áàâãéêíóôõúçÁÀÂÃÉÊÍÓÔÕÚÇ";
        let lines: Vec<&str> = source.lines().filter(|line| line.chars().any(|c| accents.contains(c)) && !line.contains("let accents")).collect();
        assert!(lines.is_empty(), "{lines:#?}");
    }
}
