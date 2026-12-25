use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use slicer_model::{Color, Mesh, Paint, PartPaint, Transform};

use crate::budget::{self, Budget};
use crate::settings::parse_color;
use crate::transform;
use crate::xml::{self, Token, Tokens};

#[derive(Debug, Default)]
pub struct ModelFile {
    pub unit: f64,
    pub metadata: Vec<(String, String)>,
    pub objects: Vec<FileObject>,
    pub items: Vec<FileItem>,
    pub materials: HashMap<u32, Vec<Color>>,
    pub has_triangle_materials: bool,
    pub repeated_objects: usize,
    pub identifiers: HashSet<u32>,
}

#[derive(Clone, Debug, Default)]
pub struct FileObject {
    pub id: u32,
    pub name: String,
    pub universal_identifier: Option<String>,
    pub material: Option<(u32, u32)>,
    pub mesh: Option<FileMesh>,
    pub components: Vec<FileComponent>,
}

#[derive(Clone, Debug, Default)]
pub struct FileMesh {
    pub mesh: Arc<Mesh>,
    pub paint: Arc<PartPaint>,
    pub invalid_vertices: usize,
    pub invalid_triangles: usize,
    pub has_old_paint: bool,
}

#[derive(Clone, Debug)]
pub struct FileComponent {
    pub path: Option<String>,
    pub object: u32,
    pub transform: Option<Transform>,
}

#[derive(Clone, Debug)]
pub struct FileItem {
    pub object: u32,
    pub transform: Option<Transform>,
    pub printable: bool,
}

#[derive(Default)]
struct Building {
    object: FileObject,
    mesh: Mesh,
    paint: PartPaint,
    has_mesh: bool,
    invalid_vertices: usize,
    has_old_paint: bool,
    known_paints: [usize; 4],
    paint_cost: u64,
}

pub fn unit_factor(unit: Option<&str>) -> f64 {
    match unit {
        Some("micron") => 0.001,
        Some("centimeter") => 10.0,
        Some("inch") => 25.4,
        Some("foot") => 304.8,
        Some("meter") => 1000.0,
        _ => 1.0,
    }
}

pub fn number(value: &[u8]) -> Option<u32> {
    std::str::from_utf8(value).ok()?.trim().parse().ok()
}

fn transform_attribute(tag: &[u8], unit: f64) -> Option<Transform> {
    match xml::attribute(tag, "transform") {
        None => Some(Transform::IDENTITY),
        Some(text) if text.trim().is_empty() => Some(Transform::IDENTITY),
        Some(text) => transform::parse(&text).map(|transform| transform::scale_offset(&transform, unit)),
    }
}

fn local_attribute(tag: &[u8], wanted: &str) -> Option<String> {
    xml::attributes(tag)
        .find(|attribute| xml::local(attribute.name).eq_ignore_ascii_case(wanted.as_bytes()))
        .map(|attribute| xml::unescape(attribute.value))
}

impl ModelFile {
    #[cfg(test)]
    pub fn parse(data: &[u8]) -> Result<Self, String> {
        Self::parse_within(data, &Budget::default())
    }

