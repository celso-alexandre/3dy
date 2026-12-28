use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

pub mod exchange;
mod paint;
pub mod private;
pub mod shared;
mod units;

pub use paint::{Paint, PaintCode};
pub use units::{group_different_pieces, loose_pieces, whole_units_on, pieces_on_plates, settle_units};

macro_rules! identifier {
    ($($name:ident),+ $(,)?) => {
        $(
            #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
            #[serde(transparent)]
            pub struct $name(pub String);
        )+
    };
}

identifier!(DocumentId, PlateId, ObjectId, PartId, PlacementId, ProfileId, MachineId, UnitId);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ColorId(pub u8);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SlotIndex(pub u8);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SettingValue {
    One(String),
    Many(Vec<String>),
}

pub type Settings = BTreeMap<String, SettingValue>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProfileKind {
    Printer,
    Process,
    Filament,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub kind: ProfileKind,
    pub name: String,
    pub source: String,
    pub source_version: String,
    pub values: Settings,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileUse {
    pub profile: ProfileId,
    pub changes: Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Color {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
    pub alpha: u8,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaletteSlot {
    pub color: Color,
    pub name: String,
    pub feeder_place: Option<u8>,
    pub filament: ProfileUse,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Purge {
    pub multiplier: String,
    pub volumes: Vec<Vec<String>>,
    pub into_infill: bool,
    pub into_objects: bool,
    pub into_support: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlateSettings {
    pub printer: ProfileUse,
    pub process: ProfileUse,
    pub plate_type: String,
    pub palette: Vec<PaletteSlot>,
    pub purge: Purge,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Transform(pub [f64; 12]);

impl Serialize for Transform {
    fn serialize<Out: serde::Serializer>(&self, out: Out) -> Result<Out::Ok, Out::Error> {
        self.0.map(f64::to_bits).serialize(out)
    }
}

impl<'de> Deserialize<'de> for Transform {
    fn deserialize<In: serde::Deserializer<'de>>(from: In) -> Result<Self, In::Error> {
        <[u64; 12]>::deserialize(from).map(|bits| Self(bits.map(f64::from_bits)))
    }
}

impl Transform {
    pub const IDENTITY: Self = Self([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0]);
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mesh {
    pub vertices: Vec<[f32; 3]>,
    pub triangles: Vec<[u32; 3]>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PartPaint {
    pub color: Paint,
    pub support: Paint,
    pub seam: Paint,
    pub fuzzy: Paint,
    pub finished: Paint,
    pub texture: Option<Arc<Texture>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Texture {
    pub pictures: Vec<KeptPicture>,
    pub places: Vec<u8>,
    pub triangles: u32,
    pub most_colors: u8,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeptPicture {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub png: Vec<u8>,
}

impl Texture {
    pub const MOST_PICTURES: usize = 64;
    pub const LARGEST_PICTURE: usize = 2 << 20;
    pub const LARGEST: usize = 12 << 20;

    pub fn bytes(&self) -> usize {
        self.places.len() + self.pictures.iter().map(|picture| picture.png.len() + picture.name.len()).sum::<usize>()
    }

    pub fn is_sound(&self, triangles: usize) -> bool {
        self.triangles as usize == triangles
            && (1..=Self::MOST_PICTURES).contains(&self.pictures.len())
            && self.pictures.iter().all(|picture| picture.png.len() <= Self::LARGEST_PICTURE)
            && self.bytes() <= Self::LARGEST
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PartKind {
    Normal,
    Negative,
    Modifier,
    SupportBlocker,
    SupportEnforcer,
    Unknown(String),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct MeshSource {
    pub entry: String,
    pub object: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Part {
    pub id: PartId,
    pub name: String,
    pub kind: PartKind,
    #[serde(with = "shared")]
    pub mesh: Arc<Mesh>,
    #[serde(with = "shared")]
    pub paint: Arc<PartPaint>,
    pub transform: Transform,
    pub color: Option<ColorId>,
    pub overrides: Settings,
    pub source: Option<MeshSource>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Object {
    pub id: ObjectId,
    pub name: String,
    pub color: ColorId,
    pub parts: Vec<Part>,
    pub overrides: Settings,
    pub reserved_colors: BTreeSet<ColorId>,
    pub source: Option<MeshSource>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Placement {
    pub id: PlacementId,
    pub object: ObjectId,
    pub transform: Transform,
    pub printable: bool,
    pub color_map: BTreeMap<ColorId, SlotIndex>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Plate {
    pub id: PlateId,
    pub label: String,
    pub machine: Option<MachineId>,
    pub settings: PlateSettings,
    pub reserved_slots: BTreeSet<SlotIndex>,
    pub copied_from: Vec<PlateId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accepted: Vec<Acceptance>,
    pub placements: Vec<Placement>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Acceptance {
    pub warning: String,
    pub content: String,
    pub machine: MachineId,
}

impl Plate {
    pub fn acceptance(&self, warning: &str, content: &str) -> Option<Acceptance> {
        Some(Acceptance { warning: warning.to_owned(), content: content.to_owned(), machine: self.machine.clone()? })
    }

    pub fn has_accepted(&self, warning: &str, content: &str) -> bool {
        self.accepted.iter().any(|known| known.warning == warning && known.content == content && Some(&known.machine) == self.machine.as_ref())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitMember {
    pub object: ObjectId,
    pub quantity: NonZeroU32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unit {
    pub id: UnitId,
    pub members: Vec<UnitMember>,
    pub count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full: Option<Full>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub loose: BTreeSet<PlacementId>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub full_plates: BTreeMap<PlateId, u32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Full {
    pub extra_gap_tenths: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_tight: bool,
}

impl Full {
    pub const TIGHT: Self = Self { extra_gap_tenths: 0, is_tight: true };
    pub const SNUG: Self = Self { extra_gap_tenths: 2, is_tight: true };

    pub fn wider(self) -> Self {
        match (self.is_tight, self.extra_gap_tenths) {
            (true, extra @ (0 | 1)) => Self { extra_gap_tenths: extra + 1, is_tight: true },
            (true, extra) if extra < 30 => Self { extra_gap_tenths: extra / 15 * 15 + 15, is_tight: true },
            (true, _) => Self { extra_gap_tenths: 10, is_tight: false },
            (false, extra) => Self { extra_gap_tenths: extra.saturating_add(30), is_tight: false },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Document {
    pub id: DocumentId,
    pub objects: BTreeMap<ObjectId, Object>,
    pub profiles: BTreeMap<ProfileId, Profile>,
    pub plates: Vec<Plate>,
    pub unplaced: Vec<Placement>,
    pub detached: Vec<Plate>,
    pub shelf: Vec<PaletteSlot>,
    pub units: BTreeMap<UnitId, Unit>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Machine {
    pub id: MachineId,
    pub name: String,
    pub printer_model: String,
    pub places: Vec<String>,
    pub bed: [u32; 3],
    pub nozzle: String,
}

pub const USUAL_NOZZLE: &str = "0.4";

impl Machine {
    pub fn has_nozzle(&self, nozzle: &str) -> bool {
        let read = |text: &str| text.trim().parse::<f64>().ok();
        match (read(&self.nozzle), read(nozzle)) {
            (Some(own), Some(other)) => (own - other).abs() < 0.001,
            _ => true,
        }
    }
}
