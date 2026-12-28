use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Map, Value};
use slicer_model::private::{is_gcode, public_settings};
use slicer_model::{
    Color, ColorId, Document, DocumentId, Machine, Mesh, Object, ObjectId, PaletteSlot, PartKind, Placement, PlacementId, Plate, PlateId,
    ProfileUse, SettingValue, Settings, SlotIndex, Transform,
};
use slicer_package::Package;
use slicer_project::{REPLACED_BY_PIECE, ROLL_REFERENCES, referred_slot, roll_places, used_slots};
use slicer_profiles::{LAYER_CODE, hottest, OwnCommand, Safety, Target, own_commands, settle_commands};
use slicer_threemf::{LayerCode, Source, without_layer_codes};

use crate::mesh::join_corners;
use crate::finish::INPUT;
use crate::gcode::Sliced;
use crate::problem::Problem;
use crate::safety::{Material, Promise};
use crate::shown::ShownColors;

const PROJECT: &str = "Metadata/project_settings.config";
const CONFIG: &str = "Metadata/model_settings.config";
const MODEL: &str = "3D/3dmodel.model";
const MODEL_RELATIONS: &str = "3D/_rels/3dmodel.model.rels";
const CONTENT_TYPES: &str = "[Content_Types].xml";
const RELATIONS: &str = "_rels/.rels";
pub(crate) const LAYER_CHANGES: &str = "Metadata/custom_gcode_per_layer.xml";
const ATTACHED: [&str; 4] = [
    "Metadata/layer_config_ranges.xml",
    "Metadata/layer_heights_profile.txt",
    "Metadata/brim_ear_points.txt",
    LAYER_CHANGES,
];
const CHECKED: [&str; 10] = [
    "bottom_shell_layers",
    "brim_type",
    "enable_support",
    "initial_layer_print_height",
    "layer_height",
    "outer_wall_speed",
    "sparse_infill_density",
    "sparse_infill_pattern",
    "top_shell_layers",
    "wall_loops",
];
const MODEL_FACTS: [&str; 2] = ["Application", "BambuStudio:3mfVersion"];
const FIRST_IDENTIFIER: u32 = 100;
const EMPTY_PLACE: Color = Color { red: 217, green: 217, blue: 217, alpha: 255 };
const FIRST_LAYER_ORDER: &str = "first_layer_print_sequence";
const FILAMENT_CODES: &str = include_str!("filament_codes.json");
const LONGEST_SETTING: usize = 200;
const TABLE_BY_COLOR: &str = "transmittance_matrix";
const ROOT_RELATIONS: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
    "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n",
    " <Relationship Target=\"/3D/3dmodel.model\" Id=\"rel-1\" ",
    "Type=\"http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel\"/>\n",
    "</Relationships>",
);
const NOZZLE_MATERIALS: [&str; 2] = ["_HS", "_BRASS"];
const NOZZLE_TEMPERATURES: [&str; 2] = ["nozzle_temperature", "nozzle_temperature_initial_layer"];
const THICKEST_FIRST_LAYER: f64 = 0.5;
const EDGE_TOLERANCE: f64 = 0.01;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Family {
    #[serde(alias = "KobraX")]
    Anycubic,
    #[serde(alias = "A1Mini")]
    Bambu,
}

impl Family {
    pub fn program(self) -> &'static str {
        match self {
            Self::Anycubic => "Anycubic Slicer Next",
            Self::Bambu => "Bambu Studio",
        }
    }

    pub fn of(printer_model: &str) -> Option<Self> {
        if printer_model.contains("Kobra") {
            Some(Self::Anycubic)
        } else if printer_model.contains("Bambu Lab") {
            Some(Self::Bambu)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy)]
pub enum Original<'a> {
    File(&'a Source),
    NeverSaved,
}

impl<'a> Original<'a> {
    pub fn of(source: Option<&'a Source>) -> Self {
        source.map_or(Self::NeverSaved, Self::File)
    }
}

#[derive(Clone, Copy)]
pub struct Request<'a> {
    pub document: &'a Document,
    pub original: Original<'a>,
    pub plate: &'a PlateId,
    pub target: &'a Target,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Tool {
    pub slot: SlotIndex,
    pub color: Color,
    pub material: String,
    pub name: String,
    pub feeder_place: Option<u8>,
    pub is_used: bool,
}

#[derive(Clone, Debug)]
pub struct Piece {
    pub placement: PlacementId,
    pub name: String,
    pub first_copy: usize,
    pub low: [f64; 3],
    pub high: [f64; 3],
}

