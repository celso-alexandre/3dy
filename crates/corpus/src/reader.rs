use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use serde_json::Value;
use slicer_model::exchange::METADATA_NAME;

use crate::container::{Container, EntryFact};
use crate::digest::{self, Running};
use crate::scan::{Scanner, Tag, Token, local};

pub const CHANNELS: [&str; 4] = ["paint_color", "paint_supports", "paint_seam", "paint_fuzzy_skin"];
pub const MAIN_MODEL: &str = "3D/3dmodel.model";
pub const MODEL_SETTINGS: &str = "Metadata/model_settings.config";
pub const PROJECT_SETTINGS: &str = "Metadata/project_settings.config";

pub type LayerRange = (String, BTreeMap<String, String>);
pub type Matrix = [f64; 12];
pub const IDENTITY: Matrix = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0];

#[derive(Clone, Debug, Default)]
pub struct Painted {
    pub texts: Vec<String>,
    pub triangles: Vec<(u32, u32)>,
}

#[derive(Clone, Debug)]
pub struct MeshFact {
    pub vertices: usize,
    pub triangles: usize,
    pub digest: String,
    pub low: [f32; 3],
    pub high: [f32; 3],
    pub paint: [Painted; 4],
}

#[derive(Clone, Debug)]
pub struct Component {
    pub entry: String,
    pub object: u32,
    pub transform: Matrix,
}

#[derive(Clone, Debug, Default)]
pub struct Shape {
    pub name: String,
    pub mesh: Option<MeshFact>,
    pub components: Vec<Component>,
}

#[derive(Clone, Debug, Default)]
pub struct PartRecord {
    pub id: u32,
    pub kind: String,
    pub metadata: BTreeMap<String, String>,
    pub children: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ObjectRecord {
    pub metadata: BTreeMap<String, String>,
    pub parts: Vec<PartRecord>,
}

#[derive(Clone, Debug, Default)]
pub struct PlateRecord {
    pub metadata: BTreeMap<String, String>,
    pub instances: Vec<(u32, u32)>,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub object: u32,
    pub instance: u32,
    pub transform: Matrix,
    pub printable: bool,
}

#[derive(Clone, Debug, Default)]
pub struct LayerChange {
    pub plate: usize,
    pub height: String,
    pub kind: String,
    pub filament: u32,
    pub extra: String,
}

#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub entries: BTreeMap<String, EntryFact>,
    pub repeated: BTreeMap<String, BTreeSet<String>>,
    pub root: String,
    pub model_without_ours: String,
    pub model_without_application: String,
    pub application: String,
    pub unit: String,
    pub shapes: BTreeMap<(String, u32), Shape>,
    pub items: Vec<Item>,
    pub order: Vec<u32>,
    pub objects: BTreeMap<u32, ObjectRecord>,
    pub plates: Vec<PlateRecord>,
    pub project: BTreeMap<String, Value>,
    pub layer_heights: BTreeMap<usize, String>,
    pub layer_ranges: BTreeMap<usize, Vec<LayerRange>>,
    pub brim_ears: BTreeMap<usize, String>,
    pub cuts: BTreeMap<usize, String>,
    pub layer_changes: Vec<LayerChange>,
    pub inventory: BTreeMap<String, usize>,
    pub contents: BTreeMap<String, Vec<u8>>,
}

pub fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(values) => values.iter().map(text).collect::<Vec<_>>().join(","),
        other => other.to_string(),
    }
}

pub fn matrix(raw: Option<&str>) -> Matrix {
    let mut matrix = IDENTITY;
    if let Some(raw) = raw {
        let numbers: Vec<f64> = raw.split_whitespace().filter_map(|number| number.parse().ok()).collect();
        if let Ok(numbers) = numbers.try_into() {
            matrix = numbers;
        }
    }
    matrix
}

