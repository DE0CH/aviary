//! S3 for a frozen sandbox's two objects (jarvis4 docs/PLAN-fabric.md, "How a frozen image travels"), with no AWS CLI
//! on the host: `sandboxd s3-put s3://<bucket>/<key>` uploads stdin as a concurrent multipart upload of unknown length
//! (4 × 16 MiB parts in this stage's own memory, never the daemon's), `sandboxd s3-get s3://<bucket>/<key>` writes the
//! object to stdout (8 × 8 MiB concurrent Range GETs when the object is larger than 8 MiB, streaming fallback for
//! smaller objects or endpoints without HEAD/Range). Supports both standard S3 buckets and S3 Express One Zone
//! directory buckets (`--<az-id>--x-s3`, via `CreateSession` + `s3express` SigV4). Requests are signed here (SigV4,
//! [`sign`]: pure, checked against AWS's published example) and sent with curl, as the host's image fetches are.
//! Credentials come from the stage's environment (`AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN`,
//! `AWS_DEFAULT_REGION`): short-lived ones for these objects only. `SBX_S3_ENDPOINT` (tests) names another endpoint,
//! addressed path-style.

use ring::hmac;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};

/// A page-mapped byte buffer bypassing sandboxd's small fixed Rust heap arena (`MEMORY.md`), freed on drop.
pub(crate) struct MmapBuf {
    ptr: *mut u8,
    cap: usize,
    len: usize,
}

// SAFETY: MmapBuf owns an exclusive private anonymous mapping; moving ownership across threads is sound.
unsafe impl Send for MmapBuf {}

impl MmapBuf {
    pub(crate) fn new(cap: usize) -> Result<Self, String> {
        let alloc = cap.max(1);
        // SAFETY: anonymous private mapping, checked against MAP_FAILED below, unmapped in Drop.
        let p = unsafe {
            libc::mmap(
                core::ptr::null_mut(),
                alloc,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if p == libc::MAP_FAILED {
            return Err(format!("mmap({alloc}) failed"));
        }
        Ok(Self { ptr: p.cast::<u8>(), cap: alloc, len: 0 })
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        // SAFETY: self.ptr is valid for self.cap bytes and self.len <= self.cap.
        unsafe { core::slice::from_raw_parts(self.ptr, self.len) }
    }

    pub(crate) fn as_full_mut(&mut self) -> &mut [u8] {
        // SAFETY: self.ptr is exclusively owned and valid for self.cap bytes.
        unsafe { core::slice::from_raw_parts_mut(self.ptr, self.cap) }
    }

    pub(crate) fn clear(&mut self) {
        self.len = 0;
    }

    pub(crate) fn set_len(&mut self, n: usize) {
        assert!(n <= self.cap);
        self.len = n;
    }

    pub(crate) fn push_slice(&mut self, src: &[u8]) -> Result<(), String> {
        if self.len + src.len() > self.cap {
            return Err(format!("buffer overflow ({} + {} > {})", self.len, src.len(), self.cap));
        }
        // SAFETY: range [self.len..self.len + src.len()] is within the exclusive mapping.
        unsafe {
            core::ptr::copy_nonoverlapping(src.as_ptr(), self.ptr.add(self.len), src.len());
        }
        self.len += src.len();
        Ok(())
    }
}

impl std::io::Write for MmapBuf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.push_slice(buf).map_err(std::io::Error::other)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Drop for MmapBuf {
    fn drop(&mut self) {
        // SAFETY: self.ptr and self.cap came from a successful libc::mmap in MmapBuf::new.
        unsafe {
            let _ = libc::munmap(self.ptr.cast(), self.cap);
        }
    }
}

/// What a request is signed with.
pub struct Creds<'a> {
    pub access_key_id: &'a str,
    pub secret_access_key: &'a str,
    pub session_token: Option<&'a str>,
    pub region: &'a str,
}

/// Resolved request credentials: either standard STS (`x-amz-security-token`) or an S3 Express session
/// (`x-amz-s3session-token`).
struct AuthCreds {
    access_key_id: String,
    secret_access_key: String,
    security_token: Option<String>,
    s3session_token: Option<String>,
    region: String,
}

impl AuthCreds {
    fn from_base(c: &Creds<'_>) -> Self {
        Self {
            access_key_id: c.access_key_id.to_owned(),
            secret_access_key: c.secret_access_key.to_owned(),
            security_token: c.session_token.map(str::to_owned),
            s3session_token: None,
            region: c.region.to_owned(),
        }
    }

    fn as_creds(&self) -> Creds<'_> {
        Creds {
            access_key_id: &self.access_key_id,
            secret_access_key: &self.secret_access_key,
            session_token: self.security_token.as_deref(),
            region: &self.region,
        }
    }
}

/// The hex of SHA-256 over `b`.
pub fn sha256_hex(b: &[u8]) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, b).as_ref())
}

fn hex(b: &[u8]) -> String {
    use core::fmt::Write as _;
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        let _ = write!(s, "{x:02x}");
    }
    s
}

fn hmac(key: &[u8], msg: &[u8]) -> Vec<u8> {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), msg).as_ref().to_vec()
}

/// RFC 3986 encoding as SigV4 wants it: unreserved characters as they are, `/` too when `keep_slash`.
pub fn uri_encode(s: &str, keep_slash: bool) -> String {
    use core::fmt::Write as _;
    let mut o = String::with_capacity(s.len());
    for &c in s.as_bytes() {
        if c.is_ascii_alphanumeric() || b"-_.~".contains(&c) || (keep_slash && c == b'/') {
            o.push(c as char);
        } else {
            let _ = write!(o, "%{c:02X}");
        }
    }
    o
}

/// The `Authorization` header of a standard S3 SigV4 request.
#[cfg(test)]
pub fn sign(
    method: &str,
    path: &str,
    query: &[(&str, &str)],
    headers: &[(&str, &str)],
    payload_hash: &str,
    amz_date: &str,
    c: &Creds<'_>,
) -> String {
    sign_service(method, path, query, headers, payload_hash, amz_date, c, "s3")
}

