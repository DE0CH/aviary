//! Memory and OOM protection (supervisor 5.2, 5.3).
//!
//! - [`agent_cgroup`]: a cgroup for Claude Code with `memory.max = L - 128 MiB` where the runtime offers a writable
//!   one (cgroup v2, else v1's memory hierarchy). Where the runtime enforces it, the kernel kills inside the agent's
//!   cgroup before it touches the supervisor; where it does not, the writes succeed and change nothing. Failures are
//!   logged once and not fatal.
//! - [`Guard`]: the user-space guard, the protection that works in every runtime. `U = MemTotal - MemAvailable`,
//!   sampled every 500 ms (100 ms above 80 % of `L`); at `U >= L - 128 MiB` it SIGKILLs the largest process other
//!   than PID 1, the supervisor and Claude Code's main process (if at least 32 MiB), else Claude Code's main process,
//!   then waits 2 s before the next decision. Each kill is logged and handed to the caller (an activity event; a
//!   Claude Code kill ends the running turn with `run.oom`). Inside the sandbox this protects against accidents, not
//!   against root (supervisor 6.3).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use crate::limits::{
    HOST_MEM_MAX_AGE, KILL_COOLDOWN, MEM_FAST_PERCENT, MEM_SAMPLE, MEM_SAMPLE_FAST, MIN_VICTIM_RSS, mem_reserve,
};

/// Host-published cgroup v2 memory pressure file written by `sandboxd` inside the sandbox's `/tmp`.
pub const HOST_MEM_PATH: &str = "/tmp/.sbx-host-mem";

/// A view of `/proc` (a fake tree in tests).
#[derive(Clone, Debug)]
pub struct Proc {
    root: PathBuf,
}

/// Minimum aggregated RSS for a Tier-1 tool-call process group (`pgid > 1`) before falling back to Tier-2.
pub const MIN_GROUP_VICTIM_RSS: u64 = 16 * 1024 * 1024;

/// Tier-0 control-plane process names that must never be killed.
const TIER0_COMMS: &[&str] = &["supervisor", "supervisor-keep", "fusermount", "fusermount3"];

/// One process as the guard sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcInfo {
    pub pid: i32,
    pub ppid: i32,
    pub pgid: i32,
    pub comm: String,
    pub rss: u64,
}

/// Host cgroup v2 memory snapshot written by `sandboxd` (`<current> <swap> <limit> <high_events>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostMem {
    pub current: u64,
    pub swap: u64,
    pub limit: u64,
    pub high_events: u64,
}

impl HostMem {
    /// Total host-charged memory including `NVMe` swap spill.
    #[must_use]
    pub const fn used(self) -> u64 {
        self.current.saturating_add(self.swap)
    }
}

/// Parses `<current> <swap> <limit> <high_events>` from the host pressure file.
#[must_use]
pub fn parse_host_mem(text: &str) -> Option<HostMem> {
    let mut parts = text.split_whitespace();
    Some(HostMem {
        current: parts.next()?.parse().ok()?,
        swap: parts.next()?.parse().ok()?,
        limit: parts.next()?.parse().ok()?,
        high_events: parts.next()?.parse().ok()?,
    })
}

/// Parses `(ppid, pgrp)` (fields 4 and 5) from `/proc/<pid>/stat`.
/// `comm` is enclosed in parentheses and may contain spaces or parentheses, so locate the last `')'`.
#[must_use]
pub fn parse_stat_ppid_pgid(stat: &str) -> Option<(i32, i32)> {
    let after = stat.rsplit_once(')')?.1;
    // Fields after ')': 0=state, 1=ppid, 2=pgrp.
    let mut fields = after.split_whitespace();
    let _state = fields.next()?;
    let parent = fields.next()?.parse().ok()?;
    let pgid = fields.next()?.parse().ok()?;
    Some((parent, pgid))
}

/// Parses the process group ID (field 5, `pgrp`) from `/proc/<pid>/stat`.
/// `comm` is enclosed in parentheses and may contain spaces or parentheses, so locate the last `')'`.
#[must_use]
pub fn parse_stat_pgid(stat: &str) -> Option<i32> {
    parse_stat_ppid_pgid(stat).map(|(_, pgid)| pgid)
}

/// `/proc/meminfo`'s two numbers, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemInfo {
    pub total: u64,
    pub available: u64,
}

impl MemInfo {
    /// `U`.
    #[must_use]
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.available)
    }
}

/// The page size `statm` counts in.
fn page_size() -> u64 {
    // SAFETY: sysconf has no memory effects.
    #[allow(unsafe_code)]
    let p = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    u64::try_from(p).ok().filter(|p| *p > 0).unwrap_or(4096)
}

