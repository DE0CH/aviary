//! Chunked 4 MiB LZ4 + AES-256-GCM block-image scratch persistence.
//!
//! Replaces monolithic `tar --sparse | seal | s3-put <object>.scratch` for scratch ext4 images (`/var/lib/sbx/scratch/<name>.img`):
//! - Scans the sparse ext4 loopback image via `SEEK_DATA`/`SEEK_HOLE` in 4 MiB blocks (skipping unallocated holes and all-zero blocks).
//! - Diffs block SHA-256 digests against the sandbox's local manifest (`/var/lib/sbx/scratch/<name>.manifest`) so background checkpoints
//!   and Spot-interruption evictions upload **only dirty 4 MiB blocks** into `frozen/<sandbox>/chunks/<chunk_id>`.
//! - Each uploaded chunk gets a fresh random 32-byte key + random 16-byte S3 ID, compressed with LZ4 and sealed with AES-256-GCM
//!   via `seal::seal_stream`. The manifest itself is sealed under the freeze's `SBX_SEAL_KEY` and stored at `<object>.scratch`.
//! - On thaw (`scratch-get`), detects the `SBXBLK02\n` header, `ftruncate`s `<name>.img`, fetches/decrypts/decompresses all chunks
//!   across 12 parallel workers via `pwrite` directly into NVMe (zero `tar` per-file overhead), and seeds `<name>.manifest` on the new host.
//! - Falls back transparently to legacy `tar --sparse` extraction for sandboxes frozen before v2.

