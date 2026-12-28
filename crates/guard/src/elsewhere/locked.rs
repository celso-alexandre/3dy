#![allow(unsafe_code)]

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::{null, null_mut};
use std::sync::Arc;

use windows_sys::Win32::Foundation::{HANDLE, HANDLE_FLAG_INHERIT, LocalFree, SetHandleInformation, WAIT_FAILED, WAIT_TIMEOUT};
use windows_sys::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSidToSidW};
use windows_sys::Win32::Security::Isolation::{CreateAppContainerProfile, DeleteAppContainerProfile, DeriveAppContainerSidFromAppContainerName, GetAppContainerFolderPath};
use windows_sys::Win32::Security::{FreeSid, GetTokenInformation, PSID, SECURITY_CAPABILITIES, SID_AND_ATTRIBUTES, TOKEN_GROUPS, TOKEN_QUERY, TokenCapabilities, TokenIsAppContainer};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateProcessW, DETACHED_PROCESS, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, GetExitCodeProcess, INFINITE,
    InitializeProcThreadAttributeList, OpenProcessToken, PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
    PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
};

use super::channel::Link;
use crate::common::{Access, Area, SandboxError, Work};
use crate::helper;

const NAME: &str = "io.github.celso_alexandre.threedy";
const INTERNET: &str = "S-1-15-3-1";
const ENABLED: u32 = 4;
const CHANNEL: &str = "THREEDY_CHANNEL";
const NO_CHILDREN: u32 = 1;

fn check(answer: i32) -> io::Result<()> {
    if answer == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

unsafe fn read_wide(text: *const u16) -> OsString {
    let length = (0..).take_while(|at| unsafe { *text.add(*at) } != 0).count();
    OsString::from_wide(unsafe { std::slice::from_raw_parts(text, length) })
}

fn quoted(word: &OsStr) -> Vec<u16> {
    const QUOTE: u16 = b'"' as u16;
    const SLASH: u16 = b'\\' as u16;
    let mut line = vec![QUOTE];
    let mut slashes = 0;
    for unit in word.encode_wide() {
        if unit == QUOTE {
            line.extend(std::iter::repeat_n(SLASH, slashes + 1));
        }
        slashes = if unit == SLASH { slashes + 1 } else { 0 };
        line.push(unit);
    }
    line.extend(std::iter::repeat_n(SLASH, slashes));
    line.push(QUOTE);
    line
}

pub fn is_inside() -> bool {
    let mut token = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return false;
    }
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let (mut is_inside, mut size) = (0_u32, 0);
    let answer = unsafe { GetTokenInformation(token.as_raw_handle(), TokenIsAppContainer, (&raw mut is_inside).cast(), size_of::<u32>() as u32, &mut size) };
    answer != 0 && is_inside != 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    Nothing,
    Internet,
}

struct Container {
    sid: PSID,
    name: String,
    folder: PathBuf,
}

impl Drop for Container {
    fn drop(&mut self) {
        unsafe { FreeSid(self.sid) };
    }
}

impl Container {
    fn open(role: &str) -> io::Result<Self> {
        let (name, title) = (wide(format!("{NAME}{role}")), wide("3dy"));
        let mut sid: PSID = null_mut();
        if unsafe { CreateAppContainerProfile(name.as_ptr(), title.as_ptr(), title.as_ptr(), null(), 0, &mut sid) } < 0 {
            let known = unsafe { DeriveAppContainerSidFromAppContainerName(name.as_ptr(), &mut sid) };
            if known < 0 {
                return Err(io::Error::other(format!("Windows gave no container: {known:#x}")));
            }
        }
        let mut container = Self { sid, name: String::new(), folder: PathBuf::new() };
        let mut text = null_mut();
        check(unsafe { ConvertSidToStringSidW(sid, &mut text) })?;
        let mut place = null_mut();
        let found = unsafe { GetAppContainerFolderPath(text, &mut place) };
        container.name = unsafe { read_wide(text) }.to_string_lossy().into_owned();
        unsafe { LocalFree(text.cast()) };
        if found < 0 {
            return Err(io::Error::other(format!("the container has no folder: {found:#x}")));
        }
        container.folder = unsafe { read_wide(place) }.into();
        unsafe { CoTaskMemFree(place.cast()) };
        Ok(container)
    }

