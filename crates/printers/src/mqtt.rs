use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

use crate::model::Reason;
use crate::tls::Stream;

const CONNECT: u8 = 0x10;
const CONNECT_ANSWER: u8 = 0x20;
const PUBLISH: u8 = 0x30;
const SUBSCRIBE: u8 = 0x82;
const SUBSCRIBE_ANSWER: u8 = 0x90;
const PING: u8 = 0xC0;
const PING_ANSWER: u8 = 0xD0;
const END: u8 = 0xE0;
const LARGEST: usize = 4 << 20;
const KEEP_ALIVE: u16 = 60;
const PING_AFTER: Duration = Duration::from_secs(25);
const SILENCE: Duration = Duration::from_secs(75);
const ANSWER_TIME: Duration = Duration::from_secs(10);
const PART: usize = 16 << 10;

#[derive(Debug, PartialEq, Eq)]
pub struct Message {
    pub topic: String,
    pub body: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
struct Packet {
    first: u8,
    body: Vec<u8>,
}

#[derive(Default)]
struct Incoming(Vec<u8>);

impl Incoming {
    fn next(&mut self) -> io::Result<Option<Packet>> {
        let Some(first) = self.0.first().copied() else { return Ok(None) };
        let (mut length, mut used) = (0_usize, 1);
        loop {
            let Some(byte) = self.0.get(used).copied() else { return Ok(None) };
            length |= usize::from(byte & 0x7F) << (7 * (used - 1));
            used += 1;
            if byte & 0x80 == 0 {
                break;
            }
            if used > 4 {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        if length > LARGEST {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if self.0.len() < used + length {
            return Ok(None);
        }
        let rest = self.0.split_off(used + length);
        let body = std::mem::replace(&mut self.0, rest).split_off(used);
        Ok(Some(Packet { first, body }))
    }
}

fn message(packet: Packet) -> io::Result<Message> {
    let broken = || io::Error::from(io::ErrorKind::InvalidData);
    let (length, rest) = packet.body.split_first_chunk::<2>().ok_or_else(broken)?;
    let (topic, rest) = rest.split_at_checked(usize::from(u16::from_be_bytes(*length))).ok_or_else(broken)?;
    let quality = packet.first >> 1 & 3;
    let body = if quality == 0 { rest } else { rest.get(2..).ok_or_else(broken)? };
    Ok(Message { topic: String::from_utf8(topic.to_vec()).map_err(|_| broken())?, body: body.to_vec() })
}

fn text(into: &mut Vec<u8>, text: &str) {
    into.extend((text.len() as u16).to_be_bytes());
    into.extend(text.as_bytes());
}

fn packet(first: u8, body: &[u8]) -> Vec<u8> {
    let mut all = vec![first];
    let mut length = body.len();
    loop {
        let byte = (length & 0x7F) as u8;
        length >>= 7;
        all.push(if length > 0 { byte | 0x80 } else { byte });
        if length == 0 {
            break;
        }
    }
    all.extend(body);
    all
}

pub struct Session {
    stream: Stream,
    incoming: Incoming,
    heard: Instant,
    pinged: Instant,
}

impl Session {
    pub fn open(stream: Stream, name: &str, user: &str, code: &str, topic: &str) -> Result<Self, Reason> {
        let now = Instant::now();
        let mut session = Self { stream, incoming: Incoming::default(), heard: now, pinged: now };
        let mut body = Vec::new();
        text(&mut body, "MQTT");
        body.extend([4, 0b1100_0010]);
        body.extend(KEEP_ALIVE.to_be_bytes());
        [name, user, code].iter().for_each(|part| text(&mut body, part));
        session.write(&packet(CONNECT, &body)).map_err(|error| refused(&error))?;
        let answer = session.wait(CONNECT_ANSWER).map_err(|error| refused(&error))?;
        match answer.get(1) {
            Some(0) => {}
            Some(4 | 5) => return Err(Reason::WrongCode),
            _ => return Err(Reason::StrangeAnswer("connect".to_owned())),
        }
        let mut body = vec![0, 1];
        text(&mut body, topic);
        body.push(0);
        session.write(&packet(SUBSCRIBE, &body)).map_err(|_| Reason::ConnectionLost)?;
        let answer = session.wait(SUBSCRIBE_ANSWER).map_err(|_| Reason::NoAnswer)?;
        if answer.get(2).is_none_or(|granted| *granted > 2) {
            return Err(Reason::StrangeAnswer("subscribe".to_owned()));
        }
        Ok(session)
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.stream.sock.set_write_timeout(Some(ANSWER_TIME))?;
        self.stream.write_all(bytes)?;
        self.stream.flush()
    }

    fn read(&mut self, time: Duration) -> io::Result<bool> {
        self.stream.sock.set_read_timeout(Some(time.max(Duration::from_millis(1))))?;
        let mut part = [0; PART];
        match self.stream.read(&mut part) {
            Ok(0) => Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(count) => {
                self.incoming.0.extend(&part[..count]);
                self.heard = Instant::now();
                Ok(true)
            }
            Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted) => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn wait(&mut self, wanted: u8) -> io::Result<Vec<u8>> {
        let started = Instant::now();
        loop {
            while let Some(packet) = self.incoming.next()? {
                if packet.first == wanted {
                    return Ok(packet.body);
                }
            }
            if started.elapsed() > ANSWER_TIME {
                return Err(io::ErrorKind::TimedOut.into());
            }
            self.read(Duration::from_millis(200))?;
        }
    }

    pub fn publish(&mut self, topic: &str, body: &[u8]) -> Result<(), Reason> {
        let mut all = Vec::new();
        text(&mut all, topic);
        all.extend(body);
        self.write(&packet(PUBLISH, &all)).map_err(|_| Reason::ConnectionLost)
    }

    pub fn poll(&mut self, time: Duration) -> Result<Vec<Message>, Reason> {
        let lost = |_| Reason::ConnectionLost;
        self.read(time).map_err(lost)?;
        let mut messages = Vec::new();
        while let Some(packet) = self.incoming.next().map_err(lost)? {
            match packet.first & 0xF0 {
                PUBLISH => messages.push(message(packet).map_err(lost)?),
                PING_ANSWER => {}
                _ => return Err(Reason::StrangeAnswer("packet".to_owned())),
            }
        }
        if self.pinged.elapsed() > PING_AFTER {
            self.pinged = Instant::now();
            self.write(&packet(PING, &[])).map_err(lost)?;
        }
        if self.heard.elapsed() > SILENCE {
            return Err(Reason::ConnectionLost);
        }
        Ok(messages)
    }

    pub fn close(mut self) {
        let _ = self.write(&packet(END, &[]));
        crate::tls::finish(self.stream);
    }
}

fn refused(error: &io::Error) -> Reason {
    if crate::tls::is_asking_for_certificate(error) { Reason::NeedsVendorCertificate } else { Reason::NoAnswer }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_arrive_in_any_pieces() {
        let mut body = Vec::new();
        text(&mut body, "a/b");
        body.extend(vec![7; 300]);
        let bytes = [packet(PUBLISH, &body), packet(PING_ANSWER, &[])].concat();
        let mut incoming = Incoming::default();
        let mut found = Vec::new();
        for byte in bytes {
            incoming.0.push(byte);
            found.extend(incoming.next().expect("whole"));
        }
        assert_eq!(found.len(), 2);
        let first = message(found.remove(0)).expect("a message");
        assert_eq!((first.topic.as_str(), first.body.len()), ("a/b", 300));
    }

    #[test]
    fn hostile_packets_are_refused() {
        for bytes in [vec![0x30, 0xFF, 0xFF, 0xFF, 0xFF, 1], vec![0x30, 0xFF, 0xFF, 0xFF, 0x7F]] {
            assert!(Incoming(bytes).next().is_err());
        }
        for body in [vec![], vec![0], vec![0, 9, 1], vec![0, 1, 0xFF]] {
            assert!(message(Packet { first: PUBLISH, body }).is_err());
        }
        assert!(message(Packet { first: PUBLISH | 2, body: vec![0, 1, b'a', 0] }).is_err());
    }
}
