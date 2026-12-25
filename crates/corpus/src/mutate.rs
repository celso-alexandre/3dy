use serde_json::Value;

use crate::generate::pack;
use crate::leaves::{self, Area};
use crate::random::Random;

pub type Entries = Vec<(String, Vec<u8>)>;

pub const MUTATIONS: [&str; 26] = [
    "truncate-file",
    "flip-file",
    "zero-file-range",
    "central-directory",
    "truncate-entry",
    "flip-entry",
    "cut-entry-range",
    "repeat-entry-range",
    "swap-entries",
    "drop-entry",
    "numbers",
    "attributes",
    "tags",
    "json-values",
    "json-shape",
    "paint",
    "paint-huge",
    "deep-markup",
    "deep-json",
    "component-cycle",
    "component-explosion",
    "many-items",
    "entity-expansion",
    "zip-bomb",
    "paths",
    "duplicate-entries",
];

const NUMBERS: [&str; 22] = [
    "0", "-1", "1", "255", "256", "65536", "2147483647", "2147483648", "4294967295", "4294967296", "18446744073709551616", "-9223372036854775808", "1e39", "1e400",
    "-1e308", "nan", "inf", "-inf", "", " ", "0x10", "1,5",
];

const PATHS: [&str; 14] = [
    "../../escape.txt",
    "/etc/absolute",
    "C:\\windows\\x",
    "..\\back.txt",
    "3D//double.model",
    "3D/./dot.model",
    "a\0b",
    "",
    "/",
    ".",
    "3d/3DMODEL.MODEL",
    "Metadata/\u{202e}reversed",
    "Auxiliaries/../../../up",
    "Metadata/model_settings.config/child",
];

fn structured(name: &str) -> bool {
    name.ends_with(".model") || name.ends_with(".config") || name.ends_with(".xml") || name.ends_with(".rels") || name.ends_with(".json") || name.ends_with(".txt")
}

fn choose(entries: &Entries, random: &mut Random, accept: impl Fn(&str) -> bool) -> Option<usize> {
    let candidates: Vec<usize> = (0..entries.len()).filter(|index| accept(&entries[*index].0) && !entries[*index].1.is_empty()).collect();
    (!candidates.is_empty()).then(|| *random.pick(&candidates))
}

fn painted(entries: &Entries, random: &mut Random) -> Option<usize> {
    let with_paint: Vec<usize> = (0..entries.len()).filter(|index| entries[*index].1.windows(7).any(|window| window == b" paint_")).collect();
    if with_paint.is_empty() { choose(entries, random, |name| name.ends_with(".model")) } else { Some(*random.pick(&with_paint)) }
}

fn range(length: usize, random: &mut Random) -> std::ops::Range<usize> {
    let start = random.below(length);
    let largest = if random.chance(50) { 20 } else { 4000 };
    let size = 1 + random.below(largest);
    start..(start + size).min(length)
}

fn quoted(content: &[u8], random: &mut Random, accept: impl Fn(&[u8], &[u8]) -> bool) -> Option<std::ops::Range<usize>> {
    let start = random.below(content.len());
    let search = |from: usize| -> Option<std::ops::Range<usize>> {
        let mut at = from;
        while let Some(found) = content[at..].windows(2).position(|pair| pair == b"=\"") {
            let open = at + found + 2;
            let close = open + content[open..].iter().position(|byte| *byte == b'"')?;
            let name = content[..open - 2].rsplit(|byte| byte.is_ascii_whitespace() || *byte == b'<').next().unwrap_or(&[]);
            if accept(name, &content[open..close]) {
                return Some(open..close);
            }
            at = close + 1;
        }
        None
    };
    search(start).or_else(|| search(0))
}

fn replace(content: &mut Vec<u8>, range: std::ops::Range<usize>, value: &[u8]) {
    content.splice(range, value.iter().copied());
}

fn json_places(value: &Value, path: String, places: &mut Vec<String>) {
    places.push(path.clone());
    match value {
        Value::Object(fields) => fields.iter().for_each(|(key, value)| json_places(value, format!("{path}/{}", key.replace('~', "~0").replace('/', "~1")), places)),
        Value::Array(values) => values.iter().enumerate().for_each(|(index, value)| json_places(value, format!("{path}/{index}"), places)),
        _ => {}
    }
}

