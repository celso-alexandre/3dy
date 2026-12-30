use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use rustix::fs::inotify::{self, ReadFlags, WatchFlags};
use crate::common::page_of;
pub use crate::common::{Appearance, Chosen, Handed, Notified};
use crate::helper::{self, Errand};

const OWN_SETTINGS: [&str; 5] =
    ["MALLOC_ARENA_MAX", "MALLOC_TRIM_THRESHOLD_", "MALLOC_MMAP_THRESHOLD_", "MESA_SHADER_CACHE_DIR", "__GL_SHADER_DISK_CACHE_PATH"];
const PORTAL: [&str; 4] = ["--dest", "org.freedesktop.portal.Desktop", "--object-path", "/org/freedesktop/portal/desktop"];
const BUS: [&str; 2] = ["org.freedesktop.DBus", "/org/freedesktop/DBus"];
const WINDOWS: [&str; 2] = ["org.kde.KWin", "/WindowsRunner"];
const ENDING_SESSION: &str = "org.kde.Shutdown";
const SPACE: &str = "org.freedesktop.appearance";
const DARK: &str = "color-scheme";
const STILL: &str = "reduced-motion";
const PROGRAMS: [&str; 2] = ["com.anycubic.AnycubicSlicer", "com.bambulab.BambuStudio"];
const LINK_STARTS: [&str; 2] = ["bambustudio://", "bambustudioopen://"];
const REPLACED: &str = " (deleted)";
const LONGEST_TEXT: usize = 500;
const LONGEST_LINE: u64 = 1 << 16;
const LARGEST_PRINT: u64 = 2 << 30;
const FAILS_WITHIN: Duration = Duration::from_millis(700);
const OPENS_WITHIN: Duration = Duration::from_secs(90);
const LOOK_AGAIN: Duration = Duration::from_millis(50);
const RESTS: Duration = Duration::from_millis(700);
const KEPT_PRINTS: Duration = Duration::from_secs(24 * 3600);
const ALWAYS_OWN_WINDOW: &str = "com.anycubic.AnycubicSlicer";
const ONE_AT_A_TIME: &[u8] = b"/AnycubicSlicerNext";

pub fn installed_program() -> io::Result<PathBuf> {
    let program = std::env::current_exe()?;
    let place = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|path| path.is_absolute());
    Ok(own_image(&program, place("APPDIR"), place("APPIMAGE")).unwrap_or_else(|| without_mark(program)))
}

fn own_image(program: &Path, mounted: Option<PathBuf>, image: Option<PathBuf>) -> Option<PathBuf> {
    image.filter(|image| mounted.is_some_and(|mounted| program.starts_with(mounted)) && image.is_file())
}

fn without_mark(program: PathBuf) -> PathBuf {
    let program = match program.to_str().and_then(|text| text.strip_suffix(REPLACED)) {
        Some(place) if !program.exists() => place.into(),
        _ => program,
    };
    if program.exists() { program } else { updated(&program).filter(|path| path.exists()).unwrap_or(program) }
}

fn updated(program: &Path) -> Option<PathBuf> {
    let (folder, inside) = program.to_str()?.split_once("/files/")?;
    let application = Path::new(folder).ancestors().nth(3)?;
    let is_flatpak = application.parent()?.ends_with("flatpak/app");
    is_flatpak.then(|| application.join("current/active/files").join(inside))
}

pub(crate) fn program(name: &str) -> Command {
    let mut command = Command::new(name);
    for setting in OWN_SETTINGS {
        command.env_remove(setting);
    }
    command.stdin(Stdio::null());
    command
}

fn ask(name: &str, arguments: &[&str]) -> Chosen {
    let Ok(output) = program(name).args(arguments).output() else { return Chosen::Unavailable };
    let chosen = String::from_utf8_lossy(&output.stdout).trim_end_matches('\n').to_owned();
    match output.status.code() {
        Some(0) if !chosen.is_empty() => Chosen::File(chosen.into()),
        Some(0 | 1) => Chosen::Cancelled,
        _ => Chosen::Unavailable,
    }
}

fn first_that_works(attempts: [(&str, Vec<&str>); 2]) -> Chosen {
    let mut answers = attempts.iter().map(|(name, arguments)| ask(name, arguments));
    answers.find(|answer| *answer != Chosen::Unavailable).unwrap_or(Chosen::Unavailable)
}

fn is_plain(path: &Path, kinds: &str) -> bool {
    path.is_absolute() && !kinds.starts_with('-')
}

