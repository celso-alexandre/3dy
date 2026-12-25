use serde::Serialize;
use slicer_model::exchange::FilamentRecord;
use slicer_model::{Color, ObjectId, PartId, PlacementId, PlateId, ProfileId, SettingValue, UnitId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub enum Importance {
    Detail,
    Information,
    Choice,
    Check,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum PlateDoubt {
    LabelOnly,
    WeakMatch,
    CloseRivals { saved: Vec<PlateId>, current: Vec<PlateId> },
    LabelOfAnotherPlate { plate: PlateId },
    PiecesFromSeveralPlates { plates: Vec<PlateId> },
    PieceUnclear { object: ObjectId },
    FilamentUnclear { slot: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum UnlinkReason {
    Repainted,
    Reshaped,
    SettingsChanged,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum SettingPlace {
    Printer { plate: PlateId },
    Process { plate: PlateId },
    Slot { plate: PlateId, slot: usize },
    Shelf { slot: usize },
    Object { object: ObjectId, part: Option<PartId> },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum Notice {
    ProjectMissing,
    ProjectDamaged { reason: String },
    ProjectNewer { major: u32, minor: u32 },
    ProfileRepaired { claimed: ProfileId, actual: ProfileId },
    CheckPlate { plate: PlateId, doubts: Vec<PlateDoubt> },
    PlateAdded { plate: PlateId, settings_from: Option<PlateId> },
    PlateDetached { plate: PlateId, label: String, pieces: Vec<PlacementId> },
    PieceMoved { object: ObjectId, from: Option<PlateId>, to: Option<PlateId> },
    ObjectAmbiguous { object: ObjectId, candidates: Vec<ObjectId> },
    ObjectRemoved { object: ObjectId, name: String },
    ObjectUnlinked { object: ObjectId, master: ObjectId, reason: UnlinkReason },
    UnitCountChanged { unit: UnitId, saved: u32, found: u32 },
    ProjectSettingChanged {
        setting: String,
        written: SettingValue,
        found: SettingValue,
        plates: Vec<PlateId>,
        deliberate: bool,
    },
    PlateSettingChanged {
        plate: PlateId,
        setting: String,
        written: Option<SettingValue>,
        found: Option<SettingValue>,
    },
    OverrideChanged {
        object: ObjectId,
        part: Option<PartId>,
        plates: Vec<PlateId>,
        setting: String,
        written: Option<SettingValue>,
        found: SettingValue,
    },
    OverrideRemoved {
        object: ObjectId,
        part: Option<PartId>,
        plates: Vec<PlateId>,
        setting: String,
        written: SettingValue,
    },
    ColorChanged { plate: PlateId, slot: usize, written: Color, found: Color },
    FilamentChanged { plate: PlateId, slot: usize, written: FilamentRecord, found: FilamentRecord },
    SlotAdded { plate: PlateId, slot: usize, color: Color },
    CustomGcode { place: SettingPlace, setting: String, value: SettingValue, known: Option<SettingValue> },
}

impl Notice {
    pub fn importance(&self) -> Importance {
        match self {
            Self::ProjectDamaged { .. }
            | Self::ProjectNewer { .. }
            | Self::ProjectMissing
            | Self::CheckPlate { .. }
            | Self::ObjectAmbiguous { .. }
            | Self::CustomGcode { .. } => Importance::Check,
            Self::PlateDetached { .. }
            | Self::UnitCountChanged { .. }
            | Self::OverrideChanged { .. }
            | Self::ProjectSettingChanged { deliberate: true, .. }
            | Self::PlateSettingChanged { found: Some(_), .. } => Importance::Choice,
            Self::ProjectSettingChanged { deliberate: false, .. } | Self::PlateSettingChanged { found: None, .. } => {
                Importance::Detail
            }
            Self::ProfileRepaired { .. }
            | Self::PlateAdded { .. }
            | Self::PieceMoved { .. }
            | Self::ObjectRemoved { .. }
            | Self::ObjectUnlinked { .. }
            | Self::OverrideRemoved { .. }
            | Self::ColorChanged { .. }
            | Self::FilamentChanged { .. }
            | Self::SlotAdded { .. } => Importance::Information,
        }
    }
}
