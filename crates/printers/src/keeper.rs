use std::io;
use std::os::fd::AsFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use slicer_guard::Link;

use crate::book::{AddProblem, Added, Book, Printer};
use crate::model::{Identity, Reason};
use crate::sockets::Doors;

pub const GATE: &str = "gate";
pub const WORKER: &str = "printer";
const ENDING: Duration = Duration::from_secs(5);

#[derive(Debug, Serialize, Deserialize)]
pub enum Ask {
    List,
    Add(Added),
    Remove(String),
    Follow(String),
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Told {
    Printers(Vec<Printer>),
    Added(Result<String, AddProblem>),
    Removed(bool),
    Following,
    Refused(Reason),
}

fn start(program: &Path, role: &str) -> io::Result<(Child, Link)> {
    let (own, other) = Link::pair()?;
    let mut command = Command::new(program);
    command.arg(role).env_clear().current_dir("/").stdin(Stdio::from(other.into_file())).stdout(Stdio::null()).process_group(0);
    Ok((command.spawn()?, own))
}

fn end(mut child: Child) {
    let step = Duration::from_millis(50);
    for _ in 0..ENDING.as_millis() / step.as_millis() {
        if matches!(child.try_wait(), Ok(Some(_)) | Err(_)) {
            return;
        }
        std::thread::sleep(step);
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn follow(book: &Book, folder: &Path, program: &Path, id: &str, window: &Link) -> io::Result<Option<Reason>> {
    let Some(setup) = book.setup(id) else { return Ok(Some(Reason::NotListed)) };
    let journal = match book.journal(id) {
        Ok(Some(journal)) => journal,
        Ok(None) => return Ok(Some(Reason::InUse)),
        Err(_) => return Ok(Some(Reason::CannotRemember)),
    };
    let (for_worker, for_gate) = Link::pair()?;
    let (gate, gate_link) = start(program, GATE)?;
    gate_link.send(&Doors { address: setup.address, model: setup.model }, &[for_gate.as_fd()])?;
    drop(for_gate);
    let (worker, link) = start(program, WORKER)?;
    window.send(&Told::Following, &[])?;
    link.send(&setup, &[window.as_fd(), for_worker.as_fd()])?;
    link.send(&true, &[journal.as_fd()])?;
    drop(for_worker);
    while let Ok(Some((identity, _))) = link.receive::<Identity>() {
        let _ = Book::open(folder).and_then(|mut book| book.learn(id, identity));
    }
    end(worker);
    end(gate);
    drop(journal);
    Ok(None)
}

pub fn serve(ask: Ask, window: &Link, folder: &Path, program: &Path) -> io::Result<()> {
    let mut book = Book::open(folder)?;
    let told = match ask {
        Ask::List => Told::Printers(book.printers()),
        Ask::Add(added) => Told::Added(book.add(added)),
        Ask::Remove(id) => Told::Removed(book.remove(&id).is_ok()),
        Ask::Follow(id) => match follow(&book, folder, program, &id, window)? {
            None => return Ok(()),
            Some(reason) => Told::Refused(reason),
        },
    };
    window.send(&told, &[])
}
