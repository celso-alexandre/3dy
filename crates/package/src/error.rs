use std::{fmt, io};

#[derive(Debug)]
pub enum PackageError {
    Io(io::Error),
    NotAnArchive,
    Damaged(&'static str),
    Unsupported(&'static str),
    LimitExceeded {
        limit: &'static str,
        found: u64,
        allowed: u64,
    },
    UnsafeName(String),
    MissingEntry(String),
    DamagedEntry {
        entry: String,
        reason: String,
    },
    UnsupportedEntry {
        entry: String,
        reason: &'static str,
    },
}

impl fmt::Display for PackageError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "{error}"),
            Self::NotAnArchive => {
                write!(formatter, "the file is not a 3mf package or is truncated")
            }
            Self::Damaged(reason) => write!(formatter, "the package is damaged: {reason}"),
            Self::Unsupported(reason) => {
                write!(formatter, "the package is not supported: {reason}")
            }
            Self::LimitExceeded {
                limit,
                found,
                allowed,
            } => {
                write!(
                    formatter,
                    "the package exceeds the limit for {limit}: {found}, allowed {allowed}"
                )
            }
            Self::UnsafeName(name) => write!(
                formatter,
                "the package contains an unsafe entry name: {name:?}"
            ),
            Self::MissingEntry(entry) => write!(formatter, "the package has no entry {entry:?}"),
            Self::DamagedEntry { entry, reason } => {
                write!(formatter, "entry {entry:?} is damaged: {reason}")
            }
            Self::UnsupportedEntry { entry, reason } => {
                write!(formatter, "entry {entry:?} is not supported: {reason}")
            }
        }
    }
}

impl std::error::Error for PackageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for PackageError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}
