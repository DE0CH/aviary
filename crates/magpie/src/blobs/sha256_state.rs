//! Resumable FIPS 180-4 SHA-256 hasher whose mid-stream state serialises to 105 bytes so multi-chunk uploads can
//! resume across `magpie` replicas via Postgres.

/// Serialised state length: 8 × u32 (`state`) + 64-byte partial block + 1-byte `block_len` + 8-byte `total_len`.
pub const STATE_BYTES: usize = 32 + 64 + 1 + 8;

const INIT: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

const K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

/// Incremental SHA-256 hasher with explicit state serialisation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumableSha256 {
    state: [u32; 8],
    block: [u8; 64],
    block_len: u8,
    total_len: u64,
}

impl Default for ResumableSha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl ResumableSha256 {
    /// Fresh SHA-256 state.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: INIT,
            block: [0; 64],
            block_len: 0,
            total_len: 0,
        }
    }

    /// Serialises the state to [`STATE_BYTES`] bytes.
    #[must_use]
    pub fn to_bytes(&self) -> [u8; STATE_BYTES] {
        let mut out = [0u8; STATE_BYTES];
        for (i, word) in self.state.iter().enumerate() {
            out[4 * i..4 * i + 4].copy_from_slice(&word.to_be_bytes());
        }
        out[32..96].copy_from_slice(&self.block);
        out[96] = self.block_len;
        out[97..105].copy_from_slice(&self.total_len.to_be_bytes());
        out
    }

    /// Restores a state from [`STATE_BYTES`] bytes; `None` if malformed.
    #[must_use]
    pub fn from_bytes(raw: &[u8]) -> Option<Self> {
        if raw.len() != STATE_BYTES {
            return None;
        }
        let block_len = raw[96];
        if block_len >= 64 {
            return None;
        }
        let mut state = [0u32; 8];
        for (i, word) in state.iter_mut().enumerate() {
            let chunk: [u8; 4] = raw[4 * i..4 * i + 4].try_into().ok()?;
            *word = u32::from_be_bytes(chunk);
        }
        let mut block = [0u8; 64];
        block.copy_from_slice(&raw[32..96]);
        let len_bytes: [u8; 8] = raw[97..105].try_into().ok()?;
        let total_len = u64::from_be_bytes(len_bytes);
        Some(Self {
            state,
            block,
            block_len,
            total_len,
        })
    }

    /// Feeds `data` into the hasher.
    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.block_len > 0 {
            let bl = usize::from(self.block_len);
            let need = 64 - bl;
            if data.len() < need {
                self.block[bl..bl + data.len()].copy_from_slice(data);
                self.block_len = u8::try_from(bl + data.len()).unwrap_or(0);
                return;
            }
            self.block[bl..64].copy_from_slice(&data[..need]);
            let blk = self.block;
            compress(&mut self.state, &blk);
            self.block_len = 0;
            data = &data[need..];
        }
        while data.len() >= 64 {
            let mut blk = [0u8; 64];
            blk.copy_from_slice(&data[..64]);
            compress(&mut self.state, &blk);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.block[..data.len()].copy_from_slice(data);
            self.block_len = u8::try_from(data.len()).unwrap_or(0);
        }
    }

    /// Completes padding and returns the 32-byte SHA-256 digest.
    #[must_use]
    pub fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        let bl = usize::from(self.block_len);
        self.block[bl] = 0x80;
        for b in &mut self.block[bl + 1..] {
            *b = 0;
        }
        if bl >= 56 {
            let blk = self.block;
            compress(&mut self.state, &blk);
            self.block = [0; 64];
        }
        self.block[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let blk = self.block;
        compress(&mut self.state, &blk);
        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[4 * i..4 * i + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

#[allow(clippy::many_single_char_names)] // standard FIPS 180-4 variable names
fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut w = [0u32; 64];
    for i in 0..16 {
        w[i] = u32::from_be_bytes([block[4 * i], block[4 * i + 1], block[4 * i + 2], block[4 * i + 3]]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let temp1 = h
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(K[i])
            .wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = s0.wrapping_add(maj);

        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(temp1);
        d = c;
        c = b;
        b = a;
        a = temp1.wrapping_add(temp2);
    }
    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
    state[5] = state[5].wrapping_add(f);
    state[6] = state[6].wrapping_add(g);
    state[7] = state[7].wrapping_add(h);
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest as _, Sha256};

    #[test]
    fn matches_sha2_across_boundaries_and_chunked_roundtrips() {
        for len in [0usize, 1, 55, 56, 57, 63, 64, 65, 119, 120, 128, 1024, 131_077] {
            let data: Vec<u8> = (0..len).map(|i| u8::try_from((i * 31 + 7) & 0xff).unwrap()).collect();
            let want: [u8; 32] = Sha256::digest(&data).into();

            // single shot
            let mut h = ResumableSha256::new();
            h.update(&data);
            assert_eq!(h.finalize(), want, "single shot len={len}");

            // chunked with serialise/deserialise between every uneven slice
            let mut h = ResumableSha256::new();
            let mut pos = 0;
            let mut step = 1usize;
            while pos < data.len() {
                let end = (pos + step).min(data.len());
                h.update(&data[pos..end]);
                let saved = h.to_bytes();
                h = ResumableSha256::from_bytes(&saved).expect("valid state");
                pos = end;
                step = (step * 3) % 97 + 1;
            }
            assert_eq!(h.finalize(), want, "chunked roundtrip len={len}");
        }
    }

    #[test]
    fn rejects_bad_state_bytes() {
        assert!(ResumableSha256::from_bytes(&[]).is_none());
        let mut bad = ResumableSha256::new().to_bytes();
        bad[96] = 64;
        assert!(ResumableSha256::from_bytes(&bad).is_none());
    }
}
