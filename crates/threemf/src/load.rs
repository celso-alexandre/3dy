use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use slicer_model::exchange::{
    Evidence, FileFilament, ObjectEvidence, ObjectToken, PROJECT_ENTRY, PlateEvidence, TOKEN_PREFIX,
};
use slicer_model::{
    Color, ColorId, Document, DocumentId, Mesh, MeshSource, Object, ObjectId, PaletteSlot, Part, PartId, PartKind,
    PartPaint, Placement, PlacementId, Plate, PlateId, PlateSettings, Purge, SettingValue, Settings, SlotIndex,
    Transform,
};
use slicer_package::{Package, PackageError, paint};

use crate::budget::{self, Budget};
use crate::config_file::{self, Attached, ConfigFile, ConfigObject, ConfigPart, FilePlate};
use crate::error::{LoadError, Warning};
use crate::grid::{Grid, printable_area};
use crate::identity::{digest, identifier};
use crate::keys;
use crate::model_file::{FileMesh, FileObject, ModelFile};
use crate::purge::fill_blank_purge;
use crate::settings::{
    Origin, Profiles, ProjectFile, ProjectProfiles, UNKNOWN_COLOR, first, is_on, project_profiles,
};
use crate::source::{
    MovedMeshes, DEFAULT_MODEL, LAYER_CHANGES, MAIN_CONFIG, PROJECT_CONFIG, RANGES, SPARE_ENDING, Source, SourceItem, SourceObject,
    SourcePlate,
};
use crate::transform::{self, Bounds};
use crate::xml::{Element, Tree};

const MAXIMUM_COMPONENTS: usize = 100_000;
const MAXIMUM_NESTING: usize = 10;
const READERS: usize = 4;
const OLD_CONFIG: &str = "Metadata/Slic3r_PE_model.config";
const OLD_SETTINGS: &str = "Metadata/Slic3r_PE.config";

#[derive(Debug)]
pub struct Loaded {
    pub document: Document,
    pub source: Source,
    pub project: Option<Vec<u8>>,
    pub evidence: Evidence,
    pub warnings: Vec<Warning>,
}

pub fn load(package: Package) -> Result<Loaded, LoadError> {
    Loader { package, warnings: Vec::new(), budget: Arc::default(), model_text: 0 }.run()
}

pub fn clean_path(path: &str) -> &str {
    path.trim_start_matches('/')
}

struct Loader {
    package: Package,
    warnings: Vec<Warning>,
    budget: Arc<Budget>,
    model_text: u64,
}

struct FoundPart {
    entry: String,
    object: u32,
    transform: Transform,
    mesh: FileMesh,
    name: String,
}

struct PaintUse {
    states: BTreeSet<u8>,
    invalid: usize,
}

struct Geometry {
    moved: MovedMeshes,
    recovered: HashSet<String>,
    main_entry: String,
    main: ModelFile,
    others: HashMap<String, ModelFile>,
    positions: HashMap<String, HashMap<u32, usize>>,
    budget: Arc<Budget>,
}

struct Piece {
    object: Object,
    bounds: Bounds,
    colors: BTreeSet<u8>,
    support_colors: BTreeSet<u8>,
    has_normal_part: bool,
}

impl Geometry {
    fn object(&self, entry: &str, object: u32) -> Option<&FileObject> {
        let position = *self.positions.get(entry)?.get(&object)?;
        let file = if entry == self.main_entry { &self.main } else { self.others.get(entry)? };
        file.objects.get(position)
    }

    fn parts(&self, root: &FileObject, warnings: &mut Vec<Warning>, name: &str) -> Vec<FoundPart> {
        let mut found = Vec::new();
        let mut visited = 0;
        let mut pending = vec![(self.main_entry.clone(), root.id, Transform::IDENTITY, 0usize)];
        while let Some((entry, identifier, placed, depth)) = pending.pop() {
            visited += 1;
            if !self.budget.take(budget::PART) || visited > MAXIMUM_COMPONENTS || depth > MAXIMUM_NESTING {
                warnings.push(Warning::TooManyComponents { object: name.to_string() });
                break;
            }
            let Some(object) = self.object(&entry, identifier) else {
                warnings.push(Warning::MissingGeometry { object: name.to_string() });
                continue;
            };
            if object.components.is_empty() {
                match &object.mesh {
                    Some(mesh) if !mesh.mesh.triangles.is_empty() => found.push(FoundPart {
                        entry,
                        object: identifier,
                        transform: placed,
                        mesh: mesh.clone(),
                        name: object.name.clone(),
                    }),
                    _ => warnings.push(Warning::MissingGeometry { object: name.to_string() }),
                }
                continue;
            }
            if visited + pending.len() + object.components.len() > MAXIMUM_COMPONENTS {
                warnings.push(Warning::TooManyComponents { object: name.to_string() });
                break;
            }
            for component in object.components.iter().rev() {
                let path = component.path.as_deref().map_or_else(|| entry.clone(), |path| clean_path(path).to_string());
                let local = component.transform.clone().unwrap_or_else(|| {
                    warnings.push(Warning::InvalidTransform { object: name.to_string() });
                    Transform::IDENTITY
                });
                pending.push((path, component.object, transform::compose(&local, &placed), depth + 1));
            }
        }
        found
    }
}

