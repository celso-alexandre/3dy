#![allow(unsafe_code)]

use std::io;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegDeleteKeyW, RegGetValueW, RegSetKeyValueW};

const LONGEST: usize = 32 << 10;
const OWN_PLACES: [&str; 3] = [r"Software\Classes\bambustudio", r"Software\Classes\bambustudioopen", r"Software\3dy-test"];

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn own(key: &str) -> io::Result<Vec<u16>> {
    let is_plain = !key.contains('\0') && key.split('\\').all(|part| !part.is_empty());
    let is_own = OWN_PLACES.iter().any(|place| key == *place || key.strip_prefix(place).is_some_and(|rest| rest.starts_with('\\')));
    if is_plain && is_own { Ok(wide(key)) } else { Err(io::ErrorKind::PermissionDenied.into()) }
}

fn done(answer: u32) -> io::Result<()> {
    if answer == ERROR_SUCCESS { Ok(()) } else { Err(io::Error::from_raw_os_error(answer as i32)) }
}

pub fn read(key: &str, name: &str) -> Option<String> {
    let mut text = vec![0_u16; LONGEST];
    let mut size = (text.len() * 2) as u32;
    let answer = unsafe { RegGetValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(name).as_ptr(), RRF_RT_REG_SZ, null_mut(), text.as_mut_ptr().cast(), &mut size) };
    (answer == ERROR_SUCCESS).then(|| String::from_utf16_lossy(&text[..(size as usize / 2).saturating_sub(1)]))
}

pub fn keep(key: &str, name: &str, value: &str) -> io::Result<()> {
    let (key, value) = (own(key)?, wide(value));
    done(unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), wide(name).as_ptr(), REG_SZ, value.as_ptr().cast(), (value.len() * 2) as u32) })
}

pub fn remove_value(key: &str, name: &str) -> io::Result<()> {
    let key = own(key)?;
    match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), wide(name).as_ptr()) } {
        ERROR_FILE_NOT_FOUND => Ok(()),
        answer => done(answer),
    }
}

pub fn remove_key_without_keys_inside(key: &str) -> io::Result<()> {
    let key = own(key)?;
    match unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, key.as_ptr()) } {
        ERROR_FILE_NOT_FOUND => Ok(()),
        answer => done(answer),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_its_own_places_can_be_changed() {
        for key in ["", r"\", "Software", r"Software\", r"Software\Classes", r"Software\Classes\", r"Software\Classes\bambustudio2", r"Software\Classes\.3mf", r"Software\3dy-test\\a", "Software\\3dy-test\0", r"Software\3dy-test-other"] {
            assert!(own(key).is_err(), "{key:?}");
            assert!(keep(key, "a", "b").is_err() && remove_value(key, "a").is_err() && remove_key_without_keys_inside(key).is_err(), "{key:?}");
        }
        assert!(own(r"Software\Classes\bambustudio\shell\open\command").is_ok());
    }

    #[test]
    fn a_key_with_keys_inside_is_never_removed() {
        let key = format!(r"Software\3dy-test\settings-{}", std::process::id());
        let inner = format!(r"{key}\inner");
        keep(&inner, "", "stays").expect("kept");
        assert!(remove_key_without_keys_inside(&key).is_err());
        assert_eq!(read(&inner, "").as_deref(), Some("stays"));
        remove_key_without_keys_inside(&inner).expect("removed");
        remove_key_without_keys_inside(&key).expect("removed");
        assert_eq!(read(&inner, ""), None);
        assert!(remove_key_without_keys_inside(&key).is_ok() && remove_value(&key, "none").is_ok());
    }
}
