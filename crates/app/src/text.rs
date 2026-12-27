use slicer_language::Catalog;

static TEXTS: Catalog = slicer_language::catalog!();

pub fn text(key: &str) -> &'static str {
    match TEXTS.known(key) {
        Some(text) => text,
        None => {
            eprintln!("missing text {key}");
            "?"
        }
    }
}

pub fn fill(key: &str, values: &[(&str, &str)]) -> String {
    slicer_language::filled(text(key), values)
}

pub fn count(key: &str, count: usize) -> String {
    fill(&TEXTS.count_key(key, count), &[("count", &count.to_string())])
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
    fn every_language_has_every_text() {
        let problems = TEXTS.problems();
        assert!(problems.is_empty(), "{problems:#?}");
    }

    #[test]
    fn every_key_in_the_code_has_a_text() {
        let missing: Vec<String> = keys_used(&sources()).into_iter().filter(|key| TEXTS.known(key).is_none() && slicer_links::text::text(key) == *key).collect();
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
