use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::Arc;

use slicer_model::exchange::TOKEN_PREFIX;
use slicer_model::{
    ColorId, Document, Mesh, MeshSource, Object, ObjectId, Part, PartId, PartPaint, Placement, PlacementId,
};
use slicer_package::paint::{self, MAXIMUM_STATE};

use super::filaments::FileFilaments;
use super::mesh::{Numbers, Painting};
use super::project::{effective_process, reference};
use crate::error::{SaveError, Warning};
use crate::keys;
use crate::load::references;
use crate::settings::{first, is_on, joined};
use crate::source::{SPARE_ENDING, Source};

pub type Texts = BTreeMap<String, String>;

pub struct Placed<'a> {
    pub plate: Option<usize>,
    pub placement: &'a Placement,
}

pub struct Group<'a> {
    pub object: &'a Object,
    pub token: String,
    pub placed: Vec<Placed<'a>>,
    pub numbers: Numbers,
    pub base: u8,
    pub settings: Texts,
    pub reused: Option<usize>,
    pub cloned_from: Option<usize>,
    pub parts: Vec<PlannedPart<'a>>,
    pub is_spare: bool,
    pub file_id: u32,
}

pub struct PlannedPart<'a> {
    pub part: &'a Part,
    pub existing: Option<usize>,
    pub mesh: MeshPlace,
    pub settings: Texts,
    pub color: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MeshPlace {
    Source(MeshSource, usize),
    New(usize),
}

pub enum Variant {
    Identical,
    Painted(Painting),
}

#[derive(Default)]
pub struct Meshes {
    pub variants: BTreeMap<MeshSource, Vec<Variant>>,
    pub added: Vec<(Arc<Mesh>, Painting)>,
}

impl Meshes {
    fn reuse(&mut self, source: &MeshSource, written: &Arc<PartPaint>, painting: Painting) -> MeshPlace {
        let is_identical = painting.gives(written);
        let variants = self.variants.entry(source.clone()).or_default();
        let found = variants.iter().position(|variant| match variant {
            Variant::Identical => is_identical,
            Variant::Painted(known) => !is_identical && known.is_same(&painting),
        });
        let index = found.unwrap_or_else(|| {
            variants.push(if is_identical { Variant::Identical } else { Variant::Painted(painting) });
            variants.len() - 1
        });
        MeshPlace::Source(source.clone(), index)
    }

    fn add(&mut self, mesh: &Arc<Mesh>, painting: Painting) -> MeshPlace {
        let found = self.added.iter().position(|(known, other)| Arc::ptr_eq(known, mesh) && other.is_same(&painting));
        MeshPlace::New(found.unwrap_or_else(|| {
            self.added.push((mesh.clone(), painting));
            self.added.len() - 1
        }))
    }
}

fn is_same_mesh(first: &Arc<Mesh>, second: &Arc<Mesh>) -> bool {
    Arc::ptr_eq(first, second) || first == second
}

fn part_states(paint: &PartPaint) -> BTreeSet<u8> {
    let texts = paint.color.texts();
    texts.filter_map(|text| paint::states(text).ok()).flatten().filter(|state| *state > 0).collect()
}

fn painted_states(object: &Object, known: &mut HashMap<*const PartPaint, BTreeSet<u8>>) -> BTreeSet<u8> {
    let mut states = BTreeSet::new();
    for part in &object.parts {
        states.extend(known.entry(Arc::as_ptr(&part.paint)).or_insert_with(|| part_states(&part.paint)).iter());
    }
    states
}

pub fn plate_settings(document: &Document, filaments: &FileFilaments) -> Result<Vec<Texts>, SaveError> {
    let effective =
        document.plates.iter().map(|plate| effective_process(plate, &document.profiles)).collect::<Result<Vec<_>, _>>()?;
    let Some(main) = effective.first() else { return Ok(Vec::new()) };
    let keys: BTreeSet<&String> = effective.iter().flat_map(|settings| settings.keys()).collect();
    let differing: BTreeSet<&str> = keys
        .into_iter()
        .filter(|key| keys::is_object_capable(key))
        .filter(|key| {
            let same = |settings: &slicer_model::Settings| match (main.get(*key), settings.get(*key)) {
                (Some(main), Some(own)) => main == own || joined(main) == joined(own),
                (main, own) => main.is_none() && own.is_none(),
            };
            effective.iter().any(|settings| !same(settings))
        })
        .map(String::as_str)
        .collect();
    let mut result = Vec::new();
    for (position, (plate, settings)) in document.plates.iter().zip(&effective).enumerate() {
        let changed = plate.settings.process.changes.keys().map(String::as_str);
        let changed = changed.filter(|key| keys::is_object_capable(key));
        let mut texts: Texts = changed
            .chain(differing.iter().copied())
            .filter_map(|key| Some((key.to_string(), joined(settings.get(key)?))))
            .collect();
        for key in keys::REFERENCES {
            let number = |position| reference(document, filaments, position, key).unwrap_or(0);
            let own = number(position);
            if key != "wipe_tower_filament" && own > 0 && (0..document.plates.len()).any(|other| number(other) != own) {
                texts.insert(key.to_string(), own.to_string());
            }
        }
        result.push(texts);
    }
    Ok(result)
}

