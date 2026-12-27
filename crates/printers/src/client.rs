use std::fs::File;
use std::io;
use std::time::{Duration, Instant};

use slicer_guard::{AsOwn};
use slicer_guard::{Helper, Link};

use crate::approved::Approved;
use crate::book::{AddProblem, Added, Printer};
use crate::keeper::{Ask, Told};
use crate::model::{Control, Deleted, Event, FileList, Load, Order, Pair, PersonsClick, Reason, Stored};

const ANSWER_TIME: Duration = Duration::from_secs(10);

pub type Door<'a> = &'a dyn Fn(serde_json::Value) -> io::Result<Link>;

pub fn through(helper: &'static Helper) -> impl Fn(serde_json::Value) -> io::Result<Link> {
    move |details| helper.printers(details)
}

fn asked(door: Door, ask: &Ask) -> io::Result<(Told, Link)> {
    let link = door(serde_json::to_value(ask)?)?;
    if !link.is_ready(ANSWER_TIME)? {
        return Err(io::ErrorKind::TimedOut.into());
    }
    let (told, _) = link.receive::<Told>()?.ok_or(io::ErrorKind::UnexpectedEof)?;
    Ok((told, link))
}

pub fn printers(door: Door) -> io::Result<Vec<Printer>> {
    match asked(door, &Ask::List)?.0 {
        Told::Printers(printers) => Ok(printers),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

pub fn add(door: Door, added: Added) -> io::Result<Result<String, AddProblem>> {
    match asked(door, &Ask::Add(added))?.0 {
        Told::Added(result) => Ok(result),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

pub fn remove(door: Door, id: &str) -> io::Result<bool> {
    match asked(door, &Ask::Remove(id.to_owned()))?.0 {
        Told::Removed(is_removed) => Ok(is_removed),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

#[derive(Debug)]
pub enum Heard {
    Event(Event),
    Files(FileList),
    Picture { file: Stored, picture: Result<File, Reason> },
    Deleted(Deleted),
    Ended,
}

pub struct Following {
    link: Link,
    files: FileList,
    deleted: Deleted,
    has_ended: bool,
}

pub fn follow(door: Door, id: &str) -> io::Result<Result<Following, Reason>> {
    match asked(door, &Ask::Follow(id.to_owned()))? {
        (Told::Following, link) => Ok(Ok(Following::new(link))),
        (Told::Refused(reason), _) => Ok(Err(reason)),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

impl Following {
    pub fn new(link: Link) -> Self {
        Self { link, files: FileList::default(), deleted: Deleted::default(), has_ended: false }
    }

    pub fn next(&mut self, time: Duration) -> Option<Heard> {
        let end = Instant::now() + time;
        while !self.has_ended {
            match self.link.is_ready(end.saturating_duration_since(Instant::now())) {
                Ok(true) => {}
                Ok(false) => return None,
                Err(_) => break,
            }
            let Ok(Some((event, handed))) = self.link.receive::<Event>() else { break };
            match event {
                Event::Files { files, is_first, is_last, is_complete, free } => {
                    if is_first {
                        self.files = FileList { files: Vec::new(), is_complete, free };
                    }
                    self.files.files.extend(files);
                    if is_last {
                        return Some(Heard::Files(std::mem::take(&mut self.files)));
                    }
                }
                Event::Deleted { gone, kept, unknown, is_last, ended } => {
                    self.deleted.gone.extend(gone);
                    self.deleted.kept.extend(kept);
                    self.deleted.unknown.extend(unknown);
                    if is_last {
                        return Some(Heard::Deleted(Deleted { ended, ..std::mem::take(&mut self.deleted) }));
                    }
                }
                Event::Picture { file, why_not } => {
                    let picture = handed.into_iter().next().map(File::from).ok_or(why_not.unwrap_or(Reason::NotOffered));
                    return Some(Heard::Picture { file, picture });
                }
                other => return Some(Heard::Event(other)),
            }
        }
        let is_news = !self.has_ended;
        self.has_ended = true;
        is_news.then_some(Heard::Ended)
    }

    pub fn wait_on(&self) -> impl AsOwn + '_ {
        self.link.as_own()
    }

    fn say(&self, order: &Order) -> io::Result<()> {
        self.link.send(order, &[])
    }

    pub fn refresh(&self) -> io::Result<()> {
        self.say(&Order::Refresh)
    }

    pub fn upload(&self, approved: &Approved) -> io::Result<()> {
        self.upload_raw(&approved.load, &approved.file)
    }

    #[doc(hidden)]
    pub fn upload_raw(&self, load: &Load, file: &File) -> io::Result<()> {
        self.link.send(&Order::Upload(load.clone()), &[file.as_own()])
    }

    pub fn cancel_upload(&self) -> io::Result<()> {
        self.say(&Order::CancelUpload)
    }

    pub fn start(&self, job: &str, pairs: Vec<Pair>, by: PersonsClick) -> io::Result<()> {
        self.say(&Order::Start { job: job.to_owned(), pairs, by })
    }

    pub fn control(&self, job: &str, control: Control) -> io::Result<()> {
        self.say(&Order::Control { job: job.to_owned(), control })
    }

    pub fn it_did_not_start(&self, job: &str) -> io::Result<()> {
        self.say(&Order::DidNotStart { job: job.to_owned() })
    }

    pub fn list_files(&self) -> io::Result<()> {
        self.say(&Order::ListFiles)
    }

    pub fn picture(&self, file: &Stored) -> io::Result<()> {
        self.say(&Order::Picture(file.clone()))
    }

    pub fn delete(&self, files: Vec<Stored>) -> io::Result<()> {
        self.say(&Order::Delete { files })
    }

    pub fn stop_deleting(&self) -> io::Result<()> {
        self.say(&Order::StopDeleting)
    }
}
