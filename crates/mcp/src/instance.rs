use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, BufReader, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use slicer_guard::OnlyForMe;

use crate::address::Address;
use crate::link::{Frame, encode, read_frame, tagged};
use crate::stream::{UnixListener, UnixStream};
use crate::text::say;

const WINDOW_TIME: Duration = Duration::from_secs(30);
const HANDOVER_TIME: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub struct Owner {
    pub(crate) listener: UnixListener,
    pub(crate) lock: File,
}

#[derive(Debug)]
pub enum Claim {
    First(Owner),
    AlreadyRunning,
}

pub fn claim(address: &Address) -> io::Result<Claim> {
    let lock = OpenOptions::new().write(true).create(true).truncate(false).only_for_me().open(address.lock())?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Ok(Claim::AlreadyRunning),
        Err(TryLockError::Error(error)) => return Err(error),
    }
    let socket = address.socket();
    match std::fs::remove_file(&socket) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let listener = UnixListener::bind(&socket)?;
    #[cfg(unix)]
    std::fs::set_permissions(&socket, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    Ok(Claim::First(Owner { listener, lock }))
}

#[derive(Debug, PartialEq, Eq)]
pub enum Handed {
    Shown { refused: Vec<String> },
    TakeOver,
}

pub fn own_displays() -> Vec<String> {
    let own = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty()).map(|value| format!("{name}={value}"));
    ["WAYLAND_DISPLAY", "DISPLAY"].into_iter().filter_map(own).collect()
}

pub fn hand_over(address: &Address, files: &[PathBuf], links: &[String], activation: Option<&str>, wants_window: bool) -> io::Result<Handed> {
    let deadline = Instant::now() + HANDOVER_TIME;
    let stream = loop {
        match address.connect() {
            Ok(stream) => break stream,
            Err(error) if Instant::now() > deadline => return Err(error),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    let is_usable = |file: &&PathBuf| crate::folders::is_openable(file) && slicer_guard::is_file(file);
    let (files, refused): (Vec<&PathBuf>, Vec<&PathBuf>) = files.iter().partition(is_usable);
    let refused = refused.into_iter().map(|file| say!("error.cannot_open", file = file.display())).collect();
    let files: Vec<Value> = files
        .iter()
        .map(|file| std::path::absolute(file).unwrap_or_else(|_| file.to_path_buf()).to_string_lossy().into())
        .collect();
    let mut writer = stream.try_clone()?;
    writer.write_all(&encode(
        &json!({"hello": {"role": "launcher", "session": "", "version": env!("CARGO_PKG_VERSION")}}),
    ))?;
    writer.write_all(&encode(&json!({"launch": {"files": files, "links": links, "activation": activation, "window": wants_window, "displays": own_displays()}})))?;
    let launched = wait_for(stream, "launched")?;
    if launched["failed"].as_bool().unwrap_or(false) {
        return Err(io::Error::other("the running 3dy could not open its window"));
    }
    Ok(if launched["take_over"].as_bool().unwrap_or(false) { Handed::TakeOver } else { Handed::Shown { refused } })
}

fn wait_for(stream: UnixStream, tag: &str) -> io::Result<Value> {
    stream.set_read_timeout(Some(WINDOW_TIME))?;
    let mut reader = BufReader::new(stream);
    while let Some(frame) = read_frame(&mut reader, 1 << 20)? {
        let Frame::Line(line) = frame else { continue };
        let value: Value = serde_json::from_slice(&line)?;
        if let Some(answer) = tagged(&value, tag) {
            return Ok(answer.clone());
        }
    }
    Err(io::ErrorKind::UnexpectedEof.into())
}
