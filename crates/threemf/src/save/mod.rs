pub(crate) mod attached;
mod config;
mod filaments;
mod mesh;
mod model;
mod objects;
mod project;

use std::collections::BTreeMap;
use std::path::Path;

use slicer_model::exchange::{
    Compatibility, FileFilament, ObjectToken, PROJECT_ENTRY, WrittenObject, WrittenPlate,
};
use slicer_model::{ColorId, Document, Plate, PlateId, SlotIndex};
use slicer_package::Package;

use crate::budget;
use crate::config_file::{piece_settings, plate_settings, read_object, read_plate, value};
use crate::error::{SaveError, Warning};
use crate::grid::{Grid, printable_area};
use crate::load::{copy_names, part_settings};
use crate::settings::{ProjectFile, effective_value, list};
use crate::source::{DEFAULT_MODEL, MAIN_CONFIG, PROJECT_CONFIG, Source, same_contents, same_filament, same_object};
use crate::xml::{Element, Tree};
use attached::AttachedEdit;
use config::{ConfigEdit, EMPTY_CONFIG};
use filaments::FileFilaments;
use model::{EMPTY_MODEL, ModelEdit, WrittenModel, add_relation, edit_relations};
use objects::{Group, Planner};
use project::ProjectEdit;

pub use filaments::MAXIMUM_FILE_FILAMENTS;

const CONTENT_TYPES: &str = "[Content_Types].xml";
const EMPTY_TYPES: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\n</Types>";
const MUST_PRESERVE: &str = "http://schemas.openxmlformats.org/package/2006/relationships/mustpreserve";
const MODEL_RELATION: &str = "http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel";

#[derive(Clone, Debug, Default)]
pub struct Saved {
    pub compatibility: Option<Compatibility>,
    pub warnings: Vec<Warning>,
}

pub fn save(
    document: &Document,
    source: Option<&Source>,
    project: &dyn Fn(&Compatibility) -> Vec<u8>,
    path: &Path,
) -> Result<Saved, SaveError> {
    save_when(document, source, project, path, &|| Ok(()))
}

pub fn save_when(
    document: &Document,
    source: Option<&Source>,
    project: &dyn Fn(&Compatibility) -> Vec<u8>,
    path: &Path,
    may_replace: &dyn Fn() -> std::io::Result<()>,
) -> Result<Saved, SaveError> {
    if let Some(source) = source
        && source.is_unchanged(document)
    {
        source.package.write_when(path, may_replace)?;
        return Ok(Saved::default());
    }
    let (package, saved) = build(document, source, project, MAXIMUM_FILE_FILAMENTS, false)?;
    package.write_when(path, may_replace)?;
    Ok(saved)
}

pub fn save_in_order(document: &Document, source: Option<&Source>, path: &Path) -> Result<Saved, SaveError> {
    let (package, saved) = build(document, source, &|_| Vec::new(), MAXIMUM_FILE_FILAMENTS, true)?;
    package.write(path)?;
    Ok(saved)
}

pub fn save_copy(
    document: &Document,
    source: Option<&Source>,
    project: &dyn Fn(&Compatibility) -> Vec<u8>,
    path: &Path,
) -> Result<(), SaveError> {
    let (package, _) = build(document, source, project, usize::from(u8::MAX), false)?;
    Ok(package.write(path)?)
}

