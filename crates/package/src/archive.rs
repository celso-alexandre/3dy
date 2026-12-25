use std::io::{self, Cursor, Read, Write};
use std::ops::Range;
use std::sync::mpsc;
use std::{mem, thread};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::limits::{DEFAULT_COMPRESSION_RATIO, DEFAULT_RATIO_CHECKED_ABOVE_BYTES};
use crate::{Limits, PackageError, name};

pub const LOCAL_SIGNATURE: &[u8; 4] = b"PK\x03\x04";
pub const CENTRAL_SIGNATURE: &[u8; 4] = b"PK\x01\x02";
pub const END_SIGNATURE: &[u8; 4] = b"PK\x05\x06";
pub const ZIP64_END_SIGNATURE: &[u8; 4] = b"PK\x06\x06";
pub const ZIP64_LOCATOR_SIGNATURE: &[u8; 4] = b"PK\x06\x07";
const DESCRIPTOR_SIGNATURE: &[u8; 4] = b"PK\x07\x08";

pub const LOCAL_LENGTH: usize = 30;
pub const CENTRAL_LENGTH: usize = 46;
pub const END_LENGTH: usize = 22;
pub const ZIP64_END_LENGTH: usize = 56;
pub const ZIP64_LOCATOR_LENGTH: usize = 20;

pub const FLAG_ENCRYPTED: u16 = 1;
pub const FLAG_DESCRIPTOR: u16 = 1 << 3;
pub const FLAG_UTF8: u16 = 1 << 11;
pub const EXTRA_ZIP64: u16 = 0x0001;
pub const EXTRA_ENCRYPTION: u16 = 0x9901;
const EXTRA_UNICODE_PATH: u16 = 0x7075;

pub const STORED: u16 = 0;
pub const DEFLATED: u16 = 8;

#[derive(Clone, Copy, Debug)]
pub enum OffsetField {
    Short(usize),
    Long(usize),
}

#[derive(Clone, Debug)]
pub struct Record {
    pub name: String,
    pub central: Range<usize>,
    pub local: Range<usize>,
    pub data: Range<usize>,
    pub offset_field: OffsetField,
    pub method: u16,
    pub flags: u16,
    pub checksum: u32,
    pub size: u64,
}

pub struct Archive {
    pub data: Vec<u8>,
    pub records: Vec<Record>,
    pub zip64_end: Option<Range<usize>>,
    pub end: Range<usize>,
}

pub struct Compressed {
    pub method: u16,
    pub checksum: u32,
    pub size: u32,
    pub data: Vec<u8>,
}

pub fn u16_at(data: &[u8], position: usize) -> Option<u16> {
    Some(u16::from_le_bytes(*data.get(position..)?.first_chunk()?))
}

pub fn u32_at(data: &[u8], position: usize) -> Option<u32> {
    Some(u32::from_le_bytes(*data.get(position..)?.first_chunk()?))
}

pub fn u64_at(data: &[u8], position: usize) -> Option<u64> {
    Some(u64::from_le_bytes(*data.get(position..)?.first_chunk()?))
}

pub fn extra_fields(extra: &[u8]) -> impl Iterator<Item = (u16, Range<usize>)> {
    let mut position = 0;
    std::iter::from_fn(move || {
        let identifier = u16_at(extra, position)?;
        let start = position + 4;
        let end = start + usize::from(u16_at(extra, position + 2)?);
        if end > extra.len() {
            return None;
        }
        position = end;
        Some((identifier, start..end))
    })
}

pub fn check_limit(limit: &'static str, found: u64, allowed: u64) -> Result<(), PackageError> {
    if found > allowed {
        return Err(PackageError::LimitExceeded {
            limit,
            found,
            allowed,
        });
    }
    Ok(())
}

struct Directory {
    count: u64,
    central: Range<usize>,
    zip64_end: Option<Range<usize>>,
    end: Range<usize>,
}

