use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::io::{self, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use slicer_model::exchange::METADATA_NAME;
use slicer_model::{Mesh, MeshSource, Placement, PlacementId, Transform};
use slicer_package::{Package, PackedEntry};

use super::mesh::{Action, Painting, Pieces, Style, rewrite, write_object};
use super::objects::{Group, MeshPlace, Meshes, Variant};
use super::project::NEW_VERSION;
use crate::error::SaveError;
use crate::grid::Grid;
use crate::load::clean_path;
use crate::source::Source;
use crate::transform::{self, Bounds};
use crate::xml::{self, Element, Node, Tree};

const MAXIMUM_IDENTIFIER: u32 = 1 << 30;
const MODEL_RELATION: &str = "http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel";
const PRODUCTION: &str = "http://schemas.microsoft.com/3dmanufacturing/production/2015/06";
pub const EMPTY_MODEL: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<model unit=\"millimeter\" xml:lang=\"en-US\" xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\" xmlns:BambuStudio=\"http://schemas.bambulab.com/package/2021\" xmlns:p=\"http://schemas.microsoft.com/3dmanufacturing/production/2015/06\" requiredextensions=\"p\">\n <metadata name=\"BambuStudio:3mfVersion\">1</metadata>\n <resources>\n </resources>\n <build>\n </build>\n</model>\n";

pub struct WrittenModel {
    pub mesh_ids: HashMap<(usize, usize), u32>,
    pub built: Built,
}

#[derive(Default)]
pub struct Built {
    pub order: Vec<u32>,
    pub instances: HashMap<PlacedAt, (u32, usize)>,
    pub items: HashMap<(u32, usize), Option<(u32, usize)>>,
    pub identify: HashMap<PlacedAt, u32>,
}

pub type PlacedAt = (usize, usize);

#[derive(PartialEq, Eq, Hash)]
enum ItemKey<'a> {
    Placement(&'a PlacementId),
    Place(u32, Option<usize>, [u64; 12]),
    Plate(u32, Option<usize>),
    Object(u32),
}

#[derive(Clone)]
struct MeshId {
    entry: Option<String>,
    object: u32,
}

enum Job<'a> {
    Repaint { entry: &'a str, objects: BTreeMap<u32, &'a Painting> },
    Extract { place: &'a MeshSource, object: u32, painting: &'a Painting },
    New { object: u32, mesh: &'a Mesh, painting: &'a Painting },
    Main(&'a Tree<'a>),
}

const WRITERS: usize = 4;

impl<'a> Job<'a> {
    fn write(&self, package: &Package, output: &mut dyn Write) -> io::Result<()> {
        let from = |entry: &str, output: &mut dyn Write, action: &dyn Fn(u32) -> Action<'a>| {
            package.read_entry(entry, |reader| rewrite(reader, action, output)).map_err(io::Error::other)
        };
        match self {
            Self::Repaint { entry, objects } => from(entry, output, &|identifier| {
                objects.get(&identifier).map_or(Action::Copy, |painting| Action::Repaint(painting))
            }),
            Self::Extract { place, object, painting } => from(&place.entry, output, &|identifier| {
                if identifier == place.object { Action::Extract(*object, painting) } else { Action::Drop }
            }),
            Self::New { object, mesh, painting } => {
                let (head, tail) = EMPTY_MODEL.split_once(" </resources>").unwrap_or_default();
                output.write_all(head.as_bytes())?;
                output.write_all(b"  ")?;
                let style = Style { unit: 1.0, prefix: "", production: Some("p") };
                write_object(*object, mesh, painting, &style, output)?;
                output.write_all(b"\n </resources>")?;
                output.write_all(tail.as_bytes())
            }
            Self::Main(tree) => tree.write_to(output),
        }
    }
}

