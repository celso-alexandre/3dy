use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use slicer_editor::{Batch, Command, Editor, Origin, PurgeChange, unused_colors};
use slicer_model::{Color, ColorId, Document, KeptPicture, Object, ObjectId, PaletteSlot, Part, PartId, PartPaint, SlotIndex, Texture};
use slicer_threemf::fill_blank_purge;

use crate::build::painted;
use crate::flat::{linear, placed};
use crate::palette;
use crate::picture::picture;
use crate::raw::{Picture, Raw, Rgb, Textured};
use crate::replace::{ReplaceProblem, copies, placed_colors};
use crate::scene::{material, own_filament, printing};
use crate::vector::{area_vector, length, turn};

const LONGEST_KEPT_SIDE: usize = 1024;
const SMALLEST_KEPT_SIDE: usize = 64;
const PARTS_OF_A_PICTURE: f32 = 16_384.0;
const FARTHEST_PLACE: f32 = 4_096.0;
const NO_PICTURE: u8 = 255;
const HIGHEST_COLOR: usize = 96;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PictureSource {
    Kept(Vec<KnownPicture>),
    NotKnown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownPicture {
    pub part: PartId,
    pub index: usize,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub is_small_copy: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PictureReport {
    pub area: f64,
    pub protected_area: f64,
    pub colors: Vec<Color>,
    pub colors_added: usize,
    pub has_other_shape: bool,
}

#[derive(Clone, Debug)]
pub struct PictureReplaced {
    pub commands: Vec<Command>,
    pub report: PictureReport,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PictureProblem {
    NoSuchPiece,
    NotKnown,
    NotAPicture,
    NothingNew,
    TooManyColors,
}

impl From<ReplaceProblem> for PictureProblem {
    fn from(problem: ReplaceProblem) -> Self {
        match problem {
            ReplaceProblem::TooManyColors => Self::TooManyColors,
            _ => Self::NoSuchPiece,
        }
    }
}

fn halved(picture: &Picture, width: usize, height: usize) -> Picture {
    let span = |place: usize, from: usize, to: usize| place * from / to..((place + 1) * from).div_ceil(to).min(from);
    let pixel = |x: usize, y: usize| -> Rgb {
        let (across, down) = (span(x, picture.width, width), span(y, picture.height, height));
        let count = (across.len() * down.len()).max(1) as u64;
        let mut sums = [count / 2; 3];
        for row in down {
            for shade in &picture.pixels[row * picture.width + across.start..row * picture.width + across.end] {
                (0..3).for_each(|channel| sums[channel] += u64::from(shade[channel]));
            }
        }
        sums.map(|sum| (sum / count) as u8)
    };
    Picture { width, height, pixels: (0..height).flat_map(|y| (0..width).map(move |x| (x, y))).map(|(x, y)| pixel(x, y)).collect() }
}

fn encoded(picture: &Picture) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, u32::try_from(picture.width).ok()?, u32::try_from(picture.height).ok()?);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::High);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(picture.pixels.as_flattened()).ok()?;
    writer.finish().ok()?;
    Some(bytes)
}

fn small_copy(picture: &Picture, most: usize) -> Option<Vec<u8>> {
    let mut side = picture.width.max(picture.height).min(LONGEST_KEPT_SIDE);
    loop {
        let longest = picture.width.max(picture.height);
        let sized = |own: usize| (own * side).div_ceil(longest.max(1)).max(1);
        let bytes = if side == longest { encoded(picture)? } else { encoded(&halved(picture, sized(picture.width), sized(picture.height)))? };
        if bytes.len() <= most {
            return Some(bytes);
        }
        if side <= SMALLEST_KEPT_SIDE {
            return None;
        }
        side = (side * 7 / 10).max(SMALLEST_KEPT_SIDE);
    }
}

fn put(out: &mut Vec<u8>, number: i32) {
    let mut left = ((number << 1) ^ (number >> 31)) as u32;
    while left > 127 {
        out.push(left as u8 | 128);
        left >>= 7;
    }
    out.push(left as u8);
}

fn take(bytes: &mut &[u8]) -> Option<i32> {
    let mut number = 0_u32;
    for shift in (0..35).step_by(7) {
        let (first, rest) = bytes.split_first()?;
        *bytes = rest;
        number |= u32::from(first & 127).checked_shl(shift)?;
        if first & 128 == 0 {
            return Some((number >> 1) as i32 ^ -((number & 1) as i32));
        }
    }
    None
}