    pub fn parse_within(data: &[u8], budget: &Budget) -> Result<Self, String> {
        let mut file = Self { unit: 1.0, ..Self::default() };
        let mut tokens = Tokens::new(data)?;
        let mut prefix: Option<Vec<u8>> = None;
        let mut building: Option<Building> = None;
        let mut metadata: Option<(String, Vec<u8>)> = None;
        let mut material = 0;
        while let Some(token) = tokens.next()? {
            let (tag, is_open) = match token {
                Token::Open(tag) => (tag, true),
                Token::Empty(tag) => (tag, false),
                Token::Close(tag) => {
                    let name = xml::local(xml::name(tag));
                    if name == b"object" && core_name(tag, prefix.as_deref()) == Some(b"object") {
                        file.finish(building.take());
                    } else if name == b"metadata"
                        && let Some((name, text)) = metadata.take()
                    {
                        file.metadata.push((name, xml::unescape(&text)));
                    }
                    continue;
                }
                Token::Other(text) => {
                    if let Some((_, collected)) = &mut metadata {
                        collected.extend_from_slice(text);
                    }
                    continue;
                }
            };
            let Some(root_prefix) = &prefix else {
                let name = xml::name(tag);
                if xml::local(name) != b"model" {
                    return Err("the root element is not a model".into());
                }
                prefix = Some(name[..name.len() - b"model".len()].to_vec());
                file.unit = unit_factor(xml::attribute(tag, "unit").as_deref());
                continue;
            };
            let Some(name) = core_name(tag, Some(root_prefix)) else {
                if !budget.take(budget::SMALL) {
                    return Err("it needs too much memory".into());
                }
                match xml::local(xml::name(tag)) {
                    b"colorgroup" => material = xml::attribute(tag, "id").and_then(|id| id.parse().ok()).unwrap_or(0),
                    b"color" => file.add_material(material, xml::attribute(tag, "color")),
                    _ => {}
                }
                continue;
            };
            let cost = match name {
                b"vertex" => budget::VERTEX,
                b"triangle" => budget::TRIANGLE,
                b"item" => budget::ITEM,
                b"object" => budget::OBJECT,
                b"component" => budget::PART,
                _ => budget::SMALL,
            };
            if !budget.take(cost) {
                return Err("it needs too much memory".into());
            }
            match name {
                b"vertex" => {
                    if let Some(building) = &mut building {
                        building.add_vertex(tag, file.unit);
                    }
                }
                b"triangle" => {
                    if let Some(building) = &mut building {
                        file.has_triangle_materials |= building.add_triangle(tag);
                        if !budget.take(std::mem::take(&mut building.paint_cost)) {
                            return Err("it needs too much memory".into());
                        }
                    }
                }
                b"object" => {
                    let identifier = xml::attribute(tag, "id").and_then(|id| id.trim().parse().ok());
                    let number = |name| xml::attribute(tag, name).and_then(|text| text.trim().parse().ok());
                    let object = FileObject {
                        id: identifier.unwrap_or(0),
                        name: xml::attribute(tag, "name").unwrap_or_default(),
                        universal_identifier: local_attribute(tag, "uuid"),
                        material: number("pid").map(|group| (group, number("pindex").unwrap_or(0))),
                        ..FileObject::default()
                    };
                    let started = Building { object, ..Building::default() };
                    if is_open {
                        building = Some(started);
                    } else {
                        file.finish(Some(started));
                    }
                }
                b"mesh" => {
                    if let Some(building) = &mut building {
                        building.has_mesh = true;
                    }
                }
                b"component" => {
                    if let (Some(building), Some(object)) =
                        (&mut building, xml::attribute(tag, "objectid").and_then(|id| id.trim().parse().ok()))
                    {
                        building.object.components.push(FileComponent {
                            path: local_attribute(tag, "path").filter(|path| !path.is_empty()),
                            object,
                            transform: transform_attribute(tag, file.unit),
                        });
                    }
                }
                b"item" => {
                    if let Some(object) = xml::attribute(tag, "objectid").and_then(|id| id.trim().parse().ok()) {
                        file.items.push(FileItem {
                            object,
                            transform: transform_attribute(tag, file.unit),
                            printable: xml::attribute(tag, "printable").is_none_or(|text| !matches!(&*text, "0" | "false")),
                        });
                    }
                }
                b"basematerials" => {
                    material = xml::attribute(tag, "id").and_then(|id| id.parse().ok()).unwrap_or(0);
                }
                b"base" => file.add_material(material, xml::attribute(tag, "displaycolor")),
                b"metadata" if is_open && building.is_none() => {
                    metadata = Some((xml::attribute(tag, "name").unwrap_or_default(), Vec::new()));
                }
                _ => {}
            }
        }
        if prefix.is_none() {
            return Err("there is no model element".into());
        }
        Ok(file)
    }

    fn add_material(&mut self, group: u32, color: Option<String>) {
        let color = color.as_deref().and_then(parse_color).unwrap_or(crate::settings::UNKNOWN_COLOR);
        self.materials.entry(group).or_default().push(color);
    }

    fn finish(&mut self, building: Option<Building>) {
        let Some(mut building) = building else { return };
        if building.has_mesh {
            building.object.mesh = Some(building.take_mesh());
        }
        if self.identifiers.insert(building.object.id) {
            self.objects.push(building.object);
        } else {
            self.repeated_objects += 1;
        }
    }