fn run_jobs(package: &Package, jobs: &[(String, Job)]) -> Result<Vec<PackedEntry>, SaveError> {
    let next = AtomicUsize::new(0);
    let results = Mutex::new(Vec::new());
    let work = || {
        while let Some((position, (_, job))) =
            Some(next.fetch_add(1, Ordering::Relaxed)).and_then(|position| Some((position, jobs.get(position)?)))
        {
            let packed = PackedEntry::new(&|output: &mut dyn Write| job.write(package, output));
            results.lock().unwrap_or_else(PoisonError::into_inner).push((position, packed));
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..WRITERS.min(jobs.len()) {
            scope.spawn(work);
        }
        work();
    });
    let mut results = results.into_inner().unwrap_or_else(PoisonError::into_inner);
    results.sort_by_key(|(position, _)| *position);
    results.into_iter().map(|(_, packed)| packed.map_err(SaveError::from)).collect()
}

struct Comparison<'a>(&'a [u8]);

impl Write for Comparison<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match self.0.strip_prefix(bytes) {
            Some(rest) => {
                self.0 = rest;
                Ok(bytes.len())
            }
            None => Err(io::Error::other("different")),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn repainted<'x>(element: Arc<Element<'x>>, object: Option<u32>, painting: Painting) -> Node<'x> {
    Node::Produced(Arc::new(move |output: &mut dyn Write| {
        let mut reader = Pieces(element.pieces().into());
        let action = |_| match object {
            Some(object) => Action::Extract(object, &painting),
            None => Action::Repaint(&painting),
        };
        rewrite(&mut reader, action, output)
    }))
}

pub struct ModelEdit<'a, 'b> {
    pub source: Option<&'a Source>,
    pub entry: &'a str,
    pub grid: &'a Grid,
    pub matches: &'a [Option<usize>],
    pub meshes: &'a Meshes,
    pub package: &'b mut Package,
}

fn broken(entry: &str) -> impl Fn(String) -> SaveError {
    move |reason| SaveError::BrokenSource { entry: entry.to_string(), reason }
}

