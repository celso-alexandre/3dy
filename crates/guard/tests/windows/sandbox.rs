use std::ffi::OsString;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use slicer_guard::{Access, Area, Link, Stamp, Watched, Watching, Work, details, helper, is_file, list, may_exist, run_inside};

const WINDOW: &str = "window";

struct Echo;

impl Work for Echo {
    fn support(&self) -> Result<(), String> {
        Err("a test".into())
    }

    fn slice(&self, details: Value, folder: &Path, link: &Link) {
        let input = std::fs::read(folder.join("plate.3mf")).expect("the plate");
        let made = folder.join("made.gcode");
        std::fs::write(&made, [&input[..], b" sliced"].concat()).expect("made");
        let made = std::fs::File::open(made).expect("opened");
        link.send(&json!({"got": details}), &[slicer_guard::AsOwn::as_own(&made)]).expect("told");
    }
}

fn read(mut file: std::fs::File) -> String {
    let mut text = String::new();
    file.read_to_string(&mut text).expect("read");
    text
}

fn folder() -> PathBuf {
    PathBuf::from(std::env::var_os("USERPROFILE").expect("a home")).join("3dy sandbox test")
}

fn window() {
    let (folder, own) = (folder(), PathBuf::from(std::env::var_os("OWN").expect("told")));
    let (model, secret) = (folder.join("a.3mf"), folder.join("secret.txt"));
    assert!(slicer_guard::is_inside());
    slicer_guard::start(&[]).expect("the helper answers");
    slicer_guard::enter(&[], false).expect("the lock holds");
    assert!(slicer_guard::start(&[]).is_err(), "only once");

    std::fs::write(own.join("own.txt"), "own").expect("its own folder is open");
    assert_eq!(std::fs::read_to_string(own.join("own.txt")).expect("read"), "own");
    std::fs::write(std::env::temp_dir().join("own.txt"), "own").expect("its own temporary folder is open");
    for path in [&model, &secret] {
        assert!(std::fs::read(path).is_err() && std::fs::write(path, "x").is_err() && std::fs::read_dir(&folder).is_err());
    }
    let port = std::env::var("PORT").expect("told").parse().expect("a port");
    assert!(TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(3)).is_err());
    assert!(Command::new("cmd.exe").args(["/c", "exit 0"]).status().is_err());

    let helper = helper().expect("a helper");
    assert_eq!(read(helper.open(&model).expect("a model may be opened")), "model");
    assert!(helper.open(&secret).is_err() && helper.write(&secret).is_err() && helper.write(&folder.join("a.gcode")).is_err());
    assert!(is_file(&model) && may_exist(&secret) && !may_exist(&folder.join("none.3mf")));
    assert!(may_exist(&folder.join(".hidden").join("there.3mf")) && !is_file(&folder.join(".hidden").join("there.3mf")), "what it may not see may exist");
    assert_eq!(details(&model).expect("known").size, 5);
    let mut names: Vec<String> = list(&folder).into_iter().map(|(name, _)| name).collect();
    names.sort();
    assert_eq!(names, ["a.3mf", "inner"]);

    let before = Stamp::of(&model).expect("a stamp");
    let watching = Watching::start().expect("watching");
    watching.follow(&[Watched { path: model.clone(), stamp: Some(before) }]).expect("followed");
    let mut dropped = helper.write(&model).expect("a model may be replaced");
    dropped.file.write_all(b"half").expect("written");
    drop(dropped);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(read(helper.open(&model).expect("still there")), "model");
    let mut writing = helper.write(&model).expect("a model may be replaced");
    writing.file.write_all(b"new model").expect("written");
    writing.replace().expect("replaced");
    assert_eq!(read(helper.open(&model).expect("opened")), "new model");
    assert_ne!(Stamp::of(&model), Some(before));

    let input = helper.open(&model).expect("opened");
    let link = helper.slice(json!({"quality": 2}), input).expect("asked");
    let (news, files) = link.receive::<Value>().expect("received").expect("an answer");
    assert_eq!(news, json!({"got": {"quality": 2}}));
    assert_eq!(read(files.into_iter().next().expect("a file").into()), "new model sliced");
    assert_eq!(helper.support(), Err("a test".into()));

    std::fs::write(own.join("change me"), "").expect("written");
    let changed = watching.next().expect("somebody else changed it");
    assert!(changed.path == model && changed.is_current());
    println!("inside: everything held");
}

