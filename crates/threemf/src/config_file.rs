use std::collections::BTreeMap;

use slicer_model::{PartKind, SettingValue, Settings};

use crate::keys;
use crate::xml::{Element, Tree};

#[derive(Debug, Default)]
pub struct ConfigFile {
    pub objects: BTreeMap<u32, ConfigObject>,
    pub plates: Vec<FilePlate>,
}

#[derive(Clone, Debug, Default)]
pub struct ConfigObject {
    pub metadata: Vec<(String, String)>,
    pub parts: Vec<ConfigPart>,
}

#[derive(Clone, Debug)]
pub struct ConfigPart {
    pub id: Option<u32>,
    pub kind: PartKind,
    pub triangles: Option<(usize, usize)>,
    pub metadata: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FilePlate {
    pub number: Option<u32>,
    pub label: String,
    pub metadata: Vec<(String, String)>,
    pub instances: Vec<FileInstance>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileInstance {
    pub object: u32,
    pub instance: usize,
    pub identify: Option<u32>,
}

pub fn value<'a>(metadata: &'a [(String, String)], key: &str) -> Option<&'a str> {
    metadata.iter().find(|(found, _)| found == key).map(|(_, value)| value.as_str())
}

pub fn part_kind(text: &str) -> PartKind {
    match text {
        "" | "normal_part" | "ModelPart" => PartKind::Normal,
        "negative_part" | "NegativeVolume" => PartKind::Negative,
        "modifier_part" | "ParameterModifier" => PartKind::Modifier,
        "support_blocker" | "SupportBlocker" => PartKind::SupportBlocker,
        "support_enforcer" | "SupportEnforcer" => PartKind::SupportEnforcer,
        other => PartKind::Unknown(other.to_string()),
    }
}

pub fn part_kind_text(kind: &PartKind) -> &str {
    match kind {
        PartKind::Normal => "normal_part",
        PartKind::Negative => "negative_part",
        PartKind::Modifier => "modifier_part",
        PartKind::SupportBlocker => "support_blocker",
        PartKind::SupportEnforcer => "support_enforcer",
        PartKind::Unknown(text) => text,
    }
}

pub fn piece_settings(metadata: &[(String, String)]) -> Settings {
    metadata
        .iter()
        .filter(|(key, _)| keys::is_piece_setting(key))
        .map(|(key, value)| (key.clone(), SettingValue::One(value.clone())))
        .collect()
}

const NOT_A_PLATE_SETTING: [&str; 10] = [
    "plater_id",
    "plater_name",
    "gcode_file",
    "thumbnail_file",
    "thumbnail_no_light_file",
    "top_file",
    "pick_file",
    "pattern_file",
    "pattern_bbox_file",
    "index",
];

pub fn plate_settings(metadata: &[(String, String)]) -> Settings {
    metadata
        .iter()
        .filter(|(key, _)| !NOT_A_PLATE_SETTING.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), SettingValue::One(value.clone())))
        .collect()
}

pub fn read_plate(element: &Element) -> FilePlate {
    let metadata: Vec<_> = element.metadata().collect();
    let instances = element
        .elements()
        .filter(|child| child.is("model_instance"))
        .filter_map(|child| {
            let number = |key| child.metadata_value(key).and_then(|text| text.trim().parse::<u32>().ok());
            Some(FileInstance {
                object: number("object_id")?,
                instance: number("instance_id")? as usize,
                identify: number("identify_id"),
            })
        })
        .collect();
    FilePlate {
        number: value(&metadata, "plater_id").and_then(|text| text.trim().parse().ok()),
        label: value(&metadata, "plater_name").unwrap_or_default().to_string(),
        metadata,
        instances,
    }
}

impl ConfigFile {
    pub fn parse(data: &[u8]) -> Result<Self, String> {
        let tree = Tree::parse(data, &[])?;
        let root = tree.root().filter(|root| root.is("config")).ok_or("the root element is not a configuration")?;
        Ok(Self::read(root))
    }