pub fn compose(inner: &Matrix, outer: &Matrix) -> Matrix {
    let mut result = [0.0; 12];
    for row in 0..4 {
        for column in 0..3 {
            result[row * 3 + column] = (0..3).map(|middle| inner[row * 3 + middle] * outer[middle * 3 + column]).sum::<f64>()
                + if row == 3 { outer[9 + column] } else { 0.0 };
        }
    }
    result
}

pub fn columns(plates: usize) -> usize {
    (1..).find(|columns| columns * columns >= plates).unwrap_or(1)
}

fn entry_name(path: &str) -> String {
    path.trim_start_matches('/').to_owned()
}

fn float(tag: &Tag, name: &str) -> f32 {
    tag.raw(name).and_then(|value| value.trim().parse::<f32>().ok()).unwrap_or(f32::NAN) + 0.0
}

struct MeshReader {
    digest: Running,
    vertices: usize,
    triangles: usize,
    low: [f32; 3],
    high: [f32; 3],
    paint: [Painted; 4],
    known: [HashMap<String, u32>; 4],
}

impl MeshReader {
    fn new() -> Self {
        Self {
            digest: Running::default(),
            vertices: 0,
            triangles: 0,
            low: [f32::INFINITY; 3],
            high: [f32::NEG_INFINITY; 3],
            paint: Default::default(),
            known: Default::default(),
        }
    }

    fn vertex(&mut self, tag: &Tag) {
        let point = [float(tag, "x"), float(tag, "y"), float(tag, "z")];
        for (axis, value) in point.into_iter().enumerate() {
            self.digest.add(&value.to_bits().to_le_bytes());
            self.low[axis] = self.low[axis].min(value);
            self.high[axis] = self.high[axis].max(value);
        }
        self.vertices += 1;
    }

    fn triangle(&mut self, tag: &Tag) {
        let mut corners = [u32::MAX; 3];
        for (name, value) in tag.attributes() {
            match name {
                "v1" => corners[0] = value.trim().parse().unwrap_or(u32::MAX),
                "v2" => corners[1] = value.trim().parse().unwrap_or(u32::MAX),
                "v3" => corners[2] = value.trim().parse().unwrap_or(u32::MAX),
                _ => {
                    let channel = match name {
                        "slic3rpe:mmu_segmentation" => Some(0),
                        "slic3rpe:custom_supports" => Some(1),
                        "slic3rpe:custom_seam" => Some(2),
                        _ => CHANNELS.iter().position(|channel| *channel == name),
                    };
                    let Some(channel) = channel.filter(|_| !value.is_empty()) else { continue };
                    let painted = &mut self.paint[channel];
                    let known = &mut self.known[channel];
                    let code = known.get(value).copied().unwrap_or_else(|| {
                        let code = painted.texts.len() as u32;
                        painted.texts.push(value.to_owned());
                        known.insert(value.to_owned(), code);
                        code
                    });
                    painted.triangles.push((self.triangles as u32, code));
                }
            }
        }
        for corner in corners {
            self.digest.add(&corner.to_le_bytes());
        }
        self.triangles += 1;
    }

    fn finish(self) -> MeshFact {
        MeshFact {
            vertices: self.vertices,
            triangles: self.triangles,
            digest: self.digest.finish(),
            low: self.low,
            high: self.high,
            paint: self.paint,
        }
    }
}

