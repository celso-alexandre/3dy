use slicer_language::Catalog;

static TEXTS: Catalog = slicer_language::catalog!();

pub fn text(key: &str) -> String {
    TEXTS.known(key).unwrap_or(key).to_owned()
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
