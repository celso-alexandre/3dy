use sha2::{Digest, Sha256};

pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

pub fn of(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))[..32].to_owned()
}

#[derive(Default)]
pub struct Running {
    state: Sha256,
    pending: Vec<u8>,
}

impl Running {
    pub fn add(&mut self, bytes: &[u8]) {
        self.pending.extend_from_slice(bytes);
        if self.pending.len() > 1 << 16 {
            self.state.update(&self.pending);
            self.pending.clear();
        }
    }

    pub fn finish(mut self) -> String {
        self.state.update(&self.pending);
        hex(&self.state.finalize())[..32].to_owned()
    }
}
