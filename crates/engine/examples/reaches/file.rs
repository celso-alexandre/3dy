use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Map, Value};
use slicer_editor::{Batch, Origin};
use slicer_engine::Family;
use slicer_mcp::Measures;
use slicer_package::Package;
use slicer_profiles::{Catalog, Target};

use crate::Failure;

pub const PROJECT: &str = "Metadata/project_settings.config";
const CONFIG: &str = "Metadata/model_settings.config";
const MODEL: &str = "3D/3dmodel.model";
const MIDDLE: f32 = 90.0;
const FILAMENT_KEYS: [&str; 14] = [
    "additional_cooling_fan_speed", "fan_max_speed", "fan_min_speed", "filament_cost", "filament_flow_ratio", "filament_max_volumetric_speed", "filament_prime_volume",
    "hot_plate_temp", "hot_plate_temp_initial_layer", "nozzle_temperature", "nozzle_temperature_initial_layer", "slow_down_for_layer_cooling",
    "textured_plate_temp", "textured_plate_temp_initial_layer",
];
const NOT_LISTED: [&str; 4] = ["curr_bed_type", "flush_multiplier", "printer_flush_multiplier", "different_settings_to_system"];

#[derive(Clone, Copy, PartialEq)]
pub enum Face {
    Front,
    Underside,
    Upside,
}

#[derive(Clone)]
pub struct Body {
    kind: &'static str,
    corners: Vec<[f32; 3]>,
    triangles: Vec<[usize; 3]>,
    settings: Vec<(String, String)>,
    paint: Vec<(&'static str, Face, &'static str)>,
}

#[derive(Clone)]
pub struct Thing {
    bodies: Vec<Body>,
    settings: Vec<(String, String)>,
    at: [f32; 2],
    sunk: f32,
}

