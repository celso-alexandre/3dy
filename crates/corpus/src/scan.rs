use std::borrow::Cow;

#[derive(Clone, Copy, Debug)]
pub struct Tag<'a> {
    pub name: &'a str,
    body: &'a str,
    pub empty: bool,
}

#[derive(Debug)]
pub enum Token<'a> {
    Open(Tag<'a>),
    Close(&'a str),
    Text(Cow<'a, str>),
}

pub struct Scanner<'a> {
    text: &'a str,
    at: usize,
}

pub fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

pub fn decode(raw: &str) -> Cow<'_, str> {
    if !raw.contains('&') {
        return Cow::Borrowed(raw);
    }
    let mut text = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(at) = rest.find('&') {
        text.push_str(&rest[..at]);
        rest = &rest[at..];
        let known = rest.find(';').filter(|end| *end <= 12).and_then(|end| {
            let name = &rest[1..end];
            let value = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => match name.strip_prefix('#') {
                    Some(digits) => match digits.strip_prefix(['x', 'X']) {
                        Some(hexadecimal) => u32::from_str_radix(hexadecimal, 16).ok(),
                        None => digits.parse().ok(),
                    }
                    .and_then(char::from_u32),
                    None => None,
                },
            };
            value.map(|value| (value, end + 1))
        });
        match known {
            Some((value, length)) => {
                text.push(value);
                rest = &rest[length..];
            }
            None => {
                text.push('&');
                rest = &rest[1..];
            }
        }
    }
    text.push_str(rest);
    Cow::Owned(text)
}

pub struct Attributes<'a> {
    rest: &'a str,
}

impl<'a> Iterator for Attributes<'a> {
    type Item = (&'a str, &'a str);

    fn next(&mut self) -> Option<Self::Item> {
        let rest = self.rest.trim_start();
        let equals = rest.find('=')?;
        let name = rest[..equals].trim_end();
        let value = rest[equals + 1..].trim_start();
        let quote = value.chars().next().filter(|quote| matches!(quote, '"' | '\''))?;
        let end = value[1..].find(quote)? + 1;
        self.rest = &value[end + 1..];
        Some((name, &value[1..end]))
    }
}

impl<'a> Tag<'a> {
    pub fn attributes(&self) -> Attributes<'a> {
        Attributes { rest: self.body }
    }

    pub fn raw(&self, name: &str) -> Option<&'a str> {
        self.attributes().find(|(candidate, _)| *candidate == name || local(candidate) == name).map(|(_, value)| value)
    }

    pub fn get(&self, name: &str) -> Option<Cow<'a, str>> {
        self.raw(name).map(decode)
    }

    pub fn number(&self, name: &str) -> Option<u32> {
        self.raw(name)?.trim().parse().ok()
    }
}

impl<'a> Scanner<'a> {
    pub fn new(bytes: &'a [u8]) -> Result<Self, String> {
        let text = std::str::from_utf8(bytes).map_err(|_| "not utf-8")?;
        Ok(Self { text, at: 0 })
    }

    fn skip(&mut self, start: usize, end: &str) -> Result<&'a str, String> {
        let length = self.text[start..].find(end).ok_or("unfinished markup")?;
        self.at = start + length + end.len();
        Ok(&self.text[start..start + length])
    }

    pub fn next(&mut self) -> Result<Option<Token<'a>>, String> {
        loop {
            let rest = &self.text[self.at..];
            if rest.is_empty() {
                return Ok(None);
            }
            if !rest.starts_with('<') {
                let length = rest.find('<').unwrap_or(rest.len());
                self.at += length;
                if rest[..length].trim_matches(['\u{feff}', ' ', '\n', '\r', '\t']).is_empty() {
                    continue;
                }
                return Ok(Some(Token::Text(decode(&rest[..length]))));
            }
            if rest.starts_with("<!--") {
                self.skip(self.at + 4, "-->")?;
            } else if rest.starts_with("<![CDATA[") {
                return Ok(Some(Token::Text(Cow::Borrowed(self.skip(self.at + 9, "]]>")?))));
            } else if rest.starts_with("<?") {
                self.skip(self.at + 2, "?>")?;
            } else if rest.starts_with("<!") {
                self.skip(self.at + 2, ">")?;
            } else if rest.starts_with("</") {
                return Ok(Some(Token::Close(self.skip(self.at + 2, ">")?.trim())));
            } else {
                let mut quote = 0u8;
                let length = rest
                    .bytes()
                    .position(|byte| match byte {
                        b'"' | b'\'' if quote == 0 => {
                            quote = byte;
                            false
                        }
                        b'>' if quote == 0 => true,
                        _ => {
                            if byte == quote {
                                quote = 0;
                            }
                            false
                        }
                    })
                    .ok_or("unfinished tag")?;
                self.at += length + 1;
                let inside = &rest[1..length];
                let empty = inside.ends_with('/');
                let inside = inside.strip_suffix('/').unwrap_or(inside);
                let split = inside.find(|character: char| character.is_ascii_whitespace()).unwrap_or(inside.len());
                return Ok(Some(Token::Open(Tag { name: &inside[..split], body: &inside[split..], empty })));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_and_attributes() {
        let source = "\u{feff}<?xml version='1.0'?><!-- <a> --><a b = \"1 > 0\" n:c='&quot;&#233;&#x41;&unknown;'><d/>x &amp; y<![CDATA[<&amp;]]></a >";
        let mut scanner = Scanner::new(source.as_bytes()).unwrap();
        let Some(Token::Open(tag)) = scanner.next().unwrap() else { panic!() };
        assert_eq!((tag.name, tag.empty), ("a", false));
        assert_eq!(tag.get("b").unwrap(), "1 > 0");
        assert_eq!(tag.get("c").unwrap(), "\"éA&unknown;");
        assert!(matches!(scanner.next().unwrap(), Some(Token::Open(tag)) if tag.empty && tag.name == "d"));
        assert!(matches!(scanner.next().unwrap(), Some(Token::Text(text)) if text == "x & y"));
        assert!(matches!(scanner.next().unwrap(), Some(Token::Text(text)) if text == "<&amp;"));
        assert!(matches!(scanner.next().unwrap(), Some(Token::Close("a"))));
        assert!(scanner.next().unwrap().is_none());
    }
}
