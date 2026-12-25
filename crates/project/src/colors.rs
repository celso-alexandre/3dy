use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write;

use slicer_model::{ColorId, Object, Paint, SettingValue, Settings};

use crate::freeze::digest;
use crate::values::is_filament_reference;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Node {
    Split(u8),
    Leaf(u32),
}

fn nodes(text: &str) -> Option<Vec<Node>> {
    let mut digits = text.bytes().rev().map(|byte| char::from(byte).to_digit(16));
    let mut nodes = Vec::new();
    let mut expected = 1_usize;
    while expected > 0 {
        expected -= 1;
        let digit = digits.next()??;
        let sides = digit & 3;
        if sides > 0 {
            expected += sides as usize + 1;
            nodes.push(Node::Split(digit as u8));
            continue;
        }
        let mut state = digit >> 2;
        if state == 3 {
            loop {
                let more = digits.next()??;
                state = state.checked_add(more)?;
                if more < 15 {
                    break;
                }
            }
        }
        nodes.push(Node::Leaf(state));
    }
    digits.next().is_none().then_some(nodes)
}

fn text(nodes: &[Node]) -> String {
    let mut digits = Vec::with_capacity(nodes.len());
    for node in nodes {
        match node {
            Node::Split(digit) => digits.push(u32::from(*digit)),
            Node::Leaf(state @ 0..=2) => digits.push(state << 2),
            Node::Leaf(state) => {
                digits.push(12);
                let mut rest = state - 3;
                while rest >= 15 {
                    digits.push(15);
                    rest -= 15;
                }
                digits.push(rest);
            }
        }
    }
    digits.iter().rev().filter_map(|digit| char::from_digit(*digit, 16)).map(|digit| digit.to_ascii_uppercase()).collect()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Coloring {
    pub color: ColorId,
    pub parts: Vec<(Option<ColorId>, Paint)>,
}

impl Coloring {
    pub fn of(object: &Object) -> Self {
        Self {
            color: object.color,
            parts: object.parts.iter().map(|part| (part.color, part.paint.color.clone())).collect(),
        }
    }

    pub fn hash(&self) -> String {
        let mut canonical = String::new();
        if self.parts.is_empty() {
            let _ = write!(canonical, "{}", self.color.0);
        }
        for (color, paint) in &self.parts {
            let _ = write!(canonical, "{}:{}|", color.unwrap_or(self.color).0, encode(paint));
        }
        digest(canonical.as_bytes())
    }

    pub fn renumber(&self, map: &BTreeMap<ColorId, ColorId>) -> Option<Self> {
        let parts = self.parts.iter().map(|(color, paint)| {
            Some((Some(*map.get(&color.unwrap_or(self.color))?), renumber(paint, map)?))
        });
        Some(Self {
            color: map.get(&self.color).copied().unwrap_or(self.color),
            parts: parts.collect::<Option<_>>()?,
        })
    }

    pub fn explain(&self, found: &Self, prints: &[bool]) -> Option<BTreeMap<ColorId, ColorId>> {
        if self.parts.len() != found.parts.len() {
            return None;
        }
        let mut map = BTreeMap::new();
        if self.parts.is_empty() {
            pair(&mut map, self.color, found.color)?;
        }
        let printed = self.parts.iter().zip(&found.parts).zip(prints).filter(|(_, prints)| **prints);
        for (((master_color, master_paint), (found_color, found_paint)), _) in printed {
            pair(&mut map, master_color.unwrap_or(self.color), found_color.unwrap_or(found.color))?;
            explain_paint(&mut map, master_paint, found_paint)?;
        }
        map.entry(self.color).or_insert(found.color);
        Some(map)
    }
}

fn pair(map: &mut BTreeMap<ColorId, ColorId>, master: ColorId, found: ColorId) -> Option<()> {
    (*map.entry(master).or_insert(found) == found).then_some(())
}

fn explain_paint(map: &mut BTreeMap<ColorId, ColorId>, master: &Paint, found: &Paint) -> Option<()> {
    let mut seen = HashSet::new();
    let mut found = found.painted();
    for (triangle, master) in master.painted() {
        let (other, found) = found.next()?;
        if triangle != other {
            return None;
        }
        if !seen.insert((master, found)) {
            continue;
        }
        let (Some(master_nodes), Some(found_nodes)) = (nodes(master), nodes(found)) else {
            if master == found {
                continue;
            }
            return None;
        };
        if master_nodes.len() != found_nodes.len() {
            return None;
        }
        for (master, found) in master_nodes.into_iter().zip(found_nodes) {
            match (master, found) {
                (Node::Split(first), Node::Split(second)) if first == second => {}
                (Node::Leaf(0), Node::Leaf(0)) => {}
                (Node::Leaf(first @ 1..), Node::Leaf(second @ 1..)) => {
                    pair(map, ColorId(u8::try_from(first).ok()?), ColorId(u8::try_from(second).ok()?))?;
                }
                _ => return None,
            }
        }
    }
    found.next().is_none().then_some(())
}

fn renumber(paint: &Paint, map: &BTreeMap<ColorId, ColorId>) -> Option<Paint> {
    let mut known: HashMap<&str, String> = HashMap::new();
    let mut renumbered = Paint::default();
    for (triangle, original) in paint.painted() {
        if !known.contains_key(original) {
            known.insert(original, renumber_text(original, map)?);
        }
        renumbered.set(triangle, known.get(original)?);
    }
    Some(renumbered)
}

fn renumber_text(original: &str, map: &BTreeMap<ColorId, ColorId>) -> Option<String> {
    let Some(mut nodes) = nodes(original) else {
        return Some(original.to_owned());
    };
    for node in &mut nodes {
        if let Node::Leaf(state @ 1..) = node {
            *state = u32::from(map.get(&ColorId(u8::try_from(*state).ok()?))?.0);
        }
    }
    Some(text(&nodes))
}

pub fn used_colors(object: &Object) -> BTreeSet<ColorId> {
    let mut used = shown_colors(object);
    used.insert(object.color);
    used.extend(&object.reserved_colors);
    used.extend(referenced_colors(&object.overrides));
    used.extend(object.parts.iter().flat_map(|part| referenced_colors(&part.overrides)));
    used
}

pub fn shown_colors(object: &Object) -> BTreeSet<ColorId> {
    let mut shown = BTreeSet::new();
    for part in &object.parts {
        shown.insert(part.color.unwrap_or(object.color));
        for text in part.paint.color.painted().map(|(_, text)| text).collect::<HashSet<_>>() {
            for node in nodes(text).unwrap_or_default() {
                if let Node::Leaf(state @ 1..=255) = node {
                    shown.insert(ColorId(state as u8));
                }
            }
        }
    }
    shown
}

pub fn referenced_colors(settings: &Settings) -> impl Iterator<Item = ColorId> {
    settings
        .iter()
        .filter(|(setting, _)| is_filament_reference(setting))
        .filter_map(|(_, value)| referenced(value))
        .map(ColorId)
}

pub fn referenced(value: &SettingValue) -> Option<u8> {
    let text = match value {
        SettingValue::One(text) => text,
        SettingValue::Many(texts) => texts.first()?,
    };
    text.trim().parse().ok().filter(|number| *number > 0)
}

pub fn encode(paint: &Paint) -> String {
    let mut encoded = String::new();
    let mut next = 0;
    let mut painted = paint.painted().peekable();
    while let Some((triangle, text)) = painted.next() {
        if triangle > next {
            let _ = write!(encoded, "-{} ", triangle - next);
        }
        let mut count = 1;
        while painted.peek() == Some(&(triangle + count, text)) {
            painted.next();
            count += 1;
        }
        next = triangle + count;
        for byte in text.bytes() {
            if byte.is_ascii_alphanumeric() {
                encoded.push(char::from(byte));
            } else {
                let _ = write!(encoded, "%{byte:02X}");
            }
        }
        if count > 1 {
            let _ = write!(encoded, "*{count}");
        }
        encoded.push(' ');
    }
    encoded.truncate(encoded.trim_end().len());
    encoded
}

pub fn decode(encoded: &str, triangles: usize) -> Option<Paint> {
    let mut paint = Paint::default();
    let mut next = 0_usize;
    for word in encoded.split(' ').filter(|word| !word.is_empty()) {
        if let Some(skipped) = word.strip_prefix('-') {
            next = next.checked_add(skipped.parse().ok()?)?;
            continue;
        }
        let (text, count) = word.split_once('*').map_or(Some((word, 1)), |(text, count)| Some((text, count.parse().ok()?)))?;
        let end = next.checked_add(count).filter(|end| *end <= triangles)?;
        let text = unescape(text)?;
        for triangle in next..end {
            paint.set(triangle, &text);
        }
        next = end;
    }
    Some(paint)
}

fn unescape(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut pieces = text.split('%');
    bytes.extend(pieces.next()?.bytes());
    for piece in pieces {
        bytes.push(u8::from_str_radix(piece.get(..2)?, 16).ok()?);
        bytes.extend(piece.get(2..)?.bytes());
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paint(texts: &[(usize, &str)]) -> Paint {
        let mut paint = Paint::default();
        for (triangle, text) in texts {
            paint.set(*triangle, text);
        }
        paint
    }

    #[test]
    fn known_states_round_trip() {
        for (code, state) in [("4", 1), ("8", 2), ("0C", 3), ("DC", 16), ("EC", 17), ("0FC", 18), ("EFC", 32)] {
            assert!(nodes(code) == Some(vec![Node::Leaf(state)]), "{code}");
            assert_eq!(text(&[Node::Leaf(state)]), code);
        }
    }

    #[test]
    fn broken_paint_is_refused() {
        for code in ["", "C", "FC", "44", "1", "G", "é", "FFFFFFFC"] {
            assert!(nodes(code).is_none(), "{code}");
        }
    }

    #[test]
    fn stored_paint_round_trips() {
        let original = paint(&[(3, "4"), (4, "4"), (5, "0C"), (9, "odd text %"), (10, "8")]);
        let encoded = encode(&original);
        assert_eq!(encoded, "-3 4*2 0C -3 odd%20text%20%25 8");
        assert_eq!(decode(&encoded, 11), Some(original));
        assert_eq!(decode(&encoded, 10), None);
        assert_eq!(encode(&Paint::default()), "");
    }

    #[test]
    fn hostile_stored_paint_is_refused() {
        for encoded in ["4*99999999999", "4*99999999999999999999999", "-18446744073709551615 4 4", "%F", "%é", "4*-1", "%FF"] {
            assert_eq!(decode(encoded, 100), None, "{encoded}");
        }
    }

    #[test]
    fn a_merge_is_explained_and_a_new_stroke_is_not() {
        let master = Coloring { color: ColorId(1), parts: vec![(None, paint(&[(0, "8"), (1, "0C"), (2, "844481")]))] };
        let merge = BTreeMap::from([(ColorId(1), ColorId(1)), (ColorId(2), ColorId(1)), (ColorId(3), ColorId(2))]);
        let merged = master.renumber(&merge).unwrap();
        assert_eq!(master.explain(&merged, &[true]), Some(merge));
        let mut edited = merged;
        edited.parts[0].1.set(7, "4");
        assert_eq!(master.explain(&edited, &[true]), None);
    }
}