impl ModelEdit<'_, '_> {
    pub fn run(mut self, groups: &mut [Group]) -> Result<WrittenModel, SaveError> {
        let error = broken(self.entry);
        let bytes = self.package.bytes(self.entry)?;
        let mut tree = Tree::parse(&bytes, &["mesh"]).map_err(&error)?;
        let root = tree.root_mut().ok_or_else(|| error("there is no model element".into()))?;
        let name = String::from_utf8_lossy(root.name()).into_owned();
        let prefix = name.strip_suffix("model").unwrap_or_default().to_string();
        let production = xml::attributes(&root.open)
            .find(|attribute| attribute.value == PRODUCTION.as_bytes())
            .map(|attribute| String::from_utf8_lossy(xml::local(attribute.name)).into_owned());
        let production = production.as_deref().filter(|production| *production != "xmlns");
        for wanted in ["resources", "build"] {
            if root.child(wanted).is_none() {
                root.append(Element::new(&format!("{prefix}{wanted}"), &[]), 1);
            }
        }
        let moved = self.source.map(|source| &source.moved).filter(|moved| !moved.is_empty());
        if let (Some(moved), Some(resources)) = (moved, root.child_mut("resources")) {
            for component in resources.elements_mut().filter_map(|object| object.child_mut("components")).flat_map(Element::elements_mut) {
                let path = component.local_attribute("path").map(|(_, path)| clean_path(&path).to_string());
                if let Some(name) = path.zip(component.number("objectid")).and_then(|place| moved.get(&place)) {
                    component.set_local_attribute("path", production.unwrap_or("p"), &format!("/{name}"));
                }
            }
        }
        let mut used = self.source.map(|source| source.used_identifiers.clone()).unwrap_or_default();
        let mut next = used.last().copied().filter(|highest| *highest < MAXIMUM_IDENTIFIER).unwrap_or(0);
        let mut fresh = || {
            next += 1;
            while !used.insert(next) {
                next += 1;
            }
            next
        };

        let folder = self.entry.rsplit_once('/').map_or("", |(folder, _)| folder);
        let mut taken = BTreeSet::new();
        let mut new_entry = |identifier: u32| {
            let mut entry = format!("{folder}/Objects/object_{identifier}.model").trim_start_matches('/').to_string();
            while self.package.contains(&entry) || !taken.insert(entry.clone()) {
                entry = entry.replace("/object_", "/object_new_");
            }
            entry
        };
        let mut variants: BTreeMap<(&MeshSource, usize), MeshId> = BTreeMap::new();
        let mut repaints: BTreeMap<&str, BTreeMap<u32, &Painting>> = BTreeMap::new();
        let mut inline_copies: BTreeMap<u32, Vec<(u32, &Painting)>> = BTreeMap::new();
        let mut jobs: Vec<(String, Job)> = Vec::new();
        for (place, wanted) in &self.meshes.variants {
            let is_main = place.entry == self.entry;
            let own_entry = (!is_main).then(|| place.entry.clone());
            let mut is_free = !wanted.iter().any(|variant| matches!(variant, Variant::Identical));
            for (index, variant) in wanted.iter().enumerate() {
                let written = match variant {
                    Variant::Identical => MeshId { entry: own_entry.clone(), object: place.object },
                    Variant::Painted(painting) if is_free => {
                        is_free = false;
                        repaints.entry(&place.entry).or_default().insert(place.object, painting);
                        MeshId { entry: own_entry.clone(), object: place.object }
                    }
                    Variant::Painted(painting) if is_main => {
                        let object = fresh();
                        inline_copies.entry(place.object).or_default().push((object, painting));
                        MeshId { entry: None, object }
                    }
                    Variant::Painted(painting) => {
                        let object = fresh();
                        let entry = new_entry(object);
                        jobs.push((entry.clone(), Job::Extract { place, object, painting }));
                        MeshId { entry: Some(entry), object }
                    }
                };
                variants.insert((place, index), written);
            }
        }
        let unit = self.source.map_or(1.0, |source| source.unit);
        let mut added = Vec::new();
        let mut inline = Vec::new();
        for (mesh, painting) in &self.meshes.added {
            let object = fresh();
            if production.is_some() {
                let entry = new_entry(object);
                jobs.push((entry.clone(), Job::New { object, mesh, painting }));
                added.push(MeshId { entry: Some(entry), object });
            } else {
                let (mesh, painting, prefix) = (mesh.clone(), painting.clone(), prefix.clone());
                inline.push(Node::Produced(Arc::new(move |output: &mut dyn Write| {
                    let style = Style { unit, prefix: &prefix, production: None };
                    write_object(object, &mesh, &painting, &style, output)
                })));
                added.push(MeshId { entry: None, object });
            }
        }

        let mut mesh_ids = HashMap::new();
        for (group, planned) in groups.iter().enumerate() {
            for (part, planned) in planned.parts.iter().enumerate() {
                let written = match &planned.mesh {
                    MeshPlace::Source(place, index) => variants[&(place, *index)].clone(),
                    MeshPlace::New(index) => added[*index].clone(),
                };
                mesh_ids.insert((group, part), written);
            }
        }

        let main_repaints = repaints.remove(self.entry).unwrap_or_default();
        jobs.extend(repaints.into_iter().map(|(entry, objects)| (entry.to_string(), Job::Repaint { entry, objects })));
        let style = Style { unit, prefix: &prefix, production };
        self.objects(root, groups, &mesh_ids, &mut fresh, &style);
        self.main_meshes(root, &main_repaints, &inline_copies, inline);
        let built = self.build(root, groups, &style);
        self.metadata(root, &prefix);

        let mut comparison = Comparison(&bytes);
        let is_changed = tree.write_to(&mut comparison).is_err() || !comparison.0.is_empty();
        if is_changed {
            jobs.push((self.entry.to_string(), Job::Main(&tree)));
        }
        let packed = run_jobs(&*self.package, &jobs)?;
        let new: Vec<String> = mesh_ids.values().filter_map(|written| written.entry.clone()).collect();
        let names: Vec<String> = jobs.into_iter().map(|(entry, _)| entry).collect();
        let is_moved = |entry: &String| moved.is_some_and(|moved| moved.values().any(|name| name == entry));
        let new = new.into_iter().filter(|entry| !self.package.contains(entry) || is_moved(entry)).collect();
        self.relations(&tree, &new)?;
        for (entry, packed) in names.iter().zip(packed) {
            self.package.set_packed(entry, packed);
        }
        let mesh_ids = mesh_ids.into_iter().map(|(at, written)| (at, written.object)).collect();
        Ok(WrittenModel { mesh_ids, built })
    }

