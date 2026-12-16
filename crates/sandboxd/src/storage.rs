//! A sandbox's files on the host (docs/HOST.md "Storage in the sandbox"):
//! - scratch: a sparse ext4 file per sandbox of the spec's `scratchBytes` (5 GiB when it names none), loop-mounted
//!   at /var/lib/sbx/scratch/<name>; it holds the root overlay's upper layer (installs) and the sandbox's /tmp and
//!   Docker directory, so writes past its size fail with ENOSPC and one sandbox can't fill the host's disk (the
//!   host's disk must hold every sandbox's scratch in full: the files are sparse, nothing here checks it). Plain files: a migration copies them file by file with rsync
//!   (`sync_scratch` on the source, `rsync --daemon` behind the destination's migrate-relay; docs/HOST.md
//!   "Scratch on migration"): rounds while the sandbox runs, then a final delta while it is stopped.
//! - root: Linux overlayfs, the image's rootfs (read-only, shared) under scratch/upper, at /var/lib/sbx/root/<name>;
//!   runsc runs with --overlay2=none, so nothing of the root lives in gVisor's memory file.
//! - persistent, on the host's JuiceFS mount (/var/lib/sbx/jfs, mounted by the host setup): `/workspace` is folder
//!   ws/<workspace> (one per conversation). hermit makes the folder and sets its quota before the create (hermit spec
//!   15.5); sandboxd only binds it, and refuses a create whose folder is missing (409), so a sandbox never makes an
//!   unquota'd one. `~/.claude` is no bind: the supervisor inside the sandbox mounts its FUSE filesystem there
//!   (hermit spec 13.2 items 2, 3).
use crate::config::Spec;
use crate::path;
use crate::paths::{self, P};
use crate::proc::{quiet, sh};
use crate::util::{Error, Res};
use core::fmt::Write as _;

/// `truncate -s`'s size for a scratch file: the bytes in decimal.
pub fn scratch_size(spec: &Spec) -> crate::fixed::Str<24> {
    let mut s = crate::fixed::Str::new();
    let _ = write!(s, "{}", spec.scratch_bytes());
    s
}

/// mkfs for the scratch file `img`. No reserved blocks (every byte usable) and no lazy init thread writing behind
/// our back; the journal is 64 MiB at any size (mke2fs's own choice at 5 GiB; at 100 GiB it would take 512 MiB and
/// write all of it before the sandbox starts).
pub fn mkfs_argv(img: &str) -> [&str; 10] {
    ["mkfs.ext4", "-q", "-F", "-m", "0", "-J", "size=64", "-E", "lazy_itable_init=0,lazy_journal_init=0", img]
}

pub fn scratch_img(name: &str) -> P {
    path!("/var/lib/sbx/scratch/{name}.img")
}
pub fn scratch_manifest(name: &str) -> P {
    path!("/var/lib/sbx/scratch/{name}.manifest")
}
pub fn scratch_dir(name: &str) -> P {
    path!("/var/lib/sbx/scratch/{name}")
}
/// Total and available bytes on the host's `/var/lib/sbx/scratch` filesystem (`None` if absent or unreadable).
/// Zero heap allocations (safe under sandboxd's post-boot memory discipline).
pub fn scratch_disk_usage() -> Option<(u64, u64)> {
    // SAFETY: NUL-terminated static path and valid zeroed statvfs out-parameter.
    unsafe {
        let mut st: libc::statvfs = core::mem::zeroed();
        if libc::statvfs(c"/var/lib/sbx/scratch".as_ptr(), &raw mut st) != 0 {
            return None;
        }
        let bsize = if st.f_frsize > 0 { st.f_frsize } else { st.f_bsize };
        let total = bsize.saturating_mul(st.f_blocks);
        let free = bsize.saturating_mul(st.f_bavail);
        (total > 0).then_some((total, free))
    }
}
pub fn root_dir(name: &str) -> P {
    path!("/var/lib/sbx/root/{name}")
}
pub fn jfs_root() -> P {
    path!("/var/lib/sbx/jfs")
}
pub fn workspace_dir(ws: &str) -> P {
    path!("/var/lib/sbx/jfs/ws/{ws}")
}
/// Local NVMe workspace directory for a sandbox using `workspaceLocal = true` (stored directly under
/// `/var/lib/sbx/scratch/ws/<name>`, outside the sandbox's `{name}.img` scratch loop device).
pub fn nvme_workspace_dir(name: &str) -> P {
    path!("/var/lib/sbx/scratch/ws/{name}")
}
/// The deployment's shared folder (`/drive` in every sandbox): a folder at the top of the JuiceFS mount.
pub fn drive_dir(folder: &str) -> P {
    path!("/var/lib/sbx/jfs/{folder}")
}