/// The `Authorization` header of a SigV4 request for `service` (`"s3"` or `"s3express"`).
#[allow(clippy::too_many_arguments)]
pub fn sign_service(
    method: &str,
    path: &str,
    query: &[(&str, &str)],
    headers: &[(&str, &str)],
    payload_hash: &str,
    amz_date: &str,
    c: &Creds<'_>,
    service: &str,
) -> String {
    let mut q: Vec<(String, String)> =
        query.iter().map(|(k, v)| (uri_encode(k, false), uri_encode(v, false))).collect();
    q.sort();
    let cq = q.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&");
    let mut h: Vec<(String, String)> =
        headers.iter().map(|(k, v)| (k.to_ascii_lowercase(), v.trim().to_owned())).collect();
    h.sort();
    let ch = h.iter().fold(String::new(), |mut o, (k, v)| {
        use core::fmt::Write as _;
        let _ = writeln!(o, "{k}:{v}");
        o
    });
    let signed = h.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(";");
    let canonical = format!("{method}\n{}\n{cq}\n{ch}\n{signed}\n{payload_hash}", uri_encode(path, true));
    let date = &amz_date[..8];
    let scope = format!("{date}/{}/{service}/aws4_request", c.region);
    let to_sign = format!("AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}", sha256_hex(canonical.as_bytes()));
    let k = hmac(format!("AWS4{}", c.secret_access_key).as_bytes(), date.as_bytes());
    let k = hmac(&k, c.region.as_bytes());
    let k = hmac(&k, service.as_bytes());
    let k = hmac(&k, b"aws4_request");
    let sig = hex(&hmac(&k, to_sign.as_bytes()));
    format!("AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed}, Signature={sig}", c.access_key_id)
}

/// If `bucket` is an S3 Express One Zone directory bucket (`<base>--<az-id>--x-s3`), returns `<az-id>`.
pub fn s3express_az(bucket: &str) -> Option<&str> {
    let prefix = bucket.strip_suffix("--x-s3")?;
    let (base, az) = prefix.rsplit_once("--")?;
    if base.is_empty()
        || az.is_empty()
        || !az.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return None;
    }
    Some(az)
}

// ---- the stages -----------------------------------------------------------------------------------------------------

/// One part of a concurrent multipart upload (4 × 16 MiB = 64 MiB peak buffer; S3 allows 10 000 parts = 160 GiB).
const PART: usize = 16 << 20;
const PUT_WORKERS: usize = 4;

/// One chunk of a concurrent range download (8 × 8 MiB = 64 MiB peak buffer).
const GET_CHUNK: u64 = 8 << 20;
const GET_WORKERS: usize = 8;

/// Maximum attempts for a single idempotent part PUT or range GET before failing.
const MAX_ATTEMPTS: usize = 3;

/// Where an object is: the URL curl asks, the `host` it sends, the path signed, and the SigV4 service name.
#[derive(Clone)]
struct Target {
    url_base: String,
    host: String,
    path: String,
    service: &'static str,
    is_express: bool,
}

fn target(object: &str, region: &str, endpoint: Option<&str>) -> Result<Target, String> {
    let rest = object.strip_prefix("s3://").ok_or("not an s3:// URL")?;
    let (bucket, key) =
        rest.split_once('/').filter(|(b, k)| !b.is_empty() && !k.is_empty()).ok_or("no bucket or key")?;
    Ok(if let Some(e) = endpoint {
        let host = e.split_once("://").map_or(e, |(_, h)| h).trim_end_matches('/').to_owned();
        let path = format!("/{bucket}/{key}");
        Target {
            url_base: format!("{}{}", e.trim_end_matches('/'), uri_encode(&path, true)),
            host,
            path,
            service: "s3",
            is_express: false,
        }
    } else if let Some(az) = s3express_az(bucket) {
        let host = format!("{bucket}.s3express-{az}.{region}.amazonaws.com");
        let path = format!("/{key}");
        Target {
            url_base: format!("https://{host}{}", uri_encode(&path, true)),
            host,
            path,
            service: "s3express",
            is_express: true,
        }
    } else {
        let host = format!("{bucket}.s3.{region}.amazonaws.com");
        let path = format!("/{key}");
        Target {
            url_base: format!("https://{host}{}", uri_encode(&path, true)),
            host,
            path,
            service: "s3",
            is_express: false,
        }
    })
}

fn amz_now() -> String {
    // ISO 8601 basic, as SigV4 wants: from util::iso's 2026-11-17T18:54:16.956Z
    let iso = crate::util::iso(crate::util::now_ms());
    let s: String = iso.as_str().chars().filter(|c| c.is_ascii_digit() || *c == 'T').collect();
    format!("{}Z", &s[..15])
}

/// Calls S3 Express `CreateSession` (`GET /?session`) to obtain a short-lived directory-bucket session token.
fn create_express_session(base: &Creds<'_>, t: &Target, write: bool) -> Result<AuthCreds, String> {
    let session_target = Target {
        url_base: format!("https://{}/", t.host),
        host: t.host.clone(),
        path: "/".to_owned(),
        service: "s3express",
        is_express: true,
    };
    let mode = if write { "ReadWrite" } else { "ReadOnly" };
    let auth = AuthCreds::from_base(base);
    let mut body = Vec::new();
    let (code, tail) = request_inner(
        &auth,
        &session_target,
        "GET",
        &[("session", "")],
        &[("x-amz-create-session-mode", mode)],
        None,
        &mut body,
        false,
        false,
    )?;
    body.extend_from_slice(&tail);
    if code != 200 {
        return Err(format!("S3 Express CreateSession failed: {}", why(code, &body)));
    }
    let ak = xml_tag(&body, "AccessKeyId").ok_or("S3 Express CreateSession: missing AccessKeyId")?;
    let sk = xml_tag(&body, "SecretAccessKey").ok_or("S3 Express CreateSession: missing SecretAccessKey")?;
    let st = xml_tag(&body, "SessionToken").ok_or("S3 Express CreateSession: missing SessionToken")?;
    Ok(AuthCreds {
        access_key_id: ak,
        secret_access_key: sk,
        security_token: None,
        s3session_token: Some(st),
        region: base.region.to_owned(),
    })
}

