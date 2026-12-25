use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{Color, ColorId, PlateId, ObjectId, PlacementId, Settings};

macro_rules! application_name {
    () => {
        "3dy"
    };
}

pub const APPLICATION_NAME: &str = application_name!();
pub const METADATA_NAME: &str = "threedy";
pub const PROJECT_ENTRY: &str = concat!("Auxiliaries/", application_name!(), "/project.json");
pub const PROJECT_FORMAT: &str = concat!(application_name!(), "/project");
pub const TOKEN_PREFIX: &str = concat!(application_name!(), ":");

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ObjectToken(pub String);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FileFilament(pub u8);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilamentRecord {
    pub position: FileFilament,
    pub color: Color,
    pub kind: String,
    pub preset: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WrittenObject {
    pub token: ObjectToken,
    pub object: ObjectId,
    pub plate: Option<PlateId>,
    pub placements: Vec<PlacementId>,
    pub colors: BTreeMap<ColorId, FileFilament>,
    pub settings: Settings,
    pub parts: Vec<Settings>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WrittenPlate {
    pub plate: PlateId,
    pub index: u32,
    pub palette: Vec<FileFilament>,
    pub settings: Settings,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Compatibility {
    pub filaments: Vec<FilamentRecord>,
    pub project: Settings,
    pub plates: Vec<WrittenPlate>,
    pub objects: Vec<WrittenObject>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectEvidence {
    pub object: ObjectId,
    pub token: Option<ObjectToken>,
    pub name: String,
    pub universal_identifier: Option<String>,
    pub triangles: Vec<usize>,
    pub colors: BTreeMap<ColorId, FileFilament>,
    pub settings: Settings,
    pub parts: Vec<Settings>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlateEvidence {
    pub plate: PlateId,
    pub index: u32,
    pub label: String,
    pub palette: Vec<FileFilament>,
    pub objects: Vec<(ObjectId, u32)>,
    pub settings: Settings,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Evidence {
    pub filaments: Vec<FilamentRecord>,
    pub project: Settings,
    pub plates: Vec<PlateEvidence>,
    pub objects: Vec<ObjectEvidence>,
}
