#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    pub package_bytes: u64,
    pub entries: usize,
    pub entry_bytes: u64,
    pub total_bytes: u64,
    pub compression_ratio: u64,
    pub ratio_checked_above_bytes: u64,
}

pub const DEFAULT_COMPRESSION_RATIO: u64 = 200;
pub const DEFAULT_RATIO_CHECKED_ABOVE_BYTES: u64 = 1 << 20;

impl Default for Limits {
    fn default() -> Self {
        Self {
            package_bytes: 512 << 20,
            entries: 10_000,
            entry_bytes: 1 << 30,
            total_bytes: 2 << 30,
            compression_ratio: DEFAULT_COMPRESSION_RATIO,
            ratio_checked_above_bytes: DEFAULT_RATIO_CHECKED_ABOVE_BYTES,
        }
    }
}
