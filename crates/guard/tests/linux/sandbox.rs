use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Duration;

use slicer_guard::{Access, Area, Helper, Link, Watched, Watching, Work, enter, enter_closed, enter_for_downloads, helper, serve, start, start_alone};

struct Echo;

impl Work for Echo {
    fn support(&self) -> Result<(), String> {
        Err("a test".into())
    }

    fn slice(&self, details: serde_json::Value, folder: &Path, link: &Link) {
        let input = std::fs::read_to_string(folder.join("plate.3mf")).unwrap_or_default();
        let _ = link.send(&(details, input, folder), &[]);
    }

    fn can_make(&self, details: serde_json::Value) -> serde_json::Value {
        details
    }

    fn make(&self, details: serde_json::Value, folder: &Path, link: &Link) {
        let picture = std::fs::read_to_string(folder.join("picture.png")).unwrap_or_default();
        let _ = link.send(&(details, picture), &[]);
        let _ = link.receive::<bool>();
    }
}

fn refused<T>(what: &str, result: std::io::Result<T>) {
    let error = result.err().unwrap_or_else(|| panic!("{what} was allowed"));
    assert!(!matches!(error.kind(), std::io::ErrorKind::NotFound), "{what}: {error}");
}

fn whole(text: &str) -> Vec<u8> {
    let mut bytes = text.as_bytes().to_vec();
    bytes.extend(b"PK\x05\x06");
    bytes.extend([0; 18]);
    bytes
}

fn another_program(home: PathBuf) {
    while home.exists() && !home.join("own/please").exists() {
        std::thread::sleep(Duration::from_millis(20));
    }
    let Ok(mut file) = std::fs::File::create(home.join("Downloads/c.3mf")) else { return };
    let bytes = whole("made by another program");
    file.write_all(&bytes[..10]).expect("written");
    std::thread::sleep(Duration::from_secs(3));
    file.write_all(&bytes[10..]).expect("written");
}

fn watched(helper: &Helper, home: &Path) {
    let path = home.join("Downloads/c.3mf");
    let watching = std::sync::Arc::new(Watching::start().expect("watching"));
    let (sender, told) = std::sync::mpsc::channel();
    let own = std::sync::Arc::clone(&watching);
    std::thread::spawn(move || while own.next().is_some_and(|changed| sender.send(changed).is_ok()) {});
    watching.follow(&[Watched { path: path.clone(), stamp: None }]).expect("sent");
    let mut new = helper.write(&path).expect("may be written");
    new.file.write_all(&whole("our own")).expect("written");
    new.replace().expect("replaced");
    assert!(told.recv_timeout(Duration::from_secs(3)).is_err(), "our own save was told");
    std::fs::write(home.join("own/please"), "").expect("own");
    let changed = told.recv_timeout(Duration::from_secs(20)).expect("told");
    assert!(changed.path == path && changed.is_current());
    let mut bytes = Vec::new();
    helper.open(&path).expect("a model").read_to_end(&mut bytes).expect("read");
    assert_eq!(bytes, whole("made by another program"));
    assert!(told.recv_timeout(Duration::from_secs(3)).is_err(), "told twice");
}

