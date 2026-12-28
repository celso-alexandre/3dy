use std::io;
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;

use super::{Never, unsupported};
use crate::handles::{Borrowed, Owned};

#[derive(Debug)]
pub struct Link(Never);

impl Link {
    pub fn pair() -> io::Result<(Self, Self)> {
        unsupported()
    }

    pub fn from_file(_: Owned) -> io::Result<Self> {
        unsupported()
    }

    pub fn into_file(self) -> Owned {
        match self.0 {}
    }

    pub fn send(&self, _: &impl Serialize, _: &[Borrowed]) -> io::Result<()> {
        match self.0 {}
    }

    pub fn receive<T: DeserializeOwned>(&self) -> io::Result<Option<(T, Vec<Owned>)>> {
        match self.0 {}
    }

    pub fn is_ready(&self, _: Duration) -> io::Result<bool> {
        match self.0 {}
    }
}

impl std::os::fd::AsFd for Link {
    fn as_fd(&self) -> Borrowed<'_> {
        match self.0 {}
    }
}
