use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use slicer_package::Package;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use crate::link::{Address, Link};
#[cfg(test)]
use crate::place::Partial;
use crate::text::text;

pub const HOSTS: [&str; 3] = [
    "makerworld.bblmw.com",
    "public-cdn.bblmw.com",
    "or-cloud-makerlab-prod.s3-accelerate.amazonaws.com",
];

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub bytes: u64,
    pub total: Duration,
    pub silence: Duration,
    pub connect: Duration,
    pub redirects: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            bytes: 512 << 20,
            total: Duration::from_secs(20 * 60),
            silence: Duration::from_secs(30),
            connect: Duration::from_secs(15),
            redirects: 3,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Failure {
    NoConnection,
    NotTrusted,
    SentElsewhere,
    Expired,
    Refused,
    TooLarge,
    TooSlow,
    CutOff,
    NotAProject,
    Damaged,
    DiskFull,
    Disk,
    Cancelled,
}

impl Failure {
    pub fn message(self) -> String {
        text(match self {
            Self::NoConnection => "failure.no_connection",
            Self::NotTrusted => "failure.not_trusted",
            Self::SentElsewhere => "failure.sent_elsewhere",
            Self::Expired => "failure.expired",
            Self::Refused => "failure.refused",
            Self::TooLarge => "failure.too_large",
            Self::TooSlow => "failure.too_slow",
            Self::CutOff => "failure.cut_off",
            Self::NotAProject => "failure.not_a_project",
            Self::Damaged => "failure.damaged",
            Self::DiskFull => "failure.disk_full",
            Self::Disk => "failure.disk",
            Self::Cancelled => "failure.cancelled",
        })
    }

    pub fn of_disk(error: &io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Self::DiskFull,
            _ => Self::Disk,
        }
    }

    pub(crate) fn of_reading(error: &io::Error) -> Self {
        let inner = error
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<ureq::Error>());
        match (inner, error.kind()) {
            (Some(inner), _) => Self::of_request(inner),
            (None, io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => Self::TooSlow,
            _ => Self::CutOff,
        }
    }

    pub(crate) fn of_request(error: &ureq::Error) -> Self {
        match error {
            ureq::Error::Timeout(ureq::Timeout::Connect | ureq::Timeout::Resolve) => {
                Self::NoConnection
            }
            ureq::Error::Timeout(_) => Self::TooSlow,
            ureq::Error::Tls(_) | ureq::Error::Rustls(_) => Self::NotTrusted,
            ureq::Error::Io(error)
                if error
                    .get_ref()
                    .is_some_and(|inner| inner.is::<rustls::Error>()) =>
            {
                Self::NotTrusted
            }
            ureq::Error::Io(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                Self::TooSlow
            }
            ureq::Error::Protocol(_) | ureq::Error::Http(_) => Self::Refused,
            _ => Self::NoConnection,
        }
    }
}

#[derive(Debug, Default)]
pub struct Progress {
    pub received: AtomicU64,
    pub total: AtomicU64,
    pub is_cancelled: AtomicBool,
}

#[derive(Clone, Debug)]
pub struct Client {
    pub(crate) agent: ureq::Agent,
    pub(crate) limits: Limits,
}

#[expect(deprecated)]
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn configuration(limits: Limits, roots: RootCerts) -> ureq::config::Config {
    let security = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .root_certs(roots)
        .unversioned_rustls_crypto_provider(provider())
        .build();
    ureq::Agent::config_builder()
        .https_only(true)
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .proxy(None)
        .user_agent("3dy")
        .timeout_global(Some(limits.total))
        .timeout_resolve(Some(limits.connect))
        .timeout_connect(Some(limits.connect))
        .timeout_recv_response(Some(limits.silence))
        .timeout_per_read(Some(limits.silence))
        .tls_config(security)
        .build()
}

impl Default for Client {
    fn default() -> Self {
        Self::new(Limits::default())
    }
}

impl Client {
    pub fn new(limits: Limits) -> Self {
        Self {
            agent: configuration(limits, RootCerts::PlatformVerifier).into(),
            limits,
        }
    }

    #[cfg(test)]
    pub(crate) fn fetch(
        &self,
        link: &Link,
        folder: &std::path::Path,
        progress: &Progress,
    ) -> Result<std::path::PathBuf, Failure> {
        let partial = Partial::create(folder).map_err(|error| Failure::of_disk(&error))?;
        self.fetch_into(link, &partial.file, progress)?;
        partial.keep(folder, link.name()).map_err(|error| Failure::of_disk(&error))
    }

