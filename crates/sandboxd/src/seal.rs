//! The sealed stream a frozen sandbox travels in (jarvis4 docs/PLAN-fabric.md, "How a frozen image travels"): its
//! checkpoint image and scratch, cut into chunks of at most [`CHUNK`] bytes, each sealed with AES-256-GCM under the
//! freeze's own key. Pure: the caller does the reading, writing and uploading, in its own fixed buffers.
//!
//! A frame is `head ‖ ciphertext ‖ tag`: `head` is 4 bytes little-endian, the plaintext's length with
//! [`LAST`] set on the stream's final frame. The nonce is the frame's index (96 bits, big-endian), and the head is the
//! frame's additional data, so frames can be neither reordered, dropped, cut nor re-marked as the last: a stream that
//! ends before a frame marked last does not open ([`Opener::finish`]).
//!
//! `sandboxd seal` and `sandboxd open` ([`main`]) run it as a stage of a pipeline (stdin to stdout, the key in
//! `SBX_SEAL_KEY` as 64 hex digits): a freeze is `stream-sink | sandboxd seal | sandboxd s3-put …`, a thaw the reverse, so no byte
//! of an image passes through the daemon's fixed memory.

use crate::err;
use crate::util::Res;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};

/// The longest plaintext of one frame.
pub const CHUNK: usize = 1 << 20;
/// The frame's head and the GCM tag around each chunk.
pub const HEAD: usize = 4;
pub const TAG: usize = 16;
/// The largest frame: a buffer this long holds any frame in place.
pub const FRAME_MAX: usize = HEAD + CHUNK + TAG;
/// The head's mark of the stream's final frame.
pub const LAST: u32 = 1 << 31;
/// The head's mark that the frame's plaintext is `[orig_len: u32 LE][lz4 block]`.
/// Only set when the compressed representation (including the 4-byte length prefix) is strictly smaller than the
/// original chunk, so every frame stays within [`FRAME_MAX`] and old uncompressed frames open unchanged.
pub const COMPRESSED: u32 = 1 << 30;
const LEN_MASK: u32 = !(LAST | COMPRESSED);

// ---- pure-Rust zero-alloc LZ4 block codec --------------------------------------------------------------------------

const LZ4_HASH_BITS: usize = 12;
const LZ4_HASH_SIZE: usize = 1 << LZ4_HASH_BITS;
const LZ4_MIN_MATCH: usize = 4;
const LZ4_LAST_LITERALS: usize = 5;
const LZ4_MF_LIMIT: usize = 12;

#[inline]
fn lz4_read32(src: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([src[i], src[i + 1], src[i + 2], src[i + 3]])
}

#[inline]
fn lz4_hash(v: u32) -> usize {
    (v.wrapping_mul(2_654_435_761) >> (32 - LZ4_HASH_BITS)) as usize
}

fn lz4_write_ext(dst: &mut [u8], pos: &mut usize, mut n: usize) -> bool {
    while n >= 255 {
        if *pos >= dst.len() {
            return false;
        }
        dst[*pos] = 255;
        *pos += 1;
        n -= 255;
    }
    if *pos >= dst.len() {
        return false;
    }
    dst[*pos] = n as u8;
    *pos += 1;
    true
}

