use sha2::{Digest, Sha256};
use slicer_model::{Profile, ProfileId};

fn hexadecimal(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn digest(parts: &[&[u8]]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part);
    }
    hexadecimal(&hasher.finalize())
}

pub fn identifier(prefix: &str, document: &str, parts: &[&str]) -> String {
    let mut bytes = vec![prefix.as_bytes(), document.as_bytes()];
    bytes.extend(parts.iter().map(|part| part.as_bytes()));
    format!("{prefix}_{}", &digest(&bytes)[..12])
}

pub fn profile_identifier(profile: &Profile) -> ProfileId {
    let canonical = serde_json::to_vec(profile).unwrap_or_default();
    ProfileId(format!("sha256:{}", hexadecimal(&Sha256::digest(&canonical))))
}
