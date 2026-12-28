use std::io;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use slicer_guard::Owned;
use serde::{Deserialize, Serialize};
use slicer_guard::Link;

use crate::model::Model;

const CONNECT_TIME: Duration = Duration::from_secs(8);
const ANSWER_TIME: Duration = Duration::from_secs(12);
const MOST_MEMORY: u64 = 64 << 20;

pub trait Sockets: Send + Sync {
    fn open(&self, port: u16) -> io::Result<TcpStream>;
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Doors {
    pub address: Ipv4Addr,
    pub model: Model,
}

pub fn is_at_home(address: Ipv4Addr) -> bool {
    address.is_private() || address.is_link_local()
}

pub fn serve_gate(link: Owned) -> Result<(), Box<dyn std::error::Error>> {
    let link = Link::from_file(link)?;
    let Some((doors, files)) = link.receive::<Doors>()? else { return Err("the host said nothing".into()) };
    if !is_at_home(doors.address) && !doors.address.is_loopback() {
        return Err("the address is not at home".into());
    }
    let ports = doors.model.ports();
    slicer_guard::enter_for_ports(MOST_MEMORY, &ports.all())?;
    let worker = Link::from_file(files.into_iter().next().ok_or("no worker")?)?;
    drop(link);
    open_for(&worker, &doors)?;
    Ok(())
}

pub(crate) fn open_for(worker: &Link, doors: &Doors) -> io::Result<()> {
    if !is_at_home(doors.address) && !doors.address.is_loopback() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let ports = doors.model.ports();
    while let Some((port, _)) = worker.receive::<u16>()? {
        let opened = if ports.allows(port) {
            TcpStream::connect_timeout(&SocketAddr::from((doors.address, port)), CONNECT_TIME)
        } else {
            Err(io::ErrorKind::PermissionDenied.into())
        };
        match opened {
            Ok(stream) => worker.send(&true, &[slicer_guard::of_stream(&stream)?])?,
            Err(_) => worker.send(&false, &[])?,
        }
    }
    Ok(())
}

pub struct ThroughGate(Mutex<Link>);

impl ThroughGate {
    pub fn new(link: Link) -> Self {
        Self(Mutex::new(link))
    }
}

impl Sockets for ThroughGate {
    fn open(&self, port: u16) -> io::Result<TcpStream> {
        let gate = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        gate.send(&port, &[])?;
        if !gate.is_ready(ANSWER_TIME)? {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let (_, files) = gate.receive::<bool>()?.ok_or(io::ErrorKind::UnexpectedEof)?;
        let stream = files.into_iter().next().ok_or(io::ErrorKind::ConnectionRefused)?;
        slicer_guard::into_stream(stream)
    }
}
