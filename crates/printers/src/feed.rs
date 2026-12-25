use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

use sha2::{Digest, Sha256};

use crate::driver::Moved;
use crate::model::Reason;
use crate::tls::hexadecimal;

const TELL_EVERY: u64 = 256 << 10;

pub struct Feed {
    file: File,
    bytes: u64,
    sent: u64,
    told: u64,
    wanted: String,
    digest: Sha256,
    progress: Sender<Moved>,
    is_cancelled: Arc<AtomicBool>,
}

impl Feed {
    pub fn new(mut file: File, bytes: u64, wanted: &str, progress: Sender<Moved>, is_cancelled: Arc<AtomicBool>) -> Result<Self, Reason> {
        let changed = |_| Reason::FileChanged;
        let found = file.metadata().map_err(changed)?;
        if !found.is_file() || found.len() != bytes || bytes == 0 {
            return Err(Reason::FileChanged);
        }
        let mut digest = Sha256::new();
        file.seek(SeekFrom::Start(0)).map_err(changed)?;
        std::io::copy(&mut file, &mut Hashing(&mut digest)).map_err(changed)?;
        if hexadecimal(&digest.finalize()) != wanted {
            return Err(Reason::FileChanged);
        }
        file.seek(SeekFrom::Start(0)).map_err(changed)?;
        Ok(Self { file, bytes, sent: 0, told: 0, wanted: wanted.to_owned(), digest: Sha256::new(), progress, is_cancelled })
    }

    pub fn next(&mut self, part: &mut [u8]) -> Result<usize, Reason> {
        if self.is_cancelled.load(Ordering::Acquire) {
            return Err(Reason::Cancelled);
        }
        let most = part.len().min(usize::try_from(self.bytes - self.sent).unwrap_or(usize::MAX));
        let count = self.file.read(&mut part[..most]).map_err(|_| Reason::FileChanged)?;
        if count == 0 && self.sent < self.bytes {
            return Err(Reason::FileChanged);
        }
        self.digest.update(&part[..count]);
        self.sent += count as u64;
        if self.sent == self.bytes && count > 0 && hexadecimal(&self.digest.clone().finalize()) != self.wanted {
            return Err(Reason::FileChanged);
        }
        if self.sent - self.told >= TELL_EVERY || self.sent == self.bytes && count > 0 {
            self.told = self.sent;
            let _ = self.progress.send(Moved::Sent(self.sent));
        }
        Ok(count)
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }
}

struct Hashing<'a>(&'a mut Sha256);

impl std::io::Write for Hashing<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