pub fn choose_open(folder: &Path, kinds: &str) -> Chosen {
    if let Some(helper) = helper::helper() {
        return helper.answer(&Errand::ChooseOpen { folder: folder.into(), kinds: kinds.into() }).unwrap_or(Chosen::Unavailable);
    }
    if !is_plain(folder, kinds) {
        return Chosen::Unavailable;
    }
    let folder = folder.to_string_lossy();
    let (inside, filter) = (format!("--filename={folder}/"), format!("--file-filter={kinds}"));
    first_that_works([
        ("kdialog", vec!["--getopenfilename", &folder, kinds]),
        ("zenity", vec!["--file-selection", &filter, &inside]),
    ])
}

pub fn choose_save(suggested: &Path, kinds: &str) -> Chosen {
    if let Some(helper) = helper::helper() {
        return helper.answer(&Errand::ChooseSave { suggested: suggested.into(), kinds: kinds.into() }).unwrap_or(Chosen::Unavailable);
    }
    if !is_plain(suggested, kinds) {
        return Chosen::Unavailable;
    }
    let suggested = suggested.to_string_lossy();
    let (named, filter) = (format!("--filename={suggested}"), format!("--file-filter={kinds}"));
    first_that_works([
        ("kdialog", vec!["--getsavefilename", &suggested, kinds]),
        ("zenity", vec!["--file-selection", "--save", "--confirm-overwrite", &filter, &named]),
    ])
}

fn plain_words(text: &str) -> String {
    let short: String = text.chars().filter(|letter| !letter.is_control()).take(LONGEST_TEXT).collect();
    short.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

pub fn notify(notified: &Notified) -> bool {
    if let Some(helper) = helper::helper() {
        return helper.answer(&Errand::Notify(notified.clone())).unwrap_or(false);
    }
    let Notified { program: own, icon, action, title, body } = notified;
    let is_short = |text: &&String| text.len() <= LONGEST_TEXT && !text.contains('\0');
    if ![own, icon, action, title, body].iter().all(is_short) {
        return false;
    }
    let mut command = program("notify-send");
    command.arg(format!("--app-name={own}")).arg(format!("--icon={icon}")).arg(format!("--action=default={action}"));
    let answer = command.args(["--", &plain_words(title), &plain_words(body)]).stderr(Stdio::null()).output();
    answer.is_ok_and(|answer| answer.stdout.starts_with(b"default"))
}

fn call(place: [&str; 2], method: &str, words: &[&str]) -> Option<String> {
    let mut question = program("gdbus");
    question.args(["call", "--session", "--timeout", "2", "--dest", place[0], "--object-path", place[1], "--method", method]).args(words);
    let answer = question.stderr(Stdio::null()).output().ok().filter(|answer| answer.status.success())?;
    Some(String::from_utf8_lossy(&answer.stdout).into_owned())
}

pub fn stays_when_closed() -> bool {
    if let Some(helper) = helper::helper() {
        return helper.answer(&Errand::StaysWhenClosed).unwrap_or(false);
    }
    let is_there = |name: &str| call(BUS, "org.freedesktop.DBus.NameHasOwner", &[name]).is_some_and(|answer| answer.starts_with("(true"));
    let is_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|name| !name.is_empty());
    !is_there(ENDING_SESSION) && (!is_wayland || is_there(WINDOWS[0]))
}

pub fn raise_window(title: &str) -> bool {
    if let Some(helper) = helper::helper() {
        return helper.answer(&Errand::Raise { title: title.into() }).unwrap_or(false);
    }
    if title.is_empty() || title.starts_with('-') || !title.chars().all(char::is_alphanumeric) {
        return false;
    }
    let found = call(WINDOWS, "org.kde.krunner1.Match", &[title]);
    found.and_then(|found| window_titled(&found, title)).is_some_and(|window| call(WINDOWS, "org.kde.krunner1.Run", &[&window, ""]).is_some())
}

fn window_titled(found: &str, title: &str) -> Option<String> {
    let end = format!("', '{title}', ");
    let is_window = |name: &&str| name.strip_prefix("0_{").and_then(|rest| rest.strip_suffix('}')).is_some_and(|rest| rest.len() == 36 && rest.bytes().all(|byte| byte.is_ascii_hexdigit() || byte == b'-'));
    found.match_indices(&end).filter_map(|(at, _)| found[..at].rsplit('\'').next()).find(is_window).map(str::to_owned)
}

