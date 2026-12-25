use std::collections::{BTreeSet, VecDeque};
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use slicer_guard::Link;

use crate::driver::{Driver, Moved, News, Sign};
use crate::feed::Feed;
use crate::job;
use crate::journal::{Attempt, Journal};
use crate::mapping;
use crate::model::{Contact, Control, Event, FileList, Followed, Identity, JobState, Load, Model, Order, Pair, PersonsClick, Phase, Reason, Seen, Setup, Stored, StoredFile};
use crate::sockets::Sockets;
use crate::{kobra, mini};

const TICK: Duration = Duration::from_millis(50);
const FRESH: Duration = Duration::from_secs(8);
const DELETE_TIME: Duration = Duration::from_secs(25);
const LIST_TIME: Duration = Duration::from_secs(60);
const FIRST_WAIT: Duration = Duration::from_secs(2);
const LONGEST_WAIT: Duration = Duration::from_secs(60);
const CHUNK: usize = 200;

struct Uploading {
    load: Load,
    news: Receiver<Moved>,
    is_cancelled: Arc<AtomicBool>,
}

enum Asked {
    Start { job: String, pairs: Vec<Pair> },
    Control { job: String, control: Control },
}

struct Waiting {
    asked: Asked,
    since: Instant,
}

struct Following {
    attempt: Attempt,
    sent: Instant,
    going: Option<Instant>,
}

enum Step {
    Check(Instant),
    Wait(Stored, Instant),
    List(Instant),
}

struct Deleting {
    queue: VecDeque<Stored>,
    of: usize,
    agreed: Vec<Stored>,
    refused: Vec<Stored>,
    unclear: Vec<Stored>,
    ended: Option<Reason>,
    step: Step,
}

struct Worker<'a> {
    link: &'a Link,
    learned: &'a dyn Fn(&Identity),
    sockets: Arc<dyn Sockets>,
    setup: Setup,
    journal: Journal,
    driver: Option<Box<dyn Driver>>,
    contact: Contact,
    next_try: Option<Instant>,
    pause: Duration,
    told: Option<Seen>,
    uploading: Option<Uploading>,
    ready: Option<(Load, String)>,
    waiting: Option<Waiting>,
    following: Option<Following>,
    listing: Option<Instant>,
    known: BTreeSet<Stored>,
    deleting: Option<Deleting>,
}

fn connect(sockets: &Arc<dyn Sockets>, setup: &Setup) -> Result<Box<dyn Driver>, Reason> {
    match setup.model {
        Model::KobraX | Model::KobraXAce => Ok(Box::new(kobra::connect(sockets, setup)?)),
        Model::A1Mini => Ok(Box::new(mini::connect(sockets, setup)?)),
    }
}

fn needs_the_person(reason: &Reason) -> bool {
    matches!(reason, Reason::WrongCode | Reason::CertificateChanged | Reason::OtherPrinter | Reason::WrongModel | Reason::NeedsVendorCertificate)
}

fn picture_file(bytes: &[u8]) -> io::Result<OwnedFd> {
    let file = File::from(rustix::fs::memfd_create("picture", rustix::fs::MemfdFlags::CLOEXEC)?);
    (&file).write_all(bytes)?;
    Ok(file.into())
}