pub fn alone(role: &str) {
    let link = Link::from_file(std::os::windows::io::AsHandle::as_handle(&std::io::stdin()).try_clone_to_owned().expect("a channel")).expect("a channel");
    let (port, files) = link.receive::<u16>().expect("received").expect("a value");
    let mut files = files.into_iter();
    let closed = slicer_guard::enter_closed();
    let mut stream = slicer_guard::into_stream(files.next().expect("a connection")).expect("a connection before any other use of the network");
    let can_connect = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(2)).is_ok();
    let can_look = std::fs::read_dir(folder()).is_ok() || std::fs::read(folder().join("a.3mf")).is_ok();
    stream.set_read_timeout(Some(Duration::from_secs(5))).expect("a limit");
    stream.write_all(b"hello printer").expect("spoken");
    let mut answer = [0; 5];
    stream.read_exact(&mut answer).expect("heard");
    let mut file = std::fs::File::from(files.next().expect("a file"));
    file.write_all(&answer).expect("written");
    drop((stream, file));
    link.send(&json!({"role": role, "is_closed": closed.is_ok(), "can_connect": can_connect, "can_look": can_look}), &[]).expect("told");
}

fn small_programs_get_only_what_they_need(folder: &Path) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let port = listener.local_addr().expect("known").port();
    let program = std::env::current_exe().expect("known");
    for (role, reach) in [("closed", slicer_guard::Reach::Nothing), ("internet", slicer_guard::Reach::Internet)] {
        let (mut child, link) = slicer_guard::start_role(&program, role, reach, 256 << 20).expect("started");
        let stream = TcpStream::connect(("127.0.0.1", port)).expect("connected");
        let (mut printer, _) = listener.accept().expect("accepted");
        let made = folder.join(format!("{role}.txt"));
        let file = std::fs::File::create(&made).expect("made");
        link.send(&port, &[slicer_guard::of_stream(&stream).expect("a connection"), slicer_guard::AsOwn::as_own(&file)]).expect("sent");
        drop((stream, file));
        let mut heard = [0; 13];
        printer.read_exact(&mut heard).expect("heard through a connection it was given");
        printer.write_all(b"ready").expect("answered");
        let (told, _) = link.receive::<Value>().expect("received").expect("an answer");
        assert_eq!(told, json!({"role": role, "is_closed": reach == slicer_guard::Reach::Nothing, "can_connect": false, "can_look": false}));
        assert_eq!((&heard, std::fs::read(&made).expect("written")), (b"hello printer", b"ready".to_vec()));
        assert_eq!(child.wait().expect("ended"), 0);
        std::fs::remove_file(made).expect("removed");
    }
    assert!(slicer_guard::forget_containers(&["closed", "internet"]), "the containers of the test stay");
}

pub fn main() {
    slicer_guard::use_folders_of_this_system();
    match std::env::args().nth(1).as_deref() {
        Some(WINDOW) => return window(),
        Some(role @ ("closed" | "internet")) => return alone(role),
        _ => {}
    }
    let folder = folder();
    let own = PathBuf::from(std::env::var_os("LOCALAPPDATA").expect("a folder")).join("3dy-sandbox-test");
    for path in [&folder, &own] {
        let _ = std::fs::remove_dir_all(path);
        std::fs::create_dir_all(path).expect("made");
    }
    for inner in ["inner", ".hidden"] {
        std::fs::create_dir(folder.join(inner)).expect("made");
    }
    std::fs::write(folder.join(".hidden").join("there.3mf"), "hidden").expect("written");
    std::fs::write(folder.join("a.3mf"), "model").expect("written");
    std::fs::write(folder.join("secret.txt"), "secret").expect("written");
    small_programs_get_only_what_they_need(&folder);
    println!("small programs: everything held");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let port = listener.local_addr().expect("known").port().to_string();
    let (model, wish) = (folder.join("a.3mf"), own.join("change me"));
    let mut whole = b"changed by another program".to_vec();
    whole.extend(b"PK\x05\x06");
    whole.extend([0; 18]);
    std::thread::spawn(move || {
        let start = Instant::now();
        while !wish.exists() && start.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(50));
        }
        std::fs::write(model, whole).expect("changed");
    });
    let told = [("OWN", own.to_string_lossy().into_owned()), ("PORT", port)];
    let areas = [Area { path: own.clone(), access: Access::Write }];
    let code = run_inside(&[OsString::from(WINDOW)], &told, &areas, Box::new(Echo)).expect("started");
    assert_eq!(code, 0, "the window failed");
    assert_eq!(std::fs::read(folder.join("secret.txt")).expect("read"), b"secret");
    let left = std::fs::read_dir(&folder).expect("listed").flatten().filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp")).count();
    assert_eq!(left, 0, "a half file was left");
    for path in [folder, own] {
        std::fs::remove_dir_all(path).expect("removed");
    }
    println!("test the_lock_holds_and_the_helper_works ... ok");
}
