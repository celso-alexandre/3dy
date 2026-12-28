use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Child;

use serde_json::Value;

use super::no_channel::Link;
use super::{Never, unsupported};
use crate::common::{Area, SandboxError};
use crate::stamp::Watched;

const ALLOWED: &str = "THREEDY_WITHOUT_PROTECTION";

pub struct Helper(Never);

pub struct Replacement {
    pub file: File,
    never: Never,
}

impl Replacement {
    pub fn replace(self) -> io::Result<()> {
        match self.never {}
    }
}

impl Helper {
    pub fn support(&self) -> Result<(), String> {
        match self.0 {}
    }

    pub fn slice(&self, _: Value, _: File) -> io::Result<Link> {
        match self.0 {}
    }

    pub fn links(&self, _: Value) -> io::Result<Link> {
        match self.0 {}
    }

    pub fn printers(&self, _: Value) -> io::Result<Link> {
        match self.0 {}
    }

    pub fn can_make(&self, _: Value) -> io::Result<Value> {
        match self.0 {}
    }

    pub fn make(&self, _: Value, _: File) -> io::Result<Link> {
        match self.0 {}
    }

    pub fn open(&self, _: &Path) -> io::Result<File> {
        match self.0 {}
    }

    pub fn write(&self, _: &Path) -> io::Result<Replacement> {
        match self.0 {}
    }
}

pub fn helper() -> Option<&'static Helper> {
    None
}

pub fn start(_: &[PathBuf]) -> io::Result<()> {
    if is_allowed() { Ok(()) } else { unsupported() }
}

fn is_allowed() -> bool {
    std::env::var(ALLOWED).is_ok_and(|value| value == "for tests only")
}

pub fn enter(_: &[Area], _: bool) -> Result<(), SandboxError> {
    if !is_allowed() {
        return Err(SandboxError::Leaks("this system has no sandbox for 3dy yet"));
    }
    eprintln!("WITHOUT PROTECTION: this build is for tests only, open no file that you do not trust");
    Ok(())
}

pub fn start_alone(_: &str) -> io::Result<(Child, Link)> {
    unsupported()
}

pub fn enter_closed() -> Result<(), SandboxError> {
    Err(SandboxError::Leaks("this system has no sandbox for 3dy yet"))
}

pub fn enter_for_downloads(_: u64) -> Result<(), SandboxError> {
    enter_closed()
}

#[derive(Debug)]
pub struct Watching(Never);

impl Watching {
    pub fn start() -> io::Result<Self> {
        unsupported()
    }

    pub fn follow(&self, _: &[Watched]) -> io::Result<()> {
        match self.0 {}
    }

    pub fn next(&self) -> Option<Watched> {
        match self.0 {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_does_not_start_without_protection_unless_told() {
        assert!(std::env::var_os(ALLOWED).is_some() || start(&[]).is_err() && enter(&[], false).is_err());
    }
}