    fn objects(
        &self,
        root: &mut Element,
        groups: &mut [Group],
        mesh_ids: &HashMap<(usize, usize), MeshId>,
        fresh: &mut impl FnMut() -> u32,
        style: &Style,
    ) {
        let Style { unit, prefix, production } = *style;
        let Some(resources) = root.child_mut("resources") else { return };
        let originals: HashMap<u32, Element> = resources
            .elements()
            .filter(|element| element.is("object"))
            .filter_map(|element| Some((element.number("id")?, element.clone())))
            .collect();
        let mesh_roots: BTreeSet<u32> =
            self.meshes.variants.keys().filter(|place| place.entry == self.entry).map(|place| place.object).collect();
        let mut keep: BTreeSet<u32> = BTreeSet::new();
        let mut changed: HashMap<u32, Element> = HashMap::new();
        let mut appended = Vec::new();
        for (index, group) in groups.iter_mut().enumerate() {
            let source_object = |position: usize| self.source.map(|source| &source.objects[position]);
            let reused = group.reused.and_then(source_object);
            let base = group.cloned_from.and_then(source_object);
            let original = base.and_then(|base| Some((base, originals.get(&base.id)?)));
            let is_direct = original.is_some_and(|(_, element)| element.child("components").is_none());
            let references: Vec<(Option<String>, u32, Transform, Option<usize>)> = group
                .parts
                .iter()
                .enumerate()
                .map(|(part, planned)| {
                    let written = &mesh_ids[&(index, part)];
                    let place = transform::scale_offset(&planned.part.transform, 1.0 / unit);
                    (written.entry.clone(), written.object, place, planned.existing)
                })
                .collect();
            let same_transform = |existing: usize, part: usize| {
                base.is_some_and(|base| base.object.parts[existing].transform == group.parts[part].part.transform)
            };
            if let Some(reused) = reused {
                if is_direct {
                    if let [(None, mesh, _, Some(0))] = references.as_slice()
                        && *mesh == reused.id
                        && same_transform(0, 0)
                    {
                        group.file_id = reused.id;
                        keep.insert(reused.id);
                        continue;
                    }
                } else {
                    group.file_id = reused.id;
                }
            }
            if group.file_id == 0 {
                group.file_id = fresh();
            }
            let identifier = group.file_id;
            let mut element = match original.filter(|_| !is_direct) {
                Some((_, element)) => element.clone(),
                None => {
                    let mut element = Element::new(&format!("{prefix}object"), &[("id", ""), ("type", "model")]);
                    if let Some(production) = production {
                        element.set_local_attribute("UUID", production, "");
                    }
                    element.append(Element::new(&format!("{prefix}components"), &[]), 3);
                    element
                }
            };
            if reused.is_none() || is_direct {
                element.set_attribute("id", &identifier.to_string());
                if element.local_attribute("UUID").is_some() {
                    let text = format!("{identifier:08x}-71cb-4c03-9d28-80fed5dfa1dc");
                    element.set_local_attribute("UUID", "p", &text);
                }
            }
            let Some(components) = element.child_mut("components") else { continue };
            let nodes: Vec<Element> = components.elements().filter(|node| node.is("component")).cloned().collect();
            let is_flat = base.is_some_and(|base| base.object.parts.len() == nodes.len()) && !is_direct;
            let is_flat = is_flat
                && base.is_some_and(|base| {
                    nodes.iter().zip(&base.object.parts).all(|(node, part)| {
                        part.source.as_ref().is_some_and(|own| node.number("objectid") == Some(own.object))
                    })
                });
            let is_kept = reused.is_some()
                && !is_direct
                && base.is_some_and(|base| base.object.parts.len() == group.parts.len())
                && group.parts.iter().enumerate().all(|(part, planned)| {
                    let own = base.and_then(|base| base.object.parts[part].source.as_ref());
                    let same_mesh = match &planned.mesh {
                        MeshPlace::Source(place, _) => own == Some(place) && place.object == mesh_ids[&(index, part)].object,
                        MeshPlace::New(_) => false,
                    };
                    planned.existing == Some(part) && same_mesh && same_transform(part, part)
                });
            if is_kept {
                keep.insert(identifier);
                continue;
            }
            let wanted: Vec<Element> = references
                .iter()
                .enumerate()
                .map(|(part, (path, mesh, place, existing))| {
                    let mut node = match existing.filter(|_| is_flat) {
                        Some(existing) => nodes[existing].clone(),
                        None => {
                            let mut node = Element::new(&format!("{prefix}component"), &[]);
                            if let Some(path) = path {
                                node.set_local_attribute("path", production.unwrap_or("p"), &format!("/{path}"));
                            }
                            node.set_attribute("objectid", "");
                            if let Some(production) = production {
                                node.set_local_attribute("UUID", production, "");
                            }
                            node.set_attribute("transform", &transform::text(place));
                            node
                        }
                    };
                    let is_copied = reused.is_none() || existing.is_none() || !is_flat;
                    if is_copied && node.local_attribute("UUID").is_some() {
                        let number = identifier.wrapping_shl(16).wrapping_add(part as u32);
                        let text = format!("{number:08x}-b206-40ff-9872-83e8017abed1");
                        node.set_local_attribute("UUID", production.unwrap_or("p"), &text);
                    }
                    let current = node.local_attribute("path").map(|(_, path)| clean_path(&path).to_string());
                    if let Some(path) = path
                        && current.as_ref() != Some(path)
                    {
                        node.set_local_attribute("path", production.unwrap_or("p"), &format!("/{path}"));
                    }
                    if node.number("objectid") != Some(*mesh) {
                        node.set_attribute("objectid", &mesh.to_string());
                    }
                    if !existing.is_some_and(|existing| is_flat && same_transform(existing, part)) {
                        node.set_attribute("transform", &transform::text(place));
                    }
                    node
                })
                .collect();
            let same = nodes.len() == wanted.len() && nodes.iter().zip(&wanted).all(|(old, new)| old.open == new.open);
            if !same {
                components.retain(|node| !node.is("component"));
                for node in wanted {
                    components.append(node, 4);
                }
            }
            if reused.is_some() && !is_direct {
                keep.insert(identifier);
                changed.insert(identifier, element);
            } else {
                appended.push(element);
            }
        }
        let loaded: BTreeSet<u32> =
            self.source.iter().flat_map(|source| &source.objects).map(|object| object.id).collect();
        resources.retain(|element| {
            let identifier = element.number("id").unwrap_or(0);
            !element.is("object")
                || !loaded.contains(&identifier)
                || keep.contains(&identifier)
                || mesh_roots.contains(&identifier)
        });
        for element in resources.elements_mut().filter(|element| element.is("object")) {
            if let Some(new) = element.number("id").and_then(|identifier| changed.remove(&identifier)) {
                *element = new;
            }
        }
        for element in appended {
            resources.append(element, 2);
        }
    }

