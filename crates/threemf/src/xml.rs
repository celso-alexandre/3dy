use std::borrow::Cow;
use std::io::{self, Write};
use std::sync::Arc;

use quick_xml::Reader;
use quick_xml::events::Event;

pub const BYTE_ORDER_MARK: &[u8] = b"\xEF\xBB\xBF";
const MAXIMUM_DEPTH: usize = 64;
const MAXIMUM_NODES: usize = 4_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Token<'a> {
    Open(&'a [u8]),
    Empty(&'a [u8]),
    Close(&'a [u8]),
    Other(&'a [u8]),
}

pub struct Tokens<'a> {
    reader: Reader<&'a [u8]>,
    data: &'a [u8],
    position: usize,
    depth: usize,
}

impl<'a> Tokens<'a> {
    pub fn new(data: &'a [u8]) -> Result<Self, String> {
        if data.starts_with(&[0xFF, 0xFE]) || data.starts_with(&[0xFE, 0xFF]) || data.starts_with(b"<\0") {
            return Err("the text is not UTF-8".into());
        }
        let data = data.strip_prefix(BYTE_ORDER_MARK).unwrap_or(data);
        Ok(Self { reader: Reader::from_reader(data), data, position: 0, depth: 0 })
    }

    pub fn position(&self) -> usize {
        self.position
    }

    pub fn next(&mut self) -> Result<Option<Token<'a>>, String> {
        let event = self.reader.read_event().map_err(|error| error.to_string())?;
        let end = usize::try_from(self.reader.buffer_position()).unwrap_or(usize::MAX).min(self.data.len());
        let raw = &self.data[self.position.min(end)..end];
        self.position = end;
        Ok(Some(match event {
            Event::Start(_) => {
                self.depth += 1;
                if self.depth > MAXIMUM_DEPTH {
                    return Err("elements are nested too deeply".into());
                }
                Token::Open(raw)
            }
            Event::Empty(_) => Token::Empty(raw),
            Event::End(_) => {
                self.depth = self.depth.saturating_sub(1);
                Token::Close(raw)
            }
            Event::Eof if self.depth > 0 => return Err("the text ends inside an element".into()),
            Event::Eof => return Ok(None),
            _ => Token::Other(raw),
        }))
    }
}

pub fn name(tag: &[u8]) -> &[u8] {
    let start = usize::from(tag.first() == Some(&b'<'));
    let start = start + usize::from(tag.get(start) == Some(&b'/'));
    let rest = &tag[start.min(tag.len())..];
    let end = rest
        .iter()
        .position(|byte| byte.is_ascii_whitespace() || matches!(byte, b'>' | b'/'))
        .unwrap_or(rest.len());
    &rest[..end]
}

pub fn local(name: &[u8]) -> &[u8] {
    match name.iter().rposition(|byte| *byte == b':') {
        Some(position) => &name[position + 1..],
        None => name,
    }
}

pub struct Attribute<'a> {
    pub name: &'a [u8],
    pub value: &'a [u8],
    pub start: usize,
    pub value_start: usize,
}

pub struct Attributes<'a> {
    tag: &'a [u8],
    position: usize,
}

pub fn attributes(tag: &[u8]) -> Attributes<'_> {
    let start = usize::from(tag.first() == Some(&b'<'));
    Attributes { tag, position: (start + name(tag).len()).min(tag.len()) }
}

impl<'a> Iterator for Attributes<'a> {
    type Item = Attribute<'a>;

    fn next(&mut self) -> Option<Attribute<'a>> {
        let tag = self.tag;
        let mut position = self.position;
        while tag.get(position)?.is_ascii_whitespace() {
            position += 1;
        }
        let start = position;
        while !matches!(tag.get(position)?, b'=' | b'>' | b'/') && !tag[position].is_ascii_whitespace() {
            position += 1;
        }
        let name = &tag[start..position];
        while tag.get(position)?.is_ascii_whitespace() {
            position += 1;
        }
        if tag[position] != b'=' || name.is_empty() {
            return None;
        }
        position += 1;
        while tag.get(position)?.is_ascii_whitespace() {
            position += 1;
        }
        let quote = tag[position];
        if !matches!(quote, b'"' | b'\'') {
            return None;
        }
        let value_start = position + 1;
        let length = tag[value_start..].iter().position(|byte| *byte == quote)?;
        self.position = value_start + length + 1;
        Some(Attribute { name, value: &tag[value_start..value_start + length], start, value_start })
    }
}

