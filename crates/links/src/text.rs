use slicer_language::Catalog;

static TEXTS: Catalog = slicer_language::catalog!();

pub fn text(key: &str) -> String {
    TEXTS.known(key).unwrap_or(key).to_owned()
}

pub fn fill(key: &str, values: &[(&str, &str)]) -> String {
    slicer_language::filled(&text(key), values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_has_every_text() {
        let problems = TEXTS.problems();
        assert!(problems.is_empty(), "{problems:#?}");
    }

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
                    assert!(TEXTS.known(word).is_some(), "{word}");
                    used += 1;
                }
            }
        }
        assert!(used > 30, "{used}");
    }
}