impl Loader {
    fn optional(&mut self, entry: &str) -> Result<Option<Vec<u8>>, LoadError> {
        let allowed = if entry == PROJECT_ENTRY { budget::PROJECT_TEXT } else { budget::SETTINGS_TEXT };
        budget::check("settings", self.package.size(entry).unwrap_or(0), allowed)?;
        match self.package.bytes(entry) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(PackageError::MissingEntry(_)) => Ok(None),
            Err(error @ (PackageError::DamagedEntry { .. } | PackageError::UnsupportedEntry { .. })) => {
                self.broken(entry, error.to_string());
                Ok(None)
            }
            Err(error) => Err(error.into()),
        }
    }

    fn broken(&mut self, entry: &str, reason: String) {
        self.warnings.push(Warning::BrokenEntry { entry: entry.to_string(), reason });
    }

    fn main_entry(&mut self) -> Result<String, LoadError> {
        if let Some(bytes) = self.optional("_rels/.rels")? {
            match Tree::parse(&bytes, &[]) {
                Ok(tree) => {
                    let target = tree
                        .root()
                        .into_iter()
                        .flat_map(Element::elements)
                        .find(|relation| relation.attribute("Type").is_some_and(|kind| kind.ends_with("/3dmodel")))
                        .and_then(|relation| relation.attribute("Target"));
                    if let Some(target) = target
                        && self.package.contains(clean_path(&target))
                    {
                        return Ok(self.entry_name(clean_path(&target)));
                    }
                }
                Err(reason) => self.broken("_rels/.rels", reason),
            }
        }
        if self.package.contains(DEFAULT_MODEL) {
            return Ok(self.entry_name(DEFAULT_MODEL));
        }
        self.package
            .entries()
            .find(|entry| entry.starts_with("3D/") && entry.ends_with(".model") && !entry[3..].contains('/'))
            .map(str::to_string)
            .ok_or(LoadError::NoModel)
    }

    fn entry_name(&self, wanted: &str) -> String {
        self.package.entries().find(|entry| entry.eq_ignore_ascii_case(wanted)).unwrap_or(wanted).to_string()
    }

    fn geometry(&mut self) -> Result<(Geometry, String), LoadError> {
        let main_entry = self.main_entry()?;
        self.model_text = self.package.size(&main_entry).unwrap_or(0);
        budget::check("model", self.model_text, budget::MODEL_TEXT)?;
        let bytes = self.package.bytes(&main_entry)?;
        let document = digest(&[&bytes]);
        let broken = |reason| LoadError::BrokenModel { entry: main_entry.clone(), reason };
        let main = ModelFile::parse_within(&bytes, &self.budget).map_err(broken);
        self.budget.check()?;
        let mut main = main?;
        drop(bytes);
        let mut others = HashMap::new();
        let mut wanted: BTreeSet<String> = paths(&main).filter(|path| *path != main_entry).collect();
        while !wanted.is_empty() {
            let entries: Vec<String> = std::mem::take(&mut wanted).into_iter().collect();
            self.model_text += entries.iter().filter_map(|entry| self.package.size(entry)).sum::<u64>();
            budget::check("model", self.model_text, budget::MODEL_TEXT)?;
            for (entry, result) in self.read_models(entries) {
                match result {
                    Ok(file) => {
                        wanted.extend(paths(&file));
                        others.insert(entry, file);
                    }
                    Err(reason) => {
                        self.broken(&entry, reason);
                        others.insert(entry, ModelFile { unit: 1.0, ..ModelFile::default() });
                    }
                }
            }
            self.budget.check()?;
            wanted.retain(|entry| *entry != main_entry && !others.contains_key(entry));
        }
        let (moved, recovered) = self.read_other_copies(&mut main, &mut others);
        self.budget.check()?;
        let positions = |file: &ModelFile| -> HashMap<u32, usize> {
            file.objects.iter().enumerate().map(|(position, object)| (object.id, position)).collect()
        };
        let mut known: HashMap<String, HashMap<u32, usize>> =
            others.iter().map(|(entry, file)| (entry.clone(), positions(file))).collect();
        known.insert(main_entry.clone(), positions(&main));
        let mut geometry = Geometry { main_entry, main, others, positions: known, moved, recovered, budget: self.budget.clone() };
        self.share_and_check(&mut geometry);
        Ok((geometry, document))
    }

    fn read_other_copies(&self, main: &mut ModelFile, others: &mut HashMap<String, ModelFile>) -> (MovedMeshes, HashSet<String>) {
        let mut moved = MovedMeshes::new();
        let mut recovered = HashSet::new();
        for (entry, _) in self.package.repeated().into_iter().filter(|(_, differs)| *differs) {
            let Some(read) = others.get(&entry) else { continue };
            let mut known: HashSet<u32> = read.objects.iter().map(|object| object.id).collect();
            let copies = self.package.other_copies(&entry);
            let mut is_complete = copies.is_ok();
            let copies = copies.unwrap_or_default();
            for (name, bytes) in copy_names(&self.package, &entry, copies.len()).into_iter().zip(copies) {
                let Ok(file) = ModelFile::parse_within(&bytes, &self.budget) else {
                    is_complete = false;
                    continue;
                };
                let identifiers: Vec<u32> = file.objects.iter().map(|object| object.id).collect();
                is_complete &= !identifiers.iter().any(|identifier| known.contains(identifier));
                for identifier in identifiers.into_iter().filter(|identifier| known.insert(*identifier)) {
                    moved.insert((entry.clone(), identifier), name.clone());
                }
                others.insert(name, file);
            }
            if is_complete {
                recovered.insert(entry);
            }
        }
        for file in others.values_mut().chain([main]) {
            for component in file.objects.iter_mut().flat_map(|object| &mut object.components) {
                let Some(path) = &component.path else { continue };
                if let Some(name) = moved.get(&(clean_path(path).to_string(), component.object)) {
                    component.path = Some(format!("/{name}"));
                }
            }
        }
        (moved, recovered)
    }

    fn read_models(&self, entries: Vec<String>) -> Vec<(String, Result<ModelFile, String>)> {
        let next = AtomicUsize::new(0);
        let results = Mutex::new(Vec::new());
        let read = || {
            while let Some(entry) = entries.get(next.fetch_add(1, Ordering::Relaxed)) {
                let file = self
                    .package
                    .bytes(entry)
                    .map_err(|error| error.to_string())
                    .and_then(|bytes| ModelFile::parse_within(&bytes, &self.budget));
                results.lock().unwrap_or_else(PoisonError::into_inner).push((entry.clone(), file));
            }
        };
        std::thread::scope(|scope| {
            for _ in 1..READERS.min(entries.len()) {
                scope.spawn(read);
            }
            read();
        });
        let mut results = results.into_inner().unwrap_or_else(PoisonError::into_inner);
        results.sort_by(|first, second| first.0.cmp(&second.0));
        results
    }

    fn share_and_check(&mut self, geometry: &mut Geometry) {
        let mut meshes: HashMap<(usize, usize), Vec<Arc<Mesh>>> = HashMap::new();
        let mut paints: HashMap<usize, Vec<Arc<PartPaint>>> = HashMap::new();
        let mut names: Vec<String> = geometry.others.keys().cloned().collect();
        names.sort();
        names.insert(0, geometry.main_entry.clone());
        for entry in names {
            let file = if entry == geometry.main_entry {
                Some(&mut geometry.main)
            } else {
                geometry.others.get_mut(&entry)
            };
            let Some(file) = file else { continue };
            if file.has_triangle_materials {
                self.warnings.push(Warning::MaterialsIgnored { entry: entry.clone() });
            }
            if file.repeated_objects > 0 {
                let reason = format!("{} objects repeat an identifier", file.repeated_objects);
                self.warnings.push(Warning::BrokenEntry { entry: entry.clone(), reason });
            }
            for object in &mut file.objects {
                let Some(mesh) = &mut object.mesh else { continue };
                if mesh.invalid_vertices + mesh.invalid_triangles > 0 {
                    self.warnings.push(Warning::InvalidGeometry {
                        entry: entry.clone(),
                        object: object.id,
                        vertices: mesh.invalid_vertices,
                        triangles: mesh.invalid_triangles,
                    });
                }
                share(meshes.entry((mesh.mesh.vertices.len(), mesh.mesh.triangles.len())).or_default(), &mut mesh.mesh);
                share(paints.entry(mesh.mesh.triangles.len()).or_default(), &mut mesh.paint);
            }
        }
    }

    fn project_file(&mut self) -> Result<Option<ProjectFile>, LoadError> {
        let Some(bytes) = self.optional(PROJECT_CONFIG)? else { return Ok(None) };
        match ProjectFile::parse(&bytes) {
            Ok(project) => Ok(Some(project)),
            Err(reason) => {
                self.broken(PROJECT_CONFIG, reason);
                Ok(None)
            }
        }
    }

    fn config_file(&mut self) -> Result<(ConfigFile, Vec<u8>), LoadError> {
        for entry in [MAIN_CONFIG, OLD_CONFIG] {
            let Some(bytes) = self.optional(entry)? else { continue };
            match ConfigFile::parse(&bytes) {
                Ok(file) => return Ok((file, bytes)),
                Err(reason) => self.broken(entry, reason),
            }
        }
        Ok((ConfigFile::default(), Vec::new()))
    }

    fn old_settings(&mut self) -> Result<HashMap<String, String>, LoadError> {
        let Some(bytes) = self.optional(OLD_SETTINGS)? else { return Ok(HashMap::new()) };
        self.warnings.push(Warning::SettingsNotConverted { entry: OLD_SETTINGS.into() });
        Ok(String::from_utf8_lossy(&bytes)
            .lines()
            .filter_map(|line| line.trim_start_matches([';', ' ']).split_once('='))
            .map(|(key, value)| (key.trim().to_string(), value.trim().to_string()))
            .collect())
    }

    fn attached(&mut self) -> Result<Attached, LoadError> {
        let mut attached = Attached::default();
        if let Some(bytes) = self.optional(RANGES)?
            && let Err(reason) = attached.read_ranges(&bytes)
        {
            self.broken(RANGES, reason);
        }
        if let Some(bytes) = self.optional(LAYER_CHANGES)?
            && let Err(reason) = attached.read_changes(&bytes)
        {
            self.broken(LAYER_CHANGES, reason);
        }
        Ok(attached)
    }

    fn run(mut self) -> Result<Loaded, LoadError> {
        let (geometry, model_digest) = self.geometry()?;
        let repeated = self.package.repeated().into_iter().filter(|(_, differs)| *differs);
        self.warnings.extend(repeated.map(|(entry, _)| {
            let is_recovered = geometry.recovered.contains(&entry);
            Warning::RepeatedEntry { entry, is_recovered }
        }));
        let project = self.project_file()?;
        let (config, config_bytes) = self.config_file()?;
        let config_identifiers: Vec<u32> = config
            .objects
            .iter()
            .flat_map(|(identifier, object)| object.parts.iter().filter_map(|part| part.id).chain([*identifier]))
            .collect();
        let seed = digest(&[model_digest.as_bytes(), &config_bytes]);
        let old = if project.is_none() { self.old_settings()? } else { HashMap::new() };
        let attached = self.attached()?;
        if project.is_none() {
            self.warnings.push(Warning::NoProjectSettings);
        }

        let mut seen = HashSet::new();
        let order: Vec<u32> =
            geometry.main.items.iter().map(|item| item.object).filter(|object| seen.insert(*object)).collect();
        let by_identifier: HashMap<u32, &FileObject> =
            geometry.main.objects.iter().map(|object| (object.id, object)).collect();
        let materials = Materials::new(&geometry.main);
        let known = project.as_ref().map_or(0, |project| project.filaments);
        let mut paint_uses = HashMap::new();
        let mut pieces: BTreeMap<u32, Piece> = BTreeMap::new();
        let (mut source_objects, mut object_evidence) = (Vec::new(), BTreeMap::new());
        for (position, identifier) in order.iter().enumerate() {
            let Some(root) = by_identifier.get(identifier).copied() else {
                self.warnings.push(Warning::MissingGeometry { object: identifier.to_string() });
                continue;
            };
            let empty = ConfigObject::default();
            let settings = config.objects.get(identifier).unwrap_or(&empty);
            let builder = Builder {
                geometry: &geometry,
                seed: &seed,
                known,
                ranges: attached.range_filaments.get(&(position + 1)).map_or(&[], Vec::as_slice),
                material: materials.filament(root),
            };
            let Some((piece, evidence)) =
                builder.build(root, settings, &mut paint_uses, &mut self.warnings)
            else {
                continue;
            };
            source_objects.push(SourceObject {
                id: *identifier,
                index: position + 1,
                token: evidence.token.as_ref().map(|token| token.0.clone()),
                object: piece.object.clone(),
            });
            object_evidence.insert(*identifier, evidence);
            pieces.insert(*identifier, piece);
        }
        self.budget.check()?;
        if pieces.is_empty() && !geometry.main.items.is_empty() {
            return Err(LoadError::NoObjects);
        }

        let origin = self.origin(&geometry.main, project.as_ref());
        let mut profiles = Profiles::new();
        let filaments = known.max(if project.is_some() {
            known
        } else {
            pieces.values().flat_map(|piece| &piece.colors).copied().max().unwrap_or(1).into()
        });
        let defaults = project.clone().unwrap_or_default();
        let mut made = project_profiles(&defaults, &origin, &mut profiles);
        let old_colors = ["filament_colour", "extruder_colour"]
            .into_iter()
            .filter_map(|key| old.get(key))
            .find(|colors| colors.contains('#'))
            .map(|colors| colors.split(';').map(crate::settings::parse_color).collect::<Vec<_>>())
            .unwrap_or_default();
        while made.slots.len() < filaments {
            let index = made.slots.len();
            let color = old_colors.get(index).copied().flatten().or_else(|| materials.colors.get(index).copied());
            made.slots.push(empty_slot(color.unwrap_or(UNKNOWN_COLOR), &origin, &mut profiles));
        }

        let mut file_plates = config.plates;
        if file_plates.is_empty() {
            file_plates.push(FilePlate { instances: every_instance(&geometry.main), ..FilePlate::default() });
        }
        let old_area = old.get("bed_shape").and_then(|points| printable_area(points.split(',')));
        let area = project
            .as_ref()
            .and_then(|project| printable_area(project.list("printable_area").iter().map(String::as_str)))
            .or(old_area);
        let has_project = self.package.contains(PROJECT_ENTRY);
        let ours: HashSet<u32> =
            source_objects.iter().filter(|object| has_project && object.token.is_some()).map(|object| object.id).collect();
        let (grid, placed) = self.place(&geometry.main, &pieces, &file_plates, area, &seed, &ours);

        let support_is_on = |object: &Object| {
            ["enable_support", "raft_layers"].iter().any(|key| {
                let own = object.overrides.get(*key).map(|value| first(value).to_string());
                let text = own.or_else(|| defaults.text(key)).unwrap_or_default();
                is_on(&text) || text.trim().parse::<f64>().is_ok_and(|number| number > 0.0)
            })
        };
        let project_references: Vec<(&str, u8)> = keys::REFERENCES
            .into_iter()
            .filter(|key| !keys::REPLACED_BY_OBJECT.contains(key))
            .filter_map(|key| Some((key, defaults.text(key)?.trim().parse().ok().filter(|filament| *filament > 0)?)))
            .collect();
        let colors_of = |piece: &Piece| {
            let mut colors = piece.colors.clone();
            let supports = support_is_on(&piece.object);
            if supports {
                colors.extend(&piece.support_colors);
            }
            for (key, filament) in &project_references {
                let applies = match *key {
                    "wipe_tower_filament" => false,
                    key if keys::SUPPORT_REFERENCES.contains(&key) => supports,
                    _ => piece.has_normal_part,
                };
                if applies && !piece.object.overrides.contains_key(*key) {
                    colors.insert(*filament);
                }
            }
            colors.retain(|color| usize::from(*color) <= filaments && *color > 0);
            colors
        };

        let mut document = Document {
            id: DocumentId(identifier("d", &seed, &[])),
            objects: BTreeMap::new(),
            profiles: BTreeMap::new(),
            plates: Vec::new(),
            unplaced: Vec::new(),
            detached: Vec::new(),
            shelf: Vec::new(),
            units: std::collections::BTreeMap::new(),
        };
        let place_of = |item: &SourceItem, printable: bool, colors: &BTreeSet<u8>, slots: &[u8]| Placement {
            id: item.placement.clone(),
            object: pieces[&item.object].object.id.clone(),
            transform: item.relative.clone(),
            printable,
            color_map: colors
                .iter()
                .filter_map(|color| {
                    let slot = slots.iter().position(|slot| slot == color)?;
                    Some((ColorId(*color), SlotIndex(slot as u8)))
                })
                .collect(),
        };
        let mut source_plates = Vec::new();
        let mut plate_evidence = Vec::new();
        let mut shelved: BTreeSet<u8> = (1..=filaments.min(255) as u8).collect();
        let mut purge_was_invalid = false;
        for (position, file_plate) in file_plates.iter().enumerate() {
            let number = file_plate.number.unwrap_or(position as u32 + 1);
            let changes = attached.change_filaments.get(&number).map_or(&[][..], Vec::as_slice);
            let own: Vec<(&SourceItem, bool, BTreeSet<u8>)> = placed
                .iter()
                .zip(&geometry.main.items)
                .filter_map(|(item, raw)| Some((item.as_ref()?, raw.printable)))
                .filter(|(item, _)| item.plate == Some(position))
                .map(|(item, printable)| (item, printable, colors_of(&pieces[&item.object])))
                .collect();
            let mut used: BTreeSet<u8> = own.iter().flat_map(|(_, _, colors)| colors).copied().collect();
            let settings_and_changes = project_references.iter().map(|(_, filament)| filament).chain(changes);
            used.extend(settings_and_changes.filter(|filament| (1..=filaments).contains(&usize::from(**filament))));
            let slots: Vec<u8> = used.into_iter().collect();
            shelved.retain(|filament| !slots.contains(filament));
            let id = PlateId(identifier("p", &seed, &[&position.to_string()]));
            let shared = SharedSettings { project: &defaults, made: &made, references: &project_references, profiles: &profiles };
            let (settings, has_valid_purge) = shared.plate(&slots, file_plate, position);
            purge_was_invalid |= !has_valid_purge;
            let mut objects: BTreeMap<ObjectId, u32> = BTreeMap::new();
            for (item, ..) in &own {
                *objects.entry(pieces[&item.object].object.id.clone()).or_default() += 1;
            }
            plate_evidence.push(PlateEvidence {
                plate: id.clone(),
                index: position as u32 + 1,
                label: file_plate.label.clone(),
                palette: slots.iter().map(|filament| FileFilament(*filament)).collect(),
                objects: objects.into_iter().collect(),
                settings: config_file::plate_settings(&file_plate.metadata),
            });
            source_plates.push(SourcePlate {
                number,
                plate: id.clone(),
                filaments: slots.clone(),
            });
            document.plates.push(Plate {
                id,
                label: file_plate.label.clone(),
                machine: None,
                settings,
                copied_from: Vec::new(),
                accepted: Vec::new(),
                reserved_slots: slots
                    .iter()
                    .enumerate()
                    .filter(|(_, filament)| changes.contains(filament))
                    .map(|(slot, _)| SlotIndex(slot as u8))
                    .collect(),
                placements: own
                    .iter()
                    .map(|(item, printable, colors)| place_of(item, *printable, colors, &slots))
                    .collect(),
            });
        }
        if purge_was_invalid {
            self.warnings.push(Warning::InvalidPurge);
        }
        let outside = placed.iter().zip(&geometry.main.items).filter_map(|(item, raw)| Some((item.as_ref()?, raw.printable)));
        let outside: Vec<(&SourceItem, bool, BTreeSet<u8>)> = outside
            .filter(|(item, _)| item.plate.is_none())
            .map(|(item, printable)| (item, printable, colors_of(&pieces[&item.object])))
            .collect();
        let spares: HashSet<u32> = source_objects
            .iter()
            .filter(|object| object.token.as_ref().is_some_and(|token| token.ends_with(SPARE_ENDING)))
            .map(|object| object.id)
            .collect();
        for (item, _, colors) in &outside {
            if !spares.contains(&item.object) {
                shelved.extend(colors);
            }
        }
        let shelf: Vec<u8> = shelved.into_iter().collect();
        for (item, printable, colors) in &outside {
            if !spares.contains(&item.object) {
                document.unplaced.push(place_of(item, *printable, colors, &shelf));
            }
        }
        document.shelf = shelf.iter().map(|filament| made.slots[usize::from(*filament) - 1].clone()).collect();
        document.profiles = profiles;
        document.objects = pieces.into_values().map(|piece| (piece.object.id.clone(), piece.object)).collect();

        let evidence = Evidence {
            filaments: project.as_ref().map(ProjectFile::records).unwrap_or_default(),
            project: project.as_ref().map(ProjectFile::settings).unwrap_or_default(),
            plates: plate_evidence,
            objects: order.iter().filter_map(|identifier| object_evidence.remove(identifier)).collect(),
        };
        let own_project = self.optional(PROJECT_ENTRY)?;
        let source = Source {
            package: self.package,
            baseline: document.clone(),
            loaded: document.clone(),
            model_entry: geometry.main_entry,
            unit: geometry.main.unit,
            grid,
            used_identifiers: geometry
                .others
                .values()
                .chain([&geometry.main])
                .flat_map(|file| &file.objects)
                .map(|object| object.id)
                .chain(config_identifiers)
                .collect(),
            order,
            objects: source_objects,
            items: placed,
            plates: source_plates,
            slots: made.slots,
            shelf,
            moved: geometry.moved,
            project,
        };
        Ok(Loaded { document, source, project: own_project, evidence, warnings: self.warnings })
    }
}

