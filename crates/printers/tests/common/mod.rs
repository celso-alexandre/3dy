#![allow(dead_code)]

pub mod kobra;
pub mod mini;


use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::WebPkiClientVerifier;
use rustls::{RootCertStore, ServerConfig, ServerConnection, StreamOwned};
use sha2::{Digest, Sha256};
use slicer_guard::Link;
use slicer_printers::{Contact, Event, Following, Heard, Kind, Load, Model, Pair, PersonsClick, Reason, Seen, Setup, Sockets, Wanted, file_name, new_job, run};

pub fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
pub struct Local {
    pub fixed: Option<Ipv4Addr>,
    pub ports: Mutex<HashMap<u16, u16>>,
    pub asked: Mutex<Vec<u16>>,
}

impl Sockets for Local {
    fn open(&self, port: u16) -> io::Result<TcpStream> {
        locked(&self.asked).push(port);
        let real = locked(&self.ports).get(&port).copied().ok_or(io::ErrorKind::ConnectionRefused)?;
        TcpStream::connect(SocketAddr::from((Ipv4Addr::LOCALHOST, real)))
    }
}

impl Local {
    pub fn listen(&self, port: u16) -> TcpListener {
        let listener = TcpListener::bind(self.fixed.map_or((Ipv4Addr::LOCALHOST, 0), |address| (address, port))).expect("a port");
        locked(&self.ports).insert(port, listener.local_addr().expect("an address").port());
        listener
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Wants {
    Nothing,
    Own,
    Vendor,
}

pub struct Certificates {
    pub plain: Arc<ServerConfig>,
    pub own: Arc<ServerConfig>,
    pub vendor: Arc<ServerConfig>,
    pub client: (String, String),
}

pub fn certificates(name: &str) -> Certificates {
    let made = |name: &str, is_ca: bool| {
        let key = rcgen::KeyPair::generate().expect("a key");
        let mut parameters = rcgen::CertificateParams::new(Vec::<String>::new()).expect("parameters");
        parameters.distinguished_name = rcgen::DistinguishedName::new();
        parameters.distinguished_name.push(rcgen::DnType::CommonName, name);
        if is_ca {
            parameters.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        }
        let certificate = parameters.self_signed(&key).expect("signed");
        (certificate, key)
    };
    let (server, key) = made(name, true);
    let (client, client_key) = made("client", false);
    let (vendor, _) = made("vendor", true);
    #[expect(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = |trusted: Option<&rcgen::Certificate>| {
        let builder = ServerConfig::builder_with_provider(Arc::clone(&provider)).with_protocol_versions(&[&rustls::version::TLS12, &rustls::version::TLS13]).expect("versions");
        let builder = match trusted {
            None => builder.with_no_client_auth(),
            Some(trusted) => {
                let mut roots = RootCertStore::empty();
                roots.add(trusted.der().clone()).expect("a root");
                builder.with_client_cert_verifier(WebPkiClientVerifier::builder_with_provider(Arc::new(roots), Arc::clone(&provider)).build().expect("a verifier"))
            }
        };
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));
        Arc::new(builder.with_single_cert(vec![server.der().clone()], key).expect("a server"))
    };
    Certificates { plain: config(None), own: config(Some(&client)), vendor: config(Some(&vendor)), client: (client.pem(), client_key.serialize_pem()) }
}

pub type Secure = StreamOwned<ServerConnection, TcpStream>;

pub fn secured(config: &Arc<ServerConfig>, stream: TcpStream) -> io::Result<Secure> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut secure = StreamOwned::new(ServerConnection::new(Arc::clone(config)).map_err(io::Error::other)?, stream);
    while secure.conn.is_handshaking() {
        secure.conn.complete_io(&mut secure.sock)?;
    }
    Ok(secure)
}

pub enum Out {
    Say(String, Vec<u8>),
    Raw(Vec<u8>),
    Cut,
}

#[derive(Default)]
pub struct Broker {
    outside: Mutex<Vec<Sender<Out>>>,
    pub wants: Mutex<Option<Wants>>,
    pub logins: AtomicU64,
}