impl Proc {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The system's `/proc`.
    #[must_use]
    pub fn system() -> Self {
        Self::new("/proc")
    }

    /// `MemTotal` and `MemAvailable`.
    #[must_use]
    pub fn meminfo(&self) -> Option<MemInfo> {
        let text = std::fs::read_to_string(self.root.join("meminfo")).ok()?;
        let field = |name: &str| -> Option<u64> {
            let line = text.lines().find(|l| l.starts_with(name))?;
            let kb: u64 = line[name.len()..].trim().trim_end_matches("kB").trim().parse().ok()?;
            Some(kb * 1024)
        };
        Some(MemInfo {
            total: field("MemTotal:")?,
            available: field("MemAvailable:")?,
        })
    }

    /// A process's resident bytes from `statm`.
    #[must_use]
    pub fn rss(&self, pid: i32) -> Option<u64> {
        let statm = std::fs::read_to_string(self.root.join(pid.to_string()).join("statm")).ok()?;
        let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
        Some(pages * page_size())
    }

    /// Every process with its RSS.
    #[must_use]
    pub fn processes(&self) -> Vec<ProcInfo> {
        let Ok(dir) = std::fs::read_dir(&self.root) else {
            return Vec::new();
        };
        dir.filter_map(Result::ok)
            .filter_map(|e| e.file_name().to_str()?.parse::<i32>().ok())
            .filter_map(|pid| {
                let rss = self.rss(pid)?;
                let comm = std::fs::read_to_string(self.root.join(pid.to_string()).join("comm"))
                    .map(|s| s.trim_end().to_owned())
                    .unwrap_or_default();
                let (parent, pgid) = std::fs::read_to_string(self.root.join(pid.to_string()).join("stat"))
                    .ok()
                    .and_then(|s| parse_stat_ppid_pgid(&s))
                    .unwrap_or((0, 0));
                Some(ProcInfo {
                    pid,
                    ppid: parent,
                    pgid,
                    comm,
                    rss,
                })
            })
            .collect()
    }
}

/// How a chosen victim should be terminated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KillTarget {
    /// Terminate only this PID (e.g. Claude Code itself, or a process sharing a protected PGID).
    Process(i32),
    /// Terminate the victim's entire worker process group so parallel child workers die together.
    Group { pid: i32, pgid: i32 },
}

/// Whether `p` is a Tier-0 control-plane process that must never be killed.
fn is_tier0(p: &ProcInfo, supervisor: i32) -> bool {
    p.pid == 1 || p.pid == supervisor || TIER0_COMMS.contains(&p.comm.as_str())
}

/// Decides whether to SIGKILL the victim's whole process group or only its PID. Never kills a process group shared
/// with PID 1, the supervisor, FUSE mounts, or any Tier-2 protected harness core process.
#[must_use]
pub fn choose_kill_target_tiered(
    victim: &ProcInfo,
    procs: &[ProcInfo],
    supervisor: i32,
    harness_core: &[i32],
) -> KillTarget {
    if harness_core.contains(&victim.pid) || victim.pgid <= 1 {
        return KillTarget::Process(victim.pid);
    }
    let shares_protected = procs
        .iter()
        .any(|p| p.pgid == victim.pgid && (is_tier0(p, supervisor) || harness_core.contains(&p.pid)));
    if shares_protected {
        KillTarget::Process(victim.pid)
    } else {
        KillTarget::Group {
            pid: victim.pid,
            pgid: victim.pgid,
        }
    }
}

/// Decides whether to SIGKILL the victim's whole process group or only its PID. Never kills a process group shared
/// with PID 1, the supervisor, or Claude Code's main process.
#[must_use]
pub fn choose_kill_target(victim: &ProcInfo, procs: &[ProcInfo], supervisor: i32, claude: Option<i32>) -> KillTarget {
    let core: Vec<i32> = claude.into_iter().collect();
    choose_kill_target_tiered(victim, procs, supervisor, &core)
}