fn write_places(triangles: &[[u32; 3]], textured: &[Textured], pictures: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut last: HashMap<u32, [i32; 2]> = HashMap::new();
    let mut before = [0; 2];
    let mut current = NO_PICTURE;
    for (triangle, textured) in triangles.iter().zip(textured) {
        let picture = textured.picture.map_or(NO_PICTURE, |picture| pictures[usize::from(picture)]);
        let places = textured.places.map(|place| place.map(|share| if share.is_finite() { (share.clamp(-FARTHEST_PLACE, FARTHEST_PLACE) * PARTS_OF_A_PICTURE).round() as i32 } else { 0 }));
        let is_known: [bool; 3] = std::array::from_fn(|corner| picture != NO_PICTURE && last.insert(triangle[corner], places[corner]) == Some(places[corner]));
        let flags = is_known.iter().enumerate().fold(u8::from(picture != current) << 3, |flags, (corner, known)| flags | u8::from(*known) << corner);
        out.push(flags);
        if picture != current {
            out.push(picture);
            current = picture;
        }
        if picture == NO_PICTURE {
            continue;
        }
        for corner in 0..3 {
            if !is_known[corner] {
                (0..2).for_each(|axis| put(&mut out, places[corner][axis] - before[axis]));
            }
            before = places[corner];
        }
    }
    out
}

fn read_places(triangles: &[[u32; 3]], pictures: usize, mut bytes: &[u8]) -> Option<Vec<Textured>> {
    let mut last: HashMap<u32, [i32; 2]> = HashMap::new();
    let mut before = [0_i32; 2];
    let mut current = NO_PICTURE;
    let mut found = Vec::with_capacity(triangles.len().min(bytes.len()));
    for triangle in triangles {
        let (flags, rest) = bytes.split_first()?;
        bytes = rest;
        if flags & 8 != 0 {
            let (picture, rest) = bytes.split_first()?;
            (current, bytes) = (*picture, rest);
        }
        if current == NO_PICTURE {
            found.push(Textured::default());
            continue;
        }
        if usize::from(current) >= pictures {
            return None;
        }
        let mut places = [[0_i32; 2]; 3];
        for corner in 0..3 {
            places[corner] = if flags >> corner & 1 == 1 {
                *last.get(&triangle[corner])?
            } else {
                let by = [take(&mut bytes)?, take(&mut bytes)?];
                [before[0].checked_add(by[0])?, before[1].checked_add(by[1])?]
            };
            last.insert(triangle[corner], places[corner]);
            before = places[corner];
        }
        found.push(Textured { picture: Some(u16::from(current)), places: places.map(|place| place.map(|share| share as f32 / PARTS_OF_A_PICTURE)) });
    }
    bytes.is_empty().then_some(found)
}

pub fn kept(raw: &Raw, most_colors: usize) -> Option<Texture> {
    let used: BTreeSet<u16> = raw.textured.iter().filter_map(|textured| textured.picture).collect();
    if used.is_empty() || used.len() > Texture::MOST_PICTURES {
        return None;
    }
    let mut own = vec![NO_PICTURE; raw.pictures.len()];
    let mut pictures = Vec::new();
    let most = (Texture::LARGEST / 2 / used.len()).min(Texture::LARGEST_PICTURE);
    for index in used {
        let picture = raw.pictures.get(usize::from(index))?;
        own[usize::from(index)] = pictures.len() as u8;
        let name = raw.picture_names.get(usize::from(index)).map_or("", String::as_str);
        let name = slicer_model::private::public_text(name.rsplit(['/', '\\']).next().unwrap_or_default().trim_matches('"'));
        let name = name.chars().take(80).collect();
        pictures.push(KeptPicture { name, width: picture.width as u32, height: picture.height as u32, png: small_copy(picture, most)? });
    }
    let texture = Texture {
        pictures,
        places: write_places(&raw.triangles, &raw.textured, &own),
        triangles: u32::try_from(raw.triangles.len()).ok()?,
        most_colors: most_colors.clamp(1, 32) as u8,
    };
    texture.is_sound(raw.triangles.len()).then_some(texture)
}

fn known(part: &Part) -> Option<&Texture> {
    part.paint.texture.as_deref().filter(|texture| texture.is_sound(part.mesh.triangles.len()))
}

