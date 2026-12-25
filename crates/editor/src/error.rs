use std::fmt;

use slicer_model::{ColorId, MachineId, ObjectId, PlacementId, PlateId, ProfileId, ProfileKind, SlotIndex, UnitId};

use crate::{Command, Fix, Item, MissingPlacements, Origin, Revision, StepSummary};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub item: Item,
    pub revision: Revision,
    pub origin: Origin,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    NotFound { item: Item },
    UnknownName { name: String, known: Vec<String> },
    NameTaken { name: String },
    WrongName { name: String, refers_to: Item },
    LastPlate { plate: PlateId },
    LastPart { object: ObjectId },
    ObjectNotPlaced { object: ObjectId },
    ObjectWithoutParts,
    ColorsNotDeclared,
    ColorsNotAccounted { object: ObjectId, colors: Vec<ColorId> },
    NoSuchShelfSlot { slot: SlotIndex, filaments: usize },
    ShelfInUse { slot: SlotIndex, pieces: Vec<PlacementId> },
    ShelfFull { maximum: usize },
    UnknownColors { object: ObjectId, colors: Vec<ColorId>, needed: Vec<ColorId> },
    NoSuchSlot { plate: PlateId, slot: SlotIndex, colors: usize },
    ColorInUse { plate: PlateId, slot: SlotIndex, pieces: Vec<PlacementId>, settings: Vec<String>, is_reserved: bool },
    NoMatchingFilament { plate: PlateId, setting: String, slot: SlotIndex },
    TooManyPaletteColors { plate: PlateId, colors: usize, maximum: usize },
    InvalidOrder { plate: PlateId, colors: usize },
    InvalidMerge { plate: PlateId, slot: SlotIndex },
    TooManyColors { plate: PlateId, machine: MachineId, colors: usize, places: usize },
    UnknownMachine { machine: MachineId, known: Vec<MachineId> },
    NoSuchPlace { machine: MachineId, place: u8, places: usize },
    UnknownSetting { key: String },
    WrongSettingShape { key: String },
    UnknownProfile { profile: ProfileId },
    WrongProfileKind { profile: ProfileId, expected: ProfileKind },
    ProfileConflict { profile: ProfileId },
    UnmappedColors { object: ObjectId, piece: Option<PlacementId>, plate: Option<PlateId>, colors: Vec<ColorId> },
    NoMatchingColor { piece: PlacementId, plate: PlateId, colors: Vec<ColorId> },
    InvalidTransform,
    ShapeDiffers { object: ObjectId, piece: Option<PlacementId> },
    PositionsNeeded { unit: UnitId, missing: Vec<MissingPlacements> },
    WouldEmptyPlate { unit: UnitId, plate: PlateId },
    InvalidMesh,
    InvalidPaint { triangle: usize, triangles: usize },
    InvalidPurge { plate: PlateId, colors: usize },
    Stale { base: Revision, current: Revision, conflicts: Vec<Conflict> },
    UnknownRevision { revision: Revision, current: Revision },
    PersonBusy { items: Vec<Item> },
    ClaudePaused,
    NothingToUndo,
    NothingToRedo,
    ChangedSince { step: StepSummary, since: Vec<StepSummary> },
    UndoneByPerson { step: StepSummary },
    HistoryBroken { item: Item },
}