/// One of a spec's `mounts`: its folder of the JuiceFS mount.
pub fn mount_dir(folder: &str) -> P {
    path!("/var/lib/sbx/jfs/{folder}")
}

fn is_mount(dir: &str) -> bool {
    quiet(&["mountpoint", "-q", dir]) == 0
}

/// Is a JuiceFS mount at /var/lib/sbx/jfs, from /proc/self/mountinfo: reads nothing on the FUSE mount itself, so a
/// wedged juicefs can't hang the caller (GET /v1/host, which the scaler times out after 5 s and then loses the host).
pub fn jfs_mount_listed() -> bool {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open("/proc/self/mountinfo") else { return false };
    let mut buf = [0u8; 4096];
    let mut carry = 0usize;
    while let Ok(k) = file.read(&mut buf[carry..]) {
        if k == 0 {
            break;
        }
        let end = carry + k;
        let mut start = 0;
        while let Some(nl) = buf[start..end].iter().position(|c| *c == b'\n') {
            if is_jfs_line(core::str::from_utf8(&buf[start..start + nl]).unwrap_or("")) {
                return true;
            }
            start += nl + 1;
        }
        buf.copy_within(start..end, 0);
        carry = end - start;
        if carry == buf.len() {
            carry = 0;
        }
    }
    false
}

/// A mountinfo line for the JuiceFS mount: "id parent maj:min root MOUNTPOINT opts [optional...] - FSTYPE src opts".
fn is_jfs_line(l: &str) -> bool {
    l.split(' ').nth(4) == Some(jfs_root().as_str())
        && l.split(" - ").nth(1).is_some_and(|t| t.starts_with("fuse.juicefs "))
}

/// Is the host's JuiceFS mount there, waiting up to 30 s for it: sbx-jfs.service remounts within seconds after a
/// juicefs crash (Restart=always), and a sandbox started in that gap should wait rather than fail.
fn jfs_mounted() -> bool {
    for i in 0..60 {
        if jfs_mount_listed() {
            return true;
        }
        if i < 59 {
            crate::util::sleep_ms(500);
        }
    }
    false
}

/// Scratch filesystem + root overlay for a new sandbox (idempotent: a half-made one from a failed create is reused).
/// Returns the root path for the OCI bundle.
pub fn setup(spec: &Spec) -> Res<P> {
    let name = spec.name.as_str();
    if spec.workspace_local {
        ensure_nvme_workspace(spec)?;
    } else if !spec.workspace.is_empty() {
        workspace(spec.workspace.as_str())?;
    }
    if !spec.drive.is_empty() {
        drive(spec.drive.as_str())?;
    }
    for (folder, _) in spec.mounts() {
        mount_folder(folder)?;
    }
    let img = scratch_img(name);
    let sd = scratch_dir(name);
    crate::util::mkdir(path!("/var/lib/sbx/scratch").as_str(), 0o700)?;
    if !is_mount(sd.as_str()) {
        if std::fs::metadata(img.as_str()).is_err() {
            sh(&["truncate", "-s", scratch_size(spec).as_str(), img.as_str()])?;
            sh(&mkfs_argv(img.as_str()))?;
        }
        crate::util::mkdir(sd.as_str(), 0o700)?;
        sh(&["mount", "-o", "loop,noatime", img.as_str(), sd.as_str()])?;
    }
    for d in ["/upper", "/work"] {
        crate::util::mkdir(paths::join(sd.as_str(), d).as_str(), 0o755)?;
    }
    premake_upper(spec, paths::join(sd.as_str(), "/upper").as_str())?;
    if spec.workspace_local {
        ensure_legacy_workspace_link(spec, paths::join(sd.as_str(), "/upper").as_str());
    }
    for d in ["/tmp", "/docker"] {
        let p = paths::join(sd.as_str(), d);
        crate::util::mkdir(p.as_str(), 0o755)?;
    }
    sh(&["chmod", "1777", paths::join(sd.as_str(), "/tmp").as_str()])?;
    let root = root_dir(name);
    if !is_mount(root.as_str()) {
        crate::util::mkdir(path!("/var/lib/sbx/root").as_str(), 0o700)?;
        crate::util::mkdir(root.as_str(), 0o755)?;
        let mut opts: crate::fixed::Str<1024> = crate::fixed::Str::new();
        let ok = opts.push("lowerdir=")
            && opts.push(paths::images().as_str())
            && opts.push("/")
            && opts.push(spec.image.as_str())
            && opts.push("/rootfs,upperdir=")
            && opts.push(sd.as_str())
            && opts.push("/upper,workdir=")
            && opts.push(sd.as_str())
            && opts.push("/work");
        if !ok {
            return Err(Error::new(500, "overlay options too long"));
        }
        sh(&["mount", "-t", "overlay", "overlay", "-o", opts.as_str(), root.as_str()])?;
    }
    Ok(root)
}