impl Loader {
    fn origin(&self, main: &ModelFile, project: Option<&ProjectFile>) -> Origin {
        let application = main.metadata_text("Application").unwrap_or_default();
        let split = application
            .char_indices()
            .find(|(position, character)| {
                matches!(character, '-' | ' ')
                    && application[position + 1..].trim_start_matches('V').starts_with(|next: char| next.is_ascii_digit())
            })
            .map_or(application.len(), |(position, _)| position);
        let written = application[split..].trim_start_matches(['-', ' ', 'V']);
        let written = written.split(' ').next().unwrap_or_default();
        let is_padded = written.split('.').all(|number| number.len() >= 2);
        let source = match &application[..split] {
            _ if main.metadata_text("OrcaSlicer").is_some_and(|version| !version.is_empty()) => "OrcaSlicer",
            "BambuStudio" if !written.is_empty() && !is_padded => "AnycubicSlicerNext",
            name => name,
        };
        let version = project.and_then(|project| project.text("version")).unwrap_or_else(|| written.to_string());
        Origin { source: source.to_string(), version }
    }

    fn place(
        &mut self,
        main: &ModelFile,
        pieces: &BTreeMap<u32, Piece>,
        plates: &[FilePlate],
        area: Option<([f64; 2], [f64; 2])>,
        seed: &str,
        ours: &HashSet<u32>,
    ) -> (Grid, Vec<Option<SourceItem>>) {
        let mut listed: HashMap<(u32, usize), (usize, Option<u32>)> = HashMap::new();
        for (position, plate) in plates.iter().enumerate() {
            for instance in &plate.instances {
                listed.entry((instance.object, instance.instance)).or_insert((position, instance.identify));
            }
        }
        let mut counts: HashMap<u32, usize> = HashMap::new();
        let mut standing = Vec::new();
        for item in &main.items {
            let count = counts.entry(item.object).or_default();
            let instance = *count;
            *count += 1;
            standing.push(pieces.get(&item.object).map(|piece| {
                let absolute = item.transform.clone().unwrap_or_else(|| {
                    self.warnings.push(Warning::InvalidTransform { object: piece.object.name.clone() });
                    Transform::IDENTITY
                });
                let bounds = piece.bounds.through(&absolute);
                (instance, absolute, bounds, listed.get(&(item.object, instance)).copied())
            }));
        }
        let grid = if area.is_some() || plates.len() < 2 {
            Grid::new(area, plates.len())
        } else {
            self.warnings.push(Warning::UnknownBed);
            let known: Vec<_> = standing
                .iter()
                .flatten()
                .filter_map(|(_, _, bounds, listed)| Some(((*listed)?.0, *bounds)))
                .filter(|(_, bounds)| !bounds.is_empty())
                .collect();
            Grid::estimate(plates.len(), &known)
        };
        let items = main
            .items
            .iter()
            .zip(standing)
            .enumerate()
            .map(|(order, (item, standing))| {
                let (instance, absolute, bounds, listed) = standing?;
                let name = || pieces[&item.object].object.name.clone();
                let list = listed.map(|(plate, _)| plate);
                let standing = if ours.contains(&item.object) { list } else { None }.or_else(|| grid.find(&bounds, list));
                let is_only_plate = plates.len() == 1 && area.is_none();
                let found = match (list, standing) {
                    (Some(_), Some(standing)) if area.is_some() => Some(standing),
                    _ => list.or(if is_only_plate { Some(0) } else { standing }),
                };
                let warning = match (list, standing) {
                    (Some(list), Some(standing)) if list != standing => Some(Warning::StandsOnOtherPlate {
                        object: name(),
                        listed: list as u32 + 1,
                        standing: standing as u32 + 1,
                    }),
                    (Some(_), None) if area.is_some() => Some(Warning::OutsidePlate { object: name() }),
                    _ => None,
                };
                self.warnings.extend(warning);
                let corner = found.map_or([0.0; 2], |plate| grid.origin(plate));
                Some(SourceItem {
                    object: item.object,
                    instance,
                    placement: PlacementId(identifier("i", seed, &[&order.to_string()])),
                    plate: found,
                    relative: transform::moved(&absolute, [-corner[0], -corner[1]]),
                    identify: listed.and_then(|(_, identify)| identify),
                })
            })
            .collect();
        (grid, items)
    }
}