fn build(
    document: &Document,
    source: Option<&Source>,
    project: &dyn Fn(&Compatibility) -> Vec<u8>,
    limit: usize,
    is_in_order: bool,
) -> Result<(Package, Saved), SaveError> {
    check(document)?;
    let mut warnings = Vec::new();
    let mut package = source.map_or_else(new_package, |source| source.package.clone());
    settle_repeated(&mut package)?;
    let entry = source.map_or(DEFAULT_MODEL, |source| source.model_entry.as_str());
    let matches = match_plates(document, source);
    let filaments = filaments::plan(document, source, &matches, limit, is_in_order, &mut warnings)?;
    let edit = ProjectEdit { document, source, filaments: &filaments, matches: &matches, warnings: &mut warnings };
    let mut values = edit.run()?;
    let grid = grid(document, source);
    if document.plates.len() > 1 && !values.contains_key("printable_area") {
        let [width, depth] = grid.bed;
        let corners = ["0x0".to_string(), format!("{width}x0"), format!("{width}x{depth}"), format!("0x{depth}")];
        values.insert("printable_area".into(), corners.into_iter().map(serde_json::Value::String).collect());
    }
    let first_printer = &document.plates[0].settings.printer.profile;
    let printer = |plate: &Plate| document.profiles.get(&plate.settings.printer.profile).map(|profile| &profile.name);
    if document.plates.iter().any(|plate| {
        plate.settings.printer.profile != *first_printer && printer(plate) != printer(&document.plates[0])
    }) {
        warnings.push(Warning::DifferentPrinters);
    }

    let planner =
        Planner { document, source, filaments: &filaments, warnings: &mut warnings };
    let (mut groups, meshes) = planner.plan()?;
    let edit = ModelEdit { source, entry, grid: &grid, matches: &matches, meshes: &meshes, package: &mut package };
    let model = edit.run(&mut groups)?;

    let stale: Vec<bool> =
        (0..document.plates.len()).map(|index| is_stale(document, source, &filaments, &matches, index)).collect();
    let origins: Vec<Option<usize>> = document
        .plates
        .iter()
        .zip(&matches)
        .map(|(plate, found)| {
            let is_origin = |id: &PlateId| source?.plates.iter().position(|known| known.plate == *id);
            found.or_else(|| plate.copied_from.iter().find_map(is_origin))
        })
        .collect();
    let numbers = Numbers { document, source, filaments: &filaments, matches: &origins };
    let plate_number = |plate: usize, filament: u8| numbers.on_plate(plate, filament);

    let config_bytes =
        if package.contains(MAIN_CONFIG) { package.bytes(MAIN_CONFIG)? } else { EMPTY_CONFIG.as_bytes().to_vec() };
    let mut tree = match Tree::parse(&config_bytes, &[]) {
        Ok(tree) if tree.root().is_some_and(|root| root.is("config")) => tree,
        _ => Tree::parse(EMPTY_CONFIG.as_bytes(), &[])
            .map_err(|reason| SaveError::BrokenSource { entry: MAIN_CONFIG.into(), reason })?,
    };
    let edit = ConfigEdit {
        document,
        source,
        filaments: &filaments,
        matches: &matches,
        origins: &origins,
        stale: &stale,
        groups: &groups,
        model: &model,
        project: &values,
        plate_numbers: &plate_number,
    };
    if let Some(root) = tree.root_mut() {
        edit.run(root)?;
    }

    let by_file: BTreeMap<u32, usize> =
        groups.iter().enumerate().map(|(position, group)| (group.file_id, position)).collect();
    let group_at = |index: usize| model.built.order.get(index).and_then(|file_id| by_file.get(file_id)).copied();
    let source_object = |position: usize| source.map(|source| &source.objects[position]);
    let indexes = model
        .built
        .order
        .iter()
        .map(|file_id| match by_file.get(file_id) {
            Some(group) => groups[*group].cloned_from.and_then(source_object).map(|object| object.index),
            None => original_index(source, *file_id),
        })
        .collect();
    let range_number = |index: usize, filament: u8| {
        group_at(index).map_or(filament, |group| numbers.of_group(&groups[group], filament))
    };
    let attached = AttachedEdit {
        package: &mut package,
        indexes,
        original_objects: source.map_or(0, original_objects),
        plates: matches.iter().map(|found| Some(source?.plates[(*found)?].number)).collect(),
        origins: origins.iter().map(|found| Some(source?.plates[(*found)?].number)).collect(),
        original_plates: attached::original_plates(source),
        stale: &stale,
        range_number: &range_number,
        change_number: &|plate: usize, filament: u8| numbers.at_layer(plate, filament),
        colors: filaments.entries.iter().map(|entry| entry.slot.color).collect(),
        old_colors: source.iter().flat_map(|source| &source.slots).map(|slot| slot.color).collect(),
    };
    attached.run()?;

    let written = ProjectFile::new(values);
    let is_same_project =
        source.and_then(|source| source.project.as_ref()).is_some_and(|project| project.values == written.values);
    if !is_same_project {
        package.set(PROJECT_CONFIG, project_bytes(&written));
    }
    let compatibility = tree
        .root()
        .map(|root| compatibility(document, &filaments, &groups, &model, &written, root))
        .unwrap_or_default();
    package.set(MAIN_CONFIG, tree.bytes());
    package.set(PROJECT_ENTRY, project(&compatibility));
    envelope(&mut package)?;
    check_model_text(&package, budget::MODEL_TEXT)?;
    Ok((package, Saved { compatibility: Some(compatibility), warnings }))
}

pub(crate) fn check_model_text(package: &Package, allowed: u64) -> Result<(), SaveError> {
    let models = package.entries().filter(|entry| entry.to_ascii_lowercase().ends_with(".model"));
    let found = models.filter_map(|entry| package.size(entry)).sum();
    budget::check("model", found, allowed).map_err(SaveError::Package)
}