use crate::s3::{MmapBuf, S3Session, sha256_hex};
use crate::seal;
use ring::rand::{SecureRandom as _, SystemRandom};
use std::collections::HashMap;
use std::io::Write as _;
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::{FileExt as _, PermissionsExt as _};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Fixed block size (4 MiB).
pub const BLOCK_SIZE: usize = 4 * 1024 * 1024;
/// Parallel S3 chunk transfer workers (12 × ~10 MiB mmap buffers = ~120 MiB, well under 1 GiB helper cgroup).
const WORKERS: usize = 12;
/// Magic header distinguishing a v2 chunk manifest from a legacy monolithic `tar --sparse` archive.
const MAGIC: &[u8] = b"SBXBLK02\n";
/// Maximum sealed manifest size loaded into memory before treating `<object>.scratch` as a legacy tar archive.
const MAX_MANIFEST_BYTES: usize = 16 * 1024 * 1024;
/// Worst-case sealed chunk buffer size (4 × 1 MiB frames + headers/GCM tags + slack).
const MAX_SEALED_CHUNK: usize = BLOCK_SIZE + 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChunkEntry {
    pub idx: u64,
    pub sha256: String,
    pub chunk_id: String,
    pub key_hex: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub size: u64,
    pub block_size: usize,
    pub prefix: String,
    pub chunks: Vec<ChunkEntry>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PutSummary {
    pub total_blocks: usize,
    pub uploaded: usize,
    pub reused: usize,
    pub uploaded_bytes: u64,
}

impl Manifest {
    pub fn encode(&self) -> String {
        use core::fmt::Write as _;
        let mut out = String::with_capacity(128 + self.chunks.len() * 176);
        let _ = writeln!(out, "SBXBLK02");
        let _ = writeln!(out, "size={}", self.size);
        let _ = writeln!(out, "block={}", self.block_size);
        let _ = writeln!(out, "prefix={}", self.prefix);
        for c in &self.chunks {
            let _ = writeln!(out, "{} {} {} {}", c.idx, c.sha256, c.chunk_id, c.key_hex);
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if !bytes.starts_with(MAGIC) {
            return Err("not a SBXBLK02 manifest".into());
        }
        let text = core::str::from_utf8(bytes).map_err(|_| "manifest is not valid UTF-8".to_owned())?;
        let mut lines = text.lines();
        let _ = lines.next(); // magic
        let mut size: Option<u64> = None;
        let mut block_size: Option<usize> = None;
        let mut prefix: Option<String> = None;
        let mut chunks = Vec::new();
        for line in lines {
            if line.is_empty() {
                continue;
            }
            if let Some(v) = line.strip_prefix("size=") {
                size = Some(v.parse::<u64>().map_err(|_| format!("bad size: {v}"))?);
            } else if let Some(v) = line.strip_prefix("block=") {
                block_size = Some(v.parse::<usize>().map_err(|_| format!("bad block: {v}"))?);
            } else if let Some(v) = line.strip_prefix("prefix=") {
                prefix = Some(v.to_owned());
            } else {
                let mut parts = line.split(' ');
                let (Some(idx_s), Some(sha), Some(cid), Some(key), None) =
                    (parts.next(), parts.next(), parts.next(), parts.next(), parts.next())
                else {
                    return Err(format!("malformed chunk line: {line}"));
                };
                let idx = idx_s.parse::<u64>().map_err(|_| format!("bad block idx: {idx_s}"))?;
                if sha.len() != 64 || cid.len() != 32 || key.len() != 64 {
                    return Err(format!("malformed chunk metadata at block {idx}"));
                }
                chunks.push(ChunkEntry {
                    idx,
                    sha256: sha.to_owned(),
                    chunk_id: cid.to_owned(),
                    key_hex: key.to_owned(),
                });
            }
        }
        let size = size.ok_or_else(|| "manifest missing size".to_owned())?;
        let block_size =
            block_size.filter(|&b| b > 0 && b <= BLOCK_SIZE).ok_or_else(|| "manifest missing/bad block".to_owned())?;
        let prefix =
            prefix.filter(|p| p.starts_with("s3://")).ok_or_else(|| "manifest missing/bad prefix".to_owned())?;
        Ok(Self { size, block_size, prefix, chunks })
    }
}

/// Derives the per-sandbox chunk store URL prefix (`s3://<bucket>/frozen/<sandbox>/chunks`) from `<object>.scratch`.
pub fn chunk_prefix_of(scratch_object: &str) -> Result<String, String> {
    let (dir, _) =
        scratch_object.rsplit_once('/').ok_or_else(|| format!("bad scratch object URL: {scratch_object}"))?;
    Ok(format!("{dir}/chunks"))
}

/// Abstracts chunk object storage so unit tests can run completely in memory without S3.
pub trait ChunkStore: Sync {
    fn put_object(&self, url: &str, data: &[u8]) -> Result<(), String>;
    fn get_object(&self, url: &str, out: &mut MmapBuf) -> Result<(), String>;
}

impl ChunkStore for S3Session {
    fn put_object(&self, url: &str, data: &[u8]) -> Result<(), String> {
        self.put_object_retry(url, data)
    }

    fn get_object(&self, url: &str, out: &mut MmapBuf) -> Result<(), String> {
        self.get_object_retry(url, out)
    }
}

/// Returns sorted block indices of `file` that intersect non-hole data extents using Linux `SEEK_DATA`/`SEEK_HOLE`,
/// falling back to all blocks `[0..total_blocks)` if `SEEK_DATA` is unsupported by the underlying filesystem.
pub fn find_data_blocks(file: &std::fs::File, size: u64, block_size: usize) -> Vec<u64> {
    if size == 0 {
        return Vec::new();
    }
    let bs = block_size as u64;
    let total_blocks = size.div_ceil(bs);
    let fd = file.as_raw_fd();
    let mut blocks = Vec::new();
    let mut pos: i64 = 0;
    let end = size as i64;
    let mut last_pushed: Option<u64> = None;

    while pos < end {
        // SAFETY: `fd` is a valid open file descriptor; `lseek` with `SEEK_DATA` has no memory-safety preconditions.
        let data_start = unsafe { libc::lseek(fd, pos, libc::SEEK_DATA) };
        if data_start < 0 {
            let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            if err == libc::ENXIO {
                // No more data extents until EOF.
                break;
            }
            // SEEK_DATA unsupported: fall back to scanning every block.
            return (0..total_blocks).collect();
        }
        if data_start >= end {
            break;
        }
        // SAFETY: `fd` is valid; `SEEK_HOLE` finds the end of the data extent starting at `data_start`.
        let hole_start = unsafe { libc::lseek(fd, data_start, libc::SEEK_HOLE) };
        let data_end = if hole_start < 0 || hole_start > end { end } else { hole_start };
        if data_end > data_start {
            let first_blk = (data_start as u64) / bs;
            let last_blk = ((data_end as u64) - 1) / bs;
            for b in first_blk..=last_blk {
                if last_pushed != Some(b) {
                    blocks.push(b);
                    last_pushed = Some(b);
                }
            }
        }
        pos = data_end.max(data_start + 1);
    }
    blocks
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

fn random_hex<const N: usize>(rng: &SystemRandom) -> Result<([u8; N], String), String> {
    let mut raw = [0u8; N];
    rng.fill(&mut raw).map_err(|_| "system RNG failed".to_owned())?;
    let h = hex_lower(&raw);
    Ok((raw, h))
}

fn is_all_zero(buf: &[u8]) -> bool {
    // Compare 8-byte chunks first for speed (~15 GB/s).
    let (prefix, aligned, suffix) = {
        // SAFETY: `align_to::<u64>` is sound for reading immutable bytes.
        unsafe { buf.align_to::<u64>() }
    };
    prefix.iter().all(|&b| b == 0) && aligned.iter().all(|&w| w == 0) && suffix.iter().all(|&b| b == 0)
}

fn seal_slice(
    key: &[u8; 32],
    plain: &[u8],
    out: &mut MmapBuf,
    frame_buf: &mut [u8],
    lz4_scratch: &mut [u8],
) -> Result<(), String> {
    out.clear();
    let mut reader = std::io::Cursor::new(plain);
    seal::seal_stream(key, &mut reader, out, frame_buf, lz4_scratch).map_err(|e| e.msg.as_str().to_owned())
}

fn open_slice(
    key: &[u8; 32],
    sealed: &[u8],
    out: &mut MmapBuf,
    frame_buf: &mut [u8],
    lz4_scratch: &mut [u8],
) -> Result<(), String> {
    out.clear();
    let mut reader = std::io::Cursor::new(sealed);
    seal::open_stream(key, &mut reader, out, frame_buf, lz4_scratch).map_err(|e| e.msg.as_str().to_owned())
}

fn write_local_manifest(path: &Path, encoded: &str) {
    let tmp = path.with_extension("manifest.tmp");
    if let Ok(mut f) = std::fs::File::create(&tmp) {
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        if f.write_all(encoded.as_bytes()).is_ok() && f.sync_data().is_ok() {
            let _ = std::fs::rename(&tmp, path);
            return;
        }
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Uploads `img_path` incrementally as 4 MiB LZ4+AES-256-GCM chunks and seals its manifest to `scratch_object`.
pub fn put_image<S: ChunkStore>(
    store: &S,
    img_path: &Path,
    scratch_object: &str,
    local_manifest_path: &Path,
    seal_key: &[u8; 32],
    block_size: usize,
) -> Result<PutSummary, String> {
    let prefix = chunk_prefix_of(scratch_object)?;
    let file = std::fs::File::open(img_path).map_err(|e| format!("open {}: {e}", img_path.display()))?;
    let size = file.metadata().map_err(|e| format!("stat {}: {e}", img_path.display()))?.len();
    let candidates = find_data_blocks(&file, size, block_size);

    // Load previous manifest (only reuse chunks that belong to the exact same sandbox chunk prefix + block size).
    let mut prev_by_idx: HashMap<u64, ChunkEntry> = HashMap::new();
    let mut prev_by_hash: HashMap<String, (String, String)> = HashMap::new();
    if let Ok(bytes) = std::fs::read(local_manifest_path)
        && let Ok(prev) = Manifest::decode(&bytes)
        && prev.prefix == prefix
        && prev.block_size == block_size
    {
        for entry in prev.chunks {
            prev_by_hash.entry(entry.sha256.clone()).or_insert_with(|| (entry.chunk_id.clone(), entry.key_hex.clone()));
            prev_by_idx.insert(entry.idx, entry);
        }
    }

    let next_cursor = AtomicUsize::new(0);
    let uploaded_count = AtomicUsize::new(0);
    let reused_count = AtomicUsize::new(0);
    let uploaded_bytes = std::sync::atomic::AtomicU64::new(0);
    let failed = AtomicBool::new(false);
    let first_err: Mutex<Option<String>> = Mutex::new(None);
    let entries: Mutex<Vec<ChunkEntry>> = Mutex::new(Vec::with_capacity(candidates.len()));

    let worker_count = WORKERS.min(candidates.len().max(1));
    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let file = &file;
            let candidates = &candidates;
            let prev_by_idx = &prev_by_idx;
            let prev_by_hash = &prev_by_hash;
            let prefix = &prefix;
            let next_cursor = &next_cursor;
            let uploaded_count = &uploaded_count;
            let reused_count = &reused_count;
            let uploaded_bytes = &uploaded_bytes;
            let failed = &failed;
            let first_err = &first_err;
            let entries = &entries;

            scope.spawn(move || {
                let rng = SystemRandom::new();
                let mut plain_buf = match MmapBuf::new(block_size) {
                    Ok(b) => b,
                    Err(e) => {
                        failed.store(true, Ordering::Relaxed);
                        first_err.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert(e);
                        return;
                    }
                };
                let mut sealed_buf = match MmapBuf::new(MAX_SEALED_CHUNK) {
                    Ok(b) => b,
                    Err(e) => {
                        failed.store(true, Ordering::Relaxed);
                        first_err.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert(e);
                        return;
                    }
                };
                let mut codec_buf = match MmapBuf::new(seal::FRAME_MAX + seal::CHUNK) {
                    Ok(b) => b,
                    Err(e) => {
                        failed.store(true, Ordering::Relaxed);
                        first_err.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert(e);
                        return;
                    }
                };

                loop {
                    if failed.load(Ordering::Relaxed) {
                        return;
                    }
                    let pos = next_cursor.fetch_add(1, Ordering::Relaxed);
                    let Some(&blk_idx) = candidates.get(pos) else { break };
                    let offset = blk_idx * (block_size as u64);
                    let want = ((size - offset) as usize).min(block_size);
                    let dst = &mut plain_buf.as_full_mut()[..want];
                    if let Err(e) = read_exact_at(file, dst, offset) {
                        failed.store(true, Ordering::Relaxed);
                        first_err.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert(e);
                        return;
                    }
                    if is_all_zero(dst) {
                        continue;
                    }
                    let digest = sha256_hex(dst);
                    if let Some(prev) = prev_by_idx.get(&blk_idx).filter(|p| p.sha256 == digest) {
                        reused_count.fetch_add(1, Ordering::Relaxed);
                        entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(prev.clone());
                        continue;
                    }
                    if let Some((cid, key_hex)) = prev_by_hash.get(&digest) {
                        reused_count.fetch_add(1, Ordering::Relaxed);
                        entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(ChunkEntry {
                            idx: blk_idx,
                            sha256: digest,
                            chunk_id: cid.clone(),
                            key_hex: key_hex.clone(),
                        });
                        continue;
                    }

                    let (_, chunk_id) = match random_hex::<16>(&rng) {
                        Ok(v) => v,
                        Err(e) => {
                            failed.store(true, Ordering::Relaxed);
                            first_err.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert(e);
                            return;
                        }
                    };
                    let (chunk_key, key_hex) = match random_hex::<32>(&rng) {
                        Ok(v) => v,
                        Err(e) => {
                            failed.store(true, Ordering::Relaxed);
                            first_err.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert(e);
                            return;
                        }
                    };
                    let (frame_buf, lz4_scratch) = codec_buf.as_full_mut().split_at_mut(seal::FRAME_MAX);
                    if let Err(e) = seal_slice(&chunk_key, dst, &mut sealed_buf, frame_buf, lz4_scratch) {
                        failed.store(true, Ordering::Relaxed);
                        first_err.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert(e);
                        return;
                    }
                    let chunk_url = format!("{prefix}/{chunk_id}");
                    if let Err(e) = store.put_object(&chunk_url, sealed_buf.as_slice()) {
                        failed.store(true, Ordering::Relaxed);
                        first_err.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert(e);
                        return;
                    }
                    uploaded_count.fetch_add(1, Ordering::Relaxed);
                    uploaded_bytes.fetch_add(sealed_buf.as_slice().len() as u64, Ordering::Relaxed);
                    entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(ChunkEntry {
                        idx: blk_idx,
                        sha256: digest,
                        chunk_id,
                        key_hex,
                    });
                }
            });
        }
    });

    if let Some(e) = first_err.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner) {
        return Err(e);
    }

    let mut chunks = entries.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner);
    chunks.sort_by_key(|c| c.idx);
    let total_blocks = chunks.len();
    let manifest = Manifest { size, block_size, prefix, chunks };
    let encoded = manifest.encode();

    let mut sealed_manifest = MmapBuf::new(encoded.len() + 64 * 1024)?;
    let mut codec_buf = MmapBuf::new(seal::FRAME_MAX + seal::CHUNK)?;
    let (frame_buf, lz4_scratch) = codec_buf.as_full_mut().split_at_mut(seal::FRAME_MAX);
    seal_slice(seal_key, encoded.as_bytes(), &mut sealed_manifest, frame_buf, lz4_scratch)?;
    store.put_object(scratch_object, sealed_manifest.as_slice())?;
    write_local_manifest(local_manifest_path, &encoded);

    Ok(PutSummary {
        total_blocks,
        uploaded: uploaded_count.load(Ordering::Relaxed),
        reused: reused_count.load(Ordering::Relaxed),
        uploaded_bytes: uploaded_bytes.load(Ordering::Relaxed),
    })
}

