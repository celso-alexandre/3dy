use std::collections::BTreeMap;
use std::io::Cursor;
use std::ops::Range;

use zip::ZipArchive;

use super::*;
use crate::archive::{FLAG_DESCRIPTOR, FLAG_ENCRYPTED, FLAG_UTF8, STORED};
use crate::random::Random;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Descriptor {
    #[default]
    None,
    Signed,
    Unsigned,
    Zip64,
}

#[derive(Clone, Default)]
struct Source {
    raw_name: Vec<u8>,
    bytes: Vec<u8>,
    flags: u16,
    descriptor: Descriptor,
    zip64: bool,
    extra: Vec<u8>,
    comment: Vec<u8>,
    gap: usize,
    declared_size: Option<u64>,
    stored: bool,
}

impl Source {
    fn new(name: &str, bytes: &[u8]) -> Self {
        Self {
            raw_name: name.as_bytes().to_vec(),
            bytes: bytes.to_vec(),
            ..Self::default()
        }
    }
}

#[derive(Default)]
struct Built {
    data: Vec<u8>,
    locals: Vec<Range<usize>>,
    centrals: Vec<Range<usize>>,
}

fn build(sources: &[Source], zip64_end: bool, comment: &[u8]) -> Built {
    let mut built = Built::default();
    let mut central = Vec::new();
    for source in sources {
        built.data.extend(vec![0xAA; source.gap]);
        let offset = built.data.len();
        let mut packed = archive::deflate(&source.bytes).unwrap();
        if source.stored {
            (packed.method, packed.data) = (STORED, source.bytes.clone());
        }
        let size = source.declared_size.unwrap_or(source.bytes.len() as u64);
        let flags = source.flags
            | if source.descriptor == Descriptor::None {
                0
            } else {
                FLAG_DESCRIPTOR
            };
        let mut common = Vec::new();
        for value in [20, flags, packed.method, 0x6123, 0x5A21] {
            common.extend(value.to_le_bytes());
        }
        let mut local = [archive::LOCAL_SIGNATURE.as_slice(), &common].concat();
        if source.descriptor == Descriptor::None {
            local.extend(packed.checksum.to_le_bytes());
            local.extend((packed.data.len() as u32).to_le_bytes());
            local.extend((size as u32).to_le_bytes());
        } else {
            local.extend([0; 12]);
        }
        local.extend((source.raw_name.len() as u16).to_le_bytes());
        local.extend((source.extra.len() as u16).to_le_bytes());
        local.extend(&source.raw_name);
        local.extend(&source.extra);
        local.extend(&packed.data);
        if source.descriptor != Descriptor::None {
            if source.descriptor != Descriptor::Unsigned {
                local.extend(b"PK\x07\x08");
            }
            local.extend(packed.checksum.to_le_bytes());
            for value in [packed.data.len() as u64, size] {
                let width = if source.descriptor == Descriptor::Zip64 {
                    8
                } else {
                    4
                };
                local.extend(&value.to_le_bytes()[..width]);
            }
        }
        built.data.extend(&local);
        built.locals.push(offset..built.data.len());

        let start = central.len();
        central.extend(archive::CENTRAL_SIGNATURE);
        central.extend([30, 3]);
        central.extend(&common);
        central.extend(packed.checksum.to_le_bytes());
        let mut extra = Vec::new();
        let sizes = [packed.data.len() as u64, size, offset as u64];
        if source.zip64 {
            extra.extend(archive::EXTRA_ZIP64.to_le_bytes());
            extra.extend(24u16.to_le_bytes());
            for value in [sizes[1], sizes[0], sizes[2]] {
                extra.extend(value.to_le_bytes());
            }
        }
        extra.extend(&source.extra);
        let field = |value: u64| if source.zip64 { u32::MAX } else { value as u32 };
        central.extend(field(sizes[0]).to_le_bytes());
        central.extend(field(sizes[1]).to_le_bytes());
        central.extend((source.raw_name.len() as u16).to_le_bytes());
        central.extend((extra.len() as u16).to_le_bytes());
        central.extend((source.comment.len() as u16).to_le_bytes());
        central.extend([0, 0, 1, 0, 0, 0, 0xA4, 0x81]);
        central.extend(field(sizes[2]).to_le_bytes());
        central.extend(&source.raw_name);
        central.extend(&extra);
        central.extend(&source.comment);
        built.centrals.push(start..central.len());
    }
    let offset = built.data.len();
    for range in &mut built.centrals {
        *range = range.start + offset..range.end + offset;
    }
    built.data.extend(&central);
    if zip64_end {
        let record = built.data.len() as u64;
        built.data.extend(archive::ZIP64_END_SIGNATURE);
        built.data.extend(44u64.to_le_bytes());
        built.data.extend([45, 3, 45, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        for value in [sources.len(), sources.len(), central.len(), offset] {
            built.data.extend((value as u64).to_le_bytes());
        }
        built.data.extend(archive::ZIP64_LOCATOR_SIGNATURE);
        built.data.extend([0; 4]);
        built.data.extend(record.to_le_bytes());
        built.data.extend(1u32.to_le_bytes());
    }
    built.data.extend(archive::END_SIGNATURE);
    built.data.extend([0; 4]);
    let count = if zip64_end {
        u16::MAX
    } else {
        sources.len() as u16
    };
    built.data.extend(count.to_le_bytes());
    built.data.extend(count.to_le_bytes());
    let end = if zip64_end {
        [u32::MAX; 2]
    } else {
        [central.len() as u32, offset as u32]
    };
    built.data.extend(end[0].to_le_bytes());
    built.data.extend(end[1].to_le_bytes());
    built.data.extend((comment.len() as u16).to_le_bytes());
    built.data.extend(comment);
    built
}

fn plain(sources: &[Source]) -> Vec<u8> {
    build(sources, false, b"").data
}

fn open(data: Vec<u8>) -> Result<Package, PackageError> {
    Package::from_bytes(data, &Limits::default())
}

fn written(package: &Package) -> Vec<u8> {
    let mut output = Vec::new();
    package.write_into(&mut output).unwrap();
    output
}

fn random_content(random: &mut Random) -> Vec<u8> {
    let length = random.below(3000);
    match random.below(3) {
        0 => random.bytes(length),
        1 => (0..length)
            .map(|_| b"<vertex x='0123456789'/>"[random.below(24)])
            .collect(),
        _ => vec![b'a'; random.below(20)],
    }
}

fn random_sources(random: &mut Random) -> Vec<Source> {
    (0..random.below(12))
        .map(|position| {
            let mut raw_name = format!(
                "{}/{position}-{}",
                ["3D", "Metadata", "façade"][random.below(3)],
                random.below(100)
            )
            .into_bytes();
            match random.below(8) {
                0 => raw_name.insert(0, b'/'),
                1 => {
                    raw_name = raw_name
                        .iter()
                        .map(|byte| if *byte == b'/' { b'\\' } else { *byte })
                        .collect()
                }
                2 => raw_name.push(0x87),
                _ => {}
            }
            let descriptors = [
                Descriptor::None,
                Descriptor::Signed,
                Descriptor::Unsigned,
                Descriptor::Zip64,
            ];
            Source {
                raw_name,
                bytes: random_content(random),
                flags: [0, FLAG_UTF8][random.below(2)],
                descriptor: descriptors[random.below(4)],
                zip64: random.below(4) == 0,
                extra: if random.below(3) == 0 {
                    b"UT\x05\x00\x01abcd".to_vec()
                } else {
                    Vec::new()
                },
                comment: if random.below(5) == 0 {
                    b"note".to_vec()
                } else {
                    Vec::new()
                },
                gap: 0,
                declared_size: None,
                stored: random.below(4) == 0,
            }
        })
        .collect()
}

fn temporary_folder(label: &str) -> PathBuf {
    let folder =
        std::env::temp_dir().join(format!("slicer-package-{label}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    folder
}

#[test]
fn unedited_packages_are_written_byte_for_byte() {
    let mut random = Random::new(3);
    for round in 0..3000 {
        let sources = random_sources(&mut random);
        let built = build(
            &sources,
            round % 3 == 0,
            if round % 5 == 0 {
                b"PK\x05\x06 comment"
            } else {
                b""
            },
        );
        let package = open(built.data.clone()).unwrap();
        assert_eq!(package.entries().count(), sources.len());
        for (name, source) in package.entries().zip(&sources) {
            assert_eq!(package.bytes(name).unwrap(), source.bytes);
        }
        assert_eq!(written(&package), built.data);
    }
}

#[test]
fn random_edits_match_a_simple_map_and_keep_the_rest_raw() {
    let mut random = Random::new(4);
    for round in 0..2000 {
        let sources = random_sources(&mut random);
        let built = build(&sources, round % 3 == 0, b"");
        let mut package = open(built.data.clone()).unwrap();
        let names: Vec<String> = package.entries().map(str::to_owned).collect();
        let mut expected: BTreeMap<String, Vec<u8>> = names
            .iter()
            .cloned()
            .zip(sources.iter().map(|source| source.bytes.clone()))
            .collect();
        let mut edited = vec![false; sources.len()];
        for _ in 0..random.below(8) {
            let position = random.below(sources.len() + 3);
            let name = names
                .get(position)
                .cloned()
                .unwrap_or_else(|| format!("New/{position}.json"));
            if let Some(edited) = edited.get_mut(position) {
                *edited = true;
            }
            if random.below(3) == 0 {
                package.remove(&name);
                expected.remove(&name);
            } else {
                let bytes = random_content(&mut random);
                package.set(&name, bytes.clone());
                expected.insert(name, bytes);
            }
        }
        let output = written(&package);
        for reopened in [&package, &open(output.clone()).unwrap()] {
            assert_eq!(reopened.entries().count(), expected.len());
            for (name, bytes) in &expected {
                assert_eq!(&reopened.bytes(name).unwrap(), bytes);
            }
        }
        for position in (0..sources.len()).filter(|position| !edited[*position]) {
            let local = &built.data[built.locals[position].clone()];
            assert!(output.windows(local.len()).any(|window| window == local));
        }
        let mut independent = ZipArchive::new(Cursor::new(&output)).unwrap();
        assert_eq!(independent.len(), expected.len());
        for position in 0..independent.len() {
            let mut bytes = Vec::new();
            independent
                .by_index(position)
                .unwrap()
                .read_to_end(&mut bytes)
                .unwrap();
            assert!(expected.values().any(|content| *content == bytes));
        }
    }
}

#[test]
fn damaged_archives_never_panic_and_stay_bounded() {
    let mut random = Random::new(5);
    let limits = Limits {
        entry_bytes: 1 << 20,
        total_bytes: 4 << 20,
        ..Limits::default()
    };
    let mut accepted = 0;
    for round in 0..20_000 {
        let sources = random_sources(&mut random);
        let mut data = build(&sources, round % 3 == 0, b"").data;
        let directory = data.len().saturating_sub(sources.len() * 90 + 100);
        match random.below(4) {
            0 => data.truncate(random.below(data.len() + 1)),
            1 => {
                let start = random.below(data.len());
                let end = (start + 1 + random.below(40)).min(data.len());
                data.drain(start..end);
            }
            _ => {
                for _ in 0..1 + random.below(6) {
                    let start = if random.below(2) == 0 { directory } else { 0 };
                    let position = start + random.below(data.len() - start);
                    data[position] = [0, 1, 0xFF, random.next() as u8][random.below(4)];
                }
            }
        }
        let Ok(package) = Package::from_bytes(data, &limits) else {
            continue;
        };
        accepted += 1;
        let contents: Vec<_> = package
            .entries()
            .map(|name| (name.to_owned(), package.bytes(name).ok()))
            .collect();
        assert!(
            contents
                .iter()
                .flat_map(|(_, bytes)| bytes)
                .all(|bytes| bytes.len() <= 1 << 20)
        );
        let reopened = Package::from_bytes(written(&package), &limits).unwrap();
        for (name, bytes) in contents {
            assert_eq!(reopened.bytes(&name).ok(), bytes);
        }
    }
    assert!(accepted > 1000);
}

#[test]
fn every_truncation_is_rejected() {
    let sources = [
        Source::new("3D/3dmodel.model", b"<model/>"),
        Source::new("Metadata/a", &[7; 500]),
    ];
    for zip64 in [false, true] {
        let data = build(&sources, zip64, b"").data;
        for length in 0..data.len() {
            assert!(open(data[..length].to_vec()).is_err(), "{length}");
        }
    }
}

#[test]
fn names_are_found_in_any_spelling() {
    let old = Source {
        raw_name: b"Metadata\\fa\x87ade.png".to_vec(),
        bytes: b"old".to_vec(),
        ..Source::default()
    };
    let package = open(plain(&[Source::new("/3D/3dmodel.model", b"model"), old])).unwrap();
    assert_eq!(
        package.entries().collect::<Vec<_>>(),
        ["3D/3dmodel.model", "Metadata/façade.png"]
    );
    for name in [
        "3D/3dmodel.model",
        "/3D/3dmodel.model",
        "3d/3DModel.model",
        "3D\\3dmodel.model",
    ] {
        assert_eq!(package.bytes(name).unwrap(), b"model");
    }
    assert_eq!(package.bytes("Metadata/façade.png").unwrap(), b"old");
    assert!(matches!(
        package.bytes("other"),
        Err(PackageError::MissingEntry(_))
    ));
    assert!(!package.contains("../3D/3dmodel.model"));
}

#[test]
fn unicode_path_field_is_used_only_with_a_matching_checksum() {
    let field = |checksum: u32| {
        let mut extra = [0x75, 0x70, 12, 0, 1].to_vec();
        extra.extend(checksum.to_le_bytes());
        extra.extend("façade".as_bytes());
        extra
    };
    let checksum = archive::compress(b"fa_ade").unwrap().checksum;
    for (checksum, name) in [(checksum, "façade"), (checksum ^ 1, "fa_ade")] {
        let source = Source {
            extra: field(checksum),
            ..Source::new("fa_ade", b"x")
        };
        let package = open(plain(&[source])).unwrap();
        assert_eq!(package.entries().collect::<Vec<_>>(), [name]);
    }
}

const READ_BY_ORCA: [(&str, usize); 10] = [
    (
        "Metadata/z8.png [Content_Types].xml zz/x1 Metadata/A5.png 3D/_rels/3dmodel.model.rels Metadata/c14.png Metadata/C18.png Metadata/a1.png Metadata/C3.png Metadata/c21.png Metadata/y22.png Metadata/X20.png Metadata/Z19.png Metadata/b23.png zz/x0 3D/Objects/part_1.model 3D/Objects/part_1.model 3D/Objects/part_1.model Metadata/B4.png Metadata/c12.png Metadata/x10.png Metadata/C11.png _rels/.rels Metadata/y2.png Metadata/X16.png Metadata/b15.png Metadata/y6.png Metadata/X9.png Metadata/B7.png 3D/Objects/part_1.model Metadata/y13.png 3D/3dmodel.model Metadata/y17.png Metadata/A0.png",
        0,
    ),
    (
        "Metadata/b2.png Metadata/A12.png Metadata/a11.png 3D/Objects/part_1.model 3D/Objects/part_1.model Metadata/y1.png Metadata/Y6.png 3D/_rels/3dmodel.model.rels Metadata/B10.png Metadata/B5.png Metadata/A13.png Metadata/x8.png Metadata/B3.png 3D/3dmodel.model zz/x0 Metadata/b9.png [Content_Types].xml Metadata/X14.png Metadata/Z16.png Metadata/B17.png 3D/Objects/part_1.model Metadata/A7.png Metadata/b0.png Metadata/a15.png Metadata/B4.png _rels/.rels",
        1,
    ),
    (
        "_rels/.rels Metadata/z1.png 3D/_rels/3dmodel.model.rels 3D/Objects/part_1.model 3D/Objects/part_1.model [Content_Types].xml Metadata/b0.png 3D/3dmodel.model",
        1,
    ),
    (
        "Metadata/B16.png 3D/Objects/part_1.model Metadata/b7.png Metadata/B10.png Metadata/Y5.png Metadata/C0.png [Content_Types].xml Metadata/X3.png zz/x1 Metadata/X8.png Metadata/y11.png zz/x0 Metadata/x14.png Metadata/X6.png Metadata/Z15.png Metadata/z2.png 3D/Objects/part_1.model 3D/Objects/part_1.model 3D/_rels/3dmodel.model.rels Metadata/x13.png 3D/3dmodel.model _rels/.rels Metadata/B4.png Metadata/c1.png Metadata/C17.png Metadata/a9.png Metadata/C12.png",
        1,
    ),
    (
        "[Content_Types].xml _rels/.rels Metadata/B3.png zz/x1 Metadata/a7.png zz/x0 3D/Objects/part_1.model Metadata/b0.png Metadata/A8.png 3D/_rels/3dmodel.model.rels 3D/Objects/part_1.model Metadata/Z1.png Metadata/A2.png 3D/3dmodel.model Metadata/b5.png Metadata/c4.png 3D/Objects/part_1.model Metadata/b6.png",
        1,
    ),
    (
        "3D/Objects/part_1.model Metadata/C5.png 3D/Objects/part_1.model Metadata/B7.png Metadata/Y4.png 3D/3dmodel.model 3D/Objects/part_1.model Metadata/a6.png _rels/.rels Metadata/Z3.png Metadata/z1.png 3D/Objects/part_1.model Metadata/Z2.png 3D/_rels/3dmodel.model.rels [Content_Types].xml Metadata/Z0.png 3D/Objects/part_1.model",
        0,
    ),
    (
        "3D/Objects/part_1.model 3D/Objects/part_1.model _rels/.rels 3D/Objects/part_1.model Metadata/y1.png [Content_Types].xml 3D/_rels/3dmodel.model.rels Metadata/B0.png 3D/3dmodel.model 3D/Objects/part_1.model 3D/Objects/part_1.model",
        4,
    ),
    (
        "[Content_Types].xml 3D/Objects/part_1.model 3D/_rels/3dmodel.model.rels Metadata/Y1.png zz/x0 Metadata/b3.png _rels/.rels Metadata/A0.png zz/x1 3D/Objects/part_1.model 3D/3dmodel.model Metadata/a2.png 3D/Objects/part_1.model",
        1,
    ),
    (
        "Metadata/A10.png Metadata/C8.png Metadata/x7.png Metadata/b5.png Metadata/c1.png 3D/Objects/part_1.model Metadata/x2.png [Content_Types].xml _rels/.rels 3D/3dmodel.model 3D/Objects/part_1.model Metadata/Z3.png Metadata/A0.png Metadata/c6.png Metadata/a4.png Metadata/x9.png 3D/_rels/3dmodel.model.rels zz/x1 zz/x0 3D/Objects/part_1.model",
        1,
    ),
    (
        "Metadata/a5.png zz/x1 3D/Objects/part_1.model 3D/_rels/3dmodel.model.rels Metadata/X13.png Metadata/C7.png Metadata/Y4.png _rels/.rels Metadata/c18.png Metadata/c2.png Metadata/a15.png Metadata/z6.png Metadata/z11.png Metadata/Z16.png [Content_Types].xml Metadata/A17.png Metadata/B8.png 3D/Objects/part_1.model Metadata/Z14.png Metadata/C12.png Metadata/z0.png 3D/Objects/part_1.model 3D/Objects/part_1.model Metadata/c3.png 3D/3dmodel.model Metadata/y1.png Metadata/X9.png zz/x0 Metadata/b10.png",
        2,
    ),
];

#[test]
fn repeated_names_give_the_copy_orca_reads() {
    let repeated = "3D/Objects/part_1.model";
    for (names, expected) in READ_BY_ORCA {
        let mut copies = 0u8;
        let sources: Vec<Source> = names
            .split(' ')
            .map(|name| {
                copies += u8::from(name == repeated);
                Source::new(name, &[copies])
            })
            .collect();
        let data = plain(&sources);
        let mut package = open(data.clone()).unwrap();
        let read = vec![expected as u8 + 1];
        assert_eq!(package.bytes(repeated).unwrap(), read);
        assert_eq!(package.repeated(), [(repeated.to_owned(), true)]);
        let others = package.other_copies(repeated).unwrap();
        assert_eq!(others.len(), usize::from(copies) - 1);
        assert!(!others.contains(&read));
        assert_eq!(written(&package), data);
        package.set("new", b"x".to_vec());
        assert_eq!(package.bytes(repeated).unwrap(), read);
        package.set(repeated, read.clone());
        assert!(package.repeated().is_empty());
        assert_eq!(
            open(written(&package)).unwrap().bytes(repeated).unwrap(),
            read
        );
    }
}

#[test]
fn edits_of_a_repeated_name_leave_one_copy() {
    let sources = [
        Source::new("a", b"same"),
        Source::new("b", b"other"),
        Source::new("/a", b"same"),
    ];
    let data = plain(&sources);
    let mut package = open(data.clone()).unwrap();
    assert_eq!(package.entries().count(), 2);
    assert_eq!(package.repeated(), [("a".to_owned(), false)]);
    assert_eq!(written(&package), data);
    package.set("a", b"third".to_vec());
    let reopened = open(written(&package)).unwrap();
    assert_eq!(reopened.entries.len(), 2);
    assert_eq!(reopened.bytes("a").unwrap(), b"third");
    package.remove("a");
    assert_eq!(package.entries().collect::<Vec<_>>(), ["b"]);
}

#[test]
fn names_differing_in_case_stay_separate() {
    let mut package = open(plain(&[
        Source::new("A.png", b"upper"),
        Source::new("a.png", b"lower"),
    ]))
    .unwrap();
    assert_eq!(package.bytes("A.png").unwrap(), b"upper");
    assert_eq!(package.bytes("a.png").unwrap(), b"lower");
    package.remove("A.png");
    assert_eq!(package.entries().collect::<Vec<_>>(), ["a.png"]);
}

#[test]
fn setting_equal_bytes_keeps_the_original_entry() {
    let source = Source {
        extra: b"UT\x05\x00\x01abcd".to_vec(),
        descriptor: Descriptor::Signed,
        ..Source::new("a", &[1; 900])
    };
    let data = plain(&[source]);
    let mut package = open(data.clone()).unwrap();
    package.set("a", vec![1; 900]);
    assert_eq!(written(&package), data);
    package.set("a", vec![2; 900]);
    assert_ne!(written(&package), data);
    package.set("a", vec![1; 900]);
    assert_eq!(written(&package), data);
}

#[test]
fn replaced_entries_keep_their_metadata() {
    let source = Source {
        extra: b"UT\x05\x00\x01abcd".to_vec(),
        comment: b"note".to_vec(),
        zip64: true,
        descriptor: Descriptor::Zip64,
        ..Source::new("a", &[1; 900])
    };
    let mut package = open(plain(&[source, Source::new("b", b"b")])).unwrap();
    package.set("a", vec![2; 5000]);
    let output = written(&package);
    let mut independent = ZipArchive::new(Cursor::new(&output)).unwrap();
    assert_eq!(independent.len(), 2);
    let file = independent.by_index(0).unwrap();
    assert_eq!(
        (file.comment(), file.unix_mode(), file.size()),
        ("note", Some(0o100_644), 5000)
    );
    assert_eq!(file.last_modified().unwrap().year(), 2025);
}

#[test]
fn new_packages_are_deterministic() {
    let mut package = Package::new();
    assert_eq!(open(written(&package)).unwrap().entries().count(), 0);
    package.set("[Content_Types].xml", b"<Types/>".to_vec());
    package.set("Metadata/façade.json", vec![b' '; 3 << 20]);
    let output = written(&package);
    assert_eq!(output, written(&package.clone()));
    let reopened = open(output).unwrap();
    assert_eq!(
        reopened.entries().collect::<Vec<_>>(),
        ["[Content_Types].xml", "Metadata/façade.json"]
    );
    assert_eq!(
        reopened.bytes("Metadata/façade.json").unwrap().len(),
        3 << 20
    );
}

#[test]
fn hostile_names_are_rejected() {
    for name in ["../a", "a/../../b", "..\\a", "C:\\a", "a\0", ""] {
        let result = open(plain(&[Source::new(name, b"x")]));
        assert!(
            matches!(result, Err(PackageError::UnsafeName(_))),
            "{name:?}"
        );
    }
}

#[test]
fn limits_are_enforced() {
    let zeros = Source::new("a", &vec![0; 2 << 20]);
    let limit =
        |sources: &[Source], limits: Limits| match Package::from_bytes(plain(sources), &limits) {
            Err(PackageError::LimitExceeded { limit, .. }) => limit,
            other => panic!("{other:?}"),
        };
    assert_eq!(
        limit(std::slice::from_ref(&zeros), Limits::default()),
        "compression ratio"
    );
    let relaxed = Limits {
        compression_ratio: 2000,
        ..Limits::default()
    };
    assert_eq!(
        limit(
            std::slice::from_ref(&zeros),
            Limits {
                entry_bytes: 1 << 20,
                ..relaxed.clone()
            }
        ),
        "entry size"
    );
    let several = [
        zeros.clone(),
        Source {
            raw_name: b"b".to_vec(),
            ..zeros.clone()
        },
    ];
    assert_eq!(
        limit(
            &several,
            Limits {
                total_bytes: 3 << 20,
                ..relaxed.clone()
            }
        ),
        "total unpacked size"
    );
    assert_eq!(
        limit(
            &several,
            Limits {
                entries: 1,
                ..relaxed.clone()
            }
        ),
        "number of entries"
    );
    assert_eq!(
        limit(
            &several,
            Limits {
                package_bytes: 100,
                ..relaxed.clone()
            }
        ),
        "package size"
    );
    assert!(Package::from_bytes(plain(&several), &relaxed).is_ok());
}

#[test]
fn understated_sizes_do_not_unpack_the_rest() {
    for declared in [0, 10, (2 << 20) - 1, (2 << 20) + 1] {
        let bomb = Source {
            declared_size: Some(declared),
            ..Source::new("a", &vec![0; 2 << 20])
        };
        let limits = Limits {
            compression_ratio: 2000,
            ..Limits::default()
        };
        let package = Package::from_bytes(plain(&[bomb]), &limits).unwrap();
        assert!(
            matches!(package.bytes("a"), Err(PackageError::DamagedEntry { .. })),
            "{declared}"
        );
    }
}

#[test]
fn overlapping_entries_are_rejected() {
    let mut built = build(
        &[Source::new("a", b"one"), Source::new("a", b"one")],
        false,
        b"",
    );
    let offset = built.centrals[1].start + 42;
    built.data[offset..offset + 4].copy_from_slice(&0u32.to_le_bytes());
    assert!(matches!(
        open(built.data),
        Err(PackageError::Damaged("entries overlap"))
    ));
}

#[test]
fn wrong_checksums_and_encryption_are_reported_but_kept() {
    let mut built = build(
        &[Source {
            stored: true,
            ..Source::new("a", b"hello")
        }],
        false,
        b"",
    );
    let last = built.locals[0].end - 1;
    built.data[last] ^= 1;
    let package = open(built.data.clone()).unwrap();
    assert!(matches!(
        package.bytes("a"),
        Err(PackageError::DamagedEntry { .. })
    ));
    assert_eq!(written(&package), built.data);

    let data = plain(&[Source {
        flags: FLAG_ENCRYPTED,
        ..Source::new("a", b"hello")
    }]);
    let package = open(data.clone()).unwrap();
    assert!(matches!(
        package.bytes("a"),
        Err(PackageError::UnsupportedEntry { .. })
    ));
    assert_eq!(written(&package), data);
}

#[test]
fn gaps_and_physical_order_are_handled() {
    let sources = [
        Source::new("a", b"one"),
        Source {
            gap: 50,
            ..Source::new("b", b"two")
        },
        Source::new("c", b"three"),
    ];
    let mut built = build(&sources, false, b"");
    let directory: Vec<u8> = built
        .centrals
        .iter()
        .rev()
        .flat_map(|range| built.data[range.clone()].to_vec())
        .collect();
    let start = built.centrals[0].start;
    built.data[start..start + directory.len()].copy_from_slice(&directory);
    let package = open(built.data.clone()).unwrap();
    let output = written(&package);
    assert_eq!(output.len(), built.data.len() - 50);
    let reopened = open(output).unwrap();
    assert_eq!(reopened.entries().collect::<Vec<_>>(), ["c", "b", "a"]);
    assert_eq!(reopened.bytes("b").unwrap(), b"two");
    let archive = reopened.archive.as_ref().unwrap();
    assert!(archive.records[2].local.start < archive.records[0].local.start);
}

#[test]
fn many_entries_use_zip64() {
    let mut package = Package::new();
    for number in 0..70_000 {
        package.set(&format!("{number}"), Vec::new());
    }
    let output = written(&package);
    assert!(matches!(
        open(output.clone()),
        Err(PackageError::LimitExceeded { .. })
    ));
    let limits = Limits {
        entries: 100_000,
        ..Limits::default()
    };
    assert_eq!(
        Package::from_bytes(output.clone(), &limits)
            .unwrap()
            .entries()
            .count(),
        70_000
    );
    assert_eq!(ZipArchive::new(Cursor::new(&output)).unwrap().len(), 70_000);
}

#[test]
fn failed_writes_leave_the_existing_file_alone() {
    let folder = temporary_folder("failures");
    let path = folder.join("project.3mf");
    fs::write(&path, b"precious").unwrap();
    let mut package = Package::new();
    package.set("../outside", b"x".to_vec());
    assert!(matches!(
        package.write(&path),
        Err(PackageError::UnsafeName(_))
    ));
    assert_eq!(fs::read(&path).unwrap(), b"precious");

    let mut read_only = fs::metadata(&path).unwrap().permissions();
    read_only.set_readonly(true);
    fs::set_permissions(&path, read_only).unwrap();
    assert!(Package::new().write(&path).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"precious");

    let occupied = folder.join("folder");
    fs::create_dir_all(occupied.join("inside")).unwrap();
    assert!(Package::new().write(&occupied).is_err());
    assert!(
        Package::new()
            .write(&folder.join("missing/project.3mf"))
            .is_err()
    );
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 2);
    fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn saving_over_the_source_works() {
    let folder = temporary_folder("replace");
    let path = folder.join("project.3mf");
    fs::write(
        &path,
        plain(&[Source::new("a", b"one"), Source::new("b", b"two")]),
    )
    .unwrap();
    let mut package = Package::read(&path).unwrap();
    package.set("a", b"changed".to_vec());
    package.write(&path).unwrap();
    let reopened = Package::read(&path).unwrap();
    assert_eq!(reopened.bytes("a").unwrap(), b"changed");
    assert_eq!(reopened.bytes("b").unwrap(), b"two");
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
    assert!(Package::read(&folder).is_err());
    fs::remove_dir_all(&folder).unwrap();
}

#[cfg(unix)]
#[test]
fn links_and_permissions_are_kept() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let folder = temporary_folder("links");
    let (path, link) = (folder.join("project.3mf"), folder.join("link.3mf"));
    fs::write(&path, b"old").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    symlink(&path, &link).unwrap();
    Package::new().write(&link).unwrap();
    assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    assert!(Package::read(&path).is_ok());
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn packed_entries_behave_like_plain_ones() {
    let mut random = Random::new(7);
    let mut text = Vec::new();
    while text.len() < 3 << 20 {
        text.extend_from_slice(format!("<v x=\"{}\"/>\n", random.below(100_000)).as_bytes());
    }
    let produce = |output: &mut dyn Write| -> io::Result<()> {
        for piece in text.chunks(70_001) {
            output.write_all(piece)?;
        }
        Ok(())
    };
    let data = plain(&[Source::new("a", b"old"), Source::new("same", &text)]);
    let mut package = open(data).unwrap();
    let packed = PackedEntry::new(&produce).unwrap();
    assert!(packed.packed_size() < text.len() / 2);
    package.set_packed("a", packed.clone());
    package.set_packed("new", packed.clone());
    package.set_packed("same", packed);
    assert!(matches!(
        package.entries[package.find("same").unwrap()].content,
        Content::Original(_)
    ));
    let reopened = open(written(&package)).unwrap();
    for package in [&package, &reopened] {
        for entry in ["a", "new", "same"] {
            assert_eq!(package.bytes(entry).unwrap(), text);
            let length = package
                .read_entry(entry, |reader| io::copy(reader, &mut io::sink()))
                .unwrap();
            assert_eq!(length, text.len() as u64);
            package.read_entry(entry, |_| Ok(())).unwrap();
        }
    }
}

#[test]
fn packing_reports_the_producer_and_refuses_unreadable_ratios() {
    let failing = |output: &mut dyn Write| -> io::Result<()> {
        output.write_all(&[1; 1000])?;
        Err(io::Error::other("no more"))
    };
    match PackedEntry::new(&failing) {
        Err(PackageError::Io(error)) => assert_eq!(error.to_string(), "no more"),
        _ => panic!("the error was lost"),
    }
    let zeros = |output: &mut dyn Write| output.write_all(&vec![0; 5 << 20]);
    let mut package = Package::new();
    package.set_packed("zeros", PackedEntry::new(&zeros).unwrap());
    assert_eq!(open(written(&package)).unwrap().bytes("zeros").unwrap().len(), 5 << 20);
}