fn change_json(content: &mut Vec<u8>, random: &mut Random) {
    let Ok(mut value) = serde_json::from_slice::<Value>(content) else { return };
    for _ in 0..1 + random.below(4) {
        let mut places = Vec::new();
        json_places(&value, String::new(), &mut places);
        let place = random.pick(&places).clone();
        let Some(target) = value.pointer_mut(&place) else { continue };
        *target = match random.below(12) {
            0 => Value::Null,
            1 => Value::Bool(true),
            2 => serde_json::json!(-1),
            3 => serde_json::json!(1e308),
            4 => serde_json::json!(u64::MAX),
            5 => serde_json::json!([]),
            6 => serde_json::json!({}),
            7 => serde_json::json!([[["x"]]]),
            8 => Value::String(String::new()),
            9 => Value::String("9".repeat(400)),
            10 => serde_json::json!(vec![target.clone(); 1 + random.below(300).min(300_000 / (1 + target.to_string().len()))]),
            _ => Value::String((*random.pick(&NUMBERS)).to_owned()),
        };
    }
    *content = serde_json::to_vec(&value).unwrap_or_default();
}

fn insert_before(content: &mut Vec<u8>, marker: &str, value: &str) {
    if let Some(at) = content.windows(marker.len()).position(|window| window == marker.as_bytes()) {
        replace(content, at..at, value.as_bytes());
    }
}

fn split_chain(depth: usize) -> String {
    "4".repeat(depth) + "4" + &"1".repeat(depth)
}