    fn allow(&self, area: &Area) -> io::Result<()> {
        let rights = match area.access {
            Access::Read => "RX",
            Access::Write => "M",
            _ => return Err(io::ErrorKind::Unsupported.into()),
        };
        let system = std::env::var_os("SystemRoot").map(PathBuf::from).filter(|path| path.is_absolute()).ok_or(io::ErrorKind::NotFound)?;
        let ask = |words: &[String]| Command::new(system.join("System32").join("icacls.exe")).arg(&area.path).args(words).stdin(Stdio::null()).creation_flags(CREATE_NO_WINDOW).output();
        let known = ask(&[])?;
        if String::from_utf8_lossy(&known.stdout).lines().any(|line| line.contains(&self.name) && line.trim_end().ends_with(&format!("({rights})"))) {
            return Ok(());
        }
        let inside = if area.path.is_dir() { "(OI)(CI)" } else { "" };
        let done = ask(&["/grant".into(), format!("*{}:{inside}({rights})", self.name), "/q".into()])?;
        if done.status.success() { Ok(()) } else { Err(io::Error::other(format!("{} stays closed for the window", area.path.display()))) }
    }
}

struct Attributes {
    room: Vec<usize>,
}

impl Attributes {
    fn new(count: u32) -> io::Result<Self> {
        let mut size = 0;
        unsafe { InitializeProcThreadAttributeList(null_mut(), count, 0, &mut size) };
        let mut own = Self { room: vec![0; size.div_ceil(size_of::<usize>())] };
        check(unsafe { InitializeProcThreadAttributeList(own.list(), count, 0, &mut size) })?;
        Ok(own)
    }

    fn list(&mut self) -> *mut std::ffi::c_void {
        self.room.as_mut_ptr().cast()
    }

    unsafe fn add<T>(&mut self, attribute: u32, value: &[T]) -> io::Result<()> {
        check(unsafe { UpdateProcThreadAttribute(self.list(), 0, attribute as usize, value.as_ptr().cast(), size_of_val(value), null_mut(), null()) })
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.list()) };
    }
}

fn ending_with_this_process(memory: Option<u64>) -> io::Result<OwnedHandle> {
    let job = unsafe { CreateJobObjectW(null(), null()) };
    if job.is_null() {
        return Err(io::Error::last_os_error());
    }
    let job = unsafe { OwnedHandle::from_raw_handle(job) };
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if let Some(memory) = memory {
        limits.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_JOB_MEMORY;
        limits.JobMemoryLimit = usize::try_from(memory).unwrap_or(usize::MAX);
    }
    check(unsafe { SetInformationJobObject(job.as_raw_handle(), JobObjectExtendedLimitInformation, (&raw const limits).cast(), size_of_val(&limits) as u32) })?;
    Ok(job)
}

#[derive(Debug)]
pub struct Alone {
    process: Arc<OwnedHandle>,
    _job: OwnedHandle,
}

struct Way<'a> {
    program: &'a Path,
    arguments: &'a [OsString],
    channel: &'a Link,
    is_window: bool,
    reach: Reach,
    memory: Option<u64>,
}

struct Capability(PSID);

impl Capability {
    fn new(name: &str) -> io::Result<Self> {
        let mut sid: PSID = null_mut();
        check(unsafe { ConvertStringSidToSidW(wide(name).as_ptr(), &mut sid) })?;
        Ok(Self(sid))
    }
}