    pub fn read(root: &Element) -> Self {
        let mut file = Self::default();
        for element in root.elements() {
            if element.is("plate") {
                file.plates.push(read_plate(element));
            } else if element.is("object")
                && let Some(identifier) = element.number("id")
            {
                file.objects.entry(identifier).or_insert_with(|| read_object(element));
            }
        }
        file.plates.sort_by_key(|plate| plate.number.unwrap_or(u32::MAX));
        file
    }
}

pub fn read_object(element: &Element) -> ConfigObject {
    let parts = element
        .elements()
        .filter(|child| child.is("part") || child.is("volume"))
        .map(|child| {
            let metadata: Vec<_> = child.metadata().collect();
            let kind = child
                .attribute("subtype")
                .or_else(|| value(&metadata, "volume_type").map(str::to_string))
                .or_else(|| value(&metadata, "part_type").map(str::to_string))
                .unwrap_or_default();
            let triangles = child.number("firstid").zip(child.number("lastid"));
            ConfigPart {
                id: child.number("id"),
                kind: part_kind(&kind),
                triangles: triangles.map(|(first, last)| (first as usize, last as usize)),
                metadata,
            }
        })
        .collect();
    ConfigObject { metadata: element.metadata().collect(), parts }
}

#[derive(Debug, Default, PartialEq)]
pub struct Attached {
    pub range_filaments: BTreeMap<usize, Vec<u8>>,
    pub change_filaments: BTreeMap<u32, Vec<u8>>,
}

pub fn is_tool_change(layer: &Element) -> bool {
    match layer.attribute("type") {
        Some(kind) => kind.trim() == "2",
        None => layer.attribute("gcode").as_deref() == Some("tool_change"),
    }
}

