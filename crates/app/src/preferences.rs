use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};

use eframe::egui;
use slicer_guard::Appearance;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeChoice {
    pub const ALL: [(Self, &'static str); 3] = [(Self::System, "system"), (Self::Light, "light"), (Self::Dark, "dark")];

    pub fn name(self) -> &'static str {
        Self::ALL.iter().find(|(choice, _)| *choice == self).map_or("system", |(_, name)| name)
    }

    fn named(name: &str) -> Self {
        Self::ALL.iter().find(|(_, known)| *known == name).map_or_else(Self::default, |(choice, _)| *choice)
    }
}

#[derive(Default)]
pub struct Preferences {
    path: Option<PathBuf>,
    values: BTreeMap<String, String>,
}

impl Preferences {
    pub fn load(path: Option<PathBuf>) -> Self {
        let text = path.as_ref().and_then(|path| std::fs::read_to_string(path).ok()).unwrap_or_default();
        let values = text.lines().filter_map(|line| line.split_once('\t')).map(|(key, value)| (key.to_owned(), value.to_owned())).collect();
        Self { path, values }
    }

    pub fn standard() -> Self {
        Self::load(slicer_mcp::Prices::standard_path().map(|prices| prices.with_file_name("preferences.tsv")))
    }

    fn set(&mut self, key: &str, value: &str) {
        self.values.insert(key.to_owned(), value.to_owned());
        let Some(path) = &self.path else { return };
        let text: String = self.values.iter().map(|(key, value)| format!("{key}\t{value}\n")).collect();
        let partial = path.with_extension("partial");
        let written = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&partial, text)).and_then(|()| std::fs::rename(&partial, path));
        if let Err(error) = written {
            eprintln!("preferences not saved: {error}");
        }
    }

    pub fn theme(&self) -> ThemeChoice {
        self.values.get("theme").map_or_else(ThemeChoice::default, |name| ThemeChoice::named(name))
    }

    pub fn language(&self) -> Option<&str> {
        self.values.get("language").map(String::as_str)
    }

    pub fn set_language(&mut self, code: &str) {
        self.set("language", code);
    }

    fn mark_of(code: &str) -> String {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        code.hash(&mut hasher);
        format!("{:016x}", hasher.finish())
    }

    pub fn wants_normal_commands(&self, code: &str) -> bool {
        let mark = Self::mark_of(code);
        self.values.get("normal_commands").is_some_and(|known| known.split(',').any(|known| known == mark))
    }

    pub fn remember_normal_commands<'a>(&mut self, codes: impl Iterator<Item = &'a str>) {
        const MOST: usize = 400;
        let known = self.values.get("normal_commands").cloned().unwrap_or_default();
        let mut marks: Vec<String> = Vec::new();
        for mark in codes.map(Self::mark_of).chain(known.split(',').filter(|mark| !mark.is_empty()).map(str::to_owned)) {
            if !marks.contains(&mark) {
                marks.push(mark);
            }
        }
        marks.truncate(MOST);
        self.set("normal_commands", &marks.join(","));
    }

    pub fn slices_ahead(&self) -> bool {
        self.values.get("slice_ahead").is_none_or(|value| value != "off")
    }

    pub fn set_slices_ahead(&mut self, is_on: bool) {
        self.set("slice_ahead", if is_on { "on" } else { "off" });
    }

    pub fn stays_when_closed(&self) -> bool {
        self.values.get("stay_when_closed").is_none_or(|value| value != "off")
    }

    pub fn set_stays_when_closed(&mut self, is_on: bool) {
        self.set("stay_when_closed", if is_on { "on" } else { "off" });
    }

    pub fn organizes(&self) -> bool {
        self.values.get("organize").is_none_or(|value| value != "off")
    }

    pub fn set_organizes(&mut self, is_on: bool) {
        self.set("organize", if is_on { "on" } else { "off" });
    }

    pub fn was_system_dark(&self) -> bool {
        self.values.get("system_dark").is_some_and(|value| value == "yes")
    }

    pub fn remember_system_dark(&mut self, is_dark: bool) {
        if is_dark != self.was_system_dark() {
            self.set("system_dark", if is_dark { "yes" } else { "no" });
        }
    }

    pub fn set_theme(&mut self, choice: ThemeChoice) {
        self.set("theme", choice.name());
    }
}

pub struct SystemTheme {
    pub is_dark: bool,
    pub is_still: bool,
    changes: Receiver<Appearance>,
}

impl SystemTheme {
    pub fn follow(ctx: egui::Context, is_dark: bool) -> Self {
        let (sender, changes) = channel();
        std::thread::spawn(move || {
            slicer_guard::follow_appearance(&mut |change| {
                let is_heard = sender.send(change).is_ok();
                ctx.request_repaint();
                is_heard
            });
        });
        Self { is_dark, is_still: false, changes }
    }

    pub fn update(&mut self) {
        for change in self.changes.try_iter() {
            match change {
                Appearance::Dark(is_dark) => self.is_dark = is_dark,
                Appearance::Still(is_still) => self.is_still = is_still,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_commands_are_asked_about_only_once() {
        let mut preferences = Preferences::default();
        assert!(!preferences.wants_normal_commands("M400"));
        preferences.remember_normal_commands(["M400", "G28"].into_iter());
        preferences.remember_normal_commands(["other"].into_iter());
        assert!(preferences.wants_normal_commands("M400") && preferences.wants_normal_commands("other") && !preferences.wants_normal_commands("M401"));
    }

    #[test]
    fn choices_are_remembered_and_unknown_ones_follow_the_system() {
        let folder = std::env::temp_dir().join(format!("3dy-preferences-{}", std::process::id()));
        let path = folder.join("preferences.tsv");
        let mut preferences = Preferences::load(Some(path.clone()));
        assert_eq!(preferences.theme(), ThemeChoice::System);
        preferences.set_theme(ThemeChoice::Dark);
        assert_eq!(Preferences::load(Some(path.clone())).theme(), ThemeChoice::Dark);
        std::fs::write(&path, "theme\tpurple\nother\tkept\n").expect("written");
        let mut preferences = Preferences::load(Some(path.clone()));
        assert_eq!(preferences.theme(), ThemeChoice::System);
        preferences.set_theme(ThemeChoice::Light);
        assert!(std::fs::read_to_string(&path).expect("read").contains("other\tkept"));
        std::fs::remove_dir_all(folder).expect("removed");
    }
}
