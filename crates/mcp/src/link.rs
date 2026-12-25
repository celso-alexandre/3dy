use std::io::{self, BufRead, Read};

use serde_json::Value;

pub const LONGEST_FRAME: usize = 16 << 20;
const MOST_SKIPPED: usize = 256 << 20;

#[derive(Debug, PartialEq)]
pub enum Frame {
    Line(Vec<u8>),
    TooLong,
}

pub fn read_frame(reader: &mut impl BufRead, limit: usize) -> io::Result<Option<Frame>> {
    let mut line = Vec::new();
    let read = reader.by_ref().take(limit as u64 + 1).read_until(b'\n', &mut line)?;
    if read == 0 {
        return Ok(None);
    }
    if line.last() == Some(&b'\n') {
        line.pop();
        return Ok(Some(Frame::Line(line)));
    }
    if line.len() <= limit {
        return Ok(Some(Frame::Line(line)));
    }
    let mut skipped = 0;
    loop {
        if skipped > MOST_SKIPPED {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "a line without an end"));
        }
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(Some(Frame::TooLong));
        }
        let end = available.iter().position(|byte| *byte == b'\n');
        let used = end.map_or(available.len(), |end| end + 1);
        reader.consume(used);
        skipped += used;
        if end.is_some() {
            return Ok(Some(Frame::TooLong));
        }
    }
}

pub fn encode(value: &Value) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(value).unwrap_or_default();
    bytes.push(b'\n');
    bytes
}

pub fn tagged<'a>(value: &'a Value, tag: &str) -> Option<&'a Value> {
    value.as_object().filter(|fields| fields.len() == 1)?.get(tag)
}

pub fn text<'a>(value: &'a Value, field: &str) -> &'a str {
    value.get(field).and_then(Value::as_str).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_without_an_end_is_refused() {
        let mut reader = io::BufReader::new(io::repeat(b'x'));
        assert_eq!(read_frame(&mut reader, 1 << 16).expect_err("refused").kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn frames_end_at_newlines_and_long_ones_are_skipped() {
        let mut reader = io::BufReader::with_capacity(4, &b"one\n\nfar too long line\nlast"[..]);
        let mut frames = Vec::new();
        while let Some(frame) = read_frame(&mut reader, 8).expect("readable") {
            frames.push(frame);
        }
        let line = |text: &str| Frame::Line(text.as_bytes().to_vec());
        assert_eq!(frames, [line("one"), line(""), Frame::TooLong, line("last")]);
    }
}