fn inside(base: &Path) {
    let home = base.join("home");
    start(&[home.join(".chosen/a.3mf")]).expect("the helper starts");
    let area = |path: PathBuf, access| Area { path, access };
    let areas = [
        area(home.join("own"), Access::Write),
        area(home.join("Downloads"), Access::List),
        area(base.join("screen.sock"), Access::Connect),
        area(base.join("missing"), Access::Write),
    ];
    enter(&areas, false).expect("the sandbox holds");

    refused("a secret", std::fs::read(home.join(".ssh/id_ed25519")));
    refused("another file", std::fs::read(home.join("Downloads/letter.txt")));
    refused("a model, directly", std::fs::read(home.join("Downloads/a.3mf")));
    refused("a new file", std::fs::write(home.join(".bashrc"), "x"));
    refused("a new file in a folder", std::fs::write(home.join("Downloads/new.3mf"), "x"));
    refused("a rename", std::fs::rename(home.join("own/a"), home.join("Downloads/a.desktop")));
    refused("a program", Command::new("/usr/bin/true").status());
    refused("the network", std::net::TcpStream::connect("127.0.0.1:9"));
    refused("a lookup", std::net::UdpSocket::bind("127.0.0.1:0"));
    refused("another socket", UnixStream::connect(base.join("bus.sock")));
    let parent = std::os::unix::process::parent_id();
    refused("another program's settings", std::fs::read(format!("/proc/{parent}/environ")));
    let is_killed = Command::new("kill").arg(parent.to_string()).status().is_ok();
    assert!(!is_killed);

    assert!(std::fs::read_dir(home.join("Downloads")).expect("listed").count() >= 2);
    std::fs::write(home.join("own/b"), "kept").expect("own files work");
    UnixStream::connect(base.join("screen.sock")).expect("the screen works");
    let worker = std::thread::spawn(|| std::fs::read(std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(".ssh/id_ed25519")));
    refused("a secret from a thread", worker.join().expect("the thread ends"));

    let helper = helper().expect("a helper");
    let read = |name: &str| {
        let mut text = String::new();
        helper.open(&home.join(name)).and_then(|mut file| file.read_to_string(&mut text)).map(|_| text)
    };
    assert_eq!(read("Downloads/a.3mf").expect("a model"), "model");
    assert_eq!(read(".chosen/b.3mf").expect("beside a chosen file"), "chosen");
    for name in ["Downloads/letter.txt", ".ssh/id_ed25519", ".ssh/key.3mf", "Downloads/link.3mf"] {
        assert!(read(name).is_err(), "{name}");
    }
    let mut new = helper.write(&home.join("Downloads/a.3mf")).expect("may be replaced");
    new.file.write_all(b"new").expect("written");
    new.replace().expect("replaced");
    watched(helper, &home);
    assert_eq!(read("Downloads/a.3mf").expect("a model"), "new");
    drop(helper.write(&home.join("Downloads/a.3mf")).expect("may be replaced"));
    assert!(helper.write(&home.join(".ssh/a.3mf")).is_err() && helper.write(&home.join("Downloads/a.desktop")).is_err());
    assert_eq!(helper.support(), Err("a test".into()));
    let link = helper.slice(serde_json::json!({"a": 1}), std::fs::File::open(home.join("own/b")).expect("own")).expect("asked");
    let ((details, input, folder), _): ((serde_json::Value, String, PathBuf), _) = link.receive().expect("heard").expect("an answer");
    assert_eq!((details["a"].as_i64(), input.as_str()), (Some(1), "kept"));
    assert_eq!(helper.can_make(serde_json::json!(7)).expect("answered"), 7);
    let picture = || std::fs::File::open(home.join("own/b")).expect("own");
    let link = helper.make(serde_json::json!("first"), picture()).expect("asked");
    let ((details, picture_seen), _): ((String, String), _) = link.receive().expect("heard").expect("an answer");
    assert_eq!((details.as_str(), picture_seen.as_str()), ("first", "kept"));
    let second = helper.make(serde_json::json!("second"), picture()).expect("asked");
    assert!(second.receive::<(String, String)>().is_ok_and(|answer| answer.is_none()), "two at a time");
    link.send(&true, &[]).expect("ended");
    refused("the helper's folder", std::fs::write(folder.with_file_name("x"), "x"));
    assert!(slicer_guard::open_program("org.other.Program", std::fs::File::open(home.join("own/b")).expect("own"), "a").is_err());
}

fn downloading() {
    const MEMORY: u64 = 512 << 20;
    let link = Link::from_file(std::io::stdin().as_fd().try_clone_to_owned().expect("a link")).expect("a link");
    let (base, files): (PathBuf, _) = link.receive().expect("heard").expect("a folder");
    enter_for_downloads(MEMORY).expect("the sandbox holds");
    for path in ["/", "/usr", "/usr/bin", "/etc", "/proc", "/sys", "/dev/dri"] {
        refused(path, std::fs::read_dir(path));
    }
    let home = base.join("home");
    assert_eq!(std::env::vars_os().count(), 0);
    refused("a secret", std::fs::read(home.join(".ssh/id_ed25519")));
    refused("a model", std::fs::read(home.join("Downloads/a.3mf")));
    refused("a list of files", std::fs::read_dir(home.join("Downloads")));
    refused("our own folder", std::fs::read_dir(home.join("own")));
    refused("a new file", std::fs::write(home.join("Downloads/new.3mf"), "x"));
    refused("a new file in the shared folder", std::fs::write("/tmp/3dy-never", "x"));
    refused("the users", std::fs::read("/etc/passwd"));
    refused("the computer's number", std::fs::read("/etc/machine-id"));
    refused("other programs", std::fs::read_dir("/proc"));
    refused("a program", Command::new("/usr/bin/true").status());
    refused("the screen", UnixStream::connect(base.join("screen.sock")));
    refused("a server", std::net::TcpListener::bind("127.0.0.1:0"));
    let connected = |port: u16| std::net::TcpStream::connect(("127.0.0.1", port)).expect_err("nothing listens").kind();
    assert_eq!([9, 22, 80, 8443].map(connected), [std::io::ErrorKind::PermissionDenied; 4]);
    assert_eq!(connected(443), std::io::ErrorKind::ConnectionRefused);
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").expect("names need it");
    refused("a message to any port", socket.send_to(b"x", "127.0.0.1:5353"));
    assert!(socket.send_to(b"x", "127.0.0.1:53").is_ok());
    assert!(Vec::<u8>::new().try_reserve_exact(MEMORY as usize + 1).is_err());
    let mut file = std::fs::File::from(files.into_iter().next().expect("a file"));
    file.write_all(b"downloaded").expect("the given file is writable");
    link.send(&true, &[]).expect("told");
}