pub fn picture_source(document: &Document, object: &ObjectId) -> PictureSource {
    let parts = document.objects.get(object).into_iter().flat_map(|object| &object.parts);
    let pictures: Vec<KnownPicture> = parts
        .filter_map(|part| Some((part, known(part)?)))
        .flat_map(|(part, texture)| {
            texture.pictures.iter().enumerate().map(|(index, picture)| KnownPicture {
                part: part.id.clone(),
                index,
                name: picture.name.clone(),
                width: picture.width,
                height: picture.height,
                is_small_copy: dimensions(&picture.png) != Some((picture.width, picture.height)),
            })
        })
        .collect();
    if pictures.is_empty() { PictureSource::NotKnown } else { PictureSource::Kept(pictures) }
}

fn dimensions(png: &[u8]) -> Option<(u32, u32)> {
    let side = |at: usize| png.get(at..at + 4).and_then(|bytes| bytes.try_into().ok()).map(u32::from_be_bytes);
    side(16).zip(side(20))
}

pub fn kept_picture<'a>(document: &'a Document, object: &ObjectId, part: &PartId, index: usize) -> Option<&'a [u8]> {
    let part = document.objects.get(object)?.parts.iter().find(|own| own.id == *part)?;
    Some(&known(part)?.pictures.get(index)?.png)
}

