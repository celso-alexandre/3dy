use std::fmt::Display;

use slicer_language::Catalog;

static TEXTS: Catalog = slicer_language::catalog!();

pub fn fill(key: &str, values: &[(&str, &dyn Display)]) -> String {
    let Some(text) = TEXTS.known(key) else { return key.to_owned() };
    values.iter().fold(text.to_owned(), |text, (name, value)| text.replace(&format!("{{{name}}}"), &value.to_string()))
}

macro_rules! say {
    ($key:literal $(, $name:ident = $value:expr)* $(,)?) => {
        $crate::text::fill($key, &[$((stringify!($name), &$value as &dyn std::fmt::Display)),*])
    };
}

macro_rules! fail {
    ($key:literal $(, $name:ident = $value:expr)* $(,)?) => {
        $crate::answer::Answer::failure(
            $key,
            $crate::text::fill(concat!("error.", $key), &[$((stringify!($name), &$value as &dyn std::fmt::Display)),*]),
        )
    };
}

pub(crate) use {fail, say};

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use super::*;

    fn placeholders(text: &str) -> BTreeSet<String> {
        text.split('{').skip(1).filter_map(|rest| Some(rest.split_once('}')?.0.to_owned())).collect()
    }

    fn arguments(call: &str) -> &str {
        let mut depth = 0;
        for (position, letter) in call.char_indices() {
            match letter {
                '(' | '[' | '{' => depth += 1,
                ')' if depth == 0 => return &call[..position],
                ')' | ']' | '}' => depth -= 1,
                _ => {}
            }
        }
        call
    }

    fn names(arguments: &str) -> BTreeSet<String> {
        let mut depth = 0;
        let mut pieces = vec![String::new()];
        for letter in arguments.chars() {
            match letter {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                ',' if depth == 0 => {
                    pieces.push(String::new());
                    continue;
                }
                _ => {}
            }
            if let Some(piece) = pieces.last_mut() {
                piece.push(letter);
            }
        }
        pieces.iter().skip(1).filter_map(|piece| Some(piece.split_once(" = ")?.0.trim().to_owned())).collect()
    }

    fn uses(folder: &Path, found: &mut Vec<(String, BTreeSet<String>)>) {
        for entry in std::fs::read_dir(folder).expect("folder").flatten() {
            let path = entry.path();
            if path.is_dir() {
                uses(&path, found);
                continue;
            }
            if path.ends_with("text.rs") {
                continue;
            }
            let source = std::fs::read_to_string(&path).expect("source");
            for (call, section) in [("say!(", ""), ("fail!(", "error.")] {
                for (position, _) in source.match_indices(call) {
                    let body = arguments(&source[position + call.len()..]);
                    let key = body.split('"').nth(1).expect("a literal key");
                    found.push((format!("{section}{key}"), names(body)));
                }
            }
        }
    }

    #[test]
    fn every_language_has_every_text() {
        let problems = TEXTS.problems();
        assert!(problems.is_empty(), "{problems:#?}");
    }

    #[test]
    fn every_key_exists_with_its_placeholders_and_none_is_left_over() {
        let mut found = Vec::new();
        uses(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut found);
        assert!(found.len() > 50);
        for (key, names) in &found {
            let text = TEXTS.known(key).unwrap_or_else(|| panic!("{key} has no text"));
            assert_eq!(placeholders(text), *names, "{key}");
        }
        let used: BTreeSet<&str> = found.iter().map(|(key, _)| key.as_str()).collect();
        let unused: Vec<&str> = TEXTS.keys().filter(|key| !used.contains(key)).collect();
        assert!(unused.is_empty(), "{unused:?}");
    }

    #[test]
    fn placeholders_are_filled() {
        assert_eq!(fill("missing.key", &[]), "missing.key");
        assert!(!fill("stage.waiting", &[("seconds", &4)]).contains('{'));
    }
}
