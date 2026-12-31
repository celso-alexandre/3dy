use std::collections::{BTreeMap, HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use slicer_editor::{Batch, Command, Origin};
use slicer_guard::Watched;
use slicer_model::{ObjectId, PlateId, UnitId};

use crate::instance::own_displays;
use crate::takeover::Alone;
use crate::answer::{Answer, fields};
use crate::catalog::offered;
use crate::changed::{changed_step, take_model_step};
use crate::check::check;
use crate::control::{ClaudeCall, ClaudeNow, deed, described, may_run_after_taking_over, only_looks, took_over};
use crate::full::{count_step, denser_step, fill_step, run_step};
use crate::making::{ModelWish, begin};
use crate::outside::Control;
use crate::prices::{Cents, PriceFor};
use crate::project::open_project;
use crate::server::{Event, Inbox};
use crate::text::{fail, say};
use crate::tools::edit::write_prices;
use crate::tools::files::{open_by_person, open_picture_by_person, paste_by_person, save_by_person};
use crate::tools::outside::slice_by_person;
use crate::workspace::{Finish, Launch, Step, Tab, WindowEvent, Workspace};

#[derive(Clone, Copy, Debug)]
pub struct Patience {
    pub busy: Duration,
    pub running: Duration,
    pub heartbeat: Duration,
}

impl Default for Patience {
    fn default() -> Self {
        Self { busy: Duration::from_secs(3), running: Duration::from_secs(90), heartbeat: Duration::from_secs(5) }
    }
}

const LEAVING_TIME: Duration = Duration::from_secs(60);
const RETRY: Duration = Duration::from_millis(30);
const OWN_LANE: u64 = 0;
const MAKE: &str = "make";
const MOST_ANSWERS: usize = 256;
const MOST_JOBS: usize = 64;
const MOST_TASKS: usize = 8;
const MOST_QUEUED: usize = 1000;
const LONGEST_REQUEST_ID: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Caller {
    connection: u64,
    id: u64,
}

enum Own {
    Open(PathBuf),
}

struct Call {
    own: Option<Own>,
    callers: Vec<Caller>,
    lane: u64,
    keys: Vec<String>,
    tool: String,
    arguments: Value,
    not_before: Instant,
    arrived: Instant,
    busy_since: Option<Instant>,
    claude: Option<ClaudeCall>,
    file: Option<String>,
}

struct Task {
    call: Call,
    control: Control,
    blocks: bool,
    started: Instant,
    job: Option<String>,
}

struct Kept {
    keys: Vec<String>,
    tool: String,
    arguments: Value,
    answer: Answer,
}

enum Known {
    New,
    Attached,
    Answered(Answer),
}

pub struct Desk {
    workspace: Workspace,
    inbox: Inbox,
    patience: Patience,
    queue: VecDeque<Call>,
    tasks: BTreeMap<u64, Task>,
    next_task: u64,
    next_job: u64,
    kept: VecDeque<Kept>,
    jobs: VecDeque<(String, Answer)>,
    heartbeat: Instant,
    wanting: Vec<Call>,
    launching: Vec<u64>,
    is_wanted_elsewhere: bool,
    follow: Option<Follow>,
    followed: Vec<Watched>,
    chats: BTreeMap<u64, u32>,
    numbers: Vec<String>,
    next_call: u64,
}

pub type Follow = Box<dyn Fn(&[Watched]) + Send>;

pub fn writes(tool: &str) -> bool {
    matches!(tool, "open_document" | "tabs" | "edit" | "fill_plate" | "paint" | "history" | "save_document" | "export" | "print")
}

fn may_leave_unsaved(tool: &str) -> bool {
    matches!(tool, "open_document" | "inspect" | "edit" | "fill_plate" | "paint" | "history" | "slice" | "export")
}

fn internal_error() -> Answer {
    fail!("internal_error")
}

fn guarded(run: impl FnOnce() -> Step) -> Step {
    catch_unwind(AssertUnwindSafe(run)).unwrap_or_else(|_| Step::Answer(internal_error()))
}

impl Desk {
    pub fn new(workspace: Workspace, inbox: Inbox, patience: Patience) -> Self {
        inbox.offer(offered(&workspace.outside));
        Self {
            workspace,
            inbox,
            patience,
            queue: VecDeque::new(),
            tasks: BTreeMap::new(),
            next_task: 1,
            next_job: 1,
            kept: VecDeque::new(),
            jobs: VecDeque::new(),
            heartbeat: Instant::now(),
            wanting: Vec::new(),
            launching: Vec::new(),
            is_wanted_elsewhere: false,
            follow: None,
            followed: Vec::new(),
            chats: BTreeMap::new(),
            numbers: Vec::new(),
            next_call: 1,
        }
    }

    pub fn workspace(&self) -> &Workspace {
        &self.workspace
    }

    pub fn workspace_mut(&mut self) -> &mut Workspace {
        &mut self.workspace
    }

    pub fn run(&mut self, stop: &AtomicBool) {
        while !stop.load(Ordering::Relaxed) {
            let now = Instant::now();
            let next = self.turn(now).unwrap_or(now + Duration::from_millis(200));
            let time = next.saturating_duration_since(Instant::now()).min(Duration::from_millis(200));
            if let Some(event) = self.inbox.wait(time) {
                self.receive(event, Instant::now());
            }
        }
    }

    pub fn watch(&mut self, follow: Follow) -> impl Fn(Watched) + Send + 'static + use<> {
        self.follow = Some(follow);
        let (sender, wake) = (self.inbox.sender.clone(), self.inbox.wake.clone());
        move |changed| {
            if sender.send(Event::Changed(changed)).is_ok() {
                wake();
            }
        }
    }

    fn follow_files(&mut self) {
        let Some(follow) = &self.follow else { return };
        let files = self.workspace.followed();
        if files != self.followed {
            follow(&files);
            self.followed = files;
        }
    }

    pub fn take_newer_model(&mut self, tab: &str, piece: &ObjectId) {
        let step = guarded(|| take_model_step(&mut self.workspace, tab, piece, false));
        self.settle(Self::own_call(None, "changed"), step, None, Control::default(), Instant::now(), None);
    }

    pub fn without_window(&mut self) {
        self.workspace.has_window = false;
    }

    pub fn serve_alone(&mut self, idle: Option<Duration>) -> Alone {
        let mut quiet_since = Instant::now();
        loop {
            let now = Instant::now();
            let next = self.turn(now).unwrap_or(now + Duration::from_millis(200));
            if self.is_wanted_elsewhere {
                return Alone::Elsewhere;
            }
            if !self.wanting.is_empty() || !self.launching.is_empty() {
                return Alone::WindowWanted;
            }
            if self.inbox.connections() > 0 || !self.tasks.is_empty() || !self.queue.is_empty() {
                quiet_since = Instant::now();
            } else if idle.is_some_and(|idle| quiet_since.elapsed() > idle) {
                match self.workspace.tabs().iter().any(Tab::is_unsaved).then(|| self.workspace.protect_now()) {
                    Some(Err(error)) => {
                        eprintln!("the session stays, its work has no copy: {error}");
                        quiet_since = Instant::now();
                    }
                    _ => return Alone::Idle,
                }
            }
            let time = next.saturating_duration_since(Instant::now()).min(Duration::from_millis(200));
            if let Some(event) = self.inbox.wait(time) {
                self.receive(event, Instant::now());
            }
        }
    }

    pub fn is_asked_by_person(&self) -> bool {
        !self.launching.is_empty()
    }

    pub fn window_is_open(&mut self) {
        self.workspace.has_window = true;
        self.inbox.tell_window();
        let tabs: Vec<(String, PathBuf)> = self.workspace.tabs().iter().map(|tab| (tab.id.clone(), tab.path.clone().unwrap_or_default())).collect();
        self.workspace.events.clear();
        for (tab, path) in tabs {
            self.workspace.tell(WindowEvent::Opened { tab, path, was_open: false, by_person: false });
        }
        for call in std::mem::take(&mut self.wanting).into_iter().rev() {
            self.queue.push_front(call);
        }
        for connection in std::mem::take(&mut self.launching) {
            self.inbox.send(connection, &json!({"launched": {}}));
        }
    }

    pub fn window_failed(&mut self, reason: &str) -> bool {
        for call in std::mem::take(&mut self.wanting) {
            let answer = fail!("no_window").with("reason", reason).with("next", "nothing was lost; go on without a window, use view for yourself");
            self.finish(call, None, answer);
        }
        !self.launching.is_empty()
    }

    pub fn leave(&mut self, folder: &Path) -> std::io::Result<()> {
        let left = self.finish_changes().and_then(|()| self.workspace.leave(folder));
        self.is_wanted_elsewhere = false;
        if let Err(error) = left {
            for connection in std::mem::take(&mut self.launching) {
                self.inbox.send(connection, &json!({"launched": {"failed": true}}));
            }
            return Err(error);
        }
        self.tasks.values().for_each(|task| task.control.cancel());
        for connection in std::mem::take(&mut self.launching) {
            self.inbox.send(connection, &json!({"launched": {"take_over": true}}));
        }
        self.inbox.close();
        Ok(())
    }

    fn finish_changes(&mut self) -> std::io::Result<()> {
        let limit = Instant::now() + LEAVING_TIME;
        let is_landing = |task: &Task| task.blocks || writes(&task.call.tool) || task.call.tool == "recovery";
        while self.tasks.values().any(is_landing) {
            if Instant::now() > limit {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            if let Some(event) = self.inbox.wait(Duration::from_millis(50)) {
                self.receive(event, Instant::now());
            }
        }
        Ok(())
    }

    pub fn turn(&mut self, now: Instant) -> Option<Instant> {
        while let Ok(event) = self.inbox.events.try_recv() {
            self.receive(event, now);
        }
        self.work(now);
        self.tend(now);
        self.workspace.settle_newer();
        self.workspace.fit_makings();
        self.follow_files();
        let recovery = self.write_recovery(now);
        let retry = self.queue.iter().map(|call| call.not_before).filter(|time| *time > now).min();
        let waiting = !self.queue.is_empty() || !self.tasks.is_empty();
        let beat = waiting.then_some(self.heartbeat + self.patience.heartbeat);
        let patience = self.tasks.values().filter(|task| !task.call.callers.is_empty());
        let patience = patience.map(|task| task.started + self.patience.running).min();
        [retry, beat, patience, recovery].into_iter().flatten().min()
    }

    fn receive(&mut self, event: Event, now: Instant) {
        match event {
            Event::Call { connection, id, session, tool, arguments } => {
                let mut keys = vec![format!("call:{session}:{id}")];
                if let Some(request) = arguments.get("request_id").and_then(Value::as_str).filter(|_| writes(&tool)) {
                    keys.push(format!("request:{}", request.chars().take(LONGEST_REQUEST_ID).collect::<String>()));
                }
                let caller = Caller { connection, id };
                match self.known(&keys, &tool, &arguments, caller, now) {
                    Known::Attached => {}
                    Known::Answered(answer) => self.send(caller, &answer),
                    Known::New if self.queue.len() >= MOST_QUEUED => {
                        self.send(caller, &fail!("too_many_requests"));
                    }
                    Known::New if self.workspace.is_taken_over && !may_run_after_taking_over(&tool, &arguments) => {
                        self.send(caller, &took_over());
                    }
                    Known::New => {
                        self.next_call += 1;
                        let number = self.number_of(&session);
                        let claude = (tool != "job").then(|| described(&self.workspace, number, self.next_call, &tool, &arguments));
                        let tab = claude.as_ref().and_then(|call| call.tab.as_ref());
                        let file = tab.and_then(|id| self.workspace.tabs().iter().find(|tab| tab.id == *id)).and_then(|tab| tab.file_name());
                        self.queue.push_back(Call {
                            own: None,
                            callers: vec![caller],
                            lane: connection,
                            keys,
                            tool,
                            arguments,
                            not_before: now,
                            arrived: now,
                            busy_since: None,
                            claude,
                            file,
                        });
                    }
                }
            }
            Event::Came { connection, session } => {
                let number = self.number_of(&session);
                self.chats.insert(connection, number);
            }
            Event::Left { connection } => {
                if let Some(claude) = self.chats.remove(&connection)
                    && self.chats.values().all(|other| *other != claude)
                {
                    self.workspace.tell(WindowEvent::ClaudeLeft { claude });
                }
            }
            Event::Cancel { connection, id } => self.cancel(Caller { connection, id }),
            Event::Changed(changed) => {
                let step = guarded(|| changed_step(&mut self.workspace, changed));
                self.settle(Self::own_call(None, "changed"), step, None, Control::default(), now, None);
            }
            Event::Launch { connection, launch, wants_window, displays } => self.launch(connection, launch, wants_window, &displays),
            Event::Finished { task, finish } => {
                let Some(task) = self.tasks.remove(&task) else { return };
                let is_refused = self.workspace.is_taken_over && task.call.claude.as_ref().is_some_and(|call| !only_looks(&call.tool, &task.call.arguments));
                let step = match is_refused {
                    true if task.call.tool == "open_document" => Step::Answer(took_over()),
                    true => guarded(|| self.workspace.without_changes_by_claude(finish)),
                    false => guarded(|| finish(&mut self.workspace)),
                };
                self.settle(task.call, step, task.job, task.control, now, None);
            }
        }
    }

    fn number_of(&mut self, session: &str) -> u32 {
        let known = self.numbers.iter().position(|known| known == session).unwrap_or_else(|| {
            self.numbers.push(session.to_owned());
            self.numbers.len() - 1
        });
        u32::try_from(known + 1).unwrap_or(u32::MAX)
    }

    pub fn claude_now(&self) -> ClaudeNow {
        let running = self.tasks.values().filter_map(|task| {
            let (stage, share) = task.control.stage();
            Some(ClaudeCall { stage, share, ..task.call.claude.clone()? })
        });
        let waiting = self.queue.iter().chain(&self.wanting).filter_map(|call| call.claude.clone());
        ClaudeNow { is_connected: !self.chats.is_empty(), calls: running.chain(waiting).collect() }
    }

    pub fn is_taken_over(&self) -> bool {
        self.workspace.is_taken_over
    }

    pub fn person_takes_over(&mut self) {
        if !std::mem::replace(&mut self.workspace.is_taken_over, true) {
            self.workspace.tell(WindowEvent::TakenOver { is_taken_over: true });
        }
        let is_stopped = |call: &Call| call.claude.is_some() && !may_run_after_taking_over(&call.tool, &call.arguments);
        self.tasks.values().filter(|task| is_stopped(&task.call)).for_each(|task| task.control.cancel());
        let (stopped, waiting): (Vec<Call>, Vec<Call>) = std::mem::take(&mut self.queue).into_iter().partition(is_stopped);
        self.queue.extend(waiting);
        let stopped: Vec<Call> = stopped.into_iter().chain(std::mem::take(&mut self.wanting)).collect();
        stopped.into_iter().for_each(|call| self.finish(call, None, took_over()));
    }

    pub fn person_gives_back(&mut self) {
        self.workspace.give_back();
    }

    fn known(&mut self, keys: &[String], tool: &str, arguments: &Value, caller: Caller, now: Instant) -> Known {
        let same = |other: &[String]| other.iter().any(|key| keys.contains(key));
        let reused = || fail!("request_id_reused");
        if let Some(kept) = self.kept.iter().find(|kept| same(&kept.keys)) {
            let equal = kept.tool == tool && kept.arguments == *arguments;
            return Known::Answered(if equal { kept.answer.clone() } else { reused() });
        }
        let started = self.tasks.values_mut().find(|task| same(&task.call.keys));
        let restarted = started.map(|task| {
            task.started = now;
            &mut task.call
        });
        let Some(call) = restarted.or_else(|| self.queue.iter_mut().find(|call| same(&call.keys))) else {
            return Known::New;
        };
        if call.tool != tool || call.arguments != *arguments {
            return Known::Answered(reused());
        }
        if !call.callers.contains(&caller) {
            call.callers.push(caller);
        }
        Known::Attached
    }

    fn work(&mut self, now: Instant) {
        let mut closed: HashSet<u64> =
            self.tasks.values().filter(|task| task.blocks).map(|task| task.call.lane).collect();
        let mut index = 0;
        while index < self.queue.len() {
            let call = &self.queue[index];
            let waits = call.not_before > now || (closed.contains(&call.lane) && call.tool != "job");
            if waits || self.tasks.len() >= MOST_TASKS {
                closed.insert(call.lane);
                index += 1;
                continue;
            }
            let Some(call) = self.queue.remove(index) else { break };
            let lane = call.lane;
            let before = self.queue.len();
            self.start(call, now, index);
            if self.queue.len() > before || self.tasks.values().any(|task| task.blocks && task.call.lane == lane) {
                closed.insert(lane);
            }
        }
    }

    fn start(&mut self, mut call: Call, now: Instant, position: usize) {
        if call.tool == "job" {
            return self.job(call);
        }
        if let Some(own) = call.claude.as_mut().filter(|own| !own.is_running) {
            own.is_running = true;
            let own = own.clone();
            self.workspace.tell(WindowEvent::ClaudeBegan(own));
        }
        let step = match (call.own.take(), check(&call.tool, &call.arguments)) {
            (Some(Own::Open(path)), _) => open_by_person(path),
            (None, Err(answer)) => Step::Answer(answer),
            (None, Ok(())) => {
                let (tool, arguments) = (call.tool.as_str(), &call.arguments);
                guarded(|| self.workspace.call(tool, arguments))
            }
        };
        self.settle(call, step, None, Control::default(), now, Some(position));
    }

    fn settle(
        &mut self,
        mut call: Call,
        step: Step,
        job: Option<String>,
        control: Control,
        now: Instant,
        position: Option<usize>,
    ) {
        match step {
            Step::Answer(answer) => self.finish(call, job, answer),
            Step::Window => self.wanting.push(call),
            Step::Busy(answer) => {
                let since = *call.busy_since.get_or_insert(now);
                if now.saturating_duration_since(since) >= self.patience.busy {
                    return self.finish(call, job, answer);
                }
                call.not_before = now + RETRY;
                self.queue.insert(position.unwrap_or(0).min(self.queue.len()), call);
            }
            Step::Work { blocks, run } => {
                let task = self.next_task;
                self.next_task += 1;
                let (sender, wake, watched) = (self.inbox.sender.clone(), self.inbox.wake.clone(), control.clone());
                let spawned = thread::Builder::new().name(format!("mcp-{}", call.tool)).spawn(move || {
                    let finish = catch_unwind(AssertUnwindSafe(|| run(&watched)))
                        .unwrap_or_else(|_| Box::new(|_: &mut Workspace| Step::Answer(internal_error())) as Finish);
                    if sender.send(Event::Finished { task, finish }).is_ok() {
                        wake();
                    }
                });
                if spawned.is_err() {
                    return self.finish(call, job, internal_error());
                }
                self.tasks.insert(task, Task { call, control, blocks, started: now, job });
            }
        }
    }

    fn finish(&mut self, call: Call, job: Option<String>, answer: Answer) {
        let is_stopped = |own: &ClaudeCall| self.workspace.is_taken_over && answer.failed && !may_run_after_taking_over(&own.tool, &call.arguments);
        let answer = if call.claude.as_ref().is_some_and(is_stopped) { took_over() } else { self.reminded(&call, answer) };
        if let Some(own) = call.claude.as_ref().filter(|own| own.is_running) {
            if let Some(deed) = deed(own, call.file.clone(), &call.arguments, &answer) {
                self.workspace.tell(WindowEvent::ClaudeDid(deed));
            }
            self.workspace.tell(WindowEvent::ClaudeEnded { id: own.id, claude: own.claude });
        }
        if call.tool == MAKE {
            self.workspace.note_never_begun(&answer);
        }
        for caller in &call.callers {
            self.send(*caller, &answer);
        }
        if !call.keys.is_empty() && writes(&call.tool) && !["person_busy", "person_took_over"].contains(&answer.code()) {
            let kept = Kept { keys: call.keys, tool: call.tool, arguments: call.arguments, answer: answer.clone() };
            self.kept.push_back(kept);
            self.kept.drain(..self.kept.len().saturating_sub(MOST_ANSWERS));
        }
        if let Some(job) = job {
            self.jobs.push_back((job, answer));
            self.jobs.drain(..self.jobs.len().saturating_sub(MOST_JOBS));
        }
    }

    fn reminded(&self, call: &Call, answer: Answer) -> Answer {
        let Some(own) = call.claude.as_ref().filter(|own| !answer.failed && may_leave_unsaved(&own.tool)) else { return answer };
        let id = answer.data.get("doc").and_then(Value::as_str).or(own.tab.as_deref());
        let tab = self.workspace.tabs().iter().find(|tab| Some(tab.id.as_str()) == id);
        let is_left_by_claude = |tab: &&Tab| tab.is_unsaved() && tab.editor.undo_steps().next().is_some_and(|step| step.origin == Origin::Claude);
        let Some(tab) = tab.filter(is_left_by_claude) else { return answer };
        let reminder = format!("your change is in no file yet. When the request is done, call save_document {{doc: {}}} yourself; do not leave it to the person", tab.id);
        answer.with("not_saved", reminder)
    }

    fn send(&self, caller: Caller, answer: &Answer) {
        self.inbox.send(caller.connection, &answer.frame(caller.id));
    }

    fn cancel(&mut self, caller: Caller) {
        let cancelled = fail!("cancelled");
        let queued = self.queue.iter().position(|call| call.callers == [caller]);
        if let Some(call) = queued.and_then(|index| self.queue.remove(index)) {
            return self.finish(call, None, cancelled);
        }
        if let Some(task) = self.tasks.values().find(|task| task.call.callers == [caller]) {
            task.control.cancel();
        }
    }

    fn launch(&mut self, connection: u64, launch: Launch, wants_window: bool, displays: &[String]) {
        if wants_window && !self.workspace.has_window {
            self.launching.push(connection);
            if !displays.is_empty() && !displays.iter().any(|display| own_displays().contains(display)) {
                self.is_wanted_elsewhere = true;
                return;
            }
            launch.files.iter().for_each(|file| self.open(file.clone()));
            self.workspace.launches.push(launch);
            return;
        }
        launch.files.iter().for_each(|file| self.open(file.clone()));
        self.workspace.launches.push(launch);
        self.inbox.send(connection, &json!({"launched": {}}));
    }

    fn own_call(own: Option<Own>, tool: &str) -> Call {
        let now = Instant::now();
        Call {
            own,
            callers: Vec::new(),
            lane: OWN_LANE,
            keys: Vec::new(),
            tool: tool.to_owned(),
            arguments: Value::Null,
            not_before: now,
            arrived: now,
            busy_since: None,
            claude: None,
            file: None,
        }
    }

    pub fn open(&mut self, path: PathBuf) {
        if crate::folders::is_picture(&path.to_string_lossy()) {
            let step = guarded(|| open_picture_by_person(&mut self.workspace, path));
            return self.settle(Self::own_call(None, MAKE), step, None, Control::default(), Instant::now(), None);
        }
        self.queue.push_back(Self::own_call(Some(Own::Open(path)), "open_document"));
    }

    pub fn save(&mut self, tab: &str, path: Option<PathBuf>, may_replace: bool) {
        let step = guarded(|| save_by_person(&mut self.workspace, tab, path, may_replace));
        self.settle(Self::own_call(None, "save_document"), step, None, Control::default(), Instant::now(), None);
    }

    fn write_recovery(&mut self, now: Instant) -> Option<Instant> {
        let Workspace { recovery, tabs, .. } = &mut self.workspace;
        let (jobs, next) = recovery.as_mut()?.due(tabs, now, false);
        for job in jobs {
            let run = Box::new(move |_: &Control| {
                let start = Instant::now();
                let result = catch_unwind(AssertUnwindSafe(|| job.run())).unwrap_or_else(|_| Err(std::io::Error::other("it crashed")));
                let took = start.elapsed();
                Box::new(move |workspace: &mut Workspace| {
                    if let Some(recovery) = &mut workspace.recovery {
                        recovery.finished(&job.tab, took, &result, Instant::now());
                    }
                    Step::Answer(Answer::new(json!({})))
                }) as Finish
            });
            self.settle(Self::own_call(None, "recovery"), Step::Work { blocks: false, run }, None, Control::default(), now, None);
        }
        next
    }

    pub fn restore(&mut self, id: &str) {
        let Some(found) = self.workspace.recoverable().iter().find(|found| found.id == id).cloned() else { return };
        let run = Box::new(move |_: &Control| {
            let opened = open_project(&found.snapshot);
            Box::new(move |workspace: &mut Workspace| {
                match opened {
                    Ok(opened) => workspace.restore(&found, opened),
                    Err(error) => workspace.tell(WindowEvent::OpenFailed { path: found.path.unwrap_or_default(), error }),
                }
                Step::Answer(Answer::new(json!({})))
            }) as Finish
        });
        self.settle(Self::own_call(None, "restore"), Step::Work { blocks: true, run }, None, Control::default(), Instant::now(), None);
    }

    pub fn run_batch(&mut self, tab: &str, batch: Batch) {
        let step = guarded(|| run_step(&mut self.workspace, tab, batch));
        self.settle(Self::own_call(None, "run"), step, None, Control::default(), Instant::now(), None);
    }

    pub fn count_that_fits(&mut self, tab: &str, (unit, plate): (&UnitId, &PlateId), commands: Vec<Command>, key: String) {
        let step = guarded(|| count_step(&mut self.workspace, tab, (unit, plate), commands, key));
        self.settle(Self::own_call(None, "count"), step, None, Control::default(), Instant::now(), None);
    }

    pub fn fill(&mut self, tab: &str, unit: &UnitId, plate: &PlateId) {
        let step = guarded(|| fill_step(&mut self.workspace, tab, unit, plate));
        self.settle(Self::own_call(None, "fill"), step, None, Control::default(), Instant::now(), None);
    }

    pub fn find_denser(&mut self, tab: &str, (unit, plate): (&UnitId, &PlateId), is_quiet: bool, control: Control) {
        let step = guarded(|| denser_step(&mut self.workspace, tab, (unit, plate), is_quiet));
        self.settle(Self::own_call(None, "fill"), step, None, control, Instant::now(), None);
    }

    pub fn slice(&mut self, tab: &str, plate: &PlateId, control: Control) {
        let step = guarded(|| slice_by_person(&mut self.workspace, tab, plate, false));
        self.settle(Self::own_call(None, "slice"), step, None, control, Instant::now(), None);
    }

    pub fn slice_quietly(&mut self, tab: &str, plate: &PlateId, control: Control) {
        let step = guarded(|| slice_by_person(&mut self.workspace, tab, plate, true));
        self.settle(Self::own_call(None, "slice"), step, None, control, Instant::now(), None);
    }

    pub fn open_pasted(&mut self, photo: slicer_import::Photo, folder: &Path) {
        let step = guarded(|| paste_by_person(&mut self.workspace, photo, folder));
        self.settle(Self::own_call(None, MAKE), step, None, Control::default(), Instant::now(), None);
    }

    pub fn make_model(&mut self, wish: ModelWish, picture: &Path) {
        let step = guarded(|| begin(&mut self.workspace, wish, picture).unwrap_or_else(Step::Answer));
        self.settle(Self::own_call(None, MAKE), step, None, Control::default(), Instant::now(), None);
    }

    pub fn make_again(&mut self, id: &str) {
        let step = guarded(|| self.workspace.make_again(id));
        self.settle(Self::own_call(None, MAKE), step, None, Control::default(), Instant::now(), None);
    }

    pub fn set_price(&mut self, which: PriceFor, price: Option<Cents>) {
        let changes = vec![(which, price)];
        let (before, job) = self.workspace.change_prices(&changes);
        let step = write_prices(job, changes, before, Answer::new(json!({})), None);
        self.settle(Self::own_call(None, "price"), step, None, Control::default(), Instant::now(), None);
    }

    fn job(&mut self, mut call: Call) {
        if let Err(answer) = check(&call.tool, &call.arguments) {
            return self.finish(call, None, answer);
        }
        let Some(wanted) = call.arguments.get("id").and_then(Value::as_str) else {
            let running = self.tasks.values().map(|task| {
                let (stage, share) = task.control.stage();
                fields([
                    ("job", json!(task.job)),
                    ("tool", json!(task.call.tool)),
                    ("stage", json!(stage)),
                    ("done", json!(share)),
                ])
            });
            let running: Vec<Value> = running.collect();
            let waiting = self.queue.len();
            return self.finish(call, None, Answer::new(json!({"running": running, "waiting": waiting})));
        };
        if let Some((_, answer)) = self.jobs.iter().find(|(job, _)| job == wanted) {
            let answer = answer.clone();
            return self.finish(call, None, answer);
        }
        let Some(task) = self.tasks.values_mut().find(|task| task.job.as_deref() == Some(wanted)) else {
            return self.finish(call, None, fail!("not_found.job"));
        };
        if call.arguments.get("cancel") == Some(&Value::Bool(true)) {
            task.control.cancel();
        }
        task.started = Instant::now();
        task.call.callers.append(&mut call.callers);
    }

    fn tend(&mut self, now: Instant) {
        let mut messages = Vec::new();
        for task in self.tasks.values_mut() {
            if now.saturating_duration_since(task.started) < self.patience.running || task.call.callers.is_empty() {
                continue;
            }
            let job = task.job.get_or_insert_with(|| {
                self.next_job += 1;
                format!("j{}", self.next_job - 1)
            });
            let (stage, share) = task.control.stage();
            let data = fields([
                ("status", json!("running")),
                ("job", json!(job)),
                ("stage", json!(stage)),
                ("done", json!(share)),
                ("next", json!("call job with this id to wait for it")),
            ]);
            let answer = Answer::new(data);
            messages.extend(task.call.callers.drain(..).map(|caller| (caller.connection, answer.frame(caller.id))));
        }
        if now.saturating_duration_since(self.heartbeat) >= self.patience.heartbeat {
            self.heartbeat = now;
            for task in self.tasks.values() {
                let (stage, share) = task.control.stage();
                for caller in &task.call.callers {
                    messages.push((caller.connection, progress(caller.id, &stage, share)));
                }
            }
            for call in &self.queue {
                let seconds = now.saturating_duration_since(call.arrived).as_secs();
                for caller in &call.callers {
                    messages.push((
                        caller.connection,
                        progress(caller.id, &say!("stage.waiting", seconds = seconds), None),
                    ));
                }
            }
        }
        for (connection, message) in messages {
            self.inbox.send(connection, &message);
        }
    }
}

fn progress(id: u64, stage: &str, share: Option<f64>) -> Value {
    json!({"progress": {"id": id, "stage": stage, "done": share}})
}