pub fn renumbered_settings(settings: &slicer_model::Settings, resolve: &impl Fn(u8) -> u8) -> Texts {
    settings
        .iter()
        .map(|(key, value)| {
            let filament = first(value).trim().parse::<u8>().ok().filter(|filament| *filament > 0);
            let text = match filament.filter(|_| keys::is_reference(key)) {
                Some(filament) => resolve(filament).to_string(),
                None => joined(value),
            };
            (key.clone(), text)
        })
        .collect()
}

type Shared<'a> = HashMap<&'a ObjectId, Numbers>;
type Way<'a> = &'a dyn Fn(&Group) -> Option<usize>;

pub struct Planner<'a> {
    pub document: &'a Document,
    pub source: Option<&'a Source>,
    pub filaments: &'a FileFilaments,
    pub warnings: &'a mut Vec<Warning>,
}

impl<'a> Planner<'a> {
    pub fn plan(self) -> Result<(Vec<Group<'a>>, Meshes), SaveError> {
        let plate_settings = plate_settings(self.document, self.filaments)?;
        let mut paints = HashMap::new();
        let shared = self.shared_numbers();
        let mut groups: Vec<Group<'a>> = Vec::new();
        let mut known: HashMap<(&ObjectId, Numbers, Option<Texts>), usize> = HashMap::new();
        let on_plates = self.document.plates.iter().enumerate().flat_map(|(index, plate)| {
            plate.placements.iter().map(move |placement| Placed { plate: Some(index), placement })
        });
        let outside = self.document.unplaced.iter().map(|placement| Placed { plate: None, placement });
        for placed in on_plates.chain(outside) {
            let identifier = &placed.placement.object;
            let object =
                self.document.objects.get(identifier).ok_or_else(|| SaveError::MissingObject(identifier.clone()))?;
            let states = painted_states(object, &mut paints);
            let numbers = self.numbers(object, &states, Some(&placed), &shared);
            let mut settings = placed.plate.map(|plate| plate_settings[plate].clone()).unwrap_or_default();
            settings.retain(|key, _| !object.overrides.contains_key(key));
            let key = (&object.id, numbers.clone(), placed.plate.map(|_| settings.clone()));
            if let Some(position) = known.get(&key) {
                groups[*position].placed.push(placed);
                continue;
            }
            known.insert(key, groups.len());
            known.entry((&object.id, numbers.clone(), None)).or_insert(groups.len());
            groups.push(self.group(object, numbers, settings, vec![placed]));
        }
        let mut written: BTreeSet<&ObjectId> = groups.iter().map(|group| &group.object.id).collect();
        for object in self.document.objects.values() {
            if written.insert(&object.id) {
                let states = painted_states(object, &mut paints);
                let numbers = self.numbers(object, &states, None, &shared);
                let mut group = self.group(object, numbers, Texts::new(), Vec::new());
                group.is_spare = true;
                groups.push(group);
                self.warnings.push(Warning::ObjectWithoutPlacement { object: object.name.clone() });
            }
        }
        self.name_tokens(&mut groups);
        self.reuse(&mut groups);
        let mut meshes = Meshes::default();
        let source_parts: HashMap<&MeshSource, &Part> = self
            .source
            .iter()
            .flat_map(|source| &source.objects)
            .flat_map(|object| &object.object.parts)
            .filter_map(|part| Some((part.source.as_ref()?, part)))
            .collect();
        for group in &mut groups {
            self.parts(group, &mut meshes, &source_parts);
        }
        Ok((groups, meshes))
    }

