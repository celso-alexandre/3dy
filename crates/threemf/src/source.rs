use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use slicer_model::{Document, Object, PaletteSlot, Part, PlacementId, Plate, PlateId, Transform, pieces_on_plates};
use slicer_package::Package;

use crate::config_file::{self, LayerCode};
use crate::grid::Grid;
use crate::save::attached::TEXT_BY_OBJECT;
use crate::settings::{Profiles, ProjectFile, is_same_use};
use crate::xml::{Element, Tree};

pub const MAIN_CONFIG: &str = "Metadata/model_settings.config";
pub const PROJECT_CONFIG: &str = "Metadata/project_settings.config";
pub const RANGES: &str = "Metadata/layer_config_ranges.xml";
pub const LAYER_CHANGES: &str = "Metadata/custom_gcode_per_layer.xml";
pub const SPARE_ENDING: &str = ".spare";
pub const DEFAULT_MODEL: &str = "3D/3dmodel.model";

#[derive(Clone, Debug)]
pub struct SourceObject {
    pub id: u32,
    pub index: usize,
    pub token: Option<String>,
    pub object: Object,
}

#[derive(Clone, Debug)]
pub struct SourceItem {
    pub object: u32,
    pub instance: usize,
    pub placement: PlacementId,
    pub plate: Option<usize>,
    pub relative: Transform,
    pub identify: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct SourcePlate {
    pub number: u32,
    pub plate: PlateId,
    pub filaments: Vec<u8>,
}

pub type MovedMeshes = HashMap<(String, u32), String>;

#[derive(Clone, Debug)]
pub struct Source {
    pub(crate) package: Package,
    pub(crate) baseline: Document,
    pub(crate) loaded: Document,
    pub(crate) model_entry: String,
    pub(crate) unit: f64,
    pub(crate) grid: Grid,
    pub(crate) order: Vec<u32>,
    pub(crate) used_identifiers: BTreeSet<u32>,
    pub(crate) objects: Vec<SourceObject>,
    pub(crate) items: Vec<Option<SourceItem>>,
    pub(crate) plates: Vec<SourcePlate>,
    pub(crate) slots: Vec<PaletteSlot>,
    pub(crate) shelf: Vec<u8>,
    pub(crate) moved: MovedMeshes,
    pub(crate) project: Option<ProjectFile>,
}

impl Source {
    pub fn package(&self) -> &Package {
        &self.package
    }

    pub fn accept(&mut self, document: &Document) {
        for (own, plate) in self.plates.iter_mut().zip(&document.plates) {
            own.plate = plate.id.clone();
        }
        self.baseline = document.clone();
    }

    pub fn pauses(&self, plate: &Plate) -> usize {
        let Some(number) = self.number_of(plate) else { return 0 };
        let bytes = self.package.bytes(LAYER_CHANGES).unwrap_or_default();
        config_file::pauses(&bytes, number)
    }

    pub fn layer_codes(&self, plate: &Plate) -> Vec<LayerCode> {
        let Some(number) = self.number_of(plate) else { return Vec::new() };
        config_file::layer_codes(&self.package.bytes(LAYER_CHANGES).unwrap_or_default(), number)
    }

    pub fn attachments(&self, object: &Object) -> Vec<Vec<u8>> {
        let by_id = self.objects.iter().find(|known| known.object.id == object.id);
        let by_source = || self.objects.iter().find(|known| object.source.is_some() && known.object.source == object.source);
        let Some(index) = by_id.or_else(by_source).map(|known| known.index) else { return Vec::new() };
        let mut found = Vec::new();
        for entry in TEXT_BY_OBJECT {
            let bytes = self.package.bytes(entry).unwrap_or_default();
            let text = String::from_utf8_lossy(&bytes);
            let own = |line: &str| {
                let (number, rest) = line.strip_prefix("object_id=")?.split_once('|')?;
                (number.trim().parse() == Ok(index) && !rest.trim().is_empty()).then(|| rest.trim().as_bytes().to_vec())
            };
            found.extend(text.lines().filter_map(own));
        }
        let bytes = self.package.bytes(RANGES).unwrap_or_default();
        if let Ok(tree) = Tree::parse(&bytes, &[]) {
            let own = tree.root().into_iter().flat_map(Element::elements).filter(|known| known.is("object") && known.number("id") == Some(index as u32));
            found.extend(own.flat_map(Element::elements).filter(|range| range.is("range")).map(|range| range.pieces().concat()));
        }
        found
    }

