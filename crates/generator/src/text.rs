use std::collections::HashMap;
use std::sync::OnceLock;

use slicer_language::{Catalog, parse};

static TEXTS: Catalog = slicer_language::catalog!();
const OUTSIDE_NAMES: &str = include_str!("../text/outside.toml");

pub(crate) fn outside(key: &str) -> Vec<&'static str> {
    static NAMES: OnceLock<HashMap<String, String>> = OnceLock::new();
    let names = NAMES.get_or_init(|| parse(OUTSIDE_NAMES)).get(key);
    names.map_or_else(Vec::new, |names| names.split(':').collect())
}

pub(crate) fn fill(key: &str, values: &[(&str, String)]) -> String {
    slicer_language::filled(TEXTS.known(key).unwrap_or(key), values)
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
