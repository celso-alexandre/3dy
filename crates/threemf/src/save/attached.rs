use std::collections::BTreeSet;

use serde_json::{Map, Value};
use slicer_package::Package;

use super::config::plate_files;
use super::model::edit_relations;
use crate::error::SaveError;
use crate::keys;
use crate::load::clean_path;
use crate::settings::{color_text, parse_color};
use crate::source::{LAYER_CHANGES, RANGES, Source};
use crate::xml::{Element, Tree};
use slicer_model::Color;

pub const TEXT_BY_OBJECT: [&str; 2] = ["Metadata/layer_heights_profile.txt", "Metadata/brim_ear_points.txt"];
const CUTS: &str = "Metadata/cut_information.xml";
const SLICE_INFORMATION: &str = "Metadata/slice_info.config";
const SEQUENCES: &str = "Metadata/filament_sequence.json";
const CONFIG_RELATIONS: &str = "Metadata/_rels/model_settings.config.rels";

fn is_foreign(number: u32, original_plates: &[u32], plates: usize) -> bool {
    !original_plates.contains(&number) && number as usize > plates
}

pub struct AttachedEdit<'a> {
    pub package: &'a mut Package,
    pub indexes: Vec<Option<usize>>,
    pub original_objects: usize,
    pub plates: Vec<Option<u32>>,
    pub origins: Vec<Option<u32>>,
    pub original_plates: Vec<u32>,
    pub stale: &'a [bool],
    pub range_number: &'a dyn Fn(usize, u8) -> u8,
    pub change_number: &'a dyn Fn(usize, u8) -> u8,
    pub colors: Vec<Color>,
    pub old_colors: Vec<Color>,
}

fn write_changed(package: &mut Package, entry: &str, bytes: &[u8], new: Vec<u8>) {
    if new != bytes {
        package.set(entry, new);
    }
}

