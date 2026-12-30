use std::collections::BTreeMap;
use std::io::{self, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use slicer_guard::OwnGroup;
use serde_json::{Value, json};

use crate::stream::UnixStream;
use crate::address::Address;
use crate::answer::Answer;
use crate::catalog::{fingerprint, served};
use crate::link::{Frame, LONGEST_FRAME, encode, read_frame, tagged, text};
use crate::protocol::{Action, ToolCall, handle, progress, tool_list, tool_result};
use crate::server::random_identifier;
use crate::text::fail;

const AFTER_CLOSING: &str = "the person closed the window. Do not open it again only to finish or check earlier work. When the person asks for anything more, about this file or another, open_document opens it again: go on here, not in an older slicer tool";
const RETURN_TIME: Duration = Duration::from_millis(700);
const LAST_WAIT: Duration = Duration::from_secs(5);
const JUST_CLOSED: Duration = Duration::from_secs(15);
const TICK: Duration = Duration::from_millis(250);

#[derive(Clone, Debug)]
pub struct Starter {
    pub program: std::path::PathBuf,
    pub arguments: Vec<std::ffi::OsString>,
}

impl Starter {
    fn start(&self) -> io::Result<()> {
        let mut command = Command::new(&self.program);
        command.args(&self.arguments).envs(crate::session::missing_variables()).own_group();
        let mut child = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
        thread::Builder::new().name("mcp-app".into()).spawn(move || child.wait())?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Waiting {
    pub start: Duration,
    pub silence: Duration,
    pub job: Duration,
}

impl Default for Waiting {
    fn default() -> Self {
        Self { start: Duration::from_secs(20), silence: Duration::from_secs(45), job: Duration::from_secs(25 * 60) }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Dial {
    Start,
    Return,
    Once,
}

#[derive(Clone)]
pub struct Bridge {
    pub address: Address,
    pub starter: Option<Starter>,
}

enum Happened {
    Input(Frame),
    InputEnded,
    Connected(UnixStream),
    NotConnected { was_started: bool },
    Heard { link: u64, value: Value },
    LinkLost { link: u64 },
}

struct Pending {
    call: ToolCall,
    is_sent: bool,
    is_cancelled: bool,
    heard: Instant,
    asked: Instant,
    steps: u64,
    first: Option<(String, Value)>,
}

enum Link {
    Down,
    Dialing,
    Up { number: u64, writer: UnixStream, is_welcome: bool },
}

struct Running<Output> {
    door: Bridge,
    waiting: Waiting,
    output: Output,
    happened: Sender<Happened>,
    session: String,
    tools: Value,
    link: Link,
    links: u64,
    instance: Option<String>,
    pending: BTreeMap<u64, Pending>,
    next: u64,
    lists: Vec<(Value, bool)>,
    knows_tools: bool,
    has_seen_window: bool,
    knows_it_closed: bool,
    lost_at: Option<Instant>,
    is_legacy: bool,
    ended: Option<Instant>,
}

fn needs_no_earlier_answer(call: &ToolCall) -> bool {
    match call.tool.as_str() {
        "open_document" | "find_files" => true,
        "inspect" => call.arguments.get("doc").is_none(),
        "tabs" => only_reads(call) || call.arguments["do"] == "show" && call.arguments.get("doc").is_none(),
        _ => false,
    }
}

fn only_reads(call: &ToolCall) -> bool {
    !crate::desk::writes(&call.tool) || call.tool == "tabs" && matches!(call.arguments["do"].as_str(), None | Some("list"))
}

impl Bridge {
    pub fn run(self, input: impl Read + Send + 'static, output: impl Write, waiting: Waiting) -> io::Result<()> {
        let (happened, events) = channel();
        let sender = happened.clone();
        thread::Builder::new().name("mcp-input".into()).spawn(move || {
            let mut reader = BufReader::new(input);
            loop {
                let frame = match read_frame(&mut reader, LONGEST_FRAME) {
                    Ok(Some(frame)) => frame,
                    Ok(None) => break,
                    Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                        let _ = sender.send(Happened::Input(Frame::TooLong));
                        break;
                    }
                    Err(_) => break,
                };
                if sender.send(Happened::Input(frame)).is_err() {
                    return;
                }
            }
            let _ = sender.send(Happened::InputEnded);
        })?;
        let mut running = Running {
            door: self,
            waiting,
            output,
            happened,
            session: random_identifier(),
            tools: served().clone(),
            link: Link::Down,
            links: 0,
            instance: None,
            pending: BTreeMap::new(),
            next: 1,
            lists: Vec::new(),
            knows_tools: false,
            has_seen_window: false,
            knows_it_closed: false,
            lost_at: None,
            is_legacy: false,
            ended: None,
        };
        loop {
            match events.recv_timeout(TICK) {
                Ok(event) => running.receive(event)?,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
            running.give_up_on_silence()?;
            if running.ended.is_some_and(|ended| running.pending.is_empty() || ended.elapsed() > LAST_WAIT) {
                return Ok(());
            }
        }
    }

    fn connect(&self) -> io::Result<UnixStream> {
        self.address.connect()
    }

    fn start(&self) -> bool {
        self.starter.as_ref().is_some_and(|starter| starter.start().is_ok())
    }

    fn dial(&self, how: Dial, start_time: Duration, happened: &Sender<Happened>) {
        let (door, sender) = (self.clone(), happened.clone());
        let work = move || {
            let time = match how {
                Dial::Start => start_time,
                Dial::Return => RETURN_TIME,
                Dial::Once => Duration::ZERO,
            };
            let may_start = how == Dial::Start;
            let deadline = Instant::now() + time;
            let mut was_started = false;
            loop {
                if let Ok(stream) = door.connect() {
                    let _ = sender.send(Happened::Connected(stream));
                    return;
                }
                was_started = was_started || may_start && door.start();
                if Instant::now() >= deadline || may_start && !was_started {
                    let _ = sender.send(Happened::NotConnected { was_started });
                    return;
                }
                thread::sleep(Duration::from_millis(20));
            }
        };
        if thread::Builder::new().name("mcp-dial".into()).spawn(work).is_err() {
            let _ = happened.send(Happened::NotConnected { was_started: false });
        }
    }
}

impl<Output: Write> Running<Output> {
    fn write(&mut self, value: &Value) -> io::Result<()> {
        self.output.write_all(&encode(value))?;
        self.output.flush()
    }

    fn receive(&mut self, event: Happened) -> io::Result<()> {
        match event {
            Happened::Input(Frame::TooLong) => {
                let body = json!({"code": -32600, "message": "the message is too long"});
                self.write(&json!({"jsonrpc": "2.0", "id": null, "error": body}))
            }
            Happened::Input(Frame::Line(line)) if line.iter().all(u8::is_ascii_whitespace) => Ok(()),
            Happened::Input(Frame::Line(line)) => match handle(&line, &self.tools) {
                Action::Nothing => Ok(()),
                Action::Reply(value) => {
                    self.is_legacy |= value.pointer("/result/protocolVersion").is_some();
                    self.write(&value)
                }
                Action::Cancel(id) => {
                    self.cancel(&id);
                    Ok(())
                }
                Action::List { id, is_modern } => self.list(id, is_modern),
                Action::Call(call) => self.call(call),
            },
            Happened::InputEnded => {
                self.ended = Some(Instant::now());
                Ok(())
            }
            Happened::Connected(stream) => self.connected(stream),
            Happened::NotConnected { was_started } => self.not_connected(was_started),
            Happened::Heard { link, value } if self.is_current(link) => self.heard(&value),
            Happened::LinkLost { link } if self.is_current(link) => {
                self.lost();
                Ok(())
            }
            Happened::Heard { .. } | Happened::LinkLost { .. } => Ok(()),
        }
    }

    fn is_current(&self, link: u64) -> bool {
        matches!(self.link, Link::Up { number, .. } if number == link)
    }

    fn call(&mut self, call: ToolCall) -> io::Result<()> {
        if self.pending.values().any(|pending| pending.call.id == call.id && !pending.is_cancelled) {
            let body = json!({"code": -32600, "message": "a request with this id is still running"});
            return self.write(&json!({"jsonrpc": "2.0", "id": call.id, "error": body}));
        }
        let number = self.next;
        self.next += 1;
        let pending = Pending { call, is_sent: false, is_cancelled: false, heard: Instant::now(), asked: Instant::now(), steps: 0, first: None };
        self.pending.insert(number, pending);
        match self.link {
            Link::Down => self.dial_for_calls(),
            Link::Up { is_welcome: true, .. } => self.send_calls(),
            Link::Dialing | Link::Up { .. } => {}
        }
        Ok(())
    }

    fn dial_for_calls(&mut self) {
        let may_open = |pending: &Pending| {
            let call = &pending.call;
            call.tool == "open_document" || call.tool == "tabs" && call.arguments["do"] == "show"
        };
        let is_long_closed = self.lost_at.is_some_and(|lost| lost.elapsed() > JUST_CLOSED);
        let may_start = !self.has_seen_window || (self.knows_it_closed || is_long_closed) && self.pending.values().any(may_open);
        self.dial(if may_start { Dial::Start } else { Dial::Once });
    }

    fn dial(&mut self, how: Dial) {
        self.link = Link::Dialing;
        self.door.dial(how, self.waiting.start, &self.happened);
    }

    fn list(&mut self, id: Value, is_modern: bool) -> io::Result<()> {
        self.lists.push((id, is_modern));
        if self.knows_tools {
            return self.answer_lists();
        }
        if matches!(self.link, Link::Down) {
            self.dial(Dial::Once);
        }
        Ok(())
    }

    fn answer_lists(&mut self) -> io::Result<()> {
        for (id, is_modern) in std::mem::take(&mut self.lists) {
            self.write(&tool_list(&id, is_modern, &self.tools))?;
        }
        Ok(())
    }

    fn lost(&mut self) {
        self.link = Link::Down;
        self.lost_at = Some(Instant::now());
        if self.pending.is_empty() && !self.lists.is_empty() {
            self.dial(Dial::Once);
        }
        if !self.pending.is_empty() {
            let anything_sent = self.pending.values().any(|pending| pending.is_sent);
            if anything_sent { self.dial(Dial::Return) } else { self.dial_for_calls() }
        }
    }

    fn send(&mut self, value: &Value) {
        if let Link::Up { writer, .. } = &mut self.link
            && writer.write_all(&encode(value)).is_err()
        {
            self.lost();
        }
    }

    fn send_calls(&mut self) {
        let unsent = self.pending.iter().filter(|(_, pending)| !pending.is_sent);
        let waiting: Vec<(u64, Value)> = unsent
            .map(|(number, Pending { call, .. })| {
                (*number, json!({"call": {"id": number, "tool": call.tool, "arguments": call.arguments}}))
            })
            .collect();
        for (number, frame) in waiting {
            if !matches!(self.link, Link::Up { .. }) {
                return;
            }
            if let Some(pending) = self.pending.get_mut(&number) {
                pending.is_sent = true;
                pending.heard = Instant::now();
            }
            self.send(&frame);
        }
    }

    fn cancel(&mut self, id: &Value) {
        let found = self.pending.iter_mut().find(|(_, pending)| pending.call.id == *id && !pending.is_cancelled);
        let Some((number, pending)) = found else { return };
        let number = *number;
        if pending.is_sent {
            pending.is_cancelled = true;
            self.send(&json!({"cancel": {"id": number}}));
        } else {
            self.pending.remove(&number);
        }
    }

    fn connected(&mut self, stream: UnixStream) -> io::Result<()> {
        self.links += 1;
        let number = self.links;
        let Ok(reader) = stream.try_clone() else { return self.not_connected(false) };
        let sender = self.happened.clone();
        thread::Builder::new().name("mcp-link".into()).spawn(move || {
            let mut reader = BufReader::new(reader);
            while let Ok(Some(frame)) = read_frame(&mut reader, 2 * LONGEST_FRAME) {
                let Frame::Line(line) = frame else { continue };
                let Ok(value) = serde_json::from_slice(&line) else { continue };
                if sender.send(Happened::Heard { link: number, value }).is_err() {
                    return;
                }
            }
            let _ = sender.send(Happened::LinkLost { link: number });
        })?;
        self.pending.values_mut().for_each(|pending| pending.heard = Instant::now());
        self.link = Link::Up { number, writer: stream, is_welcome: false };
        let hello = json!({"role": "bridge", "session": self.session, "version": env!("CARGO_PKG_VERSION")});
        self.send(&json!({"hello": hello}));
        Ok(())
    }

    fn not_connected(&mut self, was_started: bool) -> io::Result<()> {
        self.link = Link::Down;
        if !self.lists.is_empty() {
            self.answer_lists()?;
            if !self.pending.is_empty() {
                self.dial_for_calls();
            }
            return Ok(());
        }
        if self.pending.values().any(|pending| pending.is_sent) {
            self.close_sent(true)?;
            if !self.pending.is_empty() {
                self.dial_for_calls();
            }
            return Ok(());
        }
        if self.has_seen_window && !was_started {
            self.knows_it_closed = true;
            let closed = fail!("window_closed").with("next", AFTER_CLOSING);
            let numbers: Vec<u64> = self.pending.keys().copied().collect();
            return numbers.into_iter().try_for_each(|number| self.answer(number, &closed));
        }
        let answer = if was_started { fail!("app_not_available.slow") } else { fail!("app_not_available.closed") };
        let numbers: Vec<u64> = self.pending.keys().copied().collect();
        numbers.into_iter().try_for_each(|number| self.answer(number, &answer))
    }

    fn close_sent(&mut self, may_be_closed: bool) -> io::Result<()> {
        let may_be_closed = may_be_closed && self.has_seen_window;
        self.knows_it_closed |= may_be_closed;
        let answer = |call: &ToolCall| match (may_be_closed, only_reads(call)) {
            (true, true) => fail!("window_closed").with("next", AFTER_CLOSING),
            (true, false) => fail!("app_closed").with("next", AFTER_CLOSING),
            (false, _) => fail!("app_closed").with("next", "inspect before repeating"),
        };
        let sent = self.pending.iter().filter(|(_, pending)| pending.is_sent).map(|(number, pending)| (*number, answer(&pending.call)));
        sent.collect::<Vec<_>>().into_iter().try_for_each(|(number, answer)| self.answer(number, &answer))
    }

    fn answer(&mut self, number: u64, answer: &Answer) -> io::Result<()> {
        let Some(pending) = self.pending.remove(&number) else { return Ok(()) };
        if pending.is_cancelled {
            return Ok(());
        }
        self.write(&tool_result(&pending.call, &answer.data, answer.failed, None))
    }

    fn welcomed(&mut self, welcome: &Value) -> io::Result<()> {
        let instance = text(welcome, "instance").to_owned();
        if self.instance.as_ref() == Some(&instance) {
            self.pending.values_mut().for_each(|pending| pending.is_sent = false);
        } else {
            let may_repeat = |call: &ToolCall| only_reads(call) && needs_no_earlier_answer(call);
            self.pending.values_mut().filter(|pending| may_repeat(&pending.call)).for_each(|pending| pending.is_sent = false);
            self.close_sent(false)?;
            if self.instance.is_some() {
                let stale = self.pending.iter().filter(|(_, pending)| !needs_no_earlier_answer(&pending.call));
                let stale: Vec<u64> = stale.map(|(number, _)| *number).collect();
                let restarted = fail!("app_restarted").with("next", "ids and revs from before are not valid any more: tabs, then open_document if the file is not there");
                stale.into_iter().try_for_each(|number| self.answer(number, &restarted))?;
            }
        }
        self.instance = Some(instance);
        if welcome["window"].as_bool().unwrap_or(false) {
            self.saw_window();
        }
        if let Link::Up { is_welcome, .. } = &mut self.link {
            *is_welcome = true;
        }
        self.knows_tools = text(welcome, "catalog") == fingerprint(&self.tools);
        if !self.knows_tools {
            self.send(&json!({"catalog": {}}));
        }
        self.send_calls();
        if self.knows_tools { self.answer_lists() } else { Ok(()) }
    }

    fn saw_window(&mut self) {
        (self.has_seen_window, self.knows_it_closed) = (true, false);
        if let Some(starter) = &mut self.door.starter {
            starter.arguments.clear();
        }
    }

    fn heard(&mut self, value: &Value) -> io::Result<()> {
        if let Some(welcome) = tagged(value, "welcome") {
            return self.welcomed(welcome);
        }
        if let Some(tools) = tagged(value, "catalog").filter(|tools| tools.is_array()) {
            self.tools = tools.clone();
            self.knows_tools = true;
            if !self.lists.is_empty() {
                return self.answer_lists();
            }
            if self.is_legacy {
                self.write(&json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"}))?;
            }
            return Ok(());
        }
        if let Some(heard) = tagged(value, "progress") {
            let Some(pending) = heard["id"].as_u64().and_then(|number| self.pending.get_mut(&number)) else {
                return Ok(());
            };
            pending.heard = Instant::now();
            pending.steps += 1;
            let Some(token) = pending.call.progress.clone().filter(|_| !pending.is_cancelled) else { return Ok(()) };
            let message = progress(&token, pending.steps, text(heard, "stage"));
            return self.write(&message);
        }
        if tagged(value, "window").is_some() {
            self.saw_window();
            return Ok(());
        }
        if tagged(value, "moving").is_some() {
            self.saw_window();
            self.has_seen_window = false;
            self.pending.retain(|_, pending| !pending.is_cancelled);
            for pending in self.pending.values_mut() {
                pending.is_sent = false;
                if let Some((tool, arguments)) = pending.first.take() {
                    (pending.call.tool, pending.call.arguments) = (tool, arguments);
                }
            }
            self.instance = None;
            self.lost();
            return Ok(());
        }
        let Some(answer) = tagged(value, "answer") else { return Ok(()) };
        let number = answer["id"].as_u64();
        if self.keep_waiting(number, &answer["data"]) {
            return Ok(());
        }
        let Some(pending) = number.and_then(|number| self.pending.remove(&number)) else { return Ok(()) };
        if pending.is_cancelled {
            return Ok(());
        }
        let failed = answer["failed"].as_bool().unwrap_or(true);
        self.write(&tool_result(&pending.call, &answer["data"], failed, answer.get("picture")))
    }

    fn keep_waiting(&mut self, number: Option<u64>, data: &Value) -> bool {
        let Some(job) = data["job"].as_str().filter(|_| data["status"] == "running") else { return false };
        let is_patient = |pending: &Pending| {
            !pending.is_cancelled && pending.call.progress.is_some() && pending.asked.elapsed() < self.waiting.job
        };
        let Some(number) = number.filter(|number| self.pending.get(number).is_some_and(is_patient)) else { return false };
        let Some(mut pending) = self.pending.remove(&number) else { return false };
        let tool = std::mem::replace(&mut pending.call.tool, "job".to_owned());
        let arguments = std::mem::replace(&mut pending.call.arguments, json!({"id": job}));
        if tool != "job" {
            pending.first = Some((tool, arguments));
        }
        pending.is_sent = false;
        self.pending.insert(self.next, pending);
        self.next += 1;
        self.send_calls();
        true
    }

    fn give_up_on_silence(&mut self) -> io::Result<()> {
        if matches!(self.link, Link::Dialing) {
            return Ok(());
        }
        let silent = self.pending.iter().filter(|(_, pending)| pending.heard.elapsed() > self.waiting.silence);
        let silent: Vec<u64> = silent.map(|(number, _)| *number).collect();
        let answer = fail!("app_not_answering");
        let answer = answer.with("next", "inspect before repeating, or repeat with the same request_id");
        silent.into_iter().try_for_each(|number| self.answer(number, &answer))
    }
}
