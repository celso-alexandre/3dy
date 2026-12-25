use serde_json::{Value, json};

use crate::answer::Answer;
use crate::catalog::catalog;
use crate::text::fail;

const DEEPEST: usize = 12;

struct Mismatch {
    place: String,
    reason: &'static str,
    allowed: Value,
}

fn mismatch(place: &str, reason: &'static str, allowed: Value) -> Result<(), Mismatch> {
    Err(Mismatch { place: place.to_owned(), reason, allowed })
}

fn is_kind(value: &Value, kind: &str) -> bool {
    match kind {
        "string" => value.is_string(),
        "number" => value.as_f64().is_some_and(f64::is_finite),
        "integer" => value.is_i64() || value.is_u64(),
        "boolean" => value.is_boolean(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        "null" => value.is_null(),
        _ => false,
    }
}

fn shorten(text: &str) -> String {
    text.chars().take(60).collect()
}

fn matches(value: &Value, schema: &Value, place: &str, depth: usize) -> Result<(), Mismatch> {
    if depth > DEEPEST {
        return mismatch(place, "nested too deeply", Value::Null);
    }
    if let Some(choices) = schema.get("oneOf").and_then(Value::as_array) {
        return matches_one(value, choices, place, depth);
    }
    if let Some(expected) = schema.get("const") {
        return if value == expected { Ok(()) } else { mismatch(place, "another value is expected", expected.clone()) };
    }
    if let Some(allowed) = schema.get("enum").and_then(Value::as_array)
        && !allowed.contains(value)
    {
        return mismatch(place, "not one of the allowed values", json!(allowed));
    }
    let kinds: Vec<&str> = match schema.get("type") {
        Some(Value::String(kind)) => vec![kind],
        Some(Value::Array(kinds)) => kinds.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    if !kinds.is_empty() && !kinds.iter().any(|kind| is_kind(value, kind)) {
        return mismatch(place, "wrong type", json!(kinds));
    }
    if let Some(number) = value.as_f64() {
        let bound = |name: &str| schema.get(name).and_then(Value::as_f64);
        let least = bound("minimum").filter(|least| number < *least);
        if let Some(bound) = least.or_else(|| bound("maximum").filter(|most| number > *most)) {
            return mismatch(place, "outside the allowed range", json!(bound));
        }
    }
    if let Some(items) = value.as_array() {
        let bound = |name: &str| schema.get(name).and_then(Value::as_u64).map(|bound| bound as usize);
        let too_few = bound("minItems").is_some_and(|least| items.len() < least);
        if too_few || bound("maxItems").is_some_and(|most| items.len() > most) {
            return mismatch(place, "wrong number of items", json!([schema.get("minItems"), schema.get("maxItems")]));
        }
        if let Some(schema) = schema.get("items") {
            for (index, item) in items.iter().enumerate() {
                matches(item, schema, &format!("{place}[{index}]"), depth + 1)?;
            }
        }
    }
    let Some(fields) = value.as_object() else { return Ok(()) };
    let properties = schema.get("properties").and_then(Value::as_object);
    let mut required = schema.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
    if let Some(missing) = required.find(|field| !fields.contains_key(*field)) {
        return mismatch(&format!("{place}.{missing}"), "missing", Value::Null);
    }
    for (name, value) in fields {
        let known = properties.and_then(|properties| properties.get(name));
        let schema = match (known, schema.get("additionalProperties")) {
            (Some(schema), _) => schema,
            (None, Some(Value::Bool(false))) => {
                let known: Vec<&String> = properties.into_iter().flat_map(|properties| properties.keys()).collect();
                return mismatch(&format!("{place}.{}", shorten(name)), "unknown field", json!(known));
            }
            (None, Some(schema)) if schema.is_object() => schema,
            _ => continue,
        };
        matches(value, schema, &format!("{place}.{}", shorten(name)), depth + 1)?;
    }
    Ok(())
}

fn matches_one(value: &Value, choices: &[Value], place: &str, depth: usize) -> Result<(), Mismatch> {
    let operation = |schema: &Value| schema.pointer("/properties/op/const").cloned();
    let operations: Vec<Value> = choices.iter().filter_map(operation).collect();
    if !operations.is_empty() {
        let wanted = value.get("op").cloned();
        return match choices.iter().find(|schema| wanted.is_some() && operation(schema) == wanted) {
            Some(schema) => matches(value, schema, place, depth + 1),
            None => mismatch(&format!("{place}.op"), "unknown operation", json!(operations)),
        };
    }
    if choices.iter().any(|schema| matches(value, schema, place, depth + 1).is_ok()) {
        return Ok(());
    }
    let shapes: Vec<Value> = choices.iter().map(|schema| schema["required"].clone()).collect();
    mismatch(place, "fits none of the accepted forms; each needs these fields", json!(shapes))
}

pub fn check(tool: &str, arguments: &Value) -> Result<(), Answer> {
    let Some(known) = catalog().as_array().into_iter().flatten().find(|known| known["name"] == tool) else {
        return Err(fail!("unknown_tool"));
    };
    matches(arguments, &known["inputSchema"], "", 0).map_err(|found| {
        fail!("bad_arguments")
            .with("where", found.place.trim_start_matches('.'))
            .with("reason", found.reason)
            .with("allowed", found.allowed)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrong_arguments_name_the_place() {
        let edit = |operation: Value| check("edit", &json!({"label": "x", "base_rev": 1, "ops": [operation]}));
        assert!(edit(json!({"op": "unit", "of": ["o1"], "count": 12})).is_ok());
        for (operation, place) in [
            (json!({"op": "unit", "of": ["o1"], "count": 0}), "ops[0].count"),
            (json!({"op": "unit", "count": 2}), "ops[0].of"),
            (json!({"op": "unit", "of": "o1"}), "ops[0].of"),
            (json!({"op": "fly"}), "ops[0].op"),
            (json!({"op": "unit", "of": ["o1"], "size": 1}), "ops[0].size"),
            (json!(7), "ops[0].op"),
        ] {
            assert_eq!(edit(operation).expect_err("wrong").data["where"], place);
        }
        assert_eq!(check("fly", &json!({})).expect_err("wrong").code(), "unknown_tool");
        assert_eq!(check("inspect", &Value::Null).expect_err("wrong").code(), "bad_arguments");
    }
}