/// Restores a chunked block image from `manifest` in parallel directly into `img_path` and saves `local_manifest_path`.
pub fn restore_from_manifest<S: ChunkStore>(
    store: &S,
    manifest: &Manifest,
    img_path: &Path,
    local_manifest_path: &Path,
) -> Result<(), String> {
    let _ = std::fs::remove_file(img_path);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .read(true)
        .open(img_path)
        .map_err(|e| format!("create {}: {e}", img_path.display()))?;
    file.set_len(manifest.size).map_err(|e| format!("truncate {} to {}: {e}", img_path.display(), manifest.size))?;

    let next_cursor = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let first_err: Mutex<Option<String>> = Mutex::new(None);
    let worker_count = WORKERS.min(manifest.chunks.len().max(1));

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let file = &file;
            let chunks = &manifest.chunks;
            let prefix = &manifest.prefix;
            let block_size = manifest.block_size;
            let size = manifest.size;
            let next_cursor = &next_cursor;
            let failed = &failed;
            let first_err = &first_err;

            scope.spawn(move || {
                let mut sealed_buf = match MmapBuf::new(MAX_SEALED_CHUNK) {
                    Ok(b) => b,
                    Err(e) => {
                        failed.store(true, Ordering::Relaxed);
                        first_err.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert(e);
                        return;
                    }
                };
                let mut plain_buf = match MmapBuf::new(block_size) {
                    Ok(b) => b,
                    Err(e) => {
                        failed.store(true, Ordering::Relaxed);
                        first_err.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert(e);
                        return;
                    }
                };
                let mut codec_buf = match MmapBuf::new(seal::FRAME_MAX + seal::CHUNK) {
                    Ok(b) => b,
                    Err(e) => {
                        failed.store(true, Ordering::Relaxed);
                        first_err.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert(e);
                        return;
                    }
                };

                loop {
                    if failed.load(Ordering::Relaxed) {
                        return;
                    }
                    let pos = next_cursor.fetch_add(1, Ordering::Relaxed);
                    let Some(entry) = chunks.get(pos) else { break };
                    let offset = entry.idx * (block_size as u64);
                    if offset >= size {
                        failed.store(true, Ordering::Relaxed);
                        first_err
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .get_or_insert(format!("block {} past image size {size}", entry.idx));
                        return;
                    }
                    let Some(chunk_key) = seal::parse_hex_key(&entry.key_hex) else {
                        failed.store(true, Ordering::Relaxed);
                        first_err
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .get_or_insert(format!("bad chunk key at block {}", entry.idx));
                        return;
                    };
                    let chunk_url = format!("{prefix}/{}", entry.chunk_id);
                    if let Err(e) = store.get_object(&chunk_url, &mut sealed_buf) {
                        failed.store(true, Ordering::Relaxed);
                        first_err.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert(e);
                        return;
                    }
                    let (frame_buf, lz4_scratch) = codec_buf.as_full_mut().split_at_mut(seal::FRAME_MAX);
                    if let Err(e) =
                        open_slice(&chunk_key, sealed_buf.as_slice(), &mut plain_buf, frame_buf, lz4_scratch)
                    {
                        failed.store(true, Ordering::Relaxed);
                        first_err.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert(e);
                        return;
                    }
                    let plain = plain_buf.as_slice();
                    let expected_len = ((size - offset) as usize).min(block_size);
                    if plain.len() != expected_len {
                        failed.store(true, Ordering::Relaxed);
                        first_err.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert(format!(
                            "block {} length {} != {expected_len}",
                            entry.idx,
                            plain.len()
                        ));
                        return;
                    }
                    let got_hash = sha256_hex(plain);
                    if got_hash != entry.sha256 {
                        failed.store(true, Ordering::Relaxed);
                        first_err
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .get_or_insert(format!("block {} digest mismatch", entry.idx));
                        return;
                    }
                    if let Err(e) = write_all_at(file, plain, offset) {
                        failed.store(true, Ordering::Relaxed);
                        first_err.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert(e);
                        return;
                    }
                }
            });
        }
    });

    if let Some(e) = first_err.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner) {
        let _ = std::fs::remove_file(img_path);
        return Err(e);
    }
    write_local_manifest(local_manifest_path, &manifest.encode());
    Ok(())
}

