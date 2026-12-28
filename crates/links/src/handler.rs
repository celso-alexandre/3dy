#![cfg_attr(windows, allow(dead_code))]

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::text::{fill, text};

pub const SCHEMES: [&str; 2] = ["bambustudio", "bambustudioopen"];
pub const DESKTOP_FILE: &str = "io.github.celso_alexandre.threedy.links.desktop";
const FLATPAK_ENTRIES: &str = "/var/lib/flatpak/exports/share";
const SECTION: &str = "[Default Applications]";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Off,
    On,
    Overruled(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HandlerProblem {
    NotInstalled,
    Disk(String),
    Overruled(String),
}

impl HandlerProblem {
    pub fn message(&self) -> String {
        match self {
            Self::NotInstalled => text("handler.not_installed"),
            Self::Disk(_) => text("handler.disk"),
            Self::Overruled(name) => fill("handler.overruled", &[("name", name)]),
        }
    }
}

impl From<io::Error> for HandlerProblem {
    fn from(error: io::Error) -> Self {
        Self::Disk(error.to_string())
    }
}

#[derive(Clone, Debug)]
pub struct Handler {
    config: PathBuf,
    data: Vec<PathBuf>,
}

impl Handler {
    pub fn standard() -> Option<Self> {
        let absolute = |name: &str| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        let home = absolute("HOME")?;
        let system = std::env::var_os("XDG_DATA_DIRS")
            .filter(|folders| !folders.is_empty())
            .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        let own = absolute("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
        Some(Self {
            config: absolute("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")),
            data: std::iter::once(own)
                .chain(std::env::split_paths(&system))
                .chain([PathBuf::from(FLATPAK_ENTRIES)])
                .collect(),
        })
    }

    fn list(&self) -> PathBuf {
        let path = self.config.join("mimeapps.list");
        fs::canonicalize(&path).unwrap_or(path)
    }

    fn memory(&self) -> PathBuf {
        self.config.join("3dy-helper/links.tsv")
    }

    pub fn status(&self) -> Status {
        let list = fs::read_to_string(self.list()).unwrap_or_default();
        if entry(&list, SCHEMES[0]).is_none_or(|value| !is_ours(value)) {
            return Status::Off;
        }
        match self.asked() {
            Some(name) if name != DESKTOP_FILE => Status::Overruled(name),
            _ => Status::On,
        }
    }

    pub fn turn_on(&self) -> Result<(), HandlerProblem> {
        if !self
            .data
            .iter()
            .any(|folder| folder.join("applications").join(DESKTOP_FILE).is_file())
        {
            return Err(HandlerProblem::NotInstalled);
        }
        let list = read(&self.list())?;
        let remembered = read(&self.memory())?;
        let mut memory = String::new();
        let mut changed = list.clone();
        for scheme in SCHEMES {
            let previous = match entry(&list, scheme) {
                Some(value) if is_ours(value) => recall(&remembered, scheme).unwrap_or_default(),
                value => value.unwrap_or_default(),
            };
            memory.push_str(&format!("{scheme}\t{previous}\n"));
            changed = with_entry(&changed, scheme, Some(DESKTOP_FILE));
        }
        write(&self.memory(), &memory)?;
        write(&self.list(), &changed)?;
        match self.status() {
            Status::Overruled(name) => Err(HandlerProblem::Overruled(name)),
            _ => Ok(()),
        }
    }

    pub fn turn_off(&self) -> Result<(), HandlerProblem> {
        let list = read(&self.list())?;
        let remembered = read(&self.memory())?;
        let mut changed = list.clone();
        for scheme in SCHEMES {
            if entry(&list, scheme).is_some_and(is_ours) {
                changed = with_entry(
                    &changed,
                    scheme,
                    recall(&remembered, scheme).filter(|previous| !previous.is_empty()),
                );
            }
        }
        if changed != list {
            write(&self.list(), &changed)?;
        }
        match fs::remove_file(self.memory()) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    fn asked(&self) -> Option<String> {
        let data = std::env::join_paths(self.data.iter().skip(1)).ok()?;
        let output = Command::new("xdg-mime")
            .args([
                "query",
                "default",
                &format!("x-scheme-handler/{}", SCHEMES[0]),
            ])
            .env("XDG_CONFIG_HOME", &self.config)
            .env("XDG_DATA_HOME", self.data.first()?)
            .env("XDG_DATA_DIRS", data)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        let name = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        (output.status.success() && !name.is_empty()).then_some(name)
    }
}

fn is_ours(value: &str) -> bool {
    value
        .split(';')
        .next()
        .is_some_and(|first| first.trim() == DESKTOP_FILE)
}

fn read(path: &Path) -> io::Result<String> {
    match fs::read_to_string(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        text => text,
    }
}

fn write(path: &Path, text: &str) -> io::Result<()> {
    let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(folder)?;
    let partial = path.with_extension(format!("3dy-{}", std::process::id()));
    let written = fs::write(&partial, text)
        .and_then(|()| {
            fs::metadata(path).map_or(Ok(()), |known| {
                fs::set_permissions(&partial, known.permissions())
            })
        })
        .and_then(|()| fs::File::open(&partial)?.sync_all())
        .and_then(|()| fs::rename(&partial, path));
    if written.is_err() {
        let _ = fs::remove_file(&partial);
    }
    written
}

fn is_program_list(value: &str) -> bool {
    value.split(';').filter(|name| !name.is_empty()).all(|name| {
        name.ends_with(".desktop")
            && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-+".contains(&byte))
    })
}

fn recall<'a>(memory: &'a str, scheme: &str) -> Option<&'a str> {
    memory
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .find(|(known, _)| *known == scheme)
        .map(|(_, previous)| previous)
        .filter(|previous| is_program_list(previous))
}

