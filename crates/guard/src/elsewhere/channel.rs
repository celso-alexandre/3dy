#![allow(unsafe_code)]

use std::io;
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde::de::DeserializeOwned;
use windows_sys::Win32::Foundation::{
    DUPLICATE_CLOSE_SOURCE, DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_MORE_DATA, ERROR_NO_DATA, ERROR_PIPE_NOT_CONNECTED, GENERIC_READ, GENERIC_WRITE,
    HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_TYPE_PIPE, GetFileType, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
};
use windows_sys::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    CreateNamedPipeW, PIPE_READMODE_MESSAGE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_MESSAGE, PeekNamedPipe, SetNamedPipeHandleState,
};
use windows_sys::Win32::System::Threading::{CreateEventW, GetCurrentProcess};

const LONGEST: usize = 128 << 10;
const MOST_FILES: usize = 2;
const HEAD: usize = 1 + MOST_FILES * 8;
const LISTENS_FOR: Duration = Duration::from_millis(100);
const LOOK_AGAIN: Duration = Duration::from_millis(4);

#[derive(Debug)]
pub struct Link {
    pipe: OwnedHandle,
    peer: Option<Arc<OwnedHandle>>,
}

fn check(answer: i32) -> io::Result<()> {
    if answer == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

fn copy(from: HANDLE, handle: HANDLE, to: HANDLE, options: u32) -> io::Result<HANDLE> {
    let mut made = null_mut();
    check(unsafe { DuplicateHandle(from, handle, to, &mut made, 0, 0, options) })?;
    Ok(made)
}

fn is_end(error: &io::Error) -> bool {
    error.raw_os_error().is_some_and(|code| [ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_NOT_CONNECTED].contains(&(code as u32)))
}

struct Waiting {
    event: OwnedHandle,
    state: Box<OVERLAPPED>,
}

impl Waiting {
    fn new() -> io::Result<Self> {
        let event = unsafe { CreateEventW(null(), 1, 0, null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut state: Box<OVERLAPPED> = Box::new(unsafe { std::mem::zeroed() });
        state.hEvent = event;
        Ok(Self { event: unsafe { OwnedHandle::from_raw_handle(event) }, state })
    }

    fn finish(self, pipe: HANDLE, started: i32) -> io::Result<usize> {
        if started == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return Err(error);
            }
        }
        let mut count = 0;
        check(unsafe { GetOverlappedResult(pipe, &*self.state, &mut count, 1) })?;
        drop(self.event);
        Ok(count as usize)
    }
}

impl Link {
    pub fn pair() -> io::Result<(Self, Self)> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let name = format!(r"\\.\pipe\LOCAL\3dy-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let size = (HEAD + LONGEST) as u32;
        let own = |handle: HANDLE| if handle == INVALID_HANDLE_VALUE { Err(io::Error::last_os_error()) } else { Ok(unsafe { OwnedHandle::from_raw_handle(handle) }) };
        let kind = PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_REJECT_REMOTE_CLIENTS;
        let first = own(unsafe { CreateNamedPipeW(name.as_ptr(), PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE, kind, 1, size, size, 0, null()) })?;
        let second = own(unsafe { CreateFileW(name.as_ptr(), GENERIC_READ | GENERIC_WRITE, 0, null(), OPEN_EXISTING, FILE_FLAG_OVERLAPPED, null_mut()) })?;
        check(unsafe { SetNamedPipeHandleState(second.as_raw_handle(), &PIPE_READMODE_MESSAGE, null(), null()) })?;
        Ok((Self { pipe: first, peer: None }, Self { pipe: second, peer: None }))
    }

    pub fn from_file(pipe: OwnedHandle) -> io::Result<Self> {
        if unsafe { GetFileType(pipe.as_raw_handle()) } != FILE_TYPE_PIPE {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(Self { pipe, peer: None })
    }

    pub(crate) fn with(mut self, process: Arc<OwnedHandle>) -> Self {
        self.peer = Some(process);
        self
    }

    pub fn to(self, alone: &super::Alone) -> Self {
        self.with(alone.process())
    }

    pub(crate) fn another(&self, pipe: OwnedHandle) -> io::Result<Self> {
        Ok(Self { peer: self.peer.clone(), ..Self::from_file(pipe)? })
    }

    pub fn into_file(self) -> OwnedHandle {
        self.pipe
    }

    fn hand_over(&self, file: BorrowedHandle) -> io::Result<HANDLE> {
        let own = unsafe { GetCurrentProcess() };
        copy(own, file.as_raw_handle(), self.peer.as_ref().map_or(own, |peer| peer.as_raw_handle()), DUPLICATE_SAME_ACCESS)
    }

    fn take(&self, handle: HANDLE) -> io::Result<OwnedHandle> {
        let handle = match &self.peer {
            Some(peer) => copy(peer.as_raw_handle(), handle, unsafe { GetCurrentProcess() }, DUPLICATE_SAME_ACCESS | DUPLICATE_CLOSE_SOURCE)?,
            None => handle,
        };
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    fn take_back(&self, handle: HANDLE) {
        let own = unsafe { GetCurrentProcess() };
        let peer = self.peer.as_ref().map_or(own, |peer| peer.as_raw_handle());
        unsafe { DuplicateHandle(peer, handle, null_mut(), null_mut(), 0, 0, DUPLICATE_CLOSE_SOURCE) };
    }

    pub fn send(&self, value: &impl Serialize, files: &[BorrowedHandle]) -> io::Result<()> {
        let text = serde_json::to_vec(value)?;
        if text.len() > LONGEST || files.len() > MOST_FILES {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut given = Vec::new();
        for file in files {
            match self.hand_over(*file) {
                Ok(handle) => given.push(handle),
                Err(error) => {
                    given.into_iter().for_each(|handle| self.take_back(handle));
                    return Err(error);
                }
            }
        }
        let mut bytes = vec![0; HEAD];
        bytes[0] = given.len() as u8;
        for (place, handle) in bytes[1..].chunks_exact_mut(8).zip(&given) {
            place.copy_from_slice(&(*handle as u64).to_le_bytes());
        }
        bytes.extend(text);
        let sent = self.write(&bytes);
        if sent.is_err() {
            given.into_iter().for_each(|handle| self.take_back(handle));
        }
        sent
    }

    fn write(&self, bytes: &[u8]) -> io::Result<()> {
        let mut waiting = Waiting::new()?;
        let pipe = self.pipe.as_raw_handle();
        let started = unsafe { WriteFile(pipe, bytes.as_ptr(), bytes.len() as u32, null_mut(), &mut *waiting.state) };
        let written = waiting.finish(pipe, started).map_err(|error| if is_end(&error) { io::ErrorKind::BrokenPipe.into() } else { error })?;
        if written == bytes.len() { Ok(()) } else { Err(io::ErrorKind::WriteZero.into()) }
    }

    fn read(&self, bytes: &mut [u8]) -> io::Result<usize> {
        let mut waiting = Waiting::new()?;
        let pipe = self.pipe.as_raw_handle();
        let started = unsafe { ReadFile(pipe, bytes.as_mut_ptr(), bytes.len() as u32, null_mut(), &mut *waiting.state) };
        waiting.finish(pipe, started)
    }

    pub fn receive<T: DeserializeOwned>(&self) -> io::Result<Option<(T, Vec<OwnedHandle>)>> {
        let mut bytes = vec![0; HEAD + LONGEST];
        let count = match self.read(&mut bytes) {
            Ok(count) => count,
            Err(error) if is_end(&error) => return Ok(None),
            Err(error) if error.raw_os_error() == Some(ERROR_MORE_DATA as i32) => {
                while self.read(&mut bytes).is_err_and(|error| error.raw_os_error() == Some(ERROR_MORE_DATA as i32)) {}
                return Err(io::ErrorKind::InvalidData.into());
            }
            Err(error) => return Err(error),
        };
        if count < HEAD || usize::from(bytes[0]) > MOST_FILES {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let handles = bytes[1..HEAD].chunks_exact(8).take(bytes[0].into()).map(|place| u64::from_le_bytes(place.try_into().unwrap_or_default()) as usize as HANDLE);
        let files = handles.map(|handle| self.take(handle)).collect::<io::Result<_>>()?;
        Ok(Some((serde_json::from_slice(&bytes[HEAD..count])?, files)))
    }

    pub fn is_ready(&self, time: Duration) -> io::Result<bool> {
        let start = Instant::now();
        loop {
            let mut waiting = 0;
            match check(unsafe { PeekNamedPipe(self.pipe.as_raw_handle(), null_mut(), 0, null_mut(), &mut waiting, null_mut()) }) {
                Ok(()) if waiting > 0 => return Ok(true),
                Err(error) if is_end(&error) => return Ok(true),
                Err(error) => return Err(error),
                Ok(()) => {}
            }
            let Some(left) = time.checked_sub(start.elapsed()).filter(|left| !left.is_zero()) else { return Ok(false) };
            std::thread::sleep(left.min(LOOK_AGAIN));
        }
    }
}

pub fn bridge(one: &Link, other: &Link) {
    let is_done = AtomicBool::new(false);
    let carry = |from: &Link, to: &Link| {
        while !is_done.load(Ordering::Acquire) {
            match from.is_ready(LISTENS_FOR) {
                Ok(false) => continue,
                Ok(true) => {}
                Err(_) => break,
            }
            let Ok(Some((value, files))) = from.receive::<serde_json::Value>() else { break };
            let files: Vec<BorrowedHandle> = files.iter().map(AsHandle::as_handle).collect();
            if to.send(&value, &files).is_err() {
                break;
            }
        }
        is_done.store(true, Ordering::Release);
    };
    std::thread::scope(|scope| {
        scope.spawn(|| carry(one, other));
        carry(other, one);
    });
}

impl AsHandle for Link {
    fn as_handle(&self) -> BorrowedHandle<'_> {
        self.pipe.as_handle()
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use super::*;

    fn own_process() -> Arc<OwnedHandle> {
        let own = unsafe { GetCurrentProcess() };
        Arc::new(unsafe { OwnedHandle::from_raw_handle(copy(own, own, own, DUPLICATE_SAME_ACCESS).expect("a process")) })
    }

    fn a_file(text: &[u8]) -> std::fs::File {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!("3dy-wire-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::File::create(&path).expect("made").write_all(text).expect("written");
        std::fs::File::open(&path).expect("opened")
    }

    #[test]
    fn values_and_files_arrive_together_even_when_closed_at_once() {
        for (first, second) in [(false, false), (true, false), (false, true)] {
            let (own, other) = Link::pair().expect("a pair");
            let own = if first { own.with(own_process()) } else { own };
            let other = if second { other.with(own_process()) } else { other };
            let file = a_file(b"inside");
            own.send(&("word", 5), &[file.as_handle()]).expect("sent");
            drop(file);
            assert!(other.is_ready(Duration::from_secs(1)).expect("polled"));
            let ((word, number), files): ((String, u32), _) = other.receive().expect("received").expect("not the end");
            let mut text = String::new();
            std::fs::File::from(files.into_iter().next().expect("a file")).read_to_string(&mut text).expect("read");
            assert_eq!((word.as_str(), number, text.as_str()), ("word", 5, "inside"));
            assert!(!other.is_ready(Duration::from_millis(1)).expect("polled"));
            drop(own);
            assert!(other.receive::<u32>().expect("the end").is_none());
        }
    }

    #[test]
    fn a_channel_travels_through_a_channel() {
        let (own, other) = Link::pair().expect("a pair");
        let (inner, given) = Link::pair().expect("a pair");
        own.send(&"take it", &[given.as_handle()]).expect("sent");
        drop(given);
        let (_, links) = other.receive::<String>().expect("received").expect("not the end");
        let given = other.another(links.into_iter().next().expect("a link")).expect("a link");
        given.send(&7, &[]).expect("sent");
        assert_eq!(inner.receive::<u32>().expect("received").expect("a value").0, 7);
        assert!(Link::from_file(a_file(b"").into()).is_err());
    }

    #[test]
    fn a_bridge_carries_both_ways_and_ends_with_either_side() {
        for ends_first in [true, false] {
            let ((left, one), (other, right)) = (Link::pair().expect("a pair"), Link::pair().expect("a pair"));
            let bridging = std::thread::spawn(move || bridge(&one, &other));
            left.send(&"there", &[a_file(b"a").as_handle()]).expect("sent");
            let (text, files) = right.receive::<String>().expect("received").expect("a value");
            assert_eq!((text.as_str(), files.len()), ("there", 1));
            right.send(&"back", &[]).expect("sent");
            assert_eq!(left.receive::<String>().expect("received").expect("a value").0, "back");
            let left_over = if ends_first { drop(left); right } else { drop(right); left };
            bridging.join().expect("it ends");
            assert!(left_over.receive::<u32>().expect("the end").is_none());
        }
    }

    #[test]
    fn what_was_sent_before_the_end_still_arrives() {
        for swapped in [false, true] {
            let (first, second) = Link::pair().expect("a pair");
            let (own, other) = if swapped { (second, first) } else { (first, second) };
            own.send(&1, &[]).expect("sent");
            own.send(&2, &[]).expect("sent");
            drop(own);
            let next = || other.receive::<u32>().expect("received").map(|(value, _)| value);
            assert_eq!([next(), next(), next()], [Some(1), Some(2), None]);
            assert!(other.is_ready(Duration::ZERO).expect("the end is news") && other.send(&3, &[]).is_err());
        }
    }

    #[test]
    fn one_side_can_speak_while_it_listens() {
        let (own, other) = Link::pair().expect("a pair");
        let own = Arc::new(own);
        let listener = Arc::clone(&own);
        let heard = std::thread::spawn(move || listener.receive::<u32>().expect("received").map(|(value, _)| value));
        std::thread::sleep(Duration::from_millis(80));
        own.send(&"stop", &[]).expect("sent while listening");
        assert_eq!(other.receive::<String>().expect("received").expect("a value").0, "stop");
        other.send(&9, &[]).expect("sent");
        assert_eq!(heard.join().expect("heard"), Some(9));
    }

    #[test]
    fn large_and_broken_messages_are_refused_and_the_next_one_arrives() {
        let (own, other) = Link::pair().expect("a pair");
        assert!(own.send(&"x".repeat(LONGEST), &[]).is_err());
        let sender = std::thread::spawn(move || {
            own.write(&vec![0; 3 * (HEAD + LONGEST)]).expect("sent");
            own.write(&[9; HEAD]).expect("sent");
            own.write(b"short").expect("sent");
            own.send(&"x".repeat(LONGEST - 2), &[]).expect("sent");
        });
        for _ in 0..3 {
            assert!(other.receive::<String>().is_err());
        }
        assert_eq!(other.receive::<String>().expect("received").expect("a value").0.len(), LONGEST - 2);
        sender.join().expect("sent");
    }
}