#[derive(Clone, Debug)]
pub struct Job {
    pub label: String,
    pub family: Family,
    pub machine: Machine,
    pub tools: Vec<Tool>,
    pub printed_tools: BTreeSet<u8>,
    pub pieces: Vec<Piece>,
    pub names: Names,
    pub known_names: Names,
    needs_file: bool,
    first_layer: Option<String>,
    colors: ShownColors,
    pub object_names: Vec<String>,
    pub purge: Vec<Vec<f64>>,
    pub multiplier: f64,
    pub wanted: Vec<(String, String)>,
    pub asked: Vec<Asked>,
    pub own_commands: Vec<OwnCommand>,
    pub safety: Safety,
    pub model_code: Option<String>,
    document: Document,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Asked {
    OfPlate { key: String, value: String },
    OfPiece { key: String },
    OfColor { key: String, tool: usize, value: f64 },
}

#[derive(Clone, Debug, Default)]
pub struct Names {
    pub printer: String,
    pub process: String,
    pub filaments: Vec<String>,
}

pub fn pauses(input: &Path) -> Result<Vec<f32>, Problem> {
    let bad = |error: slicer_package::PackageError| Problem::BadResult { reason: format!("temporary file: {error}") };
    let package = Package::read(input).map_err(bad)?;
    if !package.contains(LAYER_CHANGES) {
        return Ok(Vec::new());
    }
    let bytes = package.bytes(LAYER_CHANGES).map_err(bad)?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let height = |own: &str| own.split_once("top_z=\"").and_then(|(_, rest)| rest.split('"').next()?.trim().parse().ok()).unwrap_or(0.0);
    let layers = text.split("<layer ").skip(1).filter_map(|layer| layer.split('>').next());
    Ok(layers.filter(|own| own.contains("type=\"1\"")).map(height).collect())
}

fn first(value: &SettingValue) -> &str {
    match value {
        SettingValue::One(text) => text,
        SettingValue::Many(texts) => texts.first().map_or("", String::as_str),
    }
}

fn effective<'a>(document: &'a Document, used: &'a ProfileUse, key: &str) -> Option<&'a str> {
    slicer_project::effective(document, used, key).map(first)
}

fn piece_settings(document: &Document) -> BTreeMap<(String, String), usize> {
    let mut found = BTreeMap::new();
    let objects = document.objects.values();
    let own = objects.flat_map(|object| std::iter::once(&object.overrides).chain(object.parts.iter().map(|part| &part.overrides)));
    for (key, value) in own.flatten().filter(|(key, _)| !ROLL_REFERENCES.contains(&key.as_str())) {
        if let SettingValue::One(value) = value {
            *found.entry((key.clone(), value.trim().to_owned())).or_default() += 1;
        }
    }
    found
}

fn needs_file(original: Original, plate: &Plate) -> bool {
    let Original::File(source) = original else { return false };
    let has_layer_changes = || source.package().bytes(LAYER_CHANGES).is_ok_and(|bytes| bytes.windows(7).any(|part| part == b"<layer "));
    let says_something = |entry: &str| source.package().contains(entry) && (entry != LAYER_CHANGES || has_layer_changes());
    source.has_own_order(plate) || ATTACHED.iter().any(|entry| says_something(entry))
}

fn colors_at_the_bottom(document: &Document, plate: &Plate) -> BTreeSet<usize> {
    let mut found: Vec<(f64, usize)> = Vec::new();
    for placement in &plate.placements {
        let Some(object) = document.objects.get(&placement.object) else { continue };
        for part in object.parts.iter().filter(|part| part.kind == PartKind::Normal) {
            let own = part.color.unwrap_or(object.color);
            let heights: Vec<f64> =
                part.mesh.vertices.iter().map(|vertex| apply(&placement.transform, apply(&part.transform, vertex.map(f64::from)))[2]).collect();
            let mut lowest: BTreeMap<u8, f64> = BTreeMap::new();
            for (index, triangle) in part.mesh.triangles.iter().enumerate() {
                let of = || triangle.iter().filter_map(|corner| heights.get(*corner as usize)).copied();
                if of().fold(f64::MIN, f64::max) < 0.0 {
                    continue;
                }
                let height = of().fold(f64::MAX, f64::min).max(0.0);
                let states = Some(part.paint.color.get(index)).filter(|text| !text.is_empty()).and_then(|text| slicer_package::paint::states(text).ok());
                for state in states.filter(|states| !states.is_empty()).unwrap_or_else(|| BTreeSet::from([0])) {
                    let known = lowest.entry(state).or_insert(height);
                    *known = known.min(height);
                }
            }
            for (state, height) in lowest {
                let color = if state == 0 { own } else { ColorId(state) };
                found.extend(placement.color_map.get(&color).map(|slot| (height, usize::from(slot.0))));
            }
        }
    }
    let bottom = found.iter().map(|(height, _)| *height).fold(f64::MAX, f64::min);
    found.into_iter().filter(|(height, _)| *height <= bottom + THICKEST_FIRST_LAYER).map(|(_, slot)| slot).collect()
}

fn known_names(names: &Names, tools: &[Tool], target: &Target) -> Names {
    let printer = &target.printer;
    let known = |own: &str| printer.filaments.iter().any(|filament| filament.profile.name == own);
    let similar = |material: &str| {
        let is_same = |filament: &&slicer_profiles::Installed| filament.profile.values.get("filament_type").map(first) == Some(material);
        let normal = Some(printer.normal_filament()).filter(is_same);
        normal.or_else(|| printer.filaments.iter().find(is_same)).unwrap_or_else(|| printer.normal_filament()).profile.name.clone()
    };
    let filaments = names.filaments.iter().zip(tools).map(|(own, tool)| if known(own) { own.clone() } else { similar(&tool.material) });
    Names { printer: printer.installed.profile.name.clone(), process: names.process.clone(), filaments: filaments.collect() }
}

fn limits_of(object: &Object, placement: &Transform) -> Option<([f64; 3], [f64; 3])> {
    let (mut low, mut high) = ([f64::MAX; 3], [f64::MIN; 3]);
    for part in object.parts.iter().filter(|part| part.kind == PartKind::Normal) {
        for vertex in &part.mesh.vertices {
            let point = apply(placement, apply(&part.transform, vertex.map(f64::from)));
            for axis in 0..3 {
                low[axis] = low[axis].min(point[axis]);
                high[axis] = high[axis].max(point[axis]);
            }
        }
    }
    (low[0] <= high[0]).then_some((low, high))
}

fn apply(Transform(values): &Transform, point: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|axis| {
        values[axis] * point[0] + values[3 + axis] * point[1] + values[6 + axis] * point[2] + values[9 + axis]
    })
}

const UNDER_THE_BED: f64 = 0.0005;
const SAME_HEIGHT: f64 = 0.0001;
const SAME_SHAPE: f64 = 1e-6;