fn is_entry(line: &str, scheme: &str) -> bool {
    line.split_once('=')
        .is_some_and(|(key, _)| key.trim().strip_prefix("x-scheme-handler/") == Some(scheme))
}

fn entry<'a>(list: &'a str, scheme: &str) -> Option<&'a str> {
    let mut is_inside = false;
    for line in list.lines() {
        if line.trim_start().starts_with('[') {
            is_inside = line.trim() == SECTION;
        } else if is_inside && is_entry(line, scheme) {
            return line.split_once('=').map(|(_, value)| value.trim());
        }
    }
    None
}

fn with_entry(list: &str, scheme: &str, value: Option<&str>) -> String {
    let new = value.map(|value| format!("x-scheme-handler/{scheme}={value}\n"));
    let mut changed = String::with_capacity(list.len() + 80);
    let (mut is_inside, mut is_written, mut after_header) = (false, false, None);
    for line in list.split_inclusive('\n') {
        if line.trim_start().starts_with('[') {
            is_inside = line.trim() == SECTION;
            changed.push_str(line);
            if is_inside && after_header.is_none() {
                if !line.ends_with('\n') {
                    changed.push('\n');
                }
                after_header = Some(changed.len());
            }
        } else if is_inside && is_entry(line, scheme) {
            if let Some(new) = new.as_ref().filter(|_| !is_written) {
                changed.push_str(new);
                is_written = true;
            }
        } else {
            changed.push_str(line);
        }
    }
    let Some(new) = new.filter(|_| !is_written) else {
        return changed;
    };
    match after_header {
        Some(at) => changed.insert_str(at, &new),
        None => {
            if !changed.is_empty() && !changed.ends_with('\n') {
                changed.push('\n');
            }
            changed.push_str(&format!("{SECTION}\n{new}"));
        }
    }
    changed
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::download::tests::Folder;

    fn handler(folder: &Folder, is_installed: bool) -> Handler {
        let handler = Handler {
            config: folder.0.join("config"),
            data: vec![folder.0.join("own"), folder.0.join("system")],
        };
        let applications = folder.0.join("system/applications");
        fs::create_dir_all(&applications).unwrap();
        fs::create_dir_all(&handler.config).unwrap();
        let entry = |name: &str| {
            format!(
                "[Desktop Entry]\nType=Application\nName={name}\nExec=/usr/bin/true %u\nMimeType=x-scheme-handler/bambustudio;\n"
            )
        };
        fs::write(applications.join("other.desktop"), entry("other")).unwrap();
        if is_installed {
            fs::write(
                applications.join(DESKTOP_FILE),
                entry("3dy").replace(
                    "MimeType=x-scheme-handler/bambustudio;\n",
                    "NoDisplay=true\n",
                ),
            )
            .unwrap();
        }
        handler
    }

    #[test]
    fn the_previous_program_comes_back() {
        for before in [
            "",
            "[Default Applications]\nmodel/3mf=other.desktop\n",
            "# mine\n[Added Associations]\nx-scheme-handler/bambustudio=a.desktop;\n\n[Default Applications]\nx-scheme-handler/http=b.desktop\nx-scheme-handler/bambustudio=other.desktop;\nx-scheme-handler/https=b.desktop\n\n[Removed Associations]\nx=y\n",
        ] {
            let folder = Folder::new();
            let handler = handler(&folder, true);
            if !before.is_empty() {
                fs::write(handler.list(), before).unwrap();
            }
            assert_eq!(handler.status(), Status::Off);
            handler.turn_on().unwrap();
            handler.turn_on().unwrap();
            assert_eq!(handler.status(), Status::On);
            let now = read(&handler.list()).unwrap();
            assert!(
                before
                    .lines()
                    .filter(|line| !line.contains("bambustudio=other"))
                    .all(|line| now.lines().any(|kept| kept == line)),
                "{now}"
            );
            handler.turn_off().unwrap();
            assert_eq!(handler.status(), Status::Off);
            let expected = if before.is_empty() {
                "[Default Applications]\n"
            } else {
                before
            };
            assert_eq!(read(&handler.list()).unwrap(), expected);
            assert!(!handler.memory().exists());
        }
    }

    #[test]
    fn a_choice_made_later_is_respected() {
        let folder = Folder::new();
        let handler = handler(&folder, true);
        handler.turn_on().unwrap();
        let chosen = with_entry(
            &read(&handler.list()).unwrap(),
            SCHEMES[0],
            Some("other.desktop"),
        );
        fs::write(handler.list(), &chosen).unwrap();
        assert_eq!(handler.status(), Status::Off);
        handler.turn_off().unwrap();
        assert_eq!(
            entry(&read(&handler.list()).unwrap(), SCHEMES[0]),
            Some("other.desktop")
        );
    }

    #[test]
    fn nothing_changes_when_not_installed_or_not_writable() {
        let folder = Folder::new();
        let missing = handler(&folder, false);
        assert_eq!(missing.turn_on(), Err(HandlerProblem::NotInstalled));
        assert!(!missing.list().exists() && !missing.memory().exists());
        let folder = Folder::new();
        let blocked = handler(&folder, true);
        fs::create_dir_all(blocked.config.join("mimeapps.list")).unwrap();
        assert!(matches!(blocked.turn_on(), Err(HandlerProblem::Disk(_))));
    }

    #[test]
    fn a_linked_list_stays_a_link() {
        let folder = Folder::new();
        let handler = handler(&folder, true);
        let real = folder.0.join("real.list");
        fs::write(&real, "[Default Applications]\n").unwrap();
        std::os::unix::fs::symlink(&real, handler.config.join("mimeapps.list")).unwrap();
        handler.turn_on().unwrap();
        assert!(
            fs::symlink_metadata(handler.config.join("mimeapps.list"))
                .unwrap()
                .is_symlink()
        );
        assert_eq!(entry(&read(&real).unwrap(), SCHEMES[0]), Some(DESKTOP_FILE));
    }
}
