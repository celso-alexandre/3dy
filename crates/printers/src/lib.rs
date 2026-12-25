mod approved;
mod book;
mod client;
mod driver;
mod feed;
mod ftps;
mod http;
mod job;
mod journal;
mod keeper;
mod kobra;
mod mapping;
mod mini;
mod model;
mod mqtt;
mod secret;
mod sockets;
mod text;
mod tls;
mod worker;

use std::fs::File;
use std::os::fd::OwnedFd;
use std::sync::Arc;

use slicer_guard::Link;

pub use approved::{Approved, NotApproved};
pub use book::{AddProblem, Added, Book, Printer};
pub use client::{Door, Following, Heard, add, follow, printers, remove, through};
pub use job::{file_name, is_ours, new_job};
pub use keeper::{Ask, GATE, Told, WORKER, serve};
pub use mapping::{is_same_material, propose};
pub use model::{
    Contact, Control, Deleted, Event, FileList, Followed, Identity, JobState, Kind, Load, Model, Order, Pair, PersonsClick, Phase, Ports, Reason, Roll, Seen, Setup, State,
    Stored, StoredFile, Wanted,
};
pub use secret::Secret;
pub use sockets::{Doors, Sockets, serve_gate};
pub use worker::run;

pub fn serve_worker(link: OwnedFd) -> Result<(), Box<dyn std::error::Error>> {
    let keeper = Link::from_file(link)?;
    let (setup, files) = keeper.receive::<Setup>()?.ok_or("the host said nothing")?;
    let mut files = files.into_iter();
    let (window, gate) = (Link::from_file(files.next().ok_or("no window")?)?, Link::from_file(files.next().ok_or("no gate")?)?);
    let (_, files) = keeper.receive::<bool>()?.ok_or("no journal")?;
    let journal = File::from(files.into_iter().next().ok_or("no journal")?);
    slicer_guard::enter_closed()?;
    run(&window, Arc::new(sockets::ThroughGate::new(gate)), setup, journal, &|identity| drop(keeper.send(identity, &[])))?;
    Ok(())
}