fn cut_at_the_bed(mut document: Document) -> Document {
    type Kept = (ObjectId, [i64; 10]);
    let Document { plates, objects, .. } = &mut document;
    let mut made: BTreeMap<Kept, Option<ObjectId>> = BTreeMap::new();
    for plate in plates {
        let sunk: Vec<bool> = plate.placements.iter().map(|placement| {
            let limits = objects.get(&placement.object).and_then(|object| limits_of(object, &placement.transform));
            limits.is_some_and(|(low, high)| low[2] < -UNDER_THE_BED && high[2] > 0.0)
        }).collect();
        for (placement, _) in plate.placements.iter_mut().zip(sunk).filter(|(_, is_sunk)| *is_sunk) {
            let values = &placement.transform.0;
            let shape = std::array::from_fn(|index| match index {
                9 => (values[11] / SAME_HEIGHT).round() as i64,
                _ => (values[index] / SAME_SHAPE).round() as i64,
            });
            let count = made.len();
            let kept = made.entry((placement.object.clone(), shape)).or_insert_with(|| {
                let id = ObjectId(format!("{} above the bed {count:06}", placement.object.0));
                let upper = slicer_import::above(objects.get(&placement.object)?, &placement.transform, 0.0)?;
                objects.insert(id.clone(), Object { id: id.clone(), ..upper });
                Some(id)
            });
            if let Some(kept) = kept {
                placement.object = kept.clone();
            }
        }
    }
    let mut names: BTreeMap<ObjectId, ObjectId> = BTreeMap::new();
    for (old, _) in made.keys() {
        let mut ways = made.iter().filter(|((known, _), _)| known == old).map(|(_, kept)| kept);
        let only = ways.next().cloned().flatten().filter(|_| ways.next().is_none());
        let is_left = document.plates.iter().flat_map(|plate| &plate.placements).any(|placement| placement.object == *old);
        if let Some(only) = only.filter(|_| !is_left) {
            names.insert(only, old.clone());
        }
    }
    for (made, old) in &names {
        if let Some(object) = document.objects.remove(made) {
            document.objects.insert(old.clone(), Object { id: old.clone(), ..object });
        }
    }
    for placement in document.plates.iter_mut().flat_map(|plate| &mut plate.placements) {
        if let Some(old) = names.get(&placement.object) {
            placement.object = old.clone();
        }
    }
    let is_used = |id: &ObjectId| document.plates.iter().flat_map(|plate| &plate.placements).any(|placement| placement.object == *id);
    let replaced: BTreeSet<ObjectId> = made.keys().map(|(id, _)| id.clone()).filter(|id| !is_used(id)).collect();
    document.objects.retain(|id, _| !replaced.contains(id));
    document
}

fn with_joined_corners(document: &Document) -> Document {
    let mut document = document.clone();
    let mut known: Vec<(Arc<Mesh>, Option<Arc<Mesh>>)> = Vec::new();
    for part in document.objects.values_mut().flat_map(|object| &mut object.parts) {
        let found = known.iter().find(|(mesh, _)| Arc::ptr_eq(mesh, &part.mesh)).map(|(_, joined)| joined.clone());
        let joined = found.unwrap_or_else(|| {
            let joined = join_corners(&part.mesh).map(Arc::new);
            known.push((part.mesh.clone(), joined.clone()));
            joined
        });
        if let Some(joined) = joined {
            part.mesh = joined;
            part.source = None;
        }
    }
    document
}

fn with_plain_names(object: &Object, number: usize) -> Object {
    let mut object = object.clone();
    object.name = format!("piece_{}", number + 1);
    for (number, part) in object.parts.iter_mut().enumerate() {
        part.name = format!("part_{}", number + 1);
    }
    object
}

fn with_own_object_each(objects: BTreeMap<ObjectId, Object>, plate: &mut Plate) -> BTreeMap<ObjectId, Object> {
    let mut own = BTreeMap::new();
    for (number, placement) in plate.placements.iter_mut().enumerate() {
        let Some(object) = objects.get(&placement.object) else { continue };
        let id = ObjectId(format!("copy {number:06}"));
        own.insert(id.clone(), Object { id: id.clone(), ..object.clone() });
        placement.object = id;
    }
    own
}

fn is_broken(object: &Object) -> bool {
    let printed = || object.parts.iter().filter(|part| part.kind == PartKind::Normal);
    printed().all(|part| part.mesh.triangles.is_empty())
        || printed().any(|part| {
            let count = part.mesh.vertices.len();
            part.mesh.vertices.iter().flatten().any(|value| !value.is_finite())
                || part.mesh.triangles.iter().flatten().any(|corner| *corner as usize >= count)
        })
}

fn change(used: &mut ProfileUse, key: &str, like: Option<&SettingValue>, value: &str) {
    let value = match like {
        Some(SettingValue::Many(texts)) => SettingValue::Many(vec![value.to_owned(); texts.len().max(1)]),
        _ => SettingValue::One(value.to_owned()),
    };
    used.changes.insert(key.to_owned(), value);
}

