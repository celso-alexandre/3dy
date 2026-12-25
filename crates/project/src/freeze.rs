use std::collections::BTreeMap;
use std::fmt::Write;

use sha2::{Digest, Sha256};
use slicer_model::{Document, PlateSettings, Profile, ProfileId, ProfileUse};

use slicer_model::private::{is_private_setting, public_settings, public_text};

pub fn freeze(profile: Profile) -> (ProfileId, Profile) {
    let frozen = Profile {
        kind: profile.kind,
        name: public_text(&profile.name),
        source: public_text(&profile.source),
        source_version: profile.source_version,
        values: public_settings(&profile.values),
    };
    let canonical = serde_json::to_vec(&frozen).unwrap_or_default();
    (ProfileId(format!("sha256:{}", digest(&canonical))), frozen)
}

pub fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().fold(String::with_capacity(64), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

pub fn adopt(mut document: Document) -> Document {
    let renamed = freeze_all(&mut document.profiles);
    for using in profile_uses(&mut document) {
        if let Some(actual) = renamed.get(&using.profile) {
            using.profile = actual.clone();
        }
        using.changes.retain(|setting, value| !is_private_setting(setting, value));
    }
    document
}

pub fn freeze_all(profiles: &mut BTreeMap<ProfileId, Profile>) -> BTreeMap<ProfileId, ProfileId> {
    let mut renamed = BTreeMap::new();
    for (claimed, profile) in std::mem::take(profiles) {
        let (actual, frozen) = freeze(profile);
        if claimed != actual {
            renamed.insert(claimed, actual.clone());
        }
        profiles.insert(actual, frozen);
    }
    renamed
}

fn profile_uses(document: &mut Document) -> impl Iterator<Item = &mut ProfileUse> {
    document
        .plates
        .iter_mut()
        .chain(document.detached.iter_mut())
        .flat_map(|plate| settings_uses(&mut plate.settings))
        .chain(document.shelf.iter_mut().map(|slot| &mut slot.filament))
}

fn settings_uses(settings: &mut PlateSettings) -> impl Iterator<Item = &mut ProfileUse> {
    [&mut settings.printer, &mut settings.process]
        .into_iter()
        .chain(settings.palette.iter_mut().map(|slot| &mut slot.filament))
}