/// Directories on the way to the sandbox's bind mounts. They are made in the upper layer before the overlay is
/// mounted (as the image has them: mode and owner), on every host the same way. Why: runsc looks these paths up
/// while it creates a sandbox, and overlayfs caches what it found; a migration's destination creates the sandbox
/// before the source's upper layer is copied in under the mounted overlay, and a directory cached as lower-only
/// (pinned by the bind mount on it) would hide everything copied into its upper twin. With the upper directory
/// there from the start, the overlay looks into it on every lookup.
const MOUNT_PATHS: [&str; 10] = [
    "/tmp",
    "/work",
    "/var",
    "/var/lib",
    "/var/lib/docker",
    "/workspace",
    "/drive",
    "/home",
    "/home/sandbox",
    "/home/sandbox/.claude",
];

/// Every directory the upper layer gets before the overlay is mounted: [`MOUNT_PATHS`], then the way to each of the
/// spec's mounts and the mount point itself, a parent before its child, none twice.
fn upper_dirs(spec: &Spec, mut f: impl FnMut(&str)) {
    for rel in MOUNT_PATHS {
        f(rel);
    }
    // the mounts' own directories made so far ("dir\0" each), so one shared by two mounts is made once
    let mut seen: crate::fixed::Str<{ crate::config::MOUNTS_BYTES }> = crate::fixed::Str::new();
    for (_, path) in spec.mounts() {
        let ends = path.match_indices('/').map(|(i, _)| i).skip(1).chain(core::iter::once(path.len()));
        for end in ends {
            let dir = &path[..end];
            if MOUNT_PATHS.contains(&dir) || seen.as_str().split('\0').any(|d| d == dir) {
                continue;
            }
            let _ = seen.push(dir) && seen.push("\0");
            f(dir);
        }
    }
}

fn premake_upper(spec: &Spec, upper: &str) -> Res<()> {
    let mut res = Ok(());
    upper_dirs(spec, |rel| {
        if res.is_ok() {
            res = premake_dir(spec.image.as_str(), upper, rel);
        }
    });
    res
}

fn premake_dir(image: &str, upper: &str, rel: &str) -> Res<()> {
    let lower_root = path!("/var/lib/sbx/images/{image}/rootfs");
    premake_dir_from(lower_root.as_str(), upper, rel)
}

fn premake_dir_from(lower_root: &str, upper: &str, rel: &str) -> Res<()> {
    use std::os::unix::fs::MetadataExt;
    {
        let up = paths::join(upper, rel);
        if std::fs::symlink_metadata(up.as_str()).is_ok() {
            return Ok(());
        }
        let lower = paths::join(lower_root, rel);
        let (mode, uid, gid) = match std::fs::symlink_metadata(lower.as_str()) {
            Ok(m) if m.is_dir() => (m.mode() & 0o7777, m.uid(), m.gid()),
            Ok(_) => return Ok(()), // not a directory in the image: leave it to the overlay
            Err(_) => (0o755, 0, 0),
        };
        let mut b = [0u8; 512];
        let c = crate::fixed::cstr(up.as_str(), &mut b).ok_or_else(|| Error::new(500, "path too long"))?;
        // SAFETY: `c` is a NUL-terminated path in `b`; mkdir/chmod/chown take no other memory.
        unsafe {
            if libc::mkdir(c.as_ptr(), 0o700) != 0 {
                return Err(crate::util::at(up.as_str(), std::io::Error::last_os_error()));
            }
            libc::chown(c.as_ptr(), uid, gid);
            libc::chmod(c.as_ptr(), mode);
        }
    }
    Ok(())
}

/// Ensures `/var/lib/sbx/scratch/ws/<name>` exists on local NVMe with ownership matching the image's `/workspace`.
/// During a zero-interruption JuiceFS -> nvmeS3 cutover, if no S3 archive was restored yet (directory just created)
/// and a legacy `/var/lib/sbx/jfs/ws/<workspace>` directory exists on a host with JuiceFS mounted, one-time seeds
/// local NVMe from the legacy folder so paused pre-cutover sessions retain all workspace files without downtime.
pub fn ensure_nvme_workspace(spec: &Spec) -> Res<P> {
    use std::os::unix::fs::MetadataExt;
    crate::util::mkdir(path!("/var/lib/sbx/scratch").as_str(), 0o700)?;
    crate::util::mkdir(path!("/var/lib/sbx/scratch/ws").as_str(), 0o755)?;
    let ws = nvme_workspace_dir(spec.name.as_str());
    if std::fs::metadata(ws.as_str()).is_err() {
        crate::util::mkdir(ws.as_str(), 0o755)?;
        let lower = path!("/var/lib/sbx/images/{}/rootfs/workspace", spec.image.as_str());
        let (uid, gid, mode) = match std::fs::symlink_metadata(lower.as_str()) {
            Ok(m) if m.is_dir() => (m.uid(), m.gid(), m.mode() & 0o7777),
            _ => (1000, 1000, 0o755),
        };
        let mut b = [0u8; 512];
        if let Some(c) = crate::fixed::cstr(ws.as_str(), &mut b) {
            // SAFETY: `c` is a NUL-terminated path buffer constructed by `fixed::cstr`.
            unsafe {
                libc::chown(c.as_ptr(), uid, gid);
                libc::chmod(c.as_ptr(), mode);
            }
        }
        if !spec.workspace.is_empty() && jfs_mount_listed() {
            let legacy = workspace_dir(spec.workspace.as_str());
            if std::fs::metadata(legacy.as_str()).is_ok_and(|m| m.is_dir()) {
                let mut src = P::new();
                let mut dst = P::new();
                if src.push(legacy.as_str()) && src.push("/") && dst.push(ws.as_str()) && dst.push("/") {
                    let _ = sh(&["rsync", "-a", "--numeric-ids", src.as_str(), dst.as_str()]);
                }
            }
        }
    }
    Ok(ws)
}