impl Job {
    pub fn new(request: Request) -> Result<Self, Problem> {
        let Request { document, original, plate: id, target } = request;
        let plate = document.plates.iter().find(|plate| plate.id == *id).ok_or_else(|| Problem::UnknownPlate(id.clone()))?;
        let model = effective(document, &plate.settings.printer, "printer_model").unwrap_or_default();
        let family = Family::of(target.printer.model()).ok_or(Problem::NoMachine)?;
        let is_other = !model.eq_ignore_ascii_case(target.printer.model());
        let nozzle = effective(document, &plate.settings.printer, "nozzle_diameter").unwrap_or_default();
        if Family::of(model) != Some(family) || is_other {
            return Err(Problem::OtherPrinter { settings: model.to_owned(), machine: target.machine.name.clone() });
        }
        if !target.machine.has_nozzle(nozzle) {
            return Err(Problem::OtherPrinter { settings: format!("{model}, {nozzle} mm"), machine: target.machine.name.clone() });
        }
        let mut plate = plate.clone();
        plate.placements.retain(|placement| placement.printable);
        if plate.placements.is_empty() {
            return Err(Problem::EmptyPlate);
        }

        let used = used_slots(document, &plate);
        let places = target.machine.places.len();
        if used.len() > places {
            return Err(Problem::TooManyColors { colors: used.len(), places });
        }
        let rolls = rolls(document, &plate, places, &used);
        let pieces = check_pieces(document, &plate, &target.machine)?;
        let needs_file = needs_file(original, &plate);
        let has_own_order = matches!(original, Original::File(source) if source.has_own_order(&plate));
        let first_layer = if family == Family::Anycubic && !has_own_order { first_layer_order(&colors_at_the_bottom(document, &plate), &rolls) } else { None };
        let has_tool_changes = matches!(original, Original::File(source) if source.package().bytes(LAYER_CHANGES).is_ok_and(|bytes| String::from_utf8_lossy(&bytes).contains("type=\"2\"")));
        let colors = ShownColors::of(document, &plate, places, &used, has_tool_changes);
        let label = std::mem::replace(&mut plate.label, String::new());
        let tools = tools(document, &plate, &rolls);
        arrange_palette(document, &mut plate, &rolls)?;
        let layers = if let Original::File(source) = original { source.layer_codes(&plate) } else { Vec::new() };
        let own_commands = own_commands(document, &plate, &layers, target);
        settle_commands(&mut plate, &own_commands);

        let mapped = plate.placements.iter().flat_map(|placement| placement.color_map.values());
        let printed_tools = mapped.chain(&plate.reserved_slots).map(|slot| slot.0).collect();
        let names = names(document, &plate);
        let known_names = known_names(&names, &tools, target);
        let purge: Vec<Vec<f64>> = plate
            .settings
            .purge
            .volumes
            .iter()
            .map(|row| row.iter().map(|cell| cell.trim().parse().unwrap_or(0.0)).collect())
            .collect();
        let multiplier = plate.settings.purge.multiplier.trim().parse().unwrap_or(1.0);
        let wanted = CHECKED
            .iter()
            .filter_map(|key| Some(((*key).to_owned(), effective(document, &plate.settings.process, key)?.to_owned())))
            .collect();
        let asked = asked(document, &plate, &target.printer.house_rules);
        let is_here = |id: &ObjectId| plate.placements.iter().any(|placement| placement.object == *id);
        let here = document.objects.iter().filter(|(id, _)| is_here(id));
        let object_names = here.map(|(_, object)| object.name.clone()).collect();
        let objects = document
            .objects
            .iter()
            .filter(|(id, _)| plate.placements.iter().any(|placement| placement.object == **id))
            .enumerate()
            .map(|(number, (id, object))| (id.clone(), with_plain_names(object, number)))
            .collect();
        let prints_one_by_one = effective(document, &plate.settings.process, "print_sequence") == Some("by object");
        let objects = if family == Family::Bambu && prints_one_by_one { with_own_object_each(objects, &mut plate) } else { objects };
        let single = Document {
            id: DocumentId("engine".into()),
            objects,
            profiles: document.profiles.clone(),
            plates: vec![plate],
            unplaced: Vec::new(),
            detached: Vec::new(),
            shelf: Vec::new(),
            units: BTreeMap::new(),
        };
        Ok(Self {
            label,
            family,
            machine: target.machine.clone(),
            tools,
            printed_tools,
            pieces,
            names,
            known_names,
            needs_file,
            first_layer,
            colors,
            object_names,
            purge,
            multiplier,
            wanted,
            asked,
            own_commands,
            safety: Safety::of(target),
            model_code: target.printer.model_code.clone(),
            document: single,
        })
    }

    pub fn write(&self, original: Original, folder: &Path) -> Result<PathBuf, Problem> {
        let path = folder.join(INPUT);
        let source = match original {
            Original::File(source) if self.needs_file => Some(source),
            Original::File(_) | Original::NeverSaved => None,
        };
        let joined = with_joined_corners(&self.document);
        let ready = if self.family == Family::Anycubic { cut_at_the_bed(joined) } else { joined };
        let saved = slicer_threemf::save_in_order(&ready, source, &path)
            .map_err(|error| Problem::Disk { reason: error.to_string() })?;
        let bad = |error: slicer_package::PackageError| Problem::Disk { reason: error.to_string() };
        let mut package = Package::read(&path).map_err(bad)?;
        let compatibility = saved.compatibility.ok_or_else(|| Problem::BadResult { reason: "nothing was written".into() })?;
        let expected: Vec<u8> = (1..=self.tools.len() as u8).collect();
        let written: Vec<u8> = compatibility.plates.iter().flat_map(|plate| &plate.palette).map(|number| number.0).collect();
        if compatibility.plates.len() != 1 || written != expected {
            return Err(Problem::BadResult { reason: format!("colors were numbered {written:?}") });
        }
        self.only_this_plate(&mut package)?;
        self.settings(&mut package)?;
        self.has_piece_settings(&package)?;
        self.neutral(&mut package)?;
        self.only_approved_codes(&mut package)?;
        package.write(&path).map_err(bad)?;
        let wanted = source.map_or(0, |source| source.pauses(&self.document.plates[0]));
        let found = pauses(&path)?.len();
        if wanted != found {
            return Err(Problem::BadResult { reason: format!("{found} pauses instead of {wanted} were prepared") });
        }
        Ok(path)
    }

    fn filament_code(&self, tool: usize) -> String {
        let material = self.tools[tool].material.as_str();
        let name = self.names.filaments.get(tool).map_or("", String::as_str);
        let name = name.split_once('@').map_or(name, |(name, _)| name).trim();
        if self.family == Family::Anycubic {
            return format!("GF{}", name.strip_prefix("Anycubic ").unwrap_or(material));
        }
        let codes: Map<String, Value> = serde_json::from_str(FILAMENT_CODES).unwrap_or_default();
        let code = codes.get(name).or_else(|| codes.get(&format!("Generic {material}"))).or_else(|| codes.get("Generic PLA"));
        code.and_then(Value::as_str).unwrap_or_default().to_owned()
    }

    pub fn with_real_names(&self, text: &str) -> String {
        let names = self.object_names.iter().enumerate().rev();
        names.fold(text.to_owned(), |text, (number, name)| text.replace(&format!("piece_{}", number + 1), name))
    }

