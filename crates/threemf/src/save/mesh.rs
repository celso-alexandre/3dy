use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::io::{self, Read, Write};
use std::sync::Arc;

use slicer_model::{Mesh, PartPaint};
use slicer_package::paint;

use crate::model_file::{PAINT_KINDS, PaintKind, paint_kind, paint_of};
use crate::xml::{self, Element};

pub type Numbers = BTreeMap<u8, u8>;

#[derive(Clone, Debug)]
pub struct Painting {
    pub paint: Arc<PartPaint>,
    pub numbers: Numbers,
}

impl Painting {
    fn renumbered(&self, text: &str) -> String {
        paint::renumber(text, |state| self.numbers.get(&state).copied().unwrap_or(state))
            .unwrap_or_else(|_| text.to_string())
    }

    pub fn is_same(&self, other: &Self) -> bool {
        self.numbers == other.numbers && (Arc::ptr_eq(&self.paint, &other.paint) || self.paint == other.paint)
    }

    pub fn gives(&self, written: &Arc<PartPaint>) -> bool {
        if self.numbers.iter().all(|(from, to)| from == to) {
            return Arc::ptr_eq(&self.paint, written) || self.paint == *written;
        }
        if self.paint.support != written.support || self.paint.seam != written.seam || self.paint.fuzzy != written.fuzzy
        {
            return false;
        }
        let mut known: HashMap<&str, String> = HashMap::new();
        let mut existing = written.color.painted();
        for (triangle, text) in self.paint.color.painted() {
            let expected = known.entry(text).or_insert_with(|| self.renumbered(text));
            if existing.next() != Some((triangle, expected.as_str())) {
                return false;
            }
        }
        existing.next().is_none()
    }
}

pub fn part_universal_identifier(object: u32) -> String {
    format!("{object:08x}-81cb-4c03-9d28-80fed5dfa1dc")
}

struct RenumberedColors<'a> {
    painting: &'a Painting,
    texts: Vec<Option<String>>,
}

impl<'a> RenumberedColors<'a> {
    fn new(painting: &'a Painting) -> Self {
        Self { painting, texts: vec![None; painting.paint.color.texts().count() + 1] }
    }

    fn get(&mut self, triangle: usize) -> &str {
        let color = &self.painting.paint.color;
        let text = &mut self.texts[color.position(triangle)];
        text.get_or_insert_with(|| self.painting.renumbered(color.get(triangle)))
    }
}

const WINDOW: usize = 1 << 18;
const LONGEST_TAG: usize = 1 << 28;

pub struct Scanner<'r> {
    reader: &'r mut dyn Read,
    buffer: Vec<u8>,
    start: usize,
    end: usize,
    is_finished: bool,
}