struct SharedSettings<'a> {
    project: &'a ProjectFile,
    made: &'a ProjectProfiles,
    references: &'a [(&'a str, u8)],
    profiles: &'a Profiles,
}

impl SharedSettings<'_> {
    fn plate(&self, slots: &[u8], file_plate: &FilePlate, position: usize) -> (PlateSettings, bool) {
        let project = self.project;
        let mut process = self.made.process.clone();
        for (key, filament) in self.references {
            if let Some(slot) = slots.iter().position(|slot| slot == filament) {
                process.changes.insert((*key).to_string(), SettingValue::One((slot + 1).to_string()));
            }
        }
        let table = project.list(TRANSMITTANCE);
        if project.filaments > 0 && table.len() == project.filaments * project.filaments {
            let cell = |from: &u8, to: &u8| {
                table[(usize::from(*from) - 1) * project.filaments + usize::from(*to) - 1].clone()
            };
            let cells = slots.iter().flat_map(|from| slots.iter().map(move |to| cell(from, to))).collect();
            process.changes.insert(TRANSMITTANCE.to_string(), SettingValue::Many(cells));
        }
        for key in keys::TOWER {
            let positions = project.list(key);
            if let Some(value) = positions.get(position).or_else(|| positions.first()) {
                process.changes.insert(key.to_string(), SettingValue::One(value.clone()));
            }
        }
        for key in PLATE_PROCESS_SETTINGS {
            let Some(text) = config_file::value(&file_plate.metadata, key) else { continue };
            let text = process_text(text);
            let current = crate::settings::effective_value(&process, self.profiles, key).map(first);
            if current != Some(text) {
                process.changes.insert(key.to_string(), SettingValue::One(text.to_string()));
            }
        }
        let rows = project.purge_rows();
        let has_valid_purge = rows.is_some() || slots.len() < 2 || project.filaments == 0;
        let volumes = rows.map_or_else(Vec::new, |rows| {
            rows.chunks(project.filaments)
                .flat_map(|block| slots.iter().map(move |from| block.get(usize::from(*from) - 1)))
                .map(|row| {
                    slots
                        .iter()
                        .map(|to| row.and_then(|row| row.get(usize::from(*to) - 1)).cloned().unwrap_or_default())
                        .collect()
                })
                .collect()
        });
        let flag = |key: &str, default| project.text(key).map_or(default, |text| is_on(&text));
        let plate_type = config_file::value(&file_plate.metadata, "bed_type").map(str::to_string);
        let mut settings = PlateSettings {
            printer: self.made.printer.clone(),
            process,
            plate_type: plate_type.or_else(|| project.text("curr_bed_type")).unwrap_or_default(),
            palette: slots.iter().map(|filament| self.made.slots[usize::from(*filament) - 1].clone()).collect(),
            purge: Purge {
                multiplier: project.multiplier(),
                volumes,
                into_infill: flag("flush_into_infill", false),
                into_objects: flag("flush_into_objects", false),
                into_support: flag("flush_into_support", true),
            },
        };
        fill_blank_purge(&mut settings, self.profiles);
        (settings, has_valid_purge)
    }
}

