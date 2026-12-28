#[cfg(not(windows))]
fn main() {
    println!("only for Windows");
}

#[cfg(windows)]
fn main() {
    std::process::exit(match windows::run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("locked: {error}");
            1
        }
    });
}

#[cfg(windows)]
mod windows {
    use std::ffi::{OsStr, OsString};
    use std::io;
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::ptr::{null, null_mut};
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HANDLE_FLAG_INHERIT, LocalFree, SetHandleInformation, WAIT_OBJECT_0};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::Isolation::{CreateAppContainerProfile, DeriveAppContainerSidFromAppContainerName, GetAppContainerFolderPath};
    use windows_sys::Win32::Security::{PSID, SECURITY_CAPABILITIES};
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE, InitializeProcThreadAttributeList,
        PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, PROCESS_INFORMATION,
        STARTF_USESTDHANDLES, STARTUPINFOEXW, UpdateProcThreadAttribute, WaitForSingleObject,
    };

    const NAME: &str = "3dy.test";
    const NO_CHILDREN: u32 = 1;

    fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
        text.as_ref().encode_wide().chain([0]).collect()
    }

    unsafe fn read_wide(text: *const u16) -> OsString {
        let length = (0..).take_while(|at| unsafe { *text.add(*at) } != 0).count();
        OsString::from_wide(unsafe { std::slice::from_raw_parts(text, length) })
    }

    struct Container {
        sid: PSID,
        name: String,
        folder: PathBuf,
    }

    impl Container {
        fn open() -> io::Result<Self> {
            let name = wide(NAME);
            let mut sid: PSID = null_mut();
            let made = unsafe { CreateAppContainerProfile(name.as_ptr(), name.as_ptr(), name.as_ptr(), null(), 0, &mut sid) };
            if made < 0 {
                let known = unsafe { DeriveAppContainerSidFromAppContainerName(name.as_ptr(), &mut sid) };
                if known < 0 {
                    return Err(io::Error::other(format!("no container: {made:#x} and {known:#x}")));
                }
            }
            let mut text = null_mut();
            if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut place = null_mut();
            let found = unsafe { GetAppContainerFolderPath(text, &mut place) };
            if found < 0 {
                return Err(io::Error::other(format!("no folder: {found:#x}")));
            }
            let (name, folder) = unsafe { (read_wide(text), read_wide(place)) };
            unsafe { LocalFree(text.cast()) };
            Ok(Self { sid, name: name.to_string_lossy().into_owned(), folder: folder.into() })
        }

        fn may_read(&self, folder: &Path) -> io::Result<()> {
            let done = Command::new("icacls").arg(folder).arg("/grant").arg(format!("*{}:(OI)(CI)(RX)", self.name)).output()?;
            if done.status.success() { Ok(()) } else { Err(io::Error::other(String::from_utf8_lossy(&done.stdout).into_owned())) }
        }

        fn start(&self, program: &Path, arguments: &[OsString], may_have_children: bool) -> io::Result<i32> {
            let mut line = OsString::new();
            for word in std::iter::once(program.as_os_str()).chain(arguments.iter().map(OsString::as_os_str)) {
                line.push("\"");
                line.push(word);
                line.push("\" ");
            }
            let mut line = wide(line);
            let capabilities = SECURITY_CAPABILITIES { AppContainerSid: self.sid, Capabilities: null_mut(), CapabilityCount: 0, Reserved: 0 };
            let policy = NO_CHILDREN;
            let mut streams: Vec<HANDLE> = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE].map(|stream| unsafe { GetStdHandle(stream) }).into();
            let [input, output, errors] = streams[..] else { unreachable!() };
            streams.retain(|stream| !stream.is_null());
            streams.sort_unstable();
            streams.dedup();
            for stream in &streams {
                unsafe { SetHandleInformation(*stream, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) };
            }

            let count = if may_have_children { 2 } else { 3 };
            let mut size = 0;
            unsafe { InitializeProcThreadAttributeList(null_mut(), count, 0, &mut size) };
            let mut room = vec![0_usize; size.div_ceil(size_of::<usize>())];
            let list = room.as_mut_ptr().cast();
            let check = |answer: i32| if answer == 0 { Err(io::Error::last_os_error()) } else { Ok(()) };
            check(unsafe { InitializeProcThreadAttributeList(list, count, 0, &mut size) })?;
            let add = |attribute: u32, value: *const std::ffi::c_void, size: usize| check(unsafe { UpdateProcThreadAttribute(list, 0, attribute as usize, value, size, null_mut(), null()) });
            add(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, (&raw const capabilities).cast(), size_of::<SECURITY_CAPABILITIES>())?;
            add(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, streams.as_ptr().cast(), size_of_val(&streams[..]))?;
            if !may_have_children {
                add(PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, (&raw const policy).cast(), size_of::<u32>())?;
            }

            let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
            startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            (startup.StartupInfo.hStdInput, startup.StartupInfo.hStdOutput, startup.StartupInfo.hStdError) = (input, output, errors);
            startup.lpAttributeList = list;
            let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
            let folder = wide(&self.folder);
            let started = check(unsafe {
                CreateProcessW(wide(program).as_ptr(), line.as_mut_ptr(), null(), null(), 1, EXTENDED_STARTUPINFO_PRESENT, null(), folder.as_ptr(), (&raw const startup).cast(), &mut process)
            });
            unsafe { DeleteProcThreadAttributeList(list) };
            started?;
            let mut code = 1;
            unsafe {
                if WaitForSingleObject(process.hProcess, INFINITE) == WAIT_OBJECT_0 {
                    GetExitCodeProcess(process.hProcess, &mut code);
                }
                CloseHandle(process.hThread);
                CloseHandle(process.hProcess);
            }
            Ok(code as i32)
        }
    }

    fn probe(secret: &Path, port: &str) {
        let show = |what: &str, result: io::Result<()>| match result {
            Ok(()) => println!("PROBE {what}: possible"),
            Err(error) => println!("PROBE {what}: refused, {error}"),
        };
        let reach = |address: SocketAddr| TcpStream::connect_timeout(&address, Duration::from_secs(5)).map(drop);
        show("write in its own folder", std::env::current_dir().and_then(|own| std::fs::write(own.join("own.txt"), "own")));
        show("open its own file by its real name", std::env::current_dir().and_then(|own| slicer_guard::real_path(&own.join("own.txt"))).and_then(std::fs::read).map(drop));
        show("read a private file", std::fs::read(secret).map(drop));
        show("change a private file", std::fs::OpenOptions::new().append(true).open(secret).map(drop));
        show("list the home folder", secret.parent().map_or(Ok(()), |home| std::fs::read_dir(home).map(drop)));
        show("reach the internet", reach(SocketAddr::from(([1, 1, 1, 1], 443))));
        show("reach this computer", port.parse().map_err(io::Error::other).and_then(|port| reach(SocketAddr::from(([127, 0, 0, 1], port)))));
        show("start a program", Command::new("cmd.exe").args(["/c", "exit 0"]).status().map(drop));
    }

    pub fn run() -> io::Result<i32> {
        let arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
        let own = std::env::current_exe()?;
        let word = arguments.first().and_then(|word| word.to_str()).unwrap_or_default();
        if let ("probe", [_, secret, port]) = (word, &arguments[..]) {
            probe(Path::new(secret), &port.to_string_lossy());
            return Ok(0);
        }
        let container = Container::open()?;
        match (word, &arguments[..]) {
            ("folder", _) => {
                println!("{}", container.folder.display());
                Ok(0)
            }
            ("probes", _) => {
                let home = PathBuf::from(std::env::var_os("USERPROFILE").ok_or_else(|| io::Error::other("no home"))?);
                let secret = home.join("3dy-private-test.txt");
                std::fs::write(&secret, "private")?;
                let listener = TcpListener::bind("127.0.0.1:0")?;
                let words = ["probe".into(), secret.clone().into_os_string(), listener.local_addr()?.port().to_string().into()];
                println!("--- without the lock");
                Command::new(&own).args(&words).current_dir(&container.folder).status()?;
                println!("--- with the lock");
                container.may_read(own.parent().unwrap_or(&own))?;
                let code = container.start(&own, &words, false)?;
                std::fs::remove_file(secret)?;
                Ok(code)
            }
            ("start" | "start-with-children", [_, program, rest @ ..]) => {
                let program = std::path::absolute(program)?;
                container.may_read(program.parent().unwrap_or(&program))?;
                for name in ["APPDATA", "LOCALAPPDATA", "USERPROFILE", "TEMP", "TMP"] {
                    unsafe { std::env::set_var(name, &container.folder) };
                }
                container.start(&program, rest, word == "start-with-children")
            }
            _ => Err(io::Error::other("usage: locked folder | probes | start PROGRAM ARGUMENTS")),
        }
    }
}
