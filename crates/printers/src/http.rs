use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

const LONGEST_HEAD: usize = 16 << 10;
const LONGEST_BODY: usize = 256 << 10;
const TIME: Duration = Duration::from_secs(10);

#[derive(Debug, PartialEq, Eq)]
pub struct Answer {
    pub status: u16,
    pub body: Vec<u8>,
}

fn broken() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn head(stream: &mut impl Read) -> io::Result<String> {
    let mut text = Vec::new();
    let mut byte = [0];
    while !text.ends_with(b"\r\n\r\n") {
        if text.len() == LONGEST_HEAD {
            return Err(broken());
        }
        if stream.read(&mut byte)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        text.push(byte[0]);
    }
    String::from_utf8(text).map_err(|_| broken())
}

fn line(stream: &mut impl Read) -> io::Result<String> {
    let mut text = Vec::new();
    let mut byte = [0];
    while !text.ends_with(b"\r\n") {
        if text.len() == 64 {
            return Err(broken());
        }
        stream.read_exact(&mut byte)?;
        text.push(byte[0]);
    }
    String::from_utf8(text).map(|text| text.trim_end().to_owned()).map_err(|_| broken())
}

fn exactly(stream: &mut impl Read, length: usize, body: &mut Vec<u8>) -> io::Result<()> {
    if body.len() + length > LONGEST_BODY {
        return Err(broken());
    }
    let start = body.len();
    body.resize(start + length, 0);
    stream.read_exact(&mut body[start..])
}

pub fn answer(stream: &mut impl Read) -> io::Result<Answer> {
    let head = head(stream)?;
    let mut lines = head.lines();
    let first = lines.next().ok_or_else(broken)?;
    let status = first.strip_prefix("HTTP/1.").and_then(|rest| rest.split(' ').nth(1)?.parse().ok()).ok_or_else(broken)?;
    let mut length = None;
    let mut is_chunked = false;
    for (name, value) in lines.filter_map(|line| line.split_once(':')) {
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = Some(value.trim().parse::<usize>().map_err(|_| broken())?),
            "transfer-encoding" => is_chunked = value.trim().eq_ignore_ascii_case("chunked"),
            _ => {}
        }
    }
    let mut body = Vec::new();
    if is_chunked {
        loop {
            let size = usize::from_str_radix(line(stream)?.split(';').next().unwrap_or_default().trim(), 16).map_err(|_| broken())?;
            if size == 0 {
                break;
            }
            exactly(stream, size, &mut body)?;
            if !line(stream)?.is_empty() {
                return Err(broken());
            }
        }
    } else if let Some(length) = length {
        exactly(stream, length, &mut body)?;
    } else {
        stream.take(LONGEST_BODY as u64 + 1).read_to_end(&mut body)?;
        if body.len() > LONGEST_BODY {
            return Err(broken());
        }
    }
    Ok(Answer { status, body })
}

pub fn ask(mut stream: TcpStream, method: &str, path: &str) -> io::Result<Answer> {
    stream.set_read_timeout(Some(TIME))?;
    stream.set_write_timeout(Some(TIME))?;
    let host = stream.peer_addr()?;
    let length = if method == "POST" { "Content-Length: 0\r\n" } else { "" };
    stream.write_all(format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nAccept: */*\r\n{length}Connection: close\r\n\r\n").as_bytes())?;
    answer(&mut stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> io::Result<Answer> {
        answer(&mut text.as_bytes())
    }

    #[test]
    fn answers_are_read_in_every_form() {
        let good = Answer { status: 200, body: b"hello".to_vec() };
        for text in [
            "HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\nhellomore",
            "HTTP/1.0 200\r\n\r\nhello",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nhe\r\n3;x\r\nllo\r\n0\r\n\r\n",
        ] {
            assert_eq!(read(text).expect("read"), good, "{text}");
        }
    }

    #[test]
    fn hostile_answers_end_at_once() {
        for text in [
            "",
            "SSH-2.0\r\n\r\n",
            "HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\nhe",
            "HTTP/1.1 200 OK\r\ncontent-length: 999999999999\r\n\r\n",
            "HTTP/1.1 200 OK\r\ncontent-length: -1\r\n\r\n",
            "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\nfffffffffffffff\r\n",
            "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n2\r\nhello",
        ] {
            assert!(read(text).is_err(), "{text}");
        }
        assert!(read(&format!("HTTP/1.1 200 OK\r\nx: {}\r\n\r\n", "a".repeat(LONGEST_HEAD))).is_err());
        assert!(read(&format!("HTTP/1.1 200 OK\r\n\r\n{}", "a".repeat(LONGEST_BODY + 1))).is_err());
    }
}
