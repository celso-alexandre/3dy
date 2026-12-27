use std::process::Child;

use slicer_guard::Group;

pub(crate) struct Scope(Group);

pub(crate) fn available_memory() -> Option<u64> {
    slicer_guard::free_memory()
}

impl Scope {
    pub fn around(child: &Child, _: &str, memory: u64) -> Option<Self> {
        Group::of(child, memory).ok().map(Self)
    }

    pub fn peak_memory(&self) -> u64 {
        self.0.peak_memory()
    }

    pub fn exists(&self) -> bool {
        true
    }

    pub fn limit_memory(&self, _: u64) -> bool {
        true
    }

    pub fn quiet_down(&self) -> bool {
        false
    }

    pub fn is_quiet(&self) -> bool {
        false
    }

    pub fn speed_up(&self) -> bool {
        true
    }

    pub fn kills(&self) -> u64 {
        0
    }

    pub fn processor_seconds(&self) -> Option<f64> {
        self.0.processor_seconds()
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        self.0.kill();
    }
}

pub(crate) fn probe() -> Result<(), String> {
    probe_here()
}

pub(crate) fn probe_here() -> Result<(), String> {
    Err("this system cannot slice quietly yet".to_owned())
}