/// Compresses `src` into `dst` as a raw LZ4 block using caller-provided hash table `table` (zero heap allocations).
/// Answers `Some(written)` when it fits strictly within `dst`, else `None` (incompressible).
fn lz4_compress(src: &[u8], dst: &mut [u8], table: &mut [u32; LZ4_HASH_SIZE]) -> Option<usize> {
    if src.len() < LZ4_MF_LIMIT + 1 || dst.is_empty() {
        return None;
    }
    table.fill(0);
    let mut ip = 0usize;
    let mut anchor = 0usize;
    let mut op = 0usize;
    let mflimit = src.len() - LZ4_MF_LIMIT;
    let matchlimit = src.len() - LZ4_LAST_LITERALS;

    // Seed position 0 in hash table and start scanning at 1 (so 0 in table can mean "position 0", verified by bytes).
    table[lz4_hash(lz4_read32(src, 0))] = 0;
    ip += 1;

    while ip <= mflimit {
        let mut step = 1usize;
        let mut search_attempts = 1usize << 6;
        let mut candidate;
        loop {
            let h = lz4_hash(lz4_read32(src, ip));
            candidate = table[h] as usize;
            table[h] = ip as u32;
            if candidate < ip && ip - candidate <= 65_535 && lz4_read32(src, candidate) == lz4_read32(src, ip) {
                break;
            }
            ip += step;
            search_attempts += 1;
            step = search_attempts >> 6;
            if ip > mflimit {
                break;
            }
        }
        if ip > mflimit {
            break;
        }

        // Extend match backwards while safe (improves ratio slightly).
        while ip > anchor && candidate > 0 && src[ip - 1] == src[candidate - 1] {
            ip -= 1;
            candidate -= 1;
        }

        // Emit literals [anchor..ip).
        let lit_len = ip - anchor;
        let token_pos = op;
        if token_pos >= dst.len() {
            return None;
        }
        op += 1;
        let lit_tok = lit_len.min(15);
        dst[token_pos] = (lit_tok as u8) << 4;
        if lit_len >= 15 && !lz4_write_ext(dst, &mut op, lit_len - 15) {
            return None;
        }
        if op + lit_len > dst.len() {
            return None;
        }
        dst[op..op + lit_len].copy_from_slice(&src[anchor..ip]);
        op += lit_len;

        // Emit match offset + length.
        let offset = (ip - candidate) as u16;
        if op + 2 > dst.len() {
            return None;
        }
        dst[op..op + 2].copy_from_slice(&offset.to_le_bytes());
        op += 2;

        // Count match length beyond the initial 4 matching bytes.
        let mut m_ip = ip + LZ4_MIN_MATCH;
        let mut m_cand = candidate + LZ4_MIN_MATCH;
        while m_ip + 8 <= matchlimit && src[m_ip..m_ip + 8] == src[m_cand..m_cand + 8] {
            m_ip += 8;
            m_cand += 8;
        }
        while m_ip < matchlimit && src[m_ip] == src[m_cand] {
            m_ip += 1;
            m_cand += 1;
        }
        let match_extra = (m_ip - ip) - LZ4_MIN_MATCH;
        let match_tok = match_extra.min(15);
        dst[token_pos] |= match_tok as u8;
        if match_extra >= 15 && !lz4_write_ext(dst, &mut op, match_extra - 15) {
            return None;
        }

        ip = m_ip;
        anchor = ip;
        if ip > mflimit {
            break;
        }
        // Update hash table at ip - 2 as standard LZ4 does.
        table[lz4_hash(lz4_read32(src, ip - 2))] = (ip - 2) as u32;
    }

    // Emit trailing literals [anchor..src.len()).
    let last_lits = src.len() - anchor;
    if op >= dst.len() {
        return None;
    }
    let lit_tok = last_lits.min(15);
    dst[op] = (lit_tok as u8) << 4;
    op += 1;
    if last_lits >= 15 && !lz4_write_ext(dst, &mut op, last_lits - 15) {
        return None;
    }
    if op + last_lits > dst.len() {
        return None;
    }
    dst[op..op + last_lits].copy_from_slice(&src[anchor..]);
    op += last_lits;
    Some(op)
}