pub fn attribute(tag: &[u8], wanted: &str) -> Option<String> {
    attributes(tag).find(|attribute| attribute.name == wanted.as_bytes()).map(|attribute| unescape(attribute.value))
}

pub fn unescape(value: &[u8]) -> String {
    let text = String::from_utf8_lossy(value);
    if !text.contains('&') {
        return text.into_owned();
    }
    let mut output = String::with_capacity(text.len());
    let mut rest = text.as_ref();
    while let Some(start) = rest.find('&') {
        output.push_str(&rest[..start]);
        rest = &rest[start..];
        let end = rest.bytes().take(12).position(|byte| byte == b';');
        let decoded = end.and_then(|end| entity(&rest[1..end]).map(|character| (character, end)));
        match decoded {
            Some((character, end)) => {
                output.push(character);
                rest = &rest[end + 1..];
            }
            None => {
                output.push('&');
                rest = &rest[1..];
            }
        }
    }
    output.push_str(rest);
    output
}

fn entity(name: &str) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => {
            let number = name.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(digits) => u32::from_str_radix(digits, 16).ok()?,
                None => number.parse().ok()?,
            };
            char::from_u32(code)
        }
    }
}

pub fn escape(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' => output.push_str("&quot;"),
            '\'' => output.push_str("&apos;"),
            '\n' => output.push_str("&#10;"),
            '\r' => output.push_str("&#13;"),
            '\t' => output.push_str("&#9;"),
            character if (character as u32) < 0x20 || matches!(character, '\u{FFFE}' | '\u{FFFF}') => {}
            character => output.push(character),
        }
    }
    output
}

#[derive(Clone)]
pub enum Node<'a> {
    Element(Element<'a>),
    Raw(Cow<'a, [u8]>),
    Produced(Arc<Produce<'a>>),
}

pub type Produce<'a> = dyn Fn(&mut dyn Write) -> io::Result<()> + Send + Sync + 'a;

#[derive(Clone)]
pub struct Element<'a> {
    pub open: Cow<'a, [u8]>,
    pub children: Vec<Node<'a>>,
    pub close: Cow<'a, [u8]>,
}

#[derive(Clone, Default)]
pub struct Tree<'a> {
    pub nodes: Vec<Node<'a>>,
}

impl<'a> Tree<'a> {
    pub fn parse(data: &'a [u8], opaque: &[&str]) -> Result<Self, String> {
        let mut tokens = Tokens::new(data)?;
        let mut stack: Vec<Element<'a>> = Vec::new();
        let mut roots = Vec::new();
        if data.starts_with(BYTE_ORDER_MARK) {
            roots.push(Node::Raw(Cow::Borrowed(BYTE_ORDER_MARK)));
        }
        let mut count = 0;
        while let Some(token) = tokens.next()? {
            count += 1;
            if count > MAXIMUM_NODES {
                return Err("the text has too many elements".into());
            }
            let node = match token {
                Token::Open(raw) => {
                    let mut element = Element { open: raw.into(), children: Vec::new(), close: Cow::Borrowed(b"") };
                    if !opaque.iter().any(|name| name.as_bytes() == local(self::name(raw))) {
                        stack.push(element);
                        continue;
                    }
                    let content = tokens.position();
                    let (content_end, close) = skip(&mut tokens)?;
                    element.children.push(Node::Raw(tokens.data[content..content_end].into()));
                    element.close = close.into();
                    Node::Element(element)
                }
                Token::Empty(raw) => {
                    Node::Element(Element { open: raw.into(), children: Vec::new(), close: Cow::Borrowed(b"") })
                }
                Token::Close(raw) => {
                    let Some(mut element) = stack.pop() else { return Err("an element is closed twice".into()) };
                    element.close = raw.into();
                    Node::Element(element)
                }
                Token::Other(raw) => Node::Raw(raw.into()),
            };
            match stack.last_mut() {
                Some(parent) => parent.children.push(node),
                None => roots.push(node),
            }
        }
        Ok(Self { nodes: roots })
    }

