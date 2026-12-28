use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use crate::answer::Answer;
use crate::nicknames::{Nickname, Nicknames};
use crate::text::fail;

const MOST_VISITED: usize = 50_000;
const DEEPEST: usize = 8;

#[derive(Clone, Debug, Default)]
pub struct Folders {
    folders: Vec<PathBuf>,
    pub nicknames: Nicknames,
}

#[derive(Clone, Debug)]
pub struct FoundFile {
    pub path: PathBuf,
    pub changed: SystemTime,
    pub bytes: u64,
}

pub fn is_project(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("3mf"))
}

pub fn is_picture(text: &str) -> bool {
    let ending = Path::new(text).extension().map(|ending| ending.to_ascii_lowercase());
    ending.is_some_and(|ending| ["png", "jpg", "jpeg"].iter().any(|known| ending == *known))
}

pub fn is_openable(path: &Path) -> bool {
    is_project(path) || slicer_import::Kind::of(path).is_some()
}

fn is_hidden(name: &OsStr) -> bool {
    name.as_encoded_bytes().starts_with(b".")
}

pub fn shown(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

impl Folders {
    pub fn new(folders: impl IntoIterator<Item = PathBuf>) -> Self {
        let mut allowed = Self::default();
        folders.into_iter().for_each(|folder| allowed.allow(&folder));
        allowed
    }

    pub fn with_nicknames(mut self, nicknames: Nicknames) -> Self {
        self.nicknames = nicknames;
        self
    }

    pub fn nicknamed(&self, text: &str) -> Vec<Nickname> {
        let real = |known: Nickname| Some(Nickname { path: slicer_guard::real_path(&known.path).ok()?, ..known });
        let is_open_to_us = |known: &Nickname| self.is_allowed(&known.path) && is_project(&known.path) && known.path.is_file();
        self.nicknames.like(text).into_iter().filter_map(real).filter(is_open_to_us).collect()
    }

    pub fn allow(&mut self, folder: &Path) {
        if let Ok(folder) = slicer_guard::real_path(&folder) {
            self.allow_real(folder);
        }
    }

    pub fn allow_real(&mut self, folder: PathBuf) {
        if folder.parent().is_some() && !self.folders.contains(&folder) {
            self.folders.push(folder);
        }
    }

    pub fn listed(&self) -> Vec<String> {
        self.folders.iter().map(|folder| folder.to_string_lossy().into_owned()).collect()
    }

    fn is_allowed(&self, real: &Path) -> bool {
        self.folders.iter().any(|folder| {
            real.strip_prefix(folder).is_ok_and(|rest| {
                rest.components().all(|part| matches!(part, Component::Normal(name) if !is_hidden(name)))
            })
        })
    }

    fn refused(&self) -> Answer {
        fail!("outside_folder").with("allowed_folders", self.listed())
    }

    pub fn picture(&self, text: &str) -> Result<PathBuf, Answer> {
        let path = expand(text);
        let places = if path.is_absolute() { vec![path] } else { self.folders.iter().map(|folder| folder.join(&path)).collect() };
        let real = places.iter().find_map(|place| slicer_guard::real_path(&place).ok()).ok_or_else(|| self.missing(text))?;
        if self.is_allowed(&real) && real.is_file() { Ok(real) } else { Err(self.refused()) }
    }

    pub fn reading(&self, text: &str) -> Result<PathBuf, Answer> {
        let path = expand(text);
        if path.is_absolute() {
            let real = slicer_guard::real_path(&path).map_err(|_| self.missing(text))?;
            return if !self.is_allowed(&real) {
                Err(self.refused())
            } else if is_openable(&real) && real.is_file() {
                Ok(real)
            } else {
                Err(fail!("wrong_file_kind"))
            };
        }
        if let Some(known) = self.nicknames.find(text)
            && let Ok(real) = slicer_guard::real_path(&known.path)
            && self.is_allowed(&real)
            && is_project(&real)
            && real.is_file()
        {
            return Ok(real);
        }
        let wanted = shown(&path).to_lowercase();
        let ending = path.to_string_lossy().into_owned();
        let matching = |file: &FoundFile| {
            let name = shown(&file.path).to_lowercase();
            name == wanted || name.strip_suffix(".3mf") == Some(&wanted)
        };
        let mut found: Vec<FoundFile> = self.search(&wanted).into_iter().filter(matching).collect();
        if found.len() > 1 && found.iter().any(|file| file.path.ends_with(&ending)) {
            found.retain(|file| file.path.ends_with(&ending));
        }
        match &found[..] {
            [] => Err(self.missing(text)),
            [file] => Ok(file.path.clone()),
            several => {
                let paths: Vec<String> =
                    several.iter().take(10).map(|file| file.path.to_string_lossy().into_owned()).collect();
                Err(fail!("several_files", count = several.len()).with("files", paths))
            }
        }
    }

    pub fn sliced(&self, text: &str) -> Result<PathBuf, Answer> {
        let path = expand(text);
        let places = std::iter::once(path.clone()).chain(self.folders.iter().map(|folder| folder.join(&path)));
        let Some(real) = places.filter(|place| place.is_absolute()).find_map(|place| slicer_guard::real_path(&place).ok()) else {
            return self.reading(text);
        };
        let is_gcode = real.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("gcode"));
        if !self.is_allowed(&real) {
            Err(self.refused())
        } else if real.is_file() && (is_gcode || is_project(&real)) {
            Ok(real)
        } else {
            Err(fail!("wrong_file_kind"))
        }
    }

    fn missing(&self, text: &str) -> Answer {
        let wanted = shown(&expand(text)).to_lowercase();
        let stem = wanted.strip_suffix(".3mf").unwrap_or(&wanted);
        let word = stem.split_whitespace().max_by_key(|word| word.len()).unwrap_or(stem);
        let mut similar: Vec<String> = self.nicknamed(stem).iter().take(3).map(|known| shown(&known.path)).collect();
        similar.extend(self.search(word).iter().take(5).map(|file| shown(&file.path)));
        fail!("not_found.file").with("similar", similar)
    }

    pub fn writing(&self, text: &str, beside: Option<&Path>) -> Result<PathBuf, Answer> {
        let mut path = expand(text);
        if path.is_relative() {
            let base = beside.and_then(Path::parent).map(Path::to_path_buf).or_else(|| self.folders.first().cloned());
            path = base.ok_or_else(|| self.refused())?.join(path);
        }
        if path.extension().is_none() {
            path.set_extension("3mf");
        }
        if !is_project(&path) {
            return Err(fail!("wrong_file_kind"));
        }
        let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else { return Err(self.refused()) };
        let folder = slicer_guard::real_path(&folder).map_err(|_| fail!("not_found.folder"))?;
        let target = folder.join(name);
        let real = slicer_guard::real_path(&target).unwrap_or_else(|_| target.clone());
        if self.is_allowed(&real) && self.is_allowed(&target) { Ok(real) } else { Err(self.refused()) }
    }

    pub fn search(&self, query: &str) -> Vec<FoundFile> {
        let query = crate::knowledge::plain(query);
        let words: Vec<&str> = query.split_whitespace().collect();
        let mut found: Vec<FoundFile> = Vec::new();
        let mut waiting: Vec<(PathBuf, usize)> = self.folders.iter().map(|folder| (folder.clone(), 0)).collect();
        let mut visited = 0;
        while let Some((folder, depth)) = waiting.pop() {
            for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
                visited += 1;
                if visited > MOST_VISITED {
                    break;
                }
                let (name, Ok(kind)) = (entry.file_name(), entry.file_type()) else { continue };
                if is_hidden(&name) {
                    continue;
                }
                let path = entry.path();
                if kind.is_dir() && depth < DEEPEST {
                    waiting.push((path, depth + 1));
                } else if kind.is_file() && is_openable(&path) {
                    let name = crate::knowledge::plain(&name.to_string_lossy());
                    let Ok(details) = entry.metadata() else { continue };
                    if words.iter().all(|word| name.contains(word)) {
                        let changed = details.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                        found.push(FoundFile { path, changed, bytes: details.len() });
                    }
                }
            }
        }
        found.sort_by(|first, second| second.changed.cmp(&first.changed).then_with(|| first.path.cmp(&second.path)));
        found.dedup_by(|first, second| first.path == second.path);
        found
    }
}

fn expand(text: &str) -> PathBuf {
    match (text.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(text),
    }
}