impl Facts {
    pub fn read(path: &Path) -> Result<Self, String> {
        Self::from_bytes(std::fs::read(path).map_err(|error| error.kind().to_string())?)
    }

    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, String> {
        let container = Container::read(bytes)?;
        let (contents, entries, hidden) = container.versions()?;
        let mut facts = Self { entries, ..Self::default() };
        for (name, older) in &hidden {
            let copies = facts.repeated.entry(name.clone()).or_default();
            copies.insert(digest::of(older));
            copies.extend(facts.entries.get(name).map(|entry| entry.content.clone()));
        }
        let root = contents
            .get("_rels/.rels")
            .and_then(|relations| root_model(relations))
            .filter(|name| contents.contains_key(name))
            .unwrap_or_else(|| MAIN_MODEL.to_owned());
        if let Some(content) = contents.get(&root) {
            let without_ours = without_metadata(content, METADATA_NAME);
            facts.model_without_application = digest::of(&without_metadata(&without_ours, "Application"));
            facts.model_without_ours = digest::of(&without_ours);
        }
        facts.root.clone_from(&root);
        let mut waiting = vec![root.clone()];
        let mut seen = BTreeSet::new();
        while let Some(entry) = waiting.pop() {
            if !seen.insert(entry.clone()) {
                continue;
            }
            let content = contents.get(&entry).ok_or("missing model entry")?;
            for (_, older) in hidden.iter().filter(|(name, _)| *name == entry) {
                facts.model(&entry, older, false)?;
            }
            facts.model(&entry, content, entry == root)?;
            waiting.extend(
                facts
                    .shapes
                    .iter()
                    .filter(|((owner, _), _)| *owner == entry)
                    .flat_map(|(_, shape)| shape.components.iter().map(|component| component.entry.clone())),
            );
        }
        if let Some(content) = contents.get(MODEL_SETTINGS) {
            facts.settings(content)?;
        }
        if let Some(content) = contents.get(PROJECT_SETTINGS) {
            facts.project = serde_json::from_slice(content).map_err(|_| "project settings are not json")?;
        }
        facts.attachments(&contents)?;
        facts.contents = contents;
        facts.contents.retain(|name, _| !name.ends_with(".model") && !name.ends_with(".png"));
        Ok(facts)
    }

    fn count(&mut self, item: String) {
        *self.inventory.entry(item).or_default() += 1;
    }

    fn inventory_tag(&mut self, entry: &str, path: &str, tag: &Tag) {
        let key = tag.raw("key").or(tag.raw("name")).unwrap_or("").to_owned();
        for (name, value) in tag.attributes() {
            self.count(format!("{entry}\t{path}/{}[{key}]@{name}\t{value}", tag.name));
        }
        if tag.attributes().next().is_none() {
            self.count(format!("{entry}\t{path}/{}[]\t", tag.name));
        }
    }

    fn model(&mut self, entry: &str, content: &[u8], root: bool) -> Result<(), String> {
        let mut scanner = Scanner::new(content)?;
        let mut object: Option<(u32, Shape)> = None;
        let mut mesh: Option<MeshReader> = None;
        let mut path: Vec<&str> = Vec::new();
        let mut metadata = String::new();
        let mut counts: BTreeMap<u32, u32> = BTreeMap::new();
        while let Some(token) = scanner.next()? {
            match token {
                Token::Open(tag) => {
                    match (local(tag.name), mesh.as_mut()) {
                        ("vertex", Some(mesh)) => {
                            mesh.vertex(&tag);
                            if !tag.empty {
                                path.push(tag.name);
                            }
                            continue;
                        }
                        ("triangle", Some(mesh)) => {
                            mesh.triangle(&tag);
                            if !tag.empty {
                                path.push(tag.name);
                            }
                            continue;
                        }
                        _ => {}
                    }
                    let place = path.join("/");
                    let label = if root { "model" } else { "part model" };
                    self.inventory_tag(label, &place, &tag);
                    match local(tag.name) {
                        "model" if root => self.unit = tag.raw("unit").unwrap_or("millimeter").to_owned(),
                        "metadata" => metadata = tag.get("name").unwrap_or_default().into_owned(),
                        "object" => {
                            let shape = Shape { name: tag.get("name").unwrap_or_default().into_owned(), ..Shape::default() };
                            object = Some((tag.number("id").ok_or("object without id")?, shape));
                        }
                        "mesh" => mesh = Some(MeshReader::new()),
                        "component" => {
                            if let Some((_, shape)) = &mut object {
                                shape.components.push(Component {
                                    entry: tag.get("path").map_or_else(|| entry.to_owned(), |path| entry_name(&path)),
                                    object: tag.number("objectid").ok_or("component without object")?,
                                    transform: matrix(tag.raw("transform")),
                                });
                            }
                        }
                        "item" if root => {
                            let object = tag.number("objectid").ok_or("item without object")?;
                            let count = counts.entry(object).or_insert_with(|| {
                                self.order.push(object);
                                0
                            });
                            self.items.push(Item {
                                object,
                                instance: *count,
                                transform: matrix(tag.raw("transform")),
                                printable: tag.raw("printable") != Some("0"),
                            });
                            *count += 1;
                        }
                        _ => {}
                    }
                    if tag.empty {
                        self.close(entry, local(tag.name), &mut object, &mut mesh);
                    } else {
                        path.push(tag.name);
                    }
                }
                Token::Close(name) => {
                    path.pop();
                    self.close(entry, local(name), &mut object, &mut mesh);
                }
                Token::Text(text) => {
                    if path.last().is_some_and(|name| local(name) == "metadata") {
                        if metadata == "Application" {
                            self.application = text.clone().into_owned();
                        }
                        self.count(format!("model\tmodel/metadata[{metadata}]\t{text}"));
                    } else {
                        self.count(format!("model\t{}#text\t{text}", path.join("/")));
                    }
                }
            }
        }
        Ok(())
    }

