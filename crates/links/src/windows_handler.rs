use std::path::PathBuf;

use slicer_guard::settings::{keep, read, remove_key_without_keys_inside, remove_value};

use crate::handler::{HandlerProblem, SCHEMES, Status};

const CLASSES: &str = r"Software\Classes";
const CHOICES: &str = r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations";
const COMMAND: &str = r"shell\open\command";
const MARK: &str = "3dy";
const BEFORE: &str = "3dy before";
const PROTOCOL: &str = "URL Protocol";
const NAME: &str = "URL:3dy";

#[derive(Clone, Debug)]
pub struct Handler {
    classes: String,
    choices: String,
    program: PathBuf,
}

impl Handler {
    pub fn standard() -> Option<Self> {
        Some(Self { classes: CLASSES.into(), choices: CHOICES.into(), program: std::env::current_exe().ok()? })
    }

    fn key(&self, scheme: &str) -> String {
        format!(r"{}\{scheme}", self.classes)
    }

    fn command(&self) -> String {
        format!("\"{}\" \"%1\"", self.program.display())
    }

    fn chosen(&self, scheme: &str) -> Option<String> {
        read(&format!(r"{}\{scheme}\UserChoice", self.choices), "ProgId").filter(|name| name != scheme)
    }

    pub fn status(&self) -> Status {
        let key = self.key(SCHEMES[0]);
        if read(&key, MARK).is_none() || read(&format!(r"{key}\{COMMAND}"), "") != Some(self.command()) {
            return Status::Off;
        }
        self.chosen(SCHEMES[0]).map_or(Status::On, Status::Overruled)
    }

    pub fn turn_on(&self) -> Result<(), HandlerProblem> {
        for scheme in SCHEMES {
            let key = self.key(scheme);
            let place = format!(r"{key}\{COMMAND}");
            if read(&key, MARK).is_none() {
                keep(&key, BEFORE, &read(&place, "").unwrap_or_default())?;
                keep(&key, MARK, "1")?;
            }
            if read(&key, "").is_none() {
                keep(&key, "", NAME)?;
            }
            keep(&key, PROTOCOL, "")?;
            keep(&place, "", &self.command())?;
        }
        match self.status() {
            Status::Overruled(name) => Err(HandlerProblem::Overruled(name)),
            _ => Ok(()),
        }
    }

    pub fn turn_off(&self) -> Result<(), HandlerProblem> {
        for scheme in SCHEMES {
            let key = self.key(scheme);
            if read(&key, MARK).is_none() {
                continue;
            }
            let place = format!(r"{key}\{COMMAND}");
            let before = read(&key, BEFORE).filter(|before| !before.is_empty());
            let is_still_ours = read(&place, "") == Some(self.command());
            if is_still_ours {
                match &before {
                    Some(before) => keep(&place, "", before)?,
                    None => remove_value(&place, "")?,
                }
            }
            remove_value(&key, MARK)?;
            remove_value(&key, BEFORE)?;
            if is_still_ours && before.is_none() && read(&key, "").as_deref() == Some(NAME) {
                for inner in [COMMAND, r"shell\open", "shell"] {
                    remove_key_without_keys_inside(&format!(r"{key}\{inner}"))?;
                }
                remove_key_without_keys_inside(&key)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handler(name: &str) -> Handler {
        let root = format!(r"Software\3dy-test\{name}-{}", std::process::id());
        Handler { classes: format!(r"{root}\classes"), choices: format!(r"{root}\choices"), program: r"C:\Program Files\3dy\3dy.exe".into() }
    }

    #[test]
    fn the_program_that_had_the_links_gets_them_back() {
        let own = handler("back");
        let place = |scheme: &str| format!(r"{}\{COMMAND}", own.key(scheme));
        let bambu = r#""C:\Program Files\Bambu Studio\bambu-studio.exe" "%1""#;
        keep(&own.key(SCHEMES[0]), "", "URL:Bambu Studio").expect("kept");
        keep(&own.key(SCHEMES[0]), "Icon", "theirs").expect("kept");
        keep(&place(SCHEMES[0]), "", bambu).expect("kept");
        assert_eq!(own.status(), Status::Off);
        own.turn_on().expect("on");
        own.turn_on().expect("twice changes nothing");
        assert_eq!(own.status(), Status::On);
        assert_eq!(read(&place(SCHEMES[1]), "").as_deref(), Some(r#""C:\Program Files\3dy\3dy.exe" "%1""#));
        own.turn_off().expect("off");
        assert_eq!((own.status(), read(&place(SCHEMES[0]), "").as_deref()), (Status::Off, Some(bambu)));
        let left = |name: &str| read(&own.key(SCHEMES[0]), name);
        assert_eq!((left("").as_deref(), left("Icon").as_deref(), left(MARK), left(BEFORE)), (Some("URL:Bambu Studio"), Some("theirs"), None, None));
        assert_eq!((read(&own.key(SCHEMES[1]), ""), read(&place(SCHEMES[1]), "")), (None, None));
        own.turn_off().expect("off twice changes nothing");
        assert_eq!(read(&place(SCHEMES[0]), "").as_deref(), Some(bambu));
    }

    #[test]
    fn a_program_that_took_the_links_later_keeps_them() {
        let own = handler("later");
        own.turn_on().expect("on");
        let place = format!(r"{}\{COMMAND}", own.key(SCHEMES[0]));
        keep(&place, "", "other").expect("kept");
        assert_eq!(own.status(), Status::Off);
        own.turn_off().expect("off");
        assert_eq!(read(&place, "").as_deref(), Some("other"));
        keep(&format!(r"{}\{}\UserChoice", own.choices, SCHEMES[0]), "ProgId", "BambuStudio").expect("kept");
        assert_eq!(own.turn_on(), Err(HandlerProblem::Overruled("BambuStudio".into())));
        assert_eq!(own.status(), Status::Overruled("BambuStudio".into()));
    }
}