pub fn replace_picture(document: &Document, object: &ObjectId, part: &PartId, index: usize, name: &str, bytes: &[u8], most_colors: Option<usize>) -> Result<PictureReplaced, PictureProblem> {
    let owner = document.objects.get(object).ok_or(PictureProblem::NoSuchPiece)?;
    let own = owner.parts.iter().find(|own| own.id == *part).ok_or(PictureProblem::NoSuchPiece)?;
    let texture = known(own).ok_or(PictureProblem::NotKnown)?;
    let before = texture.pictures.get(index).ok_or(PictureProblem::NotKnown)?;
    let textured = read_places(&own.mesh.triangles, texture.pictures.len(), &texture.places).ok_or(PictureProblem::NotKnown)?;
    let new = picture(bytes).ok_or(PictureProblem::NotAPicture)?;
    let shape = copies(document, object).next().map_or([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0], |placement| linear(&placement.transform));
    let points: Vec<_> = own.mesh.vertices.iter().map(|vertex| turn(placed(*vertex, &own.transform), &shape)).collect();
    if own.mesh.triangles.iter().flatten().any(|corner| *corner as usize >= points.len()) {
        return Err(PictureProblem::NotKnown);
    }

    let is_protected = |triangle: usize| !own.paint.finished.get(triangle).is_empty();
    let is_shown = |triangle: usize| textured[triangle].picture.map(usize::from) == Some(index);
    let area = |triangle: usize| length(area_vector(own.mesh.triangles[triangle].map(|corner| points[corner as usize])));
    let (mut wanted, mut protected_area, mut shown_area) = (vec![false; textured.len()], 0.0, 0.0);
    for triangle in (0..textured.len()).filter(|triangle| is_shown(*triangle)) {
        wanted[triangle] = !is_protected(triangle);
        *if wanted[triangle] { &mut shown_area } else { &mut protected_area } += area(triangle);
    }
    if !wanted.contains(&true) {
        return Err(PictureProblem::NothingNew);
    }
    let raw = Raw {
        points,
        triangles: own.mesh.triangles.clone(),
        colors: vec![[[255; 3]; 3]; textured.len()],
        textured: textured.iter().enumerate().map(|(triangle, textured)| if wanted[triangle] { Textured { picture: Some(0), ..*textured } } else { Textured::default() }).collect(),
        pictures: vec![new],
        ..Raw::default()
    };
    let mut only = raw.clone();
    only.keep(|triangle| wanted[triangle]);
    let found = palette::find(&only, most_colors.unwrap_or(usize::from(texture.most_colors)).clamp(1, 32), false);

    let base = own.color.filter(|color| color.0 != 0).unwrap_or(owner.color);
    let used_before: BTreeSet<ColorId> = printing(owner);
    let highest = copies(document, object).flat_map(|placement| placement.color_map.keys()).chain(&used_before).map(|color| usize::from(color.0)).max().unwrap_or(0);
    if highest + found.colors.len() > HIGHEST_COLOR {
        return Err(PictureProblem::TooManyColors);
    }
    let shows_base = |triangle: usize| {
        let text = own.paint.color.get(triangle);
        text.is_empty() || slicer_package::paint::states(text).map_or(true, |states| states.contains(&0) || states.contains(&base.0))
    };
    let others = Object { parts: owner.parts.iter().filter(|other| other.id != *part).cloned().collect(), ..owner.clone() };
    let is_base_free = !printing(&others).contains(&base) && !(0..textured.len()).any(|triangle| !wanted[triangle] && shows_base(triangle));
    let mut states: Vec<u8> = (0..found.colors.len()).map(|color| (highest + 1 + color) as u8).collect();
    if let Some(first) = states.first_mut().filter(|_| is_base_free) {
        *first = base.0;
    }
    let (color, _) = painted(&raw, &own.mesh, &found, &states, base.0, |triangle| (!wanted[triangle]).then(|| own.paint.color.get(triangle)));
    let mut colors: BTreeSet<ColorId> = color.used_texts().filter_map(|text| slicer_package::paint::states(text).ok()).flatten().filter(|state| *state != 0).map(ColorId).collect();
    if (0..own.mesh.triangles.len()).any(|triangle| color.get(triangle).is_empty() || slicer_package::paint::states(color.get(triangle)).is_ok_and(|states| states.contains(&0))) {
        colors.insert(base);
    }

    let shades: Vec<Color> = found.colors.iter().map(|[red, green, blue]| Color { red: *red, green: *green, blue: *blue, alpha: 255 }).collect();
    let mut commands = Vec::new();
    let mut colors_added = 0;
    for plate in document.plates.iter().filter(|plate| plate.placements.iter().any(|placement| placement.object == *object)) {
        let mut settings = plate.settings.clone();
        let known_slots = settings.palette.len();
        let placed = plate.placements.iter().find(|placement| placement.object == *object);
        let own_filament = placed.and_then(|placement| own_filament(&settings.palette, &placement.color_map, base)).ok_or(PictureProblem::TooManyColors)?;
        let own_material = material(&document.profiles, &own_filament);
        let mut map = BTreeMap::new();
        for (state, shade) in states.iter().zip(&shades).filter(|(state, _)| colors.contains(&ColorId(**state))) {
            let known = settings.palette.iter().position(|slot| slot.color == *shade && material(&document.profiles, &slot.filament) == own_material);
            let at = match known {
                Some(at) => at,
                None => {
                    settings.palette.push(PaletteSlot { color: *shade, name: String::new(), feeder_place: None, filament: own_filament.clone() });
                    settings.palette.len() - 1
                }
            };
            map.insert(ColorId(*state), SlotIndex(u8::try_from(at).map_err(|_| PictureProblem::TooManyColors)?));
        }
        let added = &settings.palette[known_slots..];
        colors_added = colors_added.max(added.len());
        commands.extend(added.iter().map(|slot| Command::AddColor { plate: plate.id.clone().into(), slot: slot.clone() }));
        if !added.is_empty() {
            settings.purge.volumes = crate::join::widened(std::mem::take(&mut settings.purge.volumes), known_slots, settings.palette.len());
            fill_blank_purge(&mut settings, &document.profiles);
            let change = PurgeChange { volumes: Some(settings.purge.volumes.clone()), ..PurgeChange::default() };
            commands.push(Command::SetPurge { plate: plate.id.clone().into(), change });
        }
        for placement in plate.placements.iter().filter(|placement| placement.object == *object) {
            commands.push(Command::SetColorMap { piece: placement.id.clone().into(), colors: map.clone() });
        }
    }

    let next = &raw.pictures[0];
    let has_other_shape = u64::from(before.width) * next.height as u64 != u64::from(before.height) * next.width as u64;
    let kept = small_copy(next, (Texture::LARGEST / 2 / texture.pictures.len().max(1)).min(Texture::LARGEST_PICTURE)).map(|png| {
        let mut texture = texture.clone();
        let name = slicer_model::private::public_text(name.rsplit(['/', '\\']).next().unwrap_or_default()).chars().take(80).collect();
        texture.pictures[index] = KeptPicture { name, width: next.width as u32, height: next.height as u32, png };
        Arc::new(texture)
    });
    let paint = PartPaint { color, texture: kept.filter(|texture| texture.is_sound(own.mesh.triangles.len())), ..PartPaint::clone(&own.paint) };
    let (placing, _) = placed_colors(document, owner, &colors, &commands);
    commands.extend(placing);
    commands.push(Command::ApplyPaint { object: object.clone().into(), part: part.clone().into(), paint: Arc::new(paint), colors });
    let gone = left_over(document, &commands);
    commands.extend(gone);
    Ok(PictureReplaced { commands, report: PictureReport { area: shown_area, protected_area, colors: shades, colors_added, has_other_shape } })
}