fn is_on(answer: &str) -> bool {
    answer.rsplit("uint32 ").next().is_some_and(|rest| answer.contains("uint32 ") && rest.starts_with('1'))
}

fn short_lines(output: impl Read) -> impl Iterator<Item = String> {
    let mut output = BufReader::new(output);
    std::iter::from_fn(move || {
        let mut line = Vec::new();
        let count = output.by_ref().take(LONGEST_LINE).read_until(b'\n', &mut line).ok()?;
        (count > 0 && line.ends_with(b"\n")).then(|| String::from_utf8_lossy(&line).into_owned())
    })
}

pub fn follow_appearance(tell: &mut dyn FnMut(Appearance) -> bool) {
    if let Some(helper) = helper::helper() {
        let Ok(link) = helper.ask(&Errand::Appearance, None) else { return };
        while let Ok(Some((change, _))) = link.receive() {
            if !tell(change) {
                return;
            }
        }
        return;
    }
    let mut command = program("setpriv");
    command.args(["--pdeathsig", "KILL", "--", "gdbus", "monitor", "--session"]).args(PORTAL);
    let Ok(mut monitor) = command.stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else { return };
    let mut is_heard = true;
    for (key, change) in [(DARK, Appearance::Dark as fn(bool) -> Appearance), (STILL, Appearance::Still)] {
        let mut question = program("gdbus");
        question.args(["call", "--session", "--timeout", "3"]).args(PORTAL);
        question.args(["--method", "org.freedesktop.portal.Settings.ReadOne", SPACE, key]);
        if let Ok(answer) = question.stderr(Stdio::null()).output() {
            is_heard = is_heard && tell(change(is_on(&String::from_utf8_lossy(&answer.stdout))));
        }
    }
    for line in monitor.stdout.take().into_iter().flat_map(short_lines) {
        if !is_heard {
            break;
        }
        if line.contains("SettingChanged") && line.contains(SPACE) {
            is_heard = match (line.contains(DARK), line.contains(STILL)) {
                (true, _) => tell(Appearance::Dark(is_on(&line))),
                (_, true) => tell(Appearance::Still(is_on(&line))),
                _ => true,
            };
        }
    }
    let _ = monitor.kill();
    let _ = monitor.wait();
}

fn is_file_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 255 && !name.starts_with(['.', '-']) && !name.contains('/') && !name.chars().any(char::is_control)
}

pub(crate) fn remove_old_prints(folder: &Path) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let age = entry.metadata().and_then(|found| found.modified()).ok().and_then(|time| time.elapsed().ok());
        if age.is_some_and(|age| age > KEPT_PRINTS) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

struct Launched {
    child: Child,
    reading: Option<Reading>,
}

struct Reading {
    events: OwnedFd,
    was_read: bool,
    is_open: bool,
    latest: Instant,
}

impl Reading {
    fn of(path: &Path) -> io::Result<Self> {
        let events = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)?;
        inotify::add_watch(&events, path, WatchFlags::ACCESS | WatchFlags::OPEN | WatchFlags::CLOSE_NOWRITE)?;
        Ok(Self { events, was_read: false, is_open: false, latest: Instant::now() })
    }

    fn is_done(&mut self) -> bool {
        let mut space = [std::mem::MaybeUninit::uninit(); 4096];
        let mut events = inotify::Reader::new(&self.events, &mut space);
        while let Ok(event) = events.next() {
            let happened = event.events();
            self.was_read |= happened.contains(ReadFlags::ACCESS);
            if happened.intersects(ReadFlags::OPEN | ReadFlags::ACCESS) {
                self.is_open = true;
            } else if happened.contains(ReadFlags::CLOSE_NOWRITE) {
                self.is_open = false;
            }
            self.latest = Instant::now();
        }
        self.was_read && !self.is_open && self.latest.elapsed() > RESTS
    }
}

fn is_window_of_the_program(command_line: &[u8]) -> bool {
    let mut words = command_line.split(|byte| *byte == 0);
    words.next().is_some_and(|program| program.ends_with(ONE_AT_A_TIME)) && !words.any(|word| word == b"--slice")
}

fn has_window_open(processes: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(processes) else { return false };
    entries.flatten().any(|entry| std::fs::read(entry.path().join("cmdline")).is_ok_and(|line| is_window_of_the_program(&line)))
}

