use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{Map, Value};
use slicer_model::{Document, PartKind};

use super::filaments::FileFilaments;
use super::model::WrittenModel;
use super::objects::{Group, Texts, flag};
use super::project::effective_process;
use crate::config_file::{part_kind, part_kind_text, piece_settings, read_object};
use crate::error::SaveError;
use crate::load::PLATE_PROCESS_SETTINGS;
use crate::settings::{ProjectFile, first, is_on};
use crate::source::Source;
use crate::xml::{Element, Node};

pub const EMPTY_CONFIG: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<config>\n</config>\n";

const IMAGES: [(&str, &str, &str); 7] = [
    ("thumbnail_file", "Metadata/plate_", ".png"),
    ("", "Metadata/plate_", "_small.png"),
    ("thumbnail_no_light_file", "Metadata/plate_no_light_", ".png"),
    ("top_file", "Metadata/top_", ".png"),
    ("pick_file", "Metadata/pick_", ".png"),
    ("", "Metadata/top_", ".svg"),
    ("", "Metadata/pick_", ".svg"),
];
const SLICES: [(&str, &str, &str); 4] = [
    ("pattern_bbox_file", "Metadata/plate_", ".json"),
    ("gcode_file", "Metadata/plate_", ".gcode"),
    ("", "Metadata/plate_", ".gcode.md5"),
    ("", "Metadata/plate_", ".gcode.metadata"),
];

pub fn plate_files(number: u32) -> impl Iterator<Item = (bool, String, &'static str, &'static str)> {
    let name = move |start: &str, end: &str| format!("{start}{number}{end}");
    let images = IMAGES.into_iter().map(move |(_, start, end)| (false, name(start, end), start, end));
    images.chain(SLICES.into_iter().map(move |(_, start, end)| (true, name(start, end), start, end)))
}

fn copy_of<'a>(plate: &Element<'a>) -> Element<'a> {
    let mut plate = plate.clone();
    plate.retain(|element| !element.is("model_instance"));
    for key in IMAGES.iter().chain(&SLICES).map(|(key, ..)| *key).filter(|key| !key.is_empty()).chain(["locked"]) {
        plate.remove_metadata(key);
    }
    plate
}

pub struct ConfigEdit<'a> {
    pub document: &'a Document,
    pub source: Option<&'a Source>,
    pub filaments: &'a FileFilaments,
    pub matches: &'a [Option<usize>],
    pub origins: &'a [Option<usize>],
    pub stale: &'a [bool],
    pub groups: &'a [Group<'a>],
    pub model: &'a WrittenModel,
    pub project: &'a Map<String, Value>,
    pub plate_numbers: &'a dyn Fn(usize, u8) -> u8,
}

