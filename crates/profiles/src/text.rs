use slicer_language::Catalog;

static TEXTS: Catalog = slicer_language::catalog!();

pub(crate) fn text(key: &str) -> &'static str {
    TEXTS.known(key).unwrap_or("?")
}

pub(crate) fn fill(key: &str, values: &[(&str, &str)]) -> String {
    slicer_language::filled(text(key), values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_has_every_text() {
        let problems = TEXTS.problems();
        assert!(problems.is_empty(), "{problems:#?}");
    }
}
