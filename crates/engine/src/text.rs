use std::collections::HashMap;
use std::sync::OnceLock;

use slicer_language::{Catalog, parse};

static TEXTS: Catalog = slicer_language::catalog!();
const OUTSIDE_NAMES: &str = include_str!("../text/outside.toml");

pub(crate) fn outside(key: &str) -> &'static str {
    static NAMES: OnceLock<HashMap<String, String>> = OnceLock::new();
    NAMES.get_or_init(|| parse(OUTSIDE_NAMES)).get(key).map_or("", String::as_str)
}

pub(crate) fn known(key: &str) -> Option<&'static str> {
    TEXTS.known(key)
}

pub(crate) fn fill(key: &str, values: &[(&str, String)]) -> String {
    slicer_language::filled(known(key).unwrap_or("?"), values)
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
