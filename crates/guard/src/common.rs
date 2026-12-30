use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Link;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Chosen {
    File(PathBuf),
    Cancelled,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Appearance {
    Dark(bool),
    Still(bool),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notified {
    pub program: String,
    pub icon: String,
    pub action: String,
    pub title: String,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Handed {
    Opening,
    Opened,
    Unconfirmed,
    Missing,
    AlreadyOpen,
    Failed { reason: String },
}

impl Handed {
    pub fn is_last(&self) -> bool {
        *self != Self::Opening
    }
}

pub trait Work: Send + Sync {
    fn support(&self) -> Result<(), String>;
    fn slice(&self, details: Value, folder: &Path, link: &Link);
    fn links(&self, _: Value, _: &Link) -> Option<PathBuf> {
        None
    }
    fn printers(&self, _: Value, _: &Link) {}
    fn can_make(&self, _: Value) -> Value {
        Value::Null
    }
    fn make(&self, _: Value, _: &Path, _: &Link) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    List,
    Read,
    Write,
    Device,
    Connect,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Area {
    pub path: PathBuf,
    pub access: Access,
}

#[derive(Debug)]
pub enum SandboxError {
    OldKernel(i64, i64),
    NotAlone,
    Kernel(io::Error),
    Leaks(&'static str),
}

impl fmt::Display for SandboxError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OldKernel(version, least) => write!(formatter, "the kernel's Landlock is version {version}, at least {least} is needed"),
            Self::NotAlone => formatter.write_str("another thread is already running"),
            Self::Kernel(error) => write!(formatter, "the kernel refused the sandbox: {error}"),
            Self::Leaks(what) => write!(formatter, "the sandbox does not hold: {what}"),
        }
    }
}

impl std::error::Error for SandboxError {}

impl From<io::Error> for SandboxError {
    fn from(error: io::Error) -> Self {
        Self::Kernel(error)
    }
}

pub(crate) fn page_of(identifier: &str) -> Option<&'static str> {
    match (identifier, cfg!(target_os = "linux")) {
        ("com.bambulab.BambuStudio", true) => Some("https://flathub.org/apps/com.bambulab.BambuStudio"),
        ("com.bambulab.BambuStudio", false) => Some("https://bambulab.com/en/download/studio"),
        ("com.anycubic.AnycubicSlicer", true) => Some("https://github.com/celso-alexandre/anycubic-slicer-next#readme"),
        ("com.anycubic.AnycubicSlicer", false) => Some("https://anycubic.com/slicerNextDownload"),
        _ => None,
    }
}