fn check(document: &Document) -> Result<(), SaveError> {
    if document.plates.is_empty() {
        return Err(SaveError::NoPlate);
    }
    let invalid = |reason: String| Err(SaveError::InvalidDocument(reason));
    for plate in &document.plates {
        if plate.settings.palette.len() > 255 {
            return invalid(format!("plate {:?} has {} colors", plate.id.0, plate.settings.palette.len()));
        }
        for placement in &plate.placements {
            let is_missing = |slot: &&SlotIndex| usize::from(slot.0) >= plate.settings.palette.len();
            if let Some(slot) = placement.color_map.values().find(is_missing) {
                return invalid(format!("piece {:?} uses the missing palette slot {}", placement.id.0, slot.0));
            }
        }
    }
    let plates = document.plates.iter().flat_map(|plate| &plate.placements);
    for placement in plates.chain(&document.unplaced) {
        if placement.transform.0.iter().any(|value| !value.is_finite()) {
            return invalid(format!("piece {:?} has an invalid transform", placement.id.0));
        }
    }
    for object in document.objects.values() {
        for part in &object.parts {
            let count = part.mesh.vertices.len();
            if part.transform.0.iter().any(|value| !value.is_finite()) {
                return invalid(format!("object {:?} has an invalid transform", object.id.0));
            }
            if part.source.is_none() && part.mesh.triangles.iter().flatten().any(|corner| *corner as usize >= count) {
                return invalid(format!("object {:?} has an invalid triangle", object.id.0));
            }
        }
    }
    Ok(())
}

fn new_package() -> Package {
    let mut package = Package::new();
    package.set(CONTENT_TYPES, EMPTY_TYPES.as_bytes().to_vec());
    package.set(DEFAULT_MODEL, EMPTY_MODEL.as_bytes().to_vec());
    package
}

fn settle_repeated(package: &mut Package) -> Result<(), SaveError> {
    for (entry, differs) in package.repeated() {
        let read = package.bytes(&entry)?;
        let others = if differs { package.other_copies(&entry)? } else { Vec::new() };
        let names = copy_names(package, &entry, others.len());
        package.set(&entry, read);
        for (name, bytes) in names.into_iter().zip(others) {
            package.set(&name, bytes);
        }
    }
    Ok(())
}

fn project_bytes(project: &ProjectFile) -> Vec<u8> {
    use serde::Serialize;
    let mut bytes = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"    ");
    let mut serializer = serde_json::Serializer::with_formatter(&mut bytes, formatter);
    if project.values.serialize(&mut serializer).is_err() {
        return serde_json::to_vec(&project.values).unwrap_or_default();
    }
    bytes.push(b'\n');
    bytes
}

fn original_objects(source: &Source) -> usize {
    let highest = source.objects.iter().map(|object| object.index).max().unwrap_or(0);
    highest.max(source.order.len())
}

fn original_index(source: Option<&Source>, file_id: u32) -> Option<usize> {
    source?.order.iter().position(|known| *known == file_id).map(|position| position + 1)
}

fn grid(document: &Document, source: Option<&Source>) -> Grid {
    let area = effective_value(&document.plates[0].settings.printer, &document.profiles, "printable_area")
        .and_then(|value| printable_area(list(value).iter().map(String::as_str)));
    let mut grid = match (area, source) {
        (Some(area), _) => Grid::new(Some(area), document.plates.len()),
        (None, Some(source)) => source.grid,
        (None, None) => Grid::new(None, document.plates.len()),
    };
    grid.plates = document.plates.len();
    grid
}

fn match_plates(document: &Document, source: Option<&Source>) -> Vec<Option<usize>> {
    let mut matches = vec![None; document.plates.len()];
    let Some(source) = source else { return matches };
    let mut free: Vec<usize> = (0..source.plates.len()).collect();
    for (index, plate) in document.plates.iter().enumerate() {
        if let Some(at) = free.iter().position(|position| source.plates[*position].plate == plate.id) {
            matches[index] = Some(free.remove(at));
        }
    }
    let mut pairs = Vec::new();
    for (index, plate) in document.plates.iter().enumerate().filter(|(index, _)| matches[*index].is_none()) {
        for position in &free {
            let old = &source.loaded.plates[*position];
            let shared = plate
                .placements
                .iter()
                .filter(|placement| old.placements.iter().any(|other| other.transform == placement.transform))
                .count();
            let whole = plate.placements.len().max(old.placements.len()).max(1);
            let both_empty = plate.placements.is_empty() && old.placements.is_empty();
            let same_label = !plate.label.is_empty() && plate.label == old.label;
            let score = 16 * shared / whole
                + if same_label { 8 } else { 0 }
                + usize::from(index == *position) * if both_empty { 4 } else { 1 };
            if score > 1 {
                pairs.push((std::cmp::Reverse(score), index, *position));
            }
        }
    }
    pairs.sort();
    for (_, index, position) in pairs {
        if matches[index].is_none() && free.contains(&position) {
            matches[index] = Some(position);
            free.retain(|other| *other != position);
        }
    }
    matches
}

