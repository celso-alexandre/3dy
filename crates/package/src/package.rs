use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use crate::archive::{self, Archive, Compressed, OffsetField, Record};
use crate::{Limits, PackageError, name};

const PARALLEL_BYTES: usize = 1 << 20;

#[derive(Clone)]
enum Content {
    Original(usize),
    Edited {
        original: Option<usize>,
        bytes: Arc<[u8]>,
    },
    Packed {
        original: Option<usize>,
        packed: Arc<Compressed>,
    },
}

impl Content {
    fn original(&self) -> Option<usize> {
        match self {
            Self::Original(original) => Some(*original),
            Self::Edited { original, .. } | Self::Packed { original, .. } => *original,
        }
    }
}

#[derive(Clone)]
pub struct PackedEntry(Arc<Compressed>);

impl PackedEntry {
    pub fn new(
        produce: &(dyn Fn(&mut dyn Write) -> io::Result<()> + Sync),
    ) -> Result<Self, PackageError> {
        Ok(Self(Arc::new(archive::pack(produce)?)))
    }

    pub fn packed_size(&self) -> usize {
        self.0.data.len()
    }
}

#[derive(Clone)]
struct Entry {
    name: String,
    content: Content,
}

#[derive(Clone, Default)]
pub struct Package {
    archive: Option<Arc<Archive>>,
    entries: Vec<Entry>,
    exact: HashMap<String, usize>,
    folded: HashMap<String, usize>,
    chosen: Vec<usize>,
}

impl fmt::Debug for Package {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Package")
            .field("entries", &self.entries.len())
            .finish_non_exhaustive()
    }
}

impl Package {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn read(path: &Path) -> Result<Self, PackageError> {
        Self::read_with_limits(path, &Limits::default())
    }

    pub fn read_with_limits(path: &Path, limits: &Limits) -> Result<Self, PackageError> {
        let metadata = fs::metadata(path)?;
        if !metadata.is_file() {
            return Err(
                io::Error::new(io::ErrorKind::InvalidInput, "it is not a regular file").into(),
            );
        }
        archive::check_limit("package size", metadata.len(), limits.package_bytes)?;
        let mut data = Vec::with_capacity(
            usize::try_from(metadata.len())
                .unwrap_or(0)
                .saturating_add(1),
        );
        crate::door::open(path)?
            .take(limits.package_bytes.saturating_add(1))
            .read_to_end(&mut data)?;
        Self::from_bytes(data, limits)
    }

    pub fn from_bytes(data: Vec<u8>, limits: &Limits) -> Result<Self, PackageError> {
        let archive = Archive::parse(data, limits)?;
        let entries = archive
            .records
            .iter()
            .enumerate()
            .map(|(position, record)| Entry {
                name: record.name.clone(),
                content: Content::Original(position),
            })
            .collect();
        let mut package = Self {
            archive: Some(Arc::new(archive)),
            entries,
            ..Self::default()
        };
        package.index();
        package.chosen = package
            .repeated_names()
            .iter()
            .filter_map(|name| copy_read_by_other_apps(&package.entries, name))
            .collect();
        package.index();
        Ok(package)
    }