    pub fn fetch_into(&self, link: &Link, mut file: &File, progress: &Progress) -> Result<(), Failure> {
        let deadline = Instant::now() + self.limits.total;
        let mut response = self.ask(&link.address, progress)?;
        let announced = response.body().content_length();
        if announced.is_some_and(|bytes| bytes > self.limits.bytes) {
            return Err(Failure::TooLarge);
        }
        progress
            .total
            .store(announced.unwrap_or(0), Ordering::Relaxed);
        let mut body = response.body_mut().as_reader();
        let mut buffer = vec![0; 1 << 16];
        let mut received = 0;
        loop {
            if progress.is_cancelled.load(Ordering::Relaxed) {
                return Err(Failure::Cancelled);
            }
            if Instant::now() > deadline {
                return Err(Failure::TooSlow);
            }
            let count = match body.read(&mut buffer) {
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(Failure::of_reading(&error)),
            };
            if count == 0 {
                break;
            }
            received += count as u64;
            if received > self.limits.bytes {
                return Err(Failure::TooLarge);
            }
            if received == count as u64 && !buffer.starts_with(b"PK") {
                return Err(Failure::NotAProject);
            }
            file
                .write_all(&buffer[..count])
                .map_err(|error| Failure::of_disk(&error))?;
            progress.received.store(received, Ordering::Relaxed);
        }
        if announced.is_some_and(|bytes| bytes != received) {
            return Err(Failure::CutOff);
        }
        let mut bytes = Vec::with_capacity(received as usize);
        file.rewind()
            .and_then(|()| file.read_to_end(&mut bytes))
            .map_err(|error| Failure::of_disk(&error))?;
        let is_project = Package::from_bytes(bytes, &slicer_package::Limits::default()).is_ok_and(|package| {
            package
                .entries()
                .any(|entry| entry.to_ascii_lowercase().ends_with(".model"))
        });
        if !is_project {
            return Err(Failure::NotAProject);
        }
        Ok(())
    }