/// Decompresses a raw LZ4 block `src` into `dst` (exact expected length `dst.len()`).
fn lz4_decompress(src: &[u8], dst: &mut [u8]) -> Res<()> {
    let mut ip = 0usize;
    let mut op = 0usize;
    while ip < src.len() {
        let token = src[ip];
        ip += 1;

        let mut lit_len = (token >> 4) as usize;
        if lit_len == 15 {
            loop {
                if ip >= src.len() {
                    return Err(err!(422, "truncated lz4 literal length"));
                }
                let b = src[ip];
                ip += 1;
                lit_len = lit_len.checked_add(b as usize).ok_or_else(|| err!(422, "lz4 literal length overflow"))?;
                if b != 255 {
                    break;
                }
            }
        }
        if ip + lit_len > src.len() || op + lit_len > dst.len() {
            return Err(err!(422, "corrupt lz4 literals"));
        }
        dst[op..op + lit_len].copy_from_slice(&src[ip..ip + lit_len]);
        ip += lit_len;
        op += lit_len;

        if ip == src.len() {
            break;
        }
        if ip + 2 > src.len() {
            return Err(err!(422, "truncated lz4 match offset"));
        }
        let offset = u16::from_le_bytes([src[ip], src[ip + 1]]) as usize;
        ip += 2;
        if offset == 0 || offset > op {
            return Err(err!(422, "invalid lz4 match offset"));
        }

        let mut match_len = ((token & 0x0f) as usize) + LZ4_MIN_MATCH;
        if (token & 0x0f) == 15 {
            loop {
                if ip >= src.len() {
                    return Err(err!(422, "truncated lz4 match length"));
                }
                let b = src[ip];
                ip += 1;
                match_len = match_len.checked_add(b as usize).ok_or_else(|| err!(422, "lz4 match length overflow"))?;
                if b != 255 {
                    break;
                }
            }
        }
        if op + match_len > dst.len() {
            return Err(err!(422, "corrupt lz4 match length"));
        }
        let mut src_pos = op - offset;
        if offset >= match_len {
            dst.copy_within(src_pos..src_pos + match_len, op);
            op += match_len;
        } else {
            for _ in 0..match_len {
                dst[op] = dst[src_pos];
                op += 1;
                src_pos += 1;
            }
        }
    }
    if op != dst.len() {
        return Err(err!(422, "lz4 block size mismatch"));
    }
    Ok(())
}

fn key(k: &[u8; 32]) -> LessSafeKey {
    // a 32-byte key is always a valid AES-256 key
    LessSafeKey::new(UnboundKey::new(&AES_256_GCM, k).unwrap_or_else(|_| unreachable!()))
}

fn nonce(n: u64) -> Nonce {
    let mut b = [0u8; 12];
    b[4..].copy_from_slice(&n.to_be_bytes());
    Nonce::assume_unique_for_key(b)
}

/// Seals a stream, frame by frame.
pub struct Sealer {
    key: LessSafeKey,
    n: u64,
    done: bool,
}

impl Sealer {
    pub fn new(k: &[u8; 32]) -> Self {
        Self { key: key(k), n: 0, done: false }
    }

    /// Seals the `len` plaintext bytes at `buf[HEAD..HEAD + len]` in place into the frame `buf[..HEAD + len + TAG]`
    /// and answers its length. `last` marks the stream's final frame (it may be empty); nothing follows it.
    #[cfg(test)]
    pub fn seal(&mut self, buf: &mut [u8], len: usize, last: bool) -> Res<usize> {
        self.seal_flags(buf, len, last, false)
    }

    /// Seals `buf[HEAD..HEAD + len]` in place with optional [`COMPRESSED`] flag.
    pub fn seal_flags(&mut self, buf: &mut [u8], len: usize, last: bool, compressed: bool) -> Res<usize> {
        if self.done {
            return Err(err!(500, "a sealed stream has nothing after its last frame"));
        }
        if len > CHUNK || buf.len() < HEAD + len + TAG {
            return Err(err!(500, "a frame of {len} bytes does not fit"));
        }
        let head = (len as u32) | if last { LAST } else { 0 } | if compressed { COMPRESSED } else { 0 };
        buf[..HEAD].copy_from_slice(&head.to_le_bytes());
        let (h, rest) = buf.split_at_mut(HEAD);
        let tag = self
            .key
            .seal_in_place_separate_tag(nonce(self.n), Aad::from(&h[..]), &mut rest[..len])
            .map_err(|_| err!(500, "sealing a frame failed"))?;
        rest[len..len + TAG].copy_from_slice(tag.as_ref());
        self.n += 1;
        self.done = last;
        Ok(HEAD + len + TAG)
    }
}

