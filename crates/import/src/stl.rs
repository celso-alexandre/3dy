use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

use crate::raw::{FARTHEST, MOST_TRIANGLES, Raw};
use crate::{ImportError, Note};

#[derive(Clone, Copy, Default)]
pub struct Mixer(u64);

impl Hasher for Mixer {
    fn finish(&self) -> u64 {
        self.0 ^ self.0 >> 29
    }

    fn write(&mut self, bytes: &[u8]) {
        for part in bytes.chunks(4) {
            let value = part.iter().fold(0u64, |value, byte| value << 8 | u64::from(*byte));
            self.0 = (self.0.rotate_left(23) ^ value).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        }
    }
}

pub type Mixed = BuildHasherDefault<Mixer>;

#[derive(Default)]
struct Corners {
    known: HashMap<[u32; 3], u32, Mixed>,
    raw: Raw,
    dropped: usize,
}

impl Corners {
    fn add(&mut self, corners: [[f32; 3]; 3]) {
        if !corners.iter().flatten().all(|value| value.is_finite() && f64::from(value.abs()) < FARTHEST) {
            self.dropped += 1;
            return;
        }
        let triangle = corners.map(|point| {
            let key = point.map(|value| (value + 0.0).to_bits());
            *self.known.entry(key).or_insert_with(|| {
                self.raw.points.push(point.map(f64::from));
                self.raw.points.len() as u32 - 1
            })
        });
        self.raw.triangles.push(triangle);
    }
}

fn is_text(bytes: &[u8]) -> bool {
    let start = bytes.iter().position(|byte| !byte.is_ascii_whitespace()).unwrap_or(0);
    let rest = &bytes[start..];
    if !rest.get(..5).is_some_and(|word| word.eq_ignore_ascii_case(b"solid")) {
        return false;
    }
    let count = bytes.get(80..84).map(|count| u32::from_le_bytes([count[0], count[1], count[2], count[3]]));
    if count.is_some_and(|count| 84 + 50 * u64::from(count) == bytes.len() as u64) {
        return false;
    }
    let head = &rest[..rest.len().min(4096)];
    let has = |word: &[u8]| head.windows(word.len()).any(|part| part.eq_ignore_ascii_case(word));
    has(b"facet") || has(b"endsolid")
}

pub fn read(bytes: &[u8], notes: &mut Vec<Note>) -> Result<Raw, ImportError> {
    let mut corners = Corners::default();
    if is_text(bytes) { read_text(bytes, &mut corners)? } else { read_binary(bytes, &mut corners, notes)? }
    if corners.dropped > 0 {
        notes.push(Note::InvalidTriangles { count: corners.dropped });
    }
    Ok(corners.raw)
}

fn read_binary(bytes: &[u8], corners: &mut Corners, notes: &mut Vec<Note>) -> Result<(), ImportError> {
    let (Some(count), Some(body)) = (bytes.get(80..84), bytes.get(84..)) else { return Err(ImportError::NotThisKind) };
    let promised = u32::from_le_bytes([count[0], count[1], count[2], count[3]]) as usize;
    let present = body.len() / 50;
    if present == 0 {
        return Err(if promised == 0 { ImportError::Empty } else { ImportError::NotThisKind });
    }
    let count = promised.min(present);
    if promised > present {
        if promised / 2 > present {
            return Err(ImportError::NotThisKind);
        }
        notes.push(Note::Truncated { missing: promised - present });
    }
    if count > MOST_TRIANGLES {
        return Err(ImportError::TooLarge);
    }
    let number = |record: &[u8], at: usize| f32::from_le_bytes([record[at], record[at + 1], record[at + 2], record[at + 3]]);
    corners.raw.triangles.reserve(count);
    for record in body.as_chunks::<50>().0.iter().take(count) {
        corners.add(std::array::from_fn(|corner| std::array::from_fn(|axis| number(record, 12 + corner * 12 + axis * 4))));
    }
    Ok(())
}

fn read_text(bytes: &[u8], corners: &mut Corners) -> Result<(), ImportError> {
    let text = String::from_utf8_lossy(bytes);
    let mut words = text.split_ascii_whitespace();
    let mut found = Vec::with_capacity(3);
    while let Some(word) = words.next() {
        if word.eq_ignore_ascii_case("vertex") {
            let mut number = || words.next().and_then(|word| word.parse::<f32>().ok()).unwrap_or(f32::NAN);
            found.push([number(), number(), number()]);
        } else if word.eq_ignore_ascii_case("endloop") || word.eq_ignore_ascii_case("endfacet") {
            for last in 2..found.len() {
                corners.add([found[0], found[last - 1], found[last]]);
            }
            found.clear();
            if corners.raw.triangles.len() > MOST_TRIANGLES {
                return Err(ImportError::TooLarge);
            }
        }
    }
    Ok(())
}