    fn ask(
        &self,
        address: &Address,
        progress: &Progress,
    ) -> Result<ureq::http::Response<ureq::Body>, Failure> {
        let mut address = address.clone();
        for _ in 0..=self.limits.redirects {
            if progress.is_cancelled.load(Ordering::Relaxed) {
                return Err(Failure::Cancelled);
            }
            let response = self
                .agent
                .get(address.full())
                .call()
                .map_err(|error| Failure::of_request(&error))?;
            match response.status().as_u16() {
                200 => return Ok(response),
                301 | 302 | 303 | 307 | 308 => {
                    let location = response
                        .headers()
                        .get("location")
                        .and_then(|location| location.to_str().ok())
                        .ok_or(Failure::Refused)?;
                    address = address
                        .follow(location)
                        .map_err(|_| Failure::SentElsewhere)?;
                }
                401 | 403 | 404 | 410 => return Err(Failure::Expired),
                _ => return Err(Failure::Refused),
            }
        }
        Err(Failure::Refused)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::net::{SocketAddr, TcpListener};
    use std::sync::Mutex;

    use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
    use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
    use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

    use super::*;

    #[derive(Debug)]
    struct Here(SocketAddr);

    impl Resolver for Here {
        fn resolve(
            &self,
            _: &ureq::http::Uri,
            _: &ureq::config::Config,
            _: NextTimeout,
        ) -> Result<ResolvedSocketAddrs, ureq::Error> {
            let mut found = self.empty();
            found.push(self.0);
            Ok(found)
        }
    }

    pub type Answer = Box<dyn Fn(&str, &mut dyn Write) + Send + Sync>;

    pub struct Site {
        address: SocketAddr,
        root: Vec<u8>,
        pub asked: Arc<Mutex<Vec<String>>>,
    }

    impl Site {
        pub fn start(names: &[&str], answer: Answer) -> Self {
            let made = rcgen::generate_simple_self_signed(
                names
                    .iter()
                    .map(|name| (*name).to_owned())
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            let root = made.cert.der().to_vec();
            let key =
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(made.signing_key.serialize_der()));
            let server = rustls::ServerConfig::builder_with_provider(provider())
                .with_safe_default_protocol_versions()
                .unwrap();
            let server = Arc::new(
                server
                    .with_no_client_auth()
                    .with_single_cert(vec![made.cert.der().clone()], key)
                    .unwrap(),
            );
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let asked = Arc::new(Mutex::new(Vec::new()));
            let known = Arc::clone(&asked);
            let answer = Arc::new(answer);
            std::thread::spawn(move || {
                for stream in listener.incoming().map_while(Result::ok) {
                    let (server, known, answer) =
                        (Arc::clone(&server), Arc::clone(&known), Arc::clone(&answer));
                    std::thread::spawn(move || {
                        let mut stream = rustls::StreamOwned::new(
                            rustls::ServerConnection::new(server).unwrap(),
                            stream,
                        );
                        let mut request = Vec::new();
                        let mut byte = [0];
                        while !request.ends_with(b"\r\n\r\n") {
                            if stream.read_exact(&mut byte).is_err() {
                                return;
                            }
                            request.push(byte[0]);
                        }
                        let request = String::from_utf8_lossy(&request).into_owned();
                        known.lock().unwrap().push(request.clone());
                        answer(request.split(' ').nth(1).unwrap_or_default(), &mut stream);
                        stream.conn.send_close_notify();
                        let _ = stream.flush();
                    });
                }
            });
            Self {
                address,
                root,
                asked,
            }
        }

        pub fn client(&self, limits: Limits) -> Client {
            let root = ureq::tls::Certificate::from_der(&self.root).to_owned();
            self.with_roots(limits, RootCerts::new_with_certs(&[root]))
        }

        fn with_roots(&self, limits: Limits, roots: RootCerts) -> Client {
            Client {
                agent: ureq::Agent::with_parts(
                    configuration(limits, roots),
                    DefaultConnector::default(),
                    Here(self.address),
                ),
                limits,
            }
        }
    }

    pub fn project(text: &str) -> Vec<u8> {
        let folder = Folder::new();
        let path = folder.0.join("x");
        let mut package = Package::new();
        package.set("3D/3dmodel.model", text.as_bytes().to_vec());
        package.write(&path).unwrap();
        std::fs::read(&path).unwrap()
    }

    pub fn send(stream: &mut dyn Write, body: &[u8]) {
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(body);
    }

    pub struct Folder(pub std::path::PathBuf);

    impl Folder {
        pub fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "slicer-links-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        pub fn names(&self) -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(&self.0)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    pub fn link(path: &str) -> Link {
        Link::read(&format!(
            "bambustudio://open?file=https://makerworld.bblmw.com/{path}%26name%3DVase.3mf"
        ))
        .unwrap()
    }

    fn quick() -> Limits {
        Limits {
            bytes: 100_000,
            total: Duration::from_secs(5),
            silence: Duration::from_millis(400),
            connect: Duration::from_secs(2),
            redirects: 3,
        }
    }

    fn redirect(stream: &mut dyn Write, to: &str) {
        let _ = write!(
            stream,
            "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
    }

    fn site() -> Site {
        let good = project("<model/>");
        Site::start(
            &HOSTS,
            Box::new(
                move |path, stream| match path.split('?').next().unwrap_or_default() {
                    "/good.3mf" => send(stream, &good),
                    "/other.3mf" => send(stream, &project("<model>other</model>")),
                    "/moved.3mf" => redirect(stream, "https://public-cdn.bblmw.com/good.3mf"),
                    "/away.3mf" => redirect(stream, "https://example.com/good.3mf"),
                    "/plain.3mf" => redirect(stream, "http://makerworld.bblmw.com/good.3mf"),
                    "/loop.3mf" => redirect(stream, "/loop.3mf"),
                    "/expired.3mf" => drop(write!(
                        stream,
                        "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )),
                    "/broken.3mf" => drop(write!(
                        stream,
                        "HTTP/1.1 500 Oops\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )),
                    "/page.3mf" => send(stream, b"<html>log in</html>"),
                    "/fake.3mf" => send(stream, b"PK\x03\x04 not really"),
                    "/announced.3mf" => drop(write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: 999999999999\r\nConnection: close\r\n\r\nPK"
                    )),
                    "/endless.3mf" => {
                        let _ = write!(stream, "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nPK");
                        while stream.write_all(&[7; 4096]).is_ok() {}
                    }
                    "/short.3mf" => drop(write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: 5000\r\nConnection: close\r\n\r\nPK\x03\x04"
                    )),
                    "/stalled.3mf" => {
                        let _ = write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Length: 5000\r\n\r\nPK\x03\x04"
                        );
                        let _ = stream.flush();
                        std::thread::sleep(Duration::from_secs(3));
                    }
                    "/dripping.3mf" => {
                        let _ =
                            write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: 50000\r\n\r\nPK");
                        while stream.write_all(b"x").and_then(|()| stream.flush()).is_ok() {
                            std::thread::sleep(Duration::from_millis(50));
                        }
                    }
                    _ => {}
                },
            ),
        )
    }

    #[test]
    fn a_model_is_saved_and_nothing_is_replaced() {
        let (site, folder) = (site(), Folder::new());
        let client = site.client(quick());
        let progress = Progress::default();
        let path = client
            .fetch(&link("good.3mf?exp=1"), &folder.0, &progress)
            .unwrap();
        assert_eq!(path, folder.0.join("Vase.3mf"));
        assert_eq!(
            progress.received.load(Ordering::Relaxed),
            progress.total.load(Ordering::Relaxed)
        );
        assert_eq!(
            client
                .fetch(&link("good.3mf"), &folder.0, &Progress::default())
                .unwrap(),
            path
        );
        assert_eq!(
            client
                .fetch(&link("other.3mf"), &folder.0, &Progress::default())
                .unwrap(),
            folder.0.join("Vase (2).3mf")
        );
        assert_eq!(
            client
                .fetch(&link("moved.3mf"), &folder.0, &Progress::default())
                .unwrap(),
            path
        );
        assert_eq!(std::fs::read(&path).unwrap(), project("<model/>"));
        assert_eq!(folder.names(), ["Vase (2).3mf", "Vase.3mf"]);
        let asked = site.asked.lock().unwrap();
        assert!(
            asked[0].starts_with("GET /good.3mf?exp=1 HTTP/1.1")
                && asked[0]
                    .to_lowercase()
                    .contains("host: makerworld.bblmw.com"),
            "{}",
            asked[0]
        );
        assert!(
            asked
                .iter()
                .all(|request| !request.to_lowercase().contains("cookie")
                    && !request.to_lowercase().contains("authorization"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_the_folder_is_not_followed() {
        let (site, folder, elsewhere) = (site(), Folder::new(), Folder::new());
        let target = elsewhere.0.join("target");
        std::os::unix::fs::symlink(&target, folder.0.join("Vase.3mf")).unwrap();
        let path = site
            .client(quick())
            .fetch(&link("good.3mf"), &folder.0, &Progress::default())
            .unwrap();
        assert_eq!(path, folder.0.join("Vase (2).3mf"));
        assert!(!target.exists());
    }

    #[test]
    fn failures_are_named_and_leave_nothing() {
        let (site, folder) = (site(), Folder::new());
        for (path, failure) in [
            ("away.3mf", Failure::SentElsewhere),
            ("plain.3mf", Failure::SentElsewhere),
            ("loop.3mf", Failure::Refused),
            ("expired.3mf", Failure::Expired),
            ("broken.3mf", Failure::Refused),
            ("page.3mf", Failure::NotAProject),
            ("fake.3mf", Failure::NotAProject),
            ("announced.3mf", Failure::TooLarge),
            ("endless.3mf", Failure::TooLarge),
            ("short.3mf", Failure::CutOff),
            ("stalled.3mf", Failure::TooSlow),
        ] {
            assert_eq!(
                site.client(quick())
                    .fetch(&link(path), &folder.0, &Progress::default()),
                Err(failure),
                "{path}"
            );
        }
        let hurried = Limits {
            total: Duration::from_millis(700),
            ..quick()
        };
        assert_eq!(
            site.client(hurried)
                .fetch(&link("dripping.3mf"), &folder.0, &Progress::default()),
            Err(Failure::TooSlow)
        );
        assert!(folder.names().is_empty(), "{:?}", folder.names());
        let blocked = folder.0.join("file");
        std::fs::write(&blocked, "").unwrap();
        assert_eq!(
            site.client(quick())
                .fetch(&link("good.3mf"), &blocked, &Progress::default()),
            Err(Failure::Disk)
        );
    }

    #[test]
    fn a_site_that_cannot_prove_its_name_is_not_trusted() {
        let folder = Folder::new();
        let other = Site::start(
            &["example.com"],
            Box::new(|_, stream| send(stream, &project("<model/>"))),
        );
        assert_eq!(
            other
                .client(quick())
                .fetch(&link("good.3mf"), &folder.0, &Progress::default()),
            Err(Failure::NotTrusted)
        );
        let unknown = site();
        let client = unknown.with_roots(quick(), RootCerts::PlatformVerifier);
        assert_eq!(
            client.fetch(&link("good.3mf"), &folder.0, &Progress::default()),
            Err(Failure::NotTrusted)
        );
        assert!(unknown.asked.lock().unwrap().is_empty() && folder.names().is_empty());
        let closed = Client {
            agent: ureq::Agent::with_parts(
                configuration(quick(), RootCerts::PlatformVerifier),
                DefaultConnector::default(),
                Here("127.0.0.1:1".parse().unwrap()),
            ),
            limits: quick(),
        };
        assert_eq!(
            closed.fetch(&link("good.3mf"), &folder.0, &Progress::default()),
            Err(Failure::NoConnection)
        );
    }
}