/// Opens a sealed stream, frame by frame.
pub struct Opener {
    key: LessSafeKey,
    n: u64,
    done: bool,
}

impl Opener {
    pub fn new(k: &[u8; 32]) -> Self {
        Self { key: key(k), n: 0, done: false }
    }

    /// The length of the frame whose head is `head` (to know how much to read).
    pub fn frame_len(head: [u8; HEAD]) -> Res<usize> {
        let len = (u32::from_le_bytes(head) & LEN_MASK) as usize;
        if len > CHUNK {
            return Err(err!(422, "a sealed frame of {len} bytes is longer than any sealed frame"));
        }
        Ok(HEAD + len + TAG)
    }

    /// Opens the whole frame `frame` in place: its plaintext is `frame[HEAD..HEAD + n]`; answers `n` and whether it
    /// was the last frame. Anything wrong (another key, a changed, reordered or extra frame) is an error.
    #[cfg(test)]
    pub fn open(&mut self, frame: &mut [u8]) -> Res<(usize, bool)> {
        let (n, last, _compressed) = self.open_raw(frame)?;
        Ok((n, last))
    }

    /// Opens `frame` in place and also reports whether [`COMPRESSED`] was set in the authenticated header.
    pub fn open_raw(&mut self, frame: &mut [u8]) -> Res<(usize, bool, bool)> {
        if self.done {
            return Err(err!(422, "the sealed stream goes on after its last frame"));
        }
        if frame.len() < HEAD + TAG || Self::frame_len([frame[0], frame[1], frame[2], frame[3]])? != frame.len() {
            return Err(err!(422, "a sealed frame is cut"));
        }
        let head = u32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]);
        let last = head & LAST != 0;
        let compressed = head & COMPRESSED != 0;
        let (h, rest) = frame.split_at_mut(HEAD);
        let plain = self
            .key
            .open_in_place(nonce(self.n), Aad::from(&h[..]), rest)
            .map_err(|_| err!(422, "a sealed frame does not open: another key, or the stream was changed"))?;
        let n = plain.len();
        self.n += 1;
        self.done = last;
        Ok((n, last, compressed))
    }

    /// The stream ended: an error unless its last frame was opened (a cut stream never passes for a whole one).
    pub fn finish(&self) -> Res<()> {
        if self.done { Ok(()) } else { Err(err!(422, "the sealed stream ends before its last frame")) }
    }
}

// ---- the pipeline stage -------------------------------------------------------------------------------------------

/// Parses a 64-hex-digit AES-256 key string.
pub(crate) fn parse_hex_key(hex: &str) -> Option<[u8; 32]> {
    let b = hex.as_bytes();
    if b.len() != 64 {
        return None;
    }
    let mut k = [0u8; 32];
    for (i, pair) in b.chunks(2).enumerate() {
        let d = |c: u8| (c as char).to_digit(16);
        k[i] = (d(pair[0])? * 16 + d(pair[1])?) as u8;
    }
    Some(k)
}

/// The key from `SBX_SEAL_KEY` (64 hex digits).
pub(crate) fn key_from_env() -> Option<[u8; 32]> {
    let hex = crate::env::seal_key()?;
    parse_hex_key(&hex)
}