impl Archive {
    pub fn parse(data: Vec<u8>, limits: &Limits) -> Result<Self, PackageError> {
        check_limit("package size", data.len() as u64, limits.package_bytes)?;
        let directory = find_directory(&data)?;
        check_limit("number of entries", directory.count, limits.entries as u64)?;
        let mut records = Vec::new();
        let mut position = directory.central.start;
        let mut total = 0u64;
        for _ in 0..directory.count {
            let record = parse_record(
                &data[..directory.central.end],
                position,
                directory.central.start,
            )?;
            position = record.central.end;
            check_limit("entry size", record.size, limits.entry_bytes)?;
            total = total.saturating_add(record.size);
            check_limit("total unpacked size", total, limits.total_bytes)?;
            if record.size > limits.ratio_checked_above_bytes {
                let ratio = record.size.div_ceil(record.data.len().max(1) as u64);
                check_limit("compression ratio", ratio, limits.compression_ratio)?;
            }
            records.push(record);
        }
        if position != directory.central.end {
            return Err(PackageError::Damaged(
                "the entry count does not match the directory",
            ));
        }
        let mut areas: Vec<_> = records
            .iter()
            .map(|record| (record.local.start, record.local.end))
            .collect();
        areas.sort_unstable();
        if areas.windows(2).any(|pair| pair[0].1 > pair[1].0) {
            return Err(PackageError::Damaged("entries overlap"));
        }
        Ok(Self {
            data,
            records,
            zip64_end: directory.zip64_end,
            end: directory.end,
        })
    }

    pub fn unpack(&self, record: &Record) -> Result<Vec<u8>, PackageError> {
        self.stored(record).unpack()
    }

    pub fn stored<'a>(&'a self, record: &'a Record) -> Stored<'a> {
        Stored {
            name: &record.name,
            flags: record.flags,
            method: record.method,
            checksum: record.checksum,
            size: record.size,
            data: &self.data[record.data.clone()],
        }
    }
}

impl Compressed {
    pub fn stored<'a>(&'a self, name: &'a str) -> Stored<'a> {
        Stored {
            name,
            flags: 0,
            method: self.method,
            checksum: self.checksum,
            size: u64::from(self.size),
            data: &self.data,
        }
    }
}

pub struct Stored<'a> {
    pub name: &'a str,
    pub flags: u16,
    pub method: u16,
    pub checksum: u32,
    pub size: u64,
    pub data: &'a [u8],
}

impl Stored<'_> {
    pub fn unpack(&self) -> Result<Vec<u8>, PackageError> {
        self.read(|reader| {
            let mut unpacked = Vec::with_capacity(plausible_size(self.size, self.data.len()));
            reader.read_to_end(&mut unpacked)?;
            Ok(unpacked)
        })
    }

    pub fn read<T>(
        &self,
        work: impl FnOnce(&mut dyn Read) -> io::Result<T>,
    ) -> Result<T, PackageError> {
        let damaged = |reason: String| PackageError::DamagedEntry {
            entry: self.name.to_owned(),
            reason,
        };
        let unsupported = |reason| PackageError::UnsupportedEntry {
            entry: self.name.to_owned(),
            reason,
        };
        if self.flags & FLAG_ENCRYPTED != 0 {
            return Err(unsupported("it is encrypted"));
        }
        if self.method != STORED && self.method != DEFLATED {
            return Err(unsupported("unknown compression method"));
        }
        let (Ok(packed_size), Ok(size)) = (
            u32::try_from(self.data.len()),
            u32::try_from(self.size),
        ) else {
            return Err(unsupported("it is larger than 4 GiB"));
        };
        let mut header = Vec::with_capacity(LOCAL_LENGTH + 1);
        header.extend(LOCAL_SIGNATURE);
        for value in [20, 0, self.method, 0, 33] {
            header.extend(value.to_le_bytes());
        }
        for value in [self.checksum, packed_size, size, 1] {
            header.extend(value.to_le_bytes());
        }
        header.push(b'x');
        let mut stream = header.as_slice().chain(self.data);
        let file = zip::read::read_zipfile_from_stream(&mut stream)
            .map_err(|error| damaged(error.to_string()))?
            .ok_or_else(|| damaged("it cannot be read".into()))?;
        let mut limited = file.take(self.size + 1);
        let result = work(&mut limited).map_err(|error| damaged(error.to_string()))?;
        let mut rest = [0; 4096];
        while limited
            .read(&mut rest)
            .map_err(|error| damaged(error.to_string()))?
            > 0
        {}
        if limited.limit() != 1 {
            return Err(damaged("its size does not match the directory".into()));
        }
        Ok(result)
    }
}