    pub fn entries(&self) -> impl Iterator<Item = &str> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(position, entry)| self.exact.get(&entry.name) == Some(position))
            .map(|(_, entry)| entry.name.as_str())
    }

    pub fn repeated(&self) -> Vec<(String, bool)> {
        let is_same = |first: &Entry, second: &Entry| match (
            self.original(first),
            self.original(second),
        ) {
            (Some((_, first)), Some((_, second))) => {
                (first.checksum, first.size) == (second.checksum, second.size)
            }
            _ => false,
        };
        self.repeated_names()
            .into_iter()
            .map(|name| {
                let copies: Vec<&Entry> = self.copies_of(&name).collect();
                let differ = copies.windows(2).any(|pair| !is_same(pair[0], pair[1]));
                (name, differ)
            })
            .collect()
    }

    pub fn other_copies(&self, entry: &str) -> Result<Vec<Vec<u8>>, PackageError> {
        let name = name::normalize(entry)?;
        let read = self.exact.get(&name).copied();
        self.entries
            .iter()
            .enumerate()
            .filter(|(position, entry)| entry.name == name && Some(*position) != read)
            .map(|(_, entry)| match (&entry.content, &self.archive) {
                (Content::Edited { bytes, .. }, _) => Ok(bytes.to_vec()),
                (Content::Original(original), Some(archive)) => {
                    archive.unpack(&archive.records[*original])
                }
                (Content::Packed { packed, .. }, _) => packed.stored(&name).unpack(),
                (Content::Original(_), None) => Err(PackageError::MissingEntry(name.clone())),
            })
            .collect()
    }

    fn copies_of<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Entry> {
        self.entries.iter().filter(move |entry| entry.name == name)
    }

    fn repeated_names(&self) -> Vec<String> {
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for entry in &self.entries {
            *counts.entry(&entry.name).or_default() += 1;
        }
        let mut names: Vec<String> = counts
            .into_iter()
            .filter(|(_, count)| *count > 1)
            .map(|(name, _)| name.to_owned())
            .collect();
        names.sort();
        names
    }

    pub fn contains(&self, entry: &str) -> bool {
        name::normalize(entry).is_ok_and(|name| self.find(&name).is_some())
    }

    pub fn size(&self, entry: &str) -> Option<u64> {
        let position = self.find(&name::normalize(entry).ok()?)?;
        Some(match &self.entries[position].content {
            Content::Edited { bytes, .. } => bytes.len() as u64,
            Content::Packed { packed, .. } => packed.size.into(),
            Content::Original(original) => self.archive.as_ref()?.records[*original].size,
        })
    }

    pub fn bytes(&self, entry: &str) -> Result<Vec<u8>, PackageError> {
        let name = name::normalize(entry)?;
        let position = self.find(&name).ok_or(PackageError::MissingEntry(name))?;
        match &self.entries[position].content {
            Content::Edited { bytes, .. } => Ok(bytes.to_vec()),
            Content::Packed { packed, .. } => packed.stored(entry).unpack(),
            Content::Original(original) => match &self.archive {
                Some(archive) => archive.unpack(&archive.records[*original]),
                None => Err(PackageError::MissingEntry(entry.into())),
            },
        }
    }

    pub fn read_entry<T>(
        &self,
        entry: &str,
        work: impl FnOnce(&mut dyn Read) -> io::Result<T>,
    ) -> Result<T, PackageError> {
        let name = name::normalize(entry)?;
        let position = self.find(&name).ok_or(PackageError::MissingEntry(name))?;
        match (&self.entries[position].content, &self.archive) {
            (Content::Edited { bytes, .. }, _) => Ok(work(&mut &bytes[..])?),
            (Content::Packed { packed, .. }, _) => packed.stored(entry).read(work),
            (Content::Original(original), Some(archive)) => {
                archive.stored(&archive.records[*original]).read(work)
            }
            (Content::Original(_), None) => Err(PackageError::MissingEntry(entry.into())),
        }
    }

    pub fn set(&mut self, entry: &str, bytes: Vec<u8>) {
        self.put(entry, |package, original| {
            match original.filter(|original| package.is_original(*original, &bytes)) {
                Some(original) => Content::Original(original),
                None => Content::Edited {
                    original,
                    bytes: bytes.into(),
                },
            }
        });
    }

    pub fn set_packed(&mut self, entry: &str, PackedEntry(packed): PackedEntry) {
        self.put(entry, |package, original| {
            let is_same = |original: &usize| {
                package.archive.as_ref().is_some_and(|archive| {
                    let record = &archive.records[*original];
                    (record.checksum, record.size) == (packed.checksum, u64::from(packed.size))
                })
            };
            match original.filter(is_same) {
                Some(original) => Content::Original(original),
                None => Content::Packed { original, packed },
            }
        });
    }

    fn put(&mut self, entry: &str, content: impl FnOnce(&Self, Option<usize>) -> Content) {
        let name = name::normalize(entry).unwrap_or_else(|_| entry.into());
        let Some(position) = self.find(&name) else {
            let position = self.entries.len();
            let content = content(self, None);
            self.exact.insert(name.clone(), position);
            self.folded.insert(name.to_ascii_lowercase(), position);
            self.entries.push(Entry { name, content });
            return;
        };
        let original = self.entries[position].content.original();
        self.entries[position].content = content(self, original);
        let name = self.entries[position].name.clone();
        let mut current = 0..;
        let count = self.entries.len();
        self.entries
            .retain(|entry| current.next() == Some(position) || entry.name != name);
        if self.entries.len() != count {
            self.index();
        }
    }

    pub fn remove(&mut self, entry: &str) {
        let Some(position) = name::normalize(entry)
            .ok()
            .and_then(|name| self.find(&name))
        else {
            return;
        };
        let name = self.entries[position].name.clone();
        self.entries.retain(|entry| entry.name != name);
        self.index();
    }

    pub fn write(&self, path: &Path) -> Result<(), PackageError> {
        self.write_when(path, &|| Ok(()))
    }

    pub fn write_when(
        &self,
        path: &Path,
        may_replace: &dyn Fn() -> io::Result<()>,
    ) -> Result<(), PackageError> {
        let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let permissions = fs::metadata(&target)
            .ok()
            .map(|metadata| metadata.permissions());
        if permissions.as_ref().is_some_and(fs::Permissions::readonly) {
            return Err(
                io::Error::new(io::ErrorKind::PermissionDenied, "the file is read-only").into(),
            );
        }
        if let Some(door) = crate::door::door(&target) {
            let mut writing = door.write(&target)?;
            let mut writer = BufWriter::with_capacity(1 << 20, writing.file());
            self.write_into(&mut writer)?;
            writer.flush()?;
            drop(writer);
            may_replace()?;
            return Ok(writing.replace()?);
        }
        let folder = match target.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
            _ => PathBuf::from("."),
        };
        let (temporary, file) = Temporary::create(&folder)?;
        let mut writer = BufWriter::with_capacity(1 << 20, file);
        self.write_into(&mut writer)?;
        let file = writer
            .into_inner()
            .map_err(io::IntoInnerError::into_error)?;
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)?;
        }
        file.sync_all()?;
        drop(file);
        may_replace()?;
        temporary.replace(&target)?;
        #[cfg(unix)]
        if let Ok(folder) = File::open(&folder) {
            let _ = folder.sync_all();
        }
        Ok(())
    }

    pub(crate) fn write_into(&self, output: &mut impl Write) -> Result<(), PackageError> {
        let mut compressed = self.compress_edited()?;
        let mut order: Vec<usize> = (0..self.entries.len()).collect();
        order.sort_by_key(|position| match self.original(&self.entries[*position]) {
            Some((_, record)) => record.local.start,
            None => usize::MAX,
        });
        let mut directory = vec![Vec::new(); self.entries.len()];
        let mut offset = 0u64;
        for position in order {
            let entry = &self.entries[position];
            let original = self.original(entry);
            let fresh = compressed[position].take();
            let packed = match &entry.content {
                Content::Packed { packed, .. } => Some(packed.as_ref()),
                _ => fresh.as_ref(),
            };
            directory[position] = match (&entry.content, original, packed) {
                (Content::Original(_), Some((archive, record)), _) => {
                    output.write_all(&archive.data[record.local.clone()])?;
                    let central = moved_central(
                        &archive.data[record.central.clone()],
                        record.offset_field,
                        offset,
                    )?;
                    offset += record.local.len() as u64;
                    central
                }
                (_, original, Some(packed)) => {
                    let headers =
                        Headers::new(&entry.name, original, packed, short_offset(offset)?)?;
                    output.write_all(&headers.local)?;
                    output.write_all(&packed.data)?;
                    offset += (headers.local.len() + packed.data.len()) as u64;
                    headers.central
                }
                _ => return Err(PackageError::MissingEntry(entry.name.clone())),
            };
        }
        for central in &directory {
            output.write_all(central)?;
        }
        let size = directory.iter().map(|central| central.len() as u64).sum();
        output.write_all(&self.end_of_directory(offset, size))?;
        output.flush()?;
        Ok(())
    }

    fn index(&mut self) {
        self.exact.clear();
        self.folded.clear();
        for (position, entry) in self.entries.iter().enumerate() {
            self.exact.insert(entry.name.clone(), position);
            self.folded
                .insert(entry.name.to_ascii_lowercase(), position);
        }
        for (position, entry) in self.entries.iter().enumerate() {
            let original = entry.content.original();
            if original.is_some_and(|original| self.chosen.contains(&original)) {
                self.exact.insert(entry.name.clone(), position);
            }
        }
    }

    fn find(&self, name: &str) -> Option<usize> {
        self.exact
            .get(name)
            .or_else(|| self.folded.get(&name.to_ascii_lowercase()))
            .copied()
    }

    fn is_original(&self, original: usize, bytes: &[u8]) -> bool {
        self.archive.as_ref().is_some_and(|archive| {
            let record = &archive.records[original];
            record.size == bytes.len() as u64
                && archive
                    .unpack(record)
                    .is_ok_and(|unpacked| unpacked == bytes)
        })
    }

    fn original(&self, entry: &Entry) -> Option<(&Archive, &Record)> {
        let position = entry.content.original()?;
        let archive = self.archive.as_deref()?;
        Some((archive, archive.records.get(position)?))
    }

    fn compress_edited(&self) -> Result<Vec<Option<Compressed>>, PackageError> {
        let mut jobs = Vec::new();
        let mut total = 0;
        for (position, entry) in self.entries.iter().enumerate() {
            if !matches!(entry.content, Content::Original(_)) {
                name::normalize(&entry.name)?;
            }
            if let Content::Edited { bytes, .. } = &entry.content {
                total += bytes.len();
                jobs.push((position, bytes));
            }
        }
        jobs.sort_by_key(|(_, bytes)| std::cmp::Reverse(bytes.len()));
        let workers = match total {
            0..PARALLEL_BYTES => 1,
            _ => thread::available_parallelism()
                .map_or(1, usize::from)
                .min(jobs.len())
                .min(8),
        };
        let next = AtomicUsize::new(0);
        let results = Mutex::new(Vec::with_capacity(jobs.len()));
        let work = || {
            while let Some((position, bytes)) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
                let result = archive::compress(bytes);
                results
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push((*position, result));
            }
        };
        thread::scope(|scope| {
            for _ in 1..workers {
                scope.spawn(work);
            }
            work();
        });
        let mut compressed: Vec<Option<Compressed>> = self.entries.iter().map(|_| None).collect();
        for (position, result) in results.into_inner().unwrap_or_else(PoisonError::into_inner) {
            compressed[position] = Some(result?);
        }
        Ok(compressed)
    }

    fn end_of_directory(&self, offset: u64, size: u64) -> Vec<u8> {
        let count = self.entries.len() as u64;
        let archive = self.archive.as_deref();
        let original_end = archive.map(|archive| &archive.data[archive.end.clone()]);
        let original_zip64 =
            archive.and_then(|archive| Some(&archive.data[archive.zip64_end.clone()?]));
        let fits = count < u64::from(u16::MAX)
            && offset < u64::from(u32::MAX)
            && size < u64::from(u32::MAX);
        let mut output = Vec::new();
        if original_zip64.is_some() || !fits {
            match original_zip64 {
                Some(original) => {
                    output.extend(archive::ZIP64_END_SIGNATURE);
                    output.extend((archive::ZIP64_END_LENGTH as u64 - 12).to_le_bytes());
                    output.extend(&original[12..24]);
                }
                None => {
                    output.extend(archive::ZIP64_END_SIGNATURE);
                    output.extend((archive::ZIP64_END_LENGTH as u64 - 12).to_le_bytes());
                    output.extend([45, 0, 45, 0]);
                    output.extend([0; 8]);
                }
            }
            for value in [count, count, size, offset] {
                output.extend(value.to_le_bytes());
            }
            output.extend(archive::ZIP64_LOCATOR_SIGNATURE);
            output.extend([0; 4]);
            output.extend((offset + size).to_le_bytes());
            output.extend(1u32.to_le_bytes());
        }
        let keeps_marker = |position, length| {
            original_zip64.is_some()
                && original_end.is_some_and(|end: &[u8]| {
                    end[position..position + length]
                        .iter()
                        .all(|byte| *byte == 0xFF)
                })
        };
        output.extend(archive::END_SIGNATURE);
        output.extend([0; 4]);
        for position in [8, 10] {
            let value = u16::try_from(count)
                .ok()
                .filter(|_| !keeps_marker(position, 2))
                .unwrap_or(u16::MAX);
            output.extend(value.to_le_bytes());
        }
        for (position, value) in [(12, size), (16, offset)] {
            let value = u32::try_from(value)
                .ok()
                .filter(|_| !keeps_marker(position, 4))
                .unwrap_or(u32::MAX);
            output.extend(value.to_le_bytes());
        }
        output.extend(original_end.map_or(&[0, 0][..], |end| &end[20..]));
        output
    }
}

