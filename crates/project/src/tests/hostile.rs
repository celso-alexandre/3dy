use serde_json::{Value, json};

use super::edits::fixture;
use super::generate::document;
use super::random::Random;
use super::simulate::*;
use crate::parse::{ProjectError, parse};
use crate::{Carried, Notice};

#[test]
fn damaged_bytes_never_panic() {
    let mut applied = 0;
    for seed in 0..4000 {
        let mut random = Random::new(seed);
        let mut file = save(&document(&mut Random::new(seed % 40)), &Carried::default(), Tokens::PerCopy);
        for _ in 0..1 + random.below(4) {
            let place = random.below(file.json.len());
            match random.below(4) {
                0 => file.json.truncate(place.max(1)),
                1 => file.json[place] = random.next() as u8,
                2 => file.json[place] = *random.pick(b"0123456789\"[]{},:-"),
                _ => {
                    let end = (place + random.below(200)).min(file.json.len());
                    let piece = file.json[place..end].to_vec();
                    let target = random.below(file.json.len());
                    file.json.splice(target..target, piece);
                }
            }
        }
        applied += usize::from(!matches!(reopen(&file).notices.first(), Some(Notice::ProjectDamaged { .. })));
    }
    assert!(applied > 100, "{applied}");
}

fn leaves(value: &Value, path: String, found: &mut Vec<String>) {
    found.push(path.clone());
    match value {
        Value::Object(fields) => fields.iter().for_each(|(name, value)| {
            leaves(value, format!("{path}/{}", name.replace('~', "~0").replace('/', "~1")), found);
        }),
        Value::Array(items) => {
            items.iter().enumerate().for_each(|(index, value)| leaves(value, format!("{path}/{index}"), found));
        }
        _ => {}
    }
}

#[test]
fn well_formed_but_wrong_values_never_panic() {
    let mut accepted = 0;
    for seed in 0..6000 {
        let mut random = Random::new(seed);
        let mut file = save(&document(&mut Random::new(seed % 40)), &Carried::default(), Tokens::PerCopy);
        let mut value: Value = serde_json::from_slice(&file.json).unwrap();
        for _ in 0..1 + random.below(3) {
            let mut paths = Vec::new();
            leaves(&value, String::new(), &mut paths);
            let source = value.pointer(random.pick(&paths)).cloned().unwrap_or(Value::Null);
            let replacement = match random.below(8) {
                0 => json!(null),
                1 => json!(255),
                2 => json!(-1),
                3 => json!(""),
                4 => json!([]),
                5 => json!("4*999999999"),
                _ => source,
            };
            if let Some(place) = value.pointer_mut(random.pick(&paths)) {
                *place = replacement;
            }
        }
        file.json = serde_json::to_vec(&value).unwrap();
        let result = reopen(&file);
        let damaged = result.notices.iter().any(|notice| matches!(notice, Notice::ProjectDamaged { .. }));
        accepted += usize::from(!damaged);
        let saved = save_again(&result);
        assert!(saved, "seed {seed}");
    }
    assert!(accepted > 500, "{accepted}");
}

fn save_again(result: &crate::Reconciled) -> bool {
    let written = crate::write(&result.document, &Default::default(), &result.carried);
    matches!(parse(&written), Ok(_) | Err(ProjectError::Newer { .. }))
}

#[test]
fn limits_are_enforced_before_parsing() {
    let deep = [vec![b'['; 1_000_000], vec![b']'; 1_000_000]].concat();
    assert_eq!(parse(&deep).err(), Some(ProjectError::TooLarge("depth")));
    let wide = [b"[".to_vec(), b"0,".repeat(5_000_000), b"0]".to_vec()].concat();
    assert_eq!(parse(&wide).err(), Some(ProjectError::TooLarge("values")));
    assert_eq!(parse(&vec![b' '; (64 << 20) + 1]).err(), Some(ProjectError::TooLarge("bytes")));
    assert_eq!(parse(b"{}").err(), Some(ProjectError::WrongFormat));
    assert_eq!(parse(b"\xFF").err(), Some(ProjectError::NotJson));
}

#[test]
fn loose_types_and_broken_references_are_refused() {
    let good: Value = serde_json::from_slice(&save(&fixture(), &Carried::default(), Tokens::PerCopy).json).unwrap();
    for (path, value) in [
        ("/version/major", json!(0)),
        ("/version/major", json!("1")),
        ("/plates/0/settings/process/changes/layer_height", json!(0.2)),
        ("/plates/0/settings/process/profile", json!("sha256:00")),
        ("/plates/0/settings/palette/0/color", json!("#12")),
        ("/plates/0/settings/palette/0/feeder_place", json!(300)),
        ("/plates/0/id", json!("plate-1")),
        ("/plates/0/id", json!("")),
        ("/plates/0/placements/0/object", json!("nobody")),
        ("/document_id", json!("a\nb")),
    ] {
        let mut value_with_error = good.clone();
        *value_with_error.pointer_mut(path).unwrap() = value;
        let bytes = serde_json::to_vec(&value_with_error).unwrap();
        assert!(matches!(parse(&bytes), Err(ProjectError::Invalid(_))), "{path}");
    }
}

#[test]
fn an_edited_profile_gets_its_true_identifier() {
    let mut file = save(&fixture(), &Carried::default(), Tokens::PerCopy);
    let mut value: Value = serde_json::from_slice(&file.json).unwrap();
    let process = value["plates"][0]["settings"]["process"]["profile"].as_str().unwrap().to_owned();
    value["profiles"][&process]["values"]["wall_loops"] = json!("99");
    file.json = serde_json::to_vec(&value).unwrap();
    let result = reopen(&file);
    let Some(Notice::ProfileRepaired { claimed, actual }) = result.notices.first() else { panic!() };
    assert_eq!(claimed.0, process);
    assert_eq!(result.document.plates[0].settings.process.profile, *actual);
    assert!(result.document.profiles.contains_key(actual) && !result.document.profiles.contains_key(claimed));
}
