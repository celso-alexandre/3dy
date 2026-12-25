use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use crate::{KeptPicture, Mesh, Paint, PartPaint, Texture};

#[derive(Clone, Debug, Default)]
pub struct Shared {
    meshes: Vec<Arc<Mesh>>,
    paints: Vec<Arc<PartPaint>>,
    known: HashMap<usize, u32>,
}

thread_local! {
    static ACTIVE: RefCell<Option<Shared>> = const { RefCell::new(None) };
}

struct Before(Option<Shared>);

impl Drop for Before {
    fn drop(&mut self) {
        ACTIVE.set(self.0.take());
    }
}

pub fn with_shared<Result>(shared: Shared, work: impl FnOnce() -> Result) -> (Result, Shared) {
    let before = Before(ACTIVE.replace(Some(shared)));
    let result = work();
    let shared = ACTIVE.take().unwrap_or_default();
    drop(before);
    (result, shared)
}

pub trait Heavy: Sized {
    fn list(shared: &mut Shared) -> &mut Vec<Arc<Self>>;
}

impl Heavy for Mesh {
    fn list(shared: &mut Shared) -> &mut Vec<Arc<Self>> {
        &mut shared.meshes
    }
}

impl Heavy for PartPaint {
    fn list(shared: &mut Shared) -> &mut Vec<Arc<Self>> {
        &mut shared.paints
    }
}

pub fn serialize<Value: Heavy, Out: serde::Serializer>(value: &Arc<Value>, out: Out) -> Result<Out::Ok, Out::Error> {
    let position = ACTIVE.with_borrow_mut(|shared| {
        let shared = shared.as_mut()?;
        let address = Arc::as_ptr(value) as usize;
        if let Some(known) = shared.known.get(&address) {
            return Some(*known);
        }
        let list = Value::list(shared);
        let position = u32::try_from(list.len()).ok()?;
        list.push(value.clone());
        shared.known.insert(address, position);
        Some(position)
    });
    out.serialize_u32(position.ok_or_else(|| serde::ser::Error::custom("shapes need a place of their own"))?)
}

pub fn deserialize<'de, Value: Heavy, In: serde::Deserializer<'de>>(from: In) -> Result<Arc<Value>, In::Error> {
    let position: u32 = serde::Deserialize::deserialize(from)?;
    let found = ACTIVE.with_borrow_mut(|shared| Value::list(shared.as_mut()?).get(position as usize).cloned());
    found.ok_or_else(|| serde::de::Error::custom("a shape is missing"))
}

fn put(out: &mut Vec<u8>, number: usize) {
    out.extend((number as u64).to_le_bytes());
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn bytes(&mut self, count: usize) -> Option<&'a [u8]> {
        let (own, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(own)
    }

    fn number(&mut self) -> Option<usize> {
        usize::try_from(u64::from_le_bytes(self.bytes(8)?.try_into().ok()?)).ok()
    }

    fn words(&mut self, count: usize) -> Option<impl Iterator<Item = [u8; 4]> + 'a> {
        let bytes = self.bytes(count.checked_mul(4)?)?;
        Some(bytes.chunks_exact(4).map(|word| [word[0], word[1], word[2], word[3]]))
    }

    fn triples<Value>(&mut self, read: fn([u8; 4]) -> Value) -> Option<Vec<[Value; 3]>> {
        let count = self.number()?;
        let mut words = self.words(count.checked_mul(3)?)?.map(read);
        (0..count).map(|_| Some([words.next()?, words.next()?, words.next()?])).collect()
    }

    fn text(&mut self) -> Option<Vec<u8>> {
        let length = self.number()?;
        Some(self.bytes(length)?.to_vec())
    }

    fn texture(&mut self) -> Option<Option<Arc<Texture>>> {
        let mut pictures = Vec::new();
        for _ in 0..self.number()? {
            let name = String::from_utf8(self.text()?).ok()?;
            let [width, height] = [self.number()?, self.number()?].map(|side| u32::try_from(side).ok());
            pictures.push(KeptPicture { name, width: width?, height: height?, png: self.text()? });
        }
        if pictures.is_empty() {
            return Some(None);
        }
        let places = self.text()?;
        let (triangles, most_colors) = (u32::try_from(self.number()?).ok()?, u8::try_from(self.number()?).ok()?);
        Some(Some(Arc::new(Texture { pictures, places, triangles, most_colors })))
    }

    fn paint(&mut self) -> Option<Paint> {
        let count = self.number()?;
        let mut texts = Vec::new();
        for _ in 0..count {
            let length = self.number()?;
            texts.push(std::str::from_utf8(self.bytes(length)?).ok()?.into());
        }
        let count = self.number()?;
        let codes = self.words(count)?.map(u32::from_le_bytes).collect();
        Paint::from_raw(texts, codes)
    }
}

