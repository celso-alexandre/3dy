use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::download::{Client, Failure, Limits, Progress};

const HOME: &str = "https://huggingface.co";
const SET: &str = "/ilintar/trellis2-gguf/resolve/b351a711f70feb136c98297c501a69b28586e594/q8/";
const HOST: &str = "huggingface.co";
const STORES: &str = ".hf.co";
const LONGEST_ADDRESS: usize = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelFile {
    pub name: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
}

pub const TRELLIS: [ModelFile; 10] = [
    ModelFile { name: "birefnet.gguf", bytes: 882749024, sha256: "10c5dd4dcac904cf81c9a16180eb66f167dd52ab55867f54a44567b0b2babbc1" },
    ModelFile { name: "dinov3.gguf", bytes: 323657920, sha256: "0dd4ffd4b46a248f5b7d49c35275d68461fbf73f57ddb4c1fa8afb4f7bb45a0d" },
    ModelFile { name: "shape_dec.gguf", bytes: 881361568, sha256: "0de7c7a675022dd8696d526a9279e5a50b2a35c8a79452f434a72dc53d40f169" },
    ModelFile { name: "shape_flow_1024.gguf", bytes: 1376125952, sha256: "997e9fc10ab95fda11c4cd1cbaf425101980ac36a2ef80e9c83e0b9c4bfc9680" },
    ModelFile { name: "shape_flow_512.gguf", bytes: 1376125952, sha256: "29b639f4ff22ded8f91b619376a835f64b9874b0ebcadb9ac6c305195bf5d1f9" },
    ModelFile { name: "ss_dec.gguf", bytes: 147379392, sha256: "2790b5eecb261cc877d9bf175ce2bd6dd48cd65be8c042c5f5bc023dfca01cf7" },
    ModelFile { name: "ss_flow.gguf", bytes: 1376059040, sha256: "ea6d8a42b20661a5c6a52e5ffbdc1df7aca9b212792193873b418c69f871422c" },
    ModelFile { name: "tex_dec.gguf", bytes: 881344576, sha256: "88b4fced46455e02f316664d5c43584a311921dd9a1cdc1b7b7d981cca9214d4" },
    ModelFile { name: "tex_flow_1024.gguf", bytes: 1376178176, sha256: "cb2cb3aee74ba09c018f918ed8c146bc7e4f96335b61fa0d1fc1ff1a7811e6da" },
    ModelFile { name: "tex_flow_512.gguf", bytes: 1376178176, sha256: "389a2cbdda59d53b21e5989650d9d36b7ac603266eaef06712cd07a9fc377210" },
];

pub fn model_limits() -> Limits {
    Limits { bytes: 2 << 30, total: Duration::from_secs(6 * 3600), ..Limits::default() }
}

fn is_trusted(address: &str) -> bool {
    let Some(rest) = address.strip_prefix("https://").filter(|_| address.len() <= LONGEST_ADDRESS && address.bytes().all(|byte| byte.is_ascii_graphic())) else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let is_plain = host.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b".-".contains(&byte));
    is_plain && (host == HOST || host.ends_with(STORES) && !host.starts_with('.'))
}

fn hash_what_is_there(mut target: &File, progress: &Progress) -> Result<Sha256, Failure> {
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1 << 20];
    target.rewind().map_err(|error| Failure::of_disk(&error))?;
    loop {
        if progress.is_cancelled.load(Ordering::Relaxed) {
            return Err(Failure::Cancelled);
        }
        match target.read(&mut buffer) {
            Ok(0) => return Ok(hash),
            Ok(count) => hash.update(&buffer[..count]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(Failure::of_disk(&error)),
        }
    }
}

fn is_whole(hash: Sha256, file: &ModelFile) -> bool {
    hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect::<String>() == file.sha256
}

fn empty(mut target: &File) -> Result<(), Failure> {
    target.set_len(0).and_then(|()| target.rewind()).map_err(|error| Failure::of_disk(&error))
}