fn launch(identifier: &str, file: File, name: &str) -> Result<Launched, Handed> {
    let failed = |reason: String| Handed::Failed { reason };
    if !PROGRAMS.contains(&identifier) || !is_file_name(name) {
        return Err(failed("this program or name is not allowed".into()));
    }
    let known = program("flatpak").args(["info", "--show-ref", identifier]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    if !known.is_ok_and(|status| status.success()) {
        return Err(Handed::Missing);
    }
    if identifier == ALWAYS_OWN_WINDOW && has_window_open(Path::new("/proc")) {
        return Err(Handed::AlreadyOpen);
    }
    let prints = helper::own_folder().map_err(|error| failed(error.to_string()))?.join("to-print");
    remove_old_prints(&prints);
    let path = place_print(&prints, file, name).map_err(|error| failed(error.to_string()))?;
    let reading = Reading::of(&path).ok();
    let mut command = program("flatpak");
    command.args(["run", "--file-forwarding", identifier]);
    if identifier == ALWAYS_OWN_WINDOW {
        command.arg("--no-single-instance");
    }
    command.arg("@@").arg(&path).arg("@@");
    let child = command.stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).spawn();
    child.map(|child| Launched { child, reading }).map_err(|error| failed(error.to_string()))
}

fn follow(launched: Launched, most: Duration) -> Handed {
    let Launched { mut child, mut reading } = launched;
    let started = Instant::now();
    let mut has_ended = false;
    let end = loop {
        if reading.as_mut().is_some_and(Reading::is_done) {
            break Handed::Opened;
        }
        if !has_ended {
            match child.try_wait() {
                Ok(Some(status)) if !status.success() => break Handed::Failed { reason: format!("the program ended: {status}") },
                Ok(Some(_)) | Err(_) => has_ended = true,
                Ok(None) => {}
            }
        }
        if started.elapsed() > most {
            break Handed::Unconfirmed;
        }
        std::thread::sleep(LOOK_AGAIN);
    };
    if !has_ended {
        std::thread::spawn(move || child.wait());
    }
    end
}

pub fn hand_to_program(identifier: &str, file: File, name: &str, tell: &mut dyn FnMut(Handed)) {
    if let Some(helper) = helper::helper() {
        let errand = Errand::HandToProgram { program: identifier.into(), name: name.into() };
        let silent = || Handed::Failed { reason: "the helper did not answer".into() };
        let Ok(link) = helper.ask(&errand, Some(file.into())) else { return tell(silent()) };
        loop {
            let step = link.receive().ok().flatten().map_or_else(silent, |(step, _)| step);
            let is_last = step.is_last();
            tell(step);
            if is_last {
                return;
            }
        }
    }
    match launch(identifier, file, name) {
        Ok(launched) => {
            tell(Handed::Opening);
            tell(follow(launched, OPENS_WITHIN));
        }
        Err(end) => tell(end),
    }
}

pub fn open_program(identifier: &str, file: File, name: &str) -> Result<(), String> {
    if let Some(helper) = helper::helper() {
        let errand = Errand::OpenProgram { program: identifier.into(), name: name.into() };
        let link = helper.ask(&errand, Some(file.into())).map_err(|error| error.to_string())?;
        return match link.receive() {
            Ok(Some((answer, _))) => answer,
            _ => Err("the helper did not answer".into()),
        };
    }
    match launch(identifier, file, name).map_or_else(|end| end, |launched| follow(launched, FAILS_WITHIN)) {
        Handed::Failed { reason } => Err(reason),
        Handed::Missing => Err("the program is not installed".into()),
        Handed::AlreadyOpen => Err("the program is already open".into()),
        Handed::Opening | Handed::Opened | Handed::Unconfirmed => Ok(()),
    }
}

fn place_print(prints: &Path, file: File, name: &str) -> io::Result<PathBuf> {
    std::fs::create_dir_all(prints)?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
    let folder = (0..100).map(|number| prints.join(format!("{now}-{number}"))).find(|folder| std::fs::create_dir(folder).is_ok());
    let path = folder.ok_or(io::ErrorKind::AlreadyExists)?.join(name);
    if file.metadata()?.len() > LARGEST_PRINT || !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut target = File::create_new(&path)?;
    io::copy(&mut file.take(LARGEST_PRINT), &mut target)?;
    target.sync_all()?;
    Ok(path)
}

