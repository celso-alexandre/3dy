use std::fmt;

use serde::{Deserialize, Serialize};

const LONGEST: usize = 256;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(text: impl Into<String>) -> Option<Self> {
        let text = text.into();
        (!text.is_empty() && text.len() <= LONGEST && !text.chars().any(char::is_control)).then_some(Self(text))
    }

    pub(crate) fn open(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Secret(…)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_is_never_shown() {
        let secret = Secret::new("12345678").expect("a code");
        assert!(!format!("{secret:?} {:?}", Some(&secret)).contains("1234"));
        assert!(Secret::new("").is_none() && Secret::new("a\nb").is_none() && Secret::new("x".repeat(300)).is_none());
    }
}