struct Headers {
    local: Vec<u8>,
    central: Vec<u8>,
}

impl Headers {
    fn new(
        name: &str,
        original: Option<(&Archive, &Record)>,
        packed: &Compressed,
        offset: u32,
    ) -> Result<Self, PackageError> {
        let packed_size = u32::try_from(packed.data.len())
            .map_err(|_| PackageError::Unsupported("an entry is larger than 4 GiB"))?;
        let mut template = Template::default();
        match original {
            Some((archive, record)) => template.keep(archive, record),
            None => {
                template.raw_name = name.as_bytes().to_vec();
                template.flags = if name.is_ascii() {
                    0
                } else {
                    archive::FLAG_UTF8
                };
            }
        }
        let too_long = |_| PackageError::UnsafeName(name.chars().take(200).collect());
        let name_length = u16::try_from(template.raw_name.len()).map_err(too_long)?;

        let mut common = Vec::with_capacity(26);
        for value in [20, template.flags, packed.method] {
            common.extend(value.to_le_bytes());
        }
        common.extend(template.modified);
        for value in [packed.checksum, packed_size, packed.size] {
            common.extend(value.to_le_bytes());
        }
        common.extend(name_length.to_le_bytes());

        let mut local = archive::LOCAL_SIGNATURE.to_vec();
        local.extend(&common);
        local.extend((template.local_extra.len() as u16).to_le_bytes());
        local.extend(&template.raw_name);
        local.extend(&template.local_extra);

        let mut central = archive::CENTRAL_SIGNATURE.to_vec();
        central.extend(template.made_by);
        central.extend(&common);
        central.extend((template.central_extra.len() as u16).to_le_bytes());
        central.extend((template.comment.len() as u16).to_le_bytes());
        central.extend([0; 2]);
        central.extend(template.attributes);
        central.extend(offset.to_le_bytes());
        central.extend(&template.raw_name);
        central.extend(&template.central_extra);
        central.extend(&template.comment);
        Ok(Self { local, central })
    }
}

