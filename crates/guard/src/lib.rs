#![deny(unsafe_code)]

mod common;
mod handles;
mod portable;

#[cfg(target_os = "linux")]
mod files;
#[cfg(target_os = "linux")]
mod helper;
#[cfg(target_os = "linux")]
mod kernel;
#[cfg(target_os = "linux")]
mod outside;
#[cfg(target_os = "linux")]
mod sandbox;
#[cfg(target_os = "linux")]
mod watching;
#[cfg(target_os = "linux")]
mod wire;

#[cfg(not(target_os = "linux"))]
mod elsewhere;

pub use common::{Access, Appearance, Area, Chosen, Handed, Notified, SandboxError, Work};
pub use handles::{AsOwn, Borrowed, Owned, into_stream, of_stream};
pub use portable::{NoLinks, OnlyForMe, OwnGroup, flush, flush_folder, free_space, is_running, memory_file, real_path};

#[cfg(target_os = "linux")]
pub use {
    helper::{Helper, Replacement, helper, serve, start, start_alone},
    kernel::local_time,
    outside::{choose_open, choose_save, follow_appearance, hand_to_program, installed_program, notify, open_page, open_page_of, open_program, reopen},
    sandbox::{enter, enter_closed, enter_for_downloads, enter_for_ports},
    watching::{MOST_WATCHED, Stamp, Watched, Watching},
    wire::Link,
};

#[cfg(not(target_os = "linux"))]
pub use elsewhere::{
    Group, Helper, Link, MOST_WATCHED, Official, Replacement, Stamp, Watched, Watching, choose_open, choose_save, enter, enter_closed, enter_for_downloads, enter_for_ports,
    follow_appearance, free_memory, hand_to_program, helper, installed_program, local_time, notify, official, open_page, open_page_of, open_program, reopen, serve, start, start_alone, use_folders_of_this_system,
};
