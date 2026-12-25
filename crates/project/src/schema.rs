use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use slicer_model::exchange::{Compatibility, FileFilament, FilamentRecord, ObjectToken, WrittenObject, WrittenPlate};
use slicer_model::{
    Acceptance, Color, ColorId, DocumentId, MachineId, ObjectId, PaletteSlot, PartId, Placement, PlacementId, Plate, PlateId,
    PlateSettings, Profile, ProfileId, ProfileUse, Purge, Settings, SlotIndex, Transform, Unit,
};

use crate::freeze::freeze_all;
use slicer_model::private::{is_private, public_settings, public_text};

pub const MAJOR: u32 = 1;
pub const MINOR: u32 = 0;

#[derive(Serialize, Deserialize)]
pub struct Project {
    pub format: String,
    pub version: Version,
    pub generator: String,
    pub document_id: DocumentId,
    pub save_id: String,
    pub profiles: BTreeMap<ProfileId, Profile>,
    pub objects: Vec<SavedObject>,
    pub plates: Vec<SavedPlate>,
    pub unplaced: Vec<SavedPlacement>,
    pub detached: Vec<SavedPlate>,
    pub shelf: Vec<SavedSlot>,
    #[serde(default)]
    pub units: Vec<Unit>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pictures: BTreeMap<String, String>,
    pub written: Written,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
}

#[derive(Serialize, Deserialize)]
pub struct SavedObject {
    pub id: ObjectId,
    pub name: String,
    pub color: ColorId,
    pub colors_hash: String,
    #[serde(default)]
    pub reserved_colors: BTreeSet<ColorId>,
    pub overrides: Settings,
    pub parts: Vec<SavedPart>,
}

#[derive(Serialize, Deserialize)]
pub struct SavedPart {
    pub id: PartId,
    pub name: String,
    pub triangles: usize,
    pub color: Option<ColorId>,
    pub overrides: Settings,
    pub paint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture_source: Option<SavedTexture>,
}

#[derive(Serialize, Deserialize)]
pub struct SavedTexture {
    pub kind: String,
    pub pictures: Vec<SavedPicture>,
    pub most_colors: u8,
    pub places: String,
}

#[derive(Serialize, Deserialize)]
pub struct SavedPicture {
    pub id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Serialize, Deserialize)]
pub struct SavedPlate {
    pub id: PlateId,
    pub label: String,
    pub machine: Option<MachineId>,
    pub settings: SavedSettings,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accepted: Vec<Acceptance>,
    pub placements: Vec<SavedPlacement>,
}

#[derive(Serialize, Deserialize)]
pub struct SavedPlacement {
    pub id: PlacementId,
    pub object: ObjectId,
    pub colors: BTreeMap<ColorId, SlotIndex>,
    pub position: Option<SavedPosition>,
}

#[derive(Serialize, Deserialize)]
pub struct SavedPosition {
    #[serde(serialize_with = "write_transform", deserialize_with = "read_transform")]
    pub transform: Transform,
    pub printable: bool,
}

#[derive(Serialize, Deserialize)]
pub struct SavedSettings {
    pub printer: ProfileUse,
    pub process: ProfileUse,
    pub plate_type: String,
    pub palette: Vec<SavedSlot>,
    pub purge: Purge,
}

#[derive(Serialize, Deserialize)]
pub struct SavedSlot {
    #[serde(serialize_with = "write_color", deserialize_with = "read_color")]
    pub color: Color,
    pub name: String,
    pub feeder_place: Option<u8>,
    pub profile: ProfileId,
    pub changes: Settings,
}

#[derive(Serialize, Deserialize)]
pub struct Written {
    pub filaments: Vec<SavedFilament>,
    pub project: Settings,
    pub plates: Vec<SavedWrittenPlate>,
    pub objects: Vec<SavedWrittenObject>,
}

#[derive(Serialize, Deserialize)]
pub struct SavedFilament {
    pub position: FileFilament,
    #[serde(serialize_with = "write_color", deserialize_with = "read_color")]
    pub color: Color,
    pub kind: String,
    pub preset: String,
}

#[derive(Serialize, Deserialize)]
pub struct SavedWrittenPlate {
    pub id: PlateId,
    pub index: u32,
    pub palette: Vec<FileFilament>,
    pub settings: Settings,
}

#[derive(Serialize, Deserialize)]
pub struct SavedWrittenObject {
    pub token: ObjectToken,
    pub object: ObjectId,
    pub plate: Option<PlateId>,
    pub placements: Vec<PlacementId>,
    pub colors: BTreeMap<ColorId, FileFilament>,
    pub settings: Settings,
    pub parts: Vec<Settings>,
}

impl Project {
    pub fn freeze_profiles(&mut self) -> BTreeMap<ProfileId, ProfileId> {
        let renamed = freeze_all(&mut self.profiles);
        let rename = |id: &mut ProfileId| {
            if let Some(actual) = renamed.get(id) {
                *id = actual.clone();
            }
        };
        for plate in self.plates.iter_mut().chain(&mut self.detached) {
            rename(&mut plate.settings.printer.profile);
            rename(&mut plate.settings.process.profile);
            plate.settings.palette.iter_mut().for_each(|slot| rename(&mut slot.profile));
        }
        self.shelf.iter_mut().for_each(|slot| rename(&mut slot.profile));
        renamed
    }
}

fn public_use(using: &ProfileUse) -> ProfileUse {
    ProfileUse { profile: using.profile.clone(), changes: public_settings(&using.changes) }
}

impl SavedSlot {
    pub fn new(slot: &PaletteSlot) -> Self {
        let using = public_use(&slot.filament);
        Self {
            color: slot.color,
            name: public_text(&slot.name),
            feeder_place: slot.feeder_place,
            profile: using.profile,
            changes: using.changes,
        }
    }