    fn group(
        &self,
        object: &'a Object,
        numbers: Numbers,
        mut settings: Texts,
        placed: Vec<Placed<'a>>,
    ) -> Group<'a> {
        settings.retain(|key, _| !object.overrides.contains_key(key));
        let own = match object.parts.as_slice() {
            [only] => only.color.unwrap_or(object.color),
            _ => object.color,
        };
        let normal = object.parts.iter().map(|part| part.color.unwrap_or(object.color));
        let base = [own].into_iter().chain(normal).find_map(|color| numbers.get(&color.0)).copied().unwrap_or(1);
        Group {
            object,
            token: String::new(),
            placed,
            numbers,
            base,
            settings,
            reused: None,
            cloned_from: None,
            parts: Vec::new(),
            is_spare: false,
            file_id: 0,
        }
    }

    fn shared_numbers(&self) -> Shared<'a> {
        let mut shared = Shared::new();
        for (plate, settings) in self.document.plates.iter().enumerate() {
            for placement in &settings.placements {
                let own = shared.entry(&placement.object).or_default();
                for (color, slot) in &placement.color_map {
                    if let Some(number) = self.slot(Some(plate), *slot) {
                        own.entry(color.0).or_insert(number);
                    }
                }
            }
        }
        shared
    }

    fn numbers(&self, object: &Object, states: &BTreeSet<u8>, placed: Option<&Placed>, shared: &Shared) -> Numbers {
        let count = self.filaments.count();
        let is_loaded = self.source.is_some_and(|source| source.keeps_numbering(object));
        let mut needed = states.clone();
        needed.insert(object.color.0);
        needed.extend(object.parts.iter().filter_map(|part| part.color).map(|color| color.0));
        for settings in object.parts.iter().map(|part| &part.overrides).chain([&object.overrides]) {
            needed.extend(references(settings, false));
            needed.extend(references(settings, true));
        }
        needed.extend(object.reserved_colors.iter().map(|color| color.0));
        if let Some(placed) = placed {
            needed.extend(placed.placement.color_map.keys().map(|color| color.0));
        }
        needed.remove(&0);
        let mut numbers = Numbers::new();
        for color in needed {
            let mapped = placed
                .and_then(|placed| self.slot(placed.plate, *placed.placement.color_map.get(&ColorId(color))?))
                .or_else(|| shared.get(&object.id)?.get(&color).copied())
                .or_else(|| {
                    let sources = &self.filaments.sources;
                    sources.get(usize::from(color) - 1).copied().flatten().filter(|_| is_loaded)
                })
                .or_else(|| {
                    let above = usize::from(color).checked_sub(self.filaments.sources.len()).filter(|above| *above > 0)?;
                    let moved = usize::from(count) + above;
                    u8::try_from(moved).ok().filter(|moved| is_loaded && states.contains(&color) && *moved <= MAXIMUM_STATE)
                })
                .or_else(|| placed.is_none().then_some( if color <= count { color } else { 1 }));
            if let Some(number) = mapped {
                numbers.insert(color, number);
            }
        }
        numbers
    }

    fn slot(&self, plate: Option<usize>, slot: slicer_model::SlotIndex) -> Option<u8> {
        let slot = usize::from(slot.0);
        match plate {
            Some(plate) => self.filaments.slots[plate].get(slot).copied().flatten(),
            None => self.filaments.shelf.get(slot).copied().flatten(),
        }
    }

    fn name_tokens(&self, groups: &mut [Group]) {
        let mut seen: HashMap<ObjectId, usize> = HashMap::new();
        let mut used = BTreeSet::new();
        for group in groups {
            let count = seen.entry(group.object.id.clone()).or_default();
            *count += 1;
            let plate = group.placed.iter().find_map(|placed| placed.plate);
            let mut token = format!("{TOKEN_PREFIX}{}", group.object.id.0);
            if group.is_spare {
                token.push_str(SPARE_ENDING);
            } else if *count > 1 {
                let place = plate.map_or("outside", |plate| self.document.plates[plate].id.0.as_str());
                token = format!("{token}.{place}");
            }
            let mut unique = token.clone();
            let mut number = 2;
            while !used.insert(unique.clone()) {
                unique = format!("{token}.{number}");
                number += 1;
            }
            group.token = unique;
        }
    }

    fn reuse(&self, groups: &mut [Group]) {
        let Some(source) = self.source else { return };
        let mut claimed = vec![false; source.objects.len()];
        let positions: HashMap<u32, usize> =
            source.objects.iter().enumerate().map(|(position, object)| (object.id, position)).collect();
        let position = |file_id: u32| positions.get(&file_id).copied();
        let placements: HashMap<&PlacementId, u32> =
            source.items.iter().flatten().map(|item| (&item.placement, item.object)).collect();
        let tokens: HashMap<&str, usize> = source
            .objects
            .iter()
            .enumerate()
            .rev()
            .filter_map(|(position, object)| Some((object.token.as_deref()?, position)))
            .collect();
        let by_placement = |group: &Group| {
            group.placed.iter().find_map(|placed| placements.get(&placed.placement.id)).and_then(|file_id| position(*file_id))
        };
        let by_token = |group: &Group| tokens.get(group.token.as_str()).copied();
        let by_source = |group: &Group| {
            let own = group.object.source.as_ref().filter(|own| own.entry == source.model_entry)?;
            position(own.object)
        };
        let ways: [Way; 3] = [&by_placement, &by_token, &by_source];
        for way in ways {
            for group in groups.iter_mut().filter(|group| group.reused.is_none()) {
                if let Some(found) = way(group).filter(|found| !claimed[*found]) {
                    claimed[found] = true;
                    group.reused = Some(found);
                }
            }
        }
        for group in groups.iter_mut() {
            group.cloned_from = group.reused.or_else(|| by_source(group));
        }
    }

    fn parts(&self, group: &mut Group<'a>, meshes: &mut Meshes, source_parts: &HashMap<&MeshSource, &Part>) {
        let original = self.source.zip(group.cloned_from).map(|(source, position)| &source.objects[position]);
        let count = self.filaments.count();
        let fallback = group.base;
        let numbers = &group.numbers;
        let resolve = |color: u8| {
            numbers.get(&color).copied().unwrap_or(if color > count { color } else { fallback })
        };
        let known = original.map_or(&[][..], |original| original.object.parts.as_slice());
        let mut taken = vec![false; known.len()];
        let has_same_length = known.len() == group.object.parts.len();
        let by_id: HashMap<&PartId, usize> = known.iter().enumerate().map(|(index, part)| (&part.id, index)).collect();
        let mut by_source: HashMap<&MeshSource, VecDeque<usize>> = HashMap::new();
        let wanted: BTreeSet<&PartId> = group.object.parts.iter().map(|part| &part.id).collect();
        for (index, part) in known.iter().enumerate() {
            if let Some(source) = part.source.as_ref().filter(|_| !wanted.contains(&part.id)) {
                by_source.entry(source).or_default().push_back(index);
            }
        }
        for (index, part) in group.object.parts.iter().enumerate() {
            let is_free = |other: &usize| !taken[*other];
            let existing = by_id
                .get(&part.id)
                .copied()
                .filter(is_free)
                .or_else(|| {
                    let others = by_source.get_mut(part.source.as_ref()?)?;
                    std::iter::from_fn(|| others.pop_front()).find(is_free)
                })
                .or_else(|| Some(index).filter(|other| has_same_length && is_free(other)));
            if let Some(existing) = existing {
                taken[existing] = true;
            }
            let changed = part_states(&part.paint)
                .into_iter()
                .filter_map(|state| Some((state, *numbers.get(&state)?)))
                .filter(|(from, to)| from != to)
                .collect();
            let painting = Painting { paint: part.paint.clone(), numbers: changed };
            let from_existing = existing.map(|existing| &known[existing]);
            let usable = from_existing
                .into_iter()
                .chain(part.source.as_ref().and_then(|wanted| source_parts.get(wanted).copied()))
                .find(|other| other.source.is_some() && is_same_mesh(&other.mesh, &part.mesh));
            let mesh = match usable.and_then(|other| Some((other.source.as_ref()?, &other.paint))) {
                Some((place, written)) => meshes.reuse(place, written, painting),
                None => meshes.add(&part.mesh, painting),
            };
            group.parts.push(PlannedPart {
                part,
                existing,
                mesh,
                settings: renumbered_settings(&part.overrides, &resolve),
                color: part.color.map(|color| resolve(color.0)),
            });
        }
        let own = renumbered_settings(&group.object.overrides, &resolve);
        group.settings.extend(own);
    }
}

pub fn flag(text: &str) -> &'static str {
    if is_on(text) { "true" } else { "false" }
}