/// Keeps `/home/claude/workspace -> /workspace` resolving transparently for transcripts referencing legacy paths
/// when `/home/claude` is not mounted separately. Uses `premake_dir_from` so `upper/home` and `upper/home/claude`
/// inherit the lower image's `uid`/`gid`/`mode` instead of shadowing `/home/claude` as `root:root (0755)`.
fn ensure_legacy_workspace_link(spec: &Spec, upper: &str) {
    let lower_root = path!("/var/lib/sbx/images/{}/rootfs", spec.image.as_str());
    ensure_legacy_workspace_link_from(spec, lower_root.as_str(), upper);
}

fn ensure_legacy_workspace_link_from(spec: &Spec, lower_root: &str, upper: &str) {
    if spec.mounts().any(|(_, p)| p == "/home/claude" || p.starts_with("/home/claude/")) {
        return;
    }
    let link = paths::join(upper, "/home/claude/workspace");
    if std::fs::symlink_metadata(link.as_str()).is_ok() {
        return;
    }
    let _ = premake_dir_from(lower_root, upper, "/home");
    let _ = premake_dir_from(lower_root, upper, "/home/claude");
    let _ = std::os::unix::fs::symlink("/workspace", link.as_str());
}

/// The destination's rsync daemon configuration (module `scratch` = the sandbox's scratch filesystem, plus `workspace`
/// when `workspace_local` is true), next to its bundle. Root on both ends, numeric ids, chroot: owners, modes, times,
/// hard links, ACLs and xattrs (overlayfs' trusted.overlay.* on opaque directories) and devices (overlayfs' whiteouts
/// are 0/0 character devices) arrive as they are on the source. Only overlay addresses may connect.
pub fn rsyncd_conf(name: &str, host_cidr: &str, workspace_local: bool, buf: &mut [u8]) -> Res<P> {
    let conf = path!("/var/lib/sbx/bundles/{name}/rsyncd.conf");
    let mut b = crate::fixed::Buf::new(buf);
    let sd = scratch_dir(name);
    let log = path!("/var/log/sbx/{name}.rsync.log");
    let _ = write!(
        b,
        "use chroot = yes\nnumeric ids = yes\nuid = 0\ngid = 0\ntimeout = 300\nreverse lookup = no\n\
         hosts allow = {host_cidr} 127.0.0.0/8\nlog file = {log}\n[scratch]\npath = {sd}\nread only = no\n\
         list = no\nopen noatime = yes\n"
    );
    if workspace_local {
        let ws = nvme_workspace_dir(name);
        let _ = write!(b, "[workspace]\npath = {ws}\nread only = no\nlist = no\nopen noatime = yes\n");
    }
    if b.full {
        return Err(Error::new(500, "rsyncd.conf too long"));
    }
    let len = b.len;
    crate::util::write_file_atomic(conf.as_str(), &buf[..len], 0o600)?;
    Ok(conf)
}

/// One rsync round's figures (from `rsync --stats`).
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct SyncStats {
    pub files: u64,
    pub bytes: u64,
    pub deleted: u64,
    pub ms: u64,
}