pub const TRANSMITTANCE: &str = "transmittance_matrix";
pub const PLATE_PROCESS_SETTINGS: [&str; 3] = ["print_sequence", "spiral_mode", "skirt_start_angle"];

fn process_text(text: &str) -> &str {
    match text {
        "true" => "1",
        "false" => "0",
        text => text,
    }
}

fn every_instance(main: &ModelFile) -> Vec<config_file::FileInstance> {
    let mut counts: HashMap<u32, usize> = HashMap::new();
    main.items
        .iter()
        .map(|item| {
            let count = counts.entry(item.object).or_default();
            *count += 1;
            config_file::FileInstance { object: item.object, instance: *count - 1, identify: None }
        })
        .collect()
}

pub fn copy_names(package: &Package, entry: &str, count: usize) -> Vec<String> {
    let (start, end) = entry.rsplit_once('.').unwrap_or((entry, "copy"));
    (1..=count)
        .map(|number| {
            let mut name = format!("{start}_copy_{number}.{end}");
            while package.contains(&name) {
                name.insert_str(start.len(), "_other");
            }
            name
        })
        .collect()
}

fn paths(file: &ModelFile) -> impl Iterator<Item = String> {
    file.objects
        .iter()
        .flat_map(|object| &object.components)
        .filter_map(|component| component.path.as_deref())
        .map(|path| clean_path(path).to_string())
}

