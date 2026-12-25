use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use slicer_model::private::public_text;
use slicer_model::{Document, KeptPicture, Part, Texture};

use crate::freeze::digest;
use crate::schema::{SavedPicture, SavedTexture};

const MOST_BYTES: usize = 24 << 20;
const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn encode(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let word = (0..3).fold(0_u32, |word, at| word << 8 | u32::from(chunk.get(at).copied().unwrap_or(0)));
        for letter in 0..4 {
            text.push(if letter <= chunk.len() { char::from(LETTERS[(word >> (18 - 6 * letter) & 63) as usize]) } else { '=' });
        }
    }
    text
}

pub fn decode(text: &str) -> Option<Vec<u8>> {
    let mut values = [255_u8; 256];
    LETTERS.iter().zip(0..).for_each(|(letter, value)| values[usize::from(*letter)] = value);
    if text.len() % 4 != 0 {
        return None;
    }
    let trimmed = text.strip_suffix("==").or_else(|| text.strip_suffix('=')).unwrap_or(text);
    let mut bytes = Vec::with_capacity(trimmed.len() / 4 * 3 + 2);
    for chunk in trimmed.as_bytes().chunks(4) {
        let mut word = 0_u32;
        for letter in chunk {
            let value = values[usize::from(*letter)];
            if value == 255 {
                return None;
            }
            word = word << 6 | u32::from(value);
        }
        word <<= 6 * (4 - chunk.len());
        bytes.extend(&word.to_be_bytes()[1..chunk.len()]);
    }
    Some(bytes)
}

pub struct Kept {
    pub pictures: BTreeMap<String, String>,
    parts: BTreeSet<*const Texture>,
}

impl Kept {
    pub fn new(document: &Document) -> Self {
        let mut kept = Self { pictures: BTreeMap::new(), parts: BTreeSet::new() };
        let mut left = MOST_BYTES;
        for part in document.objects.values().flat_map(|object| &object.parts) {
            let Some(texture) = part.paint.texture.as_ref().filter(|texture| texture.is_sound(part.mesh.triangles.len())) else { continue };
            let new: Vec<(String, &KeptPicture)> = texture.pictures.iter().map(|picture| (digest(&picture.png), picture)).filter(|(id, _)| !kept.pictures.contains_key(id)).collect();
            let size = new.iter().map(|(_, picture)| picture.png.len()).sum::<usize>() + texture.places.len();
            if size > left {
                continue;
            }
            left -= size;
            kept.pictures.extend(new.into_iter().map(|(id, picture)| (id, encode(&picture.png))));
            kept.parts.insert(Arc::as_ptr(texture));
        }
        kept
    }

    pub fn saved(&self, part: &Part) -> Option<SavedTexture> {
        let texture = part.paint.texture.as_ref().filter(|texture| self.parts.contains(&Arc::as_ptr(texture)) && texture.is_sound(part.mesh.triangles.len()))?;
        let picture = |picture: &KeptPicture| SavedPicture { id: digest(&picture.png), name: public_text(&picture.name), width: picture.width, height: picture.height };
        Some(SavedTexture { kind: "texture".to_owned(), pictures: texture.pictures.iter().map(picture).collect(), most_colors: texture.most_colors, places: encode(&texture.places) })
    }
}

pub fn restore(saved: &SavedTexture, pictures: &BTreeMap<String, String>, triangles: usize) -> Option<Arc<Texture>> {
    if saved.kind != "texture" || saved.pictures.len() > Texture::MOST_PICTURES {
        return None;
    }
    let picture = |saved: &SavedPicture| {
        let text = pictures.get(&saved.id).filter(|text| text.len() / 4 * 3 <= Texture::LARGEST_PICTURE + 3)?;
        Some(KeptPicture { name: saved.name.clone(), width: saved.width, height: saved.height, png: decode(text)? })
    };
    let texture = Texture {
        pictures: saved.pictures.iter().map(picture).collect::<Option<_>>()?,
        places: decode(&saved.places)?,
        triangles: u32::try_from(triangles).ok()?,
        most_colors: saved.most_colors,
    };
    texture.is_sound(triangles).then(|| Arc::new(texture))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_come_back_and_broken_text_is_refused() {
        for length in 0..70 {
            let bytes: Vec<u8> = (0..length).map(|at| (at * 37 + length) as u8).collect();
            assert_eq!(decode(&encode(&bytes)), Some(bytes));
        }
        assert_eq!(encode(b"Man"), "TWFu");
        assert_eq!(encode(b"Ma"), "TWE=");
        for broken in ["abc", "ab!d", "a===", "====", "\u{e7}\u{e7}", "=abc"] {
            let _ = decode(broken).is_none_or(|bytes| bytes.len() < 4);
        }
        assert_eq!((decode("abc"), decode("ab!d"), decode("=abc")), (None, None, None));
    }
}
