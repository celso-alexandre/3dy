use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use slicer_model::Full;
use slicer_model::{
    Acceptance, Color, ColorId, MachineId, Mesh, Object, ObjectId, PaletteSlot, Part, PartId, PartKind, PartPaint, PlacementId,
    PlateId, PlateSettings, Profile, ProfileId, ProfileUse, Settings, SlotIndex, Transform, UnitId,
};

use crate::{Item, Origin, Revision};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct GestureId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Target<Identifier> {
    Existing(Identifier),
    New(String),
}

pub type PlateTarget = Target<PlateId>;
pub type PieceTarget = Target<PlacementId>;
pub type PartTarget = Target<PartId>;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ObjectTarget {
    Existing(ObjectId),
    New(String),
    OfPiece(PieceTarget),
}

impl<Identifier> From<Identifier> for Target<Identifier> {
    fn from(identifier: Identifier) -> Self {
        Self::Existing(identifier)
    }
}

impl From<ObjectId> for ObjectTarget {
    fn from(identifier: ObjectId) -> Self {
        Self::Existing(identifier)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum UnitTarget {
    Existing(UnitId),
    New(String),
    OfObject(ObjectTarget),
}

impl From<UnitId> for UnitTarget {
    fn from(identifier: UnitId) -> Self {
        Self::Existing(identifier)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MemberPositions {
    pub object: ObjectTarget,
    pub plate: Option<PlateTarget>,
    pub transforms: Vec<Transform>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Section {
    Printer,
    Process,
    Filament(SlotIndex),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Copied {
    PrinterProfile,
    ProcessProfile,
    Settings { section: Section, keys: Vec<String> },
    PlateType,
    PurgeOptions,
    Palette,
    Machine,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotChange {
    pub color: Option<Color>,
    pub name: Option<String>,
    pub filament: Option<ProfileUse>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurgeChange {
    pub multiplier: Option<String>,
    pub volumes: Option<Vec<Vec<String>>>,
    pub into_infill: Option<bool>,
    pub into_objects: Option<bool>,
    pub into_support: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Command {
    AddProfiles {
        profiles: Vec<(ProfileId, Profile)>,
    },
    SetShelf {
        shelf: Vec<PaletteSlot>,
    },

    AddPlate {
        name: Option<String>,
        at: Option<usize>,
        label: String,
        machine: Option<MachineId>,
        settings: Box<PlateSettings>,
    },
    DuplicatePlate {
        name: Option<String>,
        plate: PlateTarget,
        at: Option<usize>,
        label: String,
        with_pieces: bool,
    },
    DuplicatePlateUnlinked {
        name: Option<String>,
        plate: PlateTarget,
        at: Option<usize>,
        label: String,
    },
    RenamePlate {
        plate: PlateTarget,
        label: String,
    },
    AcceptWarning {
        plate: PlateTarget,
        acceptance: Acceptance,
        is_accepted: bool,
    },
    MovePlate {
        plate: PlateTarget,
        to: usize,
    },
    RemovePlate {
        plate: PlateTarget,
    },
    ReattachPlate {
        plate: PlateId,
        at: Option<usize>,
        with_pieces: bool,
    },
    DiscardDetached {
        plate: PlateId,
    },
    SetMachine {
        plate: PlateTarget,
        machine: Option<MachineId>,
    },

    SetProfile {
        plate: PlateTarget,
        section: Section,
        profile: ProfileUse,
    },
    ChangeSettings {
        plate: PlateTarget,
        section: Section,
        set: Settings,
        reset: Vec<String>,
    },
    SetPlateType {
        plate: PlateTarget,
        plate_type: String,
    },
    SetPurge {
        plate: PlateTarget,
        change: PurgeChange,
    },
    CopySettings {
        from: PlateTarget,
        to: Vec<PlateTarget>,
        what: Vec<Copied>,
    },

    ChangeColor {
        plate: PlateTarget,
        slot: SlotIndex,
        change: SlotChange,
    },
    AddColor {
        plate: PlateTarget,
        slot: PaletteSlot,
    },
    RemoveColor {
        plate: PlateTarget,
        slot: SlotIndex,
        replacement: Option<SlotIndex>,
    },
    RemoveUnusedColors {
        plate: PlateTarget,
    },
    ReorderColors {
        plate: PlateTarget,
        order: Vec<SlotIndex>,
    },
    MergeColors {
        plate: PlateTarget,
        into: BTreeMap<SlotIndex, SlotIndex>,
    },
    SetPalette {
        plate: PlateTarget,
        palette: Vec<PaletteSlot>,
    },
    SetFeederPlaces {
        plate: PlateTarget,
        places: BTreeMap<SlotIndex, Option<u8>>,
    },

    AddObject {
        name: Option<String>,
        object: Box<Object>,
        colors: BTreeSet<ColorId>,
    },
    AddPiece {
        name: Option<String>,
        plate: Option<PlateTarget>,
        object: ObjectTarget,
        transform: Transform,
        color_map: BTreeMap<ColorId, SlotIndex>,
    },
    CopyPiece {
        name: Option<String>,
        piece: PieceTarget,
        transforms: Vec<Transform>,
    },
    RemovePieces {
        pieces: Vec<PieceTarget>,
    },
    MovePiece {
        piece: PieceTarget,
        to: Option<PlateTarget>,
        transform: Option<Transform>,
        color_map: Option<BTreeMap<ColorId, SlotIndex>>,
    },
    SetTransforms {
        transforms: Vec<(PieceTarget, Transform)>,
    },
    SetPrintable {
        piece: PieceTarget,
        printable: bool,
    },
    SetColorMap {
        piece: PieceTarget,
        colors: BTreeMap<ColorId, SlotIndex>,
    },
    Separate {
        name: Option<String>,
        placements: Vec<PieceTarget>,
    },
    Reshape {
        object: ObjectTarget,
        change: [f64; 9],
    },
    MatchShapes {
        piece: PieceTarget,
    },

    SetUnitCount {
        name: Option<String>,
        unit: UnitTarget,
        count: NonZeroU32,
        positions: Vec<MemberPositions>,
    },
    SetPlateUnitCount {
        name: Option<String>,
        unit: UnitTarget,
        plate: PlateTarget,
        count: NonZeroU32,
        positions: Vec<MemberPositions>,
    },
    AddLoose {
        name: Option<String>,
        unit: UnitTarget,
        positions: Vec<MemberPositions>,
    },
    SetUnitFull {
        unit: UnitTarget,
        full: Option<Full>,
        plates: Vec<PlateId>,
    },
    JoinUnits {
        into: UnitTarget,
        units: Vec<UnitTarget>,
        positions: Vec<MemberPositions>,
    },
    LeaveUnit {
        name: Option<String>,
        object: ObjectTarget,
    },
    SetMemberQuantity {
        object: ObjectTarget,
        quantity: NonZeroU32,
    },

    RenameObject {
        object: ObjectTarget,
        name: String,
    },
    SetObjectColor {
        object: ObjectTarget,
        color: ColorId,
    },
    ChangeOverrides {
        object: ObjectTarget,
        part: Option<PartTarget>,
        set: Settings,
        reset: Vec<String>,
    },
    AddPart {
        name: Option<String>,
        object: ObjectTarget,
        part: Box<Part>,
        colors: BTreeSet<ColorId>,
    },
    RemovePart {
        object: ObjectTarget,
        part: PartTarget,
    },
    RenamePart {
        object: ObjectTarget,
        part: PartTarget,
        name: String,
    },
    SetPartKind {
        object: ObjectTarget,
        part: PartTarget,
        kind: PartKind,
        colors: BTreeSet<ColorId>,
    },
    SetPartColor {
        object: ObjectTarget,
        part: PartTarget,
        color: Option<ColorId>,
    },
    SetPartTransform {
        object: ObjectTarget,
        part: PartTarget,
        transform: Transform,
    },
    ReplaceMesh {
        object: ObjectTarget,
        part: PartTarget,
        #[serde(with = "slicer_model::shared")]
        mesh: Arc<Mesh>,
        #[serde(with = "slicer_model::shared")]
        paint: Arc<PartPaint>,
        colors: BTreeSet<ColorId>,
    },
    ApplyPaint {
        object: ObjectTarget,
        part: PartTarget,
        #[serde(with = "slicer_model::shared")]
        paint: Arc<PartPaint>,
        colors: BTreeSet<ColorId>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Batch {
    pub label: String,
    pub origin: Origin,
    pub base: Option<Revision>,
    pub depends_on: Vec<Item>,
    pub gesture: Option<GestureId>,
    pub commands: Vec<Command>,
}

impl Batch {
    pub fn new(origin: Origin, label: impl Into<String>, commands: Vec<Command>) -> Self {
        Self { label: label.into(), origin, base: None, depends_on: Vec::new(), gesture: None, commands }
    }

    pub fn based_on(mut self, revision: Revision) -> Self {
        self.base = Some(revision);
        self
    }

    pub fn depending_on(mut self, items: impl IntoIterator<Item = Item>) -> Self {
        self.depends_on.extend(items);
        self
    }

    pub fn in_gesture(mut self, gesture: GestureId) -> Self {
        self.gesture = Some(gesture);
        self
    }
}
