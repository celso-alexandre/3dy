#![allow(unsafe_code)]

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{FILETIME, RECT, SYSTEMTIME};
use windows_sys::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject,
};
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows_sys::Win32::UI::Controls::Dialogs::{
    CommDlgExtendedError, GetOpenFileNameW, GetSaveFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETWORKAREA, SW_SHOWNORMAL, SystemParametersInfoW};

use super::{Chosen, Notified, Official, kinds_of};

const LONGEST_PATH: usize = 32 << 10;
const FROM_1601_TO_1970: u64 = 11_644_473_600;
const PROGRAMS: [(&str, &str, &str, &str); 2] = [
    ("com.bambulab.BambuStudio", "Bambu Studio", "bambu-studio.exe", "BambuStudio"),
    ("com.anycubic.AnycubicSlicer", "AnycubicSlicerNext", "AnycubicSlicerNext.exe", "AnycubicSlicerNext"),
];

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().filter(|unit| *unit != 0).chain([0]).collect()
}

fn folder(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from).filter(|path| path.is_absolute())
}

pub fn use_folders_of_this_system() {
    let set = |name: &str, value: Option<PathBuf>| {
        if let Some(value) = value.filter(|_| std::env::var_os(name).is_none()) {
            unsafe { std::env::set_var(name, value) };
        }
    };
    let local = folder("LOCALAPPDATA");
    set("HOME", folder("USERPROFILE"));
    set("XDG_CONFIG_HOME", folder("APPDATA"));
    set("XDG_DATA_HOME", local.clone());
    set("XDG_CACHE_HOME", local.as_ref().map(|local| local.join("3dy-cache")));
    set("XDG_RUNTIME_DIR", local.map(|local| local.join("3dy-running")));
    if let Some(runtime) = folder("XDG_RUNTIME_DIR") {
        let _ = std::fs::create_dir_all(runtime);
    }
}

pub fn language() -> Option<String> {
    let (mut count, mut size) = (0, 0);
    let ask = |names: *mut u16, count: &mut u32, size: &mut u32| unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, count, names, size) } != 0;
    if !ask(null_mut(), &mut count, &mut size) {
        return None;
    }
    let mut names = vec![0_u16; size as usize];
    let is_known = ask(names.as_mut_ptr(), &mut count, &mut size);
    let first = names.split(|unit| *unit == 0).next().filter(|name| is_known && !name.is_empty())?;
    String::from_utf16(first).ok()
}

pub fn room_on_screen() -> Option<[f32; 2]> {
    let mut room = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    let is_known = unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, (&raw mut room).cast(), 0) } != 0;
    is_known.then(|| [(room.right - room.left) as f32, (room.bottom - room.top) as f32]).filter(|size| size[0] > 0.0 && size[1] > 0.0)
}

pub fn official(identifier: &str) -> Option<Official> {
    let (_, name, program, settings) = PROGRAMS.into_iter().find(|(known, ..)| *known == identifier)?;
    let local = folder("LOCALAPPDATA").map(|local| local.join("Programs"));
    let roots = [folder("ProgramW6432"), folder("ProgramFiles"), local];
    let place = roots.into_iter().flatten().map(|root| root.join(name)).find(|place| place.join(program).is_file())?;
    let updated = folder("APPDATA").map(|roaming| roaming.join(settings).join("system")).filter(|folder| folder.is_dir());
    Some(Official { program: place.join(program), profiles: place.join("resources").join("profiles"), updated_profiles: updated })
}

fn choose(suggested: Option<&OsStr>, folder: &Path, kinds: &str, flags: u32, ask: unsafe extern "system" fn(*mut OPENFILENAMEW) -> i32) -> Chosen {
    let kinds = kinds_of(kinds);
    let all: Vec<String> = kinds.iter().map(|kind| format!("*.{kind}")).collect();
    let mut filter: Vec<u16> = Vec::new();
    for part in [all.join(", "), all.join(";")] {
        filter.extend(wide(part));
    }
    filter.push(0);
    let mut path = vec![0_u16; LONGEST_PATH];
    if let Some(name) = suggested {
        let name = wide(name);
        path[..name.len()].copy_from_slice(&name);
    }
    let (folder, end) = (wide(folder), wide(kinds.first().map_or("", String::as_str)));
    let mut question: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    question.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    question.lpstrFilter = filter.as_ptr();
    question.lpstrFile = path.as_mut_ptr();
    question.nMaxFile = LONGEST_PATH as u32;
    question.lpstrInitialDir = folder.as_ptr();
    question.lpstrDefExt = end.as_ptr();
    question.Flags = flags | OFN_EXPLORER | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST;
    if unsafe { ask(&mut question) } != 0 {
        let length = path.iter().position(|unit| *unit == 0).unwrap_or(0);
        return Chosen::File(OsString::from_wide(&path[..length]).into());
    }
    if unsafe { CommDlgExtendedError() } == 0 { Chosen::Cancelled } else { Chosen::Unavailable }
}