    fn close(&mut self, entry: &str, name: &str, object: &mut Option<(u32, Shape)>, mesh: &mut Option<MeshReader>) {
        match name {
            "mesh" => {
                if let (Some((_, shape)), Some(mesh)) = (object, mesh.take()) {
                    shape.mesh = Some(mesh.finish());
                }
            }
            "object" => {
                if let Some((id, shape)) = object.take() {
                    self.shapes.insert((entry.to_owned(), id), shape);
                }
            }
            _ => {}
        }
    }

    fn settings(&mut self, content: &[u8]) -> Result<(), String> {
        let mut scanner = Scanner::new(content)?;
        let mut path: Vec<String> = Vec::new();
        let mut object: Option<(u32, ObjectRecord)> = None;
        let mut plate: Option<PlateRecord> = None;
        let mut instance: Option<(Option<u32>, Option<u32>)> = None;
        while let Some(token) = scanner.next()? {
            match token {
                Token::Open(tag) => {
                    self.inventory_tag("settings", &path.join("/"), &tag);
                    let parent = path.last().map_or("", String::as_str);
                    match (parent, tag.name) {
                        ("config", "object") => object = Some((tag.number("id").unwrap_or(0), ObjectRecord::default())),
                        ("config", "plate") => plate = Some(PlateRecord::default()),
                        ("plate", "model_instance") => instance = Some((None, None)),
                        ("object", "part") => {
                            if let Some((_, object)) = &mut object {
                                object.parts.push(PartRecord {
                                    id: tag.number("id").unwrap_or(0),
                                    kind: tag.get("subtype").unwrap_or_default().into_owned(),
                                    ..PartRecord::default()
                                });
                            }
                        }
                        (_, "metadata") => {
                            let key = tag.get("key").unwrap_or_default().into_owned();
                            let value = tag.get("value").unwrap_or_default().into_owned();
                            match (parent, &mut object, &mut plate, &mut instance) {
                                ("object", Some((_, object)), _, _) => {
                                    object.metadata.insert(key, value);
                                }
                                ("part", Some((_, object)), _, _) => {
                                    if let Some(part) = object.parts.last_mut() {
                                        part.metadata.insert(key, value);
                                    }
                                }
                                ("plate", _, Some(plate), _) => {
                                    plate.metadata.insert(key, value);
                                }
                                ("model_instance", _, _, Some(instance)) => match key.as_str() {
                                    "object_id" => instance.0 = value.trim().parse().ok(),
                                    "instance_id" => instance.1 = value.trim().parse().ok(),
                                    _ => {}
                                },
                                _ => {}
                            }
                        }
                        ("part", name) if name != "mesh_stat" => {
                            if let Some(part) = object.as_mut().and_then(|(_, object)| object.parts.last_mut()) {
                                let attributes: Vec<String> = tag.attributes().map(|(name, value)| format!("{name}={value}")).collect();
                                part.children.push(format!("{name} {}", attributes.join(" ")));
                            }
                        }
                        _ => {}
                    }
                    if !tag.empty {
                        path.push(tag.name.to_owned());
                    }
                }
                Token::Close(name) => {
                    path.pop();
                    match name {
                        "object" if path.len() == 1 => {
                            if let Some((id, object)) = object.take() {
                                self.objects.insert(id, object);
                            }
                        }
                        "plate" => self.plates.extend(plate.take()),
                        "model_instance" => {
                            if let (Some(plate), Some((Some(object), Some(instance)))) = (&mut plate, instance.take()) {
                                plate.instances.push((object, instance));
                            }
                        }
                        _ => {}
                    }
                }
                Token::Text(text) => self.count(format!("settings\t{}#text\t{text}", path.join("/"))),
            }
        }
        Ok(())
    }

