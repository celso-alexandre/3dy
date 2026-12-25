use std::sync::atomic::{AtomicU64, Ordering};

use slicer_package::PackageError;

pub const MODEL_TEXT: u64 = 1536 << 20;
pub const SETTINGS_TEXT: u64 = 16 << 20;
pub const PROJECT_TEXT: u64 = 64 << 20;
const MEMORY: u64 = 768 << 20;

pub const VERTEX: u64 = 24;
pub const TRIANGLE: u64 = 24;
pub const PAINT: u64 = 300;
pub const PAINT_LETTER: u64 = 16;
pub const ITEM: u64 = 2000;
pub const OBJECT: u64 = 8000;
pub const PART: u64 = 2000;
pub const SMALL: u64 = 200;

#[derive(Debug)]
pub struct Budget {
    used: AtomicU64,
    allowed: u64,
}

impl Default for Budget {
    fn default() -> Self {
        Self { used: AtomicU64::new(0), allowed: MEMORY }
    }
}

impl Budget {
    pub fn take(&self, bytes: u64) -> bool {
        self.used.fetch_add(bytes, Ordering::Relaxed).saturating_add(bytes) <= self.allowed
    }

    pub fn check(&self) -> Result<(), PackageError> {
        let found = self.used.load(Ordering::Relaxed);
        if found <= self.allowed {
            return Ok(());
        }
        Err(PackageError::LimitExceeded { limit: "memory for the model", found, allowed: self.allowed })
    }
}

pub fn check(limit: &'static str, found: u64, allowed: u64) -> Result<(), PackageError> {
    if found <= allowed { Ok(()) } else { Err(PackageError::LimitExceeded { limit, found, allowed }) }
}
