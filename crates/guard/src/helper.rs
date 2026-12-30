use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::common::Work;
use crate::files::{self, Writing};
use crate::handles::{AsOwn, Owned};
use crate::outside::{self, Notified};
use crate::portable::{OnlyForMe, is_running};
use crate::stamp::Stamp;
use crate::watching::{self, Shared};
use crate::{Borrowed, Link};

const MOST_ERRANDS: usize = 64;
const MOST_SLICES: usize = 2;
const MOST_LINKS: usize = 8;
const MOST_MAKERS: usize = 1;
const MOST_WATCHES: usize = 4;
const START_TIME: Duration = Duration::from_secs(10);
const END_TIME: Duration = Duration::from_secs(5);
const LARGEST_INPUT: u64 = 2 << 30;
const LARGEST_PICTURE: u64 = 64 << 20;
#[cfg(unix)]
const CODES: [i32; 3] = [libc::ENOENT, libc::EACCES, libc::EIO];
#[cfg(windows)]
const CODES: [i32; 3] = [2, 5, 1117];
#[cfg(windows)]
const LISTED_AT_ONCE: usize = 64;
const FOLDER: &str = "3dy-helper";
const WORK: &str = "work-";

#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum Errand {
    Known { files: Vec<PathBuf> },
    Read { path: PathBuf },
    Stamp { path: PathBuf },
    #[cfg(windows)]
    Look { path: PathBuf },
    #[cfg(windows)]
    List { folder: PathBuf },
    Write { path: PathBuf },
    ChooseOpen { folder: PathBuf, kinds: String },
    ChooseSave { suggested: PathBuf, kinds: String },
    Notify(Notified),
    StaysWhenClosed,
    Raise { title: String },
    Appearance,
    OpenProgram { program: String, name: String },
    HandToProgram { program: String, name: String },
    Reopen { files: Vec<PathBuf>, links: Vec<String> },
    PageOf { program: String },
    Support,
    Slice(Value),
    Links(Value),
    Printers(Value),
    CanMake(Value),
    Make(Value),
    Watch,
    #[cfg(target_os = "linux")]
    Browse,
}

pub struct Helper {
    control: Link,
}

static HELPER: OnceLock<Helper> = OnceLock::new();

pub fn helper() -> Option<&'static Helper> {
    HELPER.get()
}

pub(crate) fn own_folder() -> io::Result<PathBuf> {
    let own = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|path| path.is_absolute());
    let base = own.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache")));
    let folder = base.ok_or_else(|| io::Error::other("no home folder"))?.join(FOLDER);
    std::fs::DirBuilder::new().recursive(true).only_for_me().create(&folder)?;
    Ok(folder)
}

impl Helper {
    pub(crate) fn ask(&self, errand: &Errand, file: Option<Owned>) -> io::Result<Link> {
        let (own, other) = Link::pair()?;
        let mut files: Vec<Borrowed> = vec![other.as_own()];
        files.extend(file.as_ref().map(AsOwn::as_own));
        self.control.send(errand, &files)?;
        Ok(own)
    }

    pub(crate) fn answer<T: DeserializeOwned>(&self, errand: &Errand) -> io::Result<T> {
        let answer = self.ask(errand, None)?.receive()?;
        answer.map(|(answer, _)| answer).ok_or_else(|| io::ErrorKind::UnexpectedEof.into())
    }

    #[cfg(target_os = "linux")]
    pub fn browse(&self, socket: std::os::fd::OwnedFd) -> io::Result<Link> {
        self.ask(&Errand::Browse, Some(socket))
    }

    pub fn support(&self) -> Result<(), String> {
        self.answer(&Errand::Support).unwrap_or_else(|error| Err(error.to_string()))
    }

    pub fn slice(&self, details: Value, input: File) -> io::Result<Link> {
        self.ask(&Errand::Slice(details), Some(input.into()))
    }

    pub fn links(&self, details: Value) -> io::Result<Link> {
        self.ask(&Errand::Links(details), None)
    }

    pub fn printers(&self, details: Value) -> io::Result<Link> {
        self.ask(&Errand::Printers(details), None)
    }

    pub fn can_make(&self, details: Value) -> io::Result<Value> {
        self.answer(&Errand::CanMake(details))
    }

