use std::fs::File;
use std::io;
use std::path::Path;
#[cfg(unix)]
use std::process::{Command, Stdio};
use std::time::Duration;

use serde::{Deserialize, Serialize};
#[cfg(unix)]
use slicer_guard::OwnGroup;
use slicer_guard::{Alone, AsOwn, Link};

use crate::book::{AddProblem, Added, Book, Printer};
use crate::model::{Identity, Reason, Setup};
use crate::sockets::Doors;

pub const GATE: &str = "gate";
pub const WORKER: &str = "printer";
#[cfg(windows)]
const MOST_MEMORY: u64 = 256 << 20;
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

#[cfg(unix)]
fn start(program: &Path, role: &str) -> io::Result<(Alone, Link)> {
    let (own, other) = Link::pair()?;
    let mut command = Command::new(program);
    command.arg(role).env_clear().current_dir("/").stdin(Stdio::from(other.into_file())).stdout(Stdio::null()).own_group();
    Ok((command.spawn()?, own))
}

fn end(mut child: Alone) {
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

#[cfg(unix)]
fn talk(program: &Path, doors: &Doors, setup: &Setup, window: &Link, journal: &File, learn: &mut dyn FnMut(Identity)) -> io::Result<()> {
    let (for_worker, for_gate) = Link::pair()?;
    let (gate, gate_link) = start(program, GATE)?;
    gate_link.send(doors, &[for_gate.as_own()])?;
    drop(for_gate);
    let (worker, link) = start(program, WORKER)?;
    window.send(&Told::Following, &[])?;
    link.send(setup, &[window.as_own(), for_worker.as_own()])?;
    link.send(&true, &[journal.as_own()])?;
    drop(for_worker);
    while let Ok(Some((identity, _))) = link.receive::<Identity>() {
        learn(identity);
    }
    end(worker);
    end(gate);
    Ok(())
}

#[cfg(windows)]
fn talk(program: &Path, doors: &Doors, setup: &Setup, window: &Link, journal: &File, learn: &mut dyn FnMut(Identity)) -> io::Result<()> {
    let (worker, link) = slicer_guard::start_role(program, WORKER, slicer_guard::Reach::Nothing, MOST_MEMORY)?;
    let ((for_worker, gate), (as_window, other)) = (Link::pair()?, Link::pair()?);
    let (gate, other) = (gate.to(&worker), other.to(&worker));
    window.send(&Told::Following, &[])?;
    link.send(setup, &[as_window.as_own(), for_worker.as_own()])?;
    link.send(&true, &[journal.as_own()])?;
    drop((for_worker, as_window));
    std::thread::scope(|scope| {
        scope.spawn(|| {
            slicer_guard::bridge(window, &other);
            drop(other);
        });
        scope.spawn(move || crate::sockets::open_for(&gate, doors));
        while let Ok(Some((identity, _))) = link.receive::<Identity>() {
            learn(identity);
        }
        end(worker);
    });
    Ok(())
}

fn follow(book: &Book, folder: &Path, program: &Path, id: &str, window: &Link) -> io::Result<Option<Reason>> {
    let Some(setup) = book.setup(id) else { return Ok(Some(Reason::NotListed)) };
    let journal = match book.journal(id) {
        Ok(Some(journal)) => journal,
        Ok(None) => return Ok(Some(Reason::InUse)),
        Err(_) => return Ok(Some(Reason::CannotRemember)),
    };
    let doors = Doors { address: setup.address, model: setup.model };
    talk(program, &doors, &setup, window, &journal.file, &mut |identity| {
        let _ = Book::open(folder).and_then(|mut book| book.learn(id, identity));
    })?;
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
