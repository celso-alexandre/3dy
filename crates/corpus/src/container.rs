use std::collections::BTreeMap;
use std::io::{Cursor, Read};

use crate::digest;

pub const LARGEST_ENTRY: u64 = 2 << 30;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryFact {
    pub method: u16,
    pub checksum: u32,
    pub compressed: u64,
    pub size: u64,
    pub stored: String,
    pub content: String,
}

#[derive(Clone, Debug)]
pub struct CentralEntry {
    pub name: Vec<u8>,
    pub method: u16,
    pub checksum: u32,
    pub compressed: u64,
    pub size: u64,
    pub offset: u64,
}

pub type Contents = (BTreeMap<String, Vec<u8>>, BTreeMap<String, EntryFact>);

pub type Versions = (BTreeMap<String, Vec<u8>>, BTreeMap<String, EntryFact>, Vec<(String, Vec<u8>)>);

pub struct Container {
    bytes: Vec<u8>,
    pub central: Vec<CentralEntry>,
}

fn number(bytes: &[u8], at: usize, width: usize) -> Option<u64> {
    let slice = bytes.get(at..at.checked_add(width)?)?;
    Some(slice.iter().rev().fold(0, |value, byte| value << 8 | u64::from(*byte)))
}

fn end_record(bytes: &[u8]) -> Option<usize> {
    let last = bytes.len().checked_sub(22)?;
    (last.saturating_sub(65_535)..=last).rev().find(|at| bytes[*at..].starts_with(b"PK\x05\x06"))
}

pub fn central_directory(bytes: &[u8]) -> Option<Vec<CentralEntry>> {
    let end = end_record(bytes)?;
    let mut count = number(bytes, end + 10, 2)?;
    let mut at = number(bytes, end + 16, 4)?;
    if (count == 0xFFFF || at == 0xFFFF_FFFF) && end >= 20 && bytes[end - 20..].starts_with(b"PK\x06\x07") {
        let wide = usize::try_from(number(bytes, end - 12, 8)?).ok()?;
        if bytes.get(wide..)?.starts_with(b"PK\x06\x06") {
            count = number(bytes, wide + 32, 8)?;
            at = number(bytes, wide + 48, 8)?;
        }
    }
    let mut at = usize::try_from(at).ok()?;
    let mut entries = Vec::new();
    for _ in 0..count {
        if !bytes.get(at..)?.starts_with(b"PK\x01\x02") {
            return None;
        }
        let name_length = number(bytes, at + 28, 2)? as usize;
        let extra_length = number(bytes, at + 30, 2)? as usize;
        let comment_length = number(bytes, at + 32, 2)? as usize;
        let mut entry = CentralEntry {
            name: bytes.get(at + 46..at + 46 + name_length)?.to_vec(),
            method: number(bytes, at + 10, 2)? as u16,
            checksum: number(bytes, at + 16, 4)? as u32,
            compressed: number(bytes, at + 20, 4)?,
            size: number(bytes, at + 24, 4)?,
            offset: number(bytes, at + 42, 4)?,
        };
        let extra = bytes.get(at + 46 + name_length..at + 46 + name_length + extra_length)?;
        widen(&mut entry, extra);
        entries.push(entry);
        at += 46 + name_length + extra_length + comment_length;
    }
    Some(entries)
}

fn widen(entry: &mut CentralEntry, extra: &[u8]) {
    let mut at = 0;
    while let (Some(kind), Some(length)) = (number(extra, at, 2), number(extra, at + 2, 2)) {
        if kind == 1 {
            let mut field = at + 4;
            for value in [&mut entry.size, &mut entry.compressed, &mut entry.offset] {
                if *value == 0xFFFF_FFFF
                    && let Some(wide) = number(extra, field, 8)
                {
                    *value = wide;
                    field += 8;
                }
            }
        }
        at += 4 + length as usize;
    }
}

pub fn identity(central: &[CentralEntry]) -> String {
    let mut lines: Vec<String> = central
        .iter()
        .map(|entry| format!("{}\0{:08x}\0{}", String::from_utf8_lossy(&entry.name), entry.checksum, entry.size))
        .collect();
    lines.sort();
    digest::of(lines.join("\n").as_bytes())[..16].to_owned()
}

impl Container {
    pub fn read(bytes: Vec<u8>) -> Result<Self, String> {
        let central = central_directory(&bytes).ok_or("no central directory")?;
        Ok(Self { bytes, central })
    }

