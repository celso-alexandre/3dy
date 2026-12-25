use std::net::Ipv4Addr;

use crate::{SettingValue, Settings};

const PRIVATE_SETTINGS: [&str; 6] = [
    "bbl_use_printhost",
    "bed_custom_model",
    "bed_custom_texture",
    "host_type",
    "post_process",
    "print_host",
];
const PRIVATE_FRAGMENTS: [&str; 8] = [
    "access_code",
    "api_key",
    "apikey",
    "auth_token",
    "password",
    "print_host_",
    "printhost_",
    "serial_number",
];
const SERIAL_LENGTH: usize = 15;

pub fn is_gcode(setting: &str) -> bool {
    setting.ends_with("_gcode")
}

pub fn public_text(text: &str) -> String {
    if is_private(text) { String::new() } else { text.to_owned() }
}

pub fn public_settings(settings: &Settings) -> Settings {
    settings
        .iter()
        .filter(|(setting, value)| !is_private_setting(setting, value))
        .map(|(setting, value)| (setting.clone(), value.clone()))
        .collect()
}

pub fn is_private_setting(setting: &str, value: &SettingValue) -> bool {
    if PRIVATE_SETTINGS.contains(&setting) || PRIVATE_FRAGMENTS.iter().any(|fragment| setting.contains(fragment)) {
        return true;
    }
    if is_gcode(setting) || setting == "version" {
        return false;
    }
    match value {
        SettingValue::One(text) => is_private(text),
        SettingValue::Many(texts) => texts.iter().any(|text| is_private(text)),
    }
}

pub fn is_private(text: &str) -> bool {
    text.split(|character: char| character.is_whitespace() || ";,\"'=()<>".contains(character))
        .any(|word| is_path(word) || is_account(word) || is_address(word) || is_serial(word))
}

fn is_path(word: &str) -> bool {
    let bytes = word.as_bytes();
    let drive = bytes.len() > 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'\\' | b'/');
    drive
        || word.starts_with("~/")
        || word.starts_with("\\\\")
        || word.to_ascii_lowercase().starts_with("file:")
        || word.strip_prefix('/').is_some_and(|rest| rest.contains('/'))
}

fn is_account(word: &str) -> bool {
    word.split_once('@').is_some_and(|(user, domain)| {
        !user.is_empty()
            && domain.rsplit_once('.').is_some_and(|(host, top)| {
                !host.is_empty() && top.len() > 1 && top.chars().all(|character| character.is_ascii_alphabetic())
            })
    })
}

fn is_address(word: &str) -> bool {
    let hardware = word.split([':', '-']).count() == 6
        && word
            .split([':', '-'])
            .all(|pair| pair.len() == 2 && pair.bytes().all(|byte| byte.is_ascii_hexdigit()));
    hardware || word.split(['/', ':', '@']).any(|piece| piece.parse::<Ipv4Addr>().is_ok())
}

fn is_serial(word: &str) -> bool {
    word.len() == SERIAL_LENGTH
        && word.bytes().all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
        && word.bytes().filter(u8::is_ascii_digit).count() >= 5
        && word.bytes().any(|byte| byte.is_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_private_text() {
        for text in [
            "/home/someone/models/cat.stl",
            "C:\\Users\\Some One\\cat.stl",
            "\\\\server\\share",
            "file:///tmp/cat.stl",
            "~/cat.stl",
            "someone@example.com",
            "http://192.168.0.20:8080/api",
            "02:00:00:01:e6:42",
            "0309CA471800852",
        ] {
            assert!(is_private(text), "{text}");
        }
    }

    #[test]
    fn keeps_ordinary_text() {
        for text in [
            "0.20mm Standard @BBL A1M",
            "Generic PLA @Anycubic Kobra X 0.4 nozzle",
            "Stand w/ cable",
            "A / B",
            "48x48/PNG, 300x300/PNG",
            "inner wall/outer wall",
            "tree(auto)",
            "#8B5A2BFF",
            "0,90",
            "",
        ] {
            assert!(!is_private(text), "{text}");
        }
    }
}