fn share<T: PartialEq>(known: &mut Vec<Arc<T>>, value: &mut Arc<T>) {
    match known.iter().find(|known| ***known == **value) {
        Some(found) => *value = found.clone(),
        None => known.push(value.clone()),
    }
}

fn empty_slot(color: Color, origin: &Origin, profiles: &mut Profiles) -> PaletteSlot {
    let mut only = ProjectFile::default();
    only.filaments = 1;
    let mut slot = project_profiles(&only, origin, profiles).slots.remove(0);
    slot.color = color;
    slot
}

struct Materials {
    colors: Vec<Color>,
    objects: HashMap<u32, u8>,
}

impl Materials {
    fn new(main: &ModelFile) -> Self {
        let mut result = Self { colors: Vec::new(), objects: HashMap::new() };
        for object in &main.objects {
            let color = object
                .material
                .and_then(|(group, index)| main.materials.get(&group)?.get(index as usize).copied());
            let Some(color) = color else { continue };
            let position = result.colors.iter().position(|known| *known == color).unwrap_or(result.colors.len());
            if position >= 32 {
                continue;
            }
            if position == result.colors.len() {
                result.colors.push(color);
            }
            result.objects.insert(object.id, position as u8 + 1);
        }
        result
    }

    fn filament(&self, object: &FileObject) -> Option<u8> {
        self.objects.get(&object.id).copied()
    }
}