/// The rsync argv of one scratch round. `last` (the final delta, while the sandbox is stopped) compares file
/// contents (`--checksum`): a write through a `MAP_SHARED` mapping to a page that is already dirty does not change
/// the file's mtime (the kernel updates it only when a clean page is first written), so the quick check (size and
/// mtime) skips such a file and the destination keeps an older copy of it: the supervisor's FUSE journal slots,
/// SQLite's `-shm` (crates/supervisor/GATE.md "WP-57", the short read). The live rounds keep the quick check (a
/// file changed after them is in the final delta either way).
pub fn scratch_argv<'a>(src: &'a str, url: &'a str, last: bool) -> ([&'a str; 13], usize) {
    let mut argv = [
        "rsync",
        "-aHAX",
        "--numeric-ids",
        "--delete",
        "--exclude=/work/**",
        "--exclude=/lost+found",
        "--exclude=/tmp/.sbx-host-mem*",
        "--stats",
        "--timeout=120",
        "--contimeout=10",
        "",
        "",
        "",
    ];
    let mut n = 10;
    if last {
        argv[n] = "--checksum";
        n += 1;
    }
    argv[n] = src;
    argv[n + 1] = url;
    (argv, n + 2)
}

/// Targeted stopped-phase `--checksum` pass for `MAP_SHARED`-prone files inside scratch (supervisor FUSE journal
/// slots, SQLite `-shm`/`-wal`, journals) whose `mtime` may not advance on repeated dirty-page writes, without
/// hashing multi-GiB static build/package caches during the stopped live-migration pause.
pub fn scratch_mmap_checksum_argv<'a>(src: &'a str, url: &'a str) -> ([&'a str; 20], usize) {
    let argv = [
        "rsync",
        "-aHAX",
        "--numeric-ids",
        "--checksum",
        "--include=*/",
        "--include=/upper/var/lib/supervisor/fuse-journal/**",
        "--include=*-shm",
        "--include=*-wal",
        "--include=*.sqlite*",
        "--include=*.db*",
        "--include=*.journal",
        "--exclude=*",
        "--prune-empty-dirs",
        "--stats",
        "--timeout=120",
        "--contimeout=10",
        "--max-size=64m",
        "--no-implied-dirs",
        src,
        url,
    ];
    (argv, argv.len())
}

/// Copies the sandbox's scratch filesystem to the destination's relay (`to` = its overlay host:port). `last`: the
/// final delta while the sandbox is stopped (fast `mtime`+size pass followed by a targeted `--checksum` pass over
/// `MAP_SHARED`-prone journal/SQLite files so large 10-50 GiB caches stay well under the `<1s` pause budget);
/// before that, files changing or vanishing under rsync (exit 23/24) are expected and the next round picks them up.
/// overlayfs' work directory is not copied.
pub fn sync_scratch(name: &str, to: &str, last: bool, out: &mut [u8]) -> Res<SyncStats> {
    let t0 = crate::util::mono_ms();
    let sd = scratch_dir(name);
    let mut src: P = P::new();
    let _ = src.push(sd.as_str()) && src.push("/");
    let mut url: crate::fixed::Str<120> = crate::fixed::Str::new();
    if !(url.push("rsync://") && url.push(to) && url.push("/scratch/")) {
        return Err(Error::new(500, "rsync url too long"));
    }
    let (a, n) = scratch_argv(src.as_str(), url.as_str(), false);
    let argv = &a[..n];
    let o = crate::proc::run(argv, out, 15 * 60_000)?;
    let ok = o.code == 0 || (!last && (o.code == 23 || o.code == 24));
    if !ok {
        return Err(o.failure(argv));
    }
    let mut st = parse_stats(o.out_str());
    if last {
        let (ca, cn) = scratch_mmap_checksum_argv(src.as_str(), url.as_str());
        let cargv = &ca[..cn];
        let co = crate::proc::run(cargv, out, 5 * 60_000)?;
        if co.code != 0 {
            return Err(co.failure(cargv));
        }
        let cst = parse_stats(co.out_str());
        st.files += cst.files;
        st.bytes += cst.bytes;
    }
    st.ms = crate::util::mono_ms() - t0;
    Ok(st)
}

/// Fast rsync argv for host-local `/workspace` transfers (uses `mtime` + size quick-check instead of full-disk
/// `--checksum`, avoiding 30-90 s stopped-phase stalls on 10-50 GiB workspaces).
pub fn workspace_argv<'a>(src: &'a str, url: &'a str) -> ([&'a str; 12], usize) {
    let argv = [
        "rsync",
        "-aHAX",
        "--numeric-ids",
        "--delete",
        "--exclude=/work/**",
        "--exclude=/lost+found",
        "--exclude=/tmp/.sbx-host-mem*",
        "--stats",
        "--timeout=120",
        "--contimeout=10",
        src,
        url,
    ];
    (argv, argv.len())
}

/// Targeted stopped-phase `--checksum` pass for `MAP_SHARED`-prone files inside `/workspace` (e.g. SQLite `-shm` /
/// `-wal`, journals) whose `mtime` may not advance on repeated dirty-page writes, without hashing multi-GiB static
/// files.
pub fn workspace_mmap_checksum_argv<'a>(src: &'a str, url: &'a str) -> ([&'a str; 19], usize) {
    let argv = [
        "rsync",
        "-aHAX",
        "--numeric-ids",
        "--checksum",
        "--include=*/",
        "--include=*-shm",
        "--include=*-wal",
        "--include=*.sqlite*",
        "--include=*.db*",
        "--include=*.journal",
        "--exclude=*",
        "--prune-empty-dirs",
        "--stats",
        "--timeout=120",
        "--contimeout=10",
        "--max-size=64m",
        "--no-implied-dirs",
        src,
        url,
    ];
    (argv, argv.len())
}