    pub fn root(&self) -> Option<&Element<'a>> {
        self.nodes.iter().find_map(|node| match node {
            Node::Element(element) => Some(element),
            _ => None,
        })
    }

    pub fn root_mut(&mut self) -> Option<&mut Element<'a>> {
        self.nodes.iter_mut().find_map(|node| match node {
            Node::Element(element) => Some(element),
            _ => None,
        })
    }

    pub fn write_to(&self, output: &mut dyn Write) -> io::Result<()> {
        self.nodes.iter().try_for_each(|node| node.write_to(output))
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut output = Vec::new();
        let _ = self.write_to(&mut output);
        output
    }
}

fn skip<'a>(tokens: &mut Tokens<'a>) -> Result<(usize, &'a [u8]), String> {
    let mut depth = 0usize;
    loop {
        let before = tokens.position();
        match tokens.next()? {
            Some(Token::Open(_)) => depth += 1,
            Some(Token::Close(raw)) if depth == 0 => return Ok((before, raw)),
            Some(Token::Close(_)) => depth -= 1,
            Some(_) => {}
            None => return Err("the text ends inside an element".into()),
        }
    }
}

impl Node<'_> {
    fn write_to(&self, output: &mut dyn Write) -> io::Result<()> {
        match self {
            Self::Raw(raw) => output.write_all(raw),
            Self::Element(element) => element.write_to(output),
            Self::Produced(produce) => produce(output),
        }
    }

    fn is_space(&self) -> bool {
        matches!(self, Self::Raw(raw) if raw.iter().all(u8::is_ascii_whitespace))
    }
}

impl<'a> Element<'a> {
    pub fn new(name: &str, attributes: &[(&str, &str)]) -> Self {
        let mut open = format!("<{name}");
        for (name, value) in attributes {
            open.push_str(&format!(" {name}=\"{}\"", escape(value)));
        }
        open.push_str("/>");
        Self { open: Cow::Owned(open.into_bytes()), children: Vec::new(), close: Cow::Borrowed(b"") }
    }

    pub fn write_to(&self, output: &mut dyn Write) -> io::Result<()> {
        output.write_all(&self.open)?;
        self.children.iter().try_for_each(|child| child.write_to(output))?;
        output.write_all(&self.close)
    }

    pub fn pieces(&self) -> Vec<&[u8]> {
        let mut pieces = vec![&self.open[..]];
        for child in &self.children {
            match child {
                Node::Raw(raw) => pieces.push(raw),
                Node::Element(element) => pieces.extend(element.pieces()),
                Node::Produced(_) => {}
            }
        }
        pieces.push(&self.close);
        pieces
    }

    pub fn name(&self) -> &[u8] {
        name(&self.open)
    }

    pub fn is(&self, wanted: &str) -> bool {
        local(self.name()) == wanted.as_bytes()
    }

    pub fn attribute(&self, wanted: &str) -> Option<String> {
        attribute(&self.open, wanted)
    }

    pub fn local_attribute(&self, wanted: &str) -> Option<(String, String)> {
        attributes(&self.open)
            .find(|attribute| local(attribute.name).eq_ignore_ascii_case(wanted.as_bytes()))
            .map(|attribute| (String::from_utf8_lossy(attribute.name).into_owned(), unescape(attribute.value)))
    }

    pub fn set_local_attribute(&mut self, wanted: &str, prefix: &str, value: &str) {
        let known = self.local_attribute(wanted).map(|(name, _)| name);
        self.set_attribute(&known.unwrap_or_else(|| format!("{prefix}:{wanted}")), value);
    }

    pub fn number(&self, wanted: &str) -> Option<u32> {
        self.attribute(wanted)?.trim().parse().ok()
    }