pub fn compress(bytes: &[u8]) -> Result<Compressed, PackageError> {
    let packed = deflate(bytes)?;
    if packed.data.len() < bytes.len() && !is_rejected_when_read(&packed) {
        return Ok(packed);
    }
    Ok(Compressed {
        method: STORED,
        data: bytes.to_vec(),
        ..packed
    })
}

pub fn deflate(bytes: &[u8]) -> Result<Compressed, PackageError> {
    single_entry(CompressionMethod::Deflated, None, |writer| {
        writer.write_all(bytes)
    })
}

const STREAM_LEVEL: i64 = 3;
const STREAM_BLOCK: usize = 1 << 18;
const STREAM_BLOCKS: usize = 8;

pub type Produce<'a> = &'a (dyn Fn(&mut dyn Write) -> io::Result<()> + Sync);

pub fn pack(produce: Produce) -> Result<Compressed, PackageError> {
    let packed = pack_with(CompressionMethod::Deflated, produce)?;
    if is_rejected_when_read(&packed) {
        return pack_with(CompressionMethod::Stored, produce);
    }
    Ok(packed)
}

fn pack_with(method: CompressionMethod, produce: Produce) -> Result<Compressed, PackageError> {
    let level = (method == CompressionMethod::Deflated).then_some(STREAM_LEVEL);
    thread::scope(|scope| {
        let (sender, blocks) = mpsc::sync_channel::<Vec<u8>>(STREAM_BLOCKS);
        let producer = scope.spawn(move || {
            let mut writer = BlockWriter {
                block: Vec::with_capacity(STREAM_BLOCK),
                sender,
            };
            produce(&mut writer)?;
            writer.flush()
        });
        let packed = single_entry(method, level, |writer| {
            blocks
                .iter()
                .try_for_each(|block| writer.write_all(&block))
        });
        drop(blocks);
        match producer.join() {
            Ok(Ok(())) => packed,
            Ok(Err(error)) => Err(packed.err().unwrap_or(PackageError::Io(error))),
            Err(panic) => std::panic::resume_unwind(panic),
        }
    })
}

struct BlockWriter {
    block: Vec<u8>,
    sender: mpsc::SyncSender<Vec<u8>>,
}

impl Write for BlockWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.block.len() == STREAM_BLOCK {
            self.flush()?;
        }
        let taken = bytes.len().min(STREAM_BLOCK - self.block.len());
        self.block.extend_from_slice(&bytes[..taken]);
        Ok(taken)
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.block.is_empty() {
            return Ok(());
        }
        let block = mem::replace(&mut self.block, Vec::with_capacity(STREAM_BLOCK));
        self.sender
            .send(block)
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "compression stopped"))
    }
}

fn is_rejected_when_read(packed: &Compressed) -> bool {
    let size = u64::from(packed.size);
    packed.method == DEFLATED
        && size > DEFAULT_RATIO_CHECKED_ABOVE_BYTES
        && size.div_ceil(packed.data.len().max(1) as u64) > DEFAULT_COMPRESSION_RATIO
}

