use std::path::{Path, PathBuf};

use slicer_guard::{Access, Area, Notified};
use slicer_mcp::Nicknames;
use slicer_package::door::{Door, Replacing};

use crate::text::text;

const DISKS: [&str; 4] = ["/mnt", "/media", "/run/media", "/srv"];
const TEST_FOLDER: &str = "THREEDY_TEST_FOLDER";

fn folder(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable).map(PathBuf::from).filter(|path| path.is_absolute())
}

fn own_folders() -> Vec<PathBuf> {
    let Some(home) = folder("HOME") else { return Vec::new() };
    let bases = [("XDG_CONFIG_HOME", ".config"), ("XDG_DATA_HOME", ".local/share"), ("XDG_CACHE_HOME", ".cache")];
    bases.map(|(variable, usual)| folder(variable).unwrap_or_else(|| home.join(usual)).join("3dy")).into()
}

pub fn graphics_cache() -> Option<PathBuf> {
    own_folders().pop().map(|cache| cache.join("graphics"))
}

fn visible_folders(home: &Path) -> Vec<PathBuf> {
    let home = &home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
    let entries = std::fs::read_dir(home).into_iter().flatten().flatten();
    let is_hidden = |entry: &std::fs::DirEntry| entry.file_name().as_encoded_bytes().starts_with(b".");
    let folders = entries.filter(|entry| !is_hidden(entry)).filter_map(|entry| entry.path().canonicalize().ok());
    let is_ordinary = |path: &PathBuf| {
        let inside = path.strip_prefix(home).unwrap_or(path);
        path.is_dir() && !home.starts_with(path) && !inside.components().any(|part| part.as_os_str().as_encoded_bytes().starts_with(b"."))
    };
    folders.filter(is_ordinary).chain(DISKS.map(PathBuf::from)).collect()
}

fn areas(is_test: bool) -> Vec<Area> {
    let area = |path: PathBuf, access| Area { path, access };
    let mut areas: Vec<Area> = own_folders().into_iter().map(|path| area(path, Access::Write)).collect();
    if let Some(home) = folder("HOME") {
        areas.extend(visible_folders(&home).into_iter().map(|path| area(path, Access::List)));
        let read = [".icons", ".local/share/icons", ".XCompose", ".config/user-dirs.dirs", ".local/share/flatpak/app"];
        areas.extend(read.map(|path| area(home.join(path), Access::Read)));
        areas.extend(slicer_profiles::updated_folders().into_iter().map(|path| area(path, Access::Read)));
    }
    let settings = folder("XDG_CONFIG_HOME").map(|folder| area(folder.join("user-dirs.dirs"), Access::Read));
    let catalog = Nicknames::standard().shop_catalog().map(|path| area(path.to_owned(), Access::Read));
    areas.extend([settings, catalog, folder("XAUTHORITY").map(|path| area(path, Access::Read))].into_iter().flatten());
    if let Some(runtime) = folder("XDG_RUNTIME_DIR") {
        areas.push(area(runtime.join("3dy"), Access::Write));
        areas.extend(std::env::var_os("WAYLAND_DISPLAY").map(|name| area(runtime.join(name), Access::Connect)));
    }
    areas.push(area("/tmp/.X11-unix".into(), Access::Connect));
    areas.extend(slicer_engine::Locks::prepared().into_iter().map(|path| area(path, Access::Write)));
    areas.extend(folder(TEST_FOLDER).filter(|_| is_test).map(|path| area(path, Access::Write)));
    areas
}

#[cfg(windows)]
fn inside_areas() -> Vec<Area> {
    let runtime = folder("XDG_RUNTIME_DIR").map(|runtime| Area { path: runtime, access: Access::Write });
    let own = own_folders().into_iter().map(|path| Area { path, access: Access::Write }).chain(runtime);
    own.chain(slicer_profiles::updated_folders().into_iter().map(|path| Area { path, access: Access::Read })).collect()
}

#[cfg(windows)]
pub fn run_inside(arguments: &[std::ffi::OsString]) -> std::process::ExitCode {
    let mut told = Vec::new();
    crate::mine::tell_first_start(|name, list| told.push((name, list)));
    let made = own_folders().iter().chain(&graphics_cache()).try_for_each(std::fs::create_dir_all);
    match made.and_then(|()| slicer_guard::run_inside(arguments, &told, &inside_areas(), Box::new(crate::courier::OutsideWork))) {
        Ok(code) => std::process::ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(error) => {
            eprintln!("{error}");
            tell_refusal();
            std::process::ExitCode::FAILURE
        }
    }
}

fn tell_refusal() {
    let words = |key| text(key).to_owned();
    let icon = crate::APPLICATION_ID.to_owned();
    let notified = Notified { program: words("app.title"), icon, action: String::new(), title: words("protection.title"), body: words("protection.body") };
    slicer_guard::notify(&notified);
}

struct OutsideFiles {
    own: Vec<PathBuf>,
}

struct Replacement(slicer_guard::Replacement);

impl Replacing for Replacement {
    fn file(&mut self) -> &mut std::fs::File {
        &mut self.0.file
    }

    fn replace(self: Box<Self>) -> std::io::Result<()> {
        self.0.replace()
    }
}

fn helper() -> std::io::Result<&'static slicer_guard::Helper> {
    slicer_guard::helper().ok_or_else(|| std::io::Error::other("there is no helper"))
}

impl Door for OutsideFiles {
    fn is_needed(&self, path: &Path) -> bool {
        std::path::absolute(path).is_ok_and(|path| !self.own.iter().any(|folder| path.starts_with(folder)))
    }

    fn open(&self, path: &Path) -> std::io::Result<std::fs::File> {
        helper()?.open(path)
    }

    fn write(&self, path: &Path) -> std::io::Result<Box<dyn Replacing>> {
        Ok(Box::new(Replacement(helper()?.write(path)?)))
    }
}

pub fn protect(files: &[PathBuf], is_test: bool) -> Result<(), Box<dyn std::error::Error>> {
    let result = enter(files, is_test);
    if result.is_err() {
        tell_refusal();
    }
    result
}

fn enter(files: &[PathBuf], is_test: bool) -> Result<(), Box<dyn std::error::Error>> {
    let own = own_folders();
    for folder in own.iter().chain(&graphics_cache()) {
        std::fs::create_dir_all(folder)?;
    }
    let mut known: Vec<PathBuf> = own.iter().filter_map(|folder| slicer_guard::real_path(folder).ok()).chain(own.iter().cloned()).collect();
    known.dedup();
    if slicer_guard::helper().is_none() {
        slicer_guard::start(files)?;
    }
    if cfg!(any(target_os = "linux", windows)) && !slicer_package::door::use_door(Box::new(OutsideFiles { own: known })) {
        return Err("the files were already open".into());
    }
    let is_old_desktop = std::env::var_os("WAYLAND_DISPLAY").is_none() && std::env::var_os("DISPLAY").is_some();
    slicer_guard::enter(&areas(is_test), is_old_desktop)?;
    Ok(())
}
