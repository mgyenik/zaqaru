//! The SF32LB52's cipher and hash engine, as Pebble OS uses it: AES in ECB
//! of whole blocks and SHA-256's compression of them, from memory and, for
//! AES, back to it. (FIPS 197 and FIPS 180-4.)

use crate::bus::DmaPort;

#[derive(Clone, Debug, Default)]
pub struct Crypto {
    aes_setting: u32,
    aes: [u32; 3],
    key: [u32; 8],
    hash_setting: u32,
    hash: [u32; 2],
    iv: [u32; 8],
    state: [u32; 8],
    irq: u32,
    setting: u32,
    aes_go: bool,
    hash_go: bool,
}

const IRQ_DONE: u32 = 1 << 0;
const IRQ_BUS_ERR: u32 = 1 << 1;
const IRQ_SETUP_ERR: u32 = 1 << 2;
const IRQ_HASH_DONE: u32 = 1 << 3;
const IRQ_HASH_BUS_ERR: u32 = 1 << 4;

impl Crypto {
    pub fn read(&self, offset: u32) -> u32 {
        let n = |base: u32| ((offset - base) / 4) as usize;
        match offset {
            0x04 => u32::from(self.aes_go) | u32::from(self.hash_go) << 2,
            0x08 => self.irq,
            0x0C => self.setting,
            0x10 => self.aes_setting,
            0x14..=0x1C => self.aes[n(0x14)],
            0x50 => self.hash_setting,
            0x54 | 0x58 => self.hash[n(0x54)],
            0x5C..=0x78 => self.iv[n(0x5C)],
            0x7C..=0x98 => self.state[n(0x7C)].swap_bytes(),
            _ => 0,
        }
    }

    pub fn write(&mut self, offset: u32, value: u32) {
        let n = |base: u32| ((offset - base) / 4) as usize;
        match offset {
            0x00 => {
                self.aes_go |= value & 1 != 0;
                self.hash_go |= value & 1 << 2 != 0;
                if value & 1 << 1 != 0 {
                    self.aes_go = false;
                }
                if value & 1 << 3 != 0 {
                    self.hash_go = false;
                    self.state = INITIAL;
                }
            }
            0x08 => self.irq &= !value,
            0x0C => self.setting = value,
            0x10 => self.aes_setting = value,
            0x14..=0x1C => self.aes[n(0x14)] = value,
            0x30..=0x4C => self.key[n(0x30)] = value,
            0x50 => {
                // IV_LOAD, of the registers' IV if IV_SEL says so.
                if value & 1 << 7 != 0 && self.hash_setting & 1 << 7 == 0 {
                    self.state = if value & 1 << 5 != 0 { self.iv.map(u32::swap_bytes) } else { INITIAL };
                }
                self.hash_setting = value;
            }
            0x54 | 0x58 => self.hash[n(0x54)] = value,
            0x5C..=0x78 => self.iv[n(0x5C)] = value,
            _ => {}
        }
    }

    /// Does what it has been told to start, at once.
    pub fn run(&mut self, mem: &mut DmaPort) {
        if std::mem::take(&mut self.aes_go) {
            let [from, to, blocks] = self.aes;
            let words = match self.aes_setting >> 3 & 3 {
                0 => 4,
                1 => 6,
                _ => 8,
            };
            let key: Vec<u8> = self.key[..words].iter().flat_map(|w| w.to_le_bytes()).collect();
            self.irq |= if self.aes_setting & 7 != 0 {
                IRQ_SETUP_ERR
            } else if let Some(mut data) = mem.read(from, 16 * blocks as usize) {
                let aes = Aes::new(&key);
                for block in data.chunks_exact_mut(16) {
                    let block: &mut [u8; 16] = block.try_into().unwrap();
                    if self.aes_setting & 1 << 7 != 0 { aes.encrypt(block) } else { aes.decrypt(block) }
                }
                if mem.write(to, &data) { IRQ_DONE } else { IRQ_BUS_ERR }
            } else {
                IRQ_BUS_ERR
            };
        }
        if std::mem::take(&mut self.hash_go) {
            let [from, len] = self.hash;
            match mem.read(from, len as usize) {
                Some(data) => {
                    for block in data.chunks_exact(64) {
                        compress(&mut self.state, block.try_into().unwrap());
                    }
                    self.irq |= IRQ_HASH_DONE;
                }
                None => self.irq |= IRQ_HASH_BUS_ERR,
            }
        }
    }
}

/// SHA-256's initial state: the fractions of the square roots of the first
/// eight primes; and its constants, of the cube roots of the first 64.
pub const INITIAL: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3,
    0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
    0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
    0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

pub fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut w = [0u32; 64];
    for (word, bytes) in w.iter_mut().zip(block.chunks_exact(4)) {
        *word = u32::from_be_bytes(bytes.try_into().unwrap());
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ w[i - 15] >> 3;
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ w[i - 2] >> 10;
        w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let t1 = h.wrapping_add(s1).wrapping_add(e & f ^ !e & g).wrapping_add(K[i]).wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let t2 = s0.wrapping_add(a & b ^ a & c ^ b & c);
        (h, g, f, e, d, c, b, a) = (g, f, e, d.wrapping_add(t1), c, b, a, t1.wrapping_add(t2));
    }
    for (word, by) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
        *word = word.wrapping_add(by);
    }
}

