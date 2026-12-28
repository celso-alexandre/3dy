#[cfg(target_os = "linux")]
#[path = "linux/sandbox.rs"]
mod linux;
#[cfg(windows)]
#[path = "windows/sandbox.rs"]
mod windows;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    linux::main()
}

#[cfg(windows)]
fn main() {
    windows::main();
}

#[cfg(target_os = "macos")]
fn main() {}