    fn attachments(&mut self, contents: &BTreeMap<String, Vec<u8>>) -> Result<(), String> {
        let lines = |name: &str| -> BTreeMap<usize, String> {
            contents.get(name).map_or_else(BTreeMap::new, |content| {
                String::from_utf8_lossy(content)
                    .lines()
                    .filter_map(|line| line.strip_prefix("object_id=")?.split_once('|'))
                    .filter_map(|(id, data)| Some((id.trim().parse().ok()?, data.trim().to_owned())))
                    .collect()
            })
        };
        self.layer_heights = lines("Metadata/layer_heights_profile.txt");
        self.brim_ears = lines("Metadata/brim_ear_points.txt");
        if let Some(content) = contents.get("Metadata/layer_config_ranges.xml") {
            let mut scanner = Scanner::new(content)?;
            let (mut object, mut option) = (0, String::new());
            while let Some(token) = scanner.next()? {
                match token {
                    Token::Open(tag) => match tag.name {
                        "object" => object = tag.number("id").unwrap_or(0) as usize,
                        "range" => {
                            let range = format!("{}..{}", tag.raw("min_z").unwrap_or(""), tag.raw("max_z").unwrap_or(""));
                            self.layer_ranges.entry(object).or_default().push((range, BTreeMap::new()));
                        }
                        "option" => option = tag.get("opt_key").unwrap_or_default().into_owned(),
                        _ => {}
                    },
                    Token::Text(text) => {
                        if let Some((_, options)) = self.layer_ranges.get_mut(&object).and_then(|ranges| ranges.last_mut()) {
                            options.insert(option.clone(), text.into_owned());
                        }
                    }
                    Token::Close(_) => {}
                }
            }
        }
        if let Some(content) = contents.get("Metadata/cut_information.xml") {
            let mut scanner = Scanner::new(content)?;
            let mut object = 0;
            while let Some(token) = scanner.next()? {
                if let Token::Open(tag) = token {
                    if tag.name == "object" {
                        object = tag.number("id").unwrap_or(0) as usize;
                    } else if tag.name != "objects" {
                        let attributes: Vec<String> = tag.attributes().map(|(name, value)| format!("{name}={value}")).collect();
                        *self.cuts.entry(object).or_default() += &format!("{} {};", tag.name, attributes.join(" "));
                    }
                }
            }
        }
        if let Some(content) = contents.get("Metadata/custom_gcode_per_layer.xml") {
            let mut scanner = Scanner::new(content)?;
            let mut plate = 1;
            while let Some(token) = scanner.next()? {
                if let Token::Open(tag) = token {
                    match tag.name {
                        "plate_info" => plate = tag.number("id").unwrap_or(0) as usize,
                        "layer" => self.layer_changes.push(LayerChange {
                            plate,
                            height: tag.get("top_z").unwrap_or_default().into_owned(),
                            kind: tag.get("type").unwrap_or_default().into_owned(),
                            filament: tag.number("extruder").unwrap_or(0),
                            extra: format!("{}|{}", tag.raw("extra").unwrap_or(""), tag.raw("gcode").unwrap_or("")),
                        }),
                        _ => {}
                    }
                }
            }
        }
        Ok(())
    }