pub enum Piece<'a> {
    Tag(&'a [u8]),
    Other(&'a [u8]),
}

enum Length {
    Known(usize, bool),
    Unknown,
}

fn find(data: &[u8], wanted: &[u8]) -> Option<usize> {
    let first = wanted[0];
    let mut start = 0;
    while let Some(found) = data[start..].iter().position(|byte| *byte == first) {
        start += found;
        if data[start..].starts_with(wanted) {
            return Some(start);
        }
        start += 1;
    }
    None
}

fn piece_length(data: &[u8], is_last: bool) -> Length {
    if data[0] != b'<' {
        let length = data.iter().position(|byte| *byte == b'<').unwrap_or(data.len());
        return Length::Known(length, false);
    }
    if data.len() < 9 && !is_last {
        return Length::Unknown;
    }
    for (start, end) in [(&b"<!--"[..], &b"-->"[..]), (b"<![CDATA[", b"]]>"), (b"<?", b"?>")] {
        if data.starts_with(start) {
            let found = find(&data[start.len()..], end).map(|found| start.len() + found + end.len());
            return found.map_or(Length::Unknown, |length| Length::Known(length, false));
        }
    }
    let is_declaration = data.starts_with(b"<!");
    let (mut quote, mut brackets) = (0u8, 0usize);
    for (position, byte) in data.iter().enumerate().skip(1) {
        match *byte {
            byte if quote != 0 => quote = if byte == quote { 0 } else { quote },
            b'"' | b'\'' => quote = *byte,
            b'[' if is_declaration => brackets += 1,
            b']' if is_declaration => brackets = brackets.saturating_sub(1),
            b'>' if brackets == 0 => return Length::Known(position + 1, !is_declaration),
            _ => {}
        }
    }
    Length::Unknown
}

impl<'r> Scanner<'r> {
    pub fn new(reader: &'r mut dyn Read) -> Self {
        Self { reader, buffer: vec![0; WINDOW], start: 0, end: 0, is_finished: false }
    }

    fn fill(&mut self) -> io::Result<()> {
        self.buffer.copy_within(self.start..self.end, 0);
        self.end -= self.start;
        self.start = 0;
        if self.end == self.buffer.len() {
            if self.end >= LONGEST_TAG {
                return Err(io::Error::other("a tag is too long"));
            }
            self.buffer.resize(self.end * 2, 0);
        }
        while self.end < self.buffer.len() {
            match self.reader.read(&mut self.buffer[self.end..])? {
                0 => {
                    self.is_finished = true;
                    break;
                }
                count => self.end += count,
            }
        }
        Ok(())
    }

    pub fn next(&mut self) -> io::Result<Option<Piece<'_>>> {
        loop {
            if self.start < self.end {
                let length = piece_length(&self.buffer[self.start..self.end], self.is_finished);
                if let Length::Known(length, is_tag) = length {
                    let start = self.start;
                    self.start += length;
                    let raw = &self.buffer[start..self.start];
                    return Ok(Some(if is_tag { Piece::Tag(raw) } else { Piece::Other(raw) }));
                }
            }
            if self.is_finished {
                let is_empty = self.start == self.end;
                return if is_empty { Ok(None) } else { Err(io::Error::other("the text ends inside a tag")) };
            }
            self.fill()?;
        }
    }
}

pub struct Pieces<'a>(pub std::collections::VecDeque<&'a [u8]>);

impl Read for Pieces<'_> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        while let Some(piece) = self.0.front_mut() {
            let count = piece.len().min(output.len());
            output[..count].copy_from_slice(&piece[..count]);
            *piece = &piece[count..];
            if piece.is_empty() {
                self.0.pop_front();
            }
            if count > 0 {
                return Ok(count);
            }
        }
        Ok(0)
    }
}

pub enum Action<'a> {
    Copy,
    Drop,
    Repaint(&'a Painting),
    Extract(u32, &'a Painting),
}

pub fn rewrite<'a>(
    reader: &mut dyn Read,
    action_for: impl Fn(u32) -> Action<'a>,
    output: &mut dyn Write,
) -> io::Result<()> {
    let mut scanner = Scanner::new(reader);
    let mut depth = 0usize;
    let mut action = Action::Copy;
    let mut colors = None;
    let mut triangle = 0;
    let mut prefix: Option<Vec<u8>> = None;
    while let Some(piece) = scanner.next()? {
        let raw = match piece {
            Piece::Tag(raw) => raw,
            Piece::Other(raw) => {
                if !matches!(action, Action::Drop) {
                    output.write_all(raw)?;
                }
                continue;
            }
        };
        let is_close = raw.starts_with(b"</");
        let is_empty = raw.ends_with(b"/>");
        let full_name = xml::name(raw);
        if prefix.is_none() {
            let root = full_name.strip_suffix(b"model").or_else(|| full_name.strip_suffix(b"object"));
            prefix = Some(root.unwrap_or_default().to_vec());
        }
        let name = prefix.as_deref().and_then(|prefix| full_name.strip_prefix(prefix)).unwrap_or_default();
        if name == b"object" {
            if is_close {
                if !matches!(action, Action::Drop) {
                    output.write_all(raw)?;
                }
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    action = Action::Copy;
                    colors = None;
                }
                continue;
            }
            if depth == 0 {
                let identifier = xml::attribute(raw, "id").and_then(|id| id.trim().parse().ok());
                let wanted = identifier.map_or(Action::Copy, &action_for);
                match &wanted {
                    Action::Extract(identifier, _) => output.write_all(&renamed_object(raw, *identifier))?,
                    Action::Drop => {}
                    _ => output.write_all(raw)?,
                }
                if !is_empty {
                    if let Action::Repaint(painting) | Action::Extract(_, painting) = &wanted {
                        colors = Some((*painting, RenumberedColors::new(painting)));
                    }
                    triangle = 0;
                    depth = 1;
                    action = wanted;
                }
                continue;
            }
            depth += usize::from(!is_empty);
        }
        match &mut colors {
            Some((painting, colors)) if name == b"triangle" && !is_close => {
                rewrite_triangle(raw, &painting.paint, colors.get(triangle), triangle, output)?;
                triangle += 1;
            }
            _ if matches!(action, Action::Drop) => {}
            _ => output.write_all(raw)?,
        }
    }
    Ok(())
}

