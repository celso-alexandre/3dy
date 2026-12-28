use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::time::Duration;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::net::{
    AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer, SendAncillaryMessage,
    SendFlags, SocketFlags, SocketType, recvmsg, sendmsg, socketpair,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

const LONGEST: usize = 128 << 10;
const MOST_FILES: usize = 2;

#[derive(Debug)]
pub struct Link(OwnedFd);

impl Link {
    pub fn pair() -> io::Result<(Self, Self)> {
        let (own, other) = socketpair(AddressFamily::UNIX, SocketType::SEQPACKET, SocketFlags::CLOEXEC, None)?;
        Ok((Self(own), Self(other)))
    }

    pub fn from_file(file: OwnedFd) -> io::Result<Self> {
        if rustix::net::sockopt::socket_type(&file)? != SocketType::SEQPACKET {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(Self(file))
    }

    pub(crate) fn another(&self, file: OwnedFd) -> io::Result<Self> {
        Self::from_file(file)
    }

    pub fn into_file(self) -> OwnedFd {
        self.0
    }

    pub fn send(&self, value: &impl Serialize, files: &[BorrowedFd]) -> io::Result<()> {
        let bytes = serde_json::to_vec(value)?;
        if bytes.len() > LONGEST || files.len() > MOST_FILES {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MOST_FILES))];
        let mut extra = SendAncillaryBuffer::new(&mut space);
        if !files.is_empty() && !extra.push(SendAncillaryMessage::ScmRights(files)) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        sendmsg(&self.0, &[IoSlice::new(&bytes)], &mut extra, SendFlags::NOSIGNAL)?;
        Ok(())
    }

    pub fn receive<T: DeserializeOwned>(&self) -> io::Result<Option<(T, Vec<OwnedFd>)>> {
        let mut bytes = vec![0; LONGEST];
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MOST_FILES))];
        let mut extra = RecvAncillaryBuffer::new(&mut space);
        let received = loop {
            match recvmsg(&self.0, &mut [IoSliceMut::new(&mut bytes)], &mut extra, RecvFlags::CMSG_CLOEXEC) {
                Err(rustix::io::Errno::INTR) => {}
                other => break other?,
            }
        };
        let files: Vec<OwnedFd> = extra
            .drain()
            .filter_map(|message| if let RecvAncillaryMessage::ScmRights(files) = message { Some(files) } else { None })
            .flatten()
            .collect();
        if received.bytes == 0 {
            return Ok(None);
        }
        if received.flags.intersects(ReturnFlags::TRUNC | ReturnFlags::CTRUNC) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Some((serde_json::from_slice(&bytes[..received.bytes])?, files)))
    }

    pub fn is_ready(&self, time: Duration) -> io::Result<bool> {
        let time = Timespec { tv_sec: time.as_secs() as i64, tv_nsec: time.subsec_nanos().into() };
        let mut waited = [PollFd::new(&self.0, PollFlags::IN)];
        match poll(&mut waited, Some(&time)) {
            Err(rustix::io::Errno::INTR) => Ok(false),
            count => Ok(count? > 0),
        }
    }
}

impl AsFd for Link {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use super::*;

    #[test]
    fn values_and_files_arrive_together() {
        let (own, other) = Link::pair().expect("a pair");
        let path = std::env::temp_dir().join(format!("3dy-wire-{}", std::process::id()));
        std::fs::File::create(&path).expect("made").write_all(b"inside").expect("written");
        let file = std::fs::File::open(&path).expect("opened");
        std::fs::remove_file(&path).expect("removed");
        own.send(&("word", 5), &[file.as_fd()]).expect("sent");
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