    fn main_meshes<'x>(
        &self,
        root: &mut Element<'x>,
        repaints: &BTreeMap<u32, &Painting>,
        copies: &BTreeMap<u32, Vec<(u32, &Painting)>>,
        inline: Vec<Node<'x>>,
    ) {
        let Some(resources) = root.child_mut("resources") else { return };
        let space = || Node::Raw(Cow::Borrowed(b"\n  ".as_slice()));
        let mut children = Vec::with_capacity(resources.children.len());
        let mut inline = Some(inline);
        for node in resources.children.drain(..) {
            let identifier = match &node {
                Node::Element(element) if element.is("object") => element.number("id"),
                _ => None,
            };
            if identifier.is_some() {
                for mesh in inline.take().into_iter().flatten() {
                    children.extend([mesh, space()]);
                }
            }
            let own = identifier.and_then(|identifier| repaints.get(&identifier)).map(|painting| (None, *painting));
            let others = identifier.and_then(|identifier| copies.get(&identifier)).into_iter().flatten();
            let others: Vec<_> = others.map(|(object, painting)| (Some(*object), *painting)).collect();
            match &node {
                Node::Element(element) if own.is_some() || !others.is_empty() => {
                    let element = Arc::new(element.clone());
                    if own.is_none() {
                        children.push(node);
                    }
                    for (object, painting) in own.into_iter().chain(others) {
                        if children.last().is_some_and(|last| !matches!(last, Node::Raw(_))) {
                            children.push(space());
                        }
                        children.push(repainted(element.clone(), object, painting.clone()));
                    }
                }
                _ => children.push(node),
            }
        }
        for mesh in inline.take().into_iter().flatten() {
            children.extend([mesh, space()]);
        }
        resources.children = children;
    }

    fn build(&self, root: &mut Element, groups: &[Group], style: &Style) -> Built {
        let Style { unit, prefix, production } = *style;
        let none = Vec::new();
        let source_items = self.source.map_or(&none, |source| &source.items);
        let mut claimed: Vec<Option<(PlacedAt, u32)>> = vec![None; source_items.len()];
        let mut waiting = Vec::new();
        for (index, group) in groups.iter().enumerate() {
            for (position, placed) in group.placed.iter().enumerate() {
                waiting.push(((index, position), group, placed.placement, placed.plate));
            }
        }
        let source_plate = |plate: Option<usize>| match plate {
            Some(plate) => self.matches[plate].map(Some),
            None => Some(None),
        };
        let own = |group: &Group| group.reused.and_then(|position| Some(self.source?.objects[position].id));
        let bits = |transform: &Transform| transform.0.map(f64::to_bits);
        let mut chosen: HashMap<PlacedAt, usize> = HashMap::new();
        for way in 0..4 {
            let mut free: HashMap<ItemKey, VecDeque<usize>> = HashMap::new();
            for (order, item) in source_items.iter().enumerate() {
                let Some(item) = item.as_ref().filter(|_| claimed[order].is_none()) else { continue };
                let key = match way {
                    0 => ItemKey::Placement(&item.placement),
                    1 => ItemKey::Place(item.object, item.plate, bits(&item.relative)),
                    2 => ItemKey::Plate(item.object, item.plate),
                    _ => ItemKey::Object(item.object),
                };
                free.entry(key).or_default().push_back(order);
            }
            waiting.retain(|(at, group, placement, plate)| {
                let key = match way {
                    0 => Some(ItemKey::Placement(&placement.id)),
                    1 => own(group)
                        .zip(source_plate(*plate))
                        .map(|(object, plate)| ItemKey::Place(object, plate, bits(&placement.transform))),
                    2 => own(group).zip(source_plate(*plate)).map(|(object, plate)| ItemKey::Plate(object, plate)),
                    _ => own(group).map(ItemKey::Object),
                };
                let found = key.and_then(|key| free.get_mut(&key)?.pop_front());
                if let Some(order) = found {
                    claimed[order] = Some((*at, group.file_id));
                    chosen.insert(*at, order);
                }
                found.is_none()
            });
        }

        let Some(build) = root.child_mut("build") else { return Built::default() };
        let old: Vec<Element> = build.elements().filter(|element| element.is("item")).cloned().collect();
        let usable: Vec<usize> = (0..old.len()).filter(|order| old[*order].number("objectid").is_some()).collect();
        let mut result = Built::default();
        let mut counts: HashMap<u32, usize> = HashMap::new();
        let mut wanted: Vec<(Element, u32, Option<PlacedAt>)> = Vec::new();
        for (order, raw) in usable.iter().enumerate() {
            let element = &old[*raw];
            match (source_items.get(order).and_then(Option::as_ref), claimed.get(order).and_then(Option::as_ref)) {
                (None, _) => wanted.push((element.clone(), element.number("objectid").unwrap_or(0), None)),
                (Some(item), Some((at, file_id))) => {
                    let mut element = element.clone();
                    let placed = &groups[at.0].placed[at.1];
                    if element.number("objectid") != Some(*file_id) {
                        element.set_attribute("objectid", &file_id.to_string());
                    }
                    let origin = |grid: &Grid, plate: Option<usize>| plate.map_or([0.0; 2], |plate| grid.origin(plate));
                    let old_origin = self.source.map_or([0.0; 2], |source| origin(&source.grid, item.plate));
                    let new_origin = origin(self.grid, placed.plate);
                    let absolute = self.absolute(placed.placement, new_origin, groups[at.0].object, placed.plate);
                    let is_pushed_aside = placed.plate.is_none() && absolute != placed.placement.transform;
                    if item.relative != placed.placement.transform || old_origin != new_origin || is_pushed_aside {
                        element.set_attribute("transform", &transform::text(&transform::scale_offset(&absolute, 1.0 / unit)));
                    }
                    let printable = element.attribute("printable").is_none_or(|text| !matches!(&*text, "0" | "false"));
                    if printable != placed.placement.printable {
                        element.set_attribute("printable", if placed.placement.printable { "1" } else { "0" });
                    }
                    if let Some(identify) = item.identify {
                        result.identify.insert(*at, identify);
                    }
                    wanted.push((element, *file_id, Some(*at)));
                }
                (Some(_), None) => {}
            }
        }
        let mut number = 0u32;
        let mut new_item = |object: u32, place: &Transform, printable: bool| {
            let place = transform::text(&transform::scale_offset(place, 1.0 / unit));
            let mut element = Element::new(&format!("{prefix}item"), &[("objectid", &object.to_string())]);
            if let Some(production) = production {
                number += 1;
                element.set_local_attribute("UUID", production, &format!("{:08x}-b1ec-4553-aec9-835e5b724bb4", (object << 12) + number));
            }
            element.set_attribute("transform", &place);
            element.set_attribute("printable", if printable { "1" } else { "0" });
            element
        };
        for (index, group) in groups.iter().enumerate() {
            for (position, placed) in group.placed.iter().enumerate() {
                if !chosen.contains_key(&(index, position)) {
                    let origin = placed.plate.map_or([0.0; 2], |plate| self.grid.origin(plate));
                    let absolute = self.absolute(placed.placement, origin, group.object, placed.plate);
                    let element = new_item(group.file_id, &absolute, placed.placement.printable);
                    wanted.push((element, group.file_id, Some((index, position))));
                }
            }
        }
        let mut edge = -0.5 * self.grid.bed[0];
        for group in groups.iter().filter(|group| group.is_spare) {
            let bounds = object_bounds(group.object);
            let (left, right) = if bounds.is_empty() { (0.0, 0.0) } else { (bounds.minimum[0], bounds.maximum[0]) };
            let place = transform::moved(&Transform::IDENTITY, [edge - right, 0.0]);
            edge -= right - left + 5.0;
            wanted.push((new_item(group.file_id, &place, false), group.file_id, None));
        }
        for (_, object, at) in &wanted {
            let count = counts.entry(*object).or_default();
            *count += 1;
            if let Some(at) = at {
                result.instances.insert(*at, (*object, *count - 1));
            }
            if *count == 1 {
                result.order.push(*object);
            }
        }
        for (order, item) in source_items.iter().enumerate() {
            if let Some(item) = item {
                let new = claimed[order].and_then(|(at, _)| result.instances.get(&at).copied());
                result.items.insert((item.object, item.instance), new);
            }
        }
        let same = old.len() == wanted.len() && old.iter().zip(&wanted).all(|(old, (new, ..))| old.open == new.open);
        if !same {
            build.retain(|element| !element.is("item"));
            for (element, ..) in wanted {
                build.append(element, 2);
            }
        }
        result
    }

    fn absolute(
        &self,
        placement: &Placement,
        origin: [f64; 2],
        object: &slicer_model::Object,
        plate: Option<usize>,
    ) -> Transform {
        let mut absolute = transform::moved(&placement.transform, origin);
        if plate.is_none() {
            let bounds = object_bounds(object);
            let mut tries = 0;
            while self.grid.find(&bounds.through(&absolute), None).is_some() && tries < 4096 {
                let right = bounds.through(&absolute).maximum[0];
                absolute = transform::moved(&absolute, [-right.max(self.grid.bed[0] * 0.2) - 1.0, 0.0]);
                tries += 1;
            }
        }
        absolute
    }

    fn metadata(&self, root: &mut Element, prefix: &str) {
        let text_of = |root: &Element, name: &str| {
            let is_named = |element: &&Element| element.is("metadata") && element.attribute("name").as_deref() == Some(name);
            root.elements().find(is_named).map(|element| element.text().trim().to_string())
        };
        let is_known = text_of(root, "Application").is_some_and(|text| {
            ["BambuStudio-", "OrcaSlicer-", "Creality"].iter().any(|start| text.starts_with(start))
        }) || text_of(root, "OrcaSlicer").is_some();
        let application = (!is_known).then(|| ("Application", format!("BambuStudio-{NEW_VERSION}")));
        let own = (METADATA_NAME, env!("CARGO_PKG_VERSION").to_string());
        for (name, text) in application.into_iter().chain([own]) {
            if text_of(root, name).as_ref() == Some(&text) {
                continue;
            }
            let is_named = |element: &Element| element.is("metadata") && element.attribute("name").as_deref() == Some(name);
            if let Some(element) = root.elements_mut().find(|element| is_named(element)) {
                element.set_text(&text);
                continue;
            }
            let after = root.children.iter().position(|node| {
                matches!(node, Node::Element(element) if element.is("metadata") && element.attribute("name").as_deref() == Some("Application"))
            });
            let mut element = Element::new(&format!("{prefix}metadata"), &[("name", name)]);
            element.set_text(&text);
            root.insert_after(after, element, 1);
        }
    }

    fn relations(&mut self, tree: &Tree, new: &BTreeSet<String>) -> Result<(), SaveError> {
        let referenced: BTreeSet<String> = tree
            .root()
            .into_iter()
            .filter_map(|root| root.child("resources"))
            .flat_map(Element::elements)
            .filter_map(|object| object.child("components"))
            .flat_map(Element::elements)
            .filter_map(|component| component.local_attribute("path"))
            .map(|(_, path)| clean_path(&path).to_string())
            .collect();
        let demanded: BTreeSet<&str> = self.meshes.variants.keys().map(|place| place.entry.as_str()).collect();
        let abandoned: BTreeSet<String> = self
            .source
            .iter()
            .flat_map(|source| &source.objects)
            .flat_map(|object| &object.object.parts)
            .filter_map(|part| part.source.as_ref())
            .map(|own| own.entry.clone())
            .filter(|entry| entry != self.entry && !referenced.contains(entry) && !demanded.contains(entry.as_str()))
            .collect();
        for entry in &abandoned {
            self.package.remove(entry);
        }
        if new.is_empty() && abandoned.is_empty() {
            return Ok(());
        }
        let (folder, name) = self.entry.rsplit_once('/').unwrap_or(("", self.entry));
        let entry = format!("{folder}/_rels/{name}.rels");
        edit_relations(self.package, entry.trim_start_matches('/'), |root| {
            root.retain(|relation| {
                relation.attribute("Target").is_none_or(|target| !abandoned.contains(clean_path(&target)))
            });
            for entry in new {
                add_relation(root, &format!("/{entry}"), MODEL_RELATION);
            }
        })
    }
}