fn closed() {
    let link = Link::from_file(std::io::stdin().as_fd().try_clone_to_owned().expect("a link")).expect("a link");
    let (base, files): (PathBuf, _) = link.receive().expect("heard").expect("a folder");
    enter_closed().expect("the sandbox closes");
    for path in ["/", "/usr", "/etc", "/proc", "/sys", "/dev", "/dev/dri", "/dev/shm", "/tmp"] {
        refused(path, std::fs::read_dir(path));
    }
    for path in ["/usr/lib/os-release", "/etc/passwd", "/etc/machine-id", "/proc/self/maps", "/proc/1/cmdline", "/dev/urandom"] {
        refused(path, std::fs::read(path));
    }
    refused("a secret", std::fs::read(base.join("home/.ssh/id_ed25519")));
    refused("a new file", std::fs::write("/dev/shm/3dy-never", "x"));
    refused("a program", Command::new("/usr/bin/true").status());
    refused("a socket", UnixStream::connect(base.join("screen.sock")));
    refused("a server", std::net::TcpListener::bind("127.0.0.1:0"));
    std::thread::spawn(|| refused("a secret from a thread", std::fs::read("/etc/passwd"))).join().expect("the thread ends");
    let mut file = std::fs::File::from(files.into_iter().next().expect("a file"));
    file.write_all(b"closed").expect("the given file is writable");
    link.send(&true, &[]).expect("told");
}

pub fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match arguments.first().map(String::as_str) {
        Some("helper") => {
            let link = std::io::stdin().as_fd().try_clone_to_owned().expect("a link");
            serve(link, Box::new(Echo)).expect("served");
            return ExitCode::SUCCESS;
        }
        Some("downloading") => {
            downloading();
            return ExitCode::SUCCESS;
        }
        Some("closed") => {
            closed();
            return ExitCode::SUCCESS;
        }
        Some("inside") => {
            inside(Path::new(&arguments[1]));
            return ExitCode::SUCCESS;
        }
        Some("--list") => return ExitCode::SUCCESS,
        _ => {}
    }
    let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("sandbox-{}", std::process::id()));
    let home = base.join("home");
    for folder in ["own", "Downloads", ".ssh", ".chosen", "cache"] {
        std::fs::create_dir_all(home.join(folder)).expect("made");
    }
    let texts = [("own/a", "own"), ("Downloads/a.3mf", "model"), ("Downloads/letter.txt", "private"), (".ssh/id_ed25519", "secret"), (".ssh/key.3mf", "secret"), (".chosen/b.3mf", "chosen")];
    texts.iter().for_each(|(name, text)| std::fs::write(home.join(name), text).expect("written"));
    std::os::unix::fs::symlink(home.join(".ssh/id_ed25519"), home.join("Downloads/link.3mf")).expect("linked");
    std::env::set_current_dir(&base).expect("entered");
    let _sockets = ["screen.sock", "bus.sock"].map(|name| UnixListener::bind(name).expect("bound"));
    let outside = home.clone();
    std::thread::spawn(move || another_program(outside));
    let program = std::env::current_exe().expect("this test");
    let status = Command::new(program).arg("inside").arg(&base).env("HOME", &home).env("XDG_CACHE_HOME", home.join("cache")).status();
    let target = base.join("target");
    let (mut child, link) = start_alone("downloading").expect("started");
    link.send(&base, &[std::fs::File::create(&target).expect("made").as_fd()]).expect("sent");
    let is_told = link.receive::<bool>().is_ok_and(|told| told.is_some());
    let is_confined = child.wait().is_ok_and(|status| status.success()) && is_told && std::fs::read(&target).is_ok_and(|bytes| bytes == b"downloaded");
    let (mut child, link) = start_alone("closed").expect("started");
    link.send(&base, &[std::fs::File::create(&target).expect("made").as_fd()]).expect("sent");
    let is_told = link.receive::<bool>().is_ok_and(|told| told.is_some());
    let is_closed = child.wait().is_ok_and(|status| status.success()) && is_told && std::fs::read(&target).is_ok_and(|bytes| bytes == b"closed");
    let left = std::fs::read_dir(home.join("Downloads")).expect("listed").count();
    let has_work = || std::fs::read_dir(home.join("cache/3dy-helper")).is_ok_and(|left| left.count() > 0);
    let is_clean = (0..100).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(20));
        !has_work()
    });
    std::fs::remove_dir_all(&base).expect("removed");
    let is_good = status.is_ok_and(|status| status.success()) && is_confined && is_closed && left == 4 && is_clean;
    println!("test the_sandbox_holds_and_the_helper_works ... {}", if is_good { "ok" } else { "FAILED" });
    if is_good { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