    pub fn set_attribute(&mut self, wanted: &str, value: &str) {
        let found = attributes(&self.open)
            .find(|attribute| attribute.name == wanted.as_bytes())
            .map(|attribute| (attribute.value_start, attribute.value.len(), unescape(attribute.value) == value));
        let open = match found {
            Some((_, _, true)) => return,
            Some((start, length, false)) => {
                [&self.open[..start], escape(value).as_bytes(), &self.open[start + length..]].concat()
            }
            None => {
                let mut end = self.open.len().saturating_sub(1);
                if end > 0 && self.open[end - 1] == b'/' {
                    end -= 1;
                }
                while end > 0 && self.open[end - 1].is_ascii_whitespace() {
                    end -= 1;
                }
                let added = format!(" {wanted}=\"{}\"", escape(value));
                [&self.open[..end], added.as_bytes(), &self.open[end..]].concat()
            }
        };
        self.open = Cow::Owned(open);
    }

    pub fn elements(&self) -> impl Iterator<Item = &Element<'a>> {
        self.children.iter().filter_map(|node| match node {
            Node::Element(element) => Some(element),
            _ => None,
        })
    }

    pub fn elements_mut(&mut self) -> impl Iterator<Item = &mut Element<'a>> {
        self.children.iter_mut().filter_map(|node| match node {
            Node::Element(element) => Some(element),
            _ => None,
        })
    }

    pub fn child(&self, wanted: &str) -> Option<&Element<'a>> {
        self.elements().find(|element| element.is(wanted))
    }

    pub fn child_mut(&mut self, wanted: &str) -> Option<&mut Element<'a>> {
        self.elements_mut().find(|element| element.is(wanted))
    }

    pub fn text(&self) -> String {
        let mut raw = Vec::new();
        for child in &self.children {
            if let Node::Raw(text) = child {
                raw.extend_from_slice(text);
            }
        }
        unescape(&raw)
    }

    pub fn set_text(&mut self, text: &str) {
        self.open_for_children("");
        self.children = vec![Node::Raw(Cow::Owned(escape(text).into_bytes()))];
    }

    fn open_for_children(&mut self, indentation: &str) {
        if !self.close.is_empty() {
            return;
        }
        let mut open = self.open.to_vec();
        open.pop();
        if open.last() == Some(&b'/') {
            open.pop();
        }
        while open.last().is_some_and(u8::is_ascii_whitespace) {
            open.pop();
        }
        open.push(b'>');
        self.close = Cow::Owned([b"</", name(&open), b">"].concat());
        self.open = Cow::Owned(open);
        self.children.push(Node::Raw(Cow::Owned(format!("\n{indentation}").into_bytes())));
    }

    pub fn retain(&mut self, mut keep: impl FnMut(&Element<'a>) -> bool) {
        let mut kept: Vec<Node<'a>> = Vec::with_capacity(self.children.len());
        for node in self.children.drain(..) {
            if let Node::Element(element) = &node
                && !keep(element)
            {
                if kept.last().is_some_and(Node::is_space) {
                    kept.pop();
                }
                continue;
            }
            kept.push(node);
        }
        self.children = kept;
    }

    pub fn insert_after(&mut self, position: Option<usize>, element: Element<'a>, indentation: usize) {
        self.open_for_children(&" ".repeat(indentation.saturating_sub(2)));
        let space = Node::Raw(Cow::Owned(format!("\n{}", " ".repeat(indentation)).into_bytes()));
        let at = position.map_or(0, |position| position + 1);
        self.children.splice(at..at, [space, Node::Element(element)]);
    }

    pub fn append(&mut self, element: Element<'a>, indentation: usize) {
        let last = self.children.iter().rposition(|node| !node.is_space());
        self.insert_after(last, element, indentation);
    }

    pub fn metadata(&self) -> impl Iterator<Item = (String, String)> {
        self.elements()
            .filter(|element| element.is("metadata"))
            .filter_map(|element| Some((element.attribute("key")?, element.attribute("value").unwrap_or_default())))
    }

    pub fn metadata_value(&self, key: &str) -> Option<String> {
        self.metadata().find(|(found, _)| found == key).map(|(_, value)| value)
    }

    pub fn set_metadata(&mut self, key: &str, value: &str, indentation: usize) {
        let is_metadata = |node: &Node<'a>, wanted: Option<&str>| match node {
            Node::Element(element) if element.is("metadata") => match (element.attribute("key"), wanted) {
                (Some(found), Some(wanted)) => found == wanted,
                (found, _) => found.is_some(),
            },
            _ => false,
        };
        let found = self.children.iter_mut().find(|node| is_metadata(node, Some(key)));
        if let Some(Node::Element(element)) = found {
            element.set_attribute("value", value);
            return;
        }
        let last = self.children.iter().rposition(|node| is_metadata(node, None));
        self.insert_after(last, Element::new("metadata", &[("key", key), ("value", value)]), indentation);
    }

    pub fn remove_metadata(&mut self, key: &str) {
        self.retain(|element| !(element.is("metadata") && element.attribute("key").as_deref() == Some(key)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "<?xml version=\"1.0\"?>\n<!-- a > b -->\n<config a='1'>\n  <object id=\"2\" odd='x &amp; y'>\n    <metadata key=\"name\" value=\"a&#x26;b\"/>\n    <unknown><![CDATA[<x>]]></unknown>\n  </object>\n  <mesh><v/><v/></mesh>\n</config>\n";

    #[test]
    fn untouched_text_is_identical() {
        let tree = Tree::parse(SAMPLE.as_bytes(), &["mesh"]).unwrap();
        assert_eq!(tree.bytes(), SAMPLE.as_bytes());
        let with_mark = [BYTE_ORDER_MARK, SAMPLE.as_bytes()].concat();
        assert_eq!(Tree::parse(&with_mark, &[]).unwrap().bytes(), with_mark);
    }

    #[test]
    fn edits_touch_only_their_target() {
        let mut tree = Tree::parse(SAMPLE.as_bytes(), &["mesh"]).unwrap();
        let object = tree.root_mut().unwrap().child_mut("object").unwrap();
        assert_eq!(object.attribute("odd").as_deref(), Some("x & y"));
        assert_eq!(object.metadata_value("name").as_deref(), Some("a&b"));
        object.set_metadata("name", "<\"new\">", 4);
        object.set_metadata("extruder", "3", 4);
        object.set_attribute("id", "9");
        let expected = SAMPLE
            .replace("a&#x26;b\"/>", "&lt;&quot;new&quot;&gt;\"/>\n    <metadata key=\"extruder\" value=\"3\"/>")
            .replace("id=\"2\"", "id=\"9\"");
        assert_eq!(String::from_utf8(tree.bytes()).unwrap(), expected);
        let object = tree.root_mut().unwrap().child_mut("object").unwrap();
        object.remove_metadata("extruder");
        object.set_metadata("name", "a&b", 4);
        object.set_attribute("id", "2");
        assert_eq!(String::from_utf8(tree.bytes()).unwrap(), SAMPLE.replace("&#x26;", "&amp;"));
    }

    #[test]
    fn empty_elements_can_receive_children() {
        let mut element = Element::new("plate", &[]);
        element.set_metadata("a", "1", 4);
        let mut output = Vec::new();
        element.write_to(&mut output).unwrap();
        assert_eq!(String::from_utf8(output).unwrap(), "<plate>\n    <metadata key=\"a\" value=\"1\"/>\n  </plate>");
    }

    #[test]
    fn hostile_text_is_an_error() {
        let deep = "<a>".repeat(100_000);
        for text in ["<a>", "<a></b>", "<a", "</a>", "<a><b></a></b>", "<!-- ", deep.as_str()] {
            assert!(Tree::parse(text.as_bytes(), &[]).is_err(), "{text:.20}");
        }
        assert!(Tree::parse(b"\xFF\xFE<\0a\0", &[]).is_err());
        let bomb = "<!DOCTYPE a [<!ENTITY b \"bbbb\"><!ENTITY c \"&b;&b;\">]><a k=\"&c;\">&c;</a>";
        let tree = Tree::parse(bomb.as_bytes(), &[]).unwrap();
        assert_eq!(tree.root().unwrap().attribute("k").as_deref(), Some("&c;"));
    }
}