struct Template {
    made_by: [u8; 2],
    flags: u16,
    modified: [u8; 4],
    attributes: [u8; 6],
    raw_name: Vec<u8>,
    local_extra: Vec<u8>,
    central_extra: Vec<u8>,
    comment: Vec<u8>,
}

impl Default for Template {
    fn default() -> Self {
        Self {
            made_by: [20, 0],
            flags: 0,
            modified: [0, 0, 33, 0],
            attributes: [0; 6],
            raw_name: Vec::new(),
            local_extra: Vec::new(),
            central_extra: Vec::new(),
            comment: Vec::new(),
        }
    }
}

impl Template {
    fn keep(&mut self, archive: &Archive, record: &Record) {
        let central = &archive.data[record.central.clone()];
        let length = |position| usize::from(archive::u16_at(central, position).unwrap_or(0));
        let name_end = archive::CENTRAL_LENGTH + length(28);
        let extra_end = name_end + length(30);
        self.made_by.copy_from_slice(&central[4..6]);
        self.modified.copy_from_slice(&central[12..16]);
        self.attributes.copy_from_slice(&central[36..42]);
        self.flags = record.flags & archive::FLAG_UTF8;
        self.raw_name = central[archive::CENTRAL_LENGTH..name_end].to_vec();
        self.central_extra = kept_extra(&central[name_end..extra_end]);
        self.comment = central[extra_end..].to_vec();
        let local_extra = record.local.start + archive::LOCAL_LENGTH + self.raw_name.len();
        self.local_extra = kept_extra(&archive.data[local_extra..record.data.start]);
    }
}