    fn hottest(&self, materials: &[Material]) -> [f64; 2] {
        let palette = &self.document.plates[0].settings.palette;
        let bed = |slot: &PaletteSlot| {
            let profile = self.document.profiles.get(&slot.filament.profile).into_iter().flat_map(|profile| profile.values.keys());
            let keys = profile.chain(slot.filament.changes.keys()).filter(|key| key.ends_with("plate_temp") || key.ends_with("plate_temp_initial_layer"));
            keys.filter_map(|key| effective(&self.document, &slot.filament, key)?.trim().parse::<f64>().ok()).fold(0.0, f64::max)
        };
        let beds = palette.iter().map(bed).fold(0.0, f64::max);
        let nozzle = materials.iter().map(|material| material.range.map_or(self.safety.nozzle, |[_, high]| high)).fold(0.0, f64::max);
        let approved = self.own_commands.iter().filter(|command| command.is_approved()).map(|command| hottest(&command.code));
        let [nozzle, beds] = approved.chain([self.safety.official]).fold([nozzle, beds], |all, own| [all[0].max(own[0]), all[1].max(own[1])]);
        [nozzle.min(self.safety.nozzle), if beds > 0.0 { beds.min(self.safety.bed) } else { self.safety.bed }]
    }

    pub fn promise(&self, sliced: &Sliced, pauses: usize) -> Promise {
        let palette = &self.document.plates[0].settings.palette;
        let materials = self.tools.iter().zip(palette).map(|(tool, slot)| {
            let limit = |key: &str| effective(&self.document, &slot.filament, key)?.trim().parse::<f64>().ok().filter(|limit| *limit > 0.0);
            let range = limit("nozzle_temperature_range_low").zip(limit("nozzle_temperature_range_high")).map(|(low, high)| [low, high]);
            Material { name: tool.material.clone(), range }
        });
        let materials: Vec<Material> = materials.collect();
        let [hottest_nozzle, hottest_bed] = self.hottest(&materials);
        let colors: BTreeSet<u8> = sliced.colors_by_layer.iter().flatten().copied().collect();
        Promise {
            family: self.family,
            layers: sliced.layers.len(),
            pauses,
            colors: colors.into_iter().collect(),
            materials,
            purge: self.shown_purge(),
            shown: self.colors.clone(),
            multiplier: self.multiplier,
            hottest_nozzle,
            hottest_bed,
            area: self.safety.area,
        }
    }

    pub fn shown(&self) -> &ShownColors {
        &self.colors
    }

    fn shown_purge(&self) -> Vec<Vec<f64>> {
        let shown = |from: usize, to: usize| self.colors.purge.get(from)?.get(to).copied().flatten();
        let row = |(from, row): (usize, &Vec<f64>)| row.iter().enumerate().map(|(to, own)| shown(from, to).unwrap_or(*own)).collect();
        self.purge.iter().enumerate().map(row).collect()
    }

    pub fn meshes(&self) -> impl Iterator<Item = &Mesh> {
        let parts = self.document.objects.values().flat_map(|object| &object.parts);
        parts.filter(|part| part.kind == PartKind::Normal).map(|part| &*part.mesh)
    }

    pub fn public_settings(&self) -> BTreeMap<String, String> {
        let settings = &self.document.plates[0].settings;
        let mut found = BTreeMap::new();
        for used in [&settings.process, &settings.printer] {
            let profile = self.document.profiles.get(&used.profile).map(|profile| &profile.values);
            let mut values = profile.cloned().unwrap_or_default();
            values.extend(used.changes.clone());
            for (key, value) in public_settings(&values) {
                let text = match value {
                    SettingValue::One(text) => text,
                    SettingValue::Many(texts) => texts.join(","),
                };
                if !is_gcode(&key) && !key.contains("notes") && !key.ends_with("_id") && text.len() <= LONGEST_SETTING {
                    found.insert(key, text);
                }
            }
        }
        found
    }

    fn only_this_plate(&self, package: &mut Package) -> Result<(), Problem> {
        let bad = |error: slicer_package::PackageError| Problem::Disk { reason: error.to_string() };
        let model = package.bytes(MODEL).map_err(bad)?;
        let model = String::from_utf8_lossy(&model);
        let is_kept = |entry: &str| {
            matches!(entry, CONTENT_TYPES | RELATIONS | MODEL | MODEL_RELATIONS | CONFIG | PROJECT)
                || ATTACHED.contains(&entry)
                || entry.starts_with("3D/Objects/") && model.contains(&format!("\"/{}\"", entry.replace('&', "&amp;")))
        };
        let dropped: Vec<String> = package.entries().filter(|entry| !is_kept(entry)).map(str::to_owned).collect();
        dropped.iter().for_each(|entry| package.remove(entry));
        package.set(RELATIONS, ROOT_RELATIONS.as_bytes().to_vec());
        if package.contains(MODEL_RELATIONS) {
            let relations = package.bytes(MODEL_RELATIONS).map_err(bad)?;
            let relations = String::from_utf8_lossy(&relations).into_owned();
            let is_missing = |piece: &str| dropped.iter().any(|entry| piece.contains(&format!("\"/{entry}\"")));
            let kept: String = relations.split_inclusive('>').filter(|piece| !is_missing(piece)).collect();
            package.set(MODEL_RELATIONS, kept.into_bytes());
        }
        Ok(())
    }

    fn only_approved_codes(&self, package: &mut Package) -> Result<(), Problem> {
        if !package.contains(LAYER_CHANGES) {
            return Ok(());
        }
        let bytes = package.bytes(LAYER_CHANGES).map_err(|error| Problem::Disk { reason: error.to_string() })?;
        let may_stay = |code: &LayerCode| {
            self.own_commands.iter().any(|own| own.setting == LAYER_CODE && own.code == code.code && own.is_approved())
        };
        let kept = without_layer_codes(&bytes, &may_stay).map_err(|reason| Problem::BadResult { reason })?;
        package.set(LAYER_CHANGES, kept);
        Ok(())
    }