pub fn apply(kind: &str, mut entries: Entries, seed: u64) -> Vec<u8> {
    let mut random = Random::from_text(&format!("{kind} {seed}"));
    let random = &mut random;
    let main = entries.iter().position(|(name, _)| name == "3D/3dmodel.model");
    match kind {
        "truncate-file" | "flip-file" | "zero-file-range" | "central-directory" => {
            let mut file = pack(&entries, false, false);
            let length = file.len();
            match kind {
                "truncate-file" => file.truncate(if random.chance(30) { length.saturating_sub(random.below(120)) } else { random.below(length) }),
                "flip-file" => (0..1 + random.below(20)).for_each(|_| file[random.below(length)] ^= 1 << random.below(8)),
                "zero-file-range" => {
                    let range = range(length, random);
                    let value = *random.pick(&[0, 0xFF]);
                    file[range].fill(value);
                }
                _ => {
                    let tail = length.min(22 + 70 * entries.len());
                    for _ in 0..1 + random.below(6) {
                        let at = length - 1 - random.below(tail);
                        file[at] = *random.pick(&[0, 1, 0x7F, 0x80, 0xFF]);
                    }
                }
            }
            return file;
        }
        "truncate-entry" | "flip-entry" | "cut-entry-range" | "repeat-entry-range" => {
            if let Some(index) = choose(&entries, random, structured) {
                let content = &mut entries[index].1;
                let length = content.len();
                match kind {
                    "truncate-entry" => content.truncate(random.below(length)),
                    "flip-entry" => (0..1 + random.below(10)).for_each(|_| content[random.below(length)] = random.next() as u8),
                    "cut-entry-range" => drop(content.drain(range(length, random))),
                    _ => {
                        let range = range(length, random);
                        let copy = content[range.clone()].repeat(1 + random.below(50));
                        replace(content, range, &copy);
                    }
                }
            }
        }
        "swap-entries" => {
            let (first, second) = (random.below(entries.len()), random.below(entries.len()));
            let content = entries[first].1.clone();
            entries[first].1 = std::mem::replace(&mut entries[second].1, content);
        }
        "drop-entry" => drop(entries.remove(random.below(entries.len()))),
        "numbers" | "attributes" | "paint" => {
            for _ in 0..1 + random.below(5) {
                let any = |name: &str| name.ends_with(".model") || name.ends_with(".config") || name.ends_with(".xml");
                let index = if kind == "paint" { painted(&entries, random) } else { choose(&entries, random, any) };
                let Some(index) = index else { break };
                let content = &mut entries[index].1;
                if kind == "paint" {
                    let Some(place) = quoted(content, random, |name, _| name.starts_with(b"paint")) else { continue };
                    let length = random.below(40);
                    let text: String = (0..length).map(|_| *random.pick(&['0', '1', '3', '4', '8', 'C', 'F', 'f', 'g', ' ', 'é'])).collect();
                    replace(content, place, text.as_bytes());
                } else if kind == "numbers" {
                    let place = quoted(content, random, |_, value| value.first().is_some_and(|byte| byte.is_ascii_digit() || *byte == b'-'));
                    let Some(place) = place else { continue };
                    let value = if content[place.clone()].contains(&b' ') && random.chance(70) {
                        let mut numbers: Vec<String> = String::from_utf8_lossy(&content[place.clone()]).split(' ').map(str::to_owned).collect();
                        let at = random.below(numbers.len());
                        numbers[at] = (*random.pick(&NUMBERS)).to_owned();
                        numbers.join(" ")
                    } else {
                        (*random.pick(&NUMBERS)).to_owned()
                    };
                    replace(content, place, value.as_bytes());
                } else {
                    let Some(place) = quoted(content, random, |_, _| true) else { continue };
                    let value = match random.below(6) {
                        0 => String::new(),
                        1 => "&#0;&#xD800;&bogus;".to_owned(),
                        2 => "x".repeat(100_000),
                        3 => "\" extra=\"".to_owned(),
                        4 => "\u{feff}\u{0}".to_owned(),
                        _ => "<".to_owned(),
                    };
                    replace(content, place, value.as_bytes());
                }
            }
        }
        "tags" => {
            if let Some(index) = choose(&entries, random, |name| name.ends_with(".model") || name.ends_with(".config")) {
                let content = &mut entries[index].1;
                let from = random.below(content.len());
                if let Some(open) = content[from..].iter().position(|byte| *byte == b'<').map(|at| at + from) {
                    let close = content[open..].iter().position(|byte| *byte == b'>').map_or(content.len(), |at| open + at + 1);
                    let tag = content[open..close].to_vec();
                    let value: Vec<u8> = match random.below(5) {
                        0 => Vec::new(),
                        1 => tag.repeat(2),
                        2 => b"</mesh>".to_vec(),
                        3 => b"<object id=\"1\"><mesh><vertices/>".to_vec(),
                        _ => b"</object></object>".to_vec(),
                    };
                    replace(content, open..close, &value);
                }
            }
        }
        "json-values" => {
            if let Some(index) = choose(&entries, random, |name| name.ends_with("project_settings.config") || name.ends_with(".json")) {
                change_json(&mut entries[index].1, random);
            }
        }
        "json-shape" => {
            if let Some(index) = choose(&entries, random, |name| name.ends_with("project_settings.config") || name.ends_with(".json")) {
                let replacement: &[u8] = [b"[]".as_slice(), b"null", b"0", b"", b"{\"filament_colour\":\"#FFF\"}", b"{\"filament_colour\":{}}", b"\"text\"", b"{\"a\":1,\"a\":2}"][random.below(8)];
                entries[index].1 = replacement.to_vec();
            }
        }
        "paint-huge" => {
            if let Some(index) = painted(&entries, random)
                && let Some(place) = quoted(&entries[index].1, random, |name, _| name.starts_with(b"paint")).or_else(|| quoted(&entries[index].1, random, |name, _| name == b"v1"))
            {
                let text = match random.below(5) {
                    0 => split_chain(300_000),
                    1 => "F".repeat(500_000) + "C",
                    2 => "3".repeat(1_000_000),
                    3 => leaves::write(&Area::Whole(100_000)),
                    _ => split_chain(1 + random.below(200)),
                };
                replace(&mut entries[index].1, place, text.as_bytes());
            }
        }
        "deep-markup" => {
            if let Some(index) = choose(&entries, random, |name| name.ends_with(".model") || name.ends_with(".config") && !name.ends_with("project_settings.config")) {
                let depth = *random.pick(&[200, 20_000, 500_000]);
                let name = *random.pick(&["object", "x", "components", "part", "metadata"]);
                let mut value = format!("<{name}>").repeat(depth);
                if random.chance(50) {
                    value += &format!("</{name}>").repeat(depth);
                }
                let marker = if entries[index].0.ends_with(".model") { "<resources>" } else { "<object" };
                insert_before(&mut entries[index].1, marker, &value);
            }
        }
        "deep-json" => {
            if let Some(index) = choose(&entries, random, |name| name.ends_with("project_settings.config") || name.ends_with(".json")) {
                let depth = *random.pick(&[100, 10_000, 2_000_000]);
                let nested = "[".repeat(depth) + &"]".repeat(depth);
                entries[index].1 = format!("{{\"format\":\"3dy/project\",\"layer_height\":{nested}}}").into_bytes();
            }
        }
        "component-cycle" | "component-explosion" | "many-items" => {
            let Some(content) = main.map(|main| &mut entries[main].1) else { return pack(&entries, false, false) };
            match kind {
                "component-cycle" => {
                    let length = 1 + random.below(4);
                    let cycle: String = (0..length)
                        .map(|step| format!("<object id=\"{}\" type=\"model\"><components><component objectid=\"{}\"/></components></object>\n", 9000 + step, 9000 + (step + 1) % length))
                        .collect();
                    insert_before(content, "</resources>", &cycle);
                    insert_before(content, "</build>", "<item objectid=\"9000\"/>");
                }
                "component-explosion" => {
                    let mut chain = String::from("<object id=\"9000\" type=\"model\"><mesh><vertices><vertex x=\"0\" y=\"0\" z=\"0\"/><vertex x=\"1\" y=\"0\" z=\"0\"/><vertex x=\"0\" y=\"1\" z=\"0\"/></vertices><triangles><triangle v1=\"0\" v2=\"1\" v3=\"2\"/></triangles></mesh></object>\n");
                    let width = 2 + random.below(20);
                    let steps = 8 + random.below(30);
                    for step in 1..=steps {
                        let component = format!("<component objectid=\"{}\"/>", 9000 + step - 1);
                        chain += &format!("<object id=\"{}\" type=\"model\"><components>{}</components></object>\n", 9000 + step, component.repeat(width));
                    }
                    insert_before(content, "</resources>", &chain);
                    insert_before(content, "</build>", &format!("<item objectid=\"{}\"/>", 9000 + steps));
                }
                _ => {
                    let id = content
                        .windows(15)
                        .position(|window| window == b"<item objectid=")
                        .map_or_else(|| "1".to_owned(), |at| content[at + 16..].iter().take_while(|byte| byte.is_ascii_digit()).map(|byte| char::from(*byte)).collect());
                    let items = format!("<item objectid=\"{id}\" transform=\"1 0 0 0 1 0 0 0 1 5 5 5\"/>\n").repeat(*random.pick(&[1_000, 10_000, 50_000]));
                    insert_before(content, "</build>", &items);
                }
            }
        }
        "entity-expansion" => {
            let mut head = String::from("<!DOCTYPE model [<!ENTITY a0 \"aaaaaaaaaa\">");
            (1..12).for_each(|level| head += &format!("<!ENTITY a{level} \"{}\">", format!("&a{};", level - 1).repeat(10)));
            head += "]>";
            if let Some(index) = choose(&entries, random, |name| name.ends_with(".model") || name.ends_with("model_settings.config")) {
                insert_before(&mut entries[index].1, if index == main.unwrap_or(0) { "<model" } else { "<config" }, &head);
                insert_before(&mut entries[index].1, "</metadata>", "&a11;");
            }
        }
        "zip-bomb" => {
            let size = *random.pick(&[300 << 20, 900 << 20]);
            let name = *random.pick(&["3D/3dmodel.model", "Metadata/model_settings.config", "Metadata/project_settings.config", "Auxiliaries/Others/bomb.bin", "3D/Objects/object_1.model"]);
            let filler = *random.pick(b" \0a");
            entries.retain(|(entry, _)| entry != name);
            entries.push((name.to_owned(), vec![filler; size]));
        }
        "paths" => {
            for _ in 0..1 + random.below(4) {
                let path = (*random.pick(&PATHS)).to_owned();
                if random.chance(50) {
                    entries.push((path, b"payload".to_vec()));
                } else {
                    let index = random.below(entries.len());
                    entries[index].0 = path;
                }
            }
            if random.chance(40) {
                let path = *random.pick(&PATHS);
                for (name, content) in &mut entries {
                    if name.ends_with(".rels") || name == "3D/3dmodel.model" {
                        let text = String::from_utf8_lossy(content).replacen("/3D/Objects/object_1.model", &path.replace('\0', "&#0;"), 1);
                        *content = text.into_bytes();
                    }
                }
            }
        }
        _ => {
            let index = random.below(entries.len());
            let (name, mut content) = entries[index].clone();
            if random.chance(50) {
                content.truncate(content.len() / 2);
            }
            let placeholder = name.replace(|letter: char| letter.is_ascii_alphanumeric(), "~");
            entries.push((placeholder.clone(), content));
            let mut file = pack(&entries, false, false);
            let (from, to) = (placeholder.as_bytes(), name.as_bytes());
            for at in 0..file.len().saturating_sub(from.len()) {
                if file[at..].starts_with(from) {
                    file[at..at + to.len()].copy_from_slice(to);
                }
            }
            return file;
        }
    }
    pack(&entries, false, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generate::build;

    #[test]
    fn mutations_change_the_file() {
        let entries = build("painted").unwrap().entries();
        let original = pack(&entries, false, false);
        for kind in MUTATIONS.iter().filter(|kind| **kind != "zip-bomb") {
            let changed = (0..6).filter(|seed| apply(kind, entries.clone(), *seed) != original).count();
            assert!(changed >= 3, "{kind} changed {changed} of 6");
        }
    }
}