impl Drop for Capability {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

impl Alone {
    fn start(container: &Container, way: &Way) -> io::Result<Self> {
        let Way { program, arguments, channel, is_window, reach, memory } = *way;
        let mut line: Vec<u16> = Vec::new();
        for word in std::iter::once(program.as_os_str()).chain(arguments.iter().map(OsString::as_os_str)) {
            line.extend(quoted(word));
            line.push(b' '.into());
        }
        line.push(0);
        let channel = std::os::windows::io::AsHandle::as_handle(channel).as_raw_handle();
        let mut streams: [HANDLE; 3] = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE].map(|stream| unsafe { GetStdHandle(stream) });
        if !is_window {
            (streams[0], streams[1]) = (channel, null_mut());
        }
        let mut given: Vec<HANDLE> = streams.into_iter().chain([channel]).filter(|handle| !handle.is_null()).collect();
        given.sort_unstable();
        given.dedup();
        for handle in &given {
            check(unsafe { SetHandleInformation(*handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) })?;
        }
        let internet = if reach == Reach::Internet { Some(Capability::new(INTERNET)?) } else { None };
        let mut allowed: Vec<SID_AND_ATTRIBUTES> = internet.iter().map(|own| SID_AND_ATTRIBUTES { Sid: own.0, Attributes: ENABLED }).collect();
        let first = if allowed.is_empty() { null_mut() } else { allowed.as_mut_ptr() };
        let capabilities = SECURITY_CAPABILITIES { AppContainerSid: container.sid, Capabilities: first, CapabilityCount: allowed.len() as u32, Reserved: 0 };
        let mut attributes = Attributes::new(3)?;
        unsafe {
            attributes.add(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, std::slice::from_ref(&capabilities))?;
            attributes.add(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &given)?;
            attributes.add(PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, &[NO_CHILDREN])?;
        }
        let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        [startup.StartupInfo.hStdInput, startup.StartupInfo.hStdOutput, startup.StartupInfo.hStdError] = streams;
        startup.lpAttributeList = attributes.list();
        let job = ending_with_this_process(memory)?;
        let (program, folder) = (wide(program), wide(&container.folder));
        let mut made: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        let flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED | if is_window { 0 } else { DETACHED_PROCESS };
        if is_window {
            unsafe { std::env::set_var(CHANNEL, (channel as usize).to_string()) };
        }
        let started = check(unsafe { CreateProcessW(program.as_ptr(), line.as_mut_ptr(), null(), null(), 1, flags, null(), folder.as_ptr(), (&raw const startup).cast(), &mut made) });
        unsafe { std::env::remove_var(CHANNEL) };
        started?;
        let (process, thread) = unsafe { (OwnedHandle::from_raw_handle(made.hProcess), OwnedHandle::from_raw_handle(made.hThread)) };
        if unsafe { AssignProcessToJobObject(job.as_raw_handle(), process.as_raw_handle()) == 0 || ResumeThread(thread.as_raw_handle()) == u32::MAX } {
            let error = io::Error::last_os_error();
            unsafe { TerminateProcess(process.as_raw_handle(), 1) };
            return Err(error);
        }
        Ok(Self { process: Arc::new(process), _job: job })
    }

    pub(crate) fn process(&self) -> Arc<OwnedHandle> {
        Arc::clone(&self.process)
    }

    pub fn try_wait(&mut self) -> io::Result<Option<i32>> {
        match unsafe { WaitForSingleObject(self.process.as_raw_handle(), 0) } {
            WAIT_TIMEOUT => Ok(None),
            WAIT_FAILED => Err(io::Error::last_os_error()),
            _ => self.wait().map(Some),
        }
    }

    pub fn kill(&mut self) -> io::Result<()> {
        check(unsafe { TerminateProcess(self.process.as_raw_handle(), 1) })
    }

    pub fn wait(&mut self) -> io::Result<i32> {
        let mut code = 1;
        unsafe {
            WaitForSingleObject(self.process.as_raw_handle(), INFINITE);
            GetExitCodeProcess(self.process.as_raw_handle(), &mut code);
        }
        Ok(code as i32)
    }
}

pub fn run_inside(arguments: &[OsString], told: &[(&str, String)], areas: &[Area], work: Box<dyn Work>) -> io::Result<i32> {
    let program = std::env::current_exe()?;
    let container = Container::open("")?;
    container.allow(&Area { path: program.clone(), access: Access::Read })?;
    for area in areas {
        container.allow(area)?;
    }
    let temporary = container.folder.join("Temp");
    std::fs::create_dir_all(&temporary)?;
    told.iter().for_each(|(name, value)| unsafe { std::env::set_var(name, value) });
    let usual = ["TEMP", "TMP"].map(|name| (name, std::env::var_os(name)));
    usual.iter().for_each(|(name, _)| unsafe { std::env::set_var(name, &temporary) });
    let (own, other) = Link::pair()?;
    let window = Alone::start(&container, &Way { program: &program, arguments, channel: &other, is_window: true, reach: Reach::Nothing, memory: None });
    for (name, value) in usual {
        unsafe { value.map_or_else(|| std::env::remove_var(name), |value| std::env::set_var(name, value)) };
    }
    let mut window = window?;
    drop(other);
    let own = own.with(window.process());
    if let Err(error) = helper::serve_through(&own, work) {
        eprintln!("helper: {error}");
    }
    drop(own);
    window.wait()
}