fn resolve_auth(base: &Creds<'_>, t: &Target, write: bool) -> Result<AuthCreds, String> {
    if t.is_express { create_express_session(base, t, write) } else { Ok(AuthCreds::from_base(base)) }
}

/// One signed request with curl; `body` goes on its stdin. The status and the response body.
fn request(
    c: &AuthCreds,
    t: &Target,
    method: &str,
    query: &[(&str, &str)],
    extra_headers: &[(&str, &str)],
    body: Option<&[u8]>,
    out: &mut dyn std::io::Write,
) -> Result<(u16, Vec<u8>), String> {
    request_inner(c, t, method, query, extra_headers, body, out, false, method == "GET")
}

/// [`request`], with optional response headers (`-i`) and streaming mode (when `stream_body` is true, curl uses
/// `--fail` and all but the trailing status line is flushed directly to `out`).
#[allow(clippy::too_many_arguments)]
fn request_inner(
    c: &AuthCreds,
    t: &Target,
    method: &str,
    query: &[(&str, &str)],
    extra_headers: &[(&str, &str)],
    body: Option<&[u8]>,
    out: &mut dyn std::io::Write,
    with_headers: bool,
    stream_body: bool,
) -> Result<(u16, Vec<u8>), String> {
    use std::io::{Read as _, Write as _};
    let date = amz_now();
    let mut headers: Vec<(&str, &str)> =
        vec![("host", &t.host), ("x-amz-content-sha256", "UNSIGNED-PAYLOAD"), ("x-amz-date", &date)];
    if let Some(tok) = c.security_token.as_deref() {
        headers.push(("x-amz-security-token", tok));
    }
    if let Some(tok) = c.s3session_token.as_deref() {
        headers.push(("x-amz-s3session-token", tok));
    }
    headers.extend_from_slice(extra_headers);
    let creds = c.as_creds();
    let auth = sign_service(method, &t.path, query, &headers, "UNSIGNED-PAYLOAD", &date, &creds, t.service);
    let mut url = t.url_base.clone();
    if !query.is_empty() {
        url.push('?');
        url.push_str(
            &query
                .iter()
                .map(|(k, v)| {
                    if v.is_empty() && matches!(*k, "uploads" | "session") {
                        (*k).to_owned()
                    } else {
                        format!("{}={}", uri_encode(k, false), uri_encode(v, false))
                    }
                })
                .collect::<Vec<_>>()
                .join("&"),
        );
    }
    let mut cmd = std::process::Command::new("curl");
    cmd.args(["-sS", "-w", "\n%{http_code}", "--max-time", "900"]);
    if method == "HEAD" {
        cmd.arg("--head");
    } else {
        cmd.args(["-X", method]);
    }
    if with_headers && method != "HEAD" {
        cmd.arg("-i");
    }
    if stream_body {
        cmd.arg("--fail");
    }
    for (k, v) in headers.iter().filter(|(k, _)| *k != "host") {
        cmd.arg("-H").arg(format!("{k}: {v}"));
    }
    cmd.arg("-H").arg(format!("Authorization: {auth}"));
    if let Some(b) = body {
        cmd.args(["--data-binary", "@-", "-H", "Content-Type:"]);
        cmd.arg("-H").arg(format!("Content-Length: {}", b.len()));
    }
    cmd.arg(&url);
    cmd.stdin(if body.is_some() { std::process::Stdio::piped() } else { std::process::Stdio::null() });
    cmd.stdout(std::process::Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("curl: {e}"))?;
    if let (Some(b), Some(mut i)) = (body, child.stdin.take()) {
        i.write_all(b).map_err(|e| format!("curl's stdin: {e}"))?;
    }
    let mut so = child.stdout.take().ok_or("curl's stdout")?;
    let mut held: Vec<u8> = Vec::new();
    let mut buf = [0u8; 16 << 10];
    loop {
        let n = so.read(&mut buf).map_err(|e| format!("curl's stdout: {e}"))?;
        if n == 0 {
            break;
        }
        held.extend_from_slice(&buf[..n]);
        if stream_body && held.len() > 64 {
            let keep = held.len() - 64;
            out.write_all(&held[..keep]).map_err(|e| format!("writing: {e}"))?;
            held.drain(..keep);
        }
    }
    let st = child.wait().map_err(|e| format!("curl: {e}"))?;
    // curl --fail: 22 is an error answer (its status follows on stdout all the same)
    if !st.success() && st.code() != Some(22) {
        return Err(format!("curl exited {st}"));
    }
    let nl = held.iter().rposition(|b| *b == b'\n').ok_or("no status from curl")?;
    let code: u16 =
        std::str::from_utf8(&held[nl + 1..]).ok().and_then(|s| s.trim().parse().ok()).ok_or("no status from curl")?;
    held.truncate(nl);
    Ok((code, held))
}

/// An error answer in a line: S3's `Code: Message`, else the start of the body.
fn why(code: u16, body: &[u8]) -> String {
    match (xml_tag(body, "Code"), xml_tag(body, "Message")) {
        (Some(c), Some(m)) => format!("HTTP {code} {c}: {m}"),
        (Some(c), None) => format!("HTTP {code} {c}"),
        _ => format!("HTTP {code} {}", String::from_utf8_lossy(&body[..body.len().min(300)]).trim()),
    }
}