pub fn choose_open(folder: &Path, kinds: &str) -> Chosen {
    choose(None, folder, kinds, OFN_FILEMUSTEXIST, GetOpenFileNameW)
}

pub fn choose_save(suggested: &Path, kinds: &str) -> Chosen {
    let (Some(folder), Some(name)) = (suggested.parent(), suggested.file_name()) else { return Chosen::Unavailable };
    choose(Some(name), folder, kinds, OFN_OVERWRITEPROMPT, GetSaveFileNameW)
}

pub fn notify(notified: &Notified) -> bool {
    eprintln!("{}: {}", notified.title, notified.body);
    false
}

pub fn is_dark() -> bool {
    let (key, name) = (wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), wide("AppsUseLightTheme"));
    let (mut is_light, mut size) = (1_u32, size_of::<u32>() as u32);
    let answer = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, null_mut(), (&raw mut is_light).cast(), &mut size) };
    answer == 0 && is_light == 0
}

pub fn open_page(address: &str) -> bool {
    let (open, address) = (wide("open"), wide(address));
    let answer = unsafe { ShellExecuteW(null_mut(), open.as_ptr(), address.as_ptr(), null(), null(), SW_SHOWNORMAL) };
    answer as usize > 32
}

pub fn free_memory() -> Option<u64> {
    let mut found: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    found.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    (unsafe { GlobalMemoryStatusEx(&mut found) } != 0).then_some(found.ullAvailPhys)
}

pub fn local_time(seconds: u64) -> Option<String> {
    let ticks = seconds.checked_add(FROM_1601_TO_1970)?.checked_mul(10_000_000)?;
    let time = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut universal, mut local): (SYSTEMTIME, SYSTEMTIME) = unsafe { std::mem::zeroed() };
    let is_known = unsafe { FileTimeToSystemTime(&time, &mut universal) != 0 && SystemTimeToTzSpecificLocalTime(null(), &universal, &mut local) != 0 };
    is_known.then(|| format!("{:04}-{:02}-{:02} {:02}:{:02}", local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute))
}

#[derive(Debug)]
pub struct Group(OwnedHandle);

impl Group {
    pub fn of(child: &Child, memory: u64) -> io::Result<Self> {
        let job = unsafe { CreateJobObjectW(null(), null()) };
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        let group = Self(unsafe { OwnedHandle::from_raw_handle(job) });
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_JOB_MEMORY;
        limits.JobMemoryLimit = usize::try_from(memory).unwrap_or(usize::MAX);
        let size = size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
        let is_limited = unsafe { SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size) } != 0;
        if !is_limited || unsafe { AssignProcessToJobObject(job, child.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(group)
    }

    pub fn peak_memory(&self) -> u64 {
        let mut found: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        let size = size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
        let answer = unsafe { QueryInformationJobObject(self.0.as_raw_handle(), JobObjectExtendedLimitInformation, (&raw mut found).cast(), size, null_mut()) };
        if answer == 0 { 0 } else { found.PeakJobMemoryUsed as u64 }
    }

    pub fn processor_seconds(&self) -> Option<f64> {
        let mut found: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
        let size = size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32;
        let answer = unsafe { QueryInformationJobObject(self.0.as_raw_handle(), JobObjectBasicAccountingInformation, (&raw mut found).cast(), size, null_mut()) };
        (answer != 0).then(|| (found.TotalUserTime + found.TotalKernelTime) as f64 / 1e7)
    }

    pub fn kill(&self) {
        unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) };
    }
}