fn read_exact_at(file: &std::fs::File, mut dst: &mut [u8], mut offset: u64) -> Result<(), String> {
    while !dst.is_empty() {
        match file.read_at(dst, offset) {
            Ok(0) => return Err(format!("unexpected EOF at offset {offset}")),
            Ok(n) => {
                dst = &mut dst[n..];
                offset += n as u64;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(format!("pread({offset}): {e}")),
        }
    }
    Ok(())
}

fn write_all_at(file: &std::fs::File, mut src: &[u8], mut offset: u64) -> Result<(), String> {
    while !src.is_empty() {
        match file.write_at(src, offset) {
            Ok(0) => return Err(format!("short pwrite at offset {offset}")),
            Ok(n) => {
                src = &src[n..];
                offset += n as u64;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(format!("pwrite({offset}): {e}")),
        }
    }
    Ok(())
}

fn extract_legacy_tar(tar_dir: &Path, tar_bytes: &[u8]) -> Result<(), String> {
    use std::process::{Command, Stdio};
    let mut child = Command::new("tar")
        .args(["--sparse", "-C", &tar_dir.to_string_lossy(), "-xf", "-"])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn tar: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(tar_bytes).map_err(|e| format!("write tar stdin: {e}"))?;
    }
    let out = child.wait_with_output().map_err(|e| format!("wait tar: {e}"))?;
    if !out.status.success() {
        return Err(format!("legacy tar extract failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(())
}

fn extract_legacy_tar_streaming(
    s3: &S3Session,
    scratch_object: &str,
    seal_key: &[u8; 32],
    tar_dir: &Path,
) -> Result<(), String> {
    use std::process::{Command, Stdio};
    let mut child = Command::new("tar")
        .args(["--sparse", "-C", &tar_dir.to_string_lossy(), "-xf", "-"])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn tar: {e}"))?;
    let mut tar_in = child.stdin.take().ok_or_else(|| "tar stdin unavailable".to_owned())?;

    // Stream S3 -> open -> tar stdin via an OS pipe so large legacy archives never buffer in RAM.
    let (mut pipe_r, mut pipe_w) = std::io::pipe().map_err(|e| format!("pipe: {e}"))?;
    let open_res = std::thread::scope(|scope| {
        let writer = scope.spawn(move || {
            let r = s3.get_stream(scratch_object, &mut pipe_w);
            drop(pipe_w);
            r
        });
        let mut codec_buf = MmapBuf::new(seal::FRAME_MAX + seal::CHUNK)?;
        let (frame_buf, lz4_scratch) = codec_buf.as_full_mut().split_at_mut(seal::FRAME_MAX);
        let opened = seal::open_stream(seal_key, &mut pipe_r, &mut tar_in, frame_buf, lz4_scratch)
            .map_err(|e| e.msg.as_str().to_owned());
        drop(tar_in);
        let dl = writer.join().unwrap_or_else(|_| Err("s3 download thread panicked".into()));
        dl.and(opened)
    });
    let out = child.wait_with_output().map_err(|e| format!("wait tar: {e}"))?;
    open_res?;
    if !out.status.success() {
        return Err(format!("legacy tar extract failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(())
}

/// `sandboxd scratch-put <img_path> <s3://.../object.scratch> <local_manifest_path>`
pub fn put_main(args: &[String]) -> i32 {
    let [img, scratch_obj, manifest_path] = args else {
        eprintln!("usage: sandboxd scratch-put <img_path> <s3://.../object.scratch> <local_manifest_path>");
        return 2;
    };
    let Some(seal_key) = seal::key_from_env() else {
        eprintln!("sandboxd scratch-put: SBX_SEAL_KEY must be 64 hex digits");
        return 2;
    };
    let s3 = match S3Session::from_env(scratch_obj, true) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("sandboxd scratch-put: {e}");
            return 1;
        }
    };
    match put_image(&s3, Path::new(img), scratch_obj, Path::new(manifest_path), &seal_key, BLOCK_SIZE) {
        Ok(sum) => {
            eprintln!(
                "sandboxd scratch-put: blocks={} uploaded={} reused={} uploaded_bytes={}",
                sum.total_blocks, sum.uploaded, sum.reused, sum.uploaded_bytes
            );
            0
        }
        Err(e) => {
            eprintln!("sandboxd scratch-put: {e}");
            1
        }
    }
}

/// `sandboxd scratch-get <s3://.../object.scratch> <img_path> <local_manifest_path>`
pub fn get_main(args: &[String]) -> i32 {
    let [scratch_obj, img, manifest_path] = args else {
        eprintln!("usage: sandboxd scratch-get <s3://.../object.scratch> <img_path> <local_manifest_path>");
        return 2;
    };
    let Some(seal_key) = seal::key_from_env() else {
        eprintln!("sandboxd scratch-get: SBX_SEAL_KEY must be 64 hex digits");
        return 2;
    };
    let s3 = match S3Session::from_env(scratch_obj, false) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("sandboxd scratch-get: {e}");
            return 1;
        }
    };
    let img_path = Path::new(img);
    let tar_dir = img_path.parent().unwrap_or_else(|| Path::new("/var/lib/sbx/scratch"));
    let res = (|| -> Result<(), String> {
        if let Some(sz) = s3.head_size(scratch_obj)
            && sz as usize > MAX_MANIFEST_BYTES
        {
            return extract_legacy_tar_streaming(&s3, scratch_obj, &seal_key, tar_dir);
        }
        let mut raw = MmapBuf::new(MAX_MANIFEST_BYTES)?;
        s3.get_object_retry(scratch_obj, &mut raw)?;
        let mut opened = MmapBuf::new(MAX_MANIFEST_BYTES)?;
        let mut codec_buf = MmapBuf::new(seal::FRAME_MAX + seal::CHUNK)?;
        let (frame_buf, lz4_scratch) = codec_buf.as_full_mut().split_at_mut(seal::FRAME_MAX);
        open_slice(&seal_key, raw.as_slice(), &mut opened, frame_buf, lz4_scratch)?;
        if opened.as_slice().starts_with(MAGIC) {
            let manifest = Manifest::decode(opened.as_slice())?;
            restore_from_manifest(&s3, &manifest, img_path, Path::new(manifest_path))
        } else {
            extract_legacy_tar(tar_dir, opened.as_slice())
        }
    })();
    match res {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("sandboxd scratch-get: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MemStore {
        objects: Mutex<HashMap<String, Vec<u8>>>,
    }

    impl MemStore {
        fn new() -> Self {
            Self { objects: Mutex::new(HashMap::new()) }
        }
    }

    impl ChunkStore for MemStore {
        fn put_object(&self, url: &str, data: &[u8]) -> Result<(), String> {
            self.objects.lock().unwrap().insert(url.to_owned(), data.to_vec());
            Ok(())
        }

        fn get_object(&self, url: &str, out: &mut MmapBuf) -> Result<(), String> {
            let guard = self.objects.lock().unwrap();
            let bytes = guard.get(url).ok_or_else(|| format!("404 {url}"))?;
            out.clear();
            out.push_slice(bytes)
        }
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("sbx-blk-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn incremental_put_and_parallel_get_roundtrip_with_dirty_block_tracking() {
        let dir = temp_dir("roundtrip");
        let img = dir.join("sbx-1.img");
        let manifest_local = dir.join("sbx-1.manifest");
        let restored = dir.join("sbx-1-restored.img");
        let restored_manifest = dir.join("sbx-1-restored.manifest");
        let bs = 64 * 1024; // 64 KiB test block size for fast unit test
        let size = (bs as u64) * 10; // 10 blocks; leave 7 sparse/zero

        let f = std::fs::OpenOptions::new().create(true).truncate(true).write(true).read(true).open(&img).unwrap();
        f.set_len(size).unwrap();
        let blk0 = vec![b'A'; bs]; // highly compressible
        let blk3: Vec<u8> = (0..bs).map(|i| ((i * 31) ^ (i >> 3)) as u8).collect(); // patterned
        let blk9 = vec![b'Z'; bs]; // tail block
        f.write_all_at(&blk0, 0).unwrap();
        f.write_all_at(&blk3, (bs as u64) * 3).unwrap();
        f.write_all_at(&blk9, (bs as u64) * 9).unwrap();
        drop(f);

        let store = MemStore::new();
        let k1 = [0x11u8; 32];
        let obj1 = "s3://bucket/frozen/sbx-1/f1.scratch";
        let sum1 = put_image(&store, &img, obj1, &manifest_local, &k1, bs).unwrap();
        assert_eq!(sum1.total_blocks, 3);
        assert_eq!(sum1.uploaded, 3);
        assert_eq!(sum1.reused, 0);

        // Modify only block 3 and checkpoint again under a brand new freeze key k2: blocks 0 and 9 must be reused!
        let f = std::fs::OpenOptions::new().write(true).open(&img).unwrap();
        let blk3_v2 = vec![b'Q'; bs];
        f.write_all_at(&blk3_v2, (bs as u64) * 3).unwrap();
        drop(f);

        let k2 = [0x22u8; 32];
        let obj2 = "s3://bucket/frozen/sbx-1/f2.scratch";
        let sum2 = put_image(&store, &img, obj2, &manifest_local, &k2, bs).unwrap();
        assert_eq!(sum2.total_blocks, 3);
        assert_eq!(sum2.uploaded, 1, "only the 1 dirty block should upload");
        assert_eq!(sum2.reused, 2, "unchanged blocks 0 and 9 must be reused");

        // Open sealed manifest under k2 and restore into a brand new file.
        let sealed_manifest = store.objects.lock().unwrap().get(obj2).unwrap().clone();
        let mut opened = MmapBuf::new(MAX_MANIFEST_BYTES).unwrap();
        let mut codec = MmapBuf::new(seal::FRAME_MAX + seal::CHUNK).unwrap();
        let (fb, ls) = codec.as_full_mut().split_at_mut(seal::FRAME_MAX);
        open_slice(&k2, &sealed_manifest, &mut opened, fb, ls).unwrap();
        let decoded = Manifest::decode(opened.as_slice()).unwrap();
        restore_from_manifest(&store, &decoded, &restored, &restored_manifest).unwrap();

        assert_eq!(std::fs::read(&restored).unwrap(), std::fs::read(&img).unwrap());
        assert!(restored_manifest.exists(), "thaw must seed local manifest on the new host");

        // Corrupt a chunk in S3 and ensure restore fails cleanly instead of producing silent corruption.
        let bad_url = format!("{}/{}", decoded.prefix, decoded.chunks[0].chunk_id);
        store.objects.lock().unwrap().get_mut(&bad_url).unwrap()[10] ^= 0xff;
        assert!(restore_from_manifest(&store, &decoded, &restored, &restored_manifest).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
