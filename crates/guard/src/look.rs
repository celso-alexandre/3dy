use std::io;
use std::path::Path;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Details {
    pub is_file: bool,
    pub is_folder: bool,
    pub size: u64,
    pub changed: Option<SystemTime>,
}

impl From<std::fs::Metadata> for Details {
    fn from(found: std::fs::Metadata) -> Self {
        Self { is_file: found.is_file(), is_folder: found.is_dir(), size: found.len(), changed: found.modified().ok() }
    }
}

pub type Listed = (String, Details);

pub fn details(path: &Path) -> io::Result<Details> {
    let found = std::fs::metadata(path).map(Details::from);
    #[cfg(windows)]
    if let (Err(error), Some(helper)) = (&found, crate::helper())
        && error.kind() == io::ErrorKind::PermissionDenied
    {
        return helper.look(path);
    }
    found
}

pub fn is_file(path: &Path) -> bool {
    details(path).is_ok_and(|found| found.is_file)
}

pub fn is_folder(path: &Path) -> bool {
    details(path).is_ok_and(|found| found.is_folder)
}

pub fn may_exist(path: &Path) -> bool {
    !is_missing(&details(path))
}

fn is_missing(found: &io::Result<Details>) -> bool {
    matches!(found, Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory))
}

pub fn list(folder: &Path) -> Vec<Listed> {
    match list_here(folder) {
        #[cfg(windows)]
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => crate::helper().map(|helper| helper.list(folder)).unwrap_or_default(),
        found => found.unwrap_or_default(),
    }
}

pub(crate) fn list_here(folder: &Path) -> io::Result<Vec<Listed>> {
    let named = |entry: std::fs::DirEntry| Some((entry.file_name().into_string().ok()?, entry.metadata().ok()?.into()));
    Ok(std::fs::read_dir(folder)?.flatten().filter_map(named).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_cannot_be_seen_may_exist() {
        let folder = std::env::temp_dir().join(format!("3dy-look-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("inner")).expect("made");
        std::fs::write(folder.join("a.3mf"), "four").expect("written");
        assert!(is_file(&folder.join("a.3mf")) && may_exist(&folder.join("a.3mf")) && !is_folder(&folder.join("a.3mf")));
        assert!(is_folder(&folder) && !is_file(&folder) && !may_exist(&folder.join("b.3mf")) && !may_exist(&folder.join("none").join("b.3mf")));
        assert!(!is_missing(&Err(io::ErrorKind::PermissionDenied.into())) && !is_missing(&Err(io::ErrorKind::Other.into())));
        let mut names: Vec<(String, u64)> = list(&folder).into_iter().filter(|(_, found)| found.is_file).map(|(name, found)| (name, found.size)).collect();
        names.sort();
        assert_eq!(names, [("a.3mf".to_owned(), 4)]);
        assert!(list(&folder.join("none")).is_empty());
        std::fs::remove_dir_all(folder).expect("removed");
    }
}