pub fn start_role(program: &Path, role: &str, reach: Reach, memory: u64) -> io::Result<(Alone, Link)> {
    let container = Container::open(&format!(".{role}"))?;
    container.allow(&Area { path: program.into(), access: Access::Read })?;
    let (own, other) = Link::pair()?;
    let alone = Alone::start(&container, &Way { program, arguments: &[role.into()], channel: &other, is_window: false, reach, memory: Some(memory) })?;
    let own = own.with(alone.process());
    Ok((alone, own))
}

pub fn forget_containers(roles: &[&str]) -> bool {
    roles.iter().fold(true, |is_done, role| {
        let name = if role.is_empty() { NAME.to_owned() } else { format!("{NAME}.{role}") };
        (unsafe { DeleteAppContainerProfile(wide(name).as_ptr()) }) >= 0 && is_done
    })
}

pub fn enter_closed() -> Result<(), SandboxError> {
    if !is_inside() {
        return Err(SandboxError::Leaks("this program is not in its container"));
    }
    match reach_of_this_program()? {
        0 => Ok(()),
        _ => Err(SandboxError::Leaks("the network")),
    }
}

pub fn enter_for_downloads(_: u64) -> Result<(), SandboxError> {
    if is_inside() { Ok(()) } else { Err(SandboxError::Leaks("this program is not in its container")) }
}

fn reach_of_this_program() -> io::Result<u32> {
    let mut token = null_mut();
    check(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) })?;
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut size = 0;
    unsafe { GetTokenInformation(token.as_raw_handle(), TokenCapabilities, null_mut(), 0, &mut size) };
    let mut room = vec![0_usize; (size as usize).div_ceil(size_of::<usize>()).max(4)];
    check(unsafe { GetTokenInformation(token.as_raw_handle(), TokenCapabilities, room.as_mut_ptr().cast(), size, &mut size) })?;
    Ok(unsafe { (*room.as_ptr().cast::<TOKEN_GROUPS>()).GroupCount })
}

pub fn start(files: &[PathBuf]) -> io::Result<()> {
    let channel = std::env::var(CHANNEL).ok().and_then(|text| text.parse::<usize>().ok()).filter(|_| is_inside());
    let channel = channel.ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, "the window was not started by its helper"))?;
    unsafe { std::env::remove_var(CHANNEL) };
    let channel = unsafe { OwnedHandle::from_raw_handle(channel as HANDLE) };
    helper::meet(Link::from_file(channel)?, files)
}

pub fn enter(_: &[Area], _: bool) -> Result<(), SandboxError> {
    if !is_inside() {
        return Err(SandboxError::Leaks("the window is not in its container"));
    }
    let home = std::env::var_os("USERPROFILE").ok_or(SandboxError::Leaks("the home folder is not known"))?;
    if std::fs::read_dir(home).is_ok() {
        return Err(SandboxError::Leaks("files"));
    }
    if let Ok(mut child) = Command::new(std::env::current_exe()?).arg("--version").stdin(Stdio::null()).stdout(Stdio::null()).spawn() {
        let _ = child.kill();
        return Err(SandboxError::Leaks("programs"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_arrive_as_they_were_written() {
        let text = |word: &str| String::from_utf16(&quoted(OsStr::new(word))).expect("text");
        assert_eq!(text(r"C:\My files\a.3mf"), r#""C:\My files\a.3mf""#);
        assert_eq!(text(r"C:\My files\"), r#""C:\My files\\""#);
        assert_eq!(text(r#"a\"b"#), r#""a\\\"b""#);
    }

    #[test]
    fn a_program_outside_never_passes_for_the_window() {
        assert!(!is_inside() && start(&[]).is_err() && enter(&[], true).is_err());
    }
}
