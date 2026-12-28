use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const LONGEST_NAME: usize = 120;

fn is_invisible(letter: char) -> bool {
    letter.is_control()
        || matches!(letter, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

pub(crate) fn safe_name(raw: &str) -> Option<String> {
    let last = raw.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = last
        .chars()
        .filter(|letter| !is_invisible(*letter))
        .map(|letter| {
            if ":*?\"<>|".contains(letter) {
                '-'
            } else {
                letter
            }
        })
        .collect();
    let clean = clean.trim();
    let (stem, ending) = clean.split_at_checked(clean.len().checked_sub(4)?)?;
    if !ending.eq_ignore_ascii_case(".3mf") {
        return None;
    }
    let stem = stem.trim_start_matches(['.', ' ']).trim_end();
    let mut end = stem.len().min(LONGEST_NAME);
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    let stem = stem[..end].trim_end();
    Some(format!(
        "{}.3mf",
        if stem.is_empty() { "MakerWorld" } else { stem }
    ))
}

pub fn downloads_folder() -> Option<PathBuf> {
    let absolute = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    let home = absolute("HOME")?;
    let config = absolute("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
    let known = fs::read_to_string(config.join("user-dirs.dirs")).unwrap_or_default();
    Some(chosen_folder(&known, &home).unwrap_or_else(|| home.join("Downloads")))
}

fn chosen_folder(known: &str, home: &Path) -> Option<PathBuf> {
    let value = known
        .lines()
        .find_map(|line| line.trim().strip_prefix("XDG_DOWNLOAD_DIR="))?;
    let value = value.trim().strip_prefix('"')?.strip_suffix('"')?;
    let folder = match value.strip_prefix("$HOME") {
        Some(rest) => home.join(rest.trim_start_matches('/')),
        None => PathBuf::from(value),
    };
    (folder.is_absolute() && folder != home).then_some(folder)
}

pub struct Partial {
    pub path: PathBuf,
    pub file: File,
}

impl Drop for Partial {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

impl Partial {
    pub fn create(folder: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::OpenOptionsExt;
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        fs::create_dir_all(folder)?;
        loop {
            let path = folder.join(format!(
                ".3dy-{}-{}.partial",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let mut options = OpenOptions::new();
            options.read(true).write(true).create_new(true);
            #[cfg(unix)]
            options.mode(0o644);
            match options.open(&path) {
                Ok(file) => return Ok(Self { path, file }),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
    }

    pub fn keep(self, folder: &Path, name: &str) -> io::Result<PathBuf> {
        self.file.sync_all()?;
        let stem = name.strip_suffix(".3mf").unwrap_or(name);
        for number in 1..10_000 {
            let path = folder.join(if number == 1 {
                name.to_owned()
            } else {
                format!("{stem} ({number}).3mf")
            });
            match fs::hard_link(&self.path, &path) {
                Ok(()) => return Ok(path),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    if is_same(&self.path, &path).unwrap_or(false) {
                        return Ok(path);
                    }
                }
                Err(_) => {
                    let mut target =
                        match OpenOptions::new().write(true).create_new(true).open(&path) {
                            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                            target => target?,
                        };
                    let copied = File::open(&self.path)
                        .and_then(|mut source| io::copy(&mut source, &mut target))
                        .and_then(|_| target.sync_all());
                    if copied.is_err() {
                        let _ = fs::remove_file(&path);
                    }
                    return copied.map(|()| path);
                }
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }
}

fn is_same(first: &Path, second: &Path) -> io::Result<bool> {
    let found = fs::symlink_metadata(second)?;
    if !found.is_file() || found.len() != fs::metadata(first)?.len() {
        return Ok(false);
    }
    let (mut first, mut second) = (File::open(first)?, File::open(second)?);
    let (mut left, mut right) = (vec![0; 1 << 16], vec![0; 1 << 16]);
    loop {
        let count = first.read(&mut left)?;
        if count == 0 {
            return Ok(true);
        }
        second.read_exact(&mut right[..count])?;
        if left[..count] != right[..count] {
            return Ok(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_leave_the_folder_or_hide() {
        for (raw, safe) in [
            ("Vaso.3mf", "Vaso.3mf"),
            ("../../.bashrc.3mf", "bashrc.3mf"),
            ("a/b\\c.3MF", "c.3mf"),
            (".3mf", "MakerWorld.3mf"),
            ("  .hidden .3mf", "hidden.3mf"),
            ("a:b*?.3mf", "a-b--.3mf"),
            ("invoice\u{202e}fdp.3mf", "invoicefdp.3mf"),
            ("Coração 🦊.3mf", "Coração 🦊.3mf"),
        ] {
            assert_eq!(safe_name(raw).as_deref(), Some(safe), "{raw}");
        }
        for wrong in ["", "a", "a.zip", "a.3mf.exe", "3mf"] {
            assert_eq!(safe_name(wrong), None, "{wrong}");
        }
        let long = safe_name(&format!("{}.3mf", "ç".repeat(300))).unwrap();
        assert!(long.len() <= LONGEST_NAME + 4 && long.ends_with("ç.3mf"));
    }

    #[cfg(unix)]
    #[test]
    fn the_folder_comes_from_the_system() {
        let home = Path::new("/home/a");
        assert_eq!(
            chosen_folder("# x\nXDG_DOWNLOAD_DIR=\"$HOME/Files\"\n", home),
            Some("/home/a/Files".into())
        );
        assert_eq!(
            chosen_folder("XDG_DOWNLOAD_DIR=\"/mnt/d\"", home),
            Some("/mnt/d".into())
        );
        for none in [
            "",
            "XDG_DOWNLOAD_DIR=\"$HOME/\"",
            "XDG_DOWNLOAD_DIR=\"relative\"",
            "XDG_DOWNLOAD_DIR=x",
        ] {
            assert_eq!(chosen_folder(none, home), None, "{none}");
        }
    }
}