    fn has_piece_settings(&self, package: &Package) -> Result<(), Problem> {
        let wanted = piece_settings(&self.document);
        let bytes = package.bytes(CONFIG).map_err(|error| Problem::Disk { reason: error.to_string() })?;
        let config = String::from_utf8_lossy(&bytes);
        if wanted.iter().all(|((key, value), count)| config.matches(&format!("key=\"{key}\" value=\"{value}\"")).count() >= *count) {
            return Ok(());
        }
        let loaded = slicer_threemf::load(package.clone()).map_err(|error| Problem::BadResult { reason: error.to_string() })?;
        let found = piece_settings(&loaded.document);
        match wanted.into_iter().find(|(own, count)| found.get(own).is_none_or(|found| found < count)) {
            Some(((key, value), _)) => Err(Problem::BadResult { reason: format!("a setting of a piece was lost: {key} = {value}") }),
            None => Ok(()),
        }
    }

    fn neutral(&self, package: &mut Package) -> Result<(), Problem> {
        let text = |package: &Package, entry: &str| {
            let bytes = package.bytes(entry).map_err(|error| Problem::Disk { reason: error.to_string() })?;
            String::from_utf8(bytes).map_err(|_| Problem::BadResult { reason: format!("{entry} is not text") })
        };
        let mut number = FIRST_IDENTIFIER;
        let config = text(package, CONFIG)?;
        let config: String = config
            .split_inclusive('\n')
            .filter(|line| !line.contains("key=\"module\""))
            .map(|line| match line.split_once("key=\"identify_id\" value=\"") {
                Some((start, rest)) => {
                    number += 1;
                    let end = rest.find('"').map_or("\"/>\n", |end| &rest[end..]);
                    format!("{start}key=\"identify_id\" value=\"{number}{end}")
                }
                None => line.to_owned(),
            })
            .collect();
        let config = match &self.first_layer {
            Some(order) => {
                let own = config.lines().filter(|line| !line.contains(FIRST_LAYER_ORDER)).map(|line| format!("{line}\n")).collect::<String>();
                own.replacen("<plate>\n", &format!("<plate>\n    <metadata key=\"{FIRST_LAYER_ORDER}\" value=\"{order}\"/>\n"), 1)
            }
            None => config,
        };
        package.set(CONFIG, config.into_bytes());
        let model = text(package, MODEL)?;
        let model = without_private_facts(&model);
        package.set(MODEL, model.into_bytes());
        Ok(())
    }

    fn settings(&self, package: &mut Package) -> Result<(), Problem> {
        let bytes = package.bytes(PROJECT).map_err(|error| Problem::Disk { reason: error.to_string() })?;
        let mut values: Map<String, Value> = serde_json::from_slice(&bytes)
            .map_err(|error| Problem::BadResult { reason: format!("settings: {error}") })?;
        let count = self.tools.len();
        let identifiers: Vec<String> = (0..count)
            .map(|tool| {
                let known = values.get("filament_ids").and_then(|known| known.get(tool)?.as_str());
                known.filter(|known| !known.is_empty()).map_or_else(|| self.filament_code(tool), str::to_owned)
            })
            .collect();
        values.insert("filament_ids".into(), identifiers.into());
        values.insert("post_process".into(), Value::Array(Vec::new()));
        values.insert("filament_map".into(), vec!["1"; count].into());
        let purge = &self.document.plates[0].settings.purge;
        for (key, is_on) in [
            ("flush_into_infill", purge.into_infill),
            ("flush_into_objects", purge.into_objects),
            ("flush_into_support", purge.into_support),
        ] {
            values.insert(key.into(), if is_on { "1" } else { "0" }.into());
        }
        let multiplier = purge.multiplier.clone();
        if self.family == Family::Anycubic {
            values.insert("printer_flush_multiplier".into(), multiplier.clone().into());
        }
        values.insert("flush_multiplier".into(), vec![multiplier].into());
        let plate = &self.document.plates[0];
        for key in NOZZLE_TEMPERATURES.iter().filter(|_| self.family == Family::Anycubic) {
            for own in NOZZLE_MATERIALS.map(|material| format!("{key}{material}")) {
                let Some(Value::Array(cells)) = values.get_mut(&own) else { continue };
                for (cell, slot) in cells.iter_mut().zip(&plate.settings.palette) {
                    let changes = &slot.filament.changes;
                    if let Some(value) = changes.get(*key).filter(|_| !changes.contains_key(&own)) {
                        *cell = first(value).into();
                    }
                }
            }
        }
        for key in ROLL_REFERENCES {
            if let Some(value) = effective(&self.document, &plate.settings.process, key) {
                values.insert(key.into(), value.into());
            }
        }
        if self.family == Family::Bambu && values.get("brim_type").and_then(Value::as_str) == Some("painted") {
            values.insert("brim_type".into(), "brim_ears".into());
        }
        let bytes = serde_json::to_vec_pretty(&values).map_err(|error| Problem::BadResult { reason: error.to_string() })?;
        package.set(PROJECT, bytes);
        Ok(())
    }
}

fn without_private_facts(model: &str) -> String {
    let is_known = |element: &str| MODEL_FACTS.iter().any(|name| element.contains(&format!("name=\"{name}\"")));
    let mut kept = String::with_capacity(model.len());
    let mut rest = model;
    while let Some(start) = rest.find("<metadata ") {
        let (before, element) = rest.split_at(start);
        let Some(head) = element.find('>').map(|end| end + 1) else { break };
        let end = if element[..head].ends_with("/>") { Some(head) } else { element.find("</metadata>").map(|end| end + "</metadata>".len()) };
        let Some(end) = end else { break };
        let (element, after) = element.split_at(end);
        if is_known(&element[..head]) {
            kept.push_str(before);
            kept.push_str(element);
            rest = after;
        } else {
            kept.push_str(before.trim_end_matches([' ', '\t']));
            rest = after.strip_prefix("\r\n").or(after.strip_prefix('\n')).unwrap_or(after);
        }
    }
    kept + rest
}