fn xml_tag(body: &[u8], tag: &str) -> Option<String> {
    let s = std::str::from_utf8(body).ok()?;
    let a = s.find(&format!("<{tag}>"))? + tag.len() + 2;
    let b = s[a..].find(&format!("</{tag}>"))? + a;
    Some(s[a..b].to_owned())
}

fn header_value(headers: &[u8], name: &str) -> Option<String> {
    let text = String::from_utf8_lossy(headers);
    text.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case(name).then(|| v.trim().to_owned())
    })
}

/// Reads until `buf` is full or the input ends.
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

/// `HEAD <object>` to read `Content-Length`; returns `None` when unsupported or absent (caller falls back to stream GET).
fn head_size(c: &AuthCreds, t: &Target) -> Option<u64> {
    let mut sink = std::io::sink();
    let (code, headers) = request_inner(c, t, "HEAD", &[], &[], None, &mut sink, true, false).ok()?;
    if code != 200 {
        return None;
    }
    header_value(&headers, "content-length")?.parse::<u64>().ok()
}

/// Downloads a single inclusive byte range `[start..=end]` into an [`MmapBuf`] with retries.
fn get_range(c: &AuthCreds, t: &Target, start: u64, end: u64) -> Result<MmapBuf, String> {
    let expected = (end - start + 1) as usize;
    let range_hdr = format!("bytes={start}-{end}");
    let mut last_err = String::new();
    let mut data = MmapBuf::new(expected)?;
    for attempt in 1..=MAX_ATTEMPTS {
        data.clear();
        match request(c, t, "GET", &[], &[("range", &range_hdr)], None, &mut data) {
            Ok((206 | 200, tail)) => {
                if let Err(e) = data.push_slice(&tail) {
                    last_err = format!("range {start}-{end}: {e}");
                } else if data.as_slice().len() == expected {
                    return Ok(data);
                } else {
                    last_err = format!("range {start}-{end}: got {} bytes, want {expected}", data.as_slice().len());
                }
            }
            Ok((code, tail)) => {
                last_err = format!("range {start}-{end}: {}", why(code, &tail));
                if (400..500).contains(&code) && code != 429 && code != 408 {
                    return Err(last_err);
                }
            }
            Err(e) => last_err = format!("range {start}-{end}: {e}"),
        }
        if attempt < MAX_ATTEMPTS {
            std::thread::sleep(std::time::Duration::from_millis(200 * attempt as u64));
        }
    }
    Err(last_err)
}

/// Downloads `object` to `out`, using `GET_WORKERS` concurrent 8 MiB range requests for objects > 8 MiB.
fn get(c: &AuthCreds, t: &Target, out: &mut dyn std::io::Write) -> Result<(), String> {
    let total = match head_size(c, t) {
        Some(sz) if sz > GET_CHUNK => sz,
        _ => {
            return match request(c, t, "GET", &[], &[], None, out) {
                Ok((200, rest)) => out.write_all(&rest).and_then(|()| out.flush()).map_err(|e| e.to_string()),
                Ok((code, rest)) => Err(why(code, &rest)),
                Err(e) => Err(e),
            };
        }
    };

    let num_chunks = total.div_ceil(GET_CHUNK) as usize;
    let workers = GET_WORKERS.min(num_chunks);

    struct Shared {
        next_fetch: usize,
        next_write: usize,
        ready: BTreeMap<usize, MmapBuf>,
        err: Option<String>,
    }

    let state = Mutex::new(Shared { next_fetch: 0, next_write: 0, ready: BTreeMap::new(), err: None });
    let cv = Condvar::new();

    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let idx = {
                        let mut st = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        loop {
                            if st.err.is_some() || st.next_fetch >= num_chunks {
                                return;
                            }
                            // Bound total in-flight + buffered chunks to GET_WORKERS (<= 64 MiB peak).
                            if st.next_fetch < st.next_write + GET_WORKERS {
                                let i = st.next_fetch;
                                st.next_fetch += 1;
                                break i;
                            }
                            st = cv.wait(st).unwrap_or_else(std::sync::PoisonError::into_inner);
                        }
                    };
                    let start = idx as u64 * GET_CHUNK;
                    let end = (start + GET_CHUNK - 1).min(total - 1);
                    match get_range(c, t, start, end) {
                        Ok(data) => {
                            let mut st = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                            if st.err.is_none() {
                                st.ready.insert(idx, data);
                            }
                            cv.notify_all();
                        }
                        Err(e) => {
                            let mut st = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                            if st.err.is_none() {
                                st.err = Some(e);
                            }
                            cv.notify_all();
                            return;
                        }
                    }
                }
            });
        }

        // Writer loop on main thread: drains completed chunks in strict sequential order.
        for idx in 0..num_chunks {
            let data = {
                let mut st = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                loop {
                    if let Some(e) = st.err.clone() {
                        return Err(e);
                    }
                    if let Some(d) = st.ready.remove(&idx) {
                        st.next_write = idx + 1;
                        cv.notify_all();
                        break d;
                    }
                    st = cv.wait(st).unwrap_or_else(std::sync::PoisonError::into_inner);
                }
            };
            if let Err(e) = out.write_all(data.as_slice()) {
                let mut st = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                st.err.get_or_insert_with(|| format!("writing: {e}"));
                cv.notify_all();
                return Err(format!("writing: {e}"));
            }
        }
        out.flush().map_err(|e| format!("writing: {e}"))
    })
}