fn put_paint(out: &mut Vec<u8>, paint: &Paint) {
    put(out, paint.texts().count());
    for text in paint.texts() {
        put(out, text.len());
        out.extend(text.as_bytes());
    }
    put(out, paint.codes().len());
    out.extend(paint.codes().flat_map(u32::to_le_bytes));
}

fn put_text(out: &mut Vec<u8>, bytes: &[u8]) {
    put(out, bytes.len());
    out.extend(bytes);
}

fn put_texture(out: &mut Vec<u8>, texture: Option<&Texture>) {
    put(out, texture.map_or(0, |texture| texture.pictures.len()));
    let Some(texture) = texture.filter(|texture| !texture.pictures.is_empty()) else { return };
    for picture in &texture.pictures {
        put_text(out, picture.name.as_bytes());
        [picture.width, picture.height].into_iter().for_each(|side| put(out, side as usize));
        put_text(out, &picture.png);
    }
    put_text(out, &texture.places);
    put(out, texture.triangles as usize);
    put(out, usize::from(texture.most_colors));
}

impl Shared {
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put(&mut out, self.meshes.len());
        for mesh in &self.meshes {
            put(&mut out, mesh.vertices.len());
            out.extend(mesh.vertices.iter().flatten().flat_map(|value| value.to_le_bytes()));
            put(&mut out, mesh.triangles.len());
            out.extend(mesh.triangles.iter().flatten().flat_map(|value| value.to_le_bytes()));
        }
        put(&mut out, self.paints.len());
        for paint in &self.paints {
            [&paint.color, &paint.support, &paint.seam, &paint.fuzzy, &paint.finished].into_iter().for_each(|paint| put_paint(&mut out, paint));
            put_texture(&mut out, paint.texture.as_deref());
        }
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let mut reader = Reader(bytes);
        let mut shared = Self::default();
        for _ in 0..reader.number()? {
            let mesh = Mesh { vertices: reader.triples(f32::from_le_bytes)?, triangles: reader.triples(u32::from_le_bytes)? };
            let count = mesh.vertices.len();
            if mesh.triangles.iter().flatten().any(|corner| *corner as usize >= count) {
                return None;
            }
            shared.meshes.push(Arc::new(mesh));
        }
        for _ in 0..reader.number()? {
            let paint = PartPaint {
                color: reader.paint()?,
                support: reader.paint()?,
                seam: reader.paint()?,
                fuzzy: reader.paint()?,
                finished: reader.paint()?,
                texture: reader.texture()?,
            };
            shared.paints.push(Arc::new(paint));
        }
        reader.0.is_empty().then_some(shared)
    }

    pub fn reuse<'a>(&mut self, known: impl Iterator<Item = &'a crate::Part>) {
        for part in known {
            for own in self.meshes.iter_mut().filter(|own| !Arc::ptr_eq(own, &part.mesh) && **own == part.mesh) {
                *own = part.mesh.clone();
            }
            for own in self.paints.iter_mut().filter(|own| !Arc::ptr_eq(own, &part.paint) && **own == part.paint) {
                *own = part.paint.clone();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Serialize, serde::Deserialize)]
    struct Both(#[serde(with = "super")] Arc<Mesh>, #[serde(with = "super")] Arc<Mesh>, #[serde(with = "super")] Arc<PartPaint>);

    #[test]
    fn shapes_are_kept_once_and_come_back_equal() {
        let mesh = Arc::new(Mesh { vertices: vec![[0.1, 2.0, 3.0]; 3], triangles: vec![[0, 1, 2]] });
        let mut painted = PartPaint::default();
        painted.color.set(3, "4C");
        painted.seam.set(0, "8");
        let picture = KeptPicture { name: "look.png".into(), width: 20, height: 10, png: vec![1, 2, 3] };
        painted.texture = Some(Arc::new(Texture { pictures: vec![picture], places: vec![7; 5], triangles: 1, most_colors: 4 }));
        let paint = Arc::new(painted);
        let both = Both(mesh.clone(), mesh.clone(), paint.clone());
        assert!(serde_json::to_vec(&both).is_err());
        let (text, shared) = with_shared(Shared::default(), || serde_json::to_vec(&both).expect("written"));
        let bytes = shared.to_bytes();
        let read = Shared::from_bytes(&bytes).expect("read");
        let (back, _) = with_shared(read, || serde_json::from_slice::<Both>(&text).expect("read"));
        assert!(Arc::ptr_eq(&back.0, &back.1));
        assert_eq!((back.0, back.2), (mesh, paint));
        for length in 0..bytes.len() {
            assert!(Shared::from_bytes(&bytes[..length]).is_none());
        }
    }
}
