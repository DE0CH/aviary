//! Minimal Linux PID 1 (`sandboxd --init` or `/sbin/init -> /usr/local/bin/sandboxd`) for the stripped non-Ubuntu
//! burst host AMI (no systemd, no cloud-init, no initramfs).
//!
//! Boot critical path:
//! 1. Mount `/proc`, `/sys`, `/dev`, `/dev/pts`, `/dev/shm`, `/run`, `/run/sbx/ckpt`, `/tmp`, `/sys/fs/cgroup`.
//! 2. Write host sysctls directly to `/proc/sys/*` (no subprocesses) and raise `RLIMIT_NOFILE` / `RLIMIT_MEMLOCK`.
//! 3. Start local NVMe scratch format/mount **in parallel** with primary NIC bring-up (`udhcpc` IPv4 + IMDSv2 IPv6
//!    with `nodad` + IMDSv2 user-data -> `/etc/sbx/{wg.key,tls/*,juicefs.env,host.json}`).
//! 4. Create cgroup2 hierarchy (`/sys/fs/cgroup/{init,sbx,sandboxd,jfs}`) with the exact memory reservations/caps of
//!    `HOST.md` and spawn `/usr/local/bin/sandboxd` inside `/sys/fs/cgroup/sandboxd` (supervised; restarts on exit
//!    without touching `/sbx/<name>` sandboxes).
//! 5. Start `juicefs` (if `/etc/sbx/juicefs.env` was written) and background async 8 GiB NVMe swapfile creation
//!    *after* `sandboxd` is already running so swap setup adds 0 ms to host boot time.
//! 6. Reap zombie children forever and handle `SIGTERM`/`SIGINT`/`SIGPWR` with clean `sync` + `reboot(POWER_OFF)`.

use crate::json::{self, JStr, JsonError, Val};
use crate::spot::{DEFAULT_IMDS_ADDR, parse_imds_token, status_code};
use core::fmt::Write as _;
use core::sync::atomic::{AtomicBool, Ordering};
use std::ffi::CString;
use std::fs::{self, OpenOptions};
use std::io::{Read as _, Write as _};
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const DEFAULT_RESERVE_BYTES: u64 = 1_610_612_736; // 1.5 GiB
const MIN_SBX_MEMORY_MAX: u64 = 128 << 20;
const PATH_ENV: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
const UDHCPC_SCRIPT: &str = "/usr/local/sbin/udhcpc.script";
const SWAPFILE_PATH: &str = "/mnt/sbx-nvme/swapfile";

static SHUTDOWN: AtomicBool = AtomicBool::new(false);

extern "C" fn on_shutdown(_sig: i32) {
    SHUTDOWN.store(true, Ordering::SeqCst);
}

fn log(msg: &str) {
    let mut line = String::with_capacity(msg.len() + 16);
    let _ = writeln!(line, "[sbx-init] {msg}");
    let _ = std::io::stderr().write_all(line.as_bytes());
}

/// Whether the process should run as PID 1 init (`argv[0]` ends in `/init` or equals `init`, or `argv[1] == "--init"`).
/// Note: we intentionally do NOT key off `pid == 1`, because `sandboxd` also runs as PID 1 inside container images
/// (e.g. the gateway pod `images/sandboxd`), where `argv[0]` is `/usr/local/bin/sandboxd`.
pub fn should_run(args: &[String]) -> bool {
    if args.get(1).map(String::as_str) == Some("--init") {
        return true;
    }
    args.first().is_some_and(|a| a == "init" || a.ends_with("/init"))
}

/// Decoded EC2 burst host user-data payload ready to write under `/etc/sbx/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedUserData {
    pub wg_private_key: String,
    pub tls_ca: String,
    pub tls_cert: String,
    pub tls_key: String,
    pub juicefs: Option<(String, String)>,
    pub host_json: String,
    pub reserve_memory: u64,
}

fn decode_jstr(s: JStr<'_>) -> Result<String, String> {
    let mut buf = vec![0u8; s.0.len().max(64) * 2];
    s.decode(&mut buf).map(str::to_owned).ok_or_else(|| "failed to decode JSON string".to_owned())
}