fn renamed_object(raw: &[u8], identifier: u32) -> Vec<u8> {
    let mut element = Element { open: raw.into(), children: Vec::new(), close: Cow::Borrowed(b"") };
    element.set_attribute("id", &identifier.to_string());
    if element.local_attribute("UUID").is_some() {
        element.set_local_attribute("UUID", "p", &part_universal_identifier(identifier));
    }
    element.open.into_owned()
}

fn rewrite_triangle(
    raw: &[u8],
    paint: &PartPaint,
    color: &str,
    triangle: usize,
    output: &mut dyn Write,
) -> io::Result<()> {
    let wanted = PAINT_KINDS.map(|(kind, _)| match kind {
        PaintKind::Color => color,
        kind => paint_of(paint, kind).get(triangle),
    });
    let mut found = [false; 4];
    let mut copied = 0;
    for attribute in xml::attributes(raw) {
        let Some((kind, _)) = paint_kind(attribute.name) else { continue };
        let Some(position) = PAINT_KINDS.iter().position(|(known, _)| *known == kind) else { continue };
        found[position] = true;
        let text = wanted[position];
        if text.as_bytes() == attribute.value {
            continue;
        }
        let end = attribute.value_start + attribute.value.len();
        if text.is_empty() {
            let has_space = raw[attribute.start - 1].is_ascii_whitespace();
            output.write_all(&raw[copied..attribute.start - usize::from(has_space)])?;
            copied = end + 1;
        } else {
            output.write_all(&raw[copied..attribute.value_start])?;
            output.write_all(xml::escape(text).as_bytes())?;
            copied = end;
        }
    }
    if wanted.iter().zip(found).any(|(text, found)| !found && !text.is_empty()) {
        let mut end = raw.len() - 1;
        if raw[end - 1] == b'/' {
            end -= 1;
        }
        while raw[end - 1].is_ascii_whitespace() {
            end -= 1;
        }
        let end = end.max(copied);
        output.write_all(&raw[copied..end])?;
        for ((_, name), (text, found)) in PAINT_KINDS.iter().zip(wanted.iter().zip(found)) {
            if !found && !text.is_empty() {
                for piece in [" ", name, "=\"", &xml::escape(text), "\""] {
                    output.write_all(piece.as_bytes())?;
                }
            }
        }
        copied = end;
    }
    output.write_all(&raw[copied..])
}

pub struct Style<'a> {
    pub unit: f64,
    pub prefix: &'a str,
    pub production: Option<&'a str>,
}

