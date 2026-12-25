use std::collections::BTreeSet;
use std::fmt;

use serde_json::Value;
use slicer_model::exchange::PROJECT_FORMAT;
use slicer_model::{ProfileId, ProfileKind};

use crate::carried::{Unknown, difference};
use crate::schema::{MAJOR, Project, SavedPlacement, SavedPlate, SavedSlot};

const MAXIMUM_BYTES: usize = 64 << 20;
const MAXIMUM_DEPTH: usize = 48;
const MAXIMUM_VALUES: usize = 4_000_000;
const MAXIMUM_PLATES: usize = 4_096;
const MAXIMUM_OBJECTS: usize = 100_000;
const MAXIMUM_PLACEMENTS: usize = 500_000;
const MAXIMUM_UNITS: usize = 100_000;
const MAXIMUM_PROFILES: usize = 20_000;
const MAXIMUM_SLOTS: usize = 256;
const MAXIMUM_IDENTIFIER: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectError {
    TooLarge(&'static str),
    NotJson,
    WrongFormat,
    Newer { major: u32, minor: u32 },
    Invalid(String),
}

impl fmt::Display for ProjectError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge(limit) => write!(formatter, "the project exceeds the limit for {limit}"),
            Self::NotJson => write!(formatter, "the project is not valid JSON"),
            Self::WrongFormat => write!(formatter, "the project has another format"),
            Self::Newer { major, minor } => write!(formatter, "the project has the newer version {major}.{minor}"),
            Self::Invalid(reason) => write!(formatter, "the project is invalid: {reason}"),
        }
    }
}

impl std::error::Error for ProjectError {}

pub fn parse(bytes: &[u8]) -> Result<(Project, Option<Unknown>), ProjectError> {
    scan(bytes)?;
    let original: Value = serde_json::from_slice(bytes).map_err(|_| ProjectError::NotJson)?;
    if original.get("format").and_then(Value::as_str) != Some(PROJECT_FORMAT) {
        return Err(ProjectError::WrongFormat);
    }
    let (major, minor) = version(&original).ok_or_else(|| ProjectError::Invalid("no version".into()))?;
    if major > MAJOR {
        return Err(ProjectError::Newer { major, minor });
    }
    let invalid = |error: serde_json::Error| ProjectError::Invalid(error.to_string());
    let project = <Project as serde::Deserialize>::deserialize(&original).map_err(invalid)?;
    validate(&project)?;
    let known = serde_json::to_value(&project).map_err(invalid)?;
    Ok((project, difference(&original, &known)))
}

fn version(value: &Value) -> Option<(u32, u32)> {
    let version = value.get("version")?;
    let number = |field| u32::try_from(version.get(field)?.as_u64()?).ok();
    Some((number("major").filter(|major| *major > 0)?, number("minor")?))
}

fn scan(bytes: &[u8]) -> Result<(), ProjectError> {
    if bytes.len() > MAXIMUM_BYTES {
        return Err(ProjectError::TooLarge("bytes"));
    }
    let (mut depth, mut values, mut quoted, mut escaped) = (0_usize, 1_usize, false, false);
    for byte in bytes {
        if quoted {
            match byte {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => quoted = false,
                _ => {}
            }
            continue;
        }
        match byte {
            b'"' => quoted = true,
            b'{' | b'[' => {
                depth += 1;
                values += 1;
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            b',' => values += 1,
            _ => {}
        }
        if depth > MAXIMUM_DEPTH {
            return Err(ProjectError::TooLarge("depth"));
        }
        if values > MAXIMUM_VALUES {
            return Err(ProjectError::TooLarge("values"));
        }
    }
    Ok(())
}

fn validate(project: &Project) -> Result<(), ProjectError> {
    let plates = || project.plates.iter().chain(&project.detached);
    let placements = || plates().flat_map(|plate| &plate.placements).chain(&project.unplaced);
    limit("plates", plates().count(), MAXIMUM_PLATES)?;
    limit("objects", project.objects.len(), MAXIMUM_OBJECTS)?;
    limit("parts", project.objects.iter().map(|object| object.parts.len()).sum(), MAXIMUM_OBJECTS)?;
    limit("placements", placements().count(), MAXIMUM_PLACEMENTS)?;
    limit("units", project.units.len(), MAXIMUM_UNITS)?;
    limit("profiles", project.profiles.len(), MAXIMUM_PROFILES)?;
    limit("written objects", project.written.objects.len(), MAXIMUM_OBJECTS)?;
    limit("written plates", project.written.plates.len(), MAXIMUM_PLATES)?;

    identifiers("document", std::iter::once(&project.document_id.0))?;
    identifiers("profile", project.profiles.keys().map(|id| &id.0))?;
    identifiers("part", project.objects.iter().flat_map(|object| &object.parts).map(|part| &part.id.0))?;
    identifiers("placement", placements().map(|placement| &placement.id.0))?;
    identifiers("token", project.written.objects.iter().map(|object| &object.token.0))?;
    unique("plate", plates().map(|plate| &plate.id.0))?;
    unique("unit", project.units.iter().map(|unit| &unit.id.0))?;
    let objects = unique("object", project.objects.iter().map(|object| &object.id.0))?;

    let known = |placement: &&SavedPlacement| !objects.contains(&placement.object.0);
    if let Some(placement) = placements().find(known) {
        return Err(ProjectError::Invalid(format!("no object {:?}", placement.object.0)));
    }
    plates().try_for_each(|plate| validate_settings(project, plate))?;
    validate_slots(project, &project.shelf)
}

fn validate_settings(project: &Project, plate: &SavedPlate) -> Result<(), ProjectError> {
    limit("slots", plate.settings.palette.len(), MAXIMUM_SLOTS)?;
    limit("purge rows", plate.settings.purge.volumes.len(), MAXIMUM_IDENTIFIER * MAXIMUM_SLOTS)?;
    profile(project, &plate.settings.printer.profile, ProfileKind::Printer)?;
    profile(project, &plate.settings.process.profile, ProfileKind::Process)?;
    validate_slots(project, &plate.settings.palette)
}

fn validate_slots(project: &Project, slots: &[SavedSlot]) -> Result<(), ProjectError> {
    slots.iter().try_for_each(|slot| profile(project, &slot.profile, ProfileKind::Filament))
}

fn profile(project: &Project, id: &ProfileId, kind: ProfileKind) -> Result<(), ProjectError> {
    match project.profiles.get(id) {
        Some(profile) if profile.kind == kind => Ok(()),
        _ => Err(ProjectError::Invalid(format!("no {kind:?} profile {:?}", id.0))),
    }
}

fn limit(name: &'static str, found: usize, allowed: usize) -> Result<(), ProjectError> {
    if found > allowed { Err(ProjectError::TooLarge(name)) } else { Ok(()) }
}

fn identifiers<'a>(kind: &str, mut texts: impl Iterator<Item = &'a String>) -> Result<(), ProjectError> {
    let bad = |text: &&String| text.is_empty() || text.len() > MAXIMUM_IDENTIFIER || text.chars().any(char::is_control);
    match texts.find(bad) {
        Some(_) => Err(ProjectError::Invalid(format!("bad {kind} identifier"))),
        None => Ok(()),
    }
}

fn unique<'a>(kind: &str, texts: impl Iterator<Item = &'a String> + Clone) -> Result<BTreeSet<&'a String>, ProjectError> {
    identifiers(kind, texts.clone())?;
    let mut seen = BTreeSet::new();
    for text in texts {
        if !seen.insert(text) {
            return Err(ProjectError::Invalid(format!("repeated {kind} {text:?}")));
        }
    }
    Ok(seen)
}