    pub fn make(&self, details: Value, picture: File) -> io::Result<Link> {
        self.ask(&Errand::Make(details), Some(picture.into()))
    }

    pub fn open(&self, path: &Path) -> io::Result<File> {
        let answer = self.ask(&Errand::Read { path: path.into() }, None)?.receive::<Result<(), i32>>()?;
        file_of(answer)
    }

    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub(crate) fn stamp(&self, path: &Path) -> Option<Stamp> {
        self.answer(&Errand::Stamp { path: path.into() }).ok().flatten()
    }

    #[cfg(windows)]
    pub(crate) fn look(&self, path: &Path) -> io::Result<crate::Details> {
        self.answer::<Result<crate::Details, i32>>(&Errand::Look { path: path.into() })?.map_err(io::Error::from_raw_os_error)
    }

    #[cfg(windows)]
    pub(crate) fn list(&self, folder: &Path) -> Vec<crate::look::Listed> {
        let mut found = Vec::new();
        let Ok(link) = self.ask(&Errand::List { folder: folder.into() }, None) else { return found };
        while let Ok(Some((part, _))) = link.receive::<Vec<crate::look::Listed>>() {
            found.extend(part);
        }
        found
    }

    pub fn write(&self, path: &Path) -> io::Result<Replacement> {
        let link = self.ask(&Errand::Write { path: path.into() }, None)?;
        let file = file_of(link.receive::<Result<(), i32>>()?)?;
        Ok(Replacement { file, link })
    }
}

fn file_of(answer: Option<(Result<(), i32>, Vec<Owned>)>) -> io::Result<File> {
    let (result, files) = answer.ok_or(io::ErrorKind::UnexpectedEof)?;
    result.map_err(io::Error::from_raw_os_error)?;
    Ok(files.into_iter().next().ok_or(io::ErrorKind::UnexpectedEof)?.into())
}

pub struct Replacement {
    pub file: File,
    link: Link,
}

impl Replacement {
    pub fn replace(self) -> io::Result<()> {
        self.link.send(&true, &[])?;
        let answer = self.link.receive::<Result<(), i32>>()?;
        answer.ok_or(io::ErrorKind::UnexpectedEof)?.0.map_err(io::Error::from_raw_os_error)
    }
}

fn code(error: &io::Error) -> i32 {
    error.raw_os_error().unwrap_or(match error.kind() {
        io::ErrorKind::NotFound => CODES[0],
        io::ErrorKind::PermissionDenied => CODES[1],
        _ => CODES[2],
    })
}

#[cfg(target_os = "linux")]
pub fn start(files: &[PathBuf]) -> io::Result<()> {
    use std::os::unix::process::CommandExt;
    let (control, other) = Link::pair()?;
    let mut command = outside::program(&std::env::current_exe()?.to_string_lossy());
    command.arg("helper").stdin(Stdio::from(other.into_file())).stdout(Stdio::null()).process_group(0);
    let mut child = command.spawn()?;
    meet(control, files).inspect_err(|_| {
        let _ = child.kill();
        let _ = child.wait();
    })
}

pub(crate) fn meet(control: Link, files: &[PathBuf]) -> io::Result<()> {
    let helper = Helper { control };
    let link = helper.ask(&Errand::Known { files: files.into() }, None)?;
    if !link.is_ready(START_TIME)? || link.receive::<bool>()?.is_none() {
        return Err(io::Error::other("the helper did not start"));
    }
    HELPER.set(helper).map_err(|_| io::Error::from(io::ErrorKind::AlreadyExists))
}

#[cfg(target_os = "linux")]
pub fn start_alone(role: &str) -> io::Result<(Child, Link)> {
    use std::os::unix::process::CommandExt;
    let (own, other) = Link::pair()?;
    let mut command = Command::new("/proc/self/exe");
    command.arg(role).env_clear().current_dir("/").stdin(Stdio::from(other.into_file())).stdout(Stdio::null()).process_group(0);
    Ok((command.spawn()?, own))
}

struct Turn(Arc<AtomicUsize>);