/// Copies the sandbox's local NVMe workspace to the destination's `[workspace]` rsync module during live migration.
/// Uses `mtime` + size quick-check across live and final rounds so large (10-50 GiB) workspaces do not stall the
/// stopped window hashing unchanged multi-GiB files, followed by a targeted `--checksum` pass for `MAP_SHARED`-prone
/// database/journal files on the final stopped delta.
pub fn sync_workspace(name: &str, to: &str, last: bool, out: &mut [u8]) -> Res<SyncStats> {
    let t0 = crate::util::mono_ms();
    let ws = nvme_workspace_dir(name);
    let mut src: P = P::new();
    let _ = src.push(ws.as_str()) && src.push("/");
    let mut url: crate::fixed::Str<120> = crate::fixed::Str::new();
    if !(url.push("rsync://") && url.push(to) && url.push("/workspace/")) {
        return Err(Error::new(500, "rsync url too long"));
    }
    let (a, n) = workspace_argv(src.as_str(), url.as_str());
    let argv = &a[..n];
    let o = crate::proc::run(argv, out, 15 * 60_000)?;
    let ok = o.code == 0 || (!last && (o.code == 23 || o.code == 24));
    if !ok {
        return Err(o.failure(argv));
    }
    let mut st = parse_stats(o.out_str());
    if last {
        let (ca, cn) = workspace_mmap_checksum_argv(src.as_str(), url.as_str());
        let cargv = &ca[..cn];
        let co = crate::proc::run(cargv, out, 5 * 60_000)?;
        if co.code != 0 {
            return Err(co.failure(cargv));
        }
        let cst = parse_stats(co.out_str());
        st.files += cst.files;
        st.bytes += cst.bytes;
    }
    st.ms = crate::util::mono_ms() - t0;
    Ok(st)
}

fn parse_stats(text: &str) -> SyncStats {
    let num = |line: &str| -> u64 {
        let v = line.split_once(':').map_or("", |x| x.1);
        let mut n = 0u64;
        for c in v.trim_start().bytes() {
            match c {
                b'0'..=b'9' => n = n * 10 + u64::from(c - b'0'),
                b',' | b'.' => {}
                _ => break,
            }
        }
        n
    };
    let mut st = SyncStats::default();
    for l in text.lines() {
        if l.starts_with("Number of regular files transferred:") {
            st.files = num(l);
        } else if l.starts_with("Total transferred file size:") {
            st.bytes = num(l);
        } else if l.starts_with("Number of deleted files:") {
            st.deleted = num(l);
        }
    }
    st
}

/// The conversation's `/workspace` folder must be there: the JuiceFS mount (503 without it, after waiting for a
/// remount) and ws/<ws> in it, made with its quota by hermit (409 `workspace missing` otherwise; nothing is created).
/// The shared folder `/drive` is folder `<folder>` of the JuiceFS mount; hermit makes it (409 `drive missing`
/// otherwise; nothing is created here).
fn drive(folder: &str) -> Res<()> {
    if !jfs_mounted() {
        return Err(Error::new(503, "the workspace store (JuiceFS) is not mounted on this host"));
    }
    match std::fs::metadata(drive_dir(folder).as_str()) {
        Ok(m) if m.is_dir() => Ok(()),
        _ => Err(Error::new(409, "drive missing")),
    }
}

/// One of the spec's `mounts`: its folder must be there, made by hermit (409 `mount missing` otherwise; nothing is
/// created here).
fn mount_folder(folder: &str) -> Res<()> {
    if !jfs_mounted() {
        return Err(Error::new(503, "the workspace store (JuiceFS) is not mounted on this host"));
    }
    match std::fs::metadata(mount_dir(folder).as_str()) {
        Ok(m) if m.is_dir() => Ok(()),
        _ => Err(Error::new(409, "mount missing")),
    }
}

fn workspace(ws: &str) -> Res<()> {
    if !jfs_mounted() {
        return Err(Error::new(503, "the workspace store (JuiceFS) is not mounted on this host"));
    }
    match std::fs::metadata(workspace_dir(ws).as_str()) {
        Ok(m) if m.is_dir() => Ok(()),
        _ => Err(Error::new(409, "workspace missing")),
    }
}