impl ErrorKind {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotFound { .. } => "not_found",
            Self::UnknownName { .. } => "unknown_name",
            Self::NameTaken { .. } => "name_taken",
            Self::WrongName { .. } => "wrong_name",
            Self::LastPlate { .. } => "last_plate",
            Self::LastPart { .. } => "last_part",
            Self::ObjectNotPlaced { .. } => "object_not_placed",
            Self::ObjectWithoutParts => "object_without_parts",
            Self::ColorsNotDeclared => "colors_not_declared",
            Self::ColorsNotAccounted { .. } => "colors_not_accounted",
            Self::NoSuchShelfSlot { .. } => "no_such_shelf_filament",
            Self::ShelfInUse { .. } => "shelf_in_use",
            Self::ShelfFull { .. } => "shelf_full",
            Self::UnknownColors { .. } => "unknown_colors",
            Self::NoSuchSlot { .. } => "no_such_color",
            Self::ColorInUse { .. } => "color_in_use",
            Self::NoMatchingFilament { .. } => "no_matching_filament",
            Self::TooManyPaletteColors { .. } => "too_many_palette_colors",
            Self::InvalidOrder { .. } => "invalid_order",
            Self::InvalidMerge { .. } => "invalid_merge",
            Self::TooManyColors { .. } => "too_many_colors",
            Self::UnknownMachine { .. } => "unknown_machine",
            Self::NoSuchPlace { .. } => "no_such_place",
            Self::UnknownSetting { .. } => "unknown_setting",
            Self::WrongSettingShape { .. } => "wrong_setting_shape",
            Self::UnknownProfile { .. } => "unknown_profile",
            Self::WrongProfileKind { .. } => "wrong_profile_kind",
            Self::ProfileConflict { .. } => "profile_conflict",
            Self::UnmappedColors { .. } => "unmapped_colors",
            Self::NoMatchingColor { .. } => "no_matching_color",
            Self::InvalidTransform => "invalid_transform",
            Self::ShapeDiffers { .. } => "shape_differs",
            Self::PositionsNeeded { .. } => "positions_needed",
            Self::WouldEmptyPlate { .. } => "would_empty_plate",
            Self::InvalidMesh => "invalid_mesh",
            Self::InvalidPaint { .. } => "invalid_paint",
            Self::InvalidPurge { .. } => "invalid_purge",
            Self::Stale { .. } => "stale",
            Self::UnknownRevision { .. } => "unknown_revision",
            Self::PersonBusy { .. } => "person_busy",
            Self::ClaudePaused => "claude_paused",
            Self::NothingToUndo => "nothing_to_undo",
            Self::NothingToRedo => "nothing_to_redo",
            Self::ChangedSince { .. } => "changed_since",
            Self::UndoneByPerson { .. } => "undone_by_person",
            Self::HistoryBroken { .. } => "history_broken",
        }
    }

    pub(crate) fn concerns(&self) -> Vec<Item> {
        match self {
            Self::NotFound { item } => vec![item.clone()],
            Self::NoSuchSlot { plate, .. }
            | Self::InvalidOrder { plate, .. }
            | Self::InvalidMerge { plate, .. }
            | Self::InvalidPurge { plate, .. }
            | Self::TooManyPaletteColors { plate, .. } => vec![Item::Palette(plate.clone())],
            Self::TooManyColors { plate, .. } => {
                vec![Item::Palette(plate.clone()), Item::Machine(plate.clone()), Item::Pieces(plate.clone())]
            }
            Self::NoMatchingFilament { plate, .. } => vec![Item::Palette(plate.clone())],
            Self::ColorInUse { plate, pieces, .. } => [Item::Palette(plate.clone()), Item::Settings(plate.clone())]
                .into_iter()
                .chain(pieces.iter().flat_map(|piece| [Item::Piece(piece.clone()), Item::PieceColors(piece.clone())]))
                .collect(),
            Self::NoSuchShelfSlot { .. } | Self::ShelfInUse { .. } => vec![Item::Shelf],
            Self::UnknownColors { object, .. } => vec![Item::Object(object.clone())],
            Self::UnmappedColors { object, piece, .. } => std::iter::once(Item::Object(object.clone()))
                .chain(piece.iter().map(|piece| Item::PieceColors(piece.clone())))
                .collect(),
            Self::NoMatchingColor { piece, plate, .. } => {
                vec![Item::PieceColors(piece.clone()), Item::Palette(plate.clone())]
            }
            Self::ShapeDiffers { object, piece } => std::iter::once(Item::Object(object.clone()))
                .chain(piece.iter().map(|piece| Item::Piece(piece.clone())))
                .collect(),
            Self::PositionsNeeded { unit, .. } => vec![Item::Unit(unit.clone())],
            Self::WouldEmptyPlate { unit, plate } => vec![Item::Unit(unit.clone()), Item::Pieces(plate.clone())],
            Self::LastPart { object } => vec![Item::Object(object.clone())],
            Self::LastPlate { .. } => vec![Item::PlateOrder],
            _ => Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct EditError {
    pub command: Option<usize>,
    pub kind: Box<ErrorKind>,
    pub fixes: Vec<Fix>,
}

impl From<ErrorKind> for EditError {
    fn from(kind: ErrorKind) -> Self {
        Self { command: None, kind: Box::new(kind), fixes: Vec::new() }
    }
}

impl EditError {
    pub(crate) fn with_removal(mut self, command: &Command) -> Self {
        for fix in &mut self.fixes {
            if let Fix::Replace(commands) = fix {
                commands.push(command.clone());
            }
        }
        self
    }

    pub(crate) fn with(mut self, fix: Fix) -> Self {
        self.fixes.push(fix);
        self
    }
}

impl fmt::Display for EditError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.kind.code())?;
        if let Some(command) = self.command {
            write!(formatter, " in command {command}")?;
        }
        write!(formatter, ": {:?}", self.kind)
    }
}

impl std::error::Error for EditError {}
