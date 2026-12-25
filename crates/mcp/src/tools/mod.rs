pub mod compile;
pub mod cut;
pub mod cost;
pub mod edit;
pub mod files;
pub mod fill;
pub mod inspect;
pub mod outside;
mod replace;
pub mod paint;
pub mod parts;
pub mod settings;
pub mod space;
pub mod strength;
pub mod unit;

use serde_json::Value;

pub fn text<'a>(value: &'a Value, field: &str) -> Option<&'a str> {
    value.get(field).and_then(Value::as_str)
}

pub fn number(value: &Value, field: &str) -> Option<f64> {
    value.get(field).and_then(Value::as_f64)
}

pub fn whole(value: &Value, field: &str) -> Option<u32> {
    value.get(field).and_then(Value::as_u64).and_then(|number| u32::try_from(number).ok())
}

pub fn is_on(value: &Value, field: &str) -> bool {
    value.get(field) == Some(&Value::Bool(true))
}

pub fn texts(value: &Value, field: &str) -> Vec<String> {
    let items = value.get(field).and_then(Value::as_array).into_iter().flatten();
    items.filter_map(Value::as_str).map(str::to_owned).collect()
}

pub fn numbers<const COUNT: usize>(value: &Value, field: &str) -> Option<[f64; COUNT]> {
    let items = value.get(field)?.as_array()?;
    let numbers: Vec<f64> = items.iter().filter_map(Value::as_f64).collect();
    numbers.try_into().ok()
}

pub fn round(value: f64) -> f64 {
    let rounded = (value * 10.0).round() / 10.0;
    if rounded == 0.0 { 0.0 } else { rounded }
}