/// Strict 3-tier OOM victim selection:
/// - **Tier 0 (never kill):** PID 1, `supervisor`, `supervisor-keep`, FUSE mounts.
/// - **Tier 1 (kill FIRST):** non-Tier-0, non-Tier-2 tool calls & background workers. Processes with an isolated
///   `pgid > 1` (not shared with Tier-0/Tier-2) are ranked by **aggregated process-group RSS** (`>= 16 MiB`), so a
///   fork-heavy build (`cargo`/`rustc`/`pytest`) is killed as a group before any harness daemon; ungrouped processes
///   (`pgid <= 1` or sharing a protected PGID) are ranked individually (`>= 32 MiB`).
/// - **Tier 2 (last resort ONLY):** `harness_core` (the agent harness root PID + core daemon tree supplied by its
///   `HarnessAdapter`). Killed only when zero Tier-1 candidates meet the threshold.
#[must_use]
pub fn choose_victim_tiered(procs: &[ProcInfo], supervisor: i32, harness_core: &[i32]) -> Option<ProcInfo> {
    let protected_pgids: std::collections::HashSet<i32> = procs
        .iter()
        .filter(|p| p.pgid > 1 && (is_tier0(p, supervisor) || harness_core.contains(&p.pid)))
        .map(|p| p.pgid)
        .collect();

    let mut group_rss: std::collections::HashMap<i32, (u64, &ProcInfo)> = std::collections::HashMap::new();
    let mut best_ungrouped: Option<&ProcInfo> = None;

    for p in procs {
        if is_tier0(p, supervisor) || harness_core.contains(&p.pid) {
            continue;
        }
        if p.pgid > 1 && !protected_pgids.contains(&p.pgid) {
            group_rss
                .entry(p.pgid)
                .and_modify(|(sum, lead)| {
                    *sum = sum.saturating_add(p.rss);
                    if p.rss > lead.rss {
                        *lead = p;
                    }
                })
                .or_insert((p.rss, p));
        } else if p.rss >= MIN_VICTIM_RSS && best_ungrouped.is_none_or(|b| p.rss > b.rss) {
            best_ungrouped = Some(p);
        }
    }

    let best_group = group_rss
        .into_values()
        .filter(|(sum, _)| *sum >= MIN_GROUP_VICTIM_RSS)
        .max_by_key(|(sum, lead)| (*sum, lead.rss));

    match (best_group, best_ungrouped) {
        (Some((g_rss, g_lead)), Some(u)) => {
            if g_rss >= u.rss {
                Some(g_lead.clone())
            } else {
                Some(u.clone())
            }
        }
        (Some((_, g_lead)), None) => Some(g_lead.clone()),
        (None, Some(u)) => Some(u.clone()),
        (None, None) => {
            let root = *harness_core.first()?;
            procs.iter().find(|p| p.pid == root).cloned()
        }
    }
}

/// Single-PID wrapper around [`choose_victim_tiered`] for legacy callers and tests.
#[must_use]
pub fn choose_victim(procs: &[ProcInfo], supervisor: i32, claude: Option<i32>) -> Option<ProcInfo> {
    let core: Vec<i32> = claude.into_iter().collect();
    choose_victim_tiered(procs, supervisor, &core)
}

/// `L`: hermit's memory limit, or `MemTotal` when that is smaller.
#[must_use]
pub fn limit(descriptor_bytes: u64, mem: Option<MemInfo>) -> u64 {
    match mem {
        Some(m) if m.total > 0 && m.total < descriptor_bytes => m.total,
        _ => descriptor_bytes,
    }
}

/// Effective limit combining hermit's descriptor, guest `MemTotal`, and host cgroup limit.
#[must_use]
pub fn effective_limit(descriptor_bytes: u64, mem: Option<MemInfo>, host: Option<HostMem>) -> u64 {
    let base = limit(descriptor_bytes, mem);
    match host {
        Some(h) if h.limit > 0 && h.limit < base => h.limit,
        _ => base,
    }
}

/// Effective usage: the higher of guest `/proc/meminfo` and host cgroup (`memory.current + memory.swap.current`).
#[must_use]
pub fn effective_used(mem: Option<MemInfo>, host: Option<HostMem>) -> Option<u64> {
    match (mem.as_ref().map(MemInfo::used), host.map(HostMem::used)) {
        (Some(g), Some(h)) => Some(g.max(h)),
        (Some(g), None) => Some(g),
        (None, Some(h)) => Some(h),
        (None, None) => None,
    }
}

/// A kill the guard made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kill {
    pub victim: ProcInfo,
    /// It was Claude Code's main process (the generation ends; the turn fails `run.oom`).
    pub claude: bool,
    pub used: u64,
    pub limit: u64,
}

/// What the guard needs from the rest of the supervisor.
pub trait GuardHost: Send + Sync + 'static {
    /// Active harness root PID, if a generation runs.
    fn claude_pid(&self) -> Option<i32>;
    /// Full Tier-2 protected core PID list for the active harness (root PID + core daemon children supplied by its
    /// [`crate::harness::HarnessAdapter`]). Defaults to `[claude_pid()]`.
    fn harness_core_pids(&self, _procs: &[ProcInfo]) -> Vec<i32> {
        self.claude_pid().into_iter().collect()
    }
    /// Sends SIGKILL to a single process.
    fn kill(&self, pid: i32);
    /// Sends SIGKILL to a worker process group (`-group`) and the victim PID.
    fn kill_group(&self, pid: i32, group: i32) {
        let _ = group;
        self.kill(pid);
    }
    /// After the kill: report it (activity event; for Claude Code, end the turn with `run.oom`).
    fn killed(&self, kill: &Kill);
}