    pub fn list(&self, key: &str) -> Vec<String> {
        match self.project.get(key) {
            Some(Value::Array(values)) => values.iter().map(text).collect(),
            Some(value) => vec![text(value)],
            None => Vec::new(),
        }
    }

    pub fn bed(&self) -> Option<[f64; 2]> {
        let mut points: Vec<(f64, f64)> = Vec::new();
        for point in self.list("printable_area") {
            let (x, y) = point.split_once('x')?;
            points.push((x.trim().parse().ok()?, y.trim().parse().ok()?));
        }
        let size = |pick: fn(&(f64, f64)) -> f64| {
            points.iter().map(pick).fold(f64::NEG_INFINITY, f64::max) - points.iter().map(pick).fold(f64::INFINITY, f64::min)
        };
        let size = [size(|point| point.0).trunc(), size(|point| point.1).trunc()];
        size.iter().all(|side| side.is_finite() && *side > 0.0).then_some(size)
    }

    pub fn leaves(&self, entry: &str, object: u32) -> Vec<Component> {
        let mut found = Vec::new();
        self.collect(entry, object, &IDENTITY, 0, &mut found);
        found
    }

    fn collect(&self, entry: &str, object: u32, transform: &Matrix, depth: usize, found: &mut Vec<Component>) {
        let Some(shape) = self.shapes.get(&(entry.to_owned(), object)) else { return };
        if depth > 10 || found.len() > 100_000 {
            return;
        }
        if shape.mesh.is_some() {
            found.push(Component { entry: entry.to_owned(), object, transform: *transform });
        }
        for component in &shape.components {
            self.collect(&component.entry, component.object, &compose(&component.transform, transform), depth + 1, found);
        }
    }
}

pub fn without_metadata(content: &[u8], name: &str) -> Vec<u8> {
    let open = format!("<metadata name=\"{name}\">");
    let close = b"</metadata>";
    let find = |from: usize, wanted: &[u8]| content[from..].windows(wanted.len()).position(|window| window == wanted).map(|at| from + at);
    let head = find(0, b"<resources").unwrap_or(content.len());
    let Some(start) = find(0, open.as_bytes()).filter(|start| *start < head) else { return content.to_vec() };
    let Some(end) = find(start, close).map(|end| end + close.len()) else { return content.to_vec() };
    let before = content[..start].trim_ascii_end();
    [before, &content[end..]].concat()
}

fn root_model(relations: &[u8]) -> Option<String> {
    let mut scanner = Scanner::new(relations).ok()?;
    while let Ok(Some(token)) = scanner.next() {
        if let Token::Open(tag) = token
            && local(tag.name) == "Relationship"
            && tag.raw("Type").is_some_and(|kind| kind.ends_with("/3dmodel"))
        {
            return tag.get("Target").map(|target| entry_name(&target));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_named_metadata_is_removed() {
        let plain = b"<model>\n <metadata name=\"Application\">A</metadata>\n <resources/>\n</model>";
        let marked = b"<model>\n <metadata name=\"Application\">A</metadata>\n <metadata name=\"threedy\">0.1.0</metadata>\n <resources/>\n</model>";
        let other = b"<model>\n <metadata name=\"Application\">A</metadata>\n <metadata name=\"threedy\">0.1.0</metadata>\n <resources />\n</model>";
        assert_eq!(without_metadata(marked, "threedy"), plain);
        assert_eq!(without_metadata(plain, "threedy"), plain);
        assert_ne!(without_metadata(other, "threedy"), plain);
    }
}
