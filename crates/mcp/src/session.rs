use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Stdio};

#[cfg(target_os = "linux")]
use crate::address::own_user;

const WANTED: [&str; 9] = [
    "XDG_RUNTIME_DIR",
    "WAYLAND_DISPLAY",
    "DISPLAY",
    "XAUTHORITY",
    "DBUS_SESSION_BUS_ADDRESS",
    "XDG_SESSION_TYPE",
    "XDG_CURRENT_DESKTOP",
    "XDG_DATA_DIRS",
    "LANG",
];

fn parse(text: &str) -> Vec<(String, OsString)> {
    let entries = text.lines().filter_map(|line| line.split_once('='));
    let wanted = entries.filter(|(name, value)| WANTED.contains(name) && !value.is_empty() && !value.starts_with("$'"));
    wanted.map(|(name, value)| (name.to_owned(), value.into())).collect()
}

fn first_wayland(folder: &Path) -> Option<OsString> {
    let entries = std::fs::read_dir(folder).ok()?.flatten().map(|entry| entry.file_name());
    entries.filter(|name| name.to_str().is_some_and(|name| name.starts_with("wayland-") && !name.ends_with(".lock"))).min()
}

#[cfg(not(target_os = "linux"))]
pub fn missing_variables() -> Vec<(String, OsString)> {
    Vec::new()
}

#[cfg(target_os = "linux")]
pub fn missing_variables() -> Vec<(String, OsString)> {
    let is_set = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    if is_set("WAYLAND_DISPLAY") || is_set("DISPLAY") {
        return Vec::new();
    }
    let folder = std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_else(|| format!("/run/user/{}", own_user()).into());
    let mut asked = Command::new("systemctl");
    asked.args(["--user", "show-environment"]).env("XDG_RUNTIME_DIR", &folder).stdin(Stdio::null()).stderr(Stdio::null());
    let known = asked.output().map(|output| parse(&String::from_utf8_lossy(&output.stdout))).unwrap_or_default();
    let mut found: Vec<(String, OsString)> = known.into_iter().filter(|(name, _)| !is_set(name)).collect();
    let has = |found: &[(String, OsString)], name: &str| found.iter().any(|(known, _)| known == name);
    if !is_set("XDG_RUNTIME_DIR") && !has(&found, "XDG_RUNTIME_DIR") {
        found.push(("XDG_RUNTIME_DIR".to_owned(), folder.clone()));
    }
    if !has(&found, "WAYLAND_DISPLAY")
        && !has(&found, "DISPLAY")
        && let Some(display) = first_wayland(Path::new(&folder))
    {
        found.push(("WAYLAND_DISPLAY".to_owned(), display));
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_a_window_needs_is_taken_from_the_session() {
        let text = "WAYLAND_DISPLAY=wayland-1\nSECRET_TOKEN=abc\nDISPLAY=\nLANG=pt_BR.UTF-8\nXDG_DATA_DIRS=$'a b'\nbroken";
        let expected = [("WAYLAND_DISPLAY", "wayland-1"), ("LANG", "pt_BR.UTF-8")];
        assert_eq!(parse(text), expected.map(|(name, value)| (name.to_owned(), OsString::from(value))));
    }
}
