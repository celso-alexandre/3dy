use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use crate::knowledge::plain;
use crate::text::say;

const LONGEST: usize = 120;

fn outside(key: &str) -> &'static str {
    static NAMES: LazyLock<HashMap<String, String>> = LazyLock::new(|| slicer_language::parse(include_str!("../text/outside.toml")));
    NAMES.get(key).map_or("", String::as_str)
}

#[derive(Clone, Debug, Default)]
pub struct Nicknames {
    own: Option<PathBuf>,
    shop: Option<(PathBuf, PathBuf)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Nickname {
    pub name: String,
    pub path: PathBuf,
}

fn words(text: &str) -> Vec<String> {
    let small = plain(&say!("nickname.small_words"));
    let text = plain(text);
    let words = text.split(|letter: char| !letter.is_alphanumeric()).filter(|word| !word.is_empty());
    let kept: Vec<String> = words.clone().filter(|word| small.split(' ').all(|small| small != *word)).map(str::to_owned).collect();
    if kept.is_empty() { words.map(str::to_owned).collect() } else { kept }
}

fn quoted(line: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut letters = line.chars().peekable();
    while letters.by_ref().any(|letter| letter == '\'') {
        let mut text = String::new();
        while let Some(letter) = letters.next() {
            if letter != '\'' {
                text.push(letter);
            } else if letters.next_if_eq(&'\'').is_some() {
                text.push('\'');
            } else {
                break;
            }
        }
        found.push(text);
    }
    found
}

fn clean(text: &str) -> String {
    text.chars().map(|letter| if letter.is_control() { ' ' } else { letter }).take(LONGEST).collect::<String>().trim().to_owned()
}

impl Nicknames {
    pub fn standard() -> Self {
        let folder = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|path| path.is_absolute());
        let home = folder("HOME");
        let data = folder("XDG_DATA_HOME").or_else(|| Some(home.clone()?.join(".local/share")));
        let own = data.map(|data| data.join("3dy/nicknames.tsv"));
        let shop = home.map(|home| (home.join(outside("nickname.shop_catalog")), home.join("Downloads")));
        Self { own, shop }
    }

    pub fn new(own: PathBuf, shop: Option<(PathBuf, PathBuf)>) -> Self {
        Self { own: Some(own), shop }
    }

    pub fn shop_catalog(&self) -> Option<&Path> {
        self.shop.as_ref().map(|(catalog, _)| catalog.as_path())
    }

    fn all(&self) -> Vec<Nickname> {
        let read = |path: &Path| std::fs::read(path).map(|bytes| String::from_utf8_lossy(&bytes).into_owned()).unwrap_or_default();
        let own = self.own.as_deref().map(read).unwrap_or_default();
        let own = own.lines().filter_map(|line| line.split_once('\t'));
        let mut found: Vec<Nickname> =
            own.map(|(name, path)| Nickname { name: name.to_owned(), path: PathBuf::from(path) }).collect();
        found.reverse();
        if let Some((catalog, files)) = &self.shop {
            let start = outside("nickname.shop_row");
            let text = read(catalog);
            for line in text.lines().filter(|line| line.starts_with(start)) {
                if let [_, name, path, ..] = &quoted(line)[..] {
                    found.push(Nickname { name: name.clone(), path: files.join(path) });
                }
            }
        }
        found
    }

    pub fn find(&self, text: &str) -> Option<Nickname> {
        let wanted = words(text);
        self.all().into_iter().find(|known| !wanted.is_empty() && words(&known.name) == wanted)
    }

    pub fn like(&self, text: &str) -> Vec<Nickname> {
        let wanted = words(text);
        let fits = |known: &Nickname| {
            let own = words(&known.name);
            !wanted.is_empty() && !own.is_empty() && (wanted.iter().all(|word| own.contains(word)) || own.iter().all(|word| wanted.contains(word)))
        };
        let mut found: Vec<Nickname> = Vec::new();
        for known in self.all().into_iter().filter(fits) {
            if found.iter().all(|other| other.path != known.path) {
                found.push(known);
            }
        }
        found
    }

    pub fn remember(&self, name: &str, path: &Path) -> io::Result<()> {
        let own = self.own.as_deref().ok_or(io::ErrorKind::NotFound)?;
        let name = clean(name);
        let shown = path.to_string_lossy();
        if words(&name).is_empty() || shown.contains(['\n', '\t', '\r']) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let wanted = words(&name);
        let before = match std::fs::read_to_string(own) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            text => text.unwrap_or_default(),
        };
        let kept = before.lines().filter(|line| line.split_once('\t').is_some_and(|(known, _)| words(known) != wanted));
        let mut text: String = kept.map(|line| format!("{line}\n")).collect();
        text.push_str(&format!("{name}\t{shown}\n"));
        std::fs::create_dir_all(own.parent().unwrap_or(Path::new(".")))?;
        let partial = own.with_extension(format!("partial-{}", std::process::id()));
        let written = std::fs::write(&partial, text)
            .and_then(|()| std::fs::File::open(&partial)?.sync_all())
            .and_then(|()| std::fs::rename(&partial, own));
        if written.is_err() {
            let _ = std::fs::remove_file(&partial);
        }
        written
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("nicknames-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).expect("a folder");
        folder
    }

    #[test]
    fn a_taught_name_is_found_however_it_is_written() {
        let folder = folder("own");
        let names = Nicknames::new(folder.join("deep/names.tsv"), None);
        assert_eq!(names.find("Ágata"), None);
        names.remember("Ágata azul", Path::new("/files/first.3mf")).expect("kept");
        names.remember("agata AZUL", Path::new("/files/second.3mf")).expect("kept");
        names.remember("bird", Path::new("/files/bird.3mf")).expect("kept");
        assert_eq!(names.find("ágata-azul").map(|known| known.path), Some(PathBuf::from("/files/second.3mf")));
        assert_eq!(names.like("agata").len(), 1);
        assert!(names.like("fish").is_empty());
        assert!(names.remember("--", Path::new("/files/bird.3mf")).is_err());
        std::fs::remove_dir_all(folder).expect("cleaned");
    }

    #[test]
    fn names_of_the_shop_are_read_and_own_ones_win() {
        let folder = folder("shop");
        let row = outside("nickname.shop_row");
        let catalog = folder.join("catalog.sql");
        std::fs::write(&catalog, format!("{row}'bird','Bird''s nest','toys/nest.3mf','','2026')\nother('x')\n{row}broken\n")).expect("written");
        let names = Nicknames::new(folder.join("names.tsv"), Some((catalog, PathBuf::from("/files"))));
        assert_eq!(names.find("bird s nest").map(|known| known.path), Some(PathBuf::from("/files/toys/nest.3mf")));
        names.remember("bird's nest", Path::new("/files/own.3mf")).expect("kept");
        assert_eq!(names.find("bird's nest").map(|known| known.path), Some(PathBuf::from("/files/own.3mf")));
        std::fs::remove_dir_all(folder).expect("cleaned");
    }
}