    pub fn metadata_text(&self, name: &str) -> Option<&str> {
        self.metadata.iter().find(|(found, _)| found == name).map(|(_, text)| text.trim())
    }
}

fn core_name<'a>(tag: &'a [u8], prefix: Option<&[u8]>) -> Option<&'a [u8]> {
    let rest = xml::name(tag).strip_prefix(prefix?)?;
    (!rest.contains(&b':')).then_some(rest)
}

impl Building {
    fn add_vertex(&mut self, tag: &[u8], unit: f64) {
        let mut point = [None; 3];
        for attribute in xml::attributes(tag) {
            let axis = match attribute.name {
                b"x" => 0,
                b"y" => 1,
                b"z" => 2,
                _ => continue,
            };
            point[axis] = std::str::from_utf8(attribute.value)
                .ok()
                .and_then(|text| {
                    if unit == 1.0 {
                        text.trim().parse::<f32>().ok()
                    } else {
                        text.trim().parse::<f64>().ok().map(|value| (value * unit) as f32)
                    }
                })
                .filter(|value| value.is_finite());
        }
        if point.iter().any(Option::is_none) {
            self.invalid_vertices += 1;
        }
        self.mesh.vertices.push(point.map(|value| value.unwrap_or(0.0)));
    }

    fn add_triangle(&mut self, tag: &[u8]) -> bool {
        let index = self.mesh.triangles.len();
        let mut corners = [u32::MAX; 3];
        let mut has_material = false;
        for attribute in xml::attributes(tag) {
            match attribute.name {
                b"v1" => corners[0] = number(attribute.value).unwrap_or(u32::MAX),
                b"v2" => corners[1] = number(attribute.value).unwrap_or(u32::MAX),
                b"v3" => corners[2] = number(attribute.value).unwrap_or(u32::MAX),
                b"pid" | b"p1" => has_material = true,
                name => {
                    if let Some((kind, is_old)) = paint_kind(name)
                        && let Ok(text) = std::str::from_utf8(attribute.value)
                        && !text.is_empty()
                    {
                        self.has_old_paint |= is_old;
                        let paint = paint_mut(&mut self.paint, kind);
                        paint.set(index, text);
                        let known = &mut self.known_paints[kind as usize];
                        if paint.position(index) > *known {
                            *known = paint.position(index);
                            self.paint_cost += budget::PAINT + budget::PAINT_LETTER * text.len() as u64;
                        }
                    }
                }
            }
        }
        self.mesh.triangles.push(corners);
        has_material
    }