fn json_escape_into(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Parse the scaler's EC2 user-data JSON and build the host's `/etc/sbx/host.json` without `jq`.
pub fn parse_userdata(raw: &[u8]) -> Result<ParsedUserData, String> {
    #[derive(Debug)]
    enum Err {
        Json,
        Msg(String),
    }
    impl From<JsonError> for Err {
        fn from(_: JsonError) -> Self {
            Self::Json
        }
    }

    let mut wg_private_key: Option<String> = None;
    let mut tls_raw: Option<&[u8]> = None;
    let mut juicefs_raw: Option<&[u8]> = None;
    let mut host_raw: Option<&[u8]> = None;

    json::object(raw, |k, v| -> Result<(), Err> {
        if k.is("wgPrivateKey") {
            let s = v.str().ok_or_else(|| Err::Msg("wgPrivateKey must be string".into()))?;
            wg_private_key = Some(decode_jstr(s).map_err(Err::Msg)?);
        } else if k.is("tls") {
            if let Val::Obj(o) = v {
                tls_raw = Some(o);
            } else {
                return Err(Err::Msg("tls must be object".into()));
            }
        } else if k.is("juicefs") {
            if let Val::Obj(o) = v {
                juicefs_raw = Some(o);
            } else if !matches!(v, Val::Null) {
                return Err(Err::Msg("juicefs must be object or null".into()));
            }
        } else if k.is("host") {
            if let Val::Obj(o) = v {
                host_raw = Some(o);
            } else {
                return Err(Err::Msg("host must be object".into()));
            }
        }
        Ok(())
    })
    .map_err(|e| match e {
        Err::Json => "invalid user-data JSON".to_owned(),
        Err::Msg(m) => m,
    })?;

    let wg_private_key = wg_private_key.ok_or_else(|| "missing wgPrivateKey".to_owned())?;
    let tls_raw = tls_raw.ok_or_else(|| "missing tls".to_owned())?;
    let host_raw = host_raw.ok_or_else(|| "missing host".to_owned())?;

    let (mut tls_ca, mut tls_cert, mut tls_key) = (None, None, None);
    json::object(tls_raw, |k, v| -> Result<(), Err> {
        if k.is("ca") {
            tls_ca = Some(decode_jstr(v.str().ok_or(Err::Json)?).map_err(Err::Msg)?);
        } else if k.is("cert") {
            tls_cert = Some(decode_jstr(v.str().ok_or(Err::Json)?).map_err(Err::Msg)?);
        } else if k.is("key") {
            tls_key = Some(decode_jstr(v.str().ok_or(Err::Json)?).map_err(Err::Msg)?);
        }
        Ok(())
    })
    .map_err(|e| match e {
        Err::Json => "invalid tls JSON".to_owned(),
        Err::Msg(m) => m,
    })?;

    let juicefs = if let Some(jraw) = juicefs_raw {
        let (mut meta_url, mut meta_pw) = (None, None);
        json::object(jraw, |k, v| -> Result<(), Err> {
            if k.is("metaUrl") {
                meta_url = Some(decode_jstr(v.str().ok_or(Err::Json)?).map_err(Err::Msg)?);
            } else if k.is("metaPassword") {
                meta_pw = Some(decode_jstr(v.str().ok_or(Err::Json)?).map_err(Err::Msg)?);
            }
            Ok(())
        })
        .map_err(|e| match e {
            Err::Json => "invalid juicefs JSON".to_owned(),
            Err::Msg(m) => m,
        })?;
        match (meta_url, meta_pw) {
            (Some(u), Some(p)) if !u.is_empty() => Some((u, p)),
            _ => None,
        }
    } else {
        None
    };

    // Rebuild `.host` JSON object, validating `imageSource` and injecting local TLS + wgKeyFile paths.
    let mut image_source_ok = false;
    let mut reserve_memory = DEFAULT_RESERVE_BYTES;
    let mut host_json = String::with_capacity(host_raw.len() + 256);
    host_json.push('{');
    let mut first = true;
    json::object(host_raw, |k, v| -> Result<(), Err> {
        if k.is("tls") || k.is("wgKeyFile") {
            return Ok(());
        }
        if k.is("imageSource") {
            let s = v.str().ok_or_else(|| Err::Msg("host.imageSource must be string".into()))?;
            let decoded = decode_jstr(s).map_err(Err::Msg)?;
            if decoded.starts_with("http") {
                image_source_ok = true;
            }
        }
        if k.is("reserveMemory")
            && let Some(n) = v.num()
            && n.is_finite()
            && n > 0.0
        {
            reserve_memory = n as u64;
        }
        if !first {
            host_json.push(',');
        }
        first = false;
        let kdec = decode_jstr(k).map_err(Err::Msg)?;
        json_escape_into(&mut host_json, &kdec);
        host_json.push(':');
        match v {
            Val::Null => host_json.push_str("null"),
            Val::Bool(b) => host_json.push_str(if b { "true" } else { "false" }),
            Val::Num(n) => {
                if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
                    let _ = write!(host_json, "{}", n as i64);
                } else {
                    let _ = write!(host_json, "{n}");
                }
            }
            Val::Str(s) => {
                host_json.push('"');
                host_json.push_str(core::str::from_utf8(s.0).map_err(|_| Err::Json)?);
                host_json.push('"');
            }
            Val::Obj(o) | Val::Arr(o) => {
                host_json.push_str(core::str::from_utf8(o).map_err(|_| Err::Json)?);
            }
        }
        Ok(())
    })
    .map_err(|e| match e {
        Err::Json => "invalid host JSON".to_owned(),
        Err::Msg(m) => m,
    })?;

    if !image_source_ok {
        return Err("host.imageSource missing or does not start with http".to_owned());
    }
    if !first {
        host_json.push(',');
    }
    host_json.push_str(
        r#""tls":{"ca":"/etc/sbx/tls/ca.crt","cert":"/etc/sbx/tls/host.crt","key":"/etc/sbx/tls/host.key"},"wgKeyFile":"/etc/sbx/wg.key"}"#,
    );

    Ok(ParsedUserData {
        wg_private_key,
        tls_ca: tls_ca.ok_or_else(|| "missing tls.ca".to_owned())?,
        tls_cert: tls_cert.ok_or_else(|| "missing tls.cert".to_owned())?,
        tls_key: tls_key.ok_or_else(|| "missing tls.key".to_owned())?,
        juicefs,
        host_json,
        reserve_memory,
    })
}

/// Extract `MemTotal` (in KiB) from `/proc/meminfo`.
pub fn parse_mem_total_kib(meminfo: &str) -> Option<u64> {
    for line in meminfo.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            return rest.split_whitespace().next()?.parse().ok();
        }
    }
    None
}