pub fn packet(first: u8, body: &[u8]) -> Vec<u8> {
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

fn take(incoming: &mut Vec<u8>) -> Option<(u8, Vec<u8>)> {
    let first = *incoming.first()?;
    let (mut length, mut used) = (0_usize, 1);
    loop {
        let byte = *incoming.get(used)?;
        length |= usize::from(byte & 0x7F) << (7 * (used - 1));
        used += 1;
        if byte & 0x80 == 0 {
            break;
        }
    }
    if incoming.len() < used + length {
        return None;
    }
    let rest = incoming.split_off(used + length);
    let body = std::mem::replace(incoming, rest).split_off(used);
    Some((first, body))
}

fn text(body: &mut Vec<u8>) -> String {
    let length = usize::from(u16::from_be_bytes([body[0], body[1]]));
    let rest = body.split_off(2 + length);
    let own = std::mem::replace(body, rest).split_off(2);
    String::from_utf8(own).expect("text")
}

pub type Hears = dyn Fn(&str, &serde_json::Value) + Send + Sync;

impl Broker {
    pub fn say(&self, topic: &str, body: &serde_json::Value) {
        self.send(|| Out::Say(topic.to_owned(), body.to_string().into_bytes()));
    }

    pub fn raw(&self, bytes: &[u8]) {
        self.send(|| Out::Raw(bytes.to_vec()));
    }

    pub fn cut(&self) {
        self.send(|| Out::Cut);
        locked(&self.outside).clear();
    }

    fn send(&self, out: impl Fn() -> Out) {
        locked(&self.outside).retain(|own| own.send(out()).is_ok());
    }

    pub fn serve(self: &Arc<Self>, listener: TcpListener, certificates: Arc<Certificates>, user: String, code: String, hears: Arc<Hears>) {
        let broker = Arc::clone(self);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (broker, certificates, user, code, hears) = (Arc::clone(&broker), Arc::clone(&certificates), user.clone(), code.clone(), Arc::clone(&hears));
                std::thread::spawn(move || {
                    let config = match locked(&broker.wants).unwrap_or(Wants::Nothing) {
                        Wants::Nothing => &certificates.plain,
                        Wants::Own => &certificates.own,
                        Wants::Vendor => &certificates.vendor,
                    };
                    let Ok(secure) = secured(config, stream) else { return };
                    let _ = broker.talk(secure, &user, &code, &*hears);
                });
            }
        });
    }

    fn talk(&self, mut stream: Secure, user: &str, code: &str, hears: &Hears) -> io::Result<()> {
        let (sender, outgoing): (Sender<Out>, Receiver<Out>) = channel();
        stream.sock.set_read_timeout(Some(Duration::from_millis(5)))?;
        let mut incoming = Vec::new();
        loop {
            let mut part = [0; 4096];
            match stream.read(&mut part) {
                Ok(0) => return Ok(()),
                Ok(count) => incoming.extend(&part[..count]),
                Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
                Err(error) => return Err(error),
            }
            while let Some((first, mut body)) = take(&mut incoming) {
                match first & 0xF0 {
                    0x10 => {
                        body.drain(..10);
                        let _ = text(&mut body);
                        let is_right = text(&mut body) == user && text(&mut body) == code;
                        self.logins.fetch_add(1, Ordering::AcqRel);
                        stream.write_all(&packet(0x20, &[0, if is_right { 0 } else { 5 }]))?;
                        stream.flush()?;
                        if !is_right {
                            return Ok(());
                        }
                    }
                    0x80 => {
                        locked(&self.outside).push(sender.clone());
                        stream.write_all(&packet(0x90, &[0, 1, 0]))?;
                    }
                    0x30 => {
                        let topic = text(&mut body);
                        hears(&topic, &serde_json::from_slice(&body).expect("a message"));
                    }
                    0xC0 => stream.write_all(&packet(0xD0, &[]))?,
                    _ => return Ok(()),
                }
            }
            for out in outgoing.try_iter() {
                match out {
                    Out::Say(topic, own) => {
                        let mut body = (topic.len() as u16).to_be_bytes().to_vec();
                        body.extend(topic.as_bytes());
                        body.extend(own);
                        stream.write_all(&packet(0x30, &body))?;
                    }
                    Out::Raw(bytes) => stream.write_all(&bytes)?,
                    Out::Cut => return stream.sock.shutdown(std::net::Shutdown::Both),
                }
            }
            stream.flush()?;
        }
    }
}

pub struct Journal(pub PathBuf);

impl Journal {
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!("3dy-starts-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_file(&path);
        Self(path)
    }

    pub fn file(&self) -> File {
        File::options().read(true).write(true).create(true).truncate(false).open(&self.0).expect("a journal")
    }
}

impl Drop for Journal {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub struct Window {
    pub following: Following,
    pub seen: Option<Seen>,
    pub heard: Vec<Heard>,
}

pub const TIME: Duration = Duration::from_secs(30);

impl Window {
    pub fn open(sockets: &Arc<Local>, setup: Setup, journal: File) -> Self {
        let (own, other) = Link::pair().expect("a pair");
        let sockets: Arc<dyn Sockets> = Arc::clone(sockets) as _;
        std::thread::spawn(move || {
            let _ = run(&other, sockets, setup, journal, &|_| ());
        });
        Self { following: Following::new(own), seen: None, heard: Vec::new() }
    }