fn kept_extra(extra: &[u8]) -> Vec<u8> {
    archive::extra_fields(extra)
        .filter(|(identifier, _)| {
            ![archive::EXTRA_ZIP64, archive::EXTRA_ENCRYPTION].contains(identifier)
        })
        .flat_map(|(_, range)| &extra[range.start - 4..range.end])
        .copied()
        .collect()
}

fn short_offset(offset: u64) -> Result<u32, PackageError> {
    u32::try_from(offset)
        .ok()
        .filter(|offset| *offset < u32::MAX)
        .ok_or(PackageError::Unsupported(
            "the package would be larger than 4 GiB",
        ))
}

fn moved_central(central: &[u8], field: OffsetField, offset: u64) -> Result<Vec<u8>, PackageError> {
    let mut central = central.to_vec();
    match field {
        OffsetField::Short(position) => {
            central[position..position + 4].copy_from_slice(&short_offset(offset)?.to_le_bytes());
        }
        OffsetField::Long(position) => {
            central[position..position + 8].copy_from_slice(&offset.to_le_bytes())
        }
    }
    Ok(central)
}

struct Temporary {
    path: PathBuf,
    replaced: bool,
}

impl Temporary {
    fn create(folder: &Path) -> io::Result<(Self, File)> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let number = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = folder.join(format!(".3dy-{}-{number}.tmp", std::process::id()));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => {
                    return Ok((
                        Self {
                            path,
                            replaced: false,
                        },
                        file,
                    ));
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
    }