fn single_entry(
    method: CompressionMethod,
    level: Option<i64>,
    fill: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> Result<Compressed, PackageError> {
    let failed = |error: zip::result::ZipError| PackageError::Io(io::Error::other(error));
    let too_large = || PackageError::Unsupported("an entry is larger than 4 GiB");
    let options = SimpleFileOptions::default()
        .compression_method(method)
        .compression_level(level);
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    writer.start_file("x", options).map_err(failed)?;
    fill(&mut writer)?;
    let mut single = writer.finish().map_err(failed)?.into_inner();
    let directory = find_directory(&single)?;
    let record = parse_record(
        &single[..directory.central.end],
        directory.central.start,
        directory.central.start,
    )?;
    let size = u32::try_from(record.size)
        .ok()
        .filter(|size| *size < u32::MAX)
        .ok_or_else(too_large)?;
    single.truncate(record.data.end);
    single.drain(..record.data.start);
    single.shrink_to_fit();
    Ok(Compressed {
        method: record.method,
        checksum: record.checksum,
        size,
        data: single,
    })
}

fn plausible_size(declared: u64, packed: usize) -> usize {
    let largest = (packed as u64).saturating_mul(1032).saturating_add(64);
    usize::try_from(declared.min(largest)).unwrap_or(0)
}

fn find_directory(data: &[u8]) -> Result<Directory, PackageError> {
    let last = data
        .len()
        .checked_sub(END_LENGTH)
        .ok_or(PackageError::NotAnArchive)?;
    let first = last.saturating_sub(usize::from(u16::MAX));
    let mut fallback = None;
    let mut exact = None;
    for position in (first..=last)
        .rev()
        .filter(|position| data[*position..].starts_with(END_SIGNATURE))
    {
        let comment = usize::from(u16_at(data, position + 20).unwrap_or(0));
        let end = position + END_LENGTH + comment;
        if end == data.len() {
            exact = Some(position..end);
            break;
        }
        if end < data.len() && fallback.is_none() {
            fallback = Some(position..end);
        }
    }
    let end = exact.or(fallback).ok_or(PackageError::NotAnArchive)?;
    let truncated = || PackageError::Damaged("the directory is incomplete");
    let short = |offset| u16_at(data, end.start + offset).ok_or_else(truncated);
    let long = |offset| u32_at(data, end.start + offset).ok_or_else(truncated);
    let (disk, central_disk, disk_count, count) = (short(4)?, short(6)?, short(8)?, short(10)?);
    let (size, offset) = (long(12)?, long(16)?);
    let mut directory = Directory {
        count: count.into(),
        central: 0..0,
        zip64_end: None,
        end: end.clone(),
    };
    let (mut central_size, mut central_offset) = (u64::from(size), u64::from(offset));
    let locator = end.start.checked_sub(ZIP64_LOCATOR_LENGTH);
    let mut barrier = end.start;
    if let Some(locator) =
        locator.filter(|locator| data[*locator..].starts_with(ZIP64_LOCATOR_SIGNATURE))
    {
        let start = u64_at(data, locator + 8)
            .and_then(|start| usize::try_from(start).ok())
            .ok_or_else(truncated)?;
        let record_end = start
            .checked_add(ZIP64_END_LENGTH)
            .filter(|record_end| *record_end <= locator);
        let record = start..record_end.ok_or_else(truncated)?;
        if !data[record.clone()].starts_with(ZIP64_END_SIGNATURE) {
            return Err(PackageError::Damaged("the zip64 directory is missing"));
        }
        let long = |offset| u64_at(data, start + offset).ok_or_else(truncated);
        let (count64, size64, offset64) = (long(32)?, long(40)?, long(48)?);
        if long(24)? != count64
            || u32_at(data, start + 16) != Some(0)
            || u32_at(data, start + 20) != Some(0)
        {
            return Err(PackageError::Unsupported("it is split into several files"));
        }
        if (count != u16::MAX && u64::from(count) != count64)
            || (size != u32::MAX && u64::from(size) != size64)
            || (offset != u32::MAX && u64::from(offset) != offset64)
        {
            return Err(PackageError::Damaged("the two directories disagree"));
        }
        directory.count = count64;
        (central_size, central_offset) = (size64, offset64);
        barrier = start;
        directory.zip64_end = Some(record);
    } else if disk != 0 || central_disk != 0 || disk_count != count {
        return Err(PackageError::Unsupported("it is split into several files"));
    }
    let central_end = central_offset
        .checked_add(central_size)
        .filter(|central_end| *central_end <= barrier as u64);
    let central_end = central_end.ok_or_else(truncated)?;
    directory.central = central_offset as usize..central_end as usize;
    Ok(directory)
}

fn parse_record(data: &[u8], start: usize, central_start: usize) -> Result<Record, PackageError> {
    let truncated = || PackageError::Damaged("the directory is incomplete");
    let central = data.get(start..).ok_or_else(truncated)?;
    if !central.starts_with(CENTRAL_SIGNATURE) {
        return Err(truncated());
    }
    let short = |offset| u16_at(central, offset).ok_or_else(truncated);
    let long = |offset| u32_at(central, offset).ok_or_else(truncated);
    let (flags, method, checksum) = (short(8)?, short(10)?, long(16)?);
    let mut packed_size = u64::from(long(20)?);
    let mut size = u64::from(long(24)?);
    let name_end = CENTRAL_LENGTH + usize::from(short(28)?);
    let extra_end = name_end + usize::from(short(30)?);
    let end = extra_end + usize::from(short(32)?);
    let mut offset = u64::from(long(42)?);
    let central = central.get(..end).ok_or_else(truncated)?;
    let raw_name = &central[CENTRAL_LENGTH..name_end];
    let extra = &central[name_end..extra_end];

    let mut offset_field = OffsetField::Short(42);
    let mut unicode_name = None;
    let mut zip64_seen = false;
    for (identifier, range) in extra_fields(extra) {
        let field = &extra[range.clone()];
        if identifier == EXTRA_ZIP64 && !zip64_seen {
            zip64_seen = true;
            let missing = || PackageError::Damaged("a zip64 size is missing");
            let mut position = 0;
            for value in [&mut size, &mut packed_size] {
                if *value == u64::from(u32::MAX) {
                    *value = u64_at(field, position).ok_or_else(missing)?;
                    position += 8;
                }
            }
            if offset == u64::from(u32::MAX) {
                offset = u64_at(field, position).ok_or_else(missing)?;
                offset_field = OffsetField::Long(name_end + range.start + position);
            }
        }
        if identifier == EXTRA_UNICODE_PATH
            && field.first() == Some(&1)
            && u32_at(field, 1) == Some(checksum_of(raw_name))
        {
            unicode_name = std::str::from_utf8(&field[5..]).ok().map(str::to_owned);
        }
    }

    let name = name::normalize(&unicode_name.unwrap_or_else(|| name::decode(raw_name)))?;
    let damaged = |reason: &str| PackageError::DamagedEntry {
        entry: name.clone(),
        reason: reason.into(),
    };
    let outside = || damaged("its data is outside the package");
    let body = &data[..central_start];
    let local_start = usize::try_from(offset)
        .ok()
        .filter(|offset| *offset < central_start)
        .ok_or_else(outside)?;
    let local = &body[local_start..];
    if !local.starts_with(LOCAL_SIGNATURE) {
        return Err(damaged("its header is missing"));
    }
    let local_name_end = LOCAL_LENGTH + usize::from(u16_at(local, 26).ok_or_else(outside)?);
    let local_extra_end = local_name_end + usize::from(u16_at(local, 28).ok_or_else(outside)?);
    if local.get(LOCAL_LENGTH..local_name_end) != Some(raw_name) || u16_at(local, 8) != Some(method)
    {
        return Err(damaged("its header disagrees with the directory"));
    }
    let data_start = local_start + local_extra_end;
    let data_end = usize::try_from(packed_size)
        .ok()
        .and_then(|packed_size| data_start.checked_add(packed_size))
        .filter(|data_end| *data_end <= central_start)
        .ok_or_else(outside)?;
    let descriptor = match flags & FLAG_DESCRIPTOR {
        0 => 0,
        _ => descriptor_length(&body[data_end..], checksum, packed_size, size),
    };
    Ok(Record {
        central: start..start + end,
        local: local_start..data_end + descriptor,
        data: data_start..data_end,
        offset_field,
        method,
        flags,
        checksum,
        size,
        name,
    })
}

fn descriptor_length(after: &[u8], checksum: u32, packed_size: u64, size: u64) -> usize {
    let signature = if after.starts_with(DESCRIPTOR_SIGNATURE) {
        4
    } else {
        0
    };
    for start in [signature, 0] {
        if u32_at(after, start) != Some(checksum) {
            continue;
        }
        if u64_at(after, start + 4) == Some(packed_size) && u64_at(after, start + 12) == Some(size)
        {
            return start + 20;
        }
        if u32_at(after, start + 4).map(u64::from) == Some(packed_size)
            && u32_at(after, start + 8).map(u64::from) == Some(size)
        {
            return start + 12;
        }
    }
    0
}

fn checksum_of(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(u32::MAX, |checksum, byte| {
        (0..8).fold(checksum ^ u32::from(*byte), |value, _| {
            value >> 1 ^ (0xEDB8_8320 & (value & 1).wrapping_neg())
        })
    })
}