fn left_over(document: &Document, commands: &[Command]) -> Vec<Command> {
    let mut editor = Editor::new(document.clone());
    if editor.run(Batch::new(Origin::Person, "", commands.to_vec())).is_err() {
        return Vec::new();
    }
    let mut removed = Vec::new();
    for before in &document.plates {
        let was_unused = unused_colors(document, before);
        let Some(after) = editor.document().plates.iter().find(|plate| plate.id == before.id) else { continue };
        for placement in &before.placements {
            let Some(own) = after.placements.iter().find(|own| own.id == placement.id) else { continue };
            let Some(slot) = own.color_map.values().next() else { continue };
            let gone: BTreeMap<ColorId, SlotIndex> = placement.color_map.keys().filter(|color| !own.color_map.contains_key(color)).map(|color| (*color, *slot)).collect();
            if !gone.is_empty() {
                removed.push(Command::SetColorMap { piece: placement.id.clone().into(), colors: gone });
            }
        }
        let slots: BTreeSet<SlotIndex> = unused_colors(editor.document(), after).into_iter().filter(|slot| !was_unused.contains(slot)).collect();
        removed.extend(slots.into_iter().rev().filter(|slot| usize::from(slot.0) < before.settings.palette.len()).map(|slot| Command::RemoveColor { plate: before.id.clone().into(), slot, replacement: None }));
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dice(u64);

    impl Dice {
        fn below(&mut self, most: usize) -> usize {
            self.0 = self.0.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x1405_7b7e_f767_814f);
            (self.0 >> 33) as usize % most.max(1)
        }
    }

    #[test]
    fn places_come_back_and_broken_bytes_are_refused() {
        let mut dice = Dice(5);
        for _ in 0..200 {
            let count = dice.below(60);
            let triangles: Vec<[u32; 3]> = (0..count).map(|_| std::array::from_fn(|_| dice.below(30) as u32)).collect();
            let textured: Vec<Textured> = (0..count)
                .map(|_| {
                    let picture = [None, Some(0), Some(1)][dice.below(3)];
                    let places = std::array::from_fn(|_| std::array::from_fn(|_| [0.25, 0.5, dice.below(40_000) as f32 / 4096.0 - 4.0][dice.below(3)]));
                    if picture.is_some() { Textured { picture, places } } else { Textured::default() }
                })
                .collect();
            let bytes = write_places(&triangles, &textured, &[0, 1]);
            assert_eq!(read_places(&triangles, 2, &bytes), Some(textured));
            for _ in 0..20 {
                let mut broken = bytes.clone();
                if !broken.is_empty() {
                    let at = dice.below(broken.len());
                    broken[at] = dice.below(256) as u8;
                    broken.truncate(dice.below(broken.len() + 1).max(1));
                }
                if let Some(found) = read_places(&triangles, 2, &broken) {
                    assert!(found.len() == count && found.iter().all(|textured| textured.picture.is_none_or(|picture| picture < 2)));
                }
            }
        }
    }

    #[test]
    fn large_pictures_become_small_copies_that_look_the_same() {
        let mut dice = Dice(9);
        let picture_of = |width: usize, height: usize, noise: &mut dyn FnMut() -> u8| Picture { width, height, pixels: (0..width * height).map(|at| if at % width < width / 2 { [200, 20, noise()] } else { [10, 90, noise()] }).collect() };
        let large = picture_of(3000, 1200, &mut || dice.below(256) as u8);
        let png = small_copy(&large, 300_000).expect("small");
        let small = picture(&png).expect("a picture");
        assert!(png.len() <= 300_000 && small.width <= 1024 && small.width > 200, "{} {}", png.len(), small.width);
        assert!((small.width as f64 / small.height as f64 - 2.5).abs() < 0.05);
        assert!(small.at([0.2, 0.5])[0] > 190 && small.at([0.8, 0.5])[0] < 20);
        let tiny = picture_of(3, 2, &mut || 0);
        assert_eq!(picture(&small_copy(&tiny, 5000).expect("kept")).expect("a picture").pixels, tiny.pixels);
    }
}
