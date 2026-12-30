#![deny(unsafe_code)]

mod common;
mod handles;
mod look;
mod portable;
mod stamp;

#[cfg(target_os = "linux")]
mod files;
#[cfg(any(target_os = "linux", windows))]
mod helper;
#[cfg(target_os = "linux")]
mod browsing;
#[cfg(target_os = "linux")]
mod kernel;
#[cfg(target_os = "linux")]
mod outside;
#[cfg(target_os = "linux")]
mod sandbox;
#[cfg(any(target_os = "linux", windows))]
mod watching;
#[cfg(target_os = "linux")]
mod wire;

#[cfg(not(target_os = "linux"))]
mod elsewhere;
#[cfg(windows)]
use elsewhere::{self as outside, files};

pub use common::{Access, Appearance, Area, Chosen, Handed, Notified, SandboxError, Work};
pub use handles::{AsOwn, Borrowed, Owned, into_stream, of_stream};
pub use look::{Details, details, is_file, is_folder, list, may_exist};
pub use portable::{NoLinks, OnlyForMe, OwnGroup, flush, flush_folder, free_space, is_running, memory_file, real_path};

pub use stamp::{MOST_WATCHED, Stamp, Watched};

#[cfg(any(target_os = "linux", windows))]
pub use {
    helper::{Helper, Replacement, helper},
    watching::Watching,
};

#[cfg(target_os = "linux")]
pub use {
    helper::{serve, start, start_alone},
    kernel::local_time,
    outside::{choose_open, choose_save, follow_appearance, hand_to_program, installed_program, notify, open_page, open_page_of, open_program, raise_window, reopen, stays_when_closed},
    sandbox::{enter, enter_closed, enter_for_downloads, enter_for_ports},
    wire::Link,
};

#[cfg(not(target_os = "linux"))]
pub use elsewhere::{
    Group, Link, Official, choose_open, choose_save, enter, enter_closed, enter_for_downloads, enter_for_ports, follow_appearance, free_memory, hand_to_program, installed_program,
    language, local_time, notify, official, room_on_screen, open_page, open_page_of, open_program, raise_window, reopen, serve, start, start_alone, stays_when_closed, use_folders_of_this_system,
};

#[cfg(windows)]
pub use elsewhere::{Alone, Reach, bridge, forget_containers, is_inside, run_inside, settings, start_role};

#[cfg(not(windows))]
pub type Alone = std::process::Child;

#[cfg(target_os = "macos")]
pub use elsewhere::{Helper, Replacement, Watching, helper};
