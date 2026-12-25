use std::path::Path;

use sha2::{Digest, Sha256};
use slicer_package::Package;

use crate::picture::Pictures;
use crate::problem::Problem;

const REVISION: &str = "slicer-engine 6";
const IDENTIFIER: &[u8] = b" p:UUID=\"";

fn add(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn without_identifiers(bytes: &[u8]) -> Vec<u8> {
    let mut kept = Vec::with_capacity(bytes.len());
    let mut rest = bytes;
    while let Some(start) = rest.iter().position(|byte| *byte == b' ').filter(|_| !rest.is_empty()) {
        let (before, from) = rest.split_at(start);
        kept.extend_from_slice(before);
        let skipped = from.strip_prefix(IDENTIFIER).and_then(|value| Some(&value[value.iter().position(|byte| *byte == b'"')? + 1..]));
        match skipped {
            Some(after) => rest = after,
            None => {
                kept.push(b' ');
                rest = &from[1..];
            }
        }
    }
    kept.extend_from_slice(rest);
    kept
}

pub fn of(input: &Path, engine: &str, machine: &str, pictures: &Pictures) -> Result<String, Problem> {
    let bad = |error: slicer_package::PackageError| Problem::BadResult { reason: format!("temporary file: {error}") };
    let package = Package::read(input).map_err(bad)?;
    let mut hasher = Sha256::new();
    for text in [REVISION, engine, machine] {
        add(&mut hasher, text.as_bytes());
    }
    let mut entries: Vec<&str> = package.entries().collect();
    entries.sort_unstable();
    for entry in entries {
        add(&mut hasher, entry.as_bytes());
        let bytes = package.bytes(entry).map_err(bad)?;
        let has_identifiers = bytes.windows(IDENTIFIER.len()).take(1 << 20).any(|part| part == IDENTIFIER);
        if has_identifiers { add(&mut hasher, &without_identifiers(&bytes)) } else { add(&mut hasher, &bytes) }
    }
    let Pictures { plate, without_light, small, screen, top } = pictures;
    for picture in [plate, without_light, small, screen, top] {
        add(&mut hasher, picture.as_deref().unwrap_or_default());
    }
    Ok(hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_random_identifiers_are_left_out() {
        let first = b"<item objectid=\"4\" p:UUID=\"00a-1\" transform=\"1 0\"/>";
        let second = b"<item objectid=\"4\" p:UUID=\"77f-9\" transform=\"1 0\"/>";
        assert_eq!(without_identifiers(first), b"<item objectid=\"4\" transform=\"1 0\"/>");
        assert_eq!(without_identifiers(first), without_identifiers(second));
        assert_eq!(without_identifiers(b"p:UUID=\"1\" a  b"), b"p:UUID=\"1\" a  b");
    }
}