    fn stored(&self, entry: &CentralEntry) -> Option<&[u8]> {
        let at = usize::try_from(entry.offset).ok()?;
        if !self.bytes.get(at..)?.starts_with(b"PK\x03\x04") {
            return None;
        }
        let start = at + 30 + number(&self.bytes, at + 26, 2)? as usize + number(&self.bytes, at + 28, 2)? as usize;
        self.bytes.get(start..start.checked_add(usize::try_from(entry.compressed).ok()?)?)
    }

    pub fn contents(&self) -> Result<Contents, String> {
        self.versions().map(|(contents, facts, _)| (contents, facts))
    }

    pub fn versions(&self) -> Result<Versions, String> {
        let (mut contents, mut facts, mut hidden) = (BTreeMap::new(), BTreeMap::new(), Vec::new());
        let mut archive = zip::ZipArchive::new(Cursor::new(self.bytes.as_slice())).map_err(|error| error.to_string())?;
        for entry in &self.central {
            let name = String::from_utf8_lossy(&entry.name).into_owned();
            if name.ends_with('/') {
                continue;
            }
            if entry.size > LARGEST_ENTRY {
                return Err("entry too large".to_owned());
            }
            let stored = self.stored(entry).ok_or("entry outside the file")?;
            let repeated = self.central.iter().filter(|other| other.name == entry.name).count() > 1;
            let content = if repeated {
                let alone = alone(entry, stored);
                read_first(&mut zip::ZipArchive::new(Cursor::new(alone.as_slice())).map_err(|error| error.to_string())?, "x", entry.size)?
            } else {
                read_first(&mut archive, &name, entry.size)?
            };
            let fact = EntryFact {
                method: entry.method,
                checksum: entry.checksum,
                compressed: entry.compressed,
                size: entry.size,
                stored: digest::of(stored),
                content: digest::of(&content),
            };
            facts.insert(name.clone(), fact);
            if let Some(older) = contents.insert(name.clone(), content) {
                hidden.push((name, older));
            }
        }
        Ok((contents, facts, hidden))
    }
}

fn read_first(archive: &mut zip::ZipArchive<Cursor<&[u8]>>, name: &str, size: u64) -> Result<Vec<u8>, String> {
    let mut content = Vec::with_capacity(size as usize);
    archive.by_name(name).map_err(|error| error.to_string())?.take(LARGEST_ENTRY).read_to_end(&mut content).map_err(|error| error.to_string())?;
    Ok(content)
}

fn alone(entry: &CentralEntry, stored: &[u8]) -> Vec<u8> {
    let mut common = vec![20, 0, 0, 0];
    common.extend(entry.method.to_le_bytes());
    common.extend([0; 4]);
    common.extend(entry.checksum.to_le_bytes());
    common.extend((entry.compressed as u32).to_le_bytes());
    common.extend((entry.size as u32).to_le_bytes());
    common.extend([1, 0, 0, 0]);
    let mut file = b"PK\x03\x04".to_vec();
    file.extend(&common);
    file.push(b'x');
    file.extend(stored);
    let central = file.len() as u32;
    file.extend(b"PK\x01\x02\x14\x00");
    file.extend(&common);
    file.extend([0; 14]);
    file.push(b'x');
    let end = file.len() as u32;
    file.extend(b"PK\x05\x06\0\0\0\0\x01\0\x01\0");
    file.extend((end - central).to_le_bytes());
    file.extend(central.to_le_bytes());
    file.extend([0; 2]);
    file
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_names_are_all_read() {
        let entries: Vec<(String, Vec<u8>)> = [("a.txt", "first"), ("b.txt", "second"), ("c.txt", "third")].map(|(name, text)| (name.to_owned(), text.repeat(50).into_bytes())).to_vec();
        let mut file = crate::generate::pack(&entries, false, false);
        while let Some(at) = file.windows(5).position(|window| window == b"b.txt") {
            file[at] = b'a';
        }
        let (contents, _, hidden) = Container::read(file).unwrap().versions().unwrap();
        assert_eq!(contents["a.txt"], b"second".repeat(50));
        assert_eq!(hidden, [("a.txt".to_owned(), b"first".repeat(50))]);
        assert_eq!(contents["c.txt"], b"third".repeat(50));
    }
}
