use std::collections::{HashMap, HashSet};

use crate::picture::picture;
use crate::polygon;
use crate::raw::{FARTHEST, MOST_TRIANGLES, Raw, Rgb, Textured};
use crate::vector::{Point, add, area_vector, dot, perpendicular, subtract, unit};
use crate::{ImportError, Note, Reader};

const GRAY: Rgb = [200; 3];
const MOST_MATERIALS: usize = 10_000;
const MOST_LIBRARIES: usize = 100;
const MOST_PIXELS: usize = 1 << 27;
const MOST_CORNERS: usize = 100_000;

#[derive(Clone, Debug, Default)]
struct Material {
    color: Option<Rgb>,
    picture: Option<String>,
}

fn byte(value: f64) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn materials(text: &str, known: &mut HashMap<String, Material>) {
    let mut name = None;
    for line in text.lines() {
        let mut words = line.split_ascii_whitespace();
        let Some(word) = words.next() else { continue };
        if word.eq_ignore_ascii_case("newmtl") {
            let new = line.trim()[word.len()..].trim().to_owned();
            if known.len() < MOST_MATERIALS {
                known.insert(new.clone(), Material::default());
                name = Some(new);
            }
            continue;
        }
        let Some(material) = name.as_ref().and_then(|name| known.get_mut(name)) else { continue };
        if word.eq_ignore_ascii_case("kd") {
            let values: Vec<f64> = words.filter_map(|word| word.parse().ok()).filter(|value: &f64| value.is_finite()).collect();
            if let [red, green, blue] = values[..] {
                material.color = Some([red, green, blue].map(byte));
            }
        } else if word.eq_ignore_ascii_case("map_kd") {
            let rest: Vec<&str> = words.collect();
            let options = rest.iter().rposition(|word| word.starts_with('-') && word.len() > 1 && !word[1..].starts_with(|c: char| c.is_ascii_digit()));
            let start = options.map_or(0, |option| {
                let numbers = rest[option + 1..].iter().take_while(|word| word.parse::<f64>().is_ok() || matches!(**word, "on" | "off")).count();
                (option + 1 + numbers).min(rest.len())
            });
            let file = rest[start..].join(" ");
            material.picture = (!file.is_empty()).then_some(file);
        }
    }
}

fn index(text: &str, count: usize) -> Option<usize> {
    let number: i64 = text.parse().ok()?;
    let index = if number < 0 { count as i64 + number } else { number - 1 };
    usize::try_from(index).ok().filter(|index| *index < count)
}

fn split(points: &[Point], corners: &[u32]) -> Vec<[usize; 3]> {
    let fan = || (2..corners.len()).map(|last| [0, last - 1, last]).collect::<Vec<_>>();
    if corners.len() == 3 {
        return fan();
    }
    let at = |corner: usize| points[corners[corner % corners.len()] as usize];
    let normal = (1..corners.len() - 1).map(|corner| area_vector([at(0), at(corner), at(corner + 1)])).fold([0.0; 3], add);
    let Some(normal) = unit(normal) else { return fan() };
    let is_convex = (0..corners.len()).all(|corner| dot(area_vector([at(corner), at(corner + 1), at(corner + 2)]), normal) >= 0.0);
    if is_convex {
        return fan();
    }
    let [across, up] = perpendicular(normal);
    let flat: Vec<[f64; 2]> = (0..corners.len()).map(|corner| subtract(at(corner), at(0))).map(|point| [dot(point, across), dot(point, up)]).collect();
    let ring = (0..corners.len() as u32).collect();
    polygon::triangulate(&flat, &[ring]).into_iter().map(|triangle| triangle.map(|corner| corner as usize)).collect()
}

pub fn picture_names(bytes: &[u8], files: Reader) -> Vec<String> {
    let text = String::from_utf8_lossy(bytes);
    let mut known = HashMap::new();
    for line in text.lines().filter(|line| line.trim_start().starts_with("mtllib")) {
        if let Some(bytes) = files(line.trim()["mtllib".len()..].trim()) {
            materials(&String::from_utf8_lossy(&bytes), &mut known);
        }
    }
    let mut names: Vec<String> = known.into_values().filter_map(|material: Material| material.picture).collect();
    names.sort();
    names.dedup();
    names
}

struct Colored {
    points: Vec<Rgb>,
    has_any: bool,
    is_large: bool,
}