fn is_stale(
    document: &Document,
    source: Option<&Source>,
    filaments: &FileFilaments,
    matches: &[Option<usize>],
    index: usize,
) -> bool {
    let Some((source, position)) = source.zip(matches[index]) else { return true };
    let plate = &document.plates[index];
    if filaments.is_renumbered() || source.plates[position].number as usize != index + 1 {
        return true;
    }
    let is_same = |known: &Document| {
        known.plates.iter().find(|other| other.id == plate.id).is_some_and(|other| {
            same_contents((other, &known.profiles), (plate, &document.profiles))
                && plate.placements.iter().all(|placement| {
                    match (known.objects.get(&placement.object), document.objects.get(&placement.object)) {
                        (Some(first), Some(second)) => same_object(first, second),
                        _ => false,
                    }
                })
        })
    };
    !is_same(&source.loaded) && !is_same(&source.baseline)
}

struct Numbers<'a> {
    document: &'a Document,
    source: Option<&'a Source>,
    filaments: &'a FileFilaments,
    matches: &'a [Option<usize>],
}

impl Numbers<'_> {
    fn on_plate(&self, plate: usize, filament: u8) -> u8 {
        let Some(source) = self.source else { return filament };
        let own = &self.document.plates[plate];
        let color = ColorId(filament);
        let mapped = own
            .placements
            .iter()
            .filter(|placement| {
                self.document.objects.get(&placement.object).is_some_and(|object| source.keeps_numbering(object))
            })
            .find_map(|placement| placement.color_map.get(&color));
        let slots = &self.filaments.slots[plate];
        let by_slot = |slot: usize| slots.get(slot).copied().flatten();
        let wanted = usize::from(filament).checked_sub(1).and_then(|index| source.slots.get(index));
        let old = self.matches[plate].map_or(&[][..], |position| source.plates[position].filaments.as_slice());
        let place = old.iter().position(|known| *known == filament);
        let palette = &own.settings.palette;
        let same = |slot: &usize| {
            wanted.zip(palette.get(*slot)).is_some_and(|(wanted, own)| {
                same_filament((wanted, &source.loaded.profiles), (own, &self.document.profiles))
            })
        };
        mapped
            .and_then(|slot| by_slot(usize::from(slot.0)))
            .or_else(|| by_slot(place.filter(same).or_else(|| (0..palette.len()).find(same))?))
            .or_else(|| by_slot(place.filter(|_| old.len() == palette.len())?))
            .or_else(|| self.filaments.sources.get(usize::from(filament).checked_sub(1)?).copied().flatten())
            .unwrap_or(if filament > self.filaments.count() { filament } else { 1 })
    }

    fn at_layer(&self, plate: usize, filament: u8) -> u8 {
        let own = &self.document.plates[plate];
        let reserved: Vec<usize> = own.reserved_slots.iter().map(|slot| usize::from(slot.0)).collect();
        let Some((source, position)) = self.source.zip(self.matches[plate]) else {
            return self.on_plate(plate, filament);
        };
        let wanted = usize::from(filament).checked_sub(1).and_then(|index| source.slots.get(index));
        let same = |slot: &&usize| {
            wanted.zip(own.settings.palette.get(**slot)).is_some_and(|(wanted, own)| {
                same_filament((wanted, &source.loaded.profiles), (own, &self.document.profiles))
            })
        };
        let (old, known) = (&source.loaded.plates[position], &source.plates[position].filaments);
        let rank = old.reserved_slots.iter().position(|slot| known.get(usize::from(slot.0)) == Some(&filament));
        let by_rank = rank.filter(|_| old.reserved_slots.len() == reserved.len()).and_then(|rank| reserved.get(rank));
        let slot = reserved.iter().find(same).or(by_rank);
        slot.and_then(|slot| self.filaments.slots[plate].get(*slot).copied().flatten())
            .unwrap_or_else(|| self.on_plate(plate, filament))
    }

    fn of_group(&self, group: &Group, filament: u8) -> u8 {
        let is_loaded = self.source.is_some_and(|source| source.keeps_numbering(group.object));
        let own = group.numbers.get(&filament).copied().filter(|_| is_loaded);
        let plate = group.placed.iter().find_map(|placed| placed.plate);
        let only = group.object.reserved_colors.first().filter(|_| group.object.reserved_colors.len() == 1);
        own.or_else(|| group.numbers.get(&only?.0).copied())
            .unwrap_or_else(|| plate.map_or(filament, |plate| self.on_plate(plate, filament)))
    }
}