    fn replace(mut self, target: &Path) -> io::Result<()> {
        fs::rename(&self.path, target)?;
        self.replaced = true;
        Ok(())
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        if !self.replaced {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests;

fn copy_read_by_other_apps(entries: &[Entry], wanted: &str) -> Option<usize> {
    let names: Vec<String> = entries
        .iter()
        .map(|entry| entry.name.to_ascii_lowercase())
        .collect();
    let mut order: Vec<usize> = (0..names.len()).collect();
    let sink = |order: &mut [usize], mut parent: usize, end: usize| loop {
        let mut child = 2 * parent + 1;
        if child >= end {
            break;
        }
        if child + 1 < end && names[order[child]] < names[order[child + 1]] {
            child += 1;
        }
        if names[order[parent]] >= names[order[child]] {
            break;
        }
        order.swap(parent, child);
        parent = child;
    };
    let count = order.len();
    for parent in (0..count / 2).rev() {
        sink(&mut order, parent, count);
    }
    for end in (1..count).rev() {
        order.swap(0, end);
        sink(&mut order, 0, end);
    }
    let folded = wanted.to_ascii_lowercase();
    let (mut low, mut high) = (0, count);
    while low < high {
        let middle = low + (high - 1 - low) / 2;
        let found = order[middle];
        match names[found].cmp(&folded) {
            std::cmp::Ordering::Equal => return (entries[found].name == wanted).then_some(found),
            std::cmp::Ordering::Less => low = middle + 1,
            std::cmp::Ordering::Greater => high = middle,
        }
    }
    None
}