impl Client {
    pub fn fetch_model(&self, file: &ModelFile, mut target: &File, progress: &Progress) -> Result<(), Failure> {
        let deadline = Instant::now() + self.limits.total;
        progress.total.store(file.bytes, Ordering::Relaxed);
        let mut have = target.metadata().map_err(|error| Failure::of_disk(&error))?.len();
        if have > file.bytes {
            empty(target)?;
            have = 0;
        }
        let mut hash = hash_what_is_there(target, progress)?;
        if have < file.bytes {
            let mut response = self.ask_for_model(&format!("{HOME}{SET}{}", file.name), have, progress)?;
            let begins = response.headers().get("content-range").and_then(|range| range.to_str().ok()).and_then(|range| range.strip_prefix("bytes ")?.split('-').next()?.parse::<u64>().ok());
            if have > 0 && (response.status().as_u16() != 206 || begins != Some(have)) {
                empty(target)?;
                (have, hash) = (0, Sha256::new());
                if response.status().as_u16() == 206 {
                    return Err(Failure::Refused);
                }
            }
            target.seek(SeekFrom::Start(have)).map_err(|error| Failure::of_disk(&error))?;
            let mut body = response.body_mut().as_reader();
            let mut buffer = vec![0; 1 << 18];
            loop {
                progress.received.store(have, Ordering::Relaxed);
                if progress.is_cancelled.load(Ordering::Relaxed) {
                    return Err(Failure::Cancelled);
                }
                if Instant::now() > deadline {
                    return Err(Failure::TooSlow);
                }
                let count = match body.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(count) => count,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => return Err(Failure::of_reading(&error)),
                };
                have += count as u64;
                if have > file.bytes {
                    empty(target)?;
                    return Err(Failure::Damaged);
                }
                target.write_all(&buffer[..count]).map_err(|error| Failure::of_disk(&error))?;
                hash.update(&buffer[..count]);
            }
        }
        if have < file.bytes {
            return Err(Failure::CutOff);
        }
        if !is_whole(hash, file) {
            empty(target)?;
            return Err(Failure::Damaged);
        }
        target.sync_all().map_err(|error| Failure::of_disk(&error))
    }

    fn ask_for_model(&self, address: &str, have: u64, progress: &Progress) -> Result<ureq::http::Response<ureq::Body>, Failure> {
        let mut address = address.to_owned();
        for _ in 0..=self.limits.redirects {
            if progress.is_cancelled.load(Ordering::Relaxed) {
                return Err(Failure::Cancelled);
            }
            if !is_trusted(&address) {
                return Err(Failure::SentElsewhere);
            }
            let request = self.agent.get(&address);
            let request = if have > 0 { request.header("range", format!("bytes={have}-")) } else { request };
            let response = request.call().map_err(|error| Failure::of_request(&error))?;
            match response.status().as_u16() {
                200 | 206 => return Ok(response),
                301 | 302 | 303 | 307 | 308 => {
                    let location = response.headers().get("location").and_then(|location| location.to_str().ok()).ok_or(Failure::Refused)?;
                    address = if location.starts_with('/') && !location.starts_with("//") { format!("{HOME}{location}") } else { location.to_owned() };
                }
                401 | 403 | 404 | 410 => return Err(Failure::Expired),
                _ => return Err(Failure::Refused),
            }
        }
        Err(Failure::Refused)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::download::tests::{Folder, Site, send};

    const TEXT: &[u8] = b"a small model";
    const SMALL: ModelFile = ModelFile { name: "small.gguf", bytes: 13, sha256: "a50fd29b7e23f0572fc34e254545cdc67c13a8bc3265cd133cb69a4a2bb629e6" };

    fn target(folder: &Folder, before: &[u8]) -> File {
        let path = folder.0.join("small.gguf");
        std::fs::write(&path, before).expect("written");
        File::options().read(true).write(true).open(path).expect("open")
    }

    fn content(folder: &Folder) -> Vec<u8> {
        std::fs::read(folder.0.join("small.gguf")).expect("there")
    }

    #[test]
    fn only_the_site_and_its_stores_are_trusted() {
        for address in ["https://huggingface.co/a", "https://us.aws.cdn.hf.co/a?b=c", "https://cas-bridge.xethub.hf.co/x"] {
            assert!(is_trusted(address), "{address}");
        }
        for address in ["http://huggingface.co/a", "https://huggingface.co.evil.com/", "https://evil.com/huggingface.co", "https://a@huggingface.co/", "https://huggingface.co:8443/", "https://evilhf.co/", "https://.hf.co/"] {
            assert!(!is_trusted(address), "{address}");
        }
    }

    #[test]
    fn the_list_is_whole() {
        assert_eq!(TRELLIS.iter().map(|file| file.bytes).sum::<u64>(), 9_997_159_776);
        assert!(TRELLIS.iter().all(|file| file.sha256.len() == 64 && file.bytes < model_limits().bytes && !file.name.contains('/')));
    }

    #[test]
    fn a_model_arrives_through_the_store_and_is_checked() {
        let site = Site::start(&["huggingface.co", "us.aws.cdn.hf.co"], Box::new(|path, stream| {
            if path.starts_with("/ilintar") {
                let _ = write!(stream, "HTTP/1.1 302 Found\r\nLocation: https://us.aws.cdn.hf.co/x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            } else {
                send(stream, TEXT);
            }
        }));
        let folder = Folder::new();
        site.client(model_limits()).fetch_model(&SMALL, &target(&folder, b""), &Progress::default()).expect("whole");
        assert_eq!(content(&folder), TEXT);
    }

    #[test]
    fn a_model_that_was_cut_off_goes_on_where_it_stopped() {
        let site = Site::start(&["huggingface.co"], Box::new(|_, stream| {
            let _ = write!(stream, "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 8-12/13\r\nContent-Length: 5\r\nConnection: close\r\n\r\n");
            let _ = stream.write_all(&TEXT[8..]);
        }));
        let folder = Folder::new();
        site.client(model_limits()).fetch_model(&SMALL, &target(&folder, &TEXT[..8]), &Progress::default()).expect("whole");
        assert_eq!(content(&folder), TEXT);
    }

    #[test]
    fn a_site_that_cannot_go_on_starts_again() {
        let site = Site::start(&["huggingface.co"], Box::new(|_, stream| send(stream, TEXT)));
        let folder = Folder::new();
        site.client(model_limits()).fetch_model(&SMALL, &target(&folder, b"a sm"), &Progress::default()).expect("whole");
        assert_eq!(content(&folder), TEXT);
    }

    #[test]
    fn a_changed_model_is_thrown_away() {
        for answer in [&b"a other model"[..], b"a small model and more"] {
            let site = Site::start(&["huggingface.co"], Box::new(move |_, stream| send(stream, answer)));
            let folder = Folder::new();
            let result = site.client(model_limits()).fetch_model(&SMALL, &target(&folder, b""), &Progress::default());
            assert_eq!((result, content(&folder)), (Err(Failure::Damaged), Vec::new()));
        }
    }

    #[test]
    fn a_whole_file_needs_no_connection_and_a_strange_store_is_refused() {
        let site = Site::start(&["huggingface.co"], Box::new(|_, stream| {
            let _ = write!(stream, "HTTP/1.1 302 Found\r\nLocation: https://evil.com/x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }));
        let (folder, client) = (Folder::new(), site.client(model_limits()));
        client.fetch_model(&SMALL, &target(&folder, TEXT), &Progress::default()).expect("whole");
        assert!(site.asked.lock().expect("whole").is_empty());
        assert_eq!(client.fetch_model(&SMALL, &target(&folder, b""), &Progress::default()), Err(Failure::SentElsewhere));
    }
}
