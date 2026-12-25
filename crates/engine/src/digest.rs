const SHIFTS: [[u32; 4]; 4] = [[7, 12, 17, 22], [5, 9, 14, 20], [4, 11, 16, 23], [6, 10, 15, 21]];

pub struct Md5 {
    state: [u32; 4],
    table: [u32; 64],
    pending: Vec<u8>,
    length: u64,
}

impl Md5 {
    pub fn new() -> Self {
        let table = std::array::from_fn(|index| ((index as f64 + 1.0).sin().abs() * 4294967296.0) as u32);
        Self { state: [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476], table, pending: Vec::with_capacity(64), length: 0 }
    }

    pub fn update(&mut self, mut bytes: &[u8]) {
        self.length = self.length.wrapping_add(bytes.len() as u64);
        if !self.pending.is_empty() {
            let wanted = (64 - self.pending.len()).min(bytes.len());
            self.pending.extend_from_slice(&bytes[..wanted]);
            bytes = &bytes[wanted..];
            if self.pending.len() < 64 {
                return;
            }
            let block = std::mem::take(&mut self.pending);
            self.block(&block);
        }
        let mut blocks = bytes.chunks_exact(64);
        blocks.by_ref().for_each(|block| self.block(block));
        self.pending.extend_from_slice(blocks.remainder());
    }

    fn block(&mut self, block: &[u8]) {
        let words: [u32; 16] =
            std::array::from_fn(|index| std::array::from_fn(|byte| block[index * 4 + byte])).map(u32::from_le_bytes);
        let [mut a, mut b, mut c, mut d] = self.state;
        for index in 0..64 {
            let (mix, word) = match index / 16 {
                0 => ((b & c) | (!b & d), index),
                1 => ((d & b) | (!d & c), (5 * index + 1) % 16),
                2 => (b ^ c ^ d, (3 * index + 5) % 16),
                _ => (c ^ (b | !d), (7 * index) % 16),
            };
            let sum = a.wrapping_add(mix).wrapping_add(self.table[index]).wrapping_add(words[word]);
            (a, d, c) = (d, c, b);
            b = b.wrapping_add(sum.rotate_left(SHIFTS[index / 16][index % 4]));
        }
        for (state, value) in self.state.iter_mut().zip([a, b, c, d]) {
            *state = state.wrapping_add(value);
        }
    }

    pub fn finish(mut self) -> String {
        let bits = self.length.wrapping_mul(8);
        let padding = 64 - (self.length as usize + 8) % 64;
        let mut end = vec![0_u8; padding];
        end[0] = 0x80;
        end.extend_from_slice(&bits.to_le_bytes());
        self.update(&end);
        self.state.iter().flat_map(|word| word.to_le_bytes()).map(|byte| format!("{byte:02X}")).collect()
    }
}

pub fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for part in bytes.chunks(3) {
        let value = part.iter().fold(0_u32, |value, byte| value << 8 | u32::from(*byte)) << (8 * (3 - part.len()));
        for place in 0..4 {
            let letter = LETTERS[(value >> (18 - 6 * place) & 63) as usize];
            text.push(if place <= part.len() { char::from(letter) } else { '=' });
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn md5(bytes: &[u8]) -> String {
        let mut digest = Md5::new();
        bytes.chunks(7).for_each(|part| digest.update(part));
        digest.finish()
    }

    #[test]
    fn matches_published_values() {
        assert_eq!(md5(b""), "D41D8CD98F00B204E9800998ECF8427E");
        assert_eq!(md5(b"message digest"), "F96B697D7CB7938D525A2F31AAF161D0");
        assert_eq!(md5("1234567890".repeat(8).as_bytes()), "57EDF4A22BE3C955AC49DA2E2107B67A");
        assert_eq!(md5(&[b'a'; 56]), "3B0C8AC703F828B04C6C197006D17218");
        assert_eq!([base64(b""), base64(b"f"), base64(b"fo"), base64(b"foo"), base64(b"foob")], ["", "Zg==", "Zm8=", "Zm9v", "Zm9vYg=="]);
    }
}