pub fn has_own_order(config: &[u8], number: u32) -> bool {
    let Ok(config) = ConfigFile::parse(config) else { return false };
    let plates = config.plates.iter().enumerate();
    let mut own = plates.filter(|(position, plate)| plate.number.unwrap_or(*position as u32 + 1) == number);
    own.any(|(_, plate)| plate.metadata.iter().any(|(key, _)| key.ends_with("_print_sequence")))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayerCode {
    pub height: String,
    pub code: String,
}

fn code_of(layer: &Element) -> Option<LayerCode> {
    let kind = layer.attribute("type").unwrap_or_default();
    let extra = layer.attribute("extra").unwrap_or_default();
    let is_ordinary = match kind.trim() {
        "0" | "1" | "2" | "3" => !extra.contains(['\n', '\r']),
        "" => is_tool_change(layer),
        _ => false,
    };
    let code = Some(extra).filter(|extra| !extra.is_empty()).or_else(|| layer.attribute("gcode")).unwrap_or_default();
    let height = layer.attribute("top_z").unwrap_or_default();
    (layer.is("layer") && !is_ordinary).then_some(LayerCode { height, code })
}

fn is_plate(element: &Element, number: u32) -> bool {
    element.is("plate") && element.child("plate_info").and_then(|info| info.number("id")) == Some(number)
}

pub fn layer_codes(changes: &[u8], number: u32) -> Vec<LayerCode> {
    let Ok(tree) = Tree::parse(changes, &[]) else { return Vec::new() };
    let Some(root) = tree.root() else { return Vec::new() };
    let own = root.elements().filter(|element| is_plate(element, number)).chain(Some(root).filter(|_| number == 1));
    own.flat_map(Element::elements).filter_map(code_of).collect()
}

pub fn without_layer_codes(changes: &[u8], may_stay: &dyn Fn(&LayerCode) -> bool) -> Result<Vec<u8>, String> {
    let mut tree = Tree::parse(changes, &[])?;
    let is_kept = |layer: &Element| code_of(layer).is_none_or(|code| may_stay(&code));
    if let Some(root) = tree.root_mut() {
        root.retain(is_kept);
        root.elements_mut().for_each(|plate| plate.retain(is_kept));
    }
    Ok(tree.bytes())
}

pub fn pauses(changes: &[u8], number: u32) -> usize {
    let Ok(tree) = Tree::parse(changes, &[]) else { return 0 };
    let count = |parent: &Element| {
        parent.elements().filter(|layer| layer.is("layer") && layer.attribute("type").is_some_and(|kind| kind.trim() == "1")).count()
    };
    let root = tree.root();
    let plates: usize = root.into_iter().flat_map(Element::elements).filter(|plate| is_plate(plate, number)).map(count).sum();
    plates + root.filter(|_| number == 1).map_or(0, count)
}

impl Attached {
    pub fn read_ranges(&mut self, data: &[u8]) -> Result<(), String> {
        let tree = Tree::parse(data, &[])?;
        for object in tree.root().into_iter().flat_map(Element::elements).filter(|object| object.is("object")) {
            let Some(index) = object.number("id") else { continue };
            for option in object.elements().flat_map(Element::elements).filter(|option| option.is("option")) {
                if option.attribute("opt_key").is_some_and(|key| key == "extruder" || keys::is_reference(&key))
                    && let Some(filament) = option.text().trim().parse().ok().filter(|filament| *filament > 0)
                {
                    self.range_filaments.entry(index as usize).or_default().push(filament);
                }
            }
        }
        Ok(())
    }

    pub fn read_changes(&mut self, data: &[u8]) -> Result<(), String> {
        let tree = Tree::parse(data, &[])?;
        let Some(root) = tree.root() else { return Ok(()) };
        let mut add = |plate: u32, parent: &Element| {
            for layer in parent.elements().filter(|layer| layer.is("layer") && is_tool_change(layer)) {
                if let Some(filament) = layer.number("extruder").and_then(|number| u8::try_from(number).ok())
                    && filament > 0
                {
                    self.change_filaments.entry(plate).or_default().push(filament);
                }
            }
        };
        add(1, root);
        for plate in root.elements().filter(|plate| plate.is("plate")) {
            if let Some(number) = plate.child("plate_info").and_then(|info| info.number("id")) {
                add(number, plate);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plates_objects_and_attached_files_are_read() {
        let file = ConfigFile::parse(
            br#"<config><object id="2"><metadata key="name" value="a"/><metadata face_count="3"/>
            <part id="1" subtype="support_blocker"><metadata key="wall_loops" value="3"/><metadata key="matrix" value="1"/></part>
            </object><plate><metadata key="plater_id" value="2"/></plate><plate><metadata key="plater_id" value="1"/>
            <metadata key="plater_name" value="x &amp; y"/><metadata key="bed_type" value="b"/><model_instance>
            <metadata key="object_id" value="2"/><metadata key="instance_id" value="0"/></model_instance></plate></config>"#,
        )
        .unwrap();
        assert_eq!(file.plates[0].label, "x & y");
        assert_eq!(file.plates[0].instances, [FileInstance { object: 2, instance: 0, identify: None }]);
        assert_eq!(plate_settings(&file.plates[0].metadata).len(), 1);
        let part = &file.objects[&2].parts[0];
        assert_eq!((part.id, &part.kind), (Some(1), &PartKind::SupportBlocker));
        assert_eq!(piece_settings(&part.metadata).into_keys().collect::<Vec<_>>(), ["wall_loops"]);

        let mut attached = Attached::default();
        attached
            .read_ranges(br#"<objects><object id="1"><range min_z="0"><option opt_key="extruder">3</option><option opt_key="extruder">0</option></range></object></objects>"#)
            .unwrap();
        attached
            .read_changes(br#"<c><plate><plate_info id="2"/><layer type="2" extruder="4"/><layer type="1" extruder="5"/></plate></c>"#)
            .unwrap();
        attached.read_changes(br#"<c><layer gcode="tool_change" extruder="2"/><layer gcode="M600" extruder="6"/></c>"#).unwrap();
        assert_eq!(attached.range_filaments, BTreeMap::from([(1, vec![3])]));
        assert_eq!(attached.change_filaments, BTreeMap::from([(1, vec![2]), (2, vec![4])]));
    }
}