fn check_pieces(document: &Document, plate: &Plate, machine: &Machine) -> Result<Vec<Piece>, Problem> {
    let bed = machine.bed.map(f64::from);
    let (mut pieces, mut outside) = (Vec::new(), Vec::new());
    for Placement { id, object, transform, .. } in &plate.placements {
        let Some(object) = document.objects.get(object) else { return Err(Problem::BrokenMesh { piece: object.0.clone() }) };
        if is_broken(object) {
            return Err(Problem::BrokenMesh { piece: object.name.clone() });
        }
        let Some((low, high)) = limits_of(object, transform) else {
            return Err(Problem::BrokenMesh { piece: object.name.clone() });
        };
        let fits = (0..2).all(|axis| low[axis] >= -EDGE_TOLERANCE && high[axis] <= bed[axis] + EDGE_TOLERANCE);
        if !fits || high[2] > bed[2] + EDGE_TOLERANCE {
            outside.push(object.name.clone());
        }
        let first_copy = plate.placements.iter().position(|placement| placement.object == object.id).unwrap_or(pieces.len());
        pieces.push(Piece { placement: id.clone(), name: object.name.clone(), first_copy, low, high });
    }
    if outside.is_empty() { Ok(pieces) } else { Err(Problem::OutsidePlate { pieces: outside }) }
}

#[derive(Clone, Copy, Debug)]
struct Roll {
    slot: usize,
    color: Color,
    is_used: bool,
}

fn rolls(document: &Document, plate: &Plate, places: usize, used: &BTreeSet<usize>) -> Vec<Roll> {
    let placed: Vec<Option<usize>> = roll_places(document, plate, places).into_iter().map(|slot| slot.map(|slot| usize::from(slot.0))).collect();
    let is_used = |slot: &Option<usize>| slot.is_some_and(|slot| used.contains(&slot));
    let count = placed.iter().rposition(is_used).map_or(0, |last| last + 1);
    let Some(like) = placed.iter().copied().find(is_used).flatten() else { return Vec::new() };
    let color = |slot: usize| plate.settings.palette[slot].color;
    let roll = |own: &Option<usize>| match own {
        Some(slot) if used.contains(slot) => Roll { slot: *slot, color: color(*slot), is_used: true },
        other => Roll { slot: like, color: other.map_or(EMPTY_PLACE, color), is_used: false },
    };
    placed[..count].iter().map(roll).collect()
}

fn first_layer_order(low: &BTreeSet<usize>, rolls: &[Roll]) -> Option<String> {
    let is_low = |roll: &Roll| roll.is_used && low.contains(&roll.slot);
    let (first, others) = rolls.split_first()?;
    if !is_low(first) || !others.iter().any(is_low) {
        return None;
    }
    let numbers = |wanted: bool| (2..).zip(others).filter(move |(_, roll)| is_low(roll) == wanted).map(|(number, _)| number);
    let order = numbers(true).chain([1]).chain(numbers(false));
    Some(order.map(|number: usize| number.to_string()).collect::<Vec<_>>().join(" "))
}

fn tools(document: &Document, plate: &Plate, rolls: &[Roll]) -> Vec<Tool> {
    rolls
        .iter()
        .map(|roll| {
            let own = &plate.settings.palette[roll.slot];
            Tool {
                slot: SlotIndex(roll.slot as u8),
                color: roll.color,
                material: effective(document, &own.filament, "filament_type").unwrap_or("PLA").to_owned(),
                name: own.name.clone(),
                feeder_place: own.feeder_place,
                is_used: roll.is_used,
            }
        })
        .collect()
}

fn asked(document: &Document, plate: &Plate, usual: &Settings) -> Vec<Asked> {
    let is_plain = |key: &str| !is_gcode(key) && !ROLL_REFERENCES.contains(&key) && key != TABLE_BY_COLOR;
    let is_usual = |key: &str, value: &SettingValue| usual.get(key).is_some_and(|usual| first(usual) == first(value));
    let changed = |used: &ProfileUse| {
        let base = document.profiles.get(&used.profile).map(|profile| profile.values.clone()).unwrap_or_default();
        let changes = used.changes.clone().into_iter();
        changes.filter(move |(key, value)| is_plain(key) && !is_usual(key, value) && base.get(key).map(first) != Some(first(value)) && first(value) != "nil")
    };
    let of_plate = changed(&plate.settings.process).map(|(key, value)| Asked::OfPlate { value: first(&value).to_owned(), key });
    let mut found: Vec<Asked> = of_plate.collect();
    for (tool, slot) in plate.settings.palette.iter().enumerate() {
        let numbers = changed(&slot.filament).filter_map(|(key, value)| Some((key, first(&value).trim().parse().ok()?)));
        found.extend(numbers.map(|(key, value)| Asked::OfColor { key, tool, value }));
    }
    let here: BTreeSet<&ObjectId> = plate.placements.iter().map(|placement| &placement.object).collect();
    let objects = here.into_iter().filter_map(|id| document.objects.get(id));
    let own = objects.flat_map(|object| std::iter::once(&object.overrides).chain(object.parts.iter().map(|part| &part.overrides)));
    let keys: BTreeSet<&String> = own.flatten().filter(|(key, value)| is_plain(key) && !is_usual(key, value)).map(|(key, _)| key).collect();
    found.extend(keys.into_iter().map(|key| Asked::OfPiece { key: key.clone() }));
    found
}

fn names(document: &Document, plate: &Plate) -> Names {
    let name = |used: &ProfileUse| document.profiles.get(&used.profile).map(|profile| profile.name.clone()).unwrap_or_default();
    Names {
        printer: name(&plate.settings.printer),
        process: name(&plate.settings.process),
        filaments: plate.settings.palette.iter().map(|slot| name(&slot.filament)).collect(),
    }
}