/// Compute `/sys/fs/cgroup/sbx/memory.max` (`MemTotal - reserveMemory`, clamped to at least 128 MiB).
pub fn compute_sbx_memory_max(mem_total_kib: u64, reserve_bytes: u64) -> u64 {
    mem_total_kib.saturating_mul(1024).saturating_sub(reserve_bytes).max(MIN_SBX_MEMORY_MAX)
}

/// Candidate NVMe block device inspected during boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NvmeCandidate {
    /// Device basename, e.g. `"nvme1n1"`.
    pub name: String,
    /// `/sys/block/<name>/device/model` trimmed.
    pub model: String,
    /// True if any partition (`nvme1n1p1`) exists under `/sys/block/<name>`.
    pub has_partitions: bool,
}

/// Pick the spare local NVMe scratch disk, preferring Amazon EC2 NVMe Instance Storage and never touching the root
/// disk or any disk that already carries partitions.
pub fn select_nvme_scratch_device(candidates: &[NvmeCandidate], root_disk: Option<&str>) -> Option<String> {
    let mut fallback: Option<&str> = None;
    for c in candidates {
        if root_disk == Some(c.name.as_str()) || c.has_partitions {
            continue;
        }
        if c.model.contains("Instance Storage") {
            return Some(format!("/dev/{}", c.name));
        }
        if fallback.is_none() {
            fallback = Some(c.name.as_str());
        }
    }
    fallback.map(|n| format!("/dev/{n}"))
}

/// Extract an HTTP 200 response body from an IMDSv2 response.
pub fn parse_imds_body(resp: &[u8]) -> Option<&[u8]> {
    if status_code(resp) != Some(200) {
        return None;
    }
    let pos = resp.windows(4).position(|w| w == b"\r\n\r\n")?;
    Some(&resp[pos + 4..])
}