/// Undo `setup` (every step may already be gone).
pub fn teardown(name: &str) {
    let root = root_dir(name);
    let sd = scratch_dir(name);
    let ws = nvme_workspace_dir(name);
    quiet(&["umount", "-l", root.as_str()]);
    quiet(&["umount", "-l", sd.as_str()]);
    quiet(&["rmdir", root.as_str(), sd.as_str()]);
    crate::util::remove_file(scratch_img(name).as_str());
    crate::util::remove_file(scratch_manifest(name).as_str());
    if std::fs::symlink_metadata(ws.as_str()).is_ok() {
        quiet(&["rm", "-rf", ws.as_str()]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_specs_mounts_get_their_mount_points_in_the_upper_layer() {
        let body = br#"{"name":"sbx-abc","ip":"10.98.0.10","image":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","cpu":1,"memory":2147483648,"mounts":[{"folder":"home/c0ffee-1","path":"/home/claude"},{"folder":"cache","path":"/var/cache/x"}]}"#;
        let spec = Spec::parse(body, "10.98.0.0/16").ok().unwrap();
        assert_eq!(mount_dir("home/c0ffee-1").as_str(), "/var/lib/sbx/jfs/home/c0ffee-1");
        // sandboxd's own first, then every directory on the way to each mount and the mount point itself, a parent
        // before its child, none twice (see MOUNT_PATHS: a migration's destination needs them in the upper layer)
        let mut got: Vec<String> = Vec::new();
        upper_dirs(&spec, |d| got.push(d.to_string()));
        assert_eq!(&got[..MOUNT_PATHS.len()], &MOUNT_PATHS[..]);
        assert_eq!(&got[MOUNT_PATHS.len()..], ["/home/claude", "/var/cache", "/var/cache/x"]);
        // a spec without mounts gets sandboxd's own and nothing else
        let plain = br#"{"name":"sbx-abc","ip":"10.98.0.10","image":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","cpu":1,"memory":2147483648}"#;
        let mut n = 0;
        upper_dirs(&Spec::parse(plain, "10.98.0.0/16").ok().unwrap(), |_| n += 1);
        assert_eq!(n, MOUNT_PATHS.len());
    }

    #[test]
    fn the_shared_folder_is_beside_the_workspaces_and_has_its_mount_point() {
        assert_eq!(drive_dir("drive").as_str(), "/var/lib/sbx/jfs/drive");
        assert_eq!(workspace_dir("c0ffee-1").as_str(), "/var/lib/sbx/jfs/ws/c0ffee-1");
        // /drive is made in the upper layer like /workspace (a migration's destination, see MOUNT_PATHS)
        assert!(MOUNT_PATHS.contains(&"/drive") && MOUNT_PATHS.contains(&"/workspace"));
    }

    #[test]
    fn legacy_workspace_link_preserves_lower_home_claude_ownership_and_mode() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let base = std::env::temp_dir().join(format!("sbx-legacy-home-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let lower = base.join("lower");
        let upper = base.join("upper");
        let lower_home = lower.join("home");
        let lower_claude = lower_home.join("claude");
        std::fs::create_dir_all(&lower_claude).unwrap();
        std::fs::create_dir_all(&upper).unwrap();
        std::fs::set_permissions(&lower_home, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&lower_claude, std::fs::Permissions::from_mode(0o750)).unwrap();

        let body = br#"{"name":"sbx-abc","ip":"10.98.0.10","image":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","cpu":1,"memory":2147483648,"mounts":[]}"#;
        let spec = Spec::parse(body, "10.98.0.0/16").ok().unwrap();
        ensure_legacy_workspace_link_from(&spec, lower.to_str().unwrap(), upper.to_str().unwrap());

        let lm = std::fs::symlink_metadata(&lower_claude).unwrap();
        let um = std::fs::symlink_metadata(upper.join("home/claude")).unwrap();
        assert_eq!(um.uid(), lm.uid());
        assert_eq!(um.gid(), lm.gid());
        assert_eq!(um.mode() & 0o7777, 0o750, "upper/home/claude must inherit lower mode");
        assert_eq!(
            std::fs::read_link(upper.join("home/claude/workspace")).unwrap(),
            std::path::Path::new("/workspace")
        );

        // When /home/claude is mounted separately, ensure_legacy_workspace_link_from does nothing.
        let upper2 = base.join("upper2");
        std::fs::create_dir_all(&upper2).unwrap();
        let mounted = br#"{"name":"sbx-abc","ip":"10.98.0.10","image":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","cpu":1,"memory":2147483648,"mounts":[{"folder":"home/c0ffee-1","path":"/home/claude"}]}"#;
        let spec2 = Spec::parse(mounted, "10.98.0.0/16").ok().unwrap();
        ensure_legacy_workspace_link_from(&spec2, lower.to_str().unwrap(), upper2.to_str().unwrap());
        assert!(std::fs::symlink_metadata(upper2.join("home/claude")).is_err());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn scratch_is_the_specs_size() {
        let spec = |extra: &str| {
            let mut t = String::from(r#"{"name":"sbx-0a1b2c","ip":"10.98.0.11","image":""#);
            t.push_str(&"c".repeat(64));
            t.push_str(r#"","cpu":1,"memory":1073741824"#);
            t.push_str(extra);
            t.push('}');
            Spec::parse(t.as_bytes(), "10.98.0.0/16")
        };
        // no size named: 5 GiB, as before the field
        assert_eq!(scratch_size(&spec("").ok().unwrap()).as_str(), "5368709120");
        assert_eq!(scratch_size(&spec(r#","scratchBytes":107374182400"#).ok().unwrap()).as_str(), "107374182400");
        // under 1 GiB, over 1 TiB, a fraction: refused, never rounded
        for bad in ["1073741823", "1099511627777", "5368709120.5", "\"x\"", "true"] {
            assert!(spec(&format!(r#","scratchBytes":{bad}"#)).is_err(), "{bad}");
        }
        // the journal does not grow with the file
        let a = mkfs_argv("/x.img");
        assert_eq!(&a[5..7], &["-J", "size=64"]);
        assert_eq!(a[9], "/x.img");
    }

    #[test]
    fn final_delta_compares_contents() {
        let (a, n) = scratch_argv("/s/", "rsync://10.0.0.2:7100/scratch/", true);
        assert_eq!(&a[n - 3..n], &["--checksum", "/s/", "rsync://10.0.0.2:7100/scratch/"]);
        assert!(a[..n].contains(&"--delete") && a[..n].contains(&"-aHAX"));
        let (a, n) = scratch_argv("/s/", "rsync://10.0.0.2:7100/scratch/", false);
        assert!(!a[..n].contains(&"--checksum"), "the live rounds keep the quick check");
        assert_eq!(&a[n - 2..n], &["/s/", "rsync://10.0.0.2:7100/scratch/"]);

        let (ca, cn) = scratch_mmap_checksum_argv("/s/", "rsync://10.0.0.2:7100/scratch/");
        assert!(ca[..cn].contains(&"--checksum"));
        assert!(ca[..cn].contains(&"--include=/upper/var/lib/supervisor/fuse-journal/**"));
        assert!(ca[..cn].contains(&"--include=*-shm"));
        assert!(ca[..cn].contains(&"--exclude=*"));
    }

    #[test]
    fn workspace_final_delta_avoids_full_disk_checksum_but_verifies_mmap_files() {
        let (a, n) = workspace_argv("/ws/", "rsync://10.0.0.2:7100/workspace/");
        assert!(!a[..n].contains(&"--checksum"), "full-disk workspace sync must avoid --checksum");
        assert!(a[..n].contains(&"--delete") && a[..n].contains(&"-aHAX"));
        assert_eq!(&a[n - 2..n], &["/ws/", "rsync://10.0.0.2:7100/workspace/"]);

        let (ca, cn) = workspace_mmap_checksum_argv("/ws/", "rsync://10.0.0.2:7100/workspace/");
        assert!(ca[..cn].contains(&"--checksum"));
        assert!(ca[..cn].contains(&"--include=*-shm"));
        assert!(ca[..cn].contains(&"--include=*-wal"));
        assert!(ca[..cn].contains(&"--exclude=*"));
        assert!(ca[..cn].contains(&"--max-size=64m"));
    }

    #[test]
    fn rsync_stats() {
        let t = "Number of files: 1,203 (reg: 1,000, dir: 200, dev: 3)\nNumber of created files: 10\n\
                 Number of deleted files: 4 (reg: 4)\nNumber of regular files transferred: 1,042\n\
                 Total file size: 123,456,789 bytes\nTotal transferred file size: 12,345,678 bytes\n";
        assert_eq!(parse_stats(t), SyncStats { files: 1042, bytes: 12_345_678, deleted: 4, ms: 0 });
        assert_eq!(parse_stats(""), SyncStats::default());
    }

    #[test]
    fn jfs_mountinfo_line() {
        assert!(is_jfs_line(
            "512 29 0:52 / /var/lib/sbx/jfs rw,relatime shared:280 - fuse.juicefs JuiceFS:sbx rw,user_id=0,group_id=0"
        ));
        assert!(!is_jfs_line("29 1 259:1 / / rw,relatime shared:1 - ext4 /dev/root rw,discard"));
        assert!(!is_jfs_line("530 29 0:60 / /var/lib/sbx/jfs/x rw shared:9 - fuse.juicefs JuiceFS:sbx rw"));
        assert!(!is_jfs_line("531 29 7:3 / /var/lib/sbx/jfs rw shared:9 - ext4 /dev/loop3 rw"));
        assert!(!is_jfs_line(""));
    }
}