    pub fn has_own_order(&self, plate: &Plate) -> bool {
        self.number_of(plate).is_some_and(|number| {
            let bytes = self.package.bytes(MAIN_CONFIG).unwrap_or_default();
            config_file::has_own_order(&bytes, number)
        })
    }

    fn number_of(&self, plate: &Plate) -> Option<u32> {
        let known = |id: &PlateId| self.plates.iter().find(|own| own.plate == *id).map(|own| own.number);
        known(&plate.id).or_else(|| plate.copied_from.iter().find_map(known))
    }

    pub(crate) fn keeps_numbering(&self, object: &Object) -> bool {
        if self.loaded.objects.contains_key(&object.id) {
            return true;
        }
        self.objects.iter().map(|known| &known.object).any(|known| {
            known.source == object.source
                && known.color == object.color
                && known.parts.len() == object.parts.len()
                && known.parts.iter().zip(&object.parts).all(|(first, second)| {
                    first.color == second.color
                        && (Arc::ptr_eq(&first.paint, &second.paint) || first.paint == second.paint)
                })
        })
    }

    pub fn is_unchanged(&self, document: &Document) -> bool {
        same_document(&self.baseline, document)
    }
}

pub fn same_part(first: &Part, second: &Part) -> bool {
    first.id == second.id
        && first.name == second.name
        && first.kind == second.kind
        && first.transform == second.transform
        && first.color == second.color
        && first.overrides == second.overrides
        && (Arc::ptr_eq(&first.mesh, &second.mesh) || first.mesh == second.mesh)
        && (Arc::ptr_eq(&first.paint, &second.paint) || first.paint == second.paint)
}

pub fn same_object(first: &Object, second: &Object) -> bool {
    first.id == second.id
        && first.name == second.name
        && first.color == second.color
        && first.overrides == second.overrides
        && first.reserved_colors == second.reserved_colors
        && first.parts.len() == second.parts.len()
        && first.parts.iter().zip(&second.parts).all(|(first, second)| same_part(first, second))
}

fn has_only_implied_units(document: &Document) -> bool {
    let placed = pieces_on_plates(document);
    document.units.values().all(|unit| match unit.members.as_slice() {
        [only] if unit.full.is_none() => only.quantity.get() == 1 && unit.count == placed.get(&only.object).copied().unwrap_or(0),
        _ => false,
    })
}

fn same_document(first: &Document, second: &Document) -> bool {
    first.id == second.id
        && (first.units == second.units || (has_only_implied_units(first) && has_only_implied_units(second)))
        && first.unplaced == second.unplaced
        && same_plates(first, &first.plates, second, &second.plates)
        && same_plates(first, &first.detached, second, &second.detached)
        && first.shelf.len() == second.shelf.len()
        && first.shelf.iter().zip(&second.shelf).all(|(own, other)| {
            (own.name == other.name && own.feeder_place == other.feeder_place)
                && same_filament((own, &first.profiles), (other, &second.profiles))
        })
        && first.objects.len() == second.objects.len()
        && first.objects.values().zip(second.objects.values()).all(|(first, second)| same_object(first, second))
}

fn same_plates(first: &Document, own: &[Plate], second: &Document, other: &[Plate]) -> bool {
    let same_slots = |own: &Plate, other: &Plate| {
        let other = &other.settings.palette;
        own.settings.palette.iter().zip(other).all(|(own, other)| (&own.name, own.feeder_place) == (&other.name, other.feeder_place))
    };
    own.len() == other.len()
        && own.iter().zip(other).all(|(own, other)| {
            (&own.id, &own.label, &own.machine) == (&other.id, &other.label, &other.machine)
                && same_contents((own, &first.profiles), (other, &second.profiles))
                && same_slots(own, other)
        })
}

pub fn same_contents((first, own): (&Plate, &Profiles), (second, other): (&Plate, &Profiles)) -> bool {
    first.placements == second.placements
        && first.reserved_slots == second.reserved_slots
        && is_same_use((&first.settings.printer, own), (&second.settings.printer, other))
        && is_same_use((&first.settings.process, own), (&second.settings.process, other))
        && first.settings.plate_type == second.settings.plate_type
        && first.settings.purge == second.settings.purge
        && first.settings.palette.len() == second.settings.palette.len()
        && first
            .settings
            .palette
            .iter()
            .zip(&second.settings.palette)
            .all(|(first, second)| same_filament((first, own), (second, other)))
}

pub fn same_filament(
    (first, own): (&PaletteSlot, &Profiles),
    (second, other): (&PaletteSlot, &Profiles),
) -> bool {
    first.color == second.color && is_same_use((&first.filament, own), (&second.filament, other))
}