impl ConfigEdit<'_> {
    pub fn run(&self, root: &mut Element) -> Result<(), SaveError> {
        self.objects(root);
        self.plates(root)?;
        self.assembly(root);
        Ok(())
    }

    fn objects(&self, root: &mut Element) {
        let known: HashMap<u32, Element> = root
            .elements()
            .filter(|element| element.is("object"))
            .filter_map(|element| Some((element.number("id")?, element.clone())))
            .collect();
        let source_objects = self.source.map_or(&[][..], |source| source.objects.as_slice());
        let mut updated: HashMap<u32, Element> = HashMap::new();
        let mut added = Vec::new();
        for (index, group) in self.groups.iter().enumerate() {
            let base = group.cloned_from.map(|position| &source_objects[position]);
            let original = base.and_then(|base| known.get(&base.id));
            let mut element =
                original.cloned().unwrap_or_else(|| Element::new("object", &[("id", &group.file_id.to_string())]));
            element.set_attribute("id", &group.file_id.to_string());
            self.object(&mut element, index, group);
            let replaces = group.reused.and_then(|position| known.get(&source_objects[position].id).map(|_| position));
            match replaces {
                Some(position) => {
                    updated.insert(source_objects[position].id, element);
                }
                None => added.push(element),
            }
        }
        let gone: BTreeSet<u32> = source_objects.iter().map(|object| object.id).collect();
        root.retain(|element| {
            let identifier = element.number("id").unwrap_or(0);
            !element.is("object") || !gone.contains(&identifier) || updated.contains_key(&identifier)
        });
        let mut last = None;
        for (position, node) in root.children.iter_mut().enumerate() {
            if let Node::Element(element) = node
                && element.is("object")
            {
                if let Some(new) = element.number("id").and_then(|identifier| updated.remove(&identifier)) {
                    *element = new;
                }
                last = Some(position);
            }
        }
        for element in added.into_iter().rev() {
            root.insert_after(last, element, 2);
        }
    }

    fn object(&self, element: &mut Element, index: usize, group: &Group) {
        let object = group.object;
        if element.metadata_value("name").is_none_or(|name| name != object.name) {
            element.set_metadata("name", &object.name, 4);
        }
        let base = group.base.to_string();
        let raw = element.metadata_value("extruder");
        let stays = raw.as_ref() == Some(&base)
            || !self.filaments.is_renumbered()
                && base == "1"
                && raw.is_some_and(|raw| raw.trim().parse::<u32>().is_ok_and(|raw| raw > self.filaments.count().into()));
        if !stays {
            element.set_metadata("extruder", &base, 4);
        }
        element.set_metadata("module", &group.token, 4);
        set_settings(element, &group.settings, 4);

        let old = read_object(element);
        let nodes: Vec<Element> = element.elements().filter(|node| node.is("part")).cloned().collect();
        let loaded = group.cloned_from.zip(self.source).map(|(position, source)| &source.objects[position]);
        let mut used = BTreeSet::new();
        let mut wanted: Vec<(Option<usize>, Element)> = Vec::new();
        for (position, planned) in group.parts.iter().enumerate() {
            let identifier = self.model.mesh_ids[&(index, position)].to_string();
            let node = planned.existing.zip(loaded).and_then(|(existing, loaded)| {
                let own = loaded.object.parts[existing].source.as_ref()?;
                let same = |at: &usize| old.parts.get(*at).is_some_and(|part| part.id == Some(own.object));
                Some(existing).filter(same).or_else(|| (0..old.parts.len()).find(same))
            });
            let mut part = match node {
                Some(node) => nodes[node].clone(),
                None => Element::new("part", &[("id", &identifier), ("subtype", part_kind_text(&planned.part.kind))]),
            };
            part.set_attribute("id", &identifier);
            let kind = part.attribute("subtype").map_or(PartKind::Normal, |text| part_kind(&text));
            if kind != planned.part.kind {
                part.set_attribute("subtype", part_kind_text(&planned.part.kind));
            }
            let loaded_name = planned.existing.zip(loaded).map(|(at, loaded)| &loaded.object.parts[at].name);
            if part.metadata_value("name").as_ref() != Some(&planned.part.name) && loaded_name != Some(&planned.part.name)
                || node.is_none()
            {
                part.set_metadata("name", &planned.part.name, 6);
            }
            let raw = part.metadata_value("extruder").filter(|text| text.trim() != "0");
            let color = match planned.color {
                Some(color) if group.parts.len() > 1 => Some(color.to_string()),
                _ if group.parts.len() == 1 && raw.is_some() => Some(base.clone()),
                _ => None,
            };
            match color {
                Some(color) if raw.as_ref() != Some(&color) => part.set_metadata("extruder", &color, 6),
                Some(_) => {}
                None if raw.is_some() => part.remove_metadata("extruder"),
                None => {}
            }
            set_settings(&mut part, &planned.settings, 6);
            let is_first_use = node.is_none_or(|node| used.insert(node));
            wanted.push((node.filter(|_| is_first_use), part));
        }
        let known: BTreeSet<u32> = loaded
            .iter()
            .flat_map(|loaded| &loaded.object.parts)
            .filter_map(|part| part.source.as_ref())
            .map(|own| own.object)
            .collect();
        let is_unknown = |node: &Element| node.number("id").is_none_or(|identifier| !known.contains(&identifier));
        let own_nodes: Vec<usize> = (0..nodes.len()).filter(|at| !is_unknown(&nodes[*at])).collect();
        let in_order = wanted.len() == own_nodes.len()
            && wanted.iter().zip(&own_nodes).all(|((node, _), at)| *node == Some(*at));
        if in_order {
            let mut parts = wanted.into_iter();
            for node in element.elements_mut().filter(|node| node.is("part") && !is_unknown(node)) {
                if let Some((_, part)) = parts.next() {
                    *node = part;
                }
            }
            return;
        }
        let unknown: Vec<Element> = nodes.iter().filter(|node| is_unknown(node)).cloned().collect();
        element.retain(|node| !node.is("part") && !node.is("volume"));
        for part in wanted.into_iter().map(|(_, part)| part).chain(unknown) {
            element.append(part, 4);
        }
    }

    fn plates(&self, root: &mut Element) -> Result<(), SaveError> {
        let old: Vec<Element> = root.elements().filter(|element| element.is("plate")).cloned().collect();
        let raw_number = |element: &Element| element.metadata_value("plater_id").and_then(|text| text.trim().parse().ok());
        let mut wanted = Vec::new();
        let mut positions = Vec::new();
        let project = ProjectFile::new(self.project.clone());
        for (index, _) in self.document.plates.iter().enumerate() {
            let number_of = |found: Option<usize>| found.zip(self.source).map(|(position, source)| source.plates[position].number);
            let element_of = |number: Option<u32>| {
                let number = number?;
                old.iter().position(|element| raw_number(element) == Some(number)).or_else(|| {
                    let at = (number as usize).checked_sub(1)?;
                    old.get(at).filter(|element| raw_number(element).is_none()).map(|_| at)
                })
            };
            let number = number_of(self.matches[index]);
            let position = element_of(number);
            let copied = || element_of(number_of(self.origins[index])).map(|position| copy_of(&old[position]));
            let mut element = position
                .map(|position| old[position].clone())
                .or_else(copied)
                .unwrap_or_else(|| Element::new("plate", &[]));
            self.plate(&mut element, index, number, &project)?;
            positions.push(position);
            wanted.push(element);
        }
        if positions.iter().enumerate().all(|(index, position)| *position == Some(index)) && positions.len() == old.len()
        {
            let mut plates = wanted.into_iter();
            for node in root.elements_mut().filter(|node| node.is("plate")) {
                if let Some(plate) = plates.next() {
                    *node = plate;
                }
            }
            return Ok(());
        }
        root.retain(|element| !element.is("plate"));
        let last = root.children.iter().rposition(|node| matches!(node, Node::Element(element) if element.is("object")));
        for element in wanted.into_iter().rev() {
            root.insert_after(last, element, 2);
        }
        Ok(())
    }

    fn plate(
        &self,
        element: &mut Element,
        index: usize,
        old_number: Option<u32>,
        project: &ProjectFile,
    ) -> Result<(), SaveError> {
        let plate = &self.document.plates[index];
        let number = index as u32 + 1;
        let set = |element: &mut Element, key: &str, value: &str| {
            if element.metadata_value(key).as_deref() != Some(value) {
                element.set_metadata(key, value, 4);
            }
        };
        set(element, "plater_id", &number.to_string());
        set(element, "plater_name", &plate.label);
        if element.metadata_value("locked").is_none() {
            set(element, "locked", "false");
        }
        if !plate.settings.plate_type.is_empty() {
            set(element, "bed_type", &plate.settings.plate_type);
        }
        let process = effective_process(plate, &self.document.profiles)?;
        for key in PLATE_PROCESS_SETTINGS {
            let Some(own) = process.get(key).map(first) else { continue };
            let current = element.metadata_value(key);
            let shared = project.text(key);
            let same = |text: &str| if key == "spiral_mode" { is_on(text) == is_on(own) } else { text == own };
            let is_right = match (&current, &shared) {
                (Some(current), _) => same(current),
                (None, Some(shared)) => same(shared),
                (None, None) => false,
            };
            if !is_right && (current.is_some() || shared.is_some()) {
                set(element, key, if key == "spiral_mode" { flag(own) } else { own });
            }
        }

        let count = self.filaments.entries.len();
        let renumbered = self.filaments.is_renumbered();
        for (key, default) in [("filament_maps", "1"), ("filament_volume_maps", "0")] {
            let raw = element.metadata_value(key);
            if !renumbered || (raw.is_none() && key != "filament_maps") {
                continue;
            }
            let old: Vec<String> = raw.iter().flat_map(|raw| raw.split_whitespace()).map(str::to_string).collect();
            let entries = &self.filaments.entries;
            let value = |at: usize| entries[at].template.and_then(|template| old.get(template)).map_or(default, String::as_str);
            set(element, key, &(0..count).map(value).collect::<Vec<_>>().join(" "));
        }
        if let Some(raw) = element.metadata_value("first_layer_print_sequence") {
            set(element, "first_layer_print_sequence", &self.sequence(index, &raw));
        }
        if let Some(raw) = element.metadata_value("other_layers_print_sequence") {
            let groups = element.metadata_value("other_layers_print_sequence_nums").and_then(|text| text.trim().parse().ok());
            let words: Vec<&str> = raw.split_whitespace().collect();
            if let Some(groups) = groups.filter(|groups: &usize| words.len().is_multiple_of(*groups) && *groups > 0) {
                let width = words.len() / groups;
                let texts = words.chunks(width.max(1)).map(|words| {
                    let (range, order) = words.split_at(words.len().min(2));
                    let order = self.sequence(index, &order.join(" "));
                    [range.join(" "), order].join(" ")
                });
                let text = texts.collect::<Vec<_>>().join(" ");
                set(element, "other_layers_print_sequence", text.trim());
            }
        }

        for (key, start, end) in IMAGES.iter().chain(&SLICES).filter(|(key, ..)| !key.is_empty()) {
            let is_slice = SLICES.iter().any(|(known, ..)| known == key);
            let Some(current) = element.metadata_value(key).filter(|text| !text.is_empty()) else { continue };
            if is_slice && self.stale[index] {
                if *key == "gcode_file" {
                    set(element, key, "");
                } else {
                    element.remove_metadata(key);
                }
            } else if old_number.is_some_and(|old| old != number && current == format!("{start}{old}{end}")) {
                set(element, key, &format!("{start}{number}{end}"));
            }
        }
        self.instances(element, index);
        Ok(())
    }

    fn sequence(&self, plate: usize, raw: &str) -> String {
        let old: Vec<u8> = raw.split_whitespace().filter_map(|word| word.parse().ok()).collect();
        if !self.filaments.is_renumbered() || old.contains(&0) || old.is_empty() {
            return raw.to_string();
        }
        let mut new: Vec<u8> = Vec::new();
        for filament in &old {
            let number = (self.plate_numbers)(plate, *filament);
            if !new.contains(&number) {
                new.push(number);
            }
        }
        let missing = (1..=self.filaments.count()).filter(|number| !new.contains(number)).collect::<Vec<_>>();
        new.extend(missing);
        new.iter().map(ToString::to_string).collect::<Vec<_>>().join(" ")
    }

    fn instances(&self, element: &mut Element, index: usize) {
        let read = |node: &Element| {
            let number = |key| node.metadata_value(key).and_then(|text| text.trim().parse::<u32>().ok());
            Some((number("object_id")?, number("instance_id")? as usize))
        };
        let nodes: Vec<Element> = element.elements().filter(|node| node.is("model_instance")).cloned().collect();
        let mut by_new: BTreeMap<(u32, usize), &Element> = BTreeMap::new();
        for node in &nodes {
            let new = read(node).and_then(|old| self.model.built.items.get(&old).copied().flatten());
            if let Some(new) = new {
                by_new.entry(new).or_insert(node);
            }
        }
        let mut wanted: Vec<((u32, usize), Option<u32>)> = Vec::new();
        for (position, group) in self.groups.iter().enumerate() {
            for (at, placed) in group.placed.iter().enumerate() {
                if placed.plate == Some(index)
                    && let Some(place) = self.model.built.instances.get(&(position, at))
                {
                    wanted.push((*place, self.model.built.identify.get(&(position, at)).copied()));
                }
            }
        }
        let current: Vec<(u32, usize)> = nodes.iter().filter_map(read).collect();
        let set: BTreeSet<_> = wanted.iter().map(|(place, _)| *place).collect();
        let listed: BTreeSet<_> = current.iter().copied().collect();
        let taken: BTreeSet<_> = self.model.built.instances.values().copied().collect();
        let is_kept = |place: &(u32, usize)| {
            set.contains(place) || !(self.model.built.items.contains_key(place) || taken.contains(place))
        };
        if set.is_subset(&listed) && current.iter().all(is_kept) {
            return;
        }
        let mut largest = 0;
        for plate in &self.document.plates {
            largest += plate.placements.len() as u32;
        }
        let identify = self.source.iter().flat_map(|source| source.items.iter().flatten()).filter_map(|item| item.identify);
        largest += identify.max().unwrap_or(0);
        element.retain(|node| !node.is("model_instance"));
        for ((object, instance), known) in wanted {
            let mut node =
                by_new.get(&(object, instance)).map_or_else(|| Element::new("model_instance", &[]), |node| (*node).clone());
            let identify = known.unwrap_or_else(|| largest + object * 64 + instance as u32);
            for (key, value) in [("object_id", object), ("instance_id", instance as u32), ("identify_id", identify)] {
                let is_missing = node.metadata_value(key).is_none();
                if is_missing || key != "identify_id" {
                    node.set_metadata(key, &value.to_string(), 6);
                }
            }
            element.append(node, 4);
        }
    }

    fn assembly(&self, root: &mut Element) {
        let known: BTreeSet<u32> = self.model.built.order.iter().copied().collect();
        let items = &self.model.built.items;
        let loaded_parts = |group: &Group| {
            let position = group.cloned_from?;
            Some(self.source?.objects[position].object.parts.len())
        };
        let parts: HashMap<u32, usize> = self
            .groups
            .iter()
            .filter(|group| loaded_parts(group) != Some(group.parts.len()))
            .map(|group| (group.file_id, group.parts.len()))
            .collect();
        let moved_object: HashMap<u32, u32> = items
            .iter()
            .filter_map(|((old, instance), new)| (*instance == 0).then_some((*old, (*new)?.0)))
            .collect();
        for assemble in root.elements_mut().filter(|element| element.is("assemble")) {
            assemble.retain(|item| {
                let Some(object) = item.number("object_id") else { return true };
                match (item.number("instance_id"), item.number("volume_id")) {
                    (Some(instance), _) => match items.get(&(object, instance as usize)) {
                        Some(new) => new.is_some(),
                        None => known.contains(&object),
                    },
                    (None, volume) => {
                        let object = moved_object.get(&object).copied().unwrap_or(object);
                        let count = parts.get(&object).copied().unwrap_or(usize::MAX);
                        known.contains(&object) && volume.is_none_or(|volume| (volume as usize) < count)
                    }
                }
            });
            for item in assemble.elements_mut() {
                let Some(object) = item.number("object_id") else { continue };
                if let Some(instance) = item.number("instance_id") {
                    if let Some(Some((object, instance))) = items.get(&(object, instance as usize)) {
                        item.set_attribute("object_id", &object.to_string());
                        item.set_attribute("instance_id", &instance.to_string());
                    }
                } else if let Some(object) = moved_object.get(&object) {
                    item.set_attribute("object_id", &object.to_string());
                }
            }
        }
    }
}

fn set_settings(element: &mut Element, wanted: &Texts, indentation: usize) {
    let current: Vec<(String, String)> = element.metadata().collect();
    for (key, value) in piece_settings(&current) {
        match wanted.get(&key) {
            Some(text) if text == first(&value) => {}
            Some(text) => element.set_metadata(&key, text, indentation),
            None => element.remove_metadata(&key),
        }
    }
    for (key, text) in wanted {
        if !current.iter().any(|(known, _)| known == key) {
            element.set_metadata(key, text, indentation);
        }
    }
}