/// stdin to `object`, concurrent multipart (4 × 16 MiB mmap parts); the upload is aborted on any failure, so a half
/// object never exists.
fn put(c: &AuthCreds, t: &Target, input: &mut impl std::io::Read) -> Result<u64, String> {
    let mut sink = std::io::sink();
    let (code, body) = request(c, t, "POST", &[("uploads", "")], &[], None, &mut sink)?;
    let (200, Some(id)) = (code, xml_tag(&body, "UploadId")) else {
        return Err(format!("starting the upload: {}", why(code, &body)));
    };
    let abort = |msg: String| {
        let _ = request(c, t, "DELETE", &[("uploadId", &id)], &[], None, &mut std::io::sink());
        msg
    };

    let (free_tx, free_rx) = std::sync::mpsc::channel::<MmapBuf>();
    let (work_tx, work_rx) = std::sync::mpsc::channel::<(usize, MmapBuf)>();
    for _ in 0..PUT_WORKERS {
        let buf = MmapBuf::new(PART).map_err(abort)?;
        let _ = free_tx.send(buf);
    }
    let work_rx = Mutex::new(work_rx);
    let results: Mutex<Vec<(usize, String)>> = Mutex::new(Vec::new());
    let first_err: Mutex<Option<String>> = Mutex::new(None);
    let failed = AtomicBool::new(false);

    let total = std::thread::scope(|scope| -> Result<u64, String> {
        for _ in 0..PUT_WORKERS {
            let free_tx = free_tx.clone();
            let work_rx = &work_rx;
            let results = &results;
            let first_err = &first_err;
            let failed = &failed;
            let id = &id;
            scope.spawn(move || {
                loop {
                    let item = { work_rx.lock().unwrap_or_else(std::sync::PoisonError::into_inner).recv().ok() };
                    let Some((part_num, mut buf)) = item else { break };
                    if failed.load(Ordering::Relaxed) {
                        buf.clear();
                        let _ = free_tx.send(buf);
                        continue;
                    }
                    let num = part_num.to_string();
                    match upload_part_retry(c, t, id, &num, buf.as_slice()) {
                        Ok(etag) => {
                            results.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((part_num, etag));
                        }
                        Err(e) => {
                            failed.store(true, Ordering::Relaxed);
                            let mut fe = first_err.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                            if fe.is_none() {
                                *fe = Some(e);
                            }
                        }
                    }
                    buf.clear();
                    let _ = free_tx.send(buf);
                }
            });
        }
        drop(free_tx);

        let mut total = 0u64;
        let mut part_num = 0usize;
        let mut read_err: Option<String> = None;
        loop {
            if failed.load(Ordering::Relaxed) {
                break;
            }
            let Ok(mut buf) = free_rx.recv() else {
                break;
            };
            match fill(input, buf.as_full_mut()) {
                Ok(n) => {
                    if n == 0 && part_num > 0 {
                        break;
                    }
                    part_num += 1;
                    buf.set_len(n);
                    total += n as u64;
                    if work_tx.send((part_num, buf)).is_err() {
                        break;
                    }
                    if n < PART {
                        break;
                    }
                }
                Err(e) => {
                    failed.store(true, Ordering::Relaxed);
                    read_err = Some(format!("reading: {e}"));
                    break;
                }
            }
        }
        drop(work_tx);
        drop(free_rx);
        // Scope waits for all workers to finish here.
        if let Some(e) = read_err {
            return Err(e);
        }
        Ok(total)
    })
    .map_err(abort)?;

    if let Some(e) = first_err.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner) {
        return Err(abort(e));
    }

    let mut parts = results.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner);
    parts.sort_by_key(|(num, _)| *num);

    let mut xml = String::from("<CompleteMultipartUpload>");
    for (num, e) in &parts {
        use core::fmt::Write as _;
        let _ = write!(xml, "<Part><PartNumber>{num}</PartNumber><ETag>{e}</ETag></Part>");
    }
    xml.push_str("</CompleteMultipartUpload>");
    let (code, body) = request(c, t, "POST", &[("uploadId", &id)], &[], Some(xml.as_bytes()), &mut sink)?;
    // S3 can answer 200 with an error in the body
    if code != 200 || xml_tag(&body, "Code").is_some() {
        return Err(abort(format!("completing the upload: {}", why(code, &body))));
    }
    Ok(total)
}

fn upload_part_retry(c: &AuthCreds, t: &Target, id: &str, num: &str, data: &[u8]) -> Result<String, String> {
    let mut last_err = String::new();
    for attempt in 1..=MAX_ATTEMPTS {
        match upload_part(c, t, id, num, data) {
            Ok(etag) => return Ok(etag),
            Err(e) => {
                last_err = e;
                if attempt < MAX_ATTEMPTS {
                    std::thread::sleep(std::time::Duration::from_millis(200 * attempt as u64));
                }
            }
        }
    }
    Err(last_err)
}

/// One part; its ETag (from the response headers, which curl prints with `-i`).
fn upload_part(c: &AuthCreds, t: &Target, id: &str, num: &str, data: &[u8]) -> Result<String, String> {
    let mut got: Vec<u8> = Vec::new();
    let (code, rest) =
        request_inner(c, t, "PUT", &[("partNumber", num), ("uploadId", id)], &[], Some(data), &mut got, true, false)?;
    if code != 200 {
        return Err(format!("part {num}: {}", why(code, &rest)));
    }
    let head = String::from_utf8_lossy(&got).into_owned() + &String::from_utf8_lossy(&rest);
    head.lines()
        .find_map(|l| {
            l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("etag")).map(|(_, v)| v.trim().to_owned())
        })
        .ok_or_else(|| format!("part {num}: no ETag"))
}

/// `sandboxd http-get <url>`: 8-way concurrent 8 MiB HTTP Range download for public/VPC-endpoint image archives
/// (falls back to single streaming `curl` when `HEAD` returns no `Content-Length` or size <= 8 MiB).
pub fn http_get_main(args: &[String]) -> i32 {
    let [url] = args else {
        eprintln!("usage: sandboxd http-get <http(s)://url>");
        return 2;
    };
    let mut out = std::io::stdout().lock();
    match http_get_parallel(url, &mut out) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("sandboxd http-get: {e}");
            1
        }
    }
}