/// A product in GF(2^8), modulo AES's polynomial.
const fn times(mut a: u8, mut b: u8) -> u8 {
    let mut product = 0;
    while b != 0 {
        if b & 1 != 0 {
            product ^= a;
        }
        a = a << 1 ^ if a & 0x80 != 0 { 0x1B } else { 0 };
        b >>= 1;
    }
    product
}

/// The S-box: each byte's inverse in the field, put through AES's affine
/// map. The powers of 3 go through every byte but 0, so an inverse is a
/// power of 3's inverse, 0xF6.
const SBOX: [u8; 256] = {
    let mut sbox = [0; 256];
    let (mut p, mut q) = (1u8, 1u8);
    loop {
        p = times(p, 3);
        q = times(q, 0xF6);
        sbox[p as usize] = q ^ q.rotate_left(1) ^ q.rotate_left(2) ^ q.rotate_left(3) ^ q.rotate_left(4) ^ 0x63;
        if p == 1 {
            break;
        }
    }
    sbox[0] = 0x63;
    sbox
};
const UNSBOX: [u8; 256] = {
    let mut unsbox = [0; 256];
    let mut i = 0;
    while i < 256 {
        unsbox[SBOX[i] as usize] = i as u8;
        i += 1;
    }
    unsbox
};

/// AES with a key of 16, 24 or 32 bytes.
pub struct Aes {
    round_keys: Vec<[u8; 16]>,
}

impl Aes {
    pub fn new(key: &[u8]) -> Aes {
        let nk = key.len() / 4;
        let rounds = nk + 6;
        let mut words: Vec<[u8; 4]> = key.chunks_exact(4).map(|w| w.try_into().unwrap()).collect();
        let mut rcon = 1;
        for i in nk..4 * (rounds + 1) {
            let mut word = words[i - 1];
            if i % nk == 0 {
                word.rotate_left(1);
                word = word.map(|b| SBOX[b as usize]);
                word[0] ^= rcon;
                rcon = times(rcon, 2);
            } else if nk > 6 && i % nk == 4 {
                word = word.map(|b| SBOX[b as usize]);
            }
            let before = words[i - nk];
            words.push(std::array::from_fn(|b| before[b] ^ word[b]));
        }
        Aes { round_keys: words.chunks_exact(4).map(|w| w.concat().try_into().unwrap()).collect() }
    }

    fn add(block: &mut [u8; 16], key: &[u8; 16]) {
        block.iter_mut().zip(key).for_each(|(b, k)| *b ^= k);
    }

    /// Each column times a circulant matrix, of which this is the first row.
    fn mix(block: &mut [u8; 16], row: [u8; 4]) {
        for column in block.chunks_exact_mut(4) {
            let old: [u8; 4] = (&*column).try_into().unwrap();
            for (i, byte) in column.iter_mut().enumerate() {
                *byte = (0..4).fold(0, |sum, j| sum ^ times(old[j], row[(j + 4 - i) % 4]));
            }
        }
    }

    pub fn encrypt(&self, block: &mut [u8; 16]) {
        Self::add(block, &self.round_keys[0]);
        let last = self.round_keys.len() - 1;
        for (round, key) in self.round_keys.iter().enumerate().skip(1) {
            let old = *block;
            // The bytes through the S-box, and each row shifted by its number.
            *block = std::array::from_fn(|i| SBOX[old[(i + 4 * (i % 4)) % 16] as usize]);
            if round != last {
                Self::mix(block, [2, 3, 1, 1]);
            }
            Self::add(block, key);
        }
    }

    pub fn decrypt(&self, block: &mut [u8; 16]) {
        let last = self.round_keys.len() - 1;
        for (round, key) in self.round_keys.iter().enumerate().skip(1).rev() {
            Self::add(block, key);
            if round != last {
                Self::mix(block, [14, 11, 13, 9]);
            }
            let old = *block;
            *block = std::array::from_fn(|i| UNSBOX[old[(i + 16 - 4 * (i % 4)) % 16] as usize]);
        }
        Self::add(block, &self.round_keys[0]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// FIPS 197's appendix C: one block, and a key of each length.
    #[test]
    fn aes_is_the_standards() {
        let key: Vec<u8> = (0..32).collect();
        let plain: [u8; 16] = std::array::from_fn(|i| 0x11 * i as u8);
        for (len, expected) in [
            (16, 0x69c4e0d86a7b0430d8cdb78070b4c55au128),
            (24, 0xdda97ca4864cdfe06eaf70a0ec0d7191),
            (32, 0x8ea2b7ca516745bfeafc49904b496089),
        ] {
            let aes = Aes::new(&key[..len]);
            let mut block = plain;
            aes.encrypt(&mut block);
            assert_eq!(u128::from_be_bytes(block), expected);
            aes.decrypt(&mut block);
            assert_eq!(block, plain);
        }
    }

    /// FIPS 180-4's "abc", padded.
    #[test]
    fn sha256_is_the_standards() {
        let mut block = [0; 64];
        block[..4].copy_from_slice(b"abc\x80");
        block[63] = 24;
        let mut state = INITIAL;
        compress(&mut state, &block);
        assert_eq!(state[0], 0xba7816bf);
        assert_eq!(state[7], 0xf20015ad);
    }
}