/// Best-effort synthetic stderr message written to a Tier-1 tool victim right before `SIGKILL` so the agent sees
/// why the command exited with `137` instead of a silent crash. Never blocks (uses `O_NONBLOCK`) and ignores errors.
const TIER1_OOM_NOTE: &[u8] =
    b"\n[sandbox memory guard] tool process group killed (OOM - exceeded sandbox memory limit; retry with lower concurrency)\n";

fn write_oom_stderr_note(proc_root: &Path, pid: i32) {
    #[cfg(unix)]
    {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        let path = proc_root.join(pid.to_string()).join("fd").join("2");
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&path)
        {
            let _ = f.write_all(TIER1_OOM_NOTE);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (proc_root, pid);
    }
}

/// The user-space guard.
#[derive(Debug)]
pub struct Guard {
    proc: Proc,
    descriptor_limit: u64,
    supervisor: i32,
    host_mem_path: Option<PathBuf>,
}

impl Guard {
    #[must_use]
    pub fn new(proc: Proc, descriptor_limit: u64, supervisor: i32) -> Self {
        Self {
            proc,
            descriptor_limit,
            supervisor,
            host_mem_path: None,
        }
    }

    /// Reads host cgroup v2 pressure from `path` in addition to `/proc/meminfo`.
    #[must_use]
    pub fn with_host_mem(mut self, path: impl Into<PathBuf>) -> Self {
        self.host_mem_path = Some(path.into());
        self
    }

    fn read_host_mem(&self) -> Option<HostMem> {
        let path = self.host_mem_path.as_ref()?;
        let meta = std::fs::metadata(path).ok()?;
        let modified = meta.modified().ok()?;
        if SystemTime::now()
            .duration_since(modified)
            .is_ok_and(|age| age > HOST_MEM_MAX_AGE)
        {
            return None;
        }
        let text = std::fs::read_to_string(path).ok()?;
        parse_host_mem(&text)
    }

    /// One decision: `Some(kill)` when usage is at the watermark and a victim was killed, plus the delay before the
    /// next sample.
    pub fn tick(&self, host: &dyn GuardHost) -> (Option<Kill>, Duration) {
        let mem = self.proc.meminfo();
        let host_mem = self.read_host_mem();
        let l = effective_limit(self.descriptor_limit, mem, host_mem);
        let Some(u) = effective_used(mem, host_mem) else {
            return (None, MEM_SAMPLE);
        };
        let high = l.saturating_sub(mem_reserve(l));
        if u >= high {
            let procs = self.proc.processes();
            let harness_core = host.harness_core_pids(&procs);
            if let Some(victim) = choose_victim_tiered(&procs, self.supervisor, &harness_core) {
                let target = choose_kill_target_tiered(&victim, &procs, self.supervisor, &harness_core);
                let reclaimed_rss = match target {
                    KillTarget::Process(_) => victim.rss,
                    KillTarget::Group { pgid, .. } => procs
                        .iter()
                        .filter(|p| p.pgid == pgid && !is_tier0(p, self.supervisor) && !harness_core.contains(&p.pid))
                        .map(|p| p.rss)
                        .sum::<u64>()
                        .max(victim.rss),
                };
                let is_harness = harness_core.contains(&victim.pid);
                if !is_harness {
                    write_oom_stderr_note(&self.proc.root, victim.pid);
                }
                match target {
                    KillTarget::Process(pid) => host.kill(pid),
                    KillTarget::Group { pid, pgid } => host.kill_group(pid, pgid),
                }
                let kill = Kill {
                    claude: is_harness,
                    victim,
                    used: u,
                    limit: l,
                };
                tracing::warn!(
                    pid = kill.victim.pid,
                    pgid = kill.victim.pgid,
                    comm = %kill.victim.comm,
                    rss = kill.victim.rss,
                    reclaimed_rss,
                    used = u,
                    host_used = host_mem.map(HostMem::used),
                    host_swap = host_mem.map(|h| h.swap),
                    limit = l,
                    "memory guard killed"
                );
                host.killed(&kill);
                // If freeing this victim (or its process group) is not enough to drop below the watermark, re-sample
                // quickly instead of sleeping through the cooldown while the host OOMs.
                let next = if u.saturating_sub(reclaimed_rss) >= high {
                    MEM_SAMPLE_FAST
                } else {
                    KILL_COOLDOWN
                };
                return (Some(kill), next);
            }
            tracing::warn!(used = u, limit = l, "memory guard found no victim");
        }
        let fast = u.saturating_mul(100) > l.saturating_mul(MEM_FAST_PERCENT);
        (None, if fast { MEM_SAMPLE_FAST } else { MEM_SAMPLE })
    }

