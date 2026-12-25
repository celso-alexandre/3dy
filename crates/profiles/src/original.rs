use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use slicer_model::{Document, Profile, ProfileId, ProfileKind, ProfileUse, SettingValue, Settings};
use slicer_project::same_value;

use crate::catalog::{ANYCUBIC_SLICER, BAMBU_STUDIO, Catalog, as_saved, default_value, kind_name, value};
use crate::intent::{Intent, TOWER_POSITION, intent};
use crate::vendor::Vendor;

const ENOUGH_EVIDENCE: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Certainty {
    SamePreset,
    SameInEveryVersion,
    ProgramDefault,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Original {
    pub value: SettingValue,
    pub certainty: Certainty,
    pub source: String,
    pub version: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unknown {
    PresetNotFound,
    NotInPreset,
    OnlyOtherVersions(Vec<Uncertain>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Uncertain {
    pub value: SettingValue,
    pub source: String,
    pub version: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Origins {
    pub preset: Option<String>,
    pub known: BTreeMap<String, Original>,
    pub unknown: BTreeMap<String, Unknown>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Completed {
    pub profiles: BTreeMap<ProfileId, (ProfileId, Profile)>,
    pub origins: BTreeMap<ProfileId, Origins>,
}

struct Copy {
    source: String,
    version: String,
    values: Settings,
}

type Copies = Arc<Vec<Copy>>;

#[derive(Default)]
pub struct Library {
    vendors: Vec<Vendor>,
    installed: Vec<(ProfileKind, String, Copies)>,
    cache: RefCell<HashMap<(String, String), Copies>>,
}

impl Library {
    pub fn new(vendors: Vec<Vendor>) -> Self {
        Self { vendors, ..Self::default() }
    }

    pub fn installed() -> Self {
        let mut vendors = Vec::new();
        for application in [&BAMBU_STUDIO, &ANYCUBIC_SLICER] {
            let folders = [application.folder(), application.updated_folder()];
            vendors.extend(folders.into_iter().flatten().filter_map(|folder| application.open(&folder).ok()));
        }
        Self::new(vendors)
    }

    pub fn with_catalog(mut self, catalog: &Catalog) -> Self {
        for installed in catalog.targets.iter().flat_map(|target| target.printer.profiles()) {
            let profile = &installed.profile;
            let copy = Copy {
                source: profile.source.clone(),
                version: profile.source_version.clone(),
                values: profile.values.clone(),
            };
            self.installed.push((profile.kind, profile.name.clone(), Arc::new(vec![copy])));
        }
        self
    }

    pub fn is_empty(&self) -> bool {
        self.vendors.is_empty()
    }

    fn copies(&self, profile: &Profile, name: &str) -> Copies {
        let ours = self.installed.iter().find(|(kind, known, copies)| {
            *kind == profile.kind && known == name && copies[0].version == profile.source_version && copies[0].source == profile.source
        });
        if let Some((_, _, copies)) = ours {
            return copies.clone();
        }
        let key = (format!("{:?}", profile.kind), name.to_owned());
        if let Some(copies) = self.cache.borrow().get(&key) {
            return copies.clone();
        }
        let copies = self.vendors.iter().filter_map(|vendor| {
            let values = names_of(name).find_map(|name| vendor.resolve(profile.kind, &name))?;
            Some(Copy { source: vendor.source.clone(), version: vendor.version.clone(), values: as_saved(values) })
        });
        let copies = Arc::new(copies.collect::<Vec<_>>());
        self.cache.borrow_mut().insert(key, copies.clone());
        copies
    }

    pub fn origins<'a>(&self, profile: &Profile, keys: impl IntoIterator<Item = &'a String>) -> Origins {
        let inherits = value(&profile.values, "inherits").unwrap_or_default();
        let found = [inherits, &profile.name]
            .into_iter()
            .map(|name| without_file_name(name).to_owned())
            .filter(|name| !name.is_empty())
            .map(|name| (self.copies(profile, &name), name))
            .find(|(copies, _)| !copies.is_empty());
        let mut origins = Origins::default();
        let keys = keys.into_iter().filter(|key| {
            !profile.values.contains_key(*key) && !TOWER_POSITION.contains(&key.as_str()) && intent(key) != Intent::Palette
        });
        let Some((copies, name)) = found else {
            origins.unknown = keys.map(|key| (key.clone(), Unknown::PresetNotFound)).collect();
            return origins;
        };
        origins.preset = Some(name);
        let same = copies.iter().find(|copy| is_same_preset(profile, copy));
        for key in keys {
            let result = match original(same, &copies, key) {
                Err(Unknown::NotInPreset) => program_default(&copies, profile.kind, key),
                result => result,
            };
            match result {
                Ok(original) => drop(origins.known.insert(key.clone(), original)),
                Err(unknown) => drop(origins.unknown.insert(key.clone(), unknown)),
            }
        }
        origins
    }

    pub fn complete(&self, document: &Document) -> Completed {
        let mut changed: BTreeMap<&ProfileId, BTreeSet<&String>> = BTreeMap::new();
        for used in uses(document) {
            changed.entry(&used.profile).or_default().extend(used.changes.keys());
        }
        let mut completed = Completed::default();
        for (id, keys) in changed {
            let Some(profile) = document.profiles.get(id) else { continue };
            let origins = self.origins(profile, keys);
            if !origins.known.is_empty() {
                let mut filled = profile.clone();
                filled.values.extend(origins.known.iter().map(|(key, original)| (key.clone(), original.value.clone())));
                completed.profiles.insert(id.clone(), slicer_project::freeze(filled));
            }
            if !origins.known.is_empty() || !origins.unknown.is_empty() {
                completed.origins.insert(id.clone(), origins);
            }
        }
        completed
    }
}

impl Completed {
    pub fn apply(&self, mut document: Document) -> Document {
        for (old, (new, profile)) in &self.profiles {
            document.profiles.remove(old);
            document.profiles.insert(new.clone(), profile.clone());
        }
        let replace = |used: &mut ProfileUse| {
            if let Some((new, _)) = self.profiles.get(&used.profile) {
                used.profile = new.clone();
            }
        };
        for plate in document.plates.iter_mut().chain(&mut document.detached) {
            let settings = &mut plate.settings;
            replace(&mut settings.printer);
            replace(&mut settings.process);
            settings.palette.iter_mut().for_each(|slot| replace(&mut slot.filament));
        }
        document.shelf.iter_mut().for_each(|slot| replace(&mut slot.filament));
        document
    }
}

fn uses(document: &Document) -> impl Iterator<Item = &ProfileUse> {
    document
        .plates
        .iter()
        .chain(&document.detached)
        .flat_map(|plate| {
            [&plate.settings.printer, &plate.settings.process]
                .into_iter()
                .chain(plate.settings.palette.iter().map(|slot| &slot.filament))
        })
        .chain(document.shelf.iter().map(|slot| &slot.filament))
}

fn names_of(name: &str) -> impl Iterator<Item = String> {
    let shorter = name.strip_suffix(" 0.4 nozzle").map(str::to_owned);
    std::iter::once(name.to_owned()).chain(shorter)
}

fn without_file_name(name: &str) -> &str {
    let name = name.trim();
    match name.rfind('(') {
        Some(start) if name.ends_with(".3mf)") => name[..start].trim_end(),
        _ => name,
    }
}

fn is_same_preset(profile: &Profile, copy: &Copy) -> bool {
    let mut agreeing = 0;
    for (key, value) in &profile.values {
        let Some(known) = copy.values.get(key).filter(|_| !crate::vendor::is_bookkeeping(key)) else { continue };
        if !same_value(key, known, value) {
            return false;
        }
        agreeing += 1;
    }
    agreeing >= ENOUGH_EVIDENCE
}

fn program_default(copies: &[Copy], kind: ProfileKind, key: &str) -> Result<Original, Unknown> {
    let copy = &copies[0];
    let family = if copy.source.ends_with("/BBL") { "a1_mini" } else { "kobra_x" };
    let value = default_value(family, kind_name(kind), key).ok_or(Unknown::NotInPreset)?;
    let (source, version) = (copy.source.clone(), copy.version.clone());
    Ok(Original { value, certainty: Certainty::ProgramDefault, source, version })
}

fn original(same: Option<&Copy>, copies: &[Copy], key: &str) -> Result<Original, Unknown> {
    let found = |copy: &Copy, value: &SettingValue, certainty| Original {
        value: value.clone(),
        certainty,
        source: copy.source.clone(),
        version: copy.version.clone(),
    };
    if let Some((copy, value)) = same.and_then(|copy| Some((copy, copy.values.get(key)?))) {
        return Ok(found(copy, value, Certainty::SamePreset));
    }
    let known: Vec<(&Copy, &SettingValue)> =
        copies.iter().filter_map(|copy| Some((copy, copy.values.get(key)?))).collect();
    let Some((first, rest)) = known.split_first() else { return Err(Unknown::NotInPreset) };
    let differs = rest.iter().any(|(_, value)| !same_value(key, first.1, value));
    if !rest.is_empty() && !differs {
        return Ok(found(first.0, first.1, Certainty::SameInEveryVersion));
    }
    let uncertain = |(copy, value): &(&Copy, &SettingValue)| Uncertain {
        value: (*value).clone(),
        source: copy.source.clone(),
        version: copy.version.clone(),
    };
    Err(Unknown::OnlyOtherVersions(known.iter().map(uncertain).collect()))
}