#[derive(Clone, Default)]
pub struct File {
    pub things: Vec<Thing>,
    pub colors: usize,
    pub settings: Vec<(String, String)>,
    pub plate: Vec<(String, String)>,
    pub entries: Vec<(&'static str, String)>,
    pub is_approved: bool,
}

#[derive(Clone)]
pub enum Edit {
    Setting(&'static str, &'static str),
    OnObject(&'static str, &'static str),
    OnPart(usize, &'static str, &'static str),
    Add(Body),
    Paint(&'static str, Face, &'static str),
    Entry(&'static str, String),
    OnPlate(&'static str, &'static str),
    Sink(f32),
    ClearEntries,
    Approve,
}

pub fn own(text: &'static str, family: Family) -> &'static str {
    match text.split_once('|') {
        Some((kobra, mini)) => match (if family == Family::Anycubic { kobra } else { mini }, if family == Family::Anycubic { mini } else { kobra }) {
            ("-", other) => other,
            (own, _) => own,
        },
        None => text,
    }
}

pub fn is_foreign(text: &str, family: Family) -> bool {
    text.split_once('|').is_some_and(|(kobra, mini)| (if family == Family::Anycubic { kobra } else { mini }) == "-")
}

impl Body {
    pub fn prism(outline: &[[f32; 2]], low: f32, high: f32) -> Self {
        Self::between(outline, outline, low, high)
    }

    pub fn between(below: &[[f32; 2]], above: &[[f32; 2]], low: f32, high: f32) -> Self {
        let count = below.len();
        let corners = below.iter().map(|[x, y]| [*x, *y, low]).chain(above.iter().map(|[x, y]| [*x, *y, high])).collect();
        let mut triangles = Vec::new();
        for next in 1..count - 1 {
            triangles.push([0, next + 1, next]);
            triangles.push([count, count + next, count + next + 1]);
        }
        for side in 0..count {
            let next = (side + 1) % count;
            triangles.push([side, next, count + next]);
            triangles.push([side, count + next, count + side]);
        }
        Self { kind: "normal_part", corners, triangles, settings: Vec::new(), paint: Vec::new() }
    }

    pub fn cuboid(low: [f32; 3], high: [f32; 3]) -> Self {
        Self::prism(&[[low[0], low[1]], [high[0], low[1]], [high[0], high[1]], [low[0], high[1]]], low[2], high[2])
    }

    pub fn with(mut self, other: Self) -> Self {
        let shift = self.corners.len();
        self.corners.extend(other.corners);
        self.triangles.extend(other.triangles.into_iter().map(|triangle| triangle.map(|corner| corner + shift)));
        self
    }

    pub fn kind(mut self, kind: &'static str) -> Self {
        self.kind = kind;
        self
    }

    pub fn set(mut self, key: &str, value: &str) -> Self {
        self.settings.push((key.into(), value.into()));
        self
    }

    fn faces(&self, triangle: [usize; 3], face: Face) -> bool {
        let [first, second, third] = triangle.map(|corner| self.corners[corner]);
        let along = |to: [f32; 3]| [to[0] - first[0], to[1] - first[1], to[2] - first[2]];
        let (one, two) = (along(second), along(third));
        let normal = [one[1] * two[2] - one[2] * two[1], one[2] * two[0] - one[0] * two[2], one[0] * two[1] - one[1] * two[0]];
        let size = normal.iter().map(|value| value * value).sum::<f32>().sqrt();
        match face {
            Face::Front => normal[1] < -0.9 * size,
            Face::Underside => normal[2] < -0.5 * size && first[2].max(second[2]).max(third[2]) > 0.5,
            Face::Upside => normal[2] > 0.9 * size,
        }
    }

    fn mesh(&self) -> String {
        let corners: String = self.corners.iter().map(|[x, y, z]| format!("<vertex x=\"{x}\" y=\"{y}\" z=\"{z}\"/>\n")).collect();
        let mut triangles = String::new();
        for triangle in &self.triangles {
            let paint: String =
                self.paint.iter().filter(|(_, face, _)| self.faces(*triangle, *face)).map(|(name, _, code)| format!(" {name}=\"{code}\"")).collect();
            let [first, second, third] = triangle;
            triangles.push_str(&format!("<triangle v1=\"{first}\" v2=\"{second}\" v3=\"{third}\"{paint}/>\n"));
        }
        format!("<mesh><vertices>\n{corners}</vertices><triangles>\n{triangles}</triangles></mesh>")
    }
}

fn metadata(settings: &[(String, String)]) -> String {
    settings.iter().map(|(key, value)| format!("<metadata key=\"{key}\" value=\"{value}\"/>\n")).collect()
}

impl File {
    pub fn one(bodies: Vec<Body>) -> Self {
        Self { things: vec![Thing { bodies, settings: Vec::new(), at: [0.0; 2], sunk: 0.0 }], colors: 1, ..Self::default() }
    }

    pub fn beside(mut self, body: Body, x: f32) -> Self {
        self.things[0].at = [-x, 0.0];
        self.things.push(Thing { bodies: vec![body], settings: Vec::new(), at: [x, 0.0], sunk: 0.0 });
        self
    }

    pub fn colors(mut self, colors: usize) -> Self {
        self.colors = colors;
        self
    }

    pub fn edited(&self, edits: &[Edit], family: Family) -> Self {
        let mut file = self.clone();
        let pair = |key: &'static str, value: &'static str| (own(key, family).to_owned(), own(value, family).to_owned());
        for edit in edits {
            match edit {
                Edit::Setting(key, value) => file.settings.push(pair(key, value)),
                Edit::OnObject(key, value) => file.things[0].settings.push(pair(key, value)),
                Edit::OnPart(part, key, value) => file.things[0].bodies[*part].settings.push(pair(key, value)),
                Edit::Add(body) => file.things[0].bodies.push(body.clone()),
                Edit::Paint(name, face, code) => file.things[0].bodies[0].paint.push((name, *face, code)),
                Edit::Entry(name, text) => file.entries.push((name, text.clone())),
                Edit::ClearEntries => file.entries.clear(),
                Edit::Sink(depth) => file.things[0].sunk = *depth,
                Edit::Approve => file.is_approved = true,
                Edit::OnPlate(key, value) => file.plate.push(pair(key, value)),
            }
        }
        file
    }

    fn model(&self) -> (String, String) {
        let (mut objects, mut items, mut config, mut instances) = (String::new(), String::new(), String::new(), String::new());
        let mut number = 0;
        for thing in &self.things {
            let (mut components, mut parts) = (String::new(), String::new());
            for body in &thing.bodies {
                number += 1;
                objects.push_str(&format!("<object id=\"{number}\" type=\"model\">{}</object>\n", body.mesh()));
                components.push_str(&format!("<component objectid=\"{number}\" transform=\"1 0 0 0 1 0 0 0 1 0 0 0\"/>"));
                let own = metadata(&body.settings);
                parts.push_str(&format!("<part id=\"{number}\" subtype=\"{}\">\n<metadata key=\"name\" value=\"part\"/>\n<metadata key=\"matrix\" value=\"1 0 0 0 0 1 0 0 0 0 1 0 0 0 0 1\"/>\n{own}</part>\n", body.kind));
            }
            number += 1;
            objects.push_str(&format!("<object id=\"{number}\" type=\"model\"><components>{components}</components></object>\n"));
            let [x, y] = thing.at.map(|shift| shift + MIDDLE);
            items.push_str(&format!("<item objectid=\"{number}\" transform=\"1 0 0 0 1 0 0 0 1 {x} {y} {}\" printable=\"1\"/>\n", -thing.sunk));
            let own = metadata(&thing.settings);
            config.push_str(&format!("<object id=\"{number}\">\n<metadata key=\"name\" value=\"piece {number}\"/>\n<metadata key=\"extruder\" value=\"1\"/>\n{own}{parts}</object>\n"));
            instances.push_str(&format!("<model_instance>\n<metadata key=\"object_id\" value=\"{number}\"/>\n<metadata key=\"instance_id\" value=\"0\"/>\n<metadata key=\"identify_id\" value=\"{}\"/>\n</model_instance>\n", 50 + number));
        }
        let head = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n";
        let model = format!(
            "{head}<model unit=\"millimeter\" xml:lang=\"en-US\" xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\" xmlns:BambuStudio=\"http://schemas.bambulab.com/package/2021\">\n<metadata name=\"Application\">BambuStudio-02.08.02.61</metadata>\n<metadata name=\"BambuStudio:3mfVersion\">1</metadata>\n<resources>\n{objects}</resources>\n<build>\n{items}</build>\n</model>\n"
        );
        let plate = format!("<plate>\n<metadata key=\"plater_id\" value=\"1\"/>\n<metadata key=\"plater_name\" value=\"\"/>\n<metadata key=\"locked\" value=\"false\"/>\n{}{instances}</plate>\n", metadata(&self.plate));
        (model, format!("{head}<config>\n{config}{plate}</config>\n"))
    }

    pub fn write(&self, project: Option<&Map<String, Value>>, path: &Path) -> Result<(), Failure> {
        let mut package = Package::default();
        let head = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n";
        package.set("[Content_Types].xml", format!("{head}<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"model\" ContentType=\"application/vnd.ms-package.3dmanufacturing-3dmodel+xml\"/></Types>").into_bytes());
        package.set("_rels/.rels", format!("{head}<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Target=\"/3D/3dmodel.model\" Id=\"rel-1\" Type=\"http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel\"/></Relationships>").into_bytes());
        let (model, config) = self.model();
        package.set(MODEL, model.into_bytes());
        package.set(CONFIG, config.into_bytes());
        for (name, text) in &self.entries {
            package.set(name, text.clone().into_bytes());
        }
        if let Some(project) = project {
            package.set(PROJECT, serde_json::to_vec_pretty(&self.project(project))?);
        }
        package.write(path)?;
        Ok(())
    }

    fn project(&self, base: &Map<String, Value>) -> Map<String, Value> {
        let mut project = base.clone();
        let mut changed: BTreeMap<usize, Vec<&str>> = BTreeMap::new();
        for (key, value) in &self.settings {
            let is_filament = FILAMENT_KEYS.contains(&key.as_str());
            let new = match project.get(key) {
                Some(Value::Array(known)) => Value::from(vec![value.as_str(); known.len().max(1)]),
                None if is_filament => Value::from(vec![value.as_str(); self.colors]),
                _ => Value::from(value.as_str()),
            };
            project.insert(key.clone(), new);
            if !NOT_LISTED.contains(&key.as_str()) {
                let sections = if is_filament { 1..=self.colors } else { 0..=0 };
                sections.for_each(|section| changed.entry(section).or_default().push(key));
            }
        }
        let mut listed: Vec<String> = project
            .get("different_settings_to_system")
            .and_then(Value::as_array)
            .map(|known| known.iter().map(|text| text.as_str().unwrap_or_default().to_owned()).collect())
            .unwrap_or_default();
        listed.resize(self.colors + 2, String::new());
        for (section, keys) in changed {
            let own = &mut listed[section];
            for key in keys {
                if !own.split(';').any(|known| known == key) {
                    own.push_str(if own.is_empty() { "" } else { ";" });
                    own.push_str(key);
                }
            }
        }
        project.insert("different_settings_to_system".into(), listed.into());
        project
    }
}

pub fn native_project(catalog: &Catalog, target: &Target, colors: usize, folder: &Path) -> Result<Map<String, Value>, Failure> {
    let bodies = (0..colors).map(|color| {
        let from = color as f32 * 10.0;
        Body::cuboid([from, 0.0, 0.0], [from + 10.0, 10.0, 5.0]).set("extruder", &(color + 1).to_string())
    });
    let path = folder.join("bare.3mf");
    File::one(bodies.collect()).write(None, &path)?;
    let mut opened = slicer_mcp::open_project(&path).map_err(|error| format!("{error:?}"))?;
    let document = opened.editor.document();
    let plate = document.plates[0].id.clone();
    let machines = slicer_mcp::default_machines();
    let change = slicer_mcp::printer_change(document, &plate, &target.machine.id, &machines, Some(catalog), &mut Measures::default());
    let change = change.map_err(|error| format!("{error:?}"))?;
    opened.editor.set_machines(machines);
    opened.editor.run(Batch::new(Origin::Person, "printer", change.commands)).map_err(|error| format!("{error:?}"))?;
    let saved = folder.join("native.3mf");
    slicer_threemf::save(opened.editor.document(), None, &|_| Vec::new(), &saved)?;
    let project = Package::read(&saved)?.bytes(PROJECT)?;
    Ok(serde_json::from_slice(&project)?)
}