/// Reads until `buf` is full or the input ends; how much was read.
fn fill(r: &mut impl std::io::Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

/// stdin sealed to stdout: full chunks (LZ4-compressed in place when strictly smaller), then the rest as last frame.
pub(crate) fn seal_stream(
    k: &[u8; 32],
    r: &mut impl std::io::Read,
    w: &mut impl std::io::Write,
    buf: &mut [u8],
    scratch: &mut [u8],
) -> Res<()> {
    let mut s = Sealer::new(k);
    let mut table = [0u32; LZ4_HASH_SIZE];
    loop {
        let n = fill(r, &mut buf[HEAD..HEAD + CHUNK]).map_err(|e| err!(500, "reading: {e}"))?;
        let last = n < CHUNK;
        let (frame_payload_len, compressed) = if n > 4
            && let Some(c_len) = lz4_compress(&buf[HEAD..HEAD + n], &mut scratch[4..n], &mut table)
            && 4 + c_len < n
        {
            scratch[..4].copy_from_slice(&(n as u32).to_le_bytes());
            buf[HEAD..HEAD + 4 + c_len].copy_from_slice(&scratch[..4 + c_len]);
            (4 + c_len, true)
        } else {
            (n, false)
        };
        let f = s.seal_flags(buf, frame_payload_len, last, compressed)?;
        w.write_all(&buf[..f]).map_err(|e| err!(500, "writing: {e}"))?;
        if last {
            return w.flush().map_err(|e| err!(500, "writing: {e}"));
        }
    }
}

/// stdin opened to stdout; an error for anything but a whole stream under this key.
/// Opens both uncompressed (legacy / incompressible) and LZ4-compressed frames.
pub(crate) fn open_stream(
    k: &[u8; 32],
    r: &mut impl std::io::Read,
    w: &mut impl std::io::Write,
    buf: &mut [u8],
    scratch: &mut [u8],
) -> Res<()> {
    let mut o = Opener::new(k);
    loop {
        let h = fill(r, &mut buf[..HEAD]).map_err(|e| err!(500, "reading: {e}"))?;
        if h == 0 {
            o.finish()?;
            return w.flush().map_err(|e| err!(500, "writing: {e}"));
        }
        if h < HEAD {
            return Err(err!(422, "a sealed frame is cut"));
        }
        let len = Opener::frame_len([buf[0], buf[1], buf[2], buf[3]])?;
        if fill(r, &mut buf[HEAD..len]).map_err(|e| err!(500, "reading: {e}"))? != len - HEAD {
            return Err(err!(422, "a sealed frame is cut"));
        }
        let (n, _, compressed) = o.open_raw(&mut buf[..len])?;
        if compressed {
            if n < 4 {
                return Err(err!(422, "a compressed frame is missing its length"));
            }
            let orig_len = u32::from_le_bytes([buf[HEAD], buf[HEAD + 1], buf[HEAD + 2], buf[HEAD + 3]]) as usize;
            if orig_len > CHUNK || orig_len > scratch.len() {
                return Err(err!(422, "a compressed frame claims {orig_len} bytes"));
            }
            lz4_decompress(&buf[HEAD + 4..HEAD + n], &mut scratch[..orig_len])?;
            w.write_all(&scratch[..orig_len]).map_err(|e| err!(500, "writing: {e}"))?;
        } else {
            w.write_all(&buf[HEAD..HEAD + n]).map_err(|e| err!(500, "writing: {e}"))?;
        }
    }
}

/// `sandboxd seal` / `sandboxd open`: the exit code (0, or 1 with the reason on stderr).
pub fn main(open: bool) -> i32 {
    use std::os::fd::FromRawFd as _;
    let Some(k) = key_from_env() else {
        eprintln!("sandboxd {}: SBX_SEAL_KEY must be 64 hex digits", if open { "open" } else { "seal" });
        return 2;
    };
    // the frame buffer + LZ4 scratch buffer, mapped here (this process only: the daemon's boot arena is far smaller)
    let map_len = FRAME_MAX + CHUNK;
    // SAFETY: an anonymous private mapping, checked for MAP_FAILED below, used by this process only.
    let p = unsafe {
        libc::mmap(
            core::ptr::null_mut(),
            map_len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    if p == libc::MAP_FAILED {
        eprintln!("sandboxd seal: no memory for the frame buffer");
        return 1;
    }
    // SAFETY: the mapping is FRAME_MAX + CHUNK bytes, readable and writable, and lives until the process ends.
    let all = unsafe { core::slice::from_raw_parts_mut(p.cast::<u8>(), map_len) };
    let (buf, scratch) = all.split_at_mut(FRAME_MAX);
    // stdin and stdout as plain files (no std buffers, which would allocate); never closed here
    // SAFETY: fds 0 and 1 are open for the life of the process; ManuallyDrop keeps them open.
    let (mut r, mut w) = unsafe {
        (
            core::mem::ManuallyDrop::new(std::fs::File::from_raw_fd(0)),
            core::mem::ManuallyDrop::new(std::fs::File::from_raw_fd(1)),
        )
    };
    let res = if open {
        open_stream(&k, &mut *r, &mut *w, buf, scratch)
    } else {
        seal_stream(&k, &mut *r, &mut *w, buf, scratch)
    };
    match res {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("sandboxd {}: {}", if open { "open" } else { "seal" }, e.msg.as_str());
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const K: [u8; 32] = [7; 32];

    fn seal_all(k: &[u8; 32], data: &[u8], chunk: usize) -> Vec<Vec<u8>> {
        let mut s = Sealer::new(k);
        let mut frames = Vec::new();
        let pieces: Vec<&[u8]> = if data.is_empty() { vec![&[][..]] } else { data.chunks(chunk).collect() };
        for (i, p) in pieces.iter().enumerate() {
            let mut buf = vec![0u8; HEAD + p.len() + TAG];
            buf[HEAD..HEAD + p.len()].copy_from_slice(p);
            let n = s.seal(&mut buf, p.len(), i + 1 == pieces.len()).unwrap();
            buf.truncate(n);
            frames.push(buf);
        }
        frames
    }

    fn open_all(k: &[u8; 32], frames: &mut [Vec<u8>]) -> Res<Vec<u8>> {
        let mut o = Opener::new(k);
        let mut out = Vec::new();
        for f in frames.iter_mut() {
            let (n, _) = o.open(f)?;
            out.extend_from_slice(&f[HEAD..HEAD + n]);
        }
        o.finish()?;
        Ok(out)
    }

    #[test]
    fn a_stream_opens_to_what_was_sealed() {
        let data: Vec<u8> = (0..2_500u32).map(|i| (i * 31 % 251) as u8).collect();
        let mut frames = seal_all(&K, &data, 1000);
        assert_eq!(frames.len(), 3);
        assert_eq!(open_all(&K, &mut frames).unwrap(), data);
        // an empty stream is one empty last frame
        let mut empty = seal_all(&K, &[], CHUNK);
        assert_eq!(open_all(&K, &mut empty).unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn a_changed_reordered_cut_or_extended_stream_does_not_open() {
        let data = vec![42u8; 10_000];
        let fresh = || seal_all(&K, &data, 1000);
        // another key
        assert!(open_all(&[8; 32], &mut fresh()).is_err());
        // a flipped byte
        let mut f = fresh();
        f[3][HEAD + 5] ^= 1;
        assert!(open_all(&K, &mut f).is_err());
        // two frames swapped
        let mut f = fresh();
        f.swap(1, 2);
        assert!(open_all(&K, &mut f).is_err());
        // the last frame dropped: every frame opens, the stream does not
        let mut f = fresh();
        f.pop();
        assert!(open_all(&K, &mut f).is_err());
        // a frame re-marked as the last
        let mut f = fresh();
        f[4][3] |= 0x80;
        assert!(open_all(&K, &mut f).is_err());
        // a frame after the last
        let mut f = fresh();
        let again = f[0].clone();
        f.push(again);
        assert!(open_all(&K, &mut f).is_err());
    }

    #[test]
    fn the_pipeline_stages_round_trip_and_refuse_a_cut_stream() {
        let data: Vec<u8> = (0..(CHUNK + 123)).map(|i| (i % 253) as u8).collect();
        let mut buf = vec![0u8; FRAME_MAX];
        let mut scratch = vec![0u8; CHUNK];
        let mut sealed = Vec::new();
        seal_stream(&K, &mut &data[..], &mut sealed, &mut buf, &mut scratch).unwrap();
        assert!(sealed.len() < data.len() / 10, "repetitive stream should LZ4-compress: {}", sealed.len());
        let mut opened = Vec::new();
        open_stream(&K, &mut &sealed[..], &mut opened, &mut buf, &mut scratch).unwrap();
        assert_eq!(opened, data);
        // exactly a whole number of chunks: compresses well and an empty last frame follows
        let even = vec![1u8; CHUNK];
        let mut sealed2 = Vec::new();
        seal_stream(&K, &mut &even[..], &mut sealed2, &mut buf, &mut scratch).unwrap();
        assert!(sealed2.len() < 16 * 1024, "1 MiB constant chunk should compress tiny: {}", sealed2.len());
        let mut out = Vec::new();
        open_stream(&K, &mut &sealed2[..], &mut out, &mut buf, &mut scratch).unwrap();
        assert_eq!(out, even);
        // cut anywhere: refused
        for cut in [1, HEAD, sealed.len() / 2, sealed.len() - 1] {
            let mut out = Vec::new();
            assert!(open_stream(&K, &mut &sealed[..cut], &mut out, &mut buf, &mut scratch).is_err(), "cut at {cut}");
        }
    }

    #[test]
    fn incompressible_data_passes_through_uncompressed_and_legacy_streams_open() {
        // Pseudo-random bytes (xorshift64) should never inflate beyond uncompressed frame size.
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        let rand_data: Vec<u8> = (0..(CHUNK + 500))
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect();
        let mut buf = vec![0u8; FRAME_MAX];
        let mut scratch = vec![0u8; CHUNK];
        let mut sealed = Vec::new();
        seal_stream(&K, &mut &rand_data[..], &mut sealed, &mut buf, &mut scratch).unwrap();
        assert_eq!(sealed.len(), FRAME_MAX + HEAD + 500 + TAG);
        let mut opened = Vec::new();
        open_stream(&K, &mut &sealed[..], &mut opened, &mut buf, &mut scratch).unwrap();
        assert_eq!(opened, rand_data);

        // Legacy uncompressed stream sealed via Sealer::seal opens identically via open_stream.
        let text = b"legacy uncompressed frozen checkpoint payload ".repeat(1000);
        let legacy_frames = seal_all(&K, &text, 4096);
        let legacy_bytes: Vec<u8> = legacy_frames.into_iter().flatten().collect();
        let mut legacy_out = Vec::new();
        open_stream(&K, &mut &legacy_bytes[..], &mut legacy_out, &mut buf, &mut scratch).unwrap();
        assert_eq!(legacy_out, text);

        // Flipping COMPRESSED flag bit in header must fail GCM authentication.
        let mut tampered = legacy_bytes;
        tampered[3] ^= 0x40;
        let mut bad_out = Vec::new();
        assert!(open_stream(&K, &mut &tampered[..], &mut bad_out, &mut buf, &mut scratch).is_err());
    }

    #[test]
    fn nothing_seals_after_the_last_frame_and_no_frame_is_too_long() {
        let mut s = Sealer::new(&K);
        let mut buf = vec![0u8; FRAME_MAX];
        s.seal(&mut buf, 0, true).unwrap();
        assert!(s.seal(&mut buf, 0, false).is_err());
        let mut s = Sealer::new(&K);
        assert!(s.seal(&mut buf, CHUNK + 1, false).is_err());
        assert!(Opener::frame_len(((CHUNK + 1) as u32).to_le_bytes()).is_err());
        assert_eq!(Opener::frame_len(((CHUNK as u32) | LAST).to_le_bytes()).unwrap(), FRAME_MAX);
        assert_eq!(Opener::frame_len(((CHUNK as u32) | COMPRESSED | LAST).to_le_bytes()).unwrap(), FRAME_MAX);
    }
}
