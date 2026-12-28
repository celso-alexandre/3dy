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

pub fn main() {
    slicer_guard::use_folders_of_this_system();
    if std::env::args().nth(1).as_deref() == Some(WINDOW) {
        return window();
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
