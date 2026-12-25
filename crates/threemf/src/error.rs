use std::fmt;

use slicer_model::{ObjectId, ProfileId};
use slicer_package::PackageError;

#[derive(Debug)]
pub enum LoadError {
    Package(PackageError),
    NoModel,
    BrokenModel { entry: String, reason: String },
    NoObjects,
}

impl fmt::Display for LoadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Package(error) => write!(formatter, "{error}"),
            Self::NoModel => write!(formatter, "the package has no 3D model"),
            Self::BrokenModel { entry, reason } => write!(formatter, "the model {entry:?} cannot be read: {reason}"),
            Self::NoObjects => write!(formatter, "the model has no usable object"),
        }
    }
}

impl std::error::Error for LoadError {}

impl From<PackageError> for LoadError {
    fn from(error: PackageError) -> Self {
        Self::Package(error)
    }
}

#[derive(Debug)]
pub enum SaveError {
    Package(PackageError),
    BrokenSource { entry: String, reason: String },
    NoPlate,
    TooManyFilaments { needed: usize, limit: usize },
    MissingObject(ObjectId),
    MissingProfile(ProfileId),
    InvalidDocument(String),
}

impl fmt::Display for SaveError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Package(error) => write!(formatter, "{error}"),
            Self::BrokenSource { entry, reason } => {
                write!(formatter, "the original entry {entry:?} cannot be edited: {reason}")
            }
            Self::NoPlate => write!(formatter, "the document has no plate"),
            Self::TooManyFilaments { needed, limit } => {
                write!(formatter, "the plates need {needed} different filaments, and one file holds at most {limit}")
            }
            Self::MissingObject(object) => write!(formatter, "a placement uses the missing object {:?}", object.0),
            Self::MissingProfile(profile) => write!(formatter, "a plate uses the missing profile {:?}", profile.0),
            Self::InvalidDocument(reason) => write!(formatter, "the document is not valid: {reason}"),
        }
    }
}

impl std::error::Error for SaveError {}

impl From<PackageError> for SaveError {
    fn from(error: PackageError) -> Self {
        Self::Package(error)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Warning {
    BrokenEntry { entry: String, reason: String },
    RepeatedEntry { entry: String, is_recovered: bool },
    NoProjectSettings,
    SettingsNotConverted { entry: String },
    MissingGeometry { object: String },
    TooManyComponents { object: String },
    InvalidTransform { object: String },
    InvalidGeometry { entry: String, object: u32, vertices: usize, triangles: usize },
    InvalidPaint { object: String, triangles: usize },
    PaintAboveFilaments { object: String, highest: u8, filaments: usize },
    ColorAboveFilaments { object: String, color: u32 },
    MaterialsIgnored { entry: String },
    StandsOnOtherPlate { object: String, listed: u32, standing: u32 },
    OutsidePlate { object: String },
    UnknownBed,
    InvalidPurge,
    RemovedFilament { filament: usize },
    ShelfNotWritten { filaments: usize },
    UnpreservedFilamentSetting { setting: String },
    PurgeRecalculated { from: usize, to: usize },
    PurgeDiffersBetweenPlates,
    DifferentPrinters,
    ObjectWithoutPlacement { object: String },
    ProjectWideSetting { setting: String },
}

impl fmt::Display for Warning {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BrokenEntry { entry, reason } => write!(formatter, "{entry:?} was ignored: {reason}"),
            Self::RepeatedEntry { entry, is_recovered: true } => write!(
                formatter,
                "{entry:?} is in the file more than once: every piece was read here, but other apps read one copy and lose the rest"
            ),
            Self::RepeatedEntry { entry, is_recovered: false } => write!(
                formatter,
                "{entry:?} is in the file more than once with different contents; the copy other apps read was used, so pieces may be wrong"
            ),
            Self::NoProjectSettings => write!(formatter, "the file has no printer, process or filament settings"),
            Self::SettingsNotConverted { entry } => {
                write!(formatter, "settings in the old format of {entry:?} were kept but not converted")
            }
            Self::MissingGeometry { object } => write!(formatter, "part of object {object:?} has no geometry"),
            Self::TooManyComponents { object } => {
                write!(formatter, "object {object:?} has a cyclic or excessive list of components")
            }
            Self::InvalidTransform { object } => {
                write!(formatter, "object {object:?} has an invalid transform, replaced by the identity")
            }
            Self::InvalidGeometry { entry, object, vertices, triangles } => write!(
                formatter,
                "object {object} of {entry:?} has {vertices} invalid vertices and {triangles} invalid triangles"
            ),
            Self::InvalidPaint { object, triangles } => {
                write!(formatter, "object {object:?} has {triangles} triangles with unreadable paint")
            }
            Self::PaintAboveFilaments { object, highest, filaments } => write!(
                formatter,
                "object {object:?} is painted with filament {highest}, but the file has {filaments}"
            ),
            Self::ColorAboveFilaments { object, color } => {
                write!(formatter, "object {object:?} uses the missing filament {color}, replaced by 1")
            }
            Self::MaterialsIgnored { entry } => {
                write!(formatter, "colors per triangle from the materials extension in {entry:?} were ignored")
            }
            Self::StandsOnOtherPlate { object, listed, standing } => {
                write!(formatter, "object {object:?} is listed on plate {listed} but stands on plate {standing}")
            }
            Self::OutsidePlate { object } => write!(formatter, "object {object:?} is outside its plate"),
            Self::UnknownBed => write!(formatter, "the bed size is unknown and was estimated from the pieces"),
            Self::InvalidPurge => write!(formatter, "the purge table was not valid and was calculated again"),
            Self::RemovedFilament { filament } => {
                write!(formatter, "references to the removed filament {filament} were moved to another one")
            }
            Self::ShelfNotWritten { filaments } => {
                write!(formatter, "{filaments} unused filaments did not fit in the list other apps read")
            }
            Self::UnpreservedFilamentSetting { setting } => {
                write!(formatter, "{setting} could not follow the new filament list and was removed")
            }
            Self::PurgeRecalculated { from, to } => {
                write!(formatter, "the purge from filament {from} to {to} was calculated for its new color")
            }
            Self::PurgeDiffersBetweenPlates => {
                write!(formatter, "plates have different purge values; other apps will use the larger ones")
            }
            Self::DifferentPrinters => {
                write!(formatter, "plates use different printers; other apps will use the one of the first plate")
            }
            Self::ObjectWithoutPlacement { object } => {
                write!(formatter, "object {object:?} is on no plate and is not in the file")
            }
            Self::ProjectWideSetting { setting } => {
                write!(formatter, "other apps will use the first plate's {setting} on every plate")
            }
        }
    }
}
