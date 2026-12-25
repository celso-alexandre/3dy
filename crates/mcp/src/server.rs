use std::collections::HashMap;
use std::io::{self, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use crate::address::check_peer;
use crate::catalog::{fingerprint, served};
use crate::instance::Owner;
use crate::link::{Frame, LONGEST_FRAME, encode, read_frame, tagged, text};
use crate::workspace::{Finish, Launch};

pub type Wake = Arc<dyn Fn() + Send + Sync>;

const MOST_CONNECTIONS: usize = 32;
const MOST_WAITING_FRAMES: usize = 256;
const HELLO_TIME: Duration = Duration::from_secs(5);
const WRITE_TIME: Duration = Duration::from_secs(10);

pub(crate) enum Event {
    Call { connection: u64, id: u64, session: String, tool: String, arguments: Value },
    Cancel { connection: u64, id: u64 },
    Came { connection: u64, session: String },
    Left { connection: u64 },
    Launch { connection: u64, launch: Launch, wants_window: bool, displays: Vec<String> },
    Changed(slicer_guard::Watched),
    Finished { task: u64, finish: Finish },
}

struct Outlet {
    frames: SyncSender<Vec<u8>>,
    stream: UnixStream,
}

type Offered = Arc<Mutex<Arc<Value>>>;
type Outlets = Arc<Mutex<HashMap<u64, Outlet>>>;

fn open(outlets: &Outlets) -> MutexGuard<'_, HashMap<u64, Outlet>> {
    outlets.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct Inbox {
    pub(crate) events: Receiver<Event>,
    pub(crate) sender: Sender<Event>,
    pub(crate) wake: Wake,
    outlets: Outlets,
    offered: Offered,
    state: Arc<State>,
}

#[derive(Default)]
struct State {
    has_window: AtomicBool,
    is_closed: AtomicBool,
}

impl Inbox {
    pub(crate) fn tell_window(&self) {
        self.state.has_window.store(true, Ordering::Relaxed);
        self.send_to_all(&json!({"window": {}}));
    }

    pub(crate) fn close(&self) {
        self.state.is_closed.store(true, Ordering::Relaxed);
        self.send_to_all(&json!({"moving": {}}));
        thread::sleep(Duration::from_millis(100));
        open(&self.outlets).drain().for_each(|(_, outlet)| drop(outlet.stream.shutdown(std::net::Shutdown::Both)));
    }

    pub(crate) fn offer(&self, tools: Value) {
        *self.offered.lock().unwrap_or_else(PoisonError::into_inner) = Arc::new(tools);
    }

    pub(crate) fn send(&self, connection: u64, value: &Value) {
        let mut outlets = open(&self.outlets);
        let Some(outlet) = outlets.get(&connection) else { return };
        if outlet.frames.try_send(encode(value)).is_err() {
            let _ = outlet.stream.shutdown(std::net::Shutdown::Both);
            outlets.remove(&connection);
        }
    }

    pub(crate) fn connections(&self) -> usize {
        open(&self.outlets).len()
    }

    pub(crate) fn send_to_all(&self, value: &Value) {
        let all: Vec<u64> = open(&self.outlets).keys().copied().collect();
        all.into_iter().for_each(|connection| self.send(connection, value));
    }

    pub(crate) fn wait(&self, time: Duration) -> Option<Event> {
        self.events.recv_timeout(time).ok()
    }
}

#[derive(Clone)]
pub struct Server {
    instance: Arc<str>,
    outlets: Outlets,
    offered: Offered,
    sender: Sender<Event>,
    wake: Wake,
    next: Arc<AtomicU64>,
    state: Arc<State>,
}

pub(crate) fn random_identifier() -> String {
    let mut bytes = [0_u8; 16];
    let read = std::fs::File::open("/dev/urandom").and_then(|mut file| io::Read::read_exact(&mut file, &mut bytes));
    if read.is_err() {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        bytes = (now.as_nanos() ^ u128::from(std::process::id()) << 96).to_le_bytes();
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl Server {
    pub fn new(wake: Wake) -> (Self, Inbox) {
        let (sender, events) = channel();
        let outlets = Outlets::default();
        let offered: Offered = Arc::new(Mutex::new(Arc::new(served().clone())));
        let state = Arc::new(State::default());
        let inbox = Inbox {
            state: state.clone(),
            offered: offered.clone(),
            events,
            sender: sender.clone(),
            wake: wake.clone(),
            outlets: outlets.clone(),
        };
        let next = Arc::new(AtomicU64::new(1));
        (Self { instance: random_identifier().into(), outlets, sender, wake, next, offered, state }, inbox)
    }

    pub fn listen(&self, owner: Owner) -> io::Result<()> {
        let server = self.clone();
        let Owner { listener, lock } = owner;
        thread::Builder::new().name("mcp-listen".into()).spawn(move || {
            let _lock = lock;
            loop {
                match listener.accept() {
                    Ok((stream, _)) => drop(server.attach(stream)),
                    Err(_) => thread::sleep(Duration::from_millis(50)),
                }
            }
        })?;
        Ok(())
    }

    pub fn attach(&self, stream: UnixStream) -> io::Result<()> {
        check_peer(&stream)?;
        if self.state.is_closed.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::ConnectionRefused.into());
        }
        if open(&self.outlets).len() >= MOST_CONNECTIONS {
            return Err(io::Error::other("too many connections"));
        }
        let connection = self.next.fetch_add(1, Ordering::Relaxed);
        let (frames, waiting) = sync_channel::<Vec<u8>>(MOST_WAITING_FRAMES);
        let mut writer = stream.try_clone()?;
        writer.set_write_timeout(Some(WRITE_TIME))?;
        open(&self.outlets).insert(connection, Outlet { frames: frames.clone(), stream: stream.try_clone()? });
        thread::Builder::new().name("mcp-write".into()).spawn(move || {
            while let Ok(frame) = waiting.recv() {
                if writer.write_all(&frame).is_err() {
                    let _ = writer.shutdown(std::net::Shutdown::Both);
                    break;
                }
            }
        })?;
        let server = self.clone();
        thread::Builder::new().name("mcp-read".into()).spawn(move || {
            let _ = server.read(connection, stream, &frames);
            open(&server.outlets).remove(&connection);
            if server.sender.send(Event::Left { connection }).is_ok() {
                (server.wake)();
            }
        })?;
        Ok(())
    }

    fn offered(&self) -> Arc<Value> {
        self.offered.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn read(&self, connection: u64, stream: UnixStream, frames: &SyncSender<Vec<u8>>) -> io::Result<()> {
        stream.set_read_timeout(Some(HELLO_TIME))?;
        let timeouts = stream.try_clone()?;
        let mut reader = BufReader::new(stream);
        let mut session = None;
        while let Some(frame) = read_frame(&mut reader, LONGEST_FRAME)? {
            let Frame::Line(line) = frame else { continue };
            let Ok(value) = serde_json::from_slice::<Value>(&line) else { continue };
            if let Some(hello) = tagged(&value, "hello") {
                timeouts.set_read_timeout(None)?;
                session = Some(text(hello, "session").to_owned());
                if text(hello, "role") == "bridge" && self.sender.send(Event::Came { connection, session: text(hello, "session").to_owned() }).is_ok() {
                    (self.wake)();
                }
                let welcome = json!({"welcome": {
                    "instance": &*self.instance,
                    "version": env!("CARGO_PKG_VERSION"),
                    "window": self.state.has_window.load(Ordering::Relaxed),
                    "catalog": fingerprint(&self.offered()),
                }});
                let _ = frames.try_send(encode(&welcome));
                continue;
            }
            let Some(session) = &session else { return Err(io::ErrorKind::InvalidData.into()) };
            if tagged(&value, "catalog").is_some() {
                let _ = frames.try_send(encode(&json!({"catalog": *self.offered()})));
            } else if let Some(event) = event(connection, session, &value) {
                if self.sender.send(event).is_err() {
                    return Ok(());
                }
                (self.wake)();
            }
        }
        Ok(())
    }
}

fn event(connection: u64, session: &str, value: &Value) -> Option<Event> {
    if let Some(call) = tagged(value, "call") {
        let id = call.get("id")?.as_u64()?;
        let arguments = call.get("arguments").cloned().unwrap_or(Value::Null);
        return Some(Event::Call {
            connection,
            id,
            session: session.to_owned(),
            tool: text(call, "tool").to_owned(),
            arguments,
        });
    }
    if let Some(cancel) = tagged(value, "cancel") {
        return Some(Event::Cancel { connection, id: cancel.get("id")?.as_u64()? });
    }
    let launch = tagged(value, "launch")?;
    let files = launch.get("files").and_then(Value::as_array).into_iter().flatten();
    let files = files.filter_map(Value::as_str).map(PathBuf::from).collect();
    let links = launch.get("links").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    let activation = launch.get("activation").and_then(Value::as_str).map(str::to_owned);
    let displays = launch.get("displays").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    let wants_window = launch.get("window").and_then(Value::as_bool).unwrap_or(true);
    Some(Event::Launch { connection, launch: Launch { files, links, activation }, wants_window, displays })
}
