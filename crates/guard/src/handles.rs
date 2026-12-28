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
#[allow(unsafe_code)]
pub fn of_stream(stream: &TcpStream) -> io::Result<Borrowed<'_>> {
    use std::os::windows::io::AsRawSocket;
    Ok(unsafe { Borrowed::borrow_raw(stream.as_raw_socket() as _) })
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub fn into_stream(own: Owned) -> io::Result<TcpStream> {
    use std::os::windows::io::{FromRawSocket, IntoRawHandle};
    use std::sync::OnceLock;
    use windows_sys::Win32::Networking::WinSock::{WSADATA, WSAStartup};
    static STARTED: OnceLock<i32> = OnceLock::new();
    let answer = *STARTED.get_or_init(|| unsafe { WSAStartup(0x0202, &mut std::mem::zeroed::<WSADATA>()) });
    if answer != 0 {
        return Err(io::Error::from_raw_os_error(answer));
    }
    let stream = unsafe { TcpStream::from_raw_socket(own.into_raw_handle() as _) };
    stream.peer_addr()?;
    Ok(stream)
}