    /// The guard's task. Each tick reads `/proc` on the blocking pool: under memory pressure `/proc` is slow, and the
    /// runtime's two workers must stay free for the activity loop and `:7070`.
    pub async fn run(self, host: Arc<dyn GuardHost>) {
        let me = Arc::new(self);
        loop {
            let (g, h) = (me.clone(), host.clone());
            let wait = tokio::task::spawn_blocking(move || g.tick(h.as_ref()).1)
                .await
                .unwrap_or(MEM_SAMPLE);
            tokio::time::sleep(wait).await;
        }
    }
}

/// Creates the agent's cgroup with `memory.max = limit - 128 MiB` (5.2) under `sys_cgroup` (`/sys/fs/cgroup`), the
/// path to spawn Claude Code into, or `None` (logged once) when the runtime has no writable cgroup.
#[must_use]
pub fn agent_cgroup(sys_cgroup: &Path, limit: u64) -> Option<PathBuf> {
    let max = limit.saturating_sub(mem_reserve(limit)).to_string();
    let attempt = || -> std::io::Result<PathBuf> {
        if sys_cgroup.join("cgroup.controllers").exists() {
            let dir = sys_cgroup.join("agent");
            std::fs::create_dir_all(&dir)?;
            std::fs::write(dir.join("memory.max"), &max)?;
            std::fs::write(dir.join("memory.oom.group"), "0")?;
            Ok(dir)
        } else if sys_cgroup.join("memory").is_dir() {
            let dir = sys_cgroup.join("memory").join("agent");
            std::fs::create_dir_all(&dir)?;
            std::fs::write(dir.join("memory.limit_in_bytes"), &max)?;
            Ok(dir)
        } else {
            Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no cgroup hierarchy"))
        }
    };
    match attempt() {
        Ok(d) => Some(d),
        Err(e) => {
            tracing::info!(error = %e, "agent cgroup not created");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    const MIB: u64 = 1024 * 1024;

    struct FakeProc {
        root: PathBuf,
    }

    impl FakeProc {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("fakeproc-{}", uuid::Uuid::new_v4().simple()));
            std::fs::create_dir_all(&root).unwrap();
            Self { root }
        }
        fn meminfo(&self, total: u64, available: u64) {
            std::fs::write(
                self.root.join("meminfo"),
                format!(
                    "MemTotal:       {} kB\nMemFree:        1 kB\nMemAvailable:   {} kB\n",
                    total / 1024,
                    available / 1024
                ),
            )
            .unwrap();
        }
        fn process(&self, pid: i32, comm: &str, rss: u64) {
            let d = self.root.join(pid.to_string());
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("statm"), format!("100000 {} 10 1 0 5 0\n", rss / page_size())).unwrap();
            std::fs::write(d.join("comm"), format!("{comm}\n")).unwrap();
        }
        fn process_with_parent(&self, pid: i32, parent: i32, group: i32, comm: &str, rss: u64) {
            self.process(pid, comm, rss);
            let d = self.root.join(pid.to_string());
            std::fs::write(
                d.join("stat"),
                format!("{pid} ({comm}) S {parent} {group} {group} 0 -1 0\n"),
            )
            .unwrap();
        }
        fn process_in_group(&self, pid: i32, group: i32, comm: &str, rss: u64) {
            self.process_with_parent(pid, 1, group, comm, rss);
        }
    }

    impl Drop for FakeProc {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[derive(Default)]
    struct Host {
        claude: Option<i32>,
        killed: Mutex<Vec<i32>>,
        killed_groups: Mutex<Vec<(i32, i32)>>,
        reported: Mutex<Vec<Kill>>,
    }

    impl GuardHost for Host {
        fn claude_pid(&self) -> Option<i32> {
            self.claude
        }
        fn kill(&self, pid: i32) {
            self.killed.lock().unwrap().push(pid);
        }
        fn kill_group(&self, pid: i32, group: i32) {
            self.killed_groups.lock().unwrap().push((pid, group));
        }
        fn killed(&self, kill: &Kill) {
            self.reported.lock().unwrap().push(kill.clone());
        }
    }

    fn sandbox(p: &FakeProc) {
        p.process(1, "supervisor-keep", 2 * MIB);
        p.process(40, "supervisor", 30 * MIB);
        p.process(812, "claude", 500 * MIB);
        p.process(900, "bash", 5 * MIB);
        p.process(912, "python3", 384 * MIB);
        p.process(913, "node", 64 * MIB);
    }

    #[test]
    fn the_largest_tool_dies_first() {
        let p = FakeProc::new();
        sandbox(&p);
        p.meminfo(1024 * MIB, 100 * MIB); // U = 924 MiB >= 1024 - 128
        let host = Host {
            claude: Some(812),
            ..Host::default()
        };
        let g = Guard::new(Proc::new(&p.root), 1024 * MIB, 40);
        let (kill, wait) = g.tick(&host);
        let kill = kill.unwrap();
        assert_eq!(
            (kill.victim.pid, kill.victim.comm.as_str(), kill.claude),
            (912, "python3", false)
        );
        assert_eq!(kill.victim.rss, 384 * MIB);
        assert_eq!(wait, KILL_COOLDOWN);
        assert_eq!(*host.killed.lock().unwrap(), vec![912]);
        assert_eq!(host.reported.lock().unwrap().len(), 1);
    }

    #[test]
    fn claude_code_when_no_tool_is_big_enough() {
        let p = FakeProc::new();
        p.process(1, "supervisor-keep", 2 * MIB);
        p.process(40, "supervisor", 30 * MIB);
        p.process(812, "claude", 800 * MIB);
        p.process(900, "bash", 31 * MIB);
        p.meminfo(1024 * MIB, 50 * MIB);
        let host = Host {
            claude: Some(812),
            ..Host::default()
        };
        let (kill, _) = Guard::new(Proc::new(&p.root), 1024 * MIB, 40).tick(&host);
        let kill = kill.unwrap();
        assert_eq!((kill.victim.pid, kill.claude), (812, true));
    }

    #[test]
    fn never_the_keeper_or_the_supervisor() {
        let procs = vec![
            ProcInfo {
                pid: 1,
                ppid: 0,
                pgid: 1,
                comm: "k".into(),
                rss: 900 * MIB,
            },
            ProcInfo {
                pid: 40,
                ppid: 1,
                pgid: 40,
                comm: "s".into(),
                rss: 800 * MIB,
            },
            ProcInfo {
                pid: 41,
                ppid: 40,
                pgid: 40,
                comm: "fusermount3".into(),
                rss: 500 * MIB,
            },
        ];
        assert_eq!(choose_victim(&procs, 40, None), None);
        assert_eq!(choose_victim(&procs, 40, Some(99)), None, "a claude pid that is gone");
    }

    #[test]
    fn below_the_watermark_nothing_dies_and_the_pace_quickens_above_80_percent() {
        let p = FakeProc::new();
        sandbox(&p);
        let host = Host {
            claude: Some(812),
            ..Host::default()
        };
        let g = Guard::new(Proc::new(&p.root), 1024 * MIB, 40);
        p.meminfo(1024 * MIB, 600 * MIB); // 41 %
        assert_eq!(g.tick(&host), (None, MEM_SAMPLE));
        p.meminfo(1024 * MIB, 150 * MIB); // 85 %, below 896 MiB
        assert_eq!(g.tick(&host), (None, MEM_SAMPLE_FAST));
        assert!(host.killed.lock().unwrap().is_empty());
    }

    #[test]
    fn the_limit_is_the_smaller_of_hermits_and_memtotal() {
        let p = FakeProc::new();
        sandbox(&p);
        // hermit says 4 GiB but the sandbox has 1 GiB: L = 1 GiB, so 900 MiB used is over the watermark
        p.meminfo(1024 * MIB, 124 * MIB);
        let host = Host {
            claude: Some(812),
            ..Host::default()
        };
        let (kill, _) = Guard::new(Proc::new(&p.root), 4096 * MIB, 40).tick(&host);
        assert_eq!(kill.unwrap().limit, 1024 * MIB);
        assert_eq!(limit(512 * MIB, None), 512 * MIB);
    }

    #[test]
    fn the_real_proc_parses() {
        let p = Proc::system();
        let m = p.meminfo().unwrap();
        assert!(m.total > 0 && m.available <= m.total);
        let me = std::process::id().cast_signed();
        assert!(p.rss(me).unwrap() > 0);
        assert!(p.processes().iter().any(|x| x.pid == me));
    }

    #[test]
    fn the_agent_cgroup_in_both_hierarchies() {
        let base = std::env::temp_dir().join(format!("cg-{}", uuid::Uuid::new_v4().simple()));
        let v2 = base.join("v2");
        std::fs::create_dir_all(&v2).unwrap();
        std::fs::write(v2.join("cgroup.controllers"), "memory pids\n").unwrap();
        let d = agent_cgroup(&v2, 1024 * MIB).unwrap();
        assert_eq!(
            std::fs::read_to_string(d.join("memory.max")).unwrap(),
            (896 * MIB).to_string()
        );
        assert_eq!(std::fs::read_to_string(d.join("memory.oom.group")).unwrap(), "0");
        let v1 = base.join("v1");
        std::fs::create_dir_all(v1.join("memory")).unwrap();
        let d = agent_cgroup(&v1, 1024 * MIB).unwrap();
        assert!(d.ends_with("memory/agent"));
        assert_eq!(
            std::fs::read_to_string(d.join("memory.limit_in_bytes")).unwrap(),
            (896 * MIB).to_string()
        );
        assert_eq!(agent_cgroup(&base.join("none"), 1024 * MIB), None);
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn large_sandbox_scales_reserve_and_rechecks_fast_on_burst() {
        let p = FakeProc::new();
        p.process(1, "supervisor-keep", 2 * MIB);
        p.process(40, "supervisor", 30 * MIB);
        p.process(812, "claude", 400 * MIB);
        p.process(901, "rustc", 300 * MIB);
        p.process(902, "rustc", 280 * MIB);
        let seven_gib = 7 * 1024 * MIB;
        // 12% of 7 GiB is ~860 MiB: 600 MiB free is already inside the reserve, well before the old 128 MiB mark.
        p.meminfo(seven_gib, 600 * MIB);
        let host = Host {
            claude: Some(812),
            ..Host::default()
        };
        let g = Guard::new(Proc::new(&p.root), seven_gib, 40);
        let (kill, wait) = g.tick(&host);
        let kill = kill.unwrap();
        assert_eq!((kill.victim.pid, kill.claude), (901, false));
        // used (~6568 MiB) - 300 MiB = ~6268 MiB, below ~6308 MiB watermark → normal cooldown
        assert_eq!(wait, KILL_COOLDOWN);

        // When even after killing the biggest victim usage stays over the watermark, re-sample fast instead of
        // sleeping 2 s while sibling build workers blow past the host limit.
        p.meminfo(seven_gib, 200 * MIB);
        let (kill2, wait2) = g.tick(&host);
        assert_eq!(kill2.unwrap().victim.pid, 901);
        assert_eq!(wait2, MEM_SAMPLE_FAST);
    }

    #[test]
    fn parse_stat_pgid_handles_spaces_and_parens_in_comm() {
        assert_eq!(
            parse_stat_pgid("912 (python (3) worker) S 900 905 900 0 -1 0\n"),
            Some(905)
        );
        assert_eq!(parse_stat_pgid("malformed"), None);
    }

    #[test]
    fn host_mem_pressure_triggers_kill_when_guest_meminfo_underreports() {
        let p = FakeProc::new();
        sandbox(&p);
        let seven_gib = 7 * 1024 * MIB;
        // Guest /proc/meminfo looks healthy (only 4 GiB used), but host cgroup + NVMe swap is at 6.5 GiB.
        p.meminfo(seven_gib, 3 * 1024 * MIB);
        let host_mem_file = p.root.join("host-mem");
        let current = 6 * 1024 * MIB;
        let swap = 512 * MIB;
        std::fs::write(&host_mem_file, format!("{current} {swap} {seven_gib} 4\n")).unwrap();

        let host = Host {
            claude: Some(812),
            ..Host::default()
        };
        let g = Guard::new(Proc::new(&p.root), seven_gib, 40).with_host_mem(&host_mem_file);
        let (kill, wait) = g.tick(&host);
        let kill = kill.unwrap();
        assert_eq!(kill.victim.pid, 912);
        assert_eq!(kill.used, current + swap);
        assert_eq!(kill.limit, seven_gib);
        // 6.5 GiB - 384 MiB = 6272 MiB < 6308 MiB watermark → cooldown
        assert_eq!(wait, KILL_COOLDOWN);
    }

    #[test]
    fn worker_process_group_dies_together_without_touching_claude_or_supervisor() {
        let p = FakeProc::new();
        p.process_in_group(1, 1, "supervisor-keep", 2 * MIB);
        p.process_in_group(40, 40, "supervisor", 30 * MIB);
        p.process_in_group(812, 812, "claude", 400 * MIB);
        p.process_in_group(901, 900, "rustc", 300 * MIB);
        p.process_in_group(902, 900, "rustc", 280 * MIB);
        let seven_gib = 7 * 1024 * MIB;
        p.meminfo(seven_gib, 400 * MIB); // U = 6768 MiB, watermark = 6308 MiB; group RSS = 580 MiB drops below it

        let host = Host {
            claude: Some(812),
            ..Host::default()
        };
        let g = Guard::new(Proc::new(&p.root), seven_gib, 40);
        let (kill, wait) = g.tick(&host);
        assert_eq!(kill.unwrap().victim.pid, 901);
        assert_eq!(*host.killed_groups.lock().unwrap(), vec![(901, 900)]);
        assert!(host.killed.lock().unwrap().is_empty());
        assert_eq!(wait, KILL_COOLDOWN);

        // If a worker shares Claude's process group, never kill the group — kill only the worker PID.
        let p2 = FakeProc::new();
        p2.process_in_group(1, 1, "supervisor-keep", 2 * MIB);
        p2.process_in_group(40, 40, "supervisor", 30 * MIB);
        p2.process_in_group(812, 812, "claude", 400 * MIB);
        p2.process_in_group(905, 812, "node", 500 * MIB);
        p2.meminfo(seven_gib, 400 * MIB);
        let host2 = Host {
            claude: Some(812),
            ..Host::default()
        };
        let (kill2, _) = Guard::new(Proc::new(&p2.root), seven_gib, 40).tick(&host2);
        assert_eq!(kill2.unwrap().victim.pid, 905);
        assert_eq!(*host2.killed.lock().unwrap(), vec![905]);
        assert!(host2.killed_groups.lock().unwrap().is_empty());
    }

    #[test]
    fn tiered_memguard_kills_fork_heavy_tool_group_before_multiprocess_harness_daemon() {
        struct AgyHost {
            killed: Mutex<Vec<i32>>,
            killed_groups: Mutex<Vec<(i32, i32)>>,
        }
        impl GuardHost for AgyHost {
            fn claude_pid(&self) -> Option<i32> {
                Some(800)
            }
            fn harness_core_pids(&self, procs: &[ProcInfo]) -> Vec<i32> {
                crate::harness::adapter(crate::harness::Harness::Antigravity).collect_core_pids(800, procs)
            }
            fn kill(&self, pid: i32) {
                self.killed.lock().unwrap().push(pid);
            }
            fn kill_group(&self, pid: i32, group: i32) {
                self.killed_groups.lock().unwrap().push((pid, group));
            }
            fn killed(&self, _kill: &Kill) {}
        }

        let p = FakeProc::new();
        p.process_with_parent(1, 0, 1, "supervisor-keep", 2 * MIB);
        p.process_with_parent(40, 1, 40, "supervisor", 30 * MIB);
        // Multi-process Antigravity harness: wrapper (800) + daemon (801, 450 MiB!)
        p.process_with_parent(800, 40, 800, "agy", 90 * MIB);
        p.process_with_parent(801, 800, 800, "antigravity", 450 * MIB);
        // Fork-heavy cargo tool call: 8 x 30 MiB = 240 MiB total in pgid 950 (each worker < 32 MiB!)
        for i in 0..8 {
            p.process_with_parent(950 + i, 801, 950, "rustc", 30 * MIB);
        }
        let seven_gib = 7 * 1024 * MIB;
        p.meminfo(seven_gib, 400 * MIB);

        let host = AgyHost {
            killed: Mutex::new(Vec::new()),
            killed_groups: Mutex::new(Vec::new()),
        };
        let (kill, _) = Guard::new(Proc::new(&p.root), seven_gib, 40).tick(&host);
        let kill = kill.expect("should kill Tier-1 cargo group");
        assert!(
            !kill.claude,
            "must NOT kill Tier-2 harness while Tier-1 tool group exists"
        );
        assert_eq!(kill.victim.pgid, 950);
        assert_eq!(host.killed_groups.lock().unwrap().len(), 1);
        assert_eq!(host.killed_groups.lock().unwrap()[0].1, 950);
        assert!(host.killed.lock().unwrap().is_empty());

        // With zero Tier-1 tool processes left, Tier-2 kills the harness root PID (800) with run.oom.
        let p2 = FakeProc::new();
        p2.process_with_parent(1, 0, 1, "supervisor-keep", 2 * MIB);
        p2.process_with_parent(40, 1, 40, "supervisor", 30 * MIB);
        p2.process_with_parent(800, 40, 800, "agy", 90 * MIB);
        p2.process_with_parent(801, 800, 800, "antigravity", 600 * MIB);
        p2.meminfo(seven_gib, 400 * MIB);
        let host2 = AgyHost {
            killed: Mutex::new(Vec::new()),
            killed_groups: Mutex::new(Vec::new()),
        };
        let (kill2, _) = Guard::new(Proc::new(&p2.root), seven_gib, 40).tick(&host2);
        let kill2 = kill2.expect("Tier-2 fallback should kill harness");
        assert!(kill2.claude, "Tier-2 kill must trigger run.oom");
        assert_eq!(kill2.victim.pid, 800);
        assert_eq!(*host2.killed.lock().unwrap(), vec![800]);
    }
}