    fn take_mesh(&mut self) -> FileMesh {
        let mut mesh = std::mem::take(&mut self.mesh);
        let count = u32::try_from(mesh.vertices.len()).unwrap_or(u32::MAX);
        let mut invalid_triangles = 0;
        for triangle in &mut mesh.triangles {
            if triangle.iter().any(|corner| *corner >= count) {
                invalid_triangles += 1;
                *triangle = [0; 3];
            }
        }
        if count == 0 {
            mesh.triangles.clear();
        }
        mesh.vertices.shrink_to_fit();
        mesh.triangles.shrink_to_fit();
        FileMesh {
            mesh: Arc::new(mesh),
            paint: Arc::new(std::mem::take(&mut self.paint)),
            invalid_vertices: self.invalid_vertices,
            invalid_triangles,
            has_old_paint: self.has_old_paint,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaintKind {
    Color,
    Support,
    Seam,
    Fuzzy,
}

pub const PAINT_KINDS: [(PaintKind, &str); 4] = [
    (PaintKind::Support, "paint_supports"),
    (PaintKind::Seam, "paint_seam"),
    (PaintKind::Color, "paint_color"),
    (PaintKind::Fuzzy, "paint_fuzzy_skin"),
];

pub fn paint_kind(name: &[u8]) -> Option<(PaintKind, bool)> {
    match name {
        b"paint_color" => Some((PaintKind::Color, false)),
        b"paint_supports" => Some((PaintKind::Support, false)),
        b"paint_seam" => Some((PaintKind::Seam, false)),
        b"paint_fuzzy_skin" => Some((PaintKind::Fuzzy, false)),
        _ => match xml::local(name) {
            local if local.len() == name.len() => None,
            b"mmu_segmentation" => Some((PaintKind::Color, true)),
            b"custom_supports" => Some((PaintKind::Support, true)),
            b"custom_seam" => Some((PaintKind::Seam, true)),
            b"fuzzy_skin" => Some((PaintKind::Fuzzy, true)),
            _ => None,
        },
    }
}

pub fn paint_of(paint: &PartPaint, kind: PaintKind) -> &Paint {
    match kind {
        PaintKind::Color => &paint.color,
        PaintKind::Support => &paint.support,
        PaintKind::Seam => &paint.seam,
        PaintKind::Fuzzy => &paint.fuzzy,
    }
}

fn paint_mut(paint: &mut PartPaint, kind: PaintKind) -> &mut Paint {
    match kind {
        PaintKind::Color => &mut paint.color,
        PaintKind::Support => &mut paint.support,
        PaintKind::Seam => &mut paint.seam,
        PaintKind::Fuzzy => &mut paint.fuzzy,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(attributes: &str, body: &str) -> Result<ModelFile, String> {
        ModelFile::parse(format!("<?xml version=\"1.0\"?><model {attributes}>{body}</model>").as_bytes())
    }

    const MESH: &str = "<mesh><vertices><vertex x=\"1\" y=\"2\" z=\"3\"/><vertex z=\"0.5\" x='1e-3' y=\"0\" q=\"1\"/>\
        <vertex x=\"nan\" y=\"0\" z=\"0\"/></vertices><triangles><triangle v1=\"0\" v2=\"1\" v3=\"2\" paint_color=\"8\"/>\
        <triangle v1=\"0\" v2=\"1\" v3=\"9\" paint_seam=\"4\"/></triangles></mesh>";

    #[test]
    fn geometry_paint_and_units_are_read() {
        let file = model(
            "unit=\"meter\"",
            &format!(
                "<metadata name=\"Application\">A&amp;B</metadata><resources><object id=\"7\" name=\"n\" p:UUID=\"u\">{MESH}</object>\
                <object id=\"7\"/><object id=\"8\"><components><component objectid=\"7\" p:path=\"/3D/a.model\"/></components></object>\
                </resources><build><item objectid=\"8\" transform=\"1 0 0 0 1 0 0 0 1 0.1 0 0\" printable=\"0\"/></build>"
            ),
        )
        .unwrap();
        assert_eq!(file.metadata_text("Application"), Some("A&B"));
        assert_eq!((file.objects.len(), file.repeated_objects), (2, 1));
        let mesh = file.objects[0].mesh.as_ref().unwrap();
        assert_eq!(mesh.mesh.vertices, [[1000.0, 2000.0, 3000.0], [1.0, 0.0, 500.0], [0.0; 3]]);
        assert_eq!(mesh.mesh.triangles, [[0, 1, 2], [0, 0, 0]]);
        assert_eq!((mesh.invalid_vertices, mesh.invalid_triangles), (1, 1));
        assert_eq!((mesh.paint.color.get(0), mesh.paint.seam.get(1)), ("8", "4"));
        assert_eq!(file.objects[1].components[0].path.as_deref(), Some("/3D/a.model"));
        assert_eq!((file.items[0].transform.as_ref().unwrap().0[9], file.items[0].printable), (100.0, false));
    }

    #[test]
    fn a_prefixed_core_namespace_is_understood() {
        let text = "<c:model xmlns:c=\"x\"><c:resources><c:object id=\"1\"><c:mesh><c:vertices><c:vertex x=\"0\" y=\"0\" z=\"0\"/>\
            </c:vertices><s:vertices><s:vertex x=\"1\"/></s:vertices></c:mesh></c:object></c:resources></c:model>";
        let file = ModelFile::parse(text.as_bytes()).unwrap();
        assert_eq!(file.objects[0].mesh.as_ref().unwrap().mesh.vertices.len(), 1);
    }

    #[test]
    fn strange_models_do_not_panic() {
        assert!(ModelFile::parse(b"").is_err());
        assert!(ModelFile::parse(b"<config/>").is_err());
        let file = model("", "<triangle v1=\"0\"/><resources><object><mesh><triangles><triangle/></triangles></mesh></object></resources>");
        assert!(file.unwrap().objects[0].mesh.as_ref().unwrap().mesh.triangles.is_empty());
    }
}