struct Builder<'a> {
    geometry: &'a Geometry,
    seed: &'a str,
    known: usize,
    ranges: &'a [u8],
    material: Option<u8>,
}

impl Builder<'_> {
    fn filament(&self, text: Option<&str>, name: &str, warnings: &mut Vec<Warning>) -> Option<u8> {
        let number: u32 = text?.trim().parse().ok().filter(|number| *number > 0)?;
        match u8::try_from(number) {
            Ok(filament) if self.known == 0 || usize::from(filament) <= self.known => Some(filament),
            _ => {
                warnings.push(Warning::ColorAboveFilaments { object: name.to_string(), color: number });
                Some(1)
            }
        }
    }

    fn build(
        &self,
        root: &FileObject,
        settings: &ConfigObject,
        paint_uses: &mut HashMap<*const PartPaint, PaintUse>,
        warnings: &mut Vec<Warning>,
    ) -> Option<(Piece, ObjectEvidence)> {
        let root_text = root.id.to_string();
        let name = config_file::value(&settings.metadata, "name")
            .filter(|name| !name.is_empty())
            .or(Some(root.name.as_str()).filter(|name| !name.is_empty()))
            .map_or_else(|| format!("Object {root_text}"), str::to_string);
        let mut found = self.geometry.parts(root, warnings, &name);
        if found.is_empty() {
            return None;
        }
        let mut is_whole = !found.iter().any(|part| part.mesh.has_old_paint);
        let ranges: Vec<(usize, usize)> = settings.parts.iter().filter_map(|part| part.triangles).collect();
        let is_split = found.len() == 1 && ranges.len() > 1 && ranges.len() == settings.parts.len();
        if is_split {
            let whole = found.remove(0);
            found = ranges
                .iter()
                .map(|range| FoundPart {
                    entry: whole.entry.clone(),
                    object: whole.object,
                    transform: whole.transform.clone(),
                    mesh: slice_mesh(&whole.mesh, *range),
                    name: whole.name.clone(),
                })
                .collect();
            is_whole = false;
        }
        let color = self
            .filament(config_file::value(&settings.metadata, "extruder"), &name, warnings)
            .or(self.material)
            .unwrap_or(1);

        let mut colors = BTreeSet::new();
        let mut bounds = Bounds::EMPTY;
        let mut parts = Vec::with_capacity(found.len());
        let mut invalid = 0;
        let mut highest = 0;
        let single = found.len() == 1;
        let mut has_normal_part = false;
        for (index, piece) in found.into_iter().enumerate() {
            let config = part_settings(settings, index, piece.object, is_split);
            let metadata = config.map_or(&[][..], |config| config.metadata.as_slice());
            let kind = config.map_or(PartKind::Normal, |config| config.kind.clone());
            let own = self.filament(config_file::value(metadata, "extruder"), &name, warnings).filter(|_| !single);
            let overrides = config_file::piece_settings(metadata);
            bounds.include(&Bounds::of(&piece.mesh.mesh).through(&piece.transform));
            let used = paint_uses.entry(Arc::as_ptr(&piece.mesh.paint)).or_insert_with(|| paint_use(&piece.mesh.paint));
            invalid += used.invalid;
            match kind {
                PartKind::Normal => {
                    has_normal_part = true;
                    colors.insert(own.unwrap_or(color));
                    colors.extend(&used.states);
                    highest = highest.max(used.states.last().copied().unwrap_or(0));
                    colors.extend(references(&overrides, false));
                }
                PartKind::Modifier => {
                    colors.extend(own);
                    colors.extend(references(&overrides, false));
                }
                _ => {}
            }
            parts.push(Part {
                id: PartId(identifier("v", self.seed, &[&root_text, &index.to_string()])),
                name: config_file::value(metadata, "name")
                    .filter(|text| !text.is_empty())
                    .or(Some(piece.name.as_str()).filter(|text| !text.is_empty()))
                    .unwrap_or(&name)
                    .to_string(),
                kind,
                mesh: piece.mesh.mesh,
                paint: piece.mesh.paint,
                transform: piece.transform,
                color: own.map(ColorId),
                overrides,
                source: is_whole.then_some(MeshSource { entry: piece.entry, object: piece.object }),
            });
        }
        if invalid > 0 {
            warnings.push(Warning::InvalidPaint { object: name.clone(), triangles: invalid });
        }
        if self.known > 0 && usize::from(highest) > self.known {
            warnings.push(Warning::PaintAboveFilaments { object: name.clone(), highest, filaments: self.known });
        }
        let overrides = config_file::piece_settings(&settings.metadata);
        colors.extend(references(&overrides, false));
        colors.extend(self.ranges);
        colors.remove(&0);
        let mut support_colors = references(&overrides, true);
        support_colors.extend(parts.iter().flat_map(|part| references(&part.overrides, true)));
        let mentioned: BTreeSet<u8> = parts
            .iter()
            .filter_map(|part| part.color.map(|color| color.0))
            .chain(parts.iter().filter_map(|part| paint_uses.get(&Arc::as_ptr(&part.paint))).flat_map(|used| &used.states).copied())
            .chain(colors.iter().copied())
            .chain(support_colors.iter().copied())
            .chain([color])
            .collect();
        let evidence = ObjectEvidence {
            object: ObjectId(identifier("o", self.seed, &[&root_text])),
            token: config_file::value(&settings.metadata, "module")
                .filter(|text| text.starts_with(TOKEN_PREFIX))
                .map(|text| ObjectToken(text.to_string())),
            name: name.clone(),
            universal_identifier: root.universal_identifier.clone(),
            triangles: parts.iter().map(|part| part.mesh.triangles.len()).collect(),
            colors: mentioned
                .into_iter()
                .filter(|color| self.known == 0 || usize::from(*color) <= self.known)
                .map(|color| (ColorId(color), FileFilament(color)))
                .collect(),
            settings: overrides.clone(),
            parts: parts.iter().map(|part| part.overrides.clone()).collect(),
        };
        let object = Object {
            id: evidence.object.clone(),
            name,
            color: ColorId(color),
            parts,
            overrides,
            reserved_colors: self
                .ranges
                .iter()
                .filter(|color| self.known == 0 || usize::from(**color) <= self.known)
                .map(|color| ColorId(*color))
                .collect(),
            source: Some(MeshSource { entry: self.geometry.main_entry.clone(), object: root.id }),
        };
        Some((Piece { object, bounds, colors, support_colors, has_normal_part }, evidence))
    }
}

