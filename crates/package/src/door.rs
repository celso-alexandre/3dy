use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::OnceLock;

pub trait Door: Send + Sync {
    fn is_needed(&self, path: &Path) -> bool;
    fn open(&self, path: &Path) -> io::Result<File>;
    fn write(&self, path: &Path) -> io::Result<Box<dyn Replacing>>;
}

pub trait Replacing {
    fn file(&mut self) -> &mut File;
    fn replace(self: Box<Self>) -> io::Result<()>;
}

static DOOR: OnceLock<Box<dyn Door>> = OnceLock::new();

pub fn use_door(door: Box<dyn Door>) -> bool {
    DOOR.set(door).is_ok()
}

pub(crate) fn door(path: &Path) -> Option<&'static dyn Door> {
    DOOR.get().map(Box::as_ref).filter(|door| door.is_needed(path))
}

pub fn open(path: &Path) -> io::Result<File> {
    match door(path) {
        Some(door) => door.open(&slicer_guard::real_path(path)?),
        None => File::open(path),
    }
}

pub fn read(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    io::Read::read_to_end(&mut open(path)?, &mut bytes)?;
    Ok(bytes)
}