fn http_head_len(url: &str) -> Option<u64> {
    let o = std::process::Command::new("curl").args(["-fsSI", "--max-time", "30", url]).output().ok()?;
    if !o.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&o.stdout);
    let mut len = None;
    let mut ranges_ok = true;
    for line in text.lines() {
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                len = v.trim().parse::<u64>().ok();
            } else if k.eq_ignore_ascii_case("accept-ranges") && v.trim().eq_ignore_ascii_case("none") {
                ranges_ok = false;
            }
        }
    }
    if ranges_ok { len } else { None }
}

fn http_get_range(url: &str, start: u64, end: u64) -> Result<MmapBuf, String> {
    use std::io::Read as _;
    use std::process::Stdio;

    let expected = (end - start + 1) as usize;
    let range = format!("{start}-{end}");
    let mut last_err = String::new();
    let mut buf = MmapBuf::new(expected)?;
    for attempt in 1..=MAX_ATTEMPTS {
        buf.clear();
        let mut child = std::process::Command::new("curl")
            .args(["-fsS", "--max-time", "600", "-r", &range, url])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let mut stdout = child.stdout.take().ok_or_else(|| String::from("curl stdout not piped"))?;
        let copy_res = std::io::copy(&mut stdout, &mut buf);
        drop(stdout);
        let mut err_bytes = [0u8; 512];
        let err_len = child.stderr.take().and_then(|mut s| s.read(&mut err_bytes).ok()).unwrap_or(0);
        let status = child.wait().map_err(|e| e.to_string())?;
        if copy_res.is_ok() && status.success() && buf.as_slice().len() == expected {
            return Ok(buf);
        }
        let detail = if let Err(e) = copy_res {
            e.to_string()
        } else {
            String::from_utf8_lossy(&err_bytes[..err_len]).trim().to_owned()
        };
        last_err = format!(
            "range {range}: exit {:?}, got {} bytes (want {expected}): {detail}",
            status.code(),
            buf.as_slice().len(),
        );
        if attempt < MAX_ATTEMPTS {
            std::thread::sleep(std::time::Duration::from_millis(200 * attempt as u64));
        }
    }
    Err(last_err)
}

fn http_get_parallel(url: &str, out: &mut dyn std::io::Write) -> Result<(), String> {
    let Some(total) = http_head_len(url).filter(|&sz| sz > GET_CHUNK) else {
        let status = std::process::Command::new("curl")
            .args(["-fsS", "--max-time", "1800", url])
            .status()
            .map_err(|e| e.to_string())?;
        return if status.success() { Ok(()) } else { Err(format!("curl exited with {status}")) };
    };
    let num_chunks = total.div_ceil(GET_CHUNK) as usize;
    let workers = GET_WORKERS.min(num_chunks);
    struct Shared {
        next_fetch: usize,
        next_write: usize,
        ready: BTreeMap<usize, MmapBuf>,
        err: Option<String>,
    }
    let state = Mutex::new(Shared { next_fetch: 0, next_write: 0, ready: BTreeMap::new(), err: None });
    let cv = Condvar::new();
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                loop {
                    let idx = {
                        let mut g = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        loop {
                            if g.err.is_some() || g.next_fetch >= num_chunks {
                                return;
                            }
                            if g.next_fetch < g.next_write + GET_WORKERS {
                                let i = g.next_fetch;
                                g.next_fetch += 1;
                                break i;
                            }
                            g = cv.wait(g).unwrap_or_else(std::sync::PoisonError::into_inner);
                        }
                    };
                    let start = (idx as u64) * GET_CHUNK;
                    let end = ((idx as u64 + 1) * GET_CHUNK).min(total) - 1;
                    match http_get_range(url, start, end) {
                        Ok(buf) => {
                            let mut g = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                            g.ready.insert(idx, buf);
                            cv.notify_all();
                        }
                        Err(e) => {
                            let mut g = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                            g.err.get_or_insert(e);
                            cv.notify_all();
                            return;
                        }
                    }
                }
            });
        }
        loop {
            let chunk = {
                let mut g = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                loop {
                    if let Some(e) = g.err.clone() {
                        return Err(e);
                    }
                    if g.next_write >= num_chunks {
                        return out.flush().map_err(|e| e.to_string());
                    }
                    let idx = g.next_write;
                    if let Some(buf) = g.ready.remove(&idx) {
                        break buf;
                    }
                    g = cv.wait(g).unwrap_or_else(std::sync::PoisonError::into_inner);
                }
            };
            if let Err(e) = out.write_all(chunk.as_slice()) {
                let mut g = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                g.err.get_or_insert_with(|| e.to_string());
                cv.notify_all();
                return Err(e.to_string());
            }
            let mut g = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            g.next_write += 1;
            cv.notify_all();
        }
    })
}

/// Exit code returned by `sandboxd s3-get --optional <object>` when S3 answers 404 (absent object).
pub const EXIT_NOT_FOUND: i32 = 44;

/// `sandboxd s3-head <object>`: exit 0 if present, `EXIT_NOT_FOUND` (44) if 404, 1 on error.
pub fn head_main(args: &[String]) -> i32 {
    let [object] = args else {
        eprintln!("usage: sandboxd s3-head s3://<bucket>/<key>");
        return 2;
    };
    let [Some(id), Some(secret), token, region, endpoint] = crate::env::s3_env() else {
        eprintln!("sandboxd s3-head: AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY are needed");
        return 2;
    };
    let region = region.unwrap_or_else(|| "us-east-1".to_owned());
    let base =
        Creds { access_key_id: &id, secret_access_key: &secret, session_token: token.as_deref(), region: &region };
    let t = match target(object, &region, endpoint.as_deref()) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("sandboxd s3-head: {object}: {e}");
            return 2;
        }
    };
    let auth = match resolve_auth(&base, &t, false) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("sandboxd s3-head: {e}");
            return 1;
        }
    };
    let mut sink = std::io::sink();
    match request_inner(&auth, &t, "HEAD", &[], &[], None, &mut sink, true, false) {
        Ok((200, _)) => 0,
        Ok((404, _)) => EXIT_NOT_FOUND,
        Ok((code, body)) => {
            eprintln!("sandboxd s3-head: {}", why(code, &body));
            1
        }
        Err(e) => {
            eprintln!("sandboxd s3-head: {e}");
            1
        }
    }
}