fn object_bounds(object: &slicer_model::Object) -> Bounds {
    let mut bounds = Bounds::EMPTY;
    for part in &object.parts {
        bounds.include(&Bounds::of(&part.mesh).through(&part.transform));
    }
    bounds
}

pub fn add_relation(root: &mut Element, target: &str, kind: &str) {
    let used: BTreeSet<String> = root.elements().filter_map(|relation| relation.attribute("Id")).collect();
    let name = (1..).map(|number| format!("rel-{number}")).find(|name| !used.contains(name)).unwrap_or_default();
    root.append(Element::new("Relationship", &[("Target", target), ("Id", &name), ("Type", kind)]), 1);
}

pub fn edit_relations(
    package: &mut Package,
    entry: &str,
    edit: impl FnOnce(&mut Element),
) -> Result<(), SaveError> {
    const EMPTY: &[u8] = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n</Relationships>";
    let exists = package.contains(entry);
    let bytes = if exists { package.bytes(entry)? } else { EMPTY.to_vec() };
    let mut tree = Tree::parse(&bytes, &[]).or_else(|_| Tree::parse(EMPTY, &[])).map_err(broken(entry))?;
    if let Some(root) = tree.root_mut() {
        edit(root);
        if root.elements().next().is_none() {
            if exists {
                package.remove(entry);
            }
            return Ok(());
        }
    }
    let written = tree.bytes();
    if !exists || written != bytes {
        package.set(entry, written);
    }
    Ok(())
}