pub fn write_object(
    identifier: u32,
    mesh: &Mesh,
    painting: &Painting,
    style: &Style,
    output: &mut dyn Write,
) -> io::Result<()> {
    let Style { unit, prefix, production } = *style;
    let uuid = production
        .map(|production| format!(" {production}:UUID=\"{}\"", part_universal_identifier(identifier)))
        .unwrap_or_default();
    write!(
        output,
        "<{prefix}object id=\"{identifier}\"{uuid} type=\"model\">\n   <{prefix}mesh>\n    <{prefix}vertices>\n"
    )?;
    for vertex in &mesh.vertices {
        if unit == 1.0 {
            let [x, y, z] = vertex;
            writeln!(output, "     <{prefix}vertex x=\"{x}\" y=\"{y}\" z=\"{z}\"/>")?;
        } else {
            let [x, y, z] = vertex.map(|value| f64::from(value) / unit);
            writeln!(output, "     <{prefix}vertex x=\"{x}\" y=\"{y}\" z=\"{z}\"/>")?;
        }
    }
    write!(output, "    </{prefix}vertices>\n    <{prefix}triangles>\n")?;
    let mut colors = RenumberedColors::new(painting);
    for (triangle, [first, second, third]) in mesh.triangles.iter().enumerate() {
        write!(output, "     <{prefix}triangle v1=\"{first}\" v2=\"{second}\" v3=\"{third}\"")?;
        for (kind, name) in PAINT_KINDS {
            let text = match kind {
                PaintKind::Color => colors.get(triangle),
                kind => paint_of(&painting.paint, kind).get(triangle),
            };
            if !text.is_empty() {
                write!(output, " {name}=\"{}\"", xml::escape(text))?;
            }
        }
        output.write_all(b"/>\n")?;
    }
    write!(output, "    </{prefix}triangles>\n   </{prefix}mesh>\n  </{prefix}object>")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_file::ModelFile;

    fn painting(texts: &[&str], numbers: &[(u8, u8)]) -> Painting {
        let mut paint = PartPaint::default();
        for (triangle, text) in texts.iter().enumerate() {
            paint.color.set(triangle, text);
        }
        Painting { paint: Arc::new(paint), numbers: numbers.iter().copied().collect() }
    }

    const ENTRY: &str = "<model><resources>\n  <object id=\"1\" p:UUID=\"u\" odd=\"1\"><mesh><vertices/><triangles>\
        <triangle v1=\"0\" v2=\"0\" v3=\"0\" paint_color=\"4\" keep=\"x\"/><triangle v1=\"0\" v2=\"0\" v3=\"0\" />\
        <triangle v1=\"0\" v2=\"0\" v3=\"0\" paint_seam=\"8\" paint_color=\"481\"/></triangles></mesh></object>\n  \
        <object id=\"2\"><mesh/></object></resources></model>";

    struct Slow<'a>(&'a [u8], usize);

    impl Read for Slow<'_> {
        fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
            let count = self.0.len().min(self.1).min(output.len());
            output[..count].copy_from_slice(&self.0[..count]);
            self.0 = &self.0[count..];
            Ok(count)
        }
    }

    fn rewritten<'a>(text: &str, action_for: impl Fn(u32) -> Action<'a>) -> String {
        let mut output = Vec::new();
        rewrite(&mut Slow(text.as_bytes(), 7), action_for, &mut output).unwrap();
        String::from_utf8(output).unwrap()
    }

    #[test]
    fn only_paint_changes() {
        let mut target = painting(&["4", "8", "481"], &[(1, 3), (2, 1)]);
        Arc::make_mut(&mut target.paint).seam.set(2, "8");
        let expected = ENTRY
            .replace("paint_color=\"4\" keep", "paint_color=\"0C\" keep")
            .replace("v3=\"0\" />", "v3=\"0\" paint_color=\"4\" />")
            .replace("paint_color=\"481\"", "paint_color=\"0C41\"");
        let action = |identifier| if identifier == 1 { Action::Repaint(&target) } else { Action::Copy };
        assert_eq!(rewritten(ENTRY, action), expected);
        let action = |identifier| if identifier == 1 { Action::Extract(9, &target) } else { Action::Drop };
        let extracted = rewritten(ENTRY, action);
        assert!(extracted.contains("<object id=\"9\"") && extracted.contains("odd=\"1\"") && !extracted.contains("id=\"2\""));
        let (first, second) = (ModelFile::parse(expected.as_bytes()).unwrap(), ModelFile::parse(extracted.as_bytes()).unwrap());
        assert_eq!(second.objects.len(), 1);
        assert_eq!(first.objects[0].mesh.as_ref().unwrap().paint, second.objects[0].mesh.as_ref().unwrap().paint);
    }

    #[test]
    fn elements_of_other_namespaces_are_not_counted() {
        let text = "<c:model><c:object id=\"1\"><x:triangle/><triangle/><c:triangle/><x:object/></c:object></c:model>";
        let color = painting(&["4"], &[]);
        let expected = text.replace("<c:triangle/>", "<c:triangle paint_color=\"4\"/>");
        assert_eq!(rewritten(text, |_| Action::Repaint(&color)), expected);
    }

    #[test]
    fn paint_can_be_removed() {
        let clean = painting(&[], &[]);
        let text = rewritten(ENTRY, |identifier| if identifier == 1 { Action::Repaint(&clean) } else { Action::Copy });
        assert!(!text.contains("paint_"));
        assert!(text.contains("<triangle v1=\"0\" v2=\"0\" v3=\"0\" keep=\"x\"/>"));
    }

    #[test]
    fn untouched_markup_streams_through_unchanged() {
        let odd = "\u{FEFF}<?xml version='1.0'?><!DOCTYPE m [<!ENTITY a '>'>]><!-- <object id=\"1\"> --><model a='>' b=\"<\">\
            <![CDATA[<object id=\"1\"><triangle/>]]><object id=\"1\"><!-- <triangle/> --><triangle q='/>' /></object >text</model>\n";
        assert_eq!(rewritten(odd, |_| Action::Copy), odd);
        let color = painting(&["4"], &[]);
        assert_eq!(rewritten(odd, |_| Action::Repaint(&color)), odd.replace("q='/>' /", "q='/>' paint_color=\"4\" /"));
        for broken in ["<a", "<!-- ", "<a b=\"", "<![CDATA["] {
            assert!(rewrite(&mut broken.as_bytes(), |_| Action::Copy, &mut Vec::new()).is_err(), "{broken}");
        }
    }

    #[test]
    fn equality_is_judged_after_renumbering() {
        let first = painting(&["4", "", "8"], &[(1, 2), (2, 1)]);
        assert!(first.gives(&painting(&["8", "", "4"], &[]).paint));
        assert!(!first.gives(&painting(&["8", "4", "4"], &[]).paint));
        assert!(!first.gives(&painting(&["8", "", "4", "4"], &[]).paint));
        assert!(!first.gives(&first.paint));
    }

    #[test]
    fn new_meshes_read_back_exactly() {
        let mesh = Mesh { vertices: vec![[0.1, -1e-9, 3e7], [1.0, 2.0, 3.0], [0.0; 3]], triangles: vec![[0, 1, 2]] };
        for (unit, name) in [(1.0, "millimeter"), (25.4, "inch")] {
            let style = Style { unit, prefix: "", production: Some("p") };
            let mut bytes = Vec::new();
            write_object(3, &mesh, &painting(&["4"], &[(1, 32)]), &style, &mut bytes).unwrap();
            let text = format!("<model unit=\"{name}\">{}</model>", String::from_utf8(bytes).unwrap());
            let file = ModelFile::parse(text.as_bytes()).unwrap();
            let read = file.objects[0].mesh.as_ref().unwrap();
            assert_eq!(*read.mesh, mesh);
            assert_eq!(read.paint.color.get(0), "EFC");
        }
    }
}
