use std::collections::HashMap;
use std::mem::take;

use serde::Deserialize;

use crate::picture::picture;
use crate::raw::{FARTHEST, MOST_TRIANGLES, Raw, Rgb, Textured};
use crate::{ImportError, Note, Reader};

const MAGIC: &[u8] = b"glTF";
const TEXT_CHUNK: u32 = 0x4E4F_534A;
const DATA_CHUNK: u32 = 0x004E_4942;
const LONGEST_TEXT: usize = 16 << 20;
const MOST_ITEMS: usize = 100_000;
const MOST_SHOWN: usize = 100_000;
const MOST_PRIMITIVES: usize = 1_000_000;
const DEEPEST: usize = 64;
const MOST_PIXELS: usize = 1 << 27;
const UNTINTED: f64 = 0.999;
const TRIANGLES: u32 = 4;
const STRIP: u32 = 5;
const FAN: u32 = 6;
const KNOWN_NEEDS: [&str; 5] =
    ["KHR_mesh_quantization", "KHR_materials_unlit", "KHR_materials_specular", "KHR_materials_emissive_strength", "EXT_texture_webp"];

#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase")]
#[derive(Default)]
struct Scenes {
    scene: Option<usize>,
    scenes: Vec<Scene>,
    nodes: Vec<Node>,
    meshes: Vec<Shape>,
    accessors: Vec<Accessor>,
    buffer_views: Vec<View>,
    materials: Vec<Material>,
    textures: Vec<Texture>,
    images: Vec<Image>,
    extensions_required: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Scene {
    nodes: Vec<usize>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Node {
    name: Option<String>,
    mesh: Option<usize>,
    children: Vec<usize>,
    matrix: Option<[f64; 16]>,
    translation: Option<[f64; 3]>,
    rotation: Option<[f64; 4]>,
    scale: Option<[f64; 3]>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Shape {
    name: Option<String>,
    primitives: Vec<Primitive>,
}

#[derive(Deserialize)]
struct Primitive {
    attributes: HashMap<String, usize>,
    indices: Option<usize>,
    material: Option<usize>,
    mode: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Accessor {
    buffer_view: Option<usize>,
    #[serde(default)]
    byte_offset: usize,
    component_type: u32,
    #[serde(default)]
    normalized: bool,
    count: usize,
    #[serde(rename = "type")]
    kind: String,
    sparse: Option<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct View {
    #[serde(default)]
    buffer: usize,
    #[serde(default)]
    byte_offset: usize,
    byte_length: usize,
    byte_stride: Option<usize>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Material {
    pbr_metallic_roughness: Surface,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Surface {
    base_color_factor: Option<[f64; 4]>,
    base_color_texture: Option<Used>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Used {
    index: usize,
    #[serde(default)]
    tex_coord: usize,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Texture {
    source: Option<usize>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Image {
    uri: Option<String>,
    buffer_view: Option<usize>,
}

type Matrix = [[f64; 4]; 3];

const STANDING: Matrix = [[1.0, 0.0, 0.0, 0.0], [0.0, 0.0, -1.0, 0.0], [0.0, 1.0, 0.0, 0.0]];

fn joined(first: &Matrix, second: &Matrix) -> Matrix {
    std::array::from_fn(|row| {
        std::array::from_fn(|column| {
            let turned: f64 = (0..3).map(|middle| first[row][middle] * second[middle][column]).sum();
            if column == 3 { turned + first[row][3] } else { turned }
        })
    })
}

fn moved(matrix: &Matrix, [x, y, z]: [f64; 3]) -> [f64; 3] {
    matrix.map(|row| row[0] * x + row[1] * y + row[2] * z + row[3])
}

fn is_mirrored([a, b, c]: &Matrix) -> bool {
    a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0]) + a[2] * (b[0] * c[1] - b[1] * c[0]) < 0.0
}

impl Node {
    fn matrix(&self) -> Matrix {
        if let Some(columns) = &self.matrix {
            return std::array::from_fn(|row| std::array::from_fn(|column| columns[column * 4 + row]));
        }
        let [x, y, z, w] = self.rotation.unwrap_or([0.0, 0.0, 0.0, 1.0]);
        let turn = [
            [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - z * w), 2.0 * (x * z + y * w)],
            [2.0 * (x * y + z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - x * w)],
            [2.0 * (x * z - y * w), 2.0 * (y * z + x * w), 1.0 - 2.0 * (x * x + y * y)],
        ];
        let (scale, place) = (self.scale.unwrap_or([1.0; 3]), self.translation.unwrap_or_default());
        std::array::from_fn(|row| [turn[row][0] * scale[0], turn[row][1] * scale[1], turn[row][2] * scale[2], place[row]])
    }
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    bytes.get(at..at.checked_add(4)?)?.try_into().ok().map(u32::from_le_bytes)
}

fn chunks(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    if !bytes.starts_with(MAGIC) || word(bytes, 4)? != 2 {
        return None;
    }
    let (mut text, mut data) = (None, None);
    let mut at = 12;
    while let (Some(length), Some(kind)) = (word(bytes, at), word(bytes, at + 4)) {
        let start = at + 8;
        let end = start.checked_add(length as usize)?;
        let content = bytes.get(start..end)?;
        match kind {
            TEXT_CHUNK if text.is_none() => text = Some(content),
            DATA_CHUNK if data.is_none() => data = Some(content),
            _ => {}
        }
        at = end.checked_next_multiple_of(4)?;
    }
    Some((text?, data.unwrap_or_default()))
}

struct Numbers<'a> {
    bytes: &'a [u8],
    stride: usize,
    width: usize,
    component: u32,
    is_share: bool,
    count: usize,
}

impl Numbers<'_> {
    fn part(&self, item: usize, part: usize) -> &[u8] {
        let start = item * self.stride + part * self.width;
        &self.bytes[start..start + self.width]
    }

    fn number(&self, item: usize, part: usize) -> f64 {
        let bytes = self.part(item, part);
        let (value, most) = match (self.component, bytes) {
            (5120, [a]) => (f64::from(*a as i8), 127.0),
            (5121, [a]) => (f64::from(*a), 255.0),
            (5122, [a, b]) => (f64::from(i16::from_le_bytes([*a, *b])), 32_767.0),
            (5123, [a, b]) => (f64::from(u16::from_le_bytes([*a, *b])), 65_535.0),
            (5126, [a, b, c, d]) => return f64::from(f32::from_le_bytes([*a, *b, *c, *d])),
            _ => return f64::NAN,
        };
        if self.is_share { (value / most).max(-1.0) } else { value }
    }

    fn index(&self, item: usize) -> u32 {
        match *self.part(item, 0) {
            [a] => u32::from(a),
            [a, b] => u32::from(u16::from_le_bytes([a, b])),
            [a, b, c, d] => u32::from_le_bytes([a, b, c, d]),
            _ => u32::MAX,
        }
    }
}

fn numbers<'a>(scenes: &Scenes, data: &'a [u8], accessor: usize, kinds: &[&str]) -> Option<Numbers<'a>> {
    let accessor = scenes.accessors.get(accessor)?;
    let parts = match accessor.kind.as_str() {
        "SCALAR" => 1,
        "VEC2" => 2,
        "VEC3" => 3,
        "VEC4" => 4,
        _ => return None,
    };
    if !kinds.contains(&accessor.kind.as_str()) || accessor.sparse.is_some() || accessor.count == 0 {
        return None;
    }
    let width = match accessor.component_type {
        5120 | 5121 => 1,
        5122 | 5123 => 2,
        5125 | 5126 => 4,
        _ => return None,
    };
    let size = width * parts;
    let view = scenes.buffer_views.get(accessor.buffer_view?)?;
    let stride = view.byte_stride.unwrap_or(size);
    if view.buffer != 0 || stride < size {
        return None;
    }
    let inside = data.get(view.byte_offset..view.byte_offset.checked_add(view.byte_length)?)?.get(accessor.byte_offset..)?;
    let needed = (accessor.count - 1).checked_mul(stride)?.checked_add(size)?;
    let bytes = inside.get(..needed)?;
    Some(Numbers { bytes, stride, width, component: accessor.component_type, is_share: accessor.normalized, count: accessor.count })
}

fn screen_color(linear: f64) -> u8 {
    let value = linear.clamp(0.0, 1.0);
    let shown = if value <= 0.003_130_8 { value * 12.92 } else { 1.055 * value.powf(1.0 / 2.4) - 0.055 };
    (shown * 255.0).round() as u8
}

fn standing_nodes(scenes: &Scenes) -> Vec<(usize, Matrix)> {
    let all = || {
        let children: std::collections::HashSet<usize> = scenes.nodes.iter().flat_map(|node| &node.children).copied().collect();
        (0..scenes.nodes.len()).filter(|node| !children.contains(node)).collect()
    };
    let roots: Vec<usize> = scenes.scenes.get(scenes.scene.unwrap_or(0)).map_or_else(all, |scene| scene.nodes.clone());
    let mut waiting: Vec<(usize, Matrix, usize)> = roots.into_iter().rev().map(|node| (node, STANDING, 0)).collect();
    let mut found = Vec::new();
    let mut visited = 0;
    while let Some((index, above, depth)) = waiting.pop() {
        visited += 1;
        let Some(node) = scenes.nodes.get(index).filter(|_| depth < DEEPEST && visited <= MOST_SHOWN) else { continue };
        let own = joined(&above, &node.matrix());
        if node.mesh.is_some() {
            found.push((index, own));
        }
        let room = MOST_SHOWN.saturating_sub(waiting.len());
        waiting.extend(node.children.iter().rev().take(room).map(|child| (*child, own, depth + 1)));
    }
    found
}

struct Look {
    color: Rgb,
    picture: Option<u16>,
    places: usize,
}

struct Pictures<'a> {
    data: &'a [u8],
    files: Reader<'a>,
    known: HashMap<usize, Option<u16>>,
    pixels: usize,
}

impl Pictures<'_> {
    fn find(&mut self, scenes: &Scenes, image: usize, raw: &mut Raw, notes: &mut Vec<Note>) -> Option<u16> {
        if let Some(known) = self.known.get(&image) {
            return *known;
        }
        let found = self.read(scenes, image, raw, notes);
        self.known.insert(image, found);
        found
    }

    fn read(&mut self, scenes: &Scenes, index: usize, raw: &mut Raw, notes: &mut Vec<Note>) -> Option<u16> {
        let image = scenes.images.get(index)?;
        let linked = image.uri.as_deref().filter(|uri| !uri.starts_with("data:"));
        let name = linked.map_or_else(|| format!("image {}", index + 1), |uri| uri.chars().take(200).collect());
        let own: Vec<u8>;
        let bytes = if let Some(view) = image.buffer_view.and_then(|view| scenes.buffer_views.get(view)) {
            let end = view.byte_offset.checked_add(view.byte_length)?;
            self.data.get(view.byte_offset..end).filter(|_| view.buffer == 0)
        } else if let Some(uri) = linked {
            match (self.files)(uri) {
                Some(bytes) => {
                    own = bytes;
                    Some(own.as_slice())
                }
                None => {
                    notes.push(Note::MissingFile { name });
                    return None;
                }
            }
        } else {
            None
        };
        let Some(found) = bytes.and_then(picture).filter(|found| self.pixels + found.pixels.len() <= MOST_PIXELS) else {
            notes.push(Note::UnreadablePicture { name });
            return None;
        };
        self.pixels += found.pixels.len();
        raw.pictures.push(found);
        raw.picture_names.push(name);
        u16::try_from(raw.pictures.len() - 1).ok()
    }
}

fn look(scenes: &Scenes, material: Option<usize>, pictures: &mut Pictures, raw: &mut Raw, notes: &mut Vec<Note>) -> Look {
    let surface = material.and_then(|material| scenes.materials.get(material)).map(|material| &material.pbr_metallic_roughness);
    let factor = surface.and_then(|surface| surface.base_color_factor).unwrap_or([1.0; 4]);
    let color = [factor[0], factor[1], factor[2]].map(screen_color);
    let used = surface.and_then(|surface| surface.base_color_texture.as_ref());
    let image = used.and_then(|used| scenes.textures.get(used.index)?.source);
    let is_plain = factor[..3].iter().all(|value| *value >= UNTINTED);
    let picture = image.and_then(|image| pictures.find(scenes, image, raw, notes)).map(|picture| if is_plain { picture } else { tinted(raw, picture, factor) });
    Look { color, picture, places: used.map_or(0, |used| used.tex_coord) }
}

fn tinted(raw: &mut Raw, picture: u16, factor: [f64; 4]) -> u16 {
    let plain = &raw.pictures[usize::from(picture)];
    let kept: usize = raw.pictures.iter().map(|picture| picture.pixels.len()).sum();
    if kept + plain.pixels.len() > MOST_PIXELS || raw.pictures.len() >= usize::from(u16::MAX) {
        return picture;
    }
    let linear = |value: usize| {
        let value = value as f64 / 255.0;
        if value <= 0.040_45 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
    };
    let tables: [Vec<u8>; 3] = std::array::from_fn(|channel| (0..256).map(|value| screen_color(linear(value) * factor[channel])).collect());
    let mut new = plain.clone();
    new.pixels.iter_mut().for_each(|pixel| *pixel = std::array::from_fn(|channel| tables[channel][usize::from(pixel[channel])]));
    raw.picture_names.push(raw.picture_names[usize::from(picture)].clone());
    raw.pictures.push(new);
    (raw.pictures.len() - 1) as u16
}

fn corners(mode: u32, count: usize) -> Option<(usize, fn(usize) -> [usize; 3])> {
    match mode {
        TRIANGLES => Some((count / 3, |triangle| [triangle * 3, triangle * 3 + 1, triangle * 3 + 2])),
        STRIP => Some((count.saturating_sub(2), |triangle| if triangle % 2 == 0 { [triangle, triangle + 1, triangle + 2] } else { [triangle + 1, triangle, triangle + 2] })),
        FAN => Some((count.saturating_sub(2), |triangle| [0, triangle + 1, triangle + 2])),
        _ => None,
    }
}

pub fn read(bytes: &[u8], files: Reader, notes: &mut Vec<Note>) -> Result<Raw, ImportError> {
    let (text, data) = chunks(bytes).ok_or(ImportError::NotThisKind)?;
    if text.len() > LONGEST_TEXT {
        return Err(ImportError::TooLarge);
    }
    let mut scenes: Scenes = serde_json::from_slice(text).map_err(|_| ImportError::NotThisKind)?;
    let lists = [scenes.nodes.len(), scenes.meshes.len(), scenes.accessors.len(), scenes.buffer_views.len(), scenes.materials.len(), scenes.images.len()];
    if lists.into_iter().any(|count| count > MOST_ITEMS) {
        return Err(ImportError::TooLarge);
    }
    if let Some(need) = take(&mut scenes.extensions_required).into_iter().find(|need| !KNOWN_NEEDS.contains(&need.as_str())) {
        return Err(ImportError::Refused(format!("it needs {}", need.chars().take(60).collect::<String>())));
    }
    let mut raw = Raw::default();
    let mut pictures = Pictures { data, files, known: HashMap::new(), pixels: 0 };
    let mut looks: HashMap<Option<usize>, Look> = HashMap::new();
    let (mut dropped, mut is_colored) = (0, false);
    let (mut asked, mut visited) = (0_usize, 0_usize);
    for (node, matrix) in standing_nodes(&scenes) {
        let node = &scenes.nodes[node];
        let Some(shape) = node.mesh.and_then(|mesh| scenes.meshes.get(mesh)) else { continue };
        if raw.name.is_empty() {
            let name = node.name.as_ref().or(shape.name.as_ref()).map(|name| name.trim().chars().take(80).collect());
            raw.name = name.unwrap_or_default();
        }
        let is_mirrored = is_mirrored(&matrix);
        for primitive in &shape.primitives {
            visited += 1;
            if visited > MOST_PRIMITIVES {
                return Err(ImportError::TooLarge);
            }
            let points = primitive.attributes.get("POSITION").and_then(|accessor| numbers(&scenes, data, *accessor, &["VEC3"]));
            let Some(points) = points.filter(|points| points.component != 5125) else {
                dropped += 1;
                continue;
            };
            let indices = match primitive.indices {
                None => None,
                Some(accessor) => match numbers(&scenes, data, accessor, &["SCALAR"]).filter(|numbers| matches!(numbers.component, 5121 | 5123 | 5125)) {
                    Some(numbers) => Some(numbers),
                    None => {
                        dropped += 1;
                        continue;
                    }
                },
            };
            let count = indices.as_ref().map_or(points.count, |indices| indices.count);
            let Some((triangles, corner)) = corners(primitive.mode.unwrap_or(TRIANGLES), count) else { continue };
            asked = asked.saturating_add(triangles);
            if asked > MOST_TRIANGLES || raw.points.len() + points.count > 3 * MOST_TRIANGLES {
                return Err(ImportError::TooLarge);
            }
            if !looks.contains_key(&primitive.material) {
                let found = look(&scenes, primitive.material, &mut pictures, &mut raw, notes);
                looks.insert(primitive.material, found);
            }
            let look = &looks[&primitive.material];
            let attribute = |name: &str, kinds: &[&str]| {
                let found = primitive.attributes.get(name).and_then(|accessor| numbers(&scenes, data, *accessor, kinds));
                found.filter(|found| found.count >= points.count && found.component != 5125)
            };
            let places = attribute(&format!("TEXCOORD_{}", look.places), &["VEC2"]).filter(|_| look.picture.is_some());
            let painted = attribute("COLOR_0", &["VEC3", "VEC4"]).filter(|_| places.is_none());
            is_colored |= places.is_some() || painted.is_some() || look.color != [255; 3];
            let first = raw.points.len();
            let is_usable = |point: &[f64; 3]| point.iter().all(|value| value.abs() < FARTHEST);
            raw.points.extend((0..points.count).map(|point| moved(&matrix, std::array::from_fn(|axis| points.number(point, axis)))));
            for triangle in 0..triangles {
                let mut own = corner(triangle).map(|corner| indices.as_ref().map_or(corner as u32, |indices| indices.index(corner)) as usize);
                if is_mirrored {
                    own.swap(1, 2);
                }
                if own.iter().any(|point| *point >= points.count || !is_usable(&raw.points[first + point])) {
                    dropped += 1;
                    continue;
                }
                raw.triangles.push(own.map(|point| (first + point) as u32));
                raw.colors.push(match &painted {
                    Some(painted) => own.map(|point| std::array::from_fn(|channel| screen_color(painted.number(point, channel)))),
                    None => [look.color; 3],
                });
                raw.textured.push(match &places {
                    Some(places) => Textured { picture: look.picture, places: own.map(|point| [places.number(point, 0) as f32, 1.0 - places.number(point, 1) as f32]) },
                    None => Textured::default(),
                });
            }
        }
    }
    if dropped > 0 {
        notes.push(Note::InvalidTriangles { count: dropped });
    }
    if raw.triangles.is_empty() {
        return Err(ImportError::Empty);
    }
    if !is_colored {
        raw.colors.clear();
    }
    if raw.textured.iter().all(|textured| textured.picture.is_none()) {
        raw.textured.clear();
        raw.pictures.clear();
        raw.picture_names.clear();
    }
    Ok(raw)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn packed(text: &Value, data: &[u8]) -> Vec<u8> {
        let mut text = text.to_string().into_bytes();
        text.resize(text.len().next_multiple_of(4), b' ');
        let mut data = data.to_vec();
        data.resize(data.len().next_multiple_of(4), 0);
        let mut bytes = MAGIC.to_vec();
        bytes.extend(2_u32.to_le_bytes());
        bytes.extend(((28 + text.len() + data.len()) as u32).to_le_bytes());
        for (kind, content) in [(TEXT_CHUNK, &text), (DATA_CHUNK, &data)] {
            bytes.extend((content.len() as u32).to_le_bytes());
            bytes.extend(kind.to_le_bytes());
            bytes.extend(content);
        }
        bytes
    }

    fn two_colors() -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 2, 2);
        encoder.set_color(png::ColorType::Rgb);
        encoder.write_header().unwrap().write_image_data(&[250, 0, 0, 0, 250, 0, 0, 0, 250, 90, 90, 90]).unwrap();
        bytes
    }

    fn pyramid() -> (Value, Vec<u8>) {
        let points: [[f32; 3]; 4] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 2.0, 0.0], [0.0, 0.0, 1.0]];
        let places: [[f32; 2]; 4] = [[0.1, 0.1], [0.9, 0.1], [0.1, 0.9], [0.9, 0.9]];
        let corners: [u16; 12] = [0, 2, 1, 0, 1, 3, 0, 3, 2, 1, 2, 3];
        let mut data: Vec<u8> = points.iter().flatten().chain(places.iter().flatten()).flat_map(|value| value.to_le_bytes()).collect();
        data.extend(corners.iter().flat_map(|value| value.to_le_bytes()));
        let picture = two_colors();
        data.extend(&picture);
        let text = json!({
            "asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0]}],
            "nodes": [{"name": "Figure", "mesh": 0}],
            "meshes": [{"primitives": [{"attributes": {"POSITION": 0, "TEXCOORD_0": 1}, "indices": 2, "material": 0}]}],
            "materials": [{"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}],
            "textures": [{"source": 0}], "images": [{"bufferView": 3, "mimeType": "image/png"}],
            "accessors": [
                {"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3"},
                {"bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC2"},
                {"bufferView": 2, "componentType": 5123, "count": 12, "type": "SCALAR"}
            ],
            "bufferViews": [
                {"buffer": 0, "byteOffset": 0, "byteLength": 48}, {"buffer": 0, "byteOffset": 48, "byteLength": 32},
                {"buffer": 0, "byteOffset": 80, "byteLength": 24}, {"buffer": 0, "byteOffset": 104, "byteLength": picture.len()}
            ],
            "buffers": [{"byteLength": data.len()}]
        });
        (text, data)
    }

    fn found(text: &Value, data: &[u8]) -> Result<Raw, ImportError> {
        read(&packed(text, data), &|_| None, &mut Vec::new())
    }

    #[test]
    fn a_figure_stands_up_with_the_colors_of_its_picture() {
        let (text, data) = pyramid();
        let raw = found(&text, &data).unwrap();
        assert_eq!((raw.name.as_str(), raw.triangles.len(), raw.pictures.len()), ("Figure", 4, 1));
        assert_eq!(raw.bounds(), Some([[0.0, -1.0, 0.0], [1.0, 0.0, 2.0]]));
        assert!(raw.volume() > 0.3);
        assert_eq!([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]].map(|shares| raw.color(0, shares)), [[250, 0, 0], [0, 0, 250], [0, 250, 0]]);
    }

    #[test]
    fn places_scales_and_mirrors_of_nodes_count() {
        let (mut text, data) = pyramid();
        text["nodes"] = json!([{"children": [1], "translation": [10, 0, 0]}, {"mesh": 0, "scale": [-2, 1, 1]}]);
        let raw = found(&text, &data).unwrap();
        assert_eq!(raw.bounds(), Some([[8.0, -1.0, 0.0], [10.0, 0.0, 2.0]]));
        assert!(raw.volume() > 0.6);
        text["nodes"] = json!([{"mesh": 0, "rotation": [0.0, 0.0, 0.5_f64.sqrt(), 0.5_f64.sqrt()]}]);
        let [low, high] = found(&text, &data).unwrap().bounds().unwrap();
        assert!((low[0] + 2.0).abs() < 1e-6 && (high[2] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn plain_and_corner_colors_are_read() {
        let (mut text, mut data) = pyramid();
        text["materials"] = json!([{"pbrMetallicRoughness": {"baseColorFactor": [1.0, 0.0, 0.2140, 1.0]}}]);
        assert_eq!(found(&text, &data).unwrap().colors[0], [[255, 0, 127]; 3]);
        text["materials"] = json!([]);
        assert!(!found(&text, &data).unwrap().has_colors());
        let start = data.len();
        data.extend([255_u8, 0, 0, 0, 0, 255, 0, 0, 0, 0, 255, 0, 255, 255, 255, 0]);
        text["bufferViews"].as_array_mut().unwrap().push(json!({"buffer": 0, "byteOffset": start, "byteLength": 16, "byteStride": 4}));
        text["accessors"].as_array_mut().unwrap().push(json!({"bufferView": 4, "componentType": 5121, "normalized": true, "count": 4, "type": "VEC3"}));
        text["meshes"][0]["primitives"][0]["attributes"]["COLOR_0"] = json!(3);
        assert_eq!(found(&text, &data).unwrap().colors[0], [[255, 0, 0], [0, 0, 255], [0, 255, 0]]);
    }

    #[test]
    fn a_tint_colors_the_picture() {
        let (mut text, data) = pyramid();
        text["materials"][0]["pbrMetallicRoughness"]["baseColorFactor"] = json!([1.0, 0.0, 1.0, 1.0]);
        let raw = found(&text, &data).unwrap();
        assert_eq!([[1.0, 0.0, 0.0], [0.0, 0.0, 1.0]].map(|shares| raw.color(0, shares)), [[250, 0, 0], [0, 0, 0]]);
    }

    #[test]
    fn missing_pictures_and_unknown_packing_are_told() {
        let (mut text, data) = pyramid();
        text["images"] = json!([{"uri": "../skin.png"}]);
        let mut notes = Vec::new();
        let raw = read(&packed(&text, &data), &|_| None, &mut notes).unwrap();
        assert!(raw.pictures.is_empty() && notes == [Note::MissingFile { name: "../skin.png".to_owned() }]);
        text["extensionsRequired"] = json!(["KHR_draco_mesh_compression"]);
        assert!(matches!(found(&text, &data), Err(ImportError::Refused(reason)) if reason.contains("draco")));
    }

    #[test]
    fn hostile_numbers_and_loops_end_with_an_answer() {
        let (text, data) = pyramid();
        let change = |path: &str, value: Value| {
            let mut text = text.clone();
            *text.pointer_mut(path).unwrap() = value;
            found(&text, &data)
        };
        let huge = json!(u64::MAX);
        for path in ["/accessors/0/count", "/accessors/2/count", "/bufferViews/0/byteOffset", "/bufferViews/0/byteLength", "/bufferViews/2/byteLength", "/scenes/0/nodes/0", "/nodes/0/mesh"] {
            assert!(change(path, huge.clone()).is_err(), "{path}");
        }
        assert!(change("/bufferViews/3/byteLength", huge.clone()).is_ok_and(|raw| raw.pictures.is_empty()));
        for value in [json!(-1), json!("x"), json!(null), json!([]), json!(1e300)] {
            for path in ["/accessors/0/count", "/bufferViews/0/buffer", "/meshes/0/primitives/0/indices", "/nodes", "/meshes"] {
                let _ = change(path, value.clone());
            }
        }
        assert!(change("/nodes", json!([{"mesh": 0, "children": [0, 0]}])).is_ok());
        assert_eq!(change("/nodes", json!([{"children": [0, 0]}])).err(), Some(ImportError::Empty));
        assert!(change("/nodes", json!([{"mesh": 0, "scale": [1e300, 1, 1]}])).is_ok_and(|raw| raw.triangles.len() == 1));
    }

    #[test]
    fn repeated_meshes_do_not_take_all_the_memory_or_time() {
        let (mut text, data) = pyramid();
        text["nodes"] = json!([{"mesh": 0}]);
        text["scenes"][0]["nodes"] = json!(vec![0; 90_000]);
        text["meshes"][0]["primitives"] = json!(vec![json!({"attributes": {}}); 1000]);
        let started = std::time::Instant::now();
        assert_eq!(found(&text, &data).err(), Some(ImportError::TooLarge));
        assert!(started.elapsed().as_secs() < 10);
    }

    #[test]
    fn broken_files_never_crash() {
        let (text, data) = pyramid();
        let bytes = packed(&text, &data);
        for end in 0..bytes.len() {
            let _ = read(&bytes[..end], &|_| None, &mut Vec::new());
        }
        let mut seed = 11_u64;
        let mut random = move |most: usize| {
            seed = seed.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x1405_7b7e_f767_814f);
            (seed >> 33) as usize % most
        };
        for _ in 0..30_000 {
            let mut broken = bytes.clone();
            for _ in 0..=random(5) {
                let at = random(broken.len());
                broken[at] = if random(2) == 0 { b'0' + random(10) as u8 } else { random(256) as u8 };
            }
            if let Ok(raw) = read(&broken, &|_| None, &mut Vec::new()) {
                assert!(raw.triangles.iter().flatten().all(|point| (*point as usize) < raw.points.len()));
                assert!((0..raw.triangles.len()).map(|triangle| raw.color(triangle, [0.3, 0.3, 0.4])).count() == raw.triangles.len());
            }
        }
    }
}
