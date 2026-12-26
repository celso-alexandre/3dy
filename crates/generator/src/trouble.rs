use serde::{Deserialize, Serialize};
use slicer_mcp::Refusal;

use crate::text::fill;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Trouble {
    Missing,
    NoProtection { reason: String },
    WeakGraphics { needed: u64, found: u64 },
    WeakMemory { needed: u64, found: u64 },
    Game,
    BusyGraphics { needed: u64, found: u64 },
    BusyMemory { needed: u64, found: u64 },
    CardInUse,
    Slicing,
    OutOfGraphics,
    OutOfMemory,
    TooSlow,
    Broken { details: String },
    Cancelled,
}

fn gigabytes(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / f64::from(1 << 30)).replace('.', ",").trim_end_matches(",0").to_owned()
}

impl Trouble {
    pub fn may_pass_with_less(&self) -> bool {
        matches!(self, Self::OutOfGraphics | Self::OutOfMemory | Self::TooSlow | Self::Broken { .. })
    }

    pub fn passes(&self) -> Option<String> {
        let key = match self {
            Self::CardInUse => "waiting.card",
            Self::BusyGraphics { .. } => "waiting.graphics",
            Self::BusyMemory { .. } => "waiting.memory",
            Self::Slicing => "waiting.slicing",
            _ => return None,
        };
        Some(fill(key, &[]))
    }
}

impl From<Trouble> for Refusal {
    fn from(trouble: Trouble) -> Self {
        let plain = |code: &str, key: &str| Self::Failed { code: code.to_owned(), message: fill(&format!("refusal.{key}"), &[]) };
        let counted = |code: &str, key: &str, needed: u64, found: u64| Self::Failed {
            code: code.to_owned(),
            message: fill(&format!("refusal.{key}"), &[("needed", gigabytes(needed)), ("found", gigabytes(found))]),
        };
        match trouble {
            Trouble::Missing => plain("not_available", "missing"),
            Trouble::NoProtection { reason } => {
                eprintln!("no protection for the generator: {reason}");
                plain("making", "no_protection")
            }
            Trouble::WeakGraphics { needed, found } => counted("computer_too_weak", "weak_graphics", needed, found),
            Trouble::WeakMemory { needed, found } => counted("computer_too_weak", "weak_memory", needed, found),
            Trouble::Game => plain("computer_busy", "busy_game"),
            Trouble::BusyGraphics { needed, found } => counted("computer_busy", "busy_graphics", needed, found),
            Trouble::BusyMemory { needed, found } => counted("computer_busy", "busy_memory", needed, found),
            Trouble::CardInUse => plain("computer_busy", "busy_card"),
            Trouble::Slicing => plain("computer_busy", "busy_slicing"),
            Trouble::OutOfGraphics => plain("making", "out_of_graphics"),
            Trouble::OutOfMemory => plain("making", "out_of_memory"),
            Trouble::TooSlow => plain("making", "too_slow"),
            Trouble::Broken { details } => {
                eprintln!("the generator broke: {details}");
                plain("making", "broken")
            }
            Trouble::Cancelled => Self::Cancelled,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_trouble_has_words() {
        let all = [
            Trouble::Missing,
            Trouble::NoProtection { reason: String::new() },
            Trouble::WeakGraphics { needed: 6 << 30, found: 4 << 30 },
            Trouble::WeakMemory { needed: 6 << 30, found: 4 << 30 },
            Trouble::Game,
            Trouble::BusyGraphics { needed: 6 << 30, found: 3 << 29 },
            Trouble::BusyMemory { needed: 6 << 30, found: 3 << 29 },
            Trouble::CardInUse,
            Trouble::Slicing,
            Trouble::OutOfGraphics,
            Trouble::OutOfMemory,
            Trouble::TooSlow,
            Trouble::Broken { details: String::new() },
        ];
        for trouble in all {
            assert!(trouble.passes().is_none_or(|words| words.contains(' ')), "{trouble:?}");
            let Refusal::Failed { message, .. } = Refusal::from(trouble.clone()) else { panic!("{trouble:?}") };
            assert!(message.ends_with('.') && !message.contains(['{', '}']) && !message.starts_with("refusal"), "{message}");
        }
        assert_eq!([gigabytes(6 << 30), gigabytes(3 << 29)], ["6", "1,5"]);
    }
}
