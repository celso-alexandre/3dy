use std::io;
use std::net::TcpStream;
#[cfg(unix)]
pub use std::os::fd::{BorrowedFd as Borrowed, OwnedFd as Owned};
#[cfg(windows)]
pub use std::os::windows::io::{BorrowedHandle as Borrowed, OwnedHandle as Owned};

pub trait AsOwn {
    fn as_own(&self) -> Borrowed<'_>;
}

#[cfg(unix)]
impl<T: std::os::fd::AsFd> AsOwn for T {
    fn as_own(&self) -> Borrowed<'_> {
        self.as_fd()
    }
}

#[cfg(windows)]
impl<T: std::os::windows::io::AsHandle> AsOwn for T {
    fn as_own(&self) -> Borrowed<'_> {
        self.as_handle()
    }
}

#[cfg(unix)]
pub fn of_stream(stream: &TcpStream) -> io::Result<Borrowed<'_>> {
    Ok(stream.as_own())
}

#[cfg(unix)]
pub fn into_stream(own: Owned) -> io::Result<TcpStream> {
    Ok(own.into())
}

#[cfg(windows)]
pub fn of_stream(_: &TcpStream) -> io::Result<Borrowed<'_>> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(windows)]
pub fn into_stream(_: Owned) -> io::Result<TcpStream> {
    Err(io::ErrorKind::Unsupported.into())
}