    pub fn restore(&self) -> PaletteSlot {
        PaletteSlot {
            color: self.color,
            name: self.name.clone(),
            feeder_place: self.feeder_place,
            filament: ProfileUse { profile: self.profile.clone(), changes: self.changes.clone() },
        }
    }
}

impl SavedSettings {
    pub fn new(settings: &PlateSettings) -> Self {
        Self {
            printer: public_use(&settings.printer),
            process: public_use(&settings.process),
            plate_type: settings.plate_type.clone(),
            palette: settings.palette.iter().map(SavedSlot::new).collect(),
            purge: settings.purge.clone(),
        }
    }

    pub fn restore(&self) -> PlateSettings {
        PlateSettings {
            printer: self.printer.clone(),
            process: self.process.clone(),
            plate_type: self.plate_type.clone(),
            palette: self.palette.iter().map(SavedSlot::restore).collect(),
            purge: self.purge.clone(),
        }
    }
}

impl SavedPlacement {
    pub fn new(placement: &Placement, with_position: bool) -> Self {
        Self {
            id: placement.id.clone(),
            object: placement.object.clone(),
            colors: placement.color_map.clone(),
            position: with_position.then(|| SavedPosition {
                transform: finite(&placement.transform),
                printable: placement.printable,
            }),
        }
    }
}

fn is_sound(acceptance: &Acceptance) -> bool {
    let is_plain = |text: &str| !text.is_empty() && text.len() <= 64 && text.bytes().all(|letter| letter.is_ascii_alphanumeric() || letter == b'_');
    is_plain(&acceptance.warning) && is_plain(&acceptance.content) && !is_private(&acceptance.machine.0)
}

impl SavedPlate {
    pub fn restore_accepted(&self) -> Vec<Acceptance> {
        const MOST: usize = 64;
        self.accepted.iter().filter(|known| is_sound(known)).take(MOST).cloned().collect()
    }

    pub fn new(plate: &Plate, with_positions: bool) -> Self {
        Self {
            id: plate.id.clone(),
            label: public_text(&plate.label),
            machine: plate.machine.clone().filter(|machine| !is_private(&machine.0)),
            settings: SavedSettings::new(&plate.settings),
            accepted: plate.accepted.iter().filter(|known| is_sound(known)).cloned().collect(),
            placements: plate
                .placements
                .iter()
                .map(|placement| SavedPlacement::new(placement, with_positions))
                .collect(),
        }
    }
}

impl Written {
    pub fn new(compatibility: &Compatibility) -> Self {
        Self {
            filaments: compatibility.filaments.iter().map(SavedFilament::new).collect(),
            project: public_settings(&compatibility.project),
            plates: compatibility.plates.iter().map(SavedWrittenPlate::new).collect(),
            objects: compatibility.objects.iter().map(SavedWrittenObject::new).collect(),
        }
    }
}

impl SavedFilament {
    fn new(record: &FilamentRecord) -> Self {
        Self {
            position: record.position,
            color: record.color,
            kind: public_text(&record.kind),
            preset: public_text(&record.preset),
        }
    }

    pub fn record(&self) -> FilamentRecord {
        FilamentRecord {
            position: self.position,
            color: self.color,
            kind: self.kind.clone(),
            preset: self.preset.clone(),
        }
    }
}

impl SavedWrittenPlate {
    fn new(plate: &WrittenPlate) -> Self {
        Self {
            id: plate.plate.clone(),
            index: plate.index,
            palette: plate.palette.clone(),
            settings: public_settings(&plate.settings),
        }
    }
}

impl SavedWrittenObject {
    fn new(object: &WrittenObject) -> Self {
        Self {
            token: object.token.clone(),
            object: object.object.clone(),
            plate: object.plate.clone(),
            placements: object.placements.clone(),
            colors: object.colors.clone(),
            settings: public_settings(&object.settings),
            parts: object.parts.iter().map(public_settings).collect(),
        }
    }
}

fn finite(transform: &Transform) -> Transform {
    Transform(transform.0.map(|value| if value.is_finite() { value } else { 0.0 }))
}

fn write_transform<S: Serializer>(transform: &Transform, serializer: S) -> Result<S::Ok, S::Error> {
    let numbers: Vec<String> = transform.0.iter().map(ToString::to_string).collect();
    serializer.serialize_str(&numbers.join(" "))
}

fn read_transform<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Transform, D::Error> {
    let text = String::deserialize(deserializer)?;
    let numbers: Option<Vec<f64>> = text
        .split(' ')
        .map(|number| number.parse().ok().filter(|value: &f64| value.is_finite()))
        .collect();
    numbers
        .and_then(|numbers| <[f64; 12]>::try_from(numbers).ok())
        .map(Transform)
        .ok_or_else(|| serde::de::Error::custom("a transform needs 12 finite numbers"))
}

fn write_color<S: Serializer>(color: &Color, serializer: S) -> Result<S::Ok, S::Error> {
    let Color { red, green, blue, alpha } = color;
    serializer.collect_str(&format_args!("#{red:02X}{green:02X}{blue:02X}{alpha:02X}"))
}

fn read_color<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Color, D::Error> {
    let text = String::deserialize(deserializer)?;
    text.strip_prefix('#')
        .filter(|digits| digits.len() == 8 && digits.bytes().all(|digit| digit.is_ascii_hexdigit()))
        .and_then(|digits| u32::from_str_radix(digits, 16).ok())
        .map(|value| {
            let [red, green, blue, alpha] = value.to_be_bytes();
            Color { red, green, blue, alpha }
        })
        .ok_or_else(|| serde::de::Error::custom("a color needs the form #RRGGBBAA"))
}