pub fn part_settings(settings: &ConfigObject, index: usize, object: u32, by_position: bool) -> Option<&ConfigPart> {
    let same = |part: &&ConfigPart| part.id == Some(object);
    settings
        .parts
        .get(index)
        .filter(|part| by_position || same(part) || (part.id.is_none() && part.triangles.is_some()))
        .or_else(|| settings.parts.iter().find(same))
}

pub fn references(overrides: &Settings, for_supports: bool) -> BTreeSet<u8> {
    overrides
        .iter()
        .filter(|(key, _)| {
            keys::is_reference(key)
                && keys::SUPPORT_REFERENCES.contains(&key.as_str()) == for_supports
                && *key != "wipe_tower_filament"
        })
        .filter_map(|(_, value)| first(value).trim().parse().ok())
        .filter(|filament| *filament > 0)
        .collect()
}

fn paint_use(part: &PartPaint) -> PaintUse {
    let mut states = BTreeSet::new();
    let mut broken: HashSet<&str> = HashSet::new();
    for text in part.color.texts() {
        match paint::states(text) {
            Ok(found) => states.extend(found),
            Err(_) => {
                broken.insert(text);
            }
        }
    }
    states.remove(&0);
    let invalid = if broken.is_empty() {
        0
    } else {
        part.color.painted().filter(|(_, text)| broken.contains(text)).count()
    };
    PaintUse { states, invalid }
}

fn slice_mesh(whole: &FileMesh, (first, last): (usize, usize)) -> FileMesh {
    let count = whole.mesh.triangles.len();
    let start = first.min(count);
    let end = last.saturating_add(1).clamp(start, count);
    let mut numbers: HashMap<u32, u32> = HashMap::new();
    let mut mesh = Mesh::default();
    let mut part = PartPaint::default();
    for (index, triangle) in whole.mesh.triangles[start..end].iter().enumerate() {
        mesh.triangles.push(triangle.map(|corner| {
            *numbers.entry(corner).or_insert_with(|| {
                mesh.vertices.push(whole.mesh.vertices[corner as usize]);
                mesh.vertices.len() as u32 - 1
            })
        }));
        part.color.set(index, whole.paint.color.get(start + index));
        part.support.set(index, whole.paint.support.get(start + index));
        part.seam.set(index, whole.paint.seam.get(start + index));
        part.fuzzy.set(index, whole.paint.fuzzy.get(start + index));
    }
    FileMesh { mesh: Arc::new(mesh), paint: Arc::new(part), ..FileMesh::default() }
}
