use std::path::{Path, PathBuf};
use std::process::Command;

const ICON: &str = "../../windows/3dy.ico";
const ICON_ENTRY: usize = 16;
const ICON_KIND: u16 = 3;
const GROUP_KIND: u16 = 14;
const VERSION_KIND: u16 = 16;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={ICON}");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let folder = PathBuf::from(std::env::var_os("OUT_DIR").expect("a folder"));
    let file = folder.join("3dy.res");
    std::fs::write(&file, resources()).expect("written");
    let linked = if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") { for_the_gnu_linker(&file, &folder) } else { file };
    println!("cargo:rustc-link-arg-bins={}", linked.display());
}

fn for_the_gnu_linker(file: &Path, folder: &Path) -> PathBuf {
    let made = folder.join("3dy.res.o");
    let status = Command::new("x86_64-w64-mingw32-windres").args(["-J", "res", "-O", "coff"]).arg(file).arg(&made).status().expect("windres is installed");
    assert!(status.success(), "windres failed");
    made
}

fn resources() -> Vec<u8> {
    let mut all = Vec::new();
    add(&mut all, 0, 0, &[]);
    let icon = std::fs::read(ICON).expect("the icon");
    let short = |at: usize| u16::from_le_bytes([icon[at], icon[at + 1]]);
    let long = |at: usize| u32::from_le_bytes([icon[at], icon[at + 1], icon[at + 2], icon[at + 3]]) as usize;
    let count = usize::from(short(4));
    let mut group = icon[..6].to_vec();
    for number in 0..count {
        let entry = 6 + number * ICON_ENTRY;
        let (size, start) = (long(entry + 8), long(entry + 12));
        let name = number as u16 + 1;
        add(&mut all, ICON_KIND, name, &icon[start..start + size]);
        group.extend(&icon[entry..entry + 12]);
        group.extend(name.to_le_bytes());
    }
    add(&mut all, GROUP_KIND, 1, &group);
    add(&mut all, VERSION_KIND, 1, &version());
    all
}

fn add(all: &mut Vec<u8>, kind: u16, name: u16, data: &[u8]) {
    all.extend((data.len() as u32).to_le_bytes());
    all.extend(32_u32.to_le_bytes());
    for number in [kind, name] {
        all.extend([0xFF, 0xFF]);
        all.extend(number.to_le_bytes());
    }
    all.extend(0_u32.to_le_bytes());
    all.extend(if kind == 0 { [0; 4] } else { [0x10, 0x10, 0x09, 0x04] });
    all.extend([0; 8]);
    all.extend(data);
    pad(all);
}

fn pad(all: &mut Vec<u8>) {
    all.resize(all.len().next_multiple_of(4), 0);
}

fn block(key: &str, value: &[u8], length: usize, is_text: bool, inner: &[Vec<u8>]) -> Vec<u8> {
    let mut made = vec![0, 0];
    made.extend((length as u16).to_le_bytes());
    made.extend(u16::from(is_text).to_le_bytes());
    made.extend(text(key));
    pad(&mut made);
    made.extend(value);
    for block in inner {
        pad(&mut made);
        made.extend(block);
    }
    let size = made.len() as u16;
    made[..2].copy_from_slice(&size.to_le_bytes());
    made
}

fn text(words: &str) -> Vec<u8> {
    words.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

fn version() -> Vec<u8> {
    let own = std::env::var("CARGO_PKG_VERSION").expect("a version");
    let mut numbers = own.split(['.', '-']).map(|part| part.parse::<u32>().unwrap_or(0)).chain([0; 4]);
    let mut next = || numbers.next().unwrap_or(0);
    let (high, low) = (next() << 16 | next(), next() << 16);
    let fixed: Vec<u8> = [0xFEEF_04BD, 0x1_0000, high, low, high, low, 0x3F, 0, 0x4_0004, 1, 0, 0, 0].iter().flat_map(|number: &u32| number.to_le_bytes()).collect();
    let said = [("CompanyName", "Celso Alexandre"), ("FileDescription", "3dy"), ("FileVersion", &own), ("InternalName", "3dy"), ("LegalCopyright", "AGPL-3.0"), ("OriginalFilename", "3dy.exe"), ("ProductName", "3dy"), ("ProductVersion", &own)];
    let strings: Vec<Vec<u8>> = said.iter().map(|(key, words)| block(key, &text(words), words.encode_utf16().count() + 1, true, &[])).collect();
    let table = block("StringFileInfo", &[], 0, true, &[block("040904B0", &[], 0, true, &strings)]);
    let language = block("VarFileInfo", &[], 0, true, &[block("Translation", &[0x09, 0x04, 0xB0, 0x04], 4, false, &[])]);
    block("VS_VERSION_INFO", &fixed, fixed.len(), false, &[table, language])
}