impl AttachedEdit<'_> {
    pub fn run(mut self) -> Result<(), SaveError> {
        self.by_object()?;
        self.layer_changes()?;
        self.plate_files()?;
        self.slices()
    }

    fn objects_stay(&self) -> bool {
        self.indexes.len() == self.original_objects
            && self.indexes.iter().enumerate().all(|(position, index)| *index == Some(position + 1))
    }

    fn by_object(&mut self) -> Result<(), SaveError> {
        if !self.objects_stay() {
            for entry in TEXT_BY_OBJECT.into_iter().filter(|entry| self.package.contains(entry)).collect::<Vec<_>>() {
                let bytes = self.package.bytes(entry)?;
                let text = String::from_utf8_lossy(&bytes);
                let lines: Vec<&str> = text.lines().collect();
                let own = |line: &str| {
                    let (index, rest) = line.strip_prefix("object_id=")?.split_once('|')?;
                    Some((index.trim().parse::<usize>().ok()?, rest.to_string()))
                };
                let mut output: Vec<String> =
                    lines.iter().filter(|line| own(line).is_none()).map(ToString::to_string).collect();
                for (position, index) in self.indexes.iter().enumerate() {
                    let found = lines.iter().filter_map(|line| own(line)).find(|(known, _)| Some(*known) == *index);
                    output.extend(found.map(|(_, rest)| format!("object_id={}|{rest}", position + 1)));
                }
                let mut output = output.join("\n");
                output.push('\n');
                self.package.set(entry, output.into_bytes());
            }
        }
        for entry in [CUTS, RANGES] {
            if !self.package.contains(entry) {
                continue;
            }
            let bytes = self.package.bytes(entry)?;
            let Ok(mut tree) = Tree::parse(&bytes, &[]) else { continue };
            let Some(root) = tree.root_mut() else { continue };
            if !self.objects_stay() {
                let old: Vec<Element> = root.elements().filter(|element| element.is("object")).cloned().collect();
                root.retain(|element| !element.is("object"));
                for (position, index) in self.indexes.iter().enumerate() {
                    let found = old.iter().find(|element| element.number("id").map(|id| id as usize) == *index);
                    if let Some(mut element) = found.cloned() {
                        element.set_attribute("id", &(position + 1).to_string());
                        root.append(element, 1);
                    }
                }
            }
            if entry == RANGES {
                for object in root.elements_mut().filter(|element| element.is("object")) {
                    let Some(index) = object.number("id") else { continue };
                    for option in object.elements_mut().flat_map(Element::elements_mut) {
                        let is_filament = option
                            .attribute("opt_key")
                            .is_some_and(|key| key == "extruder" || keys::is_reference(&key));
                        let filament = option.text().trim().parse::<u8>().ok().filter(|filament| *filament > 0);
                        if let Some(filament) = filament.filter(|_| is_filament) {
                            let number = (self.range_number)(index as usize - 1, filament);
                            if number != filament {
                                option.set_text(&number.to_string());
                            }
                        }
                    }
                }
            }
            let new = tree.bytes();
            write_changed(self.package, entry, &bytes, new);
        }
        Ok(())
    }

    fn layer_changes(&mut self) -> Result<(), SaveError> {
        if !self.package.contains(LAYER_CHANGES) {
            return Ok(());
        }
        let bytes = self.package.bytes(LAYER_CHANGES)?;
        let Ok(mut tree) = Tree::parse(&bytes, &[]) else { return Ok(()) };
        let Some(root) = tree.root_mut() else { return Ok(()) };
        let renumber = |parent: &mut Element, plate: usize| {
            for layer in parent.elements_mut().filter(|element| element.is("layer")) {
                let Some(old) = layer.number("extruder").and_then(|number| u8::try_from(number).ok()) else { continue };
                if old == 0 {
                    continue;
                }
                let new = (self.change_number)(plate, old);
                let color = |colors: &[Color], number: u8| colors.get(usize::from(number) - 1).copied();
                let (before, after) = (color(&self.old_colors, old), color(&self.colors, new));
                let written = layer.attribute("color").and_then(|text| parse_color(&text));
                if new != old {
                    layer.set_attribute("extruder", &new.to_string());
                }
                if let (Some(written), Some(after)) = (written, after)
                    && Some(written) == before
                    && written != after
                {
                    layer.set_attribute("color", &color_text(after));
                }
            }
        };
        let place = |number: u32| self.plates.iter().position(|old| *old == Some(number));
        let number_of = |element: &Element| element.child("plate_info").and_then(|info| info.number("id"));
        let copies: Vec<(usize, Element)> = (0..self.plates.len())
            .filter(|plate| self.plates[*plate].is_none())
            .filter_map(|plate| {
                let origin = self.origins[plate]?;
                let old = root.elements().filter(|element| element.is("plate")).find(|element| number_of(element) == Some(origin));
                Some((plate, old?.clone()))
            })
            .collect();
        if let Some(plate) = place(1) {
            renumber(root, plate);
        }
        root.retain(|element| {
            !element.is("plate")
                || number_of(element).is_none_or(|number| place(number).is_some() || is_foreign(number, &self.original_plates, self.plates.len()))
        });
        for element in root.elements_mut().filter(|element| element.is("plate")) {
            let Some(plate) = number_of(element).and_then(place) else { continue };
            renumber(element, plate);
            if let Some(information) = element.child_mut("plate_info") {
                information.set_attribute("id", &(plate + 1).to_string());
            }
        }
        for (plate, mut element) in copies {
            renumber(&mut element, plate);
            if let Some(information) = element.child_mut("plate_info") {
                information.set_attribute("id", &(plate + 1).to_string());
            }
            root.append(element, 0);
        }
        let new = tree.bytes();
        write_changed(self.package, LAYER_CHANGES, &bytes, new);
        Ok(())
    }

    fn plate_files(&mut self) -> Result<(), SaveError> {
        let mut moved = Vec::new();
        let mut removed = BTreeSet::new();
        for number in self.original_plates.iter().copied() {
            let new = self.plates.iter().position(|old| *old == Some(number));
            for (is_slice, name, start, end) in plate_files(number) {
                if !self.package.contains(&name) {
                    continue;
                }
                let target = new.filter(|plate| !(is_slice && self.stale[*plate])).map(|plate| plate + 1);
                if target == Some(number as usize) {
                    continue;
                }
                if let Some(target) = target {
                    moved.push((format!("{start}{target}{end}"), self.package.bytes(&name)?));
                }
                removed.insert(name);
            }
        }
        for name in &removed {
            self.package.remove(name);
        }
        for (name, bytes) in moved {
            self.package.set(&name, bytes);
        }
        for entry in ["_rels/.rels", CONFIG_RELATIONS] {
            if !removed.is_empty() && self.package.contains(entry) {
                let left: BTreeSet<String> = self.package.entries().map(str::to_string).collect();
                edit_relations(self.package, entry, |root| {
                    root.retain(|relation| {
                        relation
                            .attribute("Target")
                            .is_none_or(|target| !removed.contains(clean_path(&target)) || left.contains(clean_path(&target)))
                    });
                })?;
            }
        }
        Ok(())
    }

    fn slices(&mut self) -> Result<(), SaveError> {
        let target = |number: u32| {
            if is_foreign(number, &self.original_plates, self.plates.len()) {
                return Some(number);
            }
            let plate = self.plates.iter().position(|old| *old == Some(number))?;
            (!self.stale[plate]).then_some(plate as u32 + 1)
        };
        if self.package.contains(SLICE_INFORMATION) {
            let bytes = self.package.bytes(SLICE_INFORMATION)?;
            if let Ok(mut tree) = Tree::parse(&bytes, &[]) {
                if let Some(root) = tree.root_mut() {
                    let number = |element: &Element| {
                        element.metadata_value("index").and_then(|text| text.trim().parse::<u32>().ok())
                    };
                    root.retain(|element| {
                        !element.is("plate") || number(element).is_some_and(|number| target(number).is_some())
                    });
                    for element in root.elements_mut().filter(|element| element.is("plate")) {
                        if let Some(old) = number(element)
                            && let Some(new) = target(old).filter(|new| *new != old)
                        {
                            element.set_metadata("index", &new.to_string(), 4);
                        }
                    }
                }
                let new = tree.bytes();
                write_changed(self.package, SLICE_INFORMATION, &bytes, new);
            }
        }
        if self.package.contains(SEQUENCES) {
            let bytes = self.package.bytes(SEQUENCES)?;
            if let Ok(old) = serde_json::from_slice::<Map<String, Value>>(&bytes) {
                let mut new = Map::new();
                for (key, value) in &old {
                    let number = key.strip_prefix("plate_").and_then(|text| text.parse::<u32>().ok());
                    match number {
                        None => new.insert(key.clone(), value.clone()),
                        Some(number) => target(number).and_then(|number| new.insert(format!("plate_{number}"), value.clone())),
                    };
                }
                if new.is_empty() && !old.is_empty() {
                    self.package.remove(SEQUENCES);
                } else if new != old {
                    self.package.set(SEQUENCES, serde_json::to_vec(&new).unwrap_or_default());
                }
            }
        }
        Ok(())
    }
}

pub fn original_plates(source: Option<&Source>) -> Vec<u32> {
    source.iter().flat_map(|source| &source.plates).map(|plate| plate.number).collect()
}