impl Turn {
    fn take(count: &Arc<AtomicUsize>, most: usize) -> Option<Self> {
        let turn = Self(Arc::clone(count));
        (count.fetch_add(1, Ordering::AcqRel) < most).then_some(turn)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

struct Server {
    work: Box<dyn Work>,
    chosen: Mutex<files::Chosen>,
    slices: Arc<AtomicUsize>,
    links: Arc<AtomicUsize>,
    makers: Arc<AtomicUsize>,
    watches: Arc<AtomicUsize>,
    known: Shared,
    folder: PathBuf,
}

#[cfg(target_os = "linux")]
pub fn serve(control: Owned, work: Box<dyn Work>) -> io::Result<()> {
    serve_through(&Link::from_file(control)?, work)
}

pub(crate) fn serve_through(control: &Link, work: Box<dyn Work>) -> io::Result<()> {
    let folder = own_folder()?;
    sweep(&folder);
    let server = Arc::new(Server { work, chosen: Mutex::default(), slices: Arc::default(), links: Arc::default(), makers: Arc::default(), watches: Arc::default(), known: Shared::default(), folder });
    let Some((Errand::Known { files }, links)) = control.receive()? else { return Err(io::ErrorKind::InvalidData.into()) };
    files.iter().for_each(|file| server.remember(file));
    let errands = Arc::new(AtomicUsize::new(0));
    let ready = links.into_iter().next().ok_or(io::ErrorKind::InvalidData)?;
    control.another(ready)?.send(&true, &[])?;
    loop {
        let (errand, links) = match control.receive::<Errand>() {
            Ok(Some(received)) => received,
            Ok(None) => break,
            Err(error) if error.kind() == io::ErrorKind::ConnectionReset => break,
            Err(_) => continue,
        };
        let mut links = links.into_iter();
        let Some(link) = links.next().and_then(|link| control.another(link).ok()) else { continue };
        let Some(turn) = Turn::take(&errands, MOST_ERRANDS) else { continue };
        let (server, file) = (Arc::clone(&server), links.next());
        let _ = std::thread::Builder::new().name("errand".into()).spawn(move || {
            let _turn = turn;
            let _ = server.run(errand, &link, file);
        });
    }
    let ended = Instant::now();
    let busy = [&server.slices, &server.links, &server.makers];
    while busy.iter().any(|count| count.load(Ordering::Acquire) > 0) && ended.elapsed() < END_TIME {
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

fn sweep(folder: &Path) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(owner) = name.strip_prefix(WORK).and_then(|rest| rest.split('-').next()) else { continue };
        if owner.parse().is_ok_and(|owner| !is_running(owner)) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

struct Folder(PathBuf);

impl Folder {
    fn new(base: &Path) -> io::Result<Self> {
        for number in 0..1000 {
            let path = base.join(format!("{WORK}{}-{number}", std::process::id()));
            match std::fs::DirBuilder::new().only_for_me().create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn keep(file: Option<Owned>, largest: u64, path: &Path) -> io::Result<()> {
    let input = File::from(file.ok_or(io::ErrorKind::InvalidInput)?);
    let found = input.metadata()?;
    if !found.is_file() || found.len() > largest {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    io::copy(&mut io::Read::take(input, largest), &mut File::create_new(path)?)?;
    Ok(())
}

impl Server {
    fn remember(&self, file: &Path) {
        self.chosen.lock().unwrap_or_else(PoisonError::into_inner).add(file);
    }

    fn chosen(&self) -> files::Chosen {
        self.chosen.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn picked(&self, answer: outside::Chosen) -> outside::Chosen {
        if let outside::Chosen::File(path) = &answer {
            self.remember(path);
        }
        answer
    }

    fn run(&self, errand: Errand, link: &Link, file: Option<Owned>) -> io::Result<()> {
        match errand {
            Errand::Known { .. } => Err(io::ErrorKind::PermissionDenied.into()),
            Errand::Read { path } => match self.chosen().open(&path) {
                Ok(file) => {
                    watching::note_opened(&self.known, &path);
                    link.send(&Ok::<(), i32>(()), &[file.as_own()])
                }
                Err(error) => link.send(&Err::<(), i32>(code(&error)), &[]),
            },
            Errand::Stamp { path } => {
                let file = self.chosen().open(&path).map(File::from);
                link.send(&file.ok().and_then(|file| Stamp::of_file(&file)), &[])
            }
            #[cfg(windows)]
            Errand::Look { path } => link.send(&self.chosen().look(&path).map_err(|error| code(&error)), &[]),
            #[cfg(windows)]
            Errand::List { folder } => self.chosen().list(&folder)?.chunks(LISTED_AT_ONCE).try_for_each(|part| link.send(&part, &[])),
            Errand::Write { path } => match self.chosen().write(&path) {
                Ok(writing) => self.replace_when_told(writing, &path, link),
                Err(error) => link.send(&Err::<(), i32>(code(&error)), &[]),
            },
            Errand::ChooseOpen { folder, kinds } => link.send(&self.picked(outside::choose_open(&folder, &kinds)), &[]),
            Errand::ChooseSave { suggested, kinds } => link.send(&self.picked(outside::choose_save(&suggested, &kinds)), &[]),
            Errand::Notify(notified) => link.send(&outside::notify(&notified), &[]),
            Errand::StaysWhenClosed => link.send(&outside::stays_when_closed(), &[]),
            Errand::Raise { title } => link.send(&outside::raise_window(&title), &[]),
            Errand::Appearance => {
                outside::follow_appearance(&mut |change| link.send(&change, &[]).is_ok());
                Ok(())
            }
            Errand::OpenProgram { program, name } => {
                let file = file.ok_or(io::ErrorKind::InvalidInput)?;
                link.send(&outside::open_program(&program, file.into(), &name), &[])
            }
            Errand::HandToProgram { program, name } => {
                let file = file.ok_or(io::ErrorKind::InvalidInput)?;
                let mut sent = Ok(());
                outside::hand_to_program(&program, file.into(), &name, &mut |step| sent = link.send(&step, &[]));
                sent
            }
            #[cfg(target_os = "linux")]
            Errand::Browse => crate::browsing::serve(file.ok_or(io::ErrorKind::InvalidInput)?, link, &|path| self.remember(path)),
            Errand::PageOf { program } => link.send(&outside::open_page_of(&program), &[]),
            Errand::Reopen { files, links } => link.send(&outside::reopen(&files, &links).is_ok(), &[]),
            Errand::Links(details) => {
                let Some(_turn) = Turn::take(&self.links, MOST_LINKS) else { return Err(io::ErrorKind::ResourceBusy.into()) };
                if let Some(path) = self.work.links(details, link) {
                    self.remember(&path);
                    link.send(&serde_json::json!({"ready": path}), &[])?;
                }
                Ok(())
            }
            Errand::Printers(details) => {
                self.work.printers(details, link);
                Ok(())
            }
            Errand::Watch => {
                let Some(_turn) = Turn::take(&self.watches, MOST_WATCHES) else { return Err(io::ErrorKind::ResourceBusy.into()) };
                watching::serve(link, &|| self.chosen(), &self.known)
            }
            Errand::CanMake(details) => link.send(&self.work.can_make(details), &[]),
            Errand::Make(details) => {
                let Some(_turn) = Turn::take(&self.makers, MOST_MAKERS) else { return Err(io::ErrorKind::ResourceBusy.into()) };
                let folder = Folder::new(&self.folder)?;
                keep(file, LARGEST_PICTURE, &folder.0.join("picture.png"))?;
                self.work.make(details, &folder.0, link);
                Ok(())
            }
            Errand::Support => link.send(&self.work.support(), &[]),
            Errand::Slice(details) => {
                let Some(_turn) = Turn::take(&self.slices, MOST_SLICES) else { return Err(io::ErrorKind::ResourceBusy.into()) };
                let folder = Folder::new(&self.folder)?;
                keep(file, LARGEST_INPUT, &folder.0.join("plate.3mf"))?;
                self.work.slice(details, &folder.0, link);
                Ok(())
            }
        }
    }

    fn replace_when_told(&self, writing: Writing, path: &Path, link: &Link) -> io::Result<()> {
        link.send(&Ok::<(), i32>(()), &[writing.file()])?;
        if !matches!(link.receive::<bool>()?, Some((true, _))) {
            return Ok(());
        }
        watching::note_written(&self.known, path, Stamp::of_file(writing.details()));
        link.send(&writing.finish().map_err(|error| code(&error)), &[])
    }
}