/// Parse the first global IPv6 address returned by IMDSv2 `/latest/meta-data/network/interfaces/macs/<mac>/ipv6s`.
pub fn parse_imds_ipv6(body: &[u8]) -> Option<String> {
    let text = core::str::from_utf8(body).ok()?;
    for line in text.lines() {
        let addr = line.trim();
        if !addr.is_empty() && addr.contains(':') && !addr.starts_with("fe80:") {
            return Some(addr.to_owned());
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Linux PID 1 runtime I/O
// ---------------------------------------------------------------------------

fn mount_fs(source: &str, target: &str, fstype: &str, flags: libc::c_ulong, data: Option<&str>) {
    let _ = fs::create_dir_all(target);
    let c_src = CString::new(source).unwrap_or_default();
    let c_tgt = CString::new(target).unwrap_or_default();
    let c_fs = CString::new(fstype).unwrap_or_default();
    let c_data = data.map(|d| CString::new(d).unwrap_or_default());
    let data_ptr = c_data.as_ref().map_or(core::ptr::null(), |c| c.as_ptr().cast());
    // SAFETY: all pointers are NUL-terminated CStrings or null for the duration of the syscall.
    let rc = unsafe { libc::mount(c_src.as_ptr(), c_tgt.as_ptr(), c_fs.as_ptr(), flags, data_ptr) };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::EBUSY) {
            log(&format!("mount {fstype} on {target}: {err}"));
        }
    }
}

fn mount_early_filesystems() {
    mount_fs("proc", "/proc", "proc", libc::MS_NOSUID | libc::MS_NOEXEC | libc::MS_NODEV, None);
    mount_fs("sysfs", "/sys", "sysfs", libc::MS_NOSUID | libc::MS_NOEXEC | libc::MS_NODEV, None);
    mount_fs("devtmpfs", "/dev", "devtmpfs", libc::MS_NOSUID, Some("mode=0755"));
    mount_fs("devpts", "/dev/pts", "devpts", libc::MS_NOSUID | libc::MS_NOEXEC, Some("gid=5,mode=0620"));
    mount_fs("tmpfs", "/dev/shm", "tmpfs", libc::MS_NOSUID | libc::MS_NODEV, Some("mode=1777"));
    mount_fs("tmpfs", "/run", "tmpfs", libc::MS_NOSUID | libc::MS_NODEV, Some("mode=0755"));
    mount_fs("sbx-ckpt", "/run/sbx/ckpt", "tmpfs", 0, Some("size=100%,mode=700"));
    mount_fs("tmpfs", "/tmp", "tmpfs", libc::MS_NOSUID | libc::MS_NODEV, Some("mode=1777"));
    mount_fs("cgroup2", "/sys/fs/cgroup", "cgroup2", libc::MS_NOSUID | libc::MS_NOEXEC | libc::MS_NODEV, None);
    // Ensure rootfs is writable even if kernel booted ro.
    mount_fs("", "/", "", libc::MS_REMOUNT, None);
}

fn apply_sysctls_and_limits() {
    // SAFETY: setting environment variables in single-threaded PID 1 before spawning threads.
    unsafe {
        std::env::set_var("PATH", PATH_ENV);
    }
    let sysctls = [
        ("/proc/sys/net/ipv4/ip_forward", "1\n"),
        ("/proc/sys/net/ipv4/conf/all/rp_filter", "0\n"),
        ("/proc/sys/net/ipv4/conf/default/rp_filter", "0\n"),
        ("/proc/sys/net/ipv6/conf/all/accept_ra", "2\n"),
        ("/proc/sys/net/ipv6/conf/default/accept_ra", "2\n"),
        ("/proc/sys/net/ipv6/conf/all/accept_dad", "0\n"),
        ("/proc/sys/net/ipv6/conf/default/accept_dad", "0\n"),
        ("/proc/sys/vm/max_map_count", "262144\n"),
        ("/proc/sys/vm/swappiness", "10\n"),
    ];
    for (p, v) in sysctls {
        if let Err(e) = fs::write(p, v) {
            log(&format!("sysctl {p}: {e}"));
        }
    }
    let nofile = libc::rlimit { rlim_cur: 1_048_576, rlim_max: 1_048_576 };
    let memlock = libc::rlimit { rlim_cur: libc::RLIM_INFINITY, rlim_max: libc::RLIM_INFINITY };
    // SAFETY: valid pointers to initialized libc::rlimit structs.
    unsafe {
        let _ = libc::setrlimit(libc::RLIMIT_NOFILE, &raw const nofile);
        let _ = libc::setrlimit(libc::RLIMIT_MEMLOCK, &raw const memlock);
    }
}

/// Picks the first hardware NIC (one backed by `/sys/class/net/<iface>/device`) in sorted order,
/// ignoring virtual interfaces such as `lo`, `dummy0`, `wg0`, `veth*`, and `sit0`.
fn select_primary_nic(entries: &[(String, bool)]) -> Option<String> {
    let mut names: Vec<&str> = entries.iter().filter(|(_, has_dev)| *has_dev).map(|(n, _)| n.as_str()).collect();
    names.sort_unstable();
    names.first().map(|s| (*s).to_owned())
}

fn find_primary_nic() -> Option<(String, String)> {
    for _ in 0..50 {
        if let Ok(rd) = fs::read_dir("/sys/class/net") {
            let entries: Vec<(String, bool)> = rd
                .flatten()
                .filter_map(|e| e.file_name().into_string().ok())
                .map(|n| {
                    let has_dev = Path::new(&format!("/sys/class/net/{n}/device")).exists();
                    (n, has_dev)
                })
                .collect();
            if let Some(iface) = select_primary_nic(&entries) {
                let mac =
                    fs::read_to_string(format!("/sys/class/net/{iface}/address")).unwrap_or_default().trim().to_owned();
                return Some((iface, mac));
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

fn run_cmd(prog: &str, args: &[&str]) -> bool {
    match Command::new(prog).args(args).status() {
        Ok(s) => s.success(),
        Err(e) => {
            log(&format!("{prog} {args:?}: {e}"));
            false
        }
    }
}

fn imds_exchange(addr: SocketAddr, req: &[u8]) -> Option<Vec<u8>> {
    let mut s = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(1)).ok()?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(2)));
    s.write_all(req).ok()?;
    let mut resp = Vec::with_capacity(4096);
    let _ = s.read_to_end(&mut resp);
    (!resp.is_empty()).then_some(resp)
}

fn fetch_imds_token(addr: SocketAddr) -> Option<String> {
    const REQ: &[u8] = b"PUT /latest/api/token HTTP/1.1\r\nHost: 169.254.169.254\r\nX-aws-ec2-metadata-token-ttl-seconds: 300\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let resp = imds_exchange(addr, REQ)?;
    parse_imds_token(&resp).map(str::to_owned)
}

fn fetch_imds_get(addr: SocketAddr, token: &str, path: &str) -> Option<Vec<u8>> {
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: 169.254.169.254\r\nX-aws-ec2-metadata-token: {token}\r\nConnection: close\r\n\r\n"
    );
    let resp = imds_exchange(addr, req.as_bytes())?;
    parse_imds_body(&resp).map(<[u8]>::to_vec)
}

fn write_secret_file(path: &str, content: &str) -> std::io::Result<()> {
    if let Some(parent) = Path::new(path).parent() {
        fs::create_dir_all(parent)?;
    }
    let mut f = OpenOptions::new().write(true).create(true).truncate(true).open(path)?;
    f.set_permissions(fs::Permissions::from_mode(0o600))?;
    f.write_all(content.as_bytes())?;
    if !content.ends_with('\n') {
        f.write_all(b"\n")?;
    }
    Ok(())
}

fn setup_network_and_userdata() -> Option<ParsedUserData> {
    let _ = run_cmd("ip", &["link", "set", "lo", "up"]);
    let Some((iface, mac)) = find_primary_nic() else {
        log("no primary network interface found");
        return None;
    };
    let _ = fs::write(format!("/proc/sys/net/ipv6/conf/{iface}/accept_ra"), "2\n");
    let _ = fs::write(format!("/proc/sys/net/ipv6/conf/{iface}/accept_dad"), "0\n");
    let _ = run_cmd("ip", &["link", "set", &iface, "up"]);

    // Fast foreground DHCPv4 acquire (typically 50-150 ms on AWS Nitro VPC), then background lease renewal.
    let dhcp_ok = run_cmd("udhcpc", &["-i", &iface, "-s", UDHCPC_SCRIPT, "-n", "-q", "-t", "15", "-T", "1"]);
    if !dhcp_ok {
        log(&format!("udhcpc on {iface} did not get initial lease"));
    }
    let _ = Command::new("udhcpc")
        .args(["-i", &iface, "-s", UDHCPC_SCRIPT, "-b"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();

    // Fetch IMDSv2 token (retry up to 15 s with 100 ms backoff).
    let mut token = None;
    for _ in 0..150 {
        if let Some(t) = fetch_imds_token(DEFAULT_IMDS_ADDR) {
            token = Some(t);
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let Some(token) = token else {
        log("IMDSv2 token unavailable");
        return None;
    };

    // Configure EC2 global IPv6 address immediately from IMDSv2 (with `nodad` to skip 1 s DAD wait).
    // EC2 VPC uses DHCPv6 (M=1, A=0) for IPv6 addresses and RA (`accept_ra=2`) for the default route `::/0`.
    if !mac.is_empty() {
        let path = format!("/latest/meta-data/network/interfaces/macs/{mac}/ipv6s");
        if let Some(body) = fetch_imds_get(DEFAULT_IMDS_ADDR, &token, &path)
            && let Some(ipv6) = parse_imds_ipv6(&body)
        {
            let cidr = format!("{ipv6}/128");
            if run_cmd("ip", &["-6", "addr", "replace", &cidr, "dev", &iface, "nodad"]) {
                log(&format!("configured IPv6 {cidr} on {iface}"));
            }
        }
    }

    // Set instance hostname if available (best effort).
    if let Some(host_bytes) = fetch_imds_get(DEFAULT_IMDS_ADDR, &token, "/latest/meta-data/local-hostname")
        && let Ok(h) = core::str::from_utf8(&host_bytes)
    {
        let h = h.trim();
        if !h.is_empty() {
            let _ = fs::write("/proc/sys/kernel/hostname", format!("{h}\n"));
        }
    }

    // If `/etc/sbx/host.json` already exists (reboot of an existing instance), keep it.
    if fs::metadata("/etc/sbx/host.json").is_ok_and(|m| m.len() > 0) {
        log("existing /etc/sbx/host.json found; keeping it");
        return None;
    }

    // Fetch EC2 user-data and materialize `/etc/sbx/{wg.key,tls/*,juicefs.env,host.json}`.
    let mut raw_ud = None;
    for _ in 0..30 {
        if let Some(ud) = fetch_imds_get(DEFAULT_IMDS_ADDR, &token, "/latest/user-data") {
            raw_ud = Some(ud);
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let Some(raw_ud) = raw_ud else {
        log("IMDSv2 user-data unavailable");
        return None;
    };
    match parse_userdata(&raw_ud) {
        Ok(parsed) => {
            let _ = fs::create_dir_all("/etc/sbx/tls");
            let _ = fs::set_permissions("/etc/sbx", fs::Permissions::from_mode(0o700));
            let _ = fs::set_permissions("/etc/sbx/tls", fs::Permissions::from_mode(0o700));
            if let Err(e) = write_secret_file("/etc/sbx/wg.key", &parsed.wg_private_key)
                .and_then(|()| write_secret_file("/etc/sbx/tls/ca.crt", &parsed.tls_ca))
                .and_then(|()| write_secret_file("/etc/sbx/tls/host.crt", &parsed.tls_cert))
                .and_then(|()| write_secret_file("/etc/sbx/tls/host.key", &parsed.tls_key))
                .and_then(|()| write_secret_file("/etc/sbx/host.json", &parsed.host_json))
            {
                log(&format!("writing /etc/sbx/* failed: {e}"));
                return None;
            }
            if let Some((url, pw)) = &parsed.juicefs {
                let env_txt = format!("META_URL={url}\nMETA_PASSWORD={pw}\n");
                let _ = write_secret_file("/etc/sbx/juicefs.env", &env_txt);
            }
            log("materialized /etc/sbx/host.json from IMDSv2 user-data");
            Some(parsed)
        }
        Err(e) => {
            log(&format!("parse_userdata failed: {e}"));
            None
        }
    }
}

fn find_root_disk_name() -> Option<String> {
    let mounts = fs::read_to_string("/proc/mounts").ok()?;
    for line in mounts.lines() {
        let mut cols = line.split_whitespace();
        let src = cols.next()?;
        let dst = cols.next()?;
        if dst == "/"
            && let Some(base) = src.strip_prefix("/dev/")
        {
            // Strip partition suffix (`nvme0n1p2` -> `nvme0n1`, `xvda1` -> `xvda`).
            if let Some((disk, _)) = base.rsplit_once('p')
                && disk.starts_with("nvme")
            {
                return Some(disk.to_owned());
            }
            return Some(base.trim_end_matches(|c: char| c.is_ascii_digit()).to_owned());
        }
    }
    None
}

fn discover_nvme_candidates() -> Vec<NvmeCandidate> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir("/sys/block") else {
        return out;
    };
    let mut names: Vec<String> = rd
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with("nvme") && n.ends_with("n1"))
        .collect();
    names.sort();
    for name in names {
        let model = fs::read_to_string(format!("/sys/block/{name}/device/model")).unwrap_or_default().trim().to_owned();
        let prefix = format!("{name}p");
        let has_partitions = fs::read_dir(format!("/sys/block/{name}"))
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| e.file_name().to_str().is_some_and(|s| s.starts_with(&prefix)));
        out.push(NvmeCandidate { name, model, has_partitions });
    }
    out
}

/// Format and mount local NVMe scratch disk for `/var/lib/sbx/scratch` and `/var/cache/sbx-jfs`.
/// Swapfile creation is intentionally deferred to `setup_nvme_swap_async()` after `sandboxd` starts.
fn mount_local_nvme_scratch() -> bool {
    let root_disk = find_root_disk_name();
    let candidates = discover_nvme_candidates();
    let Some(dev) = select_nvme_scratch_device(&candidates, root_disk.as_deref()) else {
        return false;
    };
    let has_fs =
        Command::new("blkid").arg(&dev).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
    if !has_fs {
        let _ = run_cmd(
            "mkfs.ext4",
            &["-F", "-m", "0", "-E", "nodiscard,lazy_itable_init=1,lazy_journal_init=1", "-q", &dev],
        );
    }
    let _ = fs::create_dir_all("/mnt/sbx-nvme");
    if !run_cmd("mount", &["-o", "noatime,nodiratime,discard", &dev, "/mnt/sbx-nvme"]) {
        return false;
    }
    let _ = fs::create_dir_all("/mnt/sbx-nvme/scratch");
    let _ = fs::set_permissions("/mnt/sbx-nvme/scratch", fs::Permissions::from_mode(0o700));
    let _ = fs::create_dir_all("/mnt/sbx-nvme/jfs-cache");
    let _ = fs::create_dir_all("/var/lib/sbx/scratch");
    let _ = fs::create_dir_all("/var/cache/sbx-jfs");
    let _ = run_cmd("mount", &["--bind", "/mnt/sbx-nvme/scratch", "/var/lib/sbx/scratch"]);
    let _ = run_cmd("mount", &["--bind", "/mnt/sbx-nvme/jfs-cache", "/var/cache/sbx-jfs"]);
    log(&format!("mounted local NVMe {dev} -> /var/lib/sbx/scratch and /var/cache/sbx-jfs"));
    true
}

/// Async post-boot task: create and activate the bounded 8 GiB NVMe swapfile cushion after `sandboxd` is listening.
/// Runs as a single detached shell command so PID 1's zombie reaper handles its exit cleanly without racing `waitpid`.
fn spawn_nvme_swap_async() {
    if !Path::new("/mnt/sbx-nvme/scratch").is_dir() {
        return;
    }
    let script = format!(
        "if [ ! -f {SWAPFILE_PATH} ]; then fallocate -l 8G {SWAPFILE_PATH} && chmod 600 {SWAPFILE_PATH} && mkswap -q {SWAPFILE_PATH}; fi && swapon {SWAPFILE_PATH}"
    );
    let _ = Command::new("/bin/sh")
        .args(["-c", &script])
        .env("PATH", PATH_ENV)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn();
}

fn setup_host_cgroups(reserve_memory: u64) {
    let _ = fs::create_dir_all("/sys/fs/cgroup/init");
    let _ = fs::write("/sys/fs/cgroup/init/cgroup.procs", format!("{}\n", std::process::id()));
    let _ = fs::write("/sys/fs/cgroup/cgroup.subtree_control", "+cpu +memory +pids\n");

    let _ = fs::create_dir_all("/sys/fs/cgroup/sbx");
    let _ = fs::write("/sys/fs/cgroup/sbx/cgroup.subtree_control", "+cpu +memory +pids\n");
    if let Ok(meminfo) = fs::read_to_string("/proc/meminfo")
        && let Some(kib) = parse_mem_total_kib(&meminfo)
    {
        let max = compute_sbx_memory_max(kib, reserve_memory);
        let _ = fs::write("/sys/fs/cgroup/sbx/memory.max", format!("{max}\n"));
    }

    let _ = fs::create_dir_all("/sys/fs/cgroup/sandboxd");
    let _ = fs::write("/sys/fs/cgroup/sandboxd/memory.min", format!("{}\n", 160u64 << 20));
    let _ = fs::write("/sys/fs/cgroup/sandboxd/memory.high", format!("{}\n", 1024u64 << 20));
    let _ = fs::write("/sys/fs/cgroup/sandboxd/memory.max", format!("{}\n", 1536u64 << 20));
    let _ = fs::create_dir_all("/sys/fs/cgroup/jfs");
}

fn spawn_in_cgroup(cg_procs: &'static str, mut cmd: Command) -> std::io::Result<Child> {
    // SAFETY: `pre_exec` runs only async-signal-safe open/write/close syscalls to place the child into its cgroup.
    unsafe {
        cmd.pre_exec(move || {
            let pid = libc::getpid();
            let mut buf = [0u8; 32];
            let s = format_pid(&mut buf, pid);
            if let Ok(path) = CString::new(cg_procs) {
                let fd = libc::open(path.as_ptr(), libc::O_WRONLY);
                if fd >= 0 {
                    let _ = libc::write(fd, s.as_ptr().cast(), s.len());
                    libc::close(fd);
                }
            }
            Ok(())
        });
    }
    cmd.spawn()
}

fn format_pid(buf: &mut [u8; 32], mut pid: i32) -> &[u8] {
    if pid <= 0 {
        return b"0\n";
    }
    let mut i = buf.len();
    i -= 1;
    buf[i] = b'\n';
    while pid > 0 && i > 0 {
        i -= 1;
        buf[i] = b'0' + (pid % 10) as u8;
        pid /= 10;
    }
    &buf[i..]
}

fn spawn_sandboxd() -> Option<Child> {
    let mut cmd = Command::new("/usr/local/bin/sandboxd");
    cmd.env("PATH", PATH_ENV).stdin(Stdio::null()).stdout(Stdio::inherit()).stderr(Stdio::inherit());
    match spawn_in_cgroup("/sys/fs/cgroup/sandboxd/cgroup.procs", cmd) {
        Ok(c) => {
            log(&format!("started sandboxd (pid {})", c.id()));
            Some(c)
        }
        Err(e) => {
            log(&format!("failed to start sandboxd: {e}"));
            None
        }
    }
}

fn parse_juicefs_env(raw: &str) -> Option<(String, String)> {
    let (mut url, mut pw) = (None, None);
    for line in raw.lines() {
        if let Some(v) = line.strip_prefix("META_URL=") {
            url = Some(v.trim().to_owned());
        } else if let Some(v) = line.strip_prefix("META_PASSWORD=") {
            pw = Some(v.trim().to_owned());
        }
    }
    Some((url?, pw.unwrap_or_default()))
}

/// Check `/proc/net/route` without spawning subprocesses to see whether `sandboxd` has installed a route on `wg0`.
fn wg0_has_route() -> bool {
    let Ok(table) = fs::read_to_string("/proc/net/route") else {
        return false;
    };
    // Skip header line; any active (flags bit 0x1 = RTF_UP) route on `wg0` means sandboxd brought wg0 up with routes.
    table.lines().skip(1).any(|line| {
        let mut cols = line.split_whitespace();
        let iface = cols.next().unwrap_or("");
        let _dest = cols.next();
        let _gw = cols.next();
        let flags = cols.next().and_then(|f| u32::from_str_radix(f, 16).ok()).unwrap_or(0);
        iface == "wg0" && (flags & 0x1) != 0
    })
}

fn spawn_juicefs(meta_url: &str, meta_pw: &str) -> Option<Child> {
    let _ = fs::create_dir_all("/var/lib/sbx/jfs");
    let _ = fs::create_dir_all("/var/cache/sbx-jfs");
    let mut cmd = Command::new("/usr/local/bin/juicefs");
    cmd.args([
        "mount",
        "--no-usage-report",
        "--cache-dir",
        "/var/cache/sbx-jfs",
        "--cache-size",
        "4096",
        "--max-uploads=64",
        "--open-cache",
        "0",
        "--root-squash",
        "1000:1000",
        meta_url,
        "/var/lib/sbx/jfs",
    ])
    .env("PATH", PATH_ENV)
    .env("META_PASSWORD", meta_pw)
    .stdin(Stdio::null())
    .stdout(Stdio::inherit())
    .stderr(Stdio::inherit());
    match spawn_in_cgroup("/sys/fs/cgroup/jfs/cgroup.procs", cmd) {
        Ok(c) => {
            log(&format!("started juicefs (pid {})", c.id()));
            Some(c)
        }
        Err(e) => {
            log(&format!("failed to start juicefs: {e}"));
            None
        }
    }
}

/// Entrypoint for minimal PID 1 init. Never returns.
pub fn main() -> ! {
    let t0 = Instant::now();
    // SAFETY: `on_shutdown` only performs an atomic store, which is async-signal-safe.
    unsafe {
        libc::signal(libc::SIGTERM, on_shutdown as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, on_shutdown as *const () as libc::sighandler_t);
        libc::signal(libc::SIGPWR, on_shutdown as *const () as libc::sighandler_t);
    }

    mount_early_filesystems();
    apply_sysctls_and_limits();
    let _ = fs::create_dir_all("/var/lib/sbx/images");
    let _ = fs::create_dir_all("/var/lib/sbx/scratch");
    let _ = fs::create_dir_all("/var/log/sbx");

    // Run local NVMe scratch format/mount IN PARALLEL with DHCP + IMDSv2 user-data fetch.
    let nvme_thread = std::thread::spawn(mount_local_nvme_scratch);
    let parsed = setup_network_and_userdata();
    let nvme_mounted = nvme_thread.join().unwrap_or(false);

    let reserve_memory = parsed.as_ref().map_or(DEFAULT_RESERVE_BYTES, |p| p.reserve_memory);
    setup_host_cgroups(reserve_memory);

    let mut sandboxd = spawn_sandboxd();
    let mut sandboxd_retry_at: Option<Instant> = None;
    log(&format!("sandboxd spawned in {} ms", t0.elapsed().as_millis()));

    let jfs_cfg = fs::read_to_string("/etc/sbx/juicefs.env").ok().and_then(|raw| parse_juicefs_env(&raw));
    let mut jfs_child: Option<Child> = None;
    let mut jfs_wait_start = Instant::now();
    let mut jfs_retry_at: Option<Instant> = None;

    // Async 8 GiB NVMe swapfile AFTER sandboxd is already launched (0 ms impact on boot).
    if nvme_mounted {
        spawn_nvme_swap_async();
    }

    // PID 1 supervisor + zombie reaper loop (single owner of waitpid(-1) — zero ECHILD races).
    loop {
        if SHUTDOWN.load(Ordering::Relaxed) {
            log("shutdown signal received; syncing and powering off");
            // SAFETY: sync(2) and reboot(LINUX_REBOOT_CMD_POWER_OFF) are standard Linux PID 1 syscalls.
            unsafe {
                libc::sync();
                libc::reboot(libc::RB_POWER_OFF);
            }
            std::process::exit(0);
        }

        let mut status: libc::c_int = 0;
        // SAFETY: waitpid(-1, &raw mut status, WNOHANG) is safe and reaps any exited child.
        let pid = unsafe { libc::waitpid(-1, &raw mut status, libc::WNOHANG) };
        if pid > 0 {
            if let Some(child) = &sandboxd
                && child.id() as libc::pid_t == pid
            {
                log(&format!("sandboxd (pid {pid}) exited (status {status}); restarting in 2 s"));
                sandboxd = None;
                sandboxd_retry_at = Some(Instant::now() + Duration::from_secs(2));
            } else if let Some(child) = &jfs_child
                && child.id() as libc::pid_t == pid
            {
                log(&format!("juicefs (pid {pid}) exited (status {status}); restarting in 2 s"));
                jfs_child = None;
                jfs_retry_at = Some(Instant::now() + Duration::from_secs(2));
            }
            continue;
        }

        let now = Instant::now();
        if sandboxd.is_none()
            && sandboxd_retry_at.is_none_or(|t| now >= t)
            && fs::metadata("/etc/sbx/host.json").is_ok()
        {
            sandboxd = spawn_sandboxd();
            sandboxd_retry_at = sandboxd.is_none().then_some(now + Duration::from_secs(2));
        }
        if let Some((url, pw)) = &jfs_cfg
            && jfs_child.is_none()
            && jfs_retry_at.is_none_or(|t| now >= t)
            && (wg0_has_route() || jfs_wait_start.elapsed() >= Duration::from_secs(30))
        {
            jfs_child = spawn_juicefs(url, pw);
            jfs_wait_start = now;
            jfs_retry_at = jfs_child.is_none().then_some(now + Duration::from_secs(2));
        }

        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_init_invocation_modes() {
        assert!(should_run(&["/sbin/init".into()]));
        assert!(should_run(&["init".into()]));
        assert!(should_run(&["/usr/local/bin/sandboxd".into(), "--init".into()]));
        // Container PID 1 gateway runs `/usr/local/bin/sandboxd` directly without `--init` and must NOT run host init.
        assert!(!should_run(&["/usr/local/bin/sandboxd".into()]));
        assert!(!should_run(&["/usr/local/bin/sandboxd".into(), "--version".into()]));
    }

    #[test]
    fn parses_ec2_userdata_and_merges_host_json() {
        let raw = br#"{
            "wgPrivateKey": "privkey==",
            "tls": {"ca": "CA-PEM", "cert": "CERT-PEM", "key": "KEY-PEM"},
            "juicefs": {"metaUrl": "postgres://u@10.99.0.1/jfs", "metaPassword": "pw"},
            "host": {
                "name": "aws-1234",
                "role": "burst",
                "imageSource": "http://10.99.0.1:8080",
                "reserveMemory": 1073741824,
                "wgAddress": "10.99.0.10",
                "nested": {"a": 1, "b": true}
            }
        }"#;
        let p = parse_userdata(raw).unwrap();
        assert_eq!(p.wg_private_key, "privkey==");
        assert_eq!(p.tls_ca, "CA-PEM");
        assert_eq!(p.tls_cert, "CERT-PEM");
        assert_eq!(p.tls_key, "KEY-PEM");
        assert_eq!(p.juicefs, Some(("postgres://u@10.99.0.1/jfs".into(), "pw".into())));
        assert_eq!(p.reserve_memory, 1_073_741_824);

        let v: serde_json::Value = serde_json::from_str(&p.host_json).unwrap();
        assert_eq!(v["name"], "aws-1234");
        assert_eq!(v["imageSource"], "http://10.99.0.1:8080");
        assert_eq!(v["wgKeyFile"], "/etc/sbx/wg.key");
        assert_eq!(v["tls"]["ca"], "/etc/sbx/tls/ca.crt");
        assert_eq!(v["tls"]["cert"], "/etc/sbx/tls/host.crt");
        assert_eq!(v["tls"]["key"], "/etc/sbx/tls/host.key");
        assert_eq!(v["nested"]["b"], true);
    }

    #[test]
    fn rejects_userdata_without_http_image_source() {
        let raw = br#"{
            "wgPrivateKey": "k",
            "tls": {"ca": "a", "cert": "b", "key": "c"},
            "host": {"name": "x", "imageSource": "ftp://bad"}
        }"#;
        assert!(parse_userdata(raw).is_err());
    }

    #[test]
    fn computes_meminfo_and_sbx_cgroup_cap() {
        let meminfo = "MemTotal:       16384000 kB\nMemFree:        12000000 kB\n";
        let kib = parse_mem_total_kib(meminfo).unwrap();
        assert_eq!(kib, 16_384_000);
        assert_eq!(compute_sbx_memory_max(kib, 1_073_741_824), 16_384_000 * 1024 - 1_073_741_824);
        assert_eq!(compute_sbx_memory_max(100, 1_073_741_824), MIN_SBX_MEMORY_MAX);
    }

    #[test]
    fn selects_instance_storage_nvme_skipping_root_and_partitioned() {
        let cands = vec![
            NvmeCandidate { name: "nvme0n1".into(), model: "Amazon Elastic Block Store".into(), has_partitions: true },
            NvmeCandidate {
                name: "nvme1n1".into(),
                model: "Amazon EC2 NVMe Instance Storage".into(),
                has_partitions: false,
            },
        ];
        assert_eq!(select_nvme_scratch_device(&cands, Some("nvme0n1")).as_deref(), Some("/dev/nvme1n1"));
        assert_eq!(select_nvme_scratch_device(&cands[..1], Some("nvme0n1")), None);
    }

    #[test]
    fn parses_imds_ipv6_ignoring_link_local() {
        let body = b"fe80::1\n2600:1f18:1234:5678::42\n";
        assert_eq!(parse_imds_ipv6(body).as_deref(), Some("2600:1f18:1234:5678::42"));
        assert_eq!(parse_imds_ipv6(b"fe80::1\n"), None);
    }

    #[test]
    fn selects_hardware_nic_over_virtual_dummy0() {
        let entries = vec![
            ("dummy0".into(), false),
            ("eth0".into(), true),
            ("lo".into(), false),
            ("wg0".into(), false),
        ];
        assert_eq!(select_primary_nic(&entries).as_deref(), Some("eth0"));
        assert_eq!(select_primary_nic(&[("dummy0".into(), false), ("lo".into(), false)]), None);
    }
}