fn compatibility(
    document: &Document,
    filaments: &FileFilaments,
    groups: &[Group],
    model: &WrittenModel,
    project: &ProjectFile,
    root: &Element,
) -> Compatibility {
    let plates = root.elements().filter(|element| element.is("plate"));
    let plates = document
        .plates
        .iter()
        .zip(plates)
        .enumerate()
        .map(|(index, (plate, element))| WrittenPlate {
            plate: plate.id.clone(),
            index: index as u32 + 1,
            palette: filaments.slots[index].iter().map(|number| FileFilament(number.unwrap_or(0))).collect(),
            settings: plate_settings(&read_plate(element).metadata),
        })
        .collect();
    let by_id: BTreeMap<u32, &Element> = root
        .elements()
        .filter(|element| element.is("object"))
        .filter_map(|element| Some((element.number("id")?, element)))
        .collect();
    let objects = groups
        .iter()
        .enumerate()
        .map(|(index, group)| {
            let written = by_id.get(&group.file_id).map(|element| read_object(element)).unwrap_or_default();
            let plate = group.placed.first().and_then(|placed| placed.plate);
            let is_alone = group.placed.iter().all(|placed| placed.plate == plate);
            let parts = (0..group.parts.len()).map(|part| {
                let identifier = model.mesh_ids[&(index, part)];
                let found = part_settings(&written, part, identifier, false);
                found.map(|found| piece_settings(&found.metadata)).unwrap_or_default()
            });
            let mut placed: Vec<usize> = (0..group.placed.len()).collect();
            placed.sort_by_key(|position| model.built.instances.get(&(index, *position)).map(|(_, instance)| *instance));
            WrittenObject {
                token: ObjectToken(value(&written.metadata, "module").unwrap_or(&group.token).to_string()),
                object: group.object.id.clone(),
                plate: plate.filter(|_| is_alone).map(|plate| document.plates[plate].id.clone()),
                placements: placed.iter().map(|position| group.placed[*position].placement.id.clone()).collect(),
                colors: group.numbers.iter().filter(|(_, to)| **to <= filaments.count()).map(|(from, to)| (ColorId(*from), FileFilament(*to))).collect(),
                settings: piece_settings(&written.metadata),
                parts: parts.collect(),
            }
        })
        .collect();
    Compatibility { filaments: project.records(), project: project.settings(), plates, objects }
}

fn envelope(package: &mut Package) -> Result<(), SaveError> {
    let target = format!("/{PROJECT_ENTRY}");
    let model = format!("/{DEFAULT_MODEL}");
    edit_relations(package, "_rels/.rels", |root| {
        if root.elements().next().is_none() {
            add_relation(root, &model, MODEL_RELATION);
        }
        if !root.elements().any(|relation| relation.attribute("Target").as_ref() == Some(&target)) {
            add_relation(root, &target, MUST_PRESERVE);
        }
    })?;
    let bytes = if package.contains(CONTENT_TYPES) {
        package.bytes(CONTENT_TYPES)?
    } else {
        EMPTY_TYPES.as_bytes().to_vec()
    };
    let Ok(mut tree) = Tree::parse(&bytes, &[]) else { return Ok(()) };
    let Some(root) = tree.root_mut() else { return Ok(()) };
    let wanted = [
        ("rels", "application/vnd.openxmlformats-package.relationships+xml"),
        ("model", "application/vnd.ms-package.3dmanufacturing-3dmodel+xml"),
        ("json", "application/json"),
    ];
    for (extension, kind) in wanted {
        let known = |element: &Element| {
            element.attribute("Extension").is_some_and(|text| text.eq_ignore_ascii_case(extension))
        };
        if !root.elements().any(known) {
            root.append(Element::new("Default", &[("Extension", extension), ("ContentType", kind)]), 1);
        }
    }
    let new = tree.bytes();
    if new != bytes {
        package.set(CONTENT_TYPES, new);
    }
    Ok(())
}