pub fn read(bytes: &[u8], files: Reader, notes: &mut Vec<Note>) -> Result<Raw, ImportError> {
    let text = String::from_utf8_lossy(bytes);
    let mut raw = Raw::default();
    let mut places: Vec<[f32; 2]> = Vec::new();
    let mut known: HashMap<String, Material> = HashMap::new();
    let mut used: HashMap<String, (Rgb, Option<u16>)> = HashMap::new();
    let mut pictures: HashMap<String, Option<u16>> = HashMap::new();
    let mut current = (GRAY, None);
    let mut colored = Colored { points: Vec::new(), has_any: false, is_large: false };
    let mut large: Vec<[f64; 3]> = Vec::new();
    let (mut dropped, mut has_materials) = (0, false);
    let mut libraries: HashSet<String> = HashSet::new();
    let mut pixels = 0;
    let mut corners: Vec<u32> = Vec::new();
    let mut mapped: Vec<[f32; 2]> = Vec::new();
    let mut rest = text.as_ref();
    let mut joined = String::new();
    while !rest.is_empty() {
        let (line, after) = rest.split_once('\n').unwrap_or((rest, ""));
        rest = after;
        let trimmed = line.trim_end();
        let line = if let Some(start) = trimmed.strip_suffix('\\') {
            joined.push_str(start);
            joined.push(' ');
            if !rest.is_empty() && joined.len() < 1 << 20 {
                continue;
            }
            std::mem::take(&mut joined)
        } else if joined.is_empty() {
            String::new()
        } else {
            joined.push_str(trimmed);
            std::mem::take(&mut joined)
        };
        let line = if line.is_empty() { trimmed } else { line.as_str() };
        let mut words = line.split_ascii_whitespace();
        match words.next() {
            Some("v") => {
                let mut values = [f64::NAN; 7];
                let mut count = 0;
                for (value, word) in values.iter_mut().zip(words) {
                    *value = word.parse().unwrap_or(f64::NAN);
                    count += 1;
                }
                if raw.points.len() >= 3 * MOST_TRIANGLES {
                    return Err(ImportError::TooLarge);
                }
                raw.points.push([values[0], values[1], values[2]]);
                let color = if count >= 6 { [values[3], values[4], values[5]] } else { [f64::NAN; 3] };
                let is_color = color.iter().all(|value| value.is_finite());
                if is_color && !colored.has_any {
                    colored.has_any = true;
                    large.resize(raw.points.len() - 1, [f64::NAN; 3]);
                }
                if colored.has_any {
                    colored.is_large |= color.iter().any(|value| *value > 1.0);
                    large.push(color);
                }
            }
            Some("vt") => {
                let mut number = || words.next().and_then(|word| word.parse().ok()).unwrap_or(0.0);
                places.push([number(), number()]);
            }
            Some("f") => {
                corners.clear();
                mapped.clear();
                let mut is_valid = true;
                for word in words {
                    let mut parts = word.split('/');
                    let point = parts.next().and_then(|part| index(part, raw.points.len()));
                    let is_finite = |point: &usize| raw.points[*point].iter().all(|value| value.abs() < FARTHEST);
                    match point.filter(is_finite) {
                        Some(point) => corners.push(point as u32),
                        None => is_valid = false,
                    }
                    mapped.extend(parts.next().and_then(|part| index(part, places.len())).map(|place| places[place]));
                }
                if !is_valid || !(3..=MOST_CORNERS).contains(&corners.len()) {
                    dropped += 1;
                    continue;
                }
                let has_places = mapped.len() == corners.len();
                for triangle in split(&raw.points, &corners) {
                    raw.triangles.push(triangle.map(|corner| corners[corner]));
                    if has_materials {
                        let picture = current.1.filter(|_| has_places);
                        raw.colors.push([current.0; 3]);
                        let places = if picture.is_some() { triangle.map(|corner| mapped[corner]) } else { [[0.0; 2]; 3] };
                        raw.textured.push(Textured { picture, places });
                    }
                }
                if raw.triangles.len() > MOST_TRIANGLES {
                    return Err(ImportError::TooLarge);
                }
            }
            Some("mtllib") => {
                let file = line.trim()["mtllib".len()..].trim();
                if libraries.len() >= MOST_LIBRARIES || !libraries.insert(file.to_owned()) {
                    continue;
                }
                match files(file) {
                    Some(bytes) => materials(&String::from_utf8_lossy(&bytes), &mut known),
                    None => notes.push(Note::MissingFile { name: file.to_owned() }),
                }
            }
            Some("usemtl") => {
                let name = line.trim()["usemtl".len()..].trim();
                if !has_materials {
                    has_materials = true;
                    raw.colors.resize(raw.triangles.len(), [GRAY; 3]);
                    raw.textured.resize(raw.triangles.len(), Textured::default());
                }
                if let Some(found) = used.get(name) {
                    current = *found;
                    continue;
                }
                let material = known.get(name).cloned().unwrap_or_default();
                let picture = material.picture.and_then(|file| {
                    *pictures.entry(file.clone()).or_insert_with(|| {
                        let Some(bytes) = files(&file) else {
                            notes.push(Note::MissingFile { name: file });
                            return None;
                        };
                        let Some(found) = picture(&bytes).filter(|found| pixels + found.pixels.len() <= MOST_PIXELS) else {
                            notes.push(Note::UnreadablePicture { name: file });
                            return None;
                        };
                        pixels += found.pixels.len();
                        raw.pictures.push(found);
                        raw.picture_names.push(file);
                        u16::try_from(raw.pictures.len() - 1).ok()
                    })
                });
                current = (material.color.unwrap_or(GRAY), picture);
                used.insert(name.to_owned(), current);
            }
            Some("o") if raw.name.is_empty() => raw.name = line.trim()[1..].trim().chars().take(80).collect(),
            _ => {}
        }
    }
    if dropped > 0 {
        notes.push(Note::InvalidTriangles { count: dropped });
    }
    if raw.triangles.is_empty() {
        return Err(if raw.points.is_empty() { ImportError::NotThisKind } else { ImportError::Empty });
    }
    if colored.has_any && raw.pictures.is_empty() {
        let factor = if colored.is_large { 1.0 / 255.0 } else { 1.0 };
        colored.points = large.iter().map(|color| if color[0].is_finite() { color.map(|value| byte(value * factor)) } else { GRAY }).collect();
        colored.points.resize(raw.points.len(), GRAY);
        raw.colors = raw.triangles.iter().map(|triangle| triangle.map(|point| colored.points[point as usize])).collect();
        raw.textured.clear();
    }
    let has_look = !raw.pictures.is_empty() || raw.colors.first().is_some_and(|first| raw.colors.iter().any(|color| color != first) || first[0] != GRAY);
    if !has_look {
        raw.colors.clear();
        raw.textured.clear();
    }
    if raw.pictures.is_empty() {
        raw.textured.clear();
    }
    Ok(raw)
}