/// `sandboxd ws-manifest <dir>`: walks a local workspace directory and writes a JSON manifest
/// `{"entries":[{"name":"...","kind":"file|dir|symlink","size":N,"modified":"..."}]}` to stdout.
pub fn ws_manifest_main(args: &[String]) -> i32 {
    use std::io::Write as _;
    use std::os::unix::fs::MetadataExt as _;

    let [root] = args else {
        eprintln!("usage: sandboxd ws-manifest <dir>");
        return 2;
    };
    let root_path = std::path::Path::new(root);
    let mut entries: Vec<(String, &'static str, u64, i64)> = Vec::new();
    let mut stack: Vec<(std::path::PathBuf, String)> = vec![(root_path.to_path_buf(), String::new())];
    const MAX_ENTRIES: usize = 50_000;
    while let Some((dir, prefix)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for item in rd.flatten() {
            if entries.len() >= MAX_ENTRIES {
                break;
            }
            let Ok(name) = item.file_name().into_string() else { continue };
            let rel = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
            let Ok(meta) = std::fs::symlink_metadata(item.path()) else { continue };
            let ft = meta.file_type();
            let (kind, size) = if ft.is_symlink() {
                ("symlink", 0)
            } else if ft.is_dir() {
                stack.push((item.path(), rel.clone()));
                ("dir", 0)
            } else {
                ("file", meta.len())
            };
            entries.push((rel, kind, size, meta.mtime()));
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    let write_all = (|| -> std::io::Result<()> {
        out.write_all(br#"{"entries":["#)?;
        for (i, (rel, kind, size, mtime)) in entries.iter().enumerate() {
            if i > 0 {
                out.write_all(b",")?;
            }
            let ts = crate::util::iso(u64::try_from((*mtime).max(0)).unwrap_or(0).saturating_mul(1000));
            out.write_all(br#"{"name":"#)?;
            write_json_str(&mut out, rel)?;
            write!(out, r#","kind":"{kind}","size":{size},"modified":"{}"}}"#, ts.as_str())?;
        }
        out.write_all(b"]}")?;
        out.flush()
    })();
    if let Err(e) = write_all {
        eprintln!("sandboxd ws-manifest: {e}");
        return 1;
    }
    0
}

fn write_json_str(out: &mut impl std::io::Write, s: &str) -> std::io::Result<()> {
    out.write_all(b"\"")?;
    for b in s.bytes() {
        match b {
            b'"' => out.write_all(br#"\""#)?,
            b'\\' => out.write_all(br"\\")?,
            b'\n' => out.write_all(br"\n")?,
            b'\r' => out.write_all(br"\r")?,
            b'\t' => out.write_all(br"\t")?,
            c if c < 0x20 => write!(out, "\\u{c:04x}")?,
            c => out.write_all(&[c])?,
        }
    }
    out.write_all(b"\"")
}

/// Reusable authenticated S3 session for parallel chunk transfers (`block_scratch.rs`).
pub(crate) struct S3Session {
    auth: AuthCreds,
    region: String,
    endpoint: Option<String>,
}

impl S3Session {
    /// Initializes an authenticated S3 session from the child stage's AWS environment variables.
    pub(crate) fn from_env(sample_object: &str, write: bool) -> Result<Self, String> {
        let [Some(id), Some(secret), token, region, endpoint] = crate::env::s3_env() else {
            return Err("AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY are needed".into());
        };
        let region = region.unwrap_or_else(|| "us-east-1".to_owned());
        let base =
            Creds { access_key_id: &id, secret_access_key: &secret, session_token: token.as_deref(), region: &region };
        let t = target(sample_object, &region, endpoint.as_deref())?;
        let auth = resolve_auth(&base, &t, write)?;
        Ok(Self { auth, region, endpoint })
    }

    /// Uploads a single object with retry (`PUT <object>`).
    pub(crate) fn put_object_retry(&self, object: &str, data: &[u8]) -> Result<(), String> {
        let t = target(object, &self.region, self.endpoint.as_deref())?;
        let mut last_err = String::new();
        for attempt in 1..=MAX_ATTEMPTS {
            let mut sink = std::io::sink();
            match request(&self.auth, &t, "PUT", &[], &[], Some(data), &mut sink) {
                Ok((200, _)) => return Ok(()),
                Ok((code, body)) => {
                    last_err = format!("PUT {object}: {}", why(code, &body));
                    if (400..500).contains(&code) && code != 429 && code != 408 {
                        return Err(last_err);
                    }
                }
                Err(e) => last_err = format!("PUT {object}: {e}"),
            }
            if attempt < MAX_ATTEMPTS {
                std::thread::sleep(std::time::Duration::from_millis(200 * attempt as u64));
            }
        }
        Err(last_err)
    }

    /// Downloads a single object into `out` with retry (`GET <object>`).
    pub(crate) fn get_object_retry(&self, object: &str, out: &mut MmapBuf) -> Result<(), String> {
        let t = target(object, &self.region, self.endpoint.as_deref())?;
        let mut last_err = String::new();
        for attempt in 1..=MAX_ATTEMPTS {
            out.clear();
            match request(&self.auth, &t, "GET", &[], &[], None, out) {
                Ok((200, tail)) => {
                    out.push_slice(&tail)?;
                    return Ok(());
                }
                Ok((code, body)) => {
                    last_err = format!("GET {object}: {}", why(code, &body));
                    if (400..500).contains(&code) && code != 429 && code != 408 {
                        return Err(last_err);
                    }
                }
                Err(e) => last_err = format!("GET {object}: {e}"),
            }
            if attempt < MAX_ATTEMPTS {
                std::thread::sleep(std::time::Duration::from_millis(200 * attempt as u64));
            }
        }
        Err(last_err)
    }

    /// Returns the object's `Content-Length` via `HEAD`, if supported and present.
    pub(crate) fn head_size(&self, object: &str) -> Option<u64> {
        let t = target(object, &self.region, self.endpoint.as_deref()).ok()?;
        head_size(&self.auth, &t)
    }

    /// Streams a potentially large object (e.g. legacy monolithic `.scratch` tar archive) into `out`.
    pub(crate) fn get_stream(&self, object: &str, out: &mut dyn std::io::Write) -> Result<(), String> {
        let t = target(object, &self.region, self.endpoint.as_deref())?;
        get(&self.auth, &t, out)
    }
}

/// `sandboxd s3-put|s3-get [--optional] <object>`: the exit code (0, 44 if `--optional` and absent, or 1 on error).
pub fn main(get_mode: bool, args: &[String]) -> i32 {
    let name = if get_mode { "s3-get" } else { "s3-put" };
    let (optional, object) = match args {
        [flag, obj] if get_mode && flag == "--optional" => (true, obj),
        [obj] => (false, obj),
        _ => {
            eprintln!("usage: sandboxd {name} [--optional] s3://<bucket>/<key>");
            return 2;
        }
    };
    let [Some(id), Some(secret), token, region, endpoint] = crate::env::s3_env() else {
        eprintln!("sandboxd {name}: AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY are needed");
        return 2;
    };
    let region = region.unwrap_or_else(|| "us-east-1".to_owned());
    let base =
        Creds { access_key_id: &id, secret_access_key: &secret, session_token: token.as_deref(), region: &region };
    let t = match target(object, &region, endpoint.as_deref()) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("sandboxd {name}: {object}: {e}");
            return 2;
        }
    };
    let auth = match resolve_auth(&base, &t, !get_mode) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("sandboxd {name}: {e}");
            return 1;
        }
    };
    if get_mode && optional {
        let mut sink = std::io::sink();
        if let Ok((404, _)) = request_inner(&auth, &t, "HEAD", &[], &[], None, &mut sink, true, false) {
            return EXIT_NOT_FOUND;
        }
    }
    let r = if get_mode {
        let mut out = std::io::stdout().lock();
        get(&auth, &t, &mut out).map(|()| 0)
    } else {
        put(&auth, &t, &mut std::io::stdin().lock()).map(|n| {
            eprintln!("sandboxd s3-put: {n} bytes");
            0
        })
    };
    r.unwrap_or_else(|e| {
        eprintln!("sandboxd {name}: {e}");
        1
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// AWS's own example (S3 docs, "Signature Calculations for the Authorization Header", GET Object).
    #[test]
    fn the_signature_is_aws_examples() {
        let c = Creds {
            access_key_id: "AKIAIOSFODNN7EXAMPLE",
            secret_access_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            session_token: None,
            region: "us-east-1",
        };
        let empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert_eq!(sha256_hex(b""), empty);
        let a = sign(
            "GET",
            "/test.txt",
            &[],
            &[
                ("host", "examplebucket.s3.amazonaws.com"),
                ("range", "bytes=0-9"),
                ("x-amz-content-sha256", empty),
                ("x-amz-date", "20130524T000000Z"),
            ],
            empty,
            "20130524T000000Z",
            &c,
        );
        assert_eq!(
            a,
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, \
             SignedHeaders=host;range;x-amz-content-sha256;x-amz-date, \
             Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
        );
    }

    #[test]
    fn keys_and_queries_are_encoded_as_sigv4_wants() {
        assert_eq!(uri_encode("frozen/sbx-1/01a1.scratch", true), "frozen/sbx-1/01a1.scratch");
        assert_eq!(uri_encode("a b+c/d", false), "a%20b%2Bc%2Fd");
        assert_eq!(uri_encode("uploads", false), "uploads");
    }

    #[test]
    fn s3_express_buckets_route_to_zonal_endpoint_and_s3express_service() {
        assert_eq!(s3express_az("jarvis4-fabric-freeze--euc1-az2--x-s3"), Some("euc1-az2"));
        assert_eq!(s3express_az("jarvis4-fabric-images-795109470764"), None);
        assert_eq!(s3express_az("--euc1-az2--x-s3"), None);

        let t = target("s3://jarvis4-fabric-freeze--euc1-az2--x-s3/frozen/s1/f1", "eu-central-1", None).unwrap();
        assert_eq!(t.host, "jarvis4-fabric-freeze--euc1-az2--x-s3.s3express-euc1-az2.eu-central-1.amazonaws.com");
        assert_eq!(t.path, "/frozen/s1/f1");
        assert_eq!(t.service, "s3express");
        assert!(t.is_express);

        let std_t = target("s3://jarvis4-fabric-images-795109470764/frozen/s1/f1", "eu-central-1", None).unwrap();
        assert_eq!(std_t.host, "jarvis4-fabric-images-795109470764.s3.eu-central-1.amazonaws.com");
        assert_eq!(std_t.service, "s3");
        assert!(!std_t.is_express);

        let c = Creds {
            access_key_id: "AKIAEXAMPLE",
            secret_access_key: "secret",
            session_token: None,
            region: "eu-central-1",
        };
        let auth = sign_service(
            "GET",
            "/",
            &[("session", "")],
            &[
                ("host", &t.host),
                ("x-amz-content-sha256", "UNSIGNED-PAYLOAD"),
                ("x-amz-create-session-mode", "ReadOnly"),
                ("x-amz-date", "20261206T000000Z"),
            ],
            "UNSIGNED-PAYLOAD",
            "20261206T000000Z",
            &c,
            "s3express",
        );
        assert!(auth.contains("/20261206/eu-central-1/s3express/aws4_request,"));
    }
}
