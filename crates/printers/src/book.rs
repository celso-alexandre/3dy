use std::fs::{DirBuilder, File, TryLockError};
use std::io::{self, Read, Write};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use slicer_guard::{NoLinks, OnlyForMe};

use crate::job;
use crate::model::{Identity, Model, Setup};
use crate::secret::Secret;
use crate::sockets::is_at_home;

const LARGEST: u64 = 256 << 10;
const MOST_PRINTERS: usize = 20;
const LONGEST_NAME: usize = 60;
const BOOK: &str = "printers.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    id: String,
    name: String,
    model: Model,
    address: Ipv4Addr,
    code: Option<Secret>,
    known: Option<Identity>,
    #[serde(default)]
    are_several_colors_proven: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Printer {
    pub id: String,
    pub name: String,
    pub model: Model,
    pub address: Ipv4Addr,
    pub device: Option<String>,
    pub are_several_colors_proven: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Added {
    pub name: String,
    pub model: Model,
    pub address: String,
    pub code: Option<Secret>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AddProblem {
    NotAnAddress,
    NotAtHome,
    NeedsCode,
    AlreadyAdded,
    TooMany,
    NotSaved,
}

impl AddProblem {
    pub fn words(self) -> String {
        crate::text::text(match self {
            Self::NotAnAddress => "address.not_an_address",
            Self::NotAtHome => "address.not_at_home",
            Self::NeedsCode => "address.needs_code",
            Self::AlreadyAdded => "address.already_added",
            Self::TooMany => "address.too_many",
            Self::NotSaved => "address.not_saved",
        })
    }
}

pub struct Book {
    folder: PathBuf,
    entries: Vec<Entry>,
}

fn private_file(path: &Path) -> io::Result<File> {
    File::options().read(true).write(true).create(true).truncate(false).only_for_me().no_links().open(path)
}

impl Book {
    pub fn open(folder: &Path) -> io::Result<Self> {
        DirBuilder::new().recursive(true).only_for_me().create(folder)?;
        let entries = match File::open(folder.join(BOOK)) {
            Ok(file) => {
                let mut text = String::new();
                file.take(LARGEST).read_to_string(&mut text)?;
                serde_json::from_str(&text).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error),
        };
        Ok(Self { folder: folder.to_path_buf(), entries })
    }

    pub fn standard_folder() -> Option<PathBuf> {
        let own = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|path| path.is_absolute());
        Some(own.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/share")))?.join("3dy-printers"))
    }

    fn save(&self) -> io::Result<()> {
        let next = self.folder.join(format!("{BOOK}.new"));
        let _ = std::fs::remove_file(&next);
        let mut file = File::options().write(true).create_new(true).only_for_me().open(&next)?;
        file.write_all(serde_json::to_string_pretty(&self.entries)?.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(next, self.folder.join(BOOK))
    }

    pub fn printers(&self) -> Vec<Printer> {
        let shown = |entry: &Entry| Printer {
            id: entry.id.clone(),
            name: entry.name.clone(),
            model: entry.model,
            address: entry.address,
            device: entry.known.as_ref().map(|known| known.device.clone()),
            are_several_colors_proven: entry.are_several_colors_proven,
        };
        self.entries.iter().map(shown).collect()
    }

    pub fn add(&mut self, added: Added) -> Result<String, AddProblem> {
        let address: Ipv4Addr = added.address.trim().parse().map_err(|_| AddProblem::NotAnAddress)?;
        if !is_at_home(address) {
            return Err(AddProblem::NotAtHome);
        }
        if added.model.needs_code() && added.code.is_none() {
            return Err(AddProblem::NeedsCode);
        }
        if self.entries.iter().any(|entry| entry.address == address) {
            return Err(AddProblem::AlreadyAdded);
        }
        if self.entries.len() >= MOST_PRINTERS {
            return Err(AddProblem::TooMany);
        }
        let id = job::new_job().map_err(|_| AddProblem::NotSaved)?;
        let name = added.name.chars().filter(|letter| !letter.is_control()).take(LONGEST_NAME).collect();
        let code = added.code.filter(|_| added.model.needs_code());
        self.entries.push(Entry { id: id.clone(), name, model: added.model, address, code, known: None, are_several_colors_proven: false });
        self.save().map_err(|_| {
            self.entries.pop();
            AddProblem::NotSaved
        })?;
        Ok(id)
    }

    pub fn remove(&mut self, id: &str) -> io::Result<()> {
        self.entries.retain(|entry| entry.id != id);
        self.save()
    }

    pub fn learn(&mut self, id: &str, identity: Identity) -> io::Result<()> {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id && entry.known.is_none()) {
            entry.known = Some(identity);
            self.save()?;
        }
        Ok(())
    }

    pub fn setup(&self, id: &str) -> Option<Setup> {
        let entry = self.entries.iter().find(|entry| entry.id == id)?;
        Some(Setup {
            printer: entry.id.clone(),
            model: entry.model,
            address: entry.address,
            code: entry.code.clone(),
            known: entry.known.clone(),
            are_several_colors_proven: entry.are_several_colors_proven,
        })
    }

    pub fn journal(&self, id: &str) -> io::Result<Option<Journal>> {
        if self.setup(id).is_none() {
            return Err(io::ErrorKind::NotFound.into());
        }
        let file = private_file(&self.folder.join(format!("starts-{id}.jsonl")))?;
        let turn = if cfg!(windows) { private_file(&self.folder.join(format!("starts-{id}.lock")))? } else { file.try_clone()? };
        match turn.try_lock() {
            Ok(()) => Ok(Some(Journal { file, _turn: turn })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error),
        }
    }
}

#[derive(Debug)]
pub struct Journal {
    pub file: File,
    _turn: File,
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn added(address: &str, model: Model, code: Option<&str>) -> Added {
        Added { name: "Kobra".to_owned(), model, address: address.to_owned(), code: code.and_then(Secret::new) }
    }

    #[test]
    fn only_home_addresses_are_kept_and_the_file_is_private() {
        let folder = std::env::temp_dir().join(format!("3dy-book-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let mut book = Book::open(&folder).expect("opened");
        for (address, wanted) in [("x", AddProblem::NotAnAddress), ("8.8.8.8", AddProblem::NotAtHome), ("127.0.0.1", AddProblem::NotAtHome), ("0.0.0.0", AddProblem::NotAtHome), ("printer.lan", AddProblem::NotAnAddress)] {
            assert_eq!(book.add(added(address, Model::KobraX, None)), Err(wanted), "{address}");
        }
        assert_eq!(book.add(added("192.168.0.9", Model::A1Mini, None)), Err(AddProblem::NeedsCode));
        let id = book.add(added("192.168.0.9", Model::A1Mini, Some("87654321"))).expect("added");
        assert_eq!(book.add(added(" 192.168.0.9 ", Model::KobraX, None)), Err(AddProblem::AlreadyAdded));
        let identity = |device: &str| Identity { device: device.to_owned(), certificate: "aa".to_owned() };
        book.learn(&id, identity("first")).expect("learned");
        book.learn(&id, identity("second")).expect("ignored");
        let again = Book::open(&folder).expect("opened");
        let setup = again.setup(&id).expect("a printer");
        assert_eq!((setup.known, setup.code.is_some()), (Some(identity("first")), true));
        assert!(!format!("{:?} {:?}", again.printers(), again.entries).contains("87654321"));
        #[cfg(unix)]
        for (name, wanted) in [("", 0o700), (BOOK, 0o600)] {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(folder.join(name)).expect("there").permissions().mode() & 0o777, wanted);
        }
        let held = again.journal(&id).expect("opened").expect("free");
        let given = held.file.try_clone().expect("given to the other program");
        (&given).write_all(b"started").expect("it may write while the printer is held");
        assert_eq!(std::fs::read_to_string(folder.join(format!("starts-{id}.jsonl"))).expect("and it may be read"), "started");
        drop(given);
        assert!(book.journal(&id).expect("opened").is_none());
        drop(held);
        assert!(book.journal(&id).expect("opened").is_some());
        std::fs::remove_dir_all(folder).expect("removed");
    }
}