fn arrange_palette(document: &Document, plate: &mut Plate, rolls: &[Roll]) -> Result<(), Problem> {
    let new_slot = |slot: usize| rolls.iter().position(|roll| roll.is_used && roll.slot == slot);
    let settings = &mut plate.settings;
    let before = settings.palette.len();
    let mut volumes = Vec::new();
    for (from_place, from) in rolls.iter().enumerate() {
        let mut row = Vec::new();
        for (to_place, to) in rolls.iter().enumerate() {
            let cell = settings.purge.volumes.get(from.slot).and_then(|row| row.get(to.slot)).map_or("", |cell| cell.trim());
            if from.slot != to.slot && cell.parse::<f64>().ok().filter(|volume| volume.is_finite() && *volume >= 0.0).is_none() {
                return Err(Problem::BlankPurge { from: from_place, to: to_place });
            }
            row.push(if from.slot == to.slot { "0".to_owned() } else { cell.to_owned() });
        }
        volumes.push(row);
    }
    settings.purge.volumes = volumes;
    for key in ROLL_REFERENCES {
        let Some(value) = slicer_project::effective(document, &settings.process, key).cloned() else { continue };
        let is_normally_one = REPLACED_BY_PIECE.contains(&key);
        let slot = referred_slot(&value).filter(|slot| !is_normally_one || *slot > 0);
        let number = slot.and_then(new_slot).map_or(usize::from(is_normally_one), |slot| slot + 1).to_string();
        if first(&value).trim() != number {
            change(&mut settings.process, key, Some(&value), &number);
        }
    }
    if let Some(SettingValue::Many(table)) = settings.process.changes.get(TABLE_BY_COLOR)
        && table.len() == before * before
    {
        let cells = rolls.iter().flat_map(|from| rolls.iter().map(move |to| table[from.slot * before + to.slot].clone())).collect();
        settings.process.changes.insert(TABLE_BY_COLOR.into(), SettingValue::Many(cells));
    }
    settings.palette = rolls.iter().map(|roll| PaletteSlot { color: roll.color, ..settings.palette[roll.slot].clone() }).collect();
    let move_slot = |slot: &SlotIndex| new_slot(usize::from(slot.0)).map(|slot| SlotIndex(slot as u8));
    for placement in &mut plate.placements {
        let map: BTreeMap<ColorId, SlotIndex> =
            placement.color_map.iter().filter_map(|(color, slot)| Some((*color, move_slot(slot)?))).collect();
        placement.color_map = map;
    }
    plate.reserved_slots = plate.reserved_slots.iter().filter_map(move_slot).collect();
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use slicer_model::{ColorId, DocumentId, Mesh, Object, ObjectId, Part, PartId, PartKind, Placement, PlacementId, Transform};

    use super::{cut_at_the_bed, limits_of, without_private_facts};

    #[test]
    fn what_is_under_the_bed_is_cut_off_and_nothing_else_moves() {
        let corner = |index: u32| [0, 1, 2].map(|axis| if index >> axis & 1 == 1 { 5.0 } else { -5.0 });
        let triangles = vec![[0, 2, 1], [1, 2, 3], [4, 5, 6], [5, 7, 6], [0, 1, 4], [1, 5, 4], [2, 6, 3], [3, 6, 7], [0, 4, 2], [2, 4, 6], [1, 3, 5], [3, 7, 5]];
        let mesh = Mesh { vertices: (0..8).map(corner).collect(), triangles };
        let part = Part { id: PartId("t".into()), name: String::new(), kind: PartKind::Normal, mesh: Arc::new(mesh), paint: Arc::default(), transform: Transform::IDENTITY, color: None, overrides: BTreeMap::new(), source: None };
        let object = Object { id: ObjectId("o".into()), name: String::new(), color: ColorId(1), parts: vec![part], overrides: BTreeMap::new(), reserved_colors: Default::default(), source: None };
        let place = |number: usize, height: f64| {
            let mut transform = Transform::IDENTITY;
            transform.0[11] = height;
            Placement { id: PlacementId(format!("s{number}")), object: object.id.clone(), transform, printable: true, color_map: BTreeMap::new() }
        };
        let heights = [(4.93, 0.0), (5.0, 0.0), (4.999_999_9, 0.0), (3.0, 0.0), (3.0, 0.0), (5.3, 0.3)];
        let mut document = slicer_model::Document { id: DocumentId("d".into()), objects: [(object.id.clone(), object.clone())].into(), profiles: BTreeMap::new(), plates: Vec::new(), unplaced: Vec::new(), detached: Vec::new(), shelf: Vec::new(), units: BTreeMap::new() };
        document.plates.push(plate(place(0, 0.0)));
        document.plates[0].placements = heights.iter().enumerate().map(|(number, (height, _))| place(number, *height)).collect();
        let ready = cut_at_the_bed(document.clone());
        assert_eq!(ready.objects.len(), 3);
        for ((before, after), (height, wanted)) in document.plates[0].placements.iter().zip(&ready.plates[0].placements).zip(heights) {
            assert_eq!(before.transform, after.transform);
            let (low, high) = limits_of(&ready.objects[&after.object], &after.transform).expect("a shape");
            assert!((low[2] - wanted).abs() < 1e-5 && (high[2] - height - 5.0).abs() < 1e-5, "{height}: {low:?} {high:?}");
        }
    }

    fn plate(placement: Placement) -> slicer_model::Plate {
        let used = || slicer_model::ProfileUse { profile: slicer_model::ProfileId("p".into()), changes: BTreeMap::new() };
        slicer_model::Plate {
            id: slicer_model::PlateId("p".into()),
            label: String::new(),
            machine: None,
            settings: slicer_model::PlateSettings { printer: used(), process: used(), plate_type: String::new(), palette: Vec::new(), purge: slicer_model::Purge { multiplier: "1".into(), volumes: Vec::new(), into_infill: false, into_objects: false, into_support: false } },
            reserved_slots: Default::default(),
            copied_from: Vec::new(),
            accepted: Vec::new(),
            placements: vec![placement],
        }
    }

    #[test]
    fn private_facts_go_and_the_document_stays_whole() {
        let head = "<model>\n <metadata name=\"Application\">Bambu</metadata>\n";
        let text = format!("{head} <metadata name=\"Title\">two\nlines</metadata>\n <metadata name=\"Designer\"/>\n <build/>\n<metadata name=\"Text\">last</metadata></model>");
        assert_eq!(without_private_facts(&text), format!("{head} <build/>\n</model>"));
        assert_eq!(without_private_facts("<model><metadata name=\"x\">"), "<model><metadata name=\"x\">");
    }
}
