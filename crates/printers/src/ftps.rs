use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use crate::model::{Ports, Reason, Stored, StoredFile, shown};
use crate::secret::Secret;
use crate::sockets::Sockets;
use crate::tls::{self, Stream};

const USER: &str = "bblp";
const LONGEST_LINE: usize = 1024;
const MOST_LINES: usize = 64;
const LONGEST_LIST: usize = 1 << 20;
const TIME: Duration = Duration::from_secs(20);
const DATA_TIME: Duration = Duration::from_secs(90);
const SETTLES: Duration = Duration::from_secs(60);
const PART: usize = 32 << 10;
const NO_SPACE: [u16; 2] = [452, 552];

pub struct Files<'a> {
    control: Stream,
    pending: Vec<u8>,
    sockets: &'a dyn Sockets,
    ports: Ports,
    fingerprint: String,
}

type Reply = (u16, String);

fn lost(_: io::Error) -> Reason {
    Reason::ConnectionLost
}

pub fn is_safe(name: &str) -> bool {
    shown(name).is_some() && !name.contains(['/', '\\']) && name != "." && name != ".." && !name.starts_with('-')
}

fn passive_port(text: &str) -> Option<u16> {
    let inside = text.split_once('(')?.1.split_once(')')?.0;
    let numbers: Vec<u8> = inside.split(',').map(|part| part.trim().parse().ok()).collect::<Option<_>>()?;
    let [_, _, _, _, high, low] = numbers[..] else { return None };
    Some(u16::from_be_bytes([high, low]))
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

fn days(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year - era * 400;
    let of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

fn year_of(now: u64) -> i64 {
    let today = (now / 86_400) as i64;
    (1970..9999).take_while(|year| days(*year, 1, 1) <= today).last().unwrap_or(1970)
}

fn changed(month: &str, day: &str, last: &str, now: u64) -> Option<u64> {
    let month = MONTHS.iter().position(|name| *name == month)? as i64 + 1;
    let day: i64 = day.parse().ok().filter(|day| (1..=31).contains(day))?;
    let seconds = match last.split_once(':') {
        None => days(last.parse().ok().filter(|year| (1970..=2200).contains(year))?, month, day) * 86_400,
        Some((hours, minutes)) => {
            let (hours, minutes): (i64, i64) = (hours.parse().ok()?, minutes.parse().ok()?);
            let of = |year| days(year, month, day) * 86_400 + hours * 3600 + minutes * 60;
            let this = of(year_of(now));
            if this > now as i64 + 86_400 { of(year_of(now) - 1) } else { this }
        }
    };
    u64::try_from(seconds).ok()
}

pub struct Entry {
    pub name: String,
    pub is_folder: bool,
    pub bytes: Option<u64>,
    pub changed: Option<u64>,
}

fn entry(line: &str, now: u64) -> Option<Entry> {
    let kind = line.bytes().next()?;
    let mut rest = line;
    let mut fields = Vec::new();
    for _ in 0..8 {
        let (field, after) = rest.trim_start().split_once(' ')?;
        fields.push(field);
        rest = after;
    }
    let name = rest.trim_start_matches(' ');
    (matches!(kind, b'-' | b'd') && is_safe(name)).then(|| Entry {
        name: name.to_owned(),
        is_folder: kind == b'd',
        bytes: fields[4].parse().ok(),
        changed: changed(fields[5], fields[6], fields[7], now),
    })
}

impl<'a> Files<'a> {
    pub fn open(sockets: &'a dyn Sockets, ports: Ports, fingerprint: &str, code: &Secret) -> Result<Self, Reason> {
        let socket = sockets.open(ports.files).map_err(|_| Reason::NoAnswer)?;
        let (control, _) = tls::connect(socket, Some(fingerprint), None)?;
        control.sock.set_read_timeout(Some(TIME)).map_err(lost)?;
        let mut files = Self { control, pending: Vec::new(), sockets, ports, fingerprint: fingerprint.to_owned() };
        files.expect(220)?;
        if files.say(&format!("USER {USER}"))?.0 != 230 {
            match files.say(&format!("PASS {}", code.open()))?.0 {
                230 => {}
                530 => return Err(Reason::WrongCode),
                other => return Err(Reason::FileRefused(other.into())),
            }
        }
        for (line, wanted) in [("PBSZ 0", 200), ("PROT P", 200), ("TYPE I", 200)] {
            files.told(line, wanted)?;
        }
        Ok(files)
    }

    fn line(&mut self) -> Result<String, Reason> {
        loop {
            if let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
                let rest = self.pending.split_off(end + 1);
                let line = std::mem::replace(&mut self.pending, rest);
                return Ok(String::from_utf8_lossy(&line).trim_end().to_owned());
            }
            if self.pending.len() > LONGEST_LINE {
                return Err(Reason::StrangeAnswer("files".to_owned()));
            }
            let mut part = [0; 512];
            let count = self.control.read(&mut part).map_err(lost)?;
            if count == 0 {
                return Err(Reason::ConnectionLost);
            }
            self.pending.extend(&part[..count]);
        }
    }

    fn reply(&mut self) -> Result<Reply, Reason> {
        for _ in 0..MOST_LINES {
            let line = self.line()?;
            let code = line.get(..3).and_then(|code| code.parse::<u16>().ok());
            if let Some(code) = code.filter(|_| line.as_bytes().get(3).is_none_or(|mark| *mark == b' ')) {
                return Ok((code, line));
            }
        }
        Err(Reason::StrangeAnswer("files".to_owned()))
    }

    fn expect(&mut self, wanted: u16) -> Result<String, Reason> {
        match self.reply()? {
            (code, line) if code == wanted => Ok(line),
            (code, _) if NO_SPACE.contains(&code) => Err(Reason::StorageFull),
            (code, _) => Err(Reason::FileRefused(code.into())),
        }
    }

    fn say(&mut self, line: &str) -> Result<Reply, Reason> {
        if line.contains(['\r', '\n']) {
            return Err(Reason::NotListed);
        }
        self.control.write_all(format!("{line}\r\n").as_bytes()).and_then(|()| self.control.flush()).map_err(lost)?;
        self.reply()
    }

    fn told(&mut self, line: &str, wanted: u16) -> Result<String, Reason> {
        match self.say(line)? {
            (code, line) if code == wanted => Ok(line),
            (code, _) if NO_SPACE.contains(&code) => Err(Reason::StorageFull),
            (code, _) => Err(Reason::FileRefused(code.into())),
        }
    }

    fn data_socket(&mut self) -> Result<TcpStream, Reason> {
        let line = self.told("PASV", 227)?;
        let port = passive_port(&line).filter(|port| self.ports.allows(*port) && *port != self.ports.talk && *port != self.ports.files);
        let port = port.ok_or_else(|| Reason::StrangeAnswer("data port".to_owned()))?;
        self.sockets.open(port).map_err(|_| Reason::ConnectionLost)
    }

    fn begin(&mut self, line: &str) -> Result<Stream, Reason> {
        let socket = self.data_socket()?;
        match self.say(line)?.0 {
            125 | 150 => {}
            code if NO_SPACE.contains(&code) => return Err(Reason::StorageFull),
            code => return Err(Reason::FileRefused(code.into())),
        }
        let (stream, _) = tls::connect(socket, Some(&self.fingerprint), None)?;
        stream.sock.set_write_timeout(Some(DATA_TIME)).and_then(|()| stream.sock.set_read_timeout(Some(TIME))).map_err(lost)?;
        Ok(stream)
    }

    pub fn list(&mut self, folder: &str, now: u64) -> Result<Vec<Entry>, Reason> {
        let mut data = self.begin(&format!("LIST {folder}"))?;
        let mut text = Vec::new();
        let mut part = [0; PART];
        loop {
            match data.read(&mut part) {
                Ok(0) => break,
                Ok(count) => text.extend(&part[..count]),
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => break,
                Err(_) => return Err(Reason::ConnectionLost),
            }
            if text.len() > LONGEST_LIST {
                return Err(Reason::StrangeAnswer("list".to_owned()));
            }
        }
        self.expect(226)?;
        Ok(String::from_utf8_lossy(&text).lines().filter_map(|line| entry(line, now)).collect())
    }

    pub fn size(&mut self, path: &str) -> Result<Option<u64>, Reason> {
        match self.say(&format!("SIZE {path}"))? {
            (213, line) => Ok(line.get(4..).and_then(|size| size.trim().parse().ok())),
            _ => Ok(None),
        }
    }

    pub fn delete(&mut self, path: &str) -> Result<(), Reason> {
        self.told(&format!("DELE {path}"), 250).map(drop)
    }

    pub fn store(&mut self, name: &str, input: &mut dyn FnMut(&mut [u8]) -> Result<usize, Reason>, bytes: u64) -> Result<(), Reason> {
        let mut data = self.begin(&format!("STOR {name}"))?;
        let mut part = vec![0; PART];
        loop {
            let count = input(&mut part)?;
            if count == 0 {
                break;
            }
            if data.write_all(&part[..count]).is_err() {
                self.control.sock.set_read_timeout(Some(Duration::from_secs(3))).map_err(lost)?;
                return Err(match self.reply() {
                    Ok((code, _)) if NO_SPACE.contains(&code) => Reason::StorageFull,
                    _ => Reason::UploadCut,
                });
            }
        }
        data.flush().map_err(|_| Reason::UploadCut)?;
        tls::finish(data);
        self.control.sock.set_read_timeout(Some(Duration::from_secs(5))).map_err(lost)?;
        match self.reply() {
            Ok((226, _)) | Err(Reason::ConnectionLost) => {}
            Ok((code, _)) if NO_SPACE.contains(&code) => return Err(Reason::StorageFull),
            Ok((code, _)) => return Err(Reason::UploadRefused(code.into())),
            Err(reason) => return Err(reason),
        }
        self.control.sock.set_read_timeout(Some(TIME)).map_err(lost)?;
        let started = Instant::now();
        loop {
            if self.size(name)? == Some(bytes) {
                return Ok(());
            }
            if started.elapsed() > SETTLES {
                return Err(Reason::UploadCut);
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    pub fn close(mut self) {
        let _ = self.say("QUIT");
        tls::finish(self.control);
    }
}

pub fn is_print_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".gcode") || lower.ends_with(".gcode.3mf")
}

pub fn stored(folder: &str, entry: Entry) -> StoredFile {
    let is_ours = crate::job::is_ours(&entry.name);
    StoredFile { file: Stored { folder: folder.to_owned(), name: entry.name }, bytes: entry.bytes, changed: entry.changed, is_ours }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_798_156_800;

    #[test]
    fn lists_are_read_with_dates_and_odd_names() {
        let line = "-rwxr-xr-x   1 root  root   1234567 Dec 24 18:30 My  file.gcode.3mf";
        let found = entry(line, NOW).expect("an entry");
        assert_eq!((found.name.as_str(), found.bytes, found.is_folder), ("My  file.gcode.3mf", Some(1_234_567), false));
        assert_eq!(found.changed, Some(1_798_137_000));
        assert_eq!(entry("drwxr-xr-x 2 root root 4096 Jan  1  2025 cache", NOW).map(|entry| (entry.is_folder, entry.changed)), Some((true, Some(1_735_689_600))));
        assert_eq!(entry("-rw-r--r-- 1 a b 5 Dec 30 10:00 last year.gcode", NOW).and_then(|entry| entry.changed), Some(days(2025, 12, 30) as u64 * 86_400 + 36_000));
        for bad in ["", "total 5", "lrwxrwxrwx 1 a b 5 Dec 24 18:30 link", "-rw-r--r-- 1 a b 5 Dec 24 18:30 ../../x", "-rw-r--r-- 1 a b 5 Dec 24 18:30 a\u{202e}b", "-rw 1 2"] {
            assert!(entry(bad, NOW).is_none(), "{bad}");
        }
    }

    #[test]
    fn only_a_plain_passive_answer_gives_a_port() {
        assert_eq!(passive_port("227 Entering Passive Mode (10,0,0,9,195,80)."), Some(50000));
        for bad in ["227", "227 (1,2,3)", "227 (1,2,3,4,5,600)", "227 (1,2,3,4,5,6,7)"] {
            assert_eq!(passive_port(bad), None);
        }
    }
}