    fn step(&mut self, time: Duration) -> bool {
        let Some(heard) = self.following.next(time) else { return false };
        if let Heard::Event(Event::Seen(seen)) = &heard {
            self.seen = Some(seen.clone());
        }
        self.heard.push(heard);
        true
    }

    pub fn until<T>(&mut self, what: &str, find: impl Fn(&Heard) -> Option<T>) -> T {
        let started = Instant::now();
        loop {
            if let Some(at) = self.heard.iter().position(|heard| find(heard).is_some()) {
                let heard = self.heard.remove(at);
                self.heard.drain(..at);
                return find(&heard).expect("found");
            }
            assert!(started.elapsed() < 3 * TIME, "{what} never came: {:?} {:?}", self.seen, self.heard);
            self.step(Duration::from_millis(200));
        }
    }

    pub fn until_seen(&mut self, what: &str, is: impl Fn(&Seen) -> bool) -> Seen {
        let started = Instant::now();
        loop {
            if let Some(seen) = self.seen.clone().filter(|seen| is(seen)) {
                return seen;
            }
            assert!(started.elapsed() < 3 * TIME, "{what} never came: {:?} {:?}", self.seen, self.heard);
            self.step(Duration::from_millis(200));
        }
    }

    pub fn ready(&mut self) -> Seen {
        self.until_seen("a ready printer", |seen| seen.contact == Contact::Here && seen.state.phase.is_quiet() && !seen.rolls.is_empty())
    }

    pub fn refused(&mut self, order: &str) -> Reason {
        self.until(order, |heard| match heard {
            Heard::Event(Event::Refused { order: own, why }) if own == order => Some(why.clone()),
            _ => None,
        })
    }

    pub fn wait(&mut self, time: Duration) {
        let started = Instant::now();
        while started.elapsed() < time {
            self.step(Duration::from_millis(50));
        }
    }

    pub fn send(&mut self, load: &(Load, File)) {
        self.following.upload_raw(&load.0, &load.1).expect("sent");
    }

    pub fn upload(&mut self, load: &(Load, File)) {
        self.send(load);
        let job = load.0.job.clone();
        self.until("the upload", |heard| match heard {
            Heard::Event(Event::Uploaded { job: own }) if *own == job => Some(()),
            Heard::Event(Event::UploadFailed { why, .. } | Event::Refused { why, .. }) => panic!("{why:?}"),
            _ => None,
        });
    }

    pub fn upload_fails(&mut self, load: &(Load, File)) -> Reason {
        self.send(load);
        self.until("the end of the upload", |heard| match heard {
            Heard::Event(Event::Uploaded { .. }) => panic!("it was uploaded"),
            Heard::Event(Event::UploadFailed { why, .. } | Event::Refused { why, .. }) => Some(why.clone()),
            _ => None,
        })
    }
}

pub const CLICK: PersonsClick = PersonsClick { plate_is_clear: true, rolls_are_right: true };

pub fn load(kind: Kind, bytes: usize, tools: Vec<Wanted>) -> (Load, File) {
    let job = new_job().expect("a job");
    let path = std::env::temp_dir().join(format!("3dy-load-{}-{job}", std::process::id()));
    let mut file = File::options().read(true).write(true).create_new(true).open(&path).expect("a file");
    std::fs::remove_file(path).expect("removed");
    let content: Vec<u8> = (0..bytes).map(|at| (at * 31 % 251) as u8).collect();
    file.write_all(&content).expect("written");
    let sha256 = Sha256::digest(&content).iter().map(|byte| format!("{byte:02x}")).collect();
    let name = file_name("Test plate", &job, kind);
    (Load { job, name, kind, bytes: bytes as u64, sha256, gcode_md5: "00".repeat(16), plate: "Textured PEI Plate".to_owned(), tools }, file)
}

pub fn red() -> Wanted {
    Wanted { tool: 0, color: [225, 6, 0], material: "PLA".to_owned() }
}

pub fn pairs(load: &Load, seen: &Seen) -> Vec<Pair> {
    slicer_printers::propose(&load.tools, &seen.rolls).into_iter().map(|(_, pair)| pair.expect("a roll")).collect()
}

pub fn setup(model: Model, code: Option<&str>) -> Setup {
    Setup { printer: "test".to_owned(), model, address: Ipv4Addr::LOCALHOST, code: code.and_then(slicer_printers::Secret::new), known: None, are_several_colors_proven: false }
}