pub fn open_page(address: &str) -> bool {
    let is_plain = address.starts_with("https://") && address.bytes().all(|byte| byte.is_ascii_graphic());
    let opened = is_plain.then(|| program("xdg-open").arg(address).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).spawn());
    let Some(Ok(mut child)) = opened else { return false };
    std::thread::spawn(move || child.wait());
    true
}

pub fn open_page_of(identifier: &str) -> bool {
    match (helper::helper(), page_of(identifier)) {
        (_, None) => false,
        (Some(helper), _) => helper.answer(&Errand::PageOf { program: identifier.into() }).unwrap_or(false),
        (None, Some(page)) => open_page(page),
    }
}

pub fn reopen(files: &[PathBuf], links: &[String]) -> io::Result<()> {
    if let Some(helper) = helper::helper() {
        let done: bool = helper.answer(&Errand::Reopen { files: files.into(), links: links.into() })?;
        return if done { Ok(()) } else { Err(io::Error::other("3dy did not start again")) };
    }
    let is_link = |link: &String| LINK_STARTS.iter().any(|start| link.starts_with(start));
    if !files.iter().all(|file| file.is_absolute()) || !links.iter().all(is_link) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut command = program(&installed_program()?.to_string_lossy());
    command.args(files).args(links).stdout(Stdio::null()).process_group(0).spawn().map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_window_with_exactly_this_title_is_raised() {
        let own = "0_{0bbd542d-9c0d-4845-897c-f8f376a1aa74}";
        let other = "0_{11111111-9c0d-4845-897c-f8f376a1aa74}";
        let row = |window: &str, title: &str| format!("('{window}', '{title}', 'icon', 100, 0.8, {{'subtext': <'Activate'>}})");
        let found = |rows: &[String]| window_titled(&format!("([{}],)", rows.join(", ")), "3dy");
        assert_eq!(found(&[row(other, "3dy : terminal"), row(own, "3dy")]).as_deref(), Some(own));
        assert_eq!(found(&[row(other, "3dy : terminal")]), None);
        assert_eq!(found(&[row("--help", "3dy"), row("0_{x}", "3dy")]), None);
        assert_eq!(window_titled("(@a(sssida{sv}) [],)", "3dy"), None);
    }

    #[test]
    fn an_app_image_starts_from_its_own_file() {
        let program = Path::new("/tmp/.mount_3dy/usr/bin/3dy");
        let image = Some(PathBuf::from("/etc/passwd"));
        assert_eq!(own_image(program, Some("/tmp/.mount_3dy".into()), image.clone()), image);
        assert_eq!(own_image(program, Some("/tmp/.mount_other".into()), image), None);
        assert_eq!(own_image(program, Some("/tmp/.mount_3dy".into()), Some("/no/such/file".into())), None);
        assert_eq!(own_image(program, Some("/tmp/.mount_3dy".into()), None), None);
    }

    #[test]
    fn an_updated_flatpak_is_found_at_its_current_place() {
        let old = Path::new("/var/lib/flatpak/app/io.github.a.b/x86_64/stable/0123abc/files/libexec/3dy/3dy");
        assert_eq!(updated(old), Some("/var/lib/flatpak/app/io.github.a.b/current/active/files/libexec/3dy/3dy".into()));
        assert_eq!(updated(Path::new("/usr/bin/3dy")), None);
        assert_eq!(updated(Path::new("/tmp/a/b/c/d/files/bin/3dy")), None);
    }

    #[test]
    fn after_an_update_the_installed_program_is_started() {
        assert_eq!(without_mark("/no/such/3dy (deleted)".into()), PathBuf::from("/no/such/3dy"));
        assert_eq!(without_mark("/no/such/3dy".into()), PathBuf::from("/no/such/3dy"));
    }

    #[test]
    fn a_missing_program_is_told_apart_from_a_cancelled_one() {
        assert_eq!(ask("no-such-program-here", &[]), Chosen::Unavailable);
        assert_eq!(ask("false", &[]), Chosen::Cancelled);
        assert_eq!(ask("sh", &["-c", "exit 127"]), Chosen::Unavailable);
        assert_eq!(ask("echo", &["/a b.3mf"]), Chosen::File("/a b.3mf".into()));
    }

    #[test]
    fn an_endless_line_ends_the_listening() {
        assert_eq!(short_lines(&b"one\ntwo\nlast"[..]).collect::<Vec<_>>(), ["one\n", "two\n"]);
        assert_eq!(short_lines(io::repeat(b'x')).count(), 0);
    }

    #[test]
    fn the_portal_answers_are_read() {
        assert!(is_on("(<uint32 1>,)"));
        assert!(!is_on("(<uint32 2>,)") && !is_on("(<uint32 0>,)") && !is_on("") && !is_on("1"));
        assert!(is_on("/org/x: org.freedesktop.portal.Settings.SettingChanged ('org.freedesktop.appearance', 'color-scheme', <uint32 1>)"));
    }

    #[test]
    fn nothing_sent_can_become_an_option_or_another_program() {
        assert_eq!(choose_open(Path::new("--help"), "*.3mf"), Chosen::Unavailable);
        assert_eq!(choose_save(Path::new("/tmp/a.3mf"), "--version"), Chosen::Unavailable);
        let file = || File::open("/dev/null").expect("opened");
        assert!(open_program("org.other.Program", file(), "a.3mf").is_err());
        for name in ["", "../a", "-a", ".a", "a\nb"] {
            assert!(open_program(PROGRAMS[0], file(), name).is_err(), "{name:?}");
        }
        assert_eq!(plain_words("<a href=\"x\">b</a> & c\n"), "&lt;a href=\"x\"&gt;b&lt;/a&gt; &amp; c");
        assert!(reopen(&["--serve".into()], &[]).is_err() && reopen(&[], &["--help".into()]).is_err());
        assert!(!open_page("--help") && !open_page("file:///etc/passwd") && !open_page("https://a b"));
    }

    #[test]
    fn a_print_counts_as_opened_only_after_it_was_read() {
        let path = std::env::temp_dir().join(format!("guard-reading-{}", std::process::id()));
        std::fs::write(&path, "G1").expect("written");
        let follow = |script: &str, most: u64| {
            let reading = Reading::of(&path).ok();
            let child = program("sh").args(["-c", script, "sh"]).arg(&path).stdout(Stdio::null()).spawn().expect("started");
            super::follow(Launched { child, reading }, Duration::from_millis(most))
        };
        assert_eq!(follow("cat \"$1\"; sleep 3", 2500), Handed::Opened);
        assert_eq!(follow("(sleep 0.3; cat \"$1\") & exit 0", 2500), Handed::Opened);
        assert_eq!(follow("sleep 1", 300), Handed::Unconfirmed);
        assert!(matches!(follow("exit 3", 2500), Handed::Failed { .. }));
        std::fs::remove_file(path).expect("removed");
        let mut steps = Vec::new();
        hand_to_program("org.other.Program", File::open("/dev/null").expect("opened"), "a.3mf", &mut |step| steps.push(step));
        assert!(matches!(&steps[..], [Handed::Failed { .. }]));
    }

    #[test]
    fn a_slicing_run_or_a_leftover_is_not_an_open_window() {
        assert!(is_window_of_the_program(b"/app/bin/AnycubicSlicerNext\0--no-single-instance\0/a.3mf\0"));
        assert!(is_window_of_the_program(b"/app/bin/AnycubicSlicerNext\0"));
        assert!(!is_window_of_the_program(b"/app/bin/AnycubicSlicerNext\0--slice\01\0/a.3mf\0"));
        assert!(!is_window_of_the_program(b"/usr/bin/bwrap\0/app/bin/AnycubicSlicerNext\0"));
        assert!(!is_window_of_the_program(b"/usr/libexec/webkit2gtk-4.1/WebKitWebProcess\07\0") && !is_window_of_the_program(b""));
        let folder = std::env::temp_dir().join(format!("guard-processes-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("12")).expect("made");
        std::fs::write(folder.join("12/cmdline"), "/usr/bin/cat\0").expect("written");
        assert!(!has_window_open(&folder));
        std::fs::write(folder.join("12/cmdline"), "/app/bin/AnycubicSlicerNext\0").expect("written");
        assert!(has_window_open(&folder));
        std::fs::remove_dir_all(folder).expect("removed");
    }

    #[test]
    fn two_prints_with_one_name_are_two_files() {
        let folder = std::env::temp_dir().join(format!("guard-prints-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("made");
        std::fs::write(folder.join("source"), "G1").expect("written");
        let place = || place_print(&folder.join("prints"), File::open(folder.join("source")).expect("opened"), "a.gcode.3mf").expect("placed");
        let (first, second) = (place(), place());
        assert_ne!(first, second);
        assert_eq!(std::fs::read_to_string(second).expect("read"), "G1");
        std::fs::remove_dir_all(folder).expect("removed");
    }
}
