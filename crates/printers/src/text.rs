use slicer_language::Catalog;

static TEXTS: Catalog = slicer_language::catalog!();

pub(crate) fn text(key: &str) -> String {
    TEXTS.known(key).unwrap_or(key).to_owned()
}

pub(crate) fn fill(key: &str, values: &[(&str, &str)]) -> String {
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
    fn every_reason_has_words() {
        let source = include_str!("model.rs");
        let keys = source.lines().filter_map(|line| line.trim().strip_prefix("Self::")?.split_once("=> \"")).map(|(_, key)| key.trim_end_matches("\","));
        let keys: Vec<&str> = keys.collect();
        assert!(keys.len() > 40);
        for key in &keys {
            assert!(TEXTS.known(&format!("reason.{key}")).is_some(), "{key}");
        }
        assert_eq!(TEXTS.keys().filter(|key| key.starts_with("reason.")).count(), keys.len());
    }
}