impl Worker<'_> {
    fn tell(&self, event: &Event) -> io::Result<()> {
        self.link.send(event, &[])
    }

    fn refuse(&self, order: &str, why: Reason) -> io::Result<()> {
        self.tell(&Event::Refused { order: order.to_owned(), why })
    }

    fn follow(&mut self) {
        let last = self.journal.open().or_else(|| self.journal.last()).cloned();
        self.following = last.map(|attempt| Following { attempt, sent: Instant::now(), going: None });
    }

    fn set(&mut self, is: JobState) {
        let Some(following) = &mut self.following else { return };
        if following.attempt.is != is {
            following.attempt.is = is;
            following.going = None;
            let _ = self.journal.save(following.attempt.clone());
        }
    }

    fn show(&mut self) -> io::Result<()> {
        let view = self.driver.as_ref().map(|driver| driver.view());
        let official_program = match (&self.contact, view) {
            (Contact::Lost(reason), _) if reason.is_for_official_program() => Some(reason.clone()),
            (_, Some(view)) => view.official_program.clone(),
            _ => None,
        };
        let seen = Seen {
            contact: self.contact.clone(),
            official_program,
            state: view.map(|view| view.state.clone()).unwrap_or_default(),
            rolls: view.map(|view| view.rolls.clone()).unwrap_or_default(),
            job: self.following.as_ref().map(|own| Followed { job: own.attempt.job.clone(), name: own.attempt.name.clone(), is: own.attempt.is.clone() }),
        };
        if self.told.as_ref() != Some(&seen) {
            self.tell(&Event::Seen(seen.clone()))?;
            self.told = Some(seen);
        }
        Ok(())
    }

    fn reach(&mut self) -> io::Result<()> {
        match connect(&self.sockets, &self.setup) {
            Ok(driver) => {
                let identity = driver.identity();
                if self.setup.known.as_ref() != Some(&identity) {
                    self.setup.known = Some(identity.clone());
                    (self.learned)(&identity);
                    self.tell(&Event::Identity(identity))?;
                }
                (self.driver, self.contact, self.pause) = (Some(driver), Contact::Here, FIRST_WAIT);
            }
            Err(reason) => {
                self.next_try = (!needs_the_person(&reason)).then(|| Instant::now() + self.pause);
                self.pause = (self.pause * 2).min(LONGEST_WAIT);
                self.contact = Contact::Lost(reason);
            }
        }
        Ok(())
    }

    fn lose(&mut self, reason: Reason) -> io::Result<()> {
        self.driver = None;
        self.contact = Contact::Lost(reason);
        self.next_try = Some(Instant::now() + self.pause);
        self.listing = None;
        if self.following.as_ref().is_some_and(|own| own.attempt.is == JobState::Sending) {
            self.set(JobState::Unclear);
        }
        if let Some(waiting) = self.waiting.take() {
            self.refuse(waiting.asked.name(), Reason::ConnectionLost)?;
        }
        if let Some(mut deleting) = self.deleting.take() {
            if let Step::Wait(file, _) = std::mem::replace(&mut deleting.step, Step::List(Instant::now())) {
                deleting.unclear.push(file);
            }
            deleting.ended = Some(Reason::ConnectionLost);
            self.report(deleting, None)?;
        }
        Ok(())
    }

    fn why_not_now(&self) -> Option<Reason> {
        let Some(driver) = &self.driver else { return Some(Reason::ConnectionLost) };
        let view = driver.view();
        match view.state.phase {
            _ if view.official_program.is_some() => view.official_program.clone(),
            Phase::Unknown => Some(Reason::StateUnknown),
            _ if !driver.is_free() => Some(Reason::OtherJobRunning),
            _ => view.blocked.clone(),
        }
    }

    fn order(&mut self, order: Order, file: Option<OwnedFd>) -> io::Result<()> {
        match order {
            Order::Refresh => {
                (self.next_try, self.pause) = (Some(Instant::now()), FIRST_WAIT);
                let asked = self.driver.as_mut().map(|driver| driver.ask_state().and_then(|()| driver.ask_rolls()));
                if let Some(Err(reason)) = asked { self.lose(reason) } else { Ok(()) }
            }
            Order::Upload(load) => match self.upload(load, file) {
                Ok(()) => Ok(()),
                Err(why) => self.refuse("upload", why),
            },
            Order::CancelUpload => {
                if let Some(uploading) = &self.uploading {
                    uploading.is_cancelled.store(true, Ordering::Release);
                }
                Ok(())
            }
            Order::Start { job, pairs, by } => match self.prepare_start(job, pairs, &by) {
                Ok(()) => Ok(()),
                Err(why) => self.refuse("start", why),
            },
            Order::Control { job, control } => match self.prepare_control(job, control) {
                Ok(()) => Ok(()),
                Err(why) => self.refuse(control.name(), why),
            },
            Order::DidNotStart { job } => {
                if self.following.as_ref().is_some_and(|own| own.attempt.job == job && own.attempt.is == JobState::Unclear) {
                    self.set(JobState::NotStarted);
                }
                Ok(())
            }
            Order::ListFiles => match self.list() {
                Ok(()) => Ok(()),
                Err(why) => self.refuse("list", why),
            },
            Order::Picture(file) => {
                let result = match &mut self.driver {
                    None => Err(Reason::ConnectionLost),
                    Some(_) if !self.known.contains(&file) => Err(Reason::NotListed),
                    Some(driver) => driver.ask_picture(&file),
                };
                result.or_else(|why| self.tell(&Event::Picture { file, why_not: Some(why) }))
            }
            Order::Delete { files } => match self.prepare_delete(files) {
                Ok(()) => Ok(()),
                Err(why) => self.refuse("delete", why),
            },
            Order::StopDeleting => {
                if let Some(deleting) = &mut self.deleting {
                    deleting.ended.get_or_insert(Reason::Cancelled);
                }
                Ok(())
            }
        }
    }

    fn upload(&mut self, load: Load, file: Option<OwnedFd>) -> Result<(), Reason> {
        if self.uploading.is_some() {
            return Err(Reason::UploadRunning);
        }
        if self.deleting.is_some() {
            return Err(Reason::DeletingRunning);
        }
        if let Some(why) = self.why_not_now() {
            return Err(why);
        }
        if self.journal.find(&load.job).is_some() || job::job_in(&load.name) != Some(load.job.as_str()) || !crate::ftps::is_safe(&load.name) {
            return Err(Reason::AlreadyStarted);
        }
        let driver = self.driver.as_mut().ok_or(Reason::ConnectionLost)?;
        if let Some(why) = driver.why_not(&load) {
            return Err(why);
        }
        let file = File::from(file.ok_or(Reason::FileChanged)?);
        let sending = driver.upload(&load)?;
        let (told, news) = channel();
        let is_cancelled = Arc::new(AtomicBool::new(false));
        let (bytes, wanted, cancelled) = (load.bytes, load.sha256.clone(), Arc::clone(&is_cancelled));
        std::thread::spawn(move || match Feed::new(file, bytes, &wanted, told.clone(), Arc::clone(&cancelled)) {
            Ok(feed) => sending(feed, &told, &cancelled),
            Err(reason) => drop(told.send(Moved::Done(Err(reason)))),
        });
        self.ready = None;
        self.uploading = Some(Uploading { load, news, is_cancelled });
        Ok(())
    }

    fn follow_upload(&mut self) -> io::Result<()> {
        let Some(uploading) = &self.uploading else { return Ok(()) };
        let moved: Vec<Moved> = uploading.news.try_iter().collect();
        let (job, of) = (uploading.load.job.clone(), uploading.load.bytes);
        for step in moved {
            match step {
                Moved::Sent(sent) => self.tell(&Event::Upload { job: job.clone(), sent, of })?,
                Moved::Done(result) => {
                    let Some(uploading) = self.uploading.take() else { return Ok(()) };
                    match result {
                        Ok(_) if uploading.is_cancelled.load(Ordering::Acquire) => self.tell(&Event::UploadFailed { job, why: Reason::Cancelled })?,
                        Ok(name) => {
                            self.ready = Some((uploading.load, name));
                            self.tell(&Event::Uploaded { job })?;
                        }
                        Err(why) => self.tell(&Event::UploadFailed { job, why })?,
                    }
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    fn check_start(&self, job: &str, pairs: &[Pair]) -> Result<(Load, String), Reason> {
        if self.journal.open().is_some() {
            return Err(Reason::EarlierStartUnclear);
        }
        if self.journal.find(job).is_some() {
            return Err(Reason::AlreadyStarted);
        }
        if self.deleting.is_some() {
            return Err(Reason::DeletingRunning);
        }
        let ready = self.ready.as_ref().filter(|(load, _)| load.job == job).cloned().ok_or(Reason::NotUploaded)?;
        if let Some(why) = self.why_not_now() {
            return Err(why);
        }
        let driver = self.driver.as_ref().ok_or(Reason::ConnectionLost)?;
        if let Some(why) = driver.why_not(&ready.0) {
            return Err(why);
        }
        mapping::check(pairs, &ready.0.tools, &driver.view().rolls)?;
        Ok(ready)
    }

    fn ask(&mut self, asked: Asked) -> Result<(), Reason> {
        if self.waiting.is_some() {
            return Err(Reason::Unclear);
        }
        let driver = self.driver.as_mut().ok_or(Reason::ConnectionLost)?;
        let since = Instant::now();
        driver.ask_state()?;
        if matches!(asked, Asked::Start { .. }) {
            driver.ask_rolls()?;
        }
        self.waiting = Some(Waiting { asked, since });
        Ok(())
    }

    fn prepare_start(&mut self, job: String, pairs: Vec<Pair>, by: &PersonsClick) -> Result<(), Reason> {
        if !by.is_whole() {
            return Err(Reason::NotConfirmed);
        }
        if matches!(&self.waiting, Some(Waiting { asked: Asked::Start { job: known, .. }, .. }) if *known == job) {
            return Err(Reason::AlreadyStarted);
        }
        self.check_start(&job, &pairs)?;
        self.ask(Asked::Start { job, pairs })
    }

    fn start(&mut self, job: &str, pairs: &[Pair]) -> Result<(), Reason> {
        let (load, name) = self.check_start(job, pairs)?;
        let device = self.setup.known.as_ref().map(|known| known.device.clone()).unwrap_or_default();
        let attempt = Attempt { job: job.to_owned(), name: name.clone(), device, is: JobState::Sending };
        self.journal.save(attempt.clone()).map_err(|_| Reason::CannotRemember)?;
        self.following = Some(Following { attempt, sent: Instant::now(), going: None });
        self.ready = None;
        let driver = self.driver.as_mut().ok_or(Reason::ConnectionLost)?;
        if driver.start(&load, &name, pairs).is_err() {
            self.set(JobState::Unclear);
        }
        Ok(())
    }

    fn check_control(&self, job: &str, control: Control) -> Result<(), Reason> {
        let own = self.following.as_ref().filter(|own| own.attempt.job == job).ok_or(Reason::NotOurJob)?;
        let driver = self.driver.as_ref().ok_or(Reason::ConnectionLost)?;
        let view = driver.view();
        if let Some(why) = &view.official_program {
            return Err(why.clone());
        }
        if view.state.phase.is_quiet() {
            return Err(Reason::AlreadyIdle);
        }
        if view.state.file.as_deref().and_then(job::job_in) != Some(own.attempt.job.as_str()) {
            return Err(Reason::NotOurJob);
        }
        match (control, view.state.phase) {
            (Control::Pause, Phase::Printing) | (Control::Resume, Phase::Paused) | (Control::Stop, _) => Ok(()),
            (Control::Pause, _) => Err(Reason::NothingToPause),
            (Control::Resume, _) => Err(Reason::NothingToResume),
        }
    }

    fn prepare_control(&mut self, job: String, control: Control) -> Result<(), Reason> {
        self.check_control(&job, control)?;
        self.ask(Asked::Control { job, control })
    }

    fn answer_waiting(&mut self) -> io::Result<()> {
        let Some(waiting) = &self.waiting else { return Ok(()) };
        let Some(driver) = &self.driver else { return Ok(()) };
        let is_fresh = |at: Option<Instant>| at.is_some_and(|at| at > waiting.since);
        let needs_rolls = matches!(waiting.asked, Asked::Start { .. });
        let is_ready = is_fresh(driver.view().state_at) && (!needs_rolls || is_fresh(driver.view().rolls_at));
        if !is_ready && waiting.since.elapsed() < FRESH {
            return Ok(());
        }
        let Some(waiting) = self.waiting.take() else { return Ok(()) };
        let name = waiting.asked.name();
        let result = match waiting.asked {
            _ if !is_ready => Err(Reason::StateUnknown),
            Asked::Start { job, pairs } => self.start(&job, &pairs),
            Asked::Control { job, control } => self.check_control(&job, control).and_then(|()| self.driver.as_mut().ok_or(Reason::ConnectionLost)?.control(control)),
        };
        result.or_else(|why| self.refuse(name, why))
    }

    fn heed(&mut self, file: Option<&str>, sign: &Sign) {
        let Some(own) = &mut self.following else { return };
        let is_named = file.and_then(job::job_in) == Some(own.attempt.job.as_str());
        if file.is_some() && !is_named {
            return;
        }
        let is = match (&own.attempt.is, sign) {
            (JobState::Sending, Sign::Failed(code)) => JobState::Refused(*code),
            (JobState::Sending, Sign::Stopped) => JobState::Refused(0),
            (JobState::Sending, Sign::Going | Sign::Paused) => {
                own.going.get_or_insert_with(Instant::now);
                return;
            }
            (JobState::Unclear, Sign::Going | Sign::Paused) if is_named => JobState::Running,
            (JobState::Running | JobState::Unclear, Sign::Finished) if is_named || own.attempt.is == JobState::Running => JobState::Finished,
            (JobState::Running, Sign::Failed(_)) => JobState::Failed,
            (JobState::Running, Sign::Stopped) => JobState::Stopped,
            _ => return,
        };
        self.set(is);
    }

    fn watch_start(&mut self) {
        let Some(driver) = &self.driver else { return };
        let (patience, view) = (driver.patience(), driver.view());
        let state = view.state.clone();
        let is_new = |since: Instant| view.state_at.is_some_and(|at| at > since);
        let Some(own) = &mut self.following else { return };
        let is_named = state.file.as_deref().and_then(job::job_in) == Some(own.attempt.job.as_str());
        let is_working = matches!(state.phase, Phase::Preparing | Phase::Printing | Phase::Paused | Phase::Busy);
        let is = match own.attempt.is {
            JobState::Sending if own.going.is_some_and(|since| since.elapsed() >= patience.watch) => JobState::Running,
            JobState::Sending if own.going.is_none() && is_named && is_working && is_new(own.sent) => {
                own.going = Some(Instant::now());
                return;
            }
            JobState::Sending if own.going.is_none() && own.sent.elapsed() >= patience.first => JobState::Unclear,
            JobState::Unclear if is_named && is_working && is_new(own.sent) => JobState::Running,
            JobState::Running if is_new(own.sent) && !is_named && state.phase == Phase::Idle => JobState::Ended,
            _ => return,
        };
        if is == JobState::Running {
            own.sent = Instant::now();
        }
        self.set(is);
    }

    fn list(&mut self) -> Result<(), Reason> {
        if self.deleting.is_some() {
            return Err(Reason::DeletingRunning);
        }
        if self.listing.is_none() {
            self.driver.as_mut().ok_or(Reason::ConnectionLost)?.ask_files()?;
            self.listing = Some(Instant::now());
        }
        Ok(())
    }

    fn listed(&mut self, result: Result<FileList, Reason>) -> io::Result<()> {
        if let Ok(list) = &result {
            self.known = list.files.iter().map(|file| file.file.clone()).collect();
        }
        if matches!(&self.deleting, Some(Deleting { step: Step::List(_), .. }))
            && let Some(deleting) = self.deleting.take()
        {
            self.report(deleting, result.as_ref().ok())?;
        } else if self.listing.take().is_none() {
            return Ok(());
        }
        match result {
            Ok(list) => self.tell_files(&list),
            Err(why) => self.refuse("list", why),
        }
    }

    fn tell_files(&self, list: &FileList) -> io::Result<()> {
        let parts: Vec<&[StoredFile]> = if list.files.is_empty() { vec![&[]] } else { list.files.chunks(CHUNK).collect() };
        for (at, part) in parts.iter().enumerate() {
            let (is_first, is_last) = (at == 0, at + 1 == parts.len());
            self.tell(&Event::Files { files: part.to_vec(), is_first, is_last, is_complete: list.is_complete, free: list.free })?;
        }
        Ok(())
    }

    fn prepare_delete(&mut self, files: Vec<Stored>) -> Result<(), Reason> {
        if self.deleting.is_some() {
            return Err(Reason::DeletingRunning);
        }
        if self.uploading.is_some() {
            return Err(Reason::UploadRunning);
        }
        if self.journal.open().is_some() || self.waiting.is_some() {
            return Err(Reason::EarlierStartUnclear);
        }
        let files: BTreeSet<Stored> = files.into_iter().collect();
        if files.is_empty() || files.iter().any(|file| !self.known.contains(file)) {
            return Err(Reason::NotListed);
        }
        let driver = self.driver.as_mut().ok_or(Reason::ConnectionLost)?;
        if !driver.view().state.phase.is_quiet() {
            return Err(if driver.view().state.phase == Phase::Unknown { Reason::StateUnknown } else { Reason::Printing });
        }
        let asked = Instant::now();
        driver.ask_state()?;
        self.ready = self.ready.take().filter(|(_, name)| files.iter().all(|file| file.name != *name));
        self.deleting = Some(Deleting { of: files.len(), queue: files.into_iter().collect(), agreed: Vec::new(), refused: Vec::new(), unclear: Vec::new(), ended: None, step: Step::Check(asked) });
        Ok(())
    }

    fn step_delete(&mut self) -> Result<(), Reason> {
        let (Some(deleting), Some(driver)) = (&mut self.deleting, &mut self.driver) else { return Ok(()) };
        let view = driver.view();
        let now = Instant::now();
        let next = match &deleting.step {
            Step::List(_) => return Ok(()),
            Step::Check(_) if deleting.queue.is_empty() || deleting.ended.is_some() => None,
            Step::Check(asked) => {
                let is_fresh = view.state_at.is_some_and(|at| at > *asked);
                match view.state.phase {
                    Phase::Unknown if asked.elapsed() < FRESH => return Ok(()),
                    Phase::Unknown => {
                        deleting.ended = Some(Reason::StateUnknown);
                        None
                    }
                    phase if !phase.is_quiet() => {
                        deleting.ended = Some(Reason::Printing);
                        None
                    }
                    _ if is_fresh => deleting.queue.pop_front(),
                    _ if asked.elapsed() < FRESH => return Ok(()),
                    _ => {
                        deleting.ended = Some(Reason::StateUnknown);
                        None
                    }
                }
            }
            Step::Wait(_, since) if since.elapsed() < DELETE_TIME => return Ok(()),
            Step::Wait(file, _) => {
                deleting.unclear.push(file.clone());
                deleting.ended = Some(Reason::Unclear);
                None
            }
        };
        match next {
            Some(file) => match driver.delete(&file) {
                Ok(()) => deleting.step = Step::Wait(file, now),
                Err(Reason::ConnectionLost) => {
                    deleting.step = Step::Wait(file, now);
                    return Err(Reason::ConnectionLost);
                }
                Err(_) => {
                    deleting.refused.push(file);
                    deleting.step = Step::Check(now);
                    driver.ask_state()?;
                }
            },
            None => {
                deleting.step = Step::List(now);
                driver.ask_files()?;
            }
        }
        Ok(())
    }

    fn deleted(&mut self, news: &Stored, result: Result<(), Reason>) -> io::Result<Result<(), Reason>> {
        let (Some(deleting), Some(driver)) = (&mut self.deleting, &mut self.driver) else { return Ok(Ok(())) };
        let Step::Wait(file, _) = &deleting.step else { return Ok(Ok(())) };
        if !news.name.is_empty() && news != file {
            return Ok(Ok(()));
        }
        let file = file.clone();
        let now = Instant::now();
        match result {
            Ok(()) => deleting.agreed.push(file),
            Err(Reason::FileRefused(_)) => deleting.refused.push(file),
            Err(_) => {
                deleting.unclear.push(file);
                deleting.ended = Some(Reason::Unclear);
            }
        }
        let is_unclear = deleting.ended == Some(Reason::Unclear);
        deleting.step = if is_unclear { Step::List(now) } else { Step::Check(now) };
        let asked = if is_unclear { driver.ask_files() } else { driver.ask_state() };
        let (done, of) = (deleting.agreed.len() + deleting.refused.len(), deleting.of);
        self.tell(&Event::Deleting { done, of })?;
        Ok(asked)
    }

    fn report(&mut self, deleting: Deleting, list: Option<&FileList>) -> io::Result<()> {
        let is_there = |file: &Stored| list.map(|list| list.files.iter().any(|own| own.file == *file));
        let is_whole = list.is_some_and(|list| list.is_complete);
        let (mut gone, mut kept, mut unknown) = (Vec::new(), Vec::new(), Vec::new());
        for file in deleting.agreed.into_iter().chain(deleting.unclear) {
            match is_there(&file) {
                Some(true) => kept.push(file),
                Some(false) if is_whole => gone.push(file),
                _ => unknown.push(file),
            }
        }
        for file in deleting.refused.into_iter().chain(deleting.queue) {
            kept.push(file);
        }
        let most = gone.len().max(kept.len()).max(unknown.len()).max(1).div_ceil(CHUNK);
        let part = |files: &[Stored], at: usize| files.chunks(CHUNK).nth(at).map(<[Stored]>::to_vec).unwrap_or_default();
        for at in 0..most {
            let event = Event::Deleted { gone: part(&gone, at), kept: part(&kept, at), unknown: part(&unknown, at), is_last: at + 1 == most, ended: deleting.ended.clone() };
            self.tell(&event)?;
        }
        Ok(())
    }

    fn hear(&mut self, news: News) -> io::Result<Result<(), Reason>> {
        match news {
            News::Sign { file, sign } => self.heed(file.as_deref(), &sign),
            News::Files(result) => self.listed(result)?,
            News::Picture { file, picture } => {
                if self.known.contains(&file) {
                    match picture {
                        Ok(bytes) => {
                            let picture = picture_file(&bytes)?;
                            self.link.send(&Event::Picture { file, why_not: None }, &[picture.as_fd()])?;
                        }
                        Err(why) => self.tell(&Event::Picture { file, why_not: Some(why) })?,
                    }
                }
            }
            News::Deleted { file, result } => return self.deleted(&file, result),
        }
        Ok(Ok(()))
    }

    fn late(&mut self) -> io::Result<()> {
        if self.listing.is_some_and(|since| since.elapsed() > LIST_TIME) {
            self.listing = None;
            self.refuse("list", Reason::NoAnswer)?;
        }
        if matches!(&self.deleting, Some(Deleting { step: Step::List(since), .. }) if since.elapsed() > LIST_TIME)
            && let Some(deleting) = self.deleting.take()
        {
            self.report(deleting, None)?;
        }
        Ok(())
    }

    fn turn(&mut self) -> io::Result<()> {
        let Some(driver) = &mut self.driver else {
            if self.next_try.is_some_and(|at| at <= Instant::now()) {
                self.contact = Contact::Connecting;
                self.show()?;
                self.reach()?;
            } else {
                self.link.is_ready(TICK)?;
            }
            return Ok(());
        };
        let news = match driver.poll(TICK) {
            Ok(news) => news,
            Err(reason) => return self.lose(reason),
        };
        for one in news {
            if let Err(reason) = self.hear(one)? {
                return self.lose(reason);
            }
        }
        self.watch_start();
        self.answer_waiting()?;
        if let Err(reason) = self.step_delete() {
            return self.lose(reason);
        }
        self.late()
    }

    fn run(&mut self) -> io::Result<()> {
        loop {
            while self.link.is_ready(Duration::ZERO)? {
                let Some((order, files)) = self.link.receive::<Order>()? else { return Ok(()) };
                self.order(order, files.into_iter().next())?;
            }
            self.turn()?;
            self.follow_upload()?;
            self.show()?;
        }
    }
}

impl Asked {
    fn name(&self) -> &'static str {
        match self {
            Self::Start { .. } => "start",
            Self::Control { control, .. } => control.name(),
        }
    }
}

impl Control {
    fn name(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Stop => "stop",
        }
    }
}

pub fn run(link: &Link, sockets: Arc<dyn Sockets>, setup: Setup, journal: File, learned: &dyn Fn(&Identity)) -> io::Result<()> {
    let journal = Journal::read(journal)?;
    let mut worker = Worker {
        link,
        learned,
        sockets,
        setup,
        journal,
        driver: None,
        contact: Contact::Connecting,
        next_try: Some(Instant::now()),
        pause: FIRST_WAIT,
        told: None,
        uploading: None,
        ready: None,
        waiting: None,
        following: None,
        listing: None,
        known: BTreeSet::new(),
        deleting: None,
    };
    worker.follow();
    let result = worker.run();
    if let Some(uploading) = &worker.uploading {
        uploading.is_cancelled.store(true, Ordering::Release);
    }
    if let Some(driver) = worker.driver.take() {
        driver.close();
    }
    result
}
