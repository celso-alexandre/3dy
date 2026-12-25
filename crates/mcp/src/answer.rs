use serde_json::{Map, Value, json};

#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    pub kind: &'static str,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    pub data: Value,
    pub failed: bool,
    pub picture: Option<Picture>,
}

impl Answer {
    pub fn new(data: Value) -> Self {
        Self { data, failed: false, picture: None }
    }

    pub fn failure(key: &str, message: String) -> Self {
        let code = key.split('.').next().unwrap_or(key);
        Self { data: json!({"error": code, "message": message}), failed: true, picture: None }
    }

    pub fn with(mut self, field: &str, value: impl Into<Value>) -> Self {
        let value = value.into();
        if let Some(fields) = self.data.as_object_mut()
            && !is_blank(&value)
        {
            fields.insert(field.to_owned(), value);
        }
        self
    }

    pub fn code(&self) -> &str {
        self.data.get("error").and_then(Value::as_str).unwrap_or_default()
    }

    pub fn frame(&self, id: u64) -> Value {
        let picture =
            self.picture.as_ref().map(|picture| json!({"kind": picture.kind, "base64": base64(&picture.bytes)}));
        json!({"answer": {"id": id, "failed": self.failed, "data": self.data, "picture": picture}})
    }
}

fn is_blank(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        _ => false,
    }
}

pub fn fields(entries: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
    let kept = entries.into_iter().filter(|(_, value)| !is_blank(value)).map(|(key, value)| (key.to_owned(), value));
    Value::Object(kept.collect::<Map<_, _>>())
}

pub fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let byte = |index: usize| u32::from(chunk.get(index).copied().unwrap_or(0));
        let group = byte(0) << 16 | byte(1) << 8 | byte(2);
        for position in 0..4 {
            let letter = LETTERS[(group >> (18 - 6 * position) & 63) as usize];
            text.push(if position <= chunk.len() { char::from(letter) } else { '=' });
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard_examples() {
        for (plain, encoded) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(plain.as_bytes()), encoded);
        }
    }
}
