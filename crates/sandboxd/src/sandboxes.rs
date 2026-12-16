//! Sandboxes on this host: create, delete, list, and both ends of a pre-copy live migration (docs/HOST.md,
//! "Migration"). State per sandbox in /var/lib/sbx/sandboxes/<name>.json (mode 600, the same format as the Node
//! sandboxd wrote), so a restart finds its sandboxes again: they run on in their own cgroups (KillMode=process).
//!
//! Memory: the entries, the per-name operation locks and the migration slots are fixed tables carved from the region
//! at start (sizes from `limits`); a full table is a 503, never growth.
use crate::config::{HostConfig, Spec};
use crate::fixed::{Buf, Str, Zeroed};
use crate::images::{self, Pulls};
use crate::json::{self, Val, W};
use crate::net;
use crate::proc::{self, Io, collect, quiet, run, spawn};
use crate::runsc;
use crate::util::{Error, Log, Res, each_dir_entry, iso, mono_ms, now_ms, read_file, tail_chars};
use crate::{err, path, paths};
use core::fmt::Write as _;
use std::sync::{Condvar, Mutex, MutexGuard};

pub const RUNNING: u8 = 1;
pub const RECEIVING: u8 = 2;

const PORT_MIN: u16 = 7100;
const PORT_MAX: u16 = 7199;
const PORT_COUNT: usize = (PORT_MAX - PORT_MIN + 1) as usize;
/// the restore listens on 127.0.0.1:<port + this>; the relay on <overlay address>:<port>
const RESTORE_PORT_OFFSET: u16 = 1000;
/// The migrate-relay's own limit, seconds (relay.rs: the whole receive, from the relay's start to End delivered).
const RELAY_TIMEOUT_S: u64 = 900;
/// How long a restore may run once the relay delivered End (it loads what the stream already brought; measured
/// 44-46 ms on a small sandbox): past this it is killed and the receive is `failed`, so a restore that hangs (on its
/// gofer, a mount) never keeps a receive listed `receiving` (hermit spec 13.10 step 6 waits while it is).
const RESTORE_AFTER_END_MS: u64 = 300_000;
/// rsync rounds while the sandbox runs, before its memory is copied (stop early once a round copies little)
const SCRATCH_LIVE_ROUNDS: usize = 3;
const SCRATCH_SMALL_BYTES: u64 = 32 << 20;
const SCRATCH_SMALL_FILES: u64 = 2000;

#[derive(Clone, Copy)]
pub struct Entry {
    pub spec: Spec,
    pub state: u8,
    pub created_at: Str<24>,
    /// receiving: the port the restore listens on
    pub port: u16,
    /// the last migration stream's statistics (target side), raw JSON; empty = none
    pub migrated: Str<1024>,
    cpu_at: u64,
    cpu_usec: u64,
    cpu_rate: f64,
    cpu_have: bool,
    /// its cgroup holds a process (`populated 1` in `cgroup.events`, read by the 10 s sampler; hermit spec 13.2
    /// item 6); true until the first sample
    alive: bool,
    /// cumulative `oom_kill` count from the sandbox's cgroup `memory.events` (preserved if the cgroup goes away)
    oom_kills: u64,
    /// a send's checkpoint stopped it here (the final scratch delta and the hand-over follow): listed `alive:false`
    /// from that moment, not after the next sample, so hermit never reads a stopped source as still running it
    stopped: bool,
    /// `runsc pause` suspended it here: its memory and processes stay, and a resume goes on where they stopped
    /// (jarvis4 docs/PLAN-fabric.md). Kept on disk too (`<name>.paused`), so a sandboxd restart reads it again.
    pub paused: bool,
    /// a send of it runs here (from its first scratch round until the entry goes, or the send leaves it running):
    /// listed `sending: true`, so hermit's settle decides nothing on the source while a send may still switch it
    /// (hermit spec 13.10 step 6). Kept on disk too (`<name>.sending`, `sending_file`) for the length of the send.
    sending: bool,
    /// `sending` is an earlier sandboxd's: it stopped mid-send (a crash or a restart; KillMode=process leaves the
    /// checkpoint running), and that send's checkpoint may still stop the source. Listed `sending` until no
    /// checkpoint of it runs (`checkpoint_running`, checked by the 10 s sampler); the send itself can never finish
    /// (its final delta and SBXDONE ran in the sandboxd that is gone), so then the source is kept or, stopped, lost.
    orphan: bool,
}
/// Whether a sandbox of `need` bytes fits beside `used` bytes of sandboxes in `total` less `reserve`; an unknown
/// `total` (0) refuses nothing.
fn memory_fits(total: u64, reserve: u64, used: u64, need: u64) -> bool {
    total == 0 || used.saturating_add(need) <= total.saturating_sub(reserve)
}

/// What a listing says a sandbox is: paused, running, or still receiving.
fn listed_state(e: &Entry) -> &'static str {
    match (e.state == RUNNING, e.paused) {
        (true, true) => "paused",
        (true, false) => "running",
        _ => "receiving",
    }
}

// SAFETY: Entry is only fixed strings, numbers and bools, for which all zeros is a valid value.
unsafe impl Zeroed for Entry {}

#[derive(Clone, Copy)]
pub struct Slot {
    /// the name this slot is locked for or holds an entry of (empty: free)
    name: Str<48>,
    used: bool,
    busy: bool,
    waiters: u32,
    entry: Entry,
}
// SAFETY: Slot is plain data (flags, a counter and an Entry), valid when all zeros.
unsafe impl Zeroed for Slot {}

#[derive(Clone, Copy)]
pub struct Mig {
    name: Str<48>,
    pid: i32,
    /// the migrate-relay child (relay.rs): owns the receive's port, takes the scratch copy and the stream
    relay: i32,
    /// the restore child runs
    active: bool,
    /// a slot thread waits for pid
    assigned: bool,
    done: bool,
    in_use: bool,
    error: Str<200>,
    finished_at: u64,
}
// SAFETY: Mig is only fixed strings, numbers and bools, valid when all zeros.
unsafe impl Zeroed for Mig {}

/// Scratch space an operation may use (a worker's or a background thread's own buffers).
pub struct Scratch<'a> {
    pub big: &'a mut [u8],
    pub small: &'a mut [u8],
}

pub struct Sandboxes {
    pub cfg: &'static HostConfig,
    slots: Mutex<&'static mut [Slot]>,
    cv: Condvar,
    migs: Mutex<&'static mut [Mig]>,
    mcv: Condvar,
    /// In-flight migration/freeze/thaw port reservations (PORT_MIN..=PORT_MAX), so concurrent
    /// `freeze`, `thaw`, and `receive` operations on the same host never collide on the same port.
    ports: Mutex<[bool; PORT_COUNT]>,
    sends: Mutex<usize>,
    pub pulls: Pulls,
    max: usize,
}

/// RAII reservation of a migration/freeze/thaw port in `PORT_MIN..=PORT_MAX`.
struct PortLease<'a> {
    ports: &'a Mutex<[bool; PORT_COUNT]>,
    port: u16,
}

impl Drop for PortLease<'_> {
    fn drop(&mut self) {
        let mut p = self.ports.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        p[usize::from(self.port - PORT_MIN)] = false;
    }
}

/// Reserves the lowest free port in `PORT_MIN..=PORT_MAX` not held by another in-flight lease or an
/// active receive entry in `slots`.
fn reserve_port<'a>(ports: &'a Mutex<[bool; PORT_COUNT]>, slots: &[Slot]) -> Res<PortLease<'a>> {
    let mut reserved = ports.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let port = (PORT_MIN..=PORT_MAX)
        .find(|p| !reserved[usize::from(*p - PORT_MIN)] && !slots.iter().any(|s| s.used && s.entry.port == *p))
        .ok_or_else(|| Error::new(503, "no free migration port"))?;
    reserved[usize::from(port - PORT_MIN)] = true;
    Ok(PortLease { ports, port })
}

/// Holding the operation lock of one sandbox name (KeyedLock in the Node code).
pub struct OpLock<'a> {
    s: &'a Sandboxes,
    idx: usize,
}

impl Drop for OpLock<'_> {
    fn drop(&mut self) {
        let mut t = self.s.table();
        let sl = &mut t[self.idx];
        sl.busy = false;
        if !sl.used && sl.waiters == 0 {
            sl.name.clear();
        }
        self.s.cv.notify_all();
    }
}

fn status_of(out: &str) -> Str<16> {
    let mut st: Str<16> = Str::lossy("unknown");
    if let Ok(Val::Obj(o)) = json::parse(out.as_bytes()) {
        let _ = json::object::<Error>(o, |k, v| {
            if k.is("status") {
                let mut b = [0u8; 16];
                if let Some(s) = v.str().and_then(|s| s.decode(&mut b)) {
                    st = Str::lossy(s);
                }
            }
            Ok(())
        });
    }
    st
}

impl Sandboxes {
    pub fn new(cfg: &'static HostConfig, slots: &'static mut [Slot], migs: &'static mut [Mig]) -> Sandboxes {
        Sandboxes {
            cfg,
            slots: Mutex::new(slots),
            cv: Condvar::new(),
            migs: Mutex::new(migs),
            mcv: Condvar::new(),
            ports: Mutex::new([false; PORT_COUNT]),
            sends: Mutex::new(0),
            pulls: Pulls::new(),
            max: cfg.limits.max_sandboxes,
        }
    }

    /// Slots needed for `limits`: every sandbox, plus a lock for each request and migration in flight.
    pub fn slot_count(l: &crate::config::Limits) -> usize {
        l.max_sandboxes + l.max_connections + l.max_migrations + 4
    }

    fn table(&self) -> MutexGuard<'_, &'static mut [Slot]> {
        self.slots.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    fn migt(&self) -> MutexGuard<'_, &'static mut [Mig]> {
        self.migs.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Serialises operations per sandbox name.
    pub fn lock(&self, name: &str) -> Res<OpLock<'_>> {
        let mut t = self.table();
        let idx = if let Some(i) = t.iter().position(|s| s.name.as_str() == name) {
            i
        } else {
            let i = t
                .iter()
                .position(|s| s.name.is_empty() && !s.used && !s.busy && s.waiters == 0)
                .ok_or_else(|| Error::new(503, "too many operations at once"))?;
            t[i].name = Str::lossy(name);
            i
        };
        let deadline = mono_ms() + 20 * 60_000;
        while t[idx].busy {
            if mono_ms() > deadline {
                return Err(err!(503, "{name} is busy"));
            }
            t[idx].waiters += 1;
            t = self.cv.wait_timeout(t, std::time::Duration::from_secs(5)).map_or_else(|p| p.into_inner().0, |r| r.0);
            t[idx].waiters -= 1;
        }
        t[idx].busy = true;
        Ok(OpLock { s: self, idx })
    }

    /// A copy of the entry (None if not here).
    pub fn get(&self, name: &str) -> Option<Entry> {
        let t = self.table();
        t.iter().find(|s| s.used && s.name.as_str() == name).map(|s| s.entry)
    }

    pub fn count(&self) -> usize {
        self.table().iter().filter(|s| s.used).count()
    }

    fn state_file(name: &str) -> paths::P {
        path!("/var/lib/sbx/sandboxes/{name}.json")
    }

    /// Present while a send of `name` runs (the listing `init` reads takes only `*.json`).
    fn sending_file(name: &str) -> paths::P {
        path!("/var/lib/sbx/sandboxes/{name}.sending")
    }

    /// Present while `name` is paused here (read at `init`; removed with the entry and by a resume).
    fn paused_file(name: &str) -> paths::P {
        path!("/var/lib/sbx/sandboxes/{name}.paused")
    }

    /// Stores the entry (in the table, under the op lock's slot) and its state file.
    fn save(&self, lk: &OpLock, e: &Entry, buf: &mut [u8]) -> Res<()> {
        {
            let mut t = self.table();
            let sl = &mut t[lk.idx];
            let keep = if sl.used {
                (
                    sl.entry.cpu_at,
                    sl.entry.cpu_usec,
                    sl.entry.cpu_rate,
                    sl.entry.cpu_have,
                    sl.entry.alive,
                    sl.entry.oom_kills,
                )
            } else {
                (0, 0, 0.0, false, true, 0)
            };
            sl.entry = *e;
            (
                sl.entry.cpu_at,
                sl.entry.cpu_usec,
                sl.entry.cpu_rate,
                sl.entry.cpu_have,
                sl.entry.alive,
                sl.entry.oom_kills,
            ) = keep;
            sl.used = true;
        }
        let mut b = Buf::new(buf);
        let mut w = W::new(&mut b);
        w.obj().key("spec");
        e.spec.write(&mut w);
        w.kstr("state", listed_state(e)).kstr("createdAt", e.created_at.as_str());
        if e.port != 0 {
            w.ku64("port", u64::from(e.port));
        }
        if !e.migrated.is_empty() {
            w.key("migrated").raw(e.migrated.as_bytes());
        }
        w.end();
        if b.full {
            return Err(Error::new(500, "state too large"));
        }
        let n = b.len;
        crate::util::write_file_atomic(Self::state_file(e.spec.name.as_str()).as_str(), &buf[..n], 0o600)?;
        Ok(())
    }

    fn forget(&self, lk: &OpLock, name: &str) {
        {
            let mut t = self.table();
            t[lk.idx].used = false;
        }
        crate::util::remove_file(Self::state_file(name).as_str());
        crate::util::remove_file(Self::sending_file(name).as_str());
        crate::util::remove_file(Self::paused_file(name).as_str());
    }

    fn parse_state(text: &[u8], sandbox_cidr: &str) -> Res<Entry> {
        let mut spec: Option<Spec> = None;
        let mut state = 0u8;
        let mut created: Str<24> = Str::new();
        let mut port = 0u16;
        let mut migrated: Str<1024> = Str::new();
        let Val::Obj(o) = json::parse(text)? else {
            return Err(Error::new(500, "bad state"));
        };
        json::object::<Error>(o, |k, v| {
            if k.is("spec") {
                if let Val::Obj(so) = v {
                    spec = Some(Spec::parse_obj(so, sandbox_cidr, false)?);
                }
            } else if k.is("state") {
                state = if v.str().is_some_and(|s| s.is("running")) { RUNNING } else { RECEIVING };
            } else if k.is("createdAt") {
                let mut b = [0u8; 64];
                created = Str::lossy(v.str().and_then(|s| s.decode(&mut b)).unwrap_or(""));
            } else if k.is("port") {
                port = v.num().unwrap_or(0.0) as u16;
            } else if k.is("migrated") {
                // keep the raw JSON (an object or null) if it fits
                let raw: &[u8] = match v {
                    Val::Obj(r) => r,
                    Val::Null => b"null",
                    _ => b"",
                };
                if let Ok(s) = core::str::from_utf8(raw) {
                    migrated = Str::from(s).unwrap_or_default();
                }
            }
            Ok(())
        })?;
        let spec = spec.ok_or_else(|| Error::new(500, "state without spec"))?;
        Ok(Entry {
            spec,
            state,
            created_at: created,
            port,
            migrated,
            paused: false,
            cpu_at: 0,
            cpu_usec: 0,
            cpu_rate: 0.0,
            cpu_have: false,
            alive: true,
            oom_kills: 0,
            stopped: false,
            sending: false,
            orphan: false,
        })
    }

    #[allow(clippy::unused_self)] // one of the sandbox table's operations, beside the ones that use it
    pub fn status(&self, name: &str, out: &mut [u8]) -> Str<16> {
        let mut a = [""; 40];
        let Ok(argv) = runsc::argv(&mut a, &["state", name]) else {
            return Str::lossy("unknown");
        };
        match run(argv, out, 10_000) {
            Ok(o) if o.code == 0 => status_of(o.out_str()),
            Ok(_) => Str::lossy("missing"),
            Err(_) => Str::lossy("unknown"),
        }
    }

    /// At start: read state files; drop sandboxes that no longer run (e.g. after a reboot).
    pub fn init(&self, sc: &mut Scratch) -> Res<()> {
        for d in [paths::sandboxes(), paths::bundles(), paths::images(), paths::logs(), paths::ckpt()] {
            crate::util::mkdir(d.as_str(), 0o700)?;
        }
        // names first (the directory listing must not be held while we run commands)
        let mut names: [Str<48>; 256] = [Str::new(); 256];
        let mut n = 0;
        each_dir_entry(paths::sandboxes().as_str(), |f| {
            if let Some(stem) = f.strip_suffix(".json")
                && n < names.len()
                && crate::config::valid_name(stem)
            {
                names[n] = Str::lossy(stem);
                n += 1;
            }
        })?;
        for name in &names[..n] {
            let name = name.as_str();
            let e = match read_file(Self::state_file(name).as_str(), sc.big)
                .map_err(Error::from)
                .and_then(|t| Self::parse_state(t, self.cfg.sandbox_cidr.as_str()))
            {
                Ok(e) => e,
                Err(e) => {
                    Log::error("unreadable state file, removed").s("sandbox", name).s("error", e.msg.as_str()).emit();
                    crate::util::remove_file(Self::state_file(name).as_str());
                    continue;
                }
            };
            let lk = self.lock(name)?;
            let st = self.status(name, sc.small);
            if st.as_str() == "running" {
                let mut e = e;
                // a send the previous sandboxd did not finish: its checkpoint may still stop the source
                if crate::util::exists(Self::sending_file(name).as_str()) {
                    if checkpoint_running(name) {
                        Log::error("a send was cut short by a sandboxd restart; its checkpoint still runs (listed sending until it ends)")
                            .s("sandbox", name)
                            .emit();
                        (e.sending, e.orphan) = (true, true);
                    } else {
                        Log::error("a send was cut short by a sandboxd restart; its checkpoint has ended")
                            .s("sandbox", name)
                            .emit();
                        crate::util::remove_file(Self::sending_file(name).as_str());
                    }
                }
                if e.state == RECEIVING {
                    e.state = RUNNING;
                    e.port = 0;
                    net::route_sandbox(name, e.spec.ip.as_str())?;
                }
                e.paused = crate::util::exists(Self::paused_file(name).as_str());
                if self.count() >= self.max {
                    Log::error("more sandboxes than limits.maxSandboxes; not managing").s("sandbox", name).emit();
                    continue;
                }
                self.save(&lk, &e, sc.big)?;
                configure_memory_cgroup(name, e.spec.memory);
            } else {
                Log::info("sandbox gone while sandboxd was down").s("sandbox", name).s("status", st.as_str()).emit();
                self.cleanup(&lk, name, Some(e.spec.ip.as_str()));
            }
        }
        Ok(())
    }

    /// The /32 route of every running sandbox (to its veth), re-made if something removed it (net::routes_missing).
    pub fn ensure_routes(&self, table: &str) {
        let mut todo: [Option<(Str<48>, Str<16>)>; 64] = [None; 64];
        {
            let t = self.table();
            for (i, sl) in t.iter().filter(|s| s.used && s.entry.state == RUNNING).take(64).enumerate() {
                todo[i] = Some((sl.entry.spec.name, sl.entry.spec.ip));
            }
        }
        for (name, ip) in todo.iter().flatten() {
            let veth = net::veth_of(name.as_str());
            let present = table.lines().any(|l| {
                l.strip_prefix(ip.as_str()).is_some_and(|r| r.starts_with(' '))
                    && l.split_whitespace().nth(2) == Some(veth.as_str())
            });
            if !present {
                Log::info("sandbox route restored").s("sandbox", name.as_str()).emit();
                let _ = net::route_sandbox(name.as_str(), ip.as_str());
            }
        }
    }

    /// Every 10 s: CPU use per sandbox (cores, averaged over the interval) and whether it is alive: its cgroup's
    /// `cgroup.events` says `populated 1` (no runsc call). A sentry the host's memcg OOM-killed leaves the cgroup
    /// empty (or gone while the sandboxes' parent cgroup is there): `alive:false` within 10 s, and hermit ends the
    /// sandbox (`vanished`). An unreadable `cgroup.events` on a host without that parent changes nothing (logged
    /// once): a cgroup layout sandboxd does not know must not read as every sandbox dead. A receive is alive
    /// (hermit judges a migration from both hosts, not from this); a source its send stopped is not.
    pub fn sample_cpu(&self) {
        let now = mono_ms();
        let mut t = self.table();
        for sl in t.iter_mut().filter(|s| s.used) {
            let ev = paths::sbx_cgroup(sl.entry.spec.name.as_str(), "cgroup.events");
            let mut eb = [0u8; 256];
            let populated = match read_file(ev.as_str(), &mut eb) {
                Ok(t) => Some(core::str::from_utf8(t).unwrap_or("").lines().any(|l| l.trim() == "populated 1")),
                // its own cgroup gone under the sandboxes' parent: nothing of it runs any more
                Err(x) if x.kind() == std::io::ErrorKind::NotFound && is_dir(paths::sbx_cgroups().as_str()) => {
                    Some(false)
                }
                // no parent cgroup, or unreadable: this host's layout is not the one sandboxd knows; say nothing
                // about liveness (hermit would end every sandbox as vanished) and log it
                Err(x) => {
                    if !CGROUP_WARNED.swap(true, core::sync::atomic::Ordering::Relaxed) {
                        let mut m: Str<96> = Str::new();
                        let _ = write!(m, "{x}");
                        Log::error("cannot read a sandbox's cgroup.events: liveness not reported")
                            .s("path", ev.as_str())
                            .s("error", m.as_str())
                            .emit();
                    }
                    None
                }
            };
            let was_alive = sl.entry.alive;
            let mev = paths::sbx_cgroup(sl.entry.spec.name.as_str(), "memory.events");
            let mut mb = [0u8; 256];
            if let Ok(t) = read_file(mev.as_str(), &mut mb)
                && let Ok(text) = core::str::from_utf8(t)
            {
                let kills = parse_oom_kills(text);
                if kills > sl.entry.oom_kills {
                    sl.entry.oom_kills = kills;
                }
            }
            if let Some(p) = populated {
                sl.entry.alive = p || sl.entry.state != RUNNING;
            }
            if sl.entry.stopped {
                sl.entry.alive = false;
            }
            if was_alive && !sl.entry.alive && !sl.entry.stopped {
                Log::error("sandbox cgroup no longer populated")
                    .s("sandbox", sl.entry.spec.name.as_str())
                    .n("oomKills", sl.entry.oom_kills)
                    .emit();
            }
            if sl.entry.orphan && !checkpoint_running(sl.entry.spec.name.as_str()) {
                Log::info("the cut-short send's checkpoint ended").s("sandbox", sl.entry.spec.name.as_str()).emit();
                (sl.entry.sending, sl.entry.orphan) = (false, false);
                crate::util::remove_file(Self::sending_file(sl.entry.spec.name.as_str()).as_str());
            }
            let p = paths::sbx_cgroup(sl.entry.spec.name.as_str(), "cpu.stat");
            let mut b = [0u8; 1024];
            let Ok(text) = read_file(p.as_str(), &mut b) else {
                continue;
            };
            let text = core::str::from_utf8(text).unwrap_or("");
            let usec: u64 = text
                .lines()
                .find_map(|l| l.strip_prefix("usage_usec "))
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
            let e = &mut sl.entry;
            e.cpu_rate = if e.cpu_have {
                (usec.saturating_sub(e.cpu_usec)) as f64 / 1000.0 / ((now - e.cpu_at).max(1)) as f64
            } else {
                0.0
            };
            e.cpu_at = now;
            e.cpu_usec = usec;
            e.cpu_have = true;
        }
    }

    /// Watches host cgroup v2 memory usage (`memory.current`, `memory.swap.current`, `memory.events`) for running
    /// sandboxes and publishes a compact status line into each sandbox's `/tmp/.sbx-host-mem` so the in-sandbox
    /// memory guard sees real host cgroup pressure (including gVisor sentry overhead and NVMe swap spill) before the
    /// host kernel OOM-kills the whole sandbox. Runs with zero heap allocations.
    pub fn watch_memory(&self) -> ! {
        #[derive(Clone, Copy)]
        struct Prev {
            used: bool,
            name: Str<48>,
            total: u64,
            high: u64,
        }
        let mut prev = [Prev { used: false, name: Str::new(), total: 0, high: 0 }; 64];
        loop {
            let mut snap: [Option<(Str<48>, u64)>; 64] = [None; 64];
            let mut count = 0usize;
            {
                let t = self.table();
                let active = |s: &&Slot| s.used && s.entry.state == RUNNING && !s.entry.paused && !s.entry.stopped;
                for sl in t.iter().filter(active) {
                    if count == snap.len() {
                        break;
                    }
                    snap[count] = Some((sl.entry.spec.name, sl.entry.spec.memory));
                    count += 1;
                }
            }
            for p in &mut prev {
                if p.used && !snap[..count].iter().flatten().any(|(n, _)| *n == p.name) {
                    p.used = false;
                }
            }
            let mut any_hot = false;
            for (name, limit) in snap[..count].iter().flatten() {
                let cur_p = paths::sbx_cgroup(name.as_str(), "memory.current");
                let Some(cur) = read_cgroup_u64(cur_p.as_str()) else {
                    continue;
                };
                let swap_p = paths::sbx_cgroup(name.as_str(), "memory.swap.current");
                let swap = read_cgroup_u64(swap_p.as_str()).unwrap_or(0);
                let mut eb = [0u8; 256];
                let mev = paths::sbx_cgroup(name.as_str(), "memory.events");
                let high = read_file(mev.as_str(), &mut eb)
                    .ok()
                    .and_then(|b| core::str::from_utf8(b).ok())
                    .map_or(0, parse_high_events);
                let total = cur.saturating_add(swap);
                if total.saturating_mul(100) >= limit.saturating_mul(70) {
                    any_hot = true;
                }
                let prev_idx = prev.iter().position(|p| p.used && p.name == *name);
                let last = prev_idx.map(|i| (prev[i].total, prev[i].high));
                if should_publish_host_mem(last, total, *limit, high) {
                    let line = format_host_mem(cur, swap, *limit, high);
                    let sd = crate::storage::scratch_dir(name.as_str());
                    if write_host_mem_in(sd.as_str(), line.as_bytes()) {
                        if let Some(i) = prev_idx {
                            prev[i].total = total;
                            prev[i].high = high;
                        } else if let Some(slot) = prev.iter_mut().find(|p| !p.used) {
                            *slot = Prev { used: true, name: *name, total, high };
                        }
                    }
                }
            }
            crate::util::sleep_ms(if any_hot { 50 } else { 250 });
        }
    }

    fn write_listed(w: &mut W, e: &Entry, scratch: Option<u64>) {
        let mem = paths::sbx_cgroup(e.spec.name.as_str(), "memory.current");
        let cur: u64 = crate::util::read_small::<32>(mem.as_str()).and_then(|s| s.as_str().parse().ok()).unwrap_or(0);
        w.obj()
            .kstr("name", e.spec.name.as_str())
            .kstr("ip", e.spec.ip.as_str())
            .kstr("state", listed_state(e))
            .kstr("createdAt", e.created_at.as_str())
            .kf64("cpu", e.spec.cpu)
            .ku64("memory", e.spec.memory)
            .kf64("cpuUsage", (e.cpu_rate * 1000.0).round() / 1000.0)
            .ku64("memoryCurrent", cur)
            .key("alive")
            .bool(listed_alive(e));
        if e.sending {
            w.key("sending").bool(true);
        }
        if let Some(u) = scratch.filter(|_| e.state == RUNNING) {
            w.ku64("scratchUsed", u);
        }
        if e.oom_kills > 0 {
            w.ku64("oomKills", e.oom_kills);
        }
        w.end();
    }

    /// The Listed[] array.
    pub fn write_list(&self, w: &mut W) {
        w.arr();
        let t = self.table();
        for sl in t.iter().filter(|s| s.used) {
            Self::write_listed(w, &sl.entry, listed_scratch(&sl.entry));
        }
        w.end_arr();
    }

    pub fn write_one(&self, w: &mut W, name: &str) -> bool {
        let t = self.table();
        match t.iter().find(|s| s.used && s.name.as_str() == name) {
            Some(sl) => {
                Self::write_listed(w, &sl.entry, listed_scratch(&sl.entry));
                true
            }
            None => false,
        }
    }

    fn check_ip(&self, spec: &Spec) -> Res<()> {
        let t = self.table();
        for sl in t.iter().filter(|s| s.used) {
            if sl.entry.spec.name != spec.name && sl.entry.spec.ip == spec.ip {
                return Err(err!(409, "ip {} is used by {}", spec.ip, sl.entry.spec.name));
            }
        }
        Ok(())
    }

    /// Room for one more sandbox of `need` bytes: under `limits.maxSandboxes`, and its memory beside the memory of
    /// every sandbox here (paused ones included) within the host's memory less `reserveMemory` (the slot hermit
    /// counts). A 503 is `busy`: hermit retries the start until an eviction or a release frees the room.
    fn check_capacity(&self, need: u64) -> Res<()> {
        if self.count() >= self.max {
            return Err(err!(503, "this host has limits.maxSandboxes ({}) sandboxes", self.max));
        }
        let used: u64 = self.table().iter().filter(|s| s.used).map(|s| s.entry.spec.memory).sum();
        let (total, _) = crate::api::meminfo();
        if !memory_fits(total, self.cfg.reserve_memory, used, need) {
            return Err(err!(503, "no memory here for {need} bytes beside {used} bytes of sandboxes"));
        }
        Ok(())
    }

    /// Image, netns, nft and bundle for `spec`; returns the bundle directory.
    fn prepare(&self, spec: &Spec, route: bool, sc: &mut Scratch) -> Res<paths::P> {
        let image_ref = if spec.image_ref.is_empty() { None } else { Some(spec.image_ref.as_str()) };
        images::ensure_image(self.cfg, &self.pulls, Some(spec.image.as_str()), image_ref)?;
        // the image config's Env, Entrypoint and Cmd, copied out of the config (read into `big`) into `small`: each
        // item a tag byte (its list), the text, NUL
        let mut used = 0usize;
        let mut overflow = false;
        {
            let small = &mut *sc.small;
            images::image_config(spec.image.as_str(), sc.big, |list, item| {
                if used + item.len() + 2 > small.len() || item.contains('\0') {
                    overflow = true;
                    return;
                }
                small[used] = list as u8;
                small[used + 1..used + 1 + item.len()].copy_from_slice(item.as_bytes());
                small[used + 1 + item.len()] = 0;
                used += item.len() + 2;
            })?;
        }
        if overflow {
            return Err(Error::new(500, "image config is too large (or has a NUL)"));
        }
        let text = core::str::from_utf8(&sc.small[..used]).map_err(|_| Error::new(500, "image config is not UTF-8"))?;
        let items = || text.split('\0').filter(|s| !s.is_empty()).map(|s| (s.as_bytes()[0], &s[1..]));
        let mut env: [&str; 256] = [""; 256];
        let mut n = 0;
        for (_, kv) in items().filter(|(t, kv)| *t == images::ConfigList::Env as u8 && !kv.is_empty()) {
            if n == env.len() {
                return Err(Error::new(500, "image Env has too many entries"));
            }
            env[n] = kv;
            n += 1;
        }
        // the first process: Entrypoint + Cmd (hermit spec 13.2 item 1); the spec has no args of its own
        let mut args: [&str; 64] = [""; 64];
        let mut na = 0;
        for list in [images::ConfigList::Entrypoint, images::ConfigList::Cmd] {
            for (_, a) in items().filter(|(t, _)| *t == list as u8) {
                if na == args.len() {
                    return Err(Error::new(400, "the image's Entrypoint and Cmd have too many arguments"));
                }
                args[na] = a;
                na += 1;
            }
            if na == 0 {
                return Err(Error::new(400, "the image has no Entrypoint (its first process)"));
            }
        }
        let mut a = [""; 40];
        quiet(runsc::argv(&mut a, &["delete", "-force", spec.name.as_str()])?);
        net::add_sandbox_net(self.cfg, spec.name.as_str(), spec.ip.as_str(), route)?;
        let dir = path!("/var/lib/sbx/bundles/{}", spec.name);
        crate::util::mkdir(dir.as_str(), 0o700)?;
        let mut b = Buf::new(sc.big);
        let root = crate::storage::setup(spec)?;
        let scratch = crate::storage::scratch_dir(spec.name.as_str());
        // a sandbox that reaches the internet itself resolves names as its host's sandboxes do (net.rs `RESOLVERS`)
        let resolv = crate::paths::join(crate::paths::run_dir().as_str(), "/resolv.conf");
        let direct = self.cfg.direct_egress && !self.cfg.hub;
        if direct {
            crate::util::write_file_atomic(resolv.as_str(), net::RESOLVERS.as_bytes(), 0o644)?;
        }
        runsc::bundle_spec(
            &mut b,
            spec,
            &env[..n],
            &args[..na],
            root.as_str(),
            scratch.as_str(),
            direct.then_some(resolv.as_str()),
        );
        if b.full {
            return Err(Error::new(500, "bundle too large"));
        }
        let len = b.len;
        crate::util::write_file_atomic(
            crate::paths::join(dir.as_str(), "/config.json").as_str(),
            &sc.big[..len],
            0o600,
        )?;
        Ok(dir)
    }

    fn try_restore_template(&self, spec: &Spec, bundle: &str, sc: &mut Scratch, t0: u64) -> bool {
        let name = spec.name.as_str();
        let img = spec.image.as_str();
        let tpl_dir = path!("/var/lib/sbx/images/{img}/template-ckpt");
        let tpl_meta = path!("/var/lib/sbx/images/{img}/template-meta.json");
        if !std::fs::metadata(tpl_dir.as_str()).is_ok_and(|m| m.is_dir()) {
            return false;
        }
        let direct = self.cfg.direct_egress && !self.cfg.hub;
        let Ok(meta) = read_file(tpl_meta.as_str(), sc.small) else {
            return false;
        };
        if !template_meta_matches(meta, spec, direct) {
            return false;
        }
        let scratch = crate::storage::scratch_dir(name);
        let bind_path = paths::join(scratch.as_str(), "/tmp/.sbx-bind.json");
        let mut b = Buf::new(sc.big);
        write_template_bind_json(&mut b, spec);
        let (full, len) = (b.full, b.len);
        if full || crate::util::write_file_atomic(bind_path.as_str(), &sc.big[..len], 0o600).is_err() {
            return false;
        }
        let Ok(log) = log_file(name, false) else {
            crate::util::remove_file(bind_path.as_str());
            return false;
        };
        let log_offset = log.metadata().map_or(0, |m| m.len());
        use std::os::fd::AsRawFd;
        let mut a = [""; 40];
        let Ok(argv) =
            runsc::argv(&mut a, &["restore", "--image-path", tpl_dir.as_str(), "--bundle", bundle, "--detach", name])
        else {
            crate::util::remove_file(bind_path.as_str());
            return false;
        };
        let Ok(c) = spawn(argv, &[], Io::Null, Io::Fd(log.as_raw_fd()), Io::Fd(log.as_raw_fd())) else {
            crate::util::remove_file(bind_path.as_str());
            return false;
        };
        drop(log);
        let mut none = [0u8; 0];
        let o = collect(&c, &mut none, 60_000);
        if o.code == 0 {
            Log::info("sandbox created from template")
                .s("sandbox", name)
                .s("ip", spec.ip.as_str())
                .n("ms", mono_ms() - t0)
                .emit();
            return true;
        }
        let tail = runsc_log_tail(name, log_offset);
        Log::error("template restore failed; falling back to cold runsc run")
            .s("sandbox", name)
            .n("code", u64::try_from(o.code).unwrap_or(0))
            .s("tail", tail.as_str())
            .emit();
        crate::util::remove_file(bind_path.as_str());
        let mut d = [""; 40];
        if let Ok(del) = runsc::argv(&mut d, &["delete", "-force", name]) {
            quiet(del);
        }
        false
    }

    pub fn create(&self, spec: &Spec, sc: &mut Scratch, w: &mut W) -> Res<()> {
        let name = spec.name.as_str();
        let lk = self.lock(name)?;
        if let Some(cur) = self.get(name) {
            if cur.spec.ip == spec.ip && cur.state == RUNNING {
                self.write_one(w, name);
                return Ok(());
            }
            return Err(err!(409, "{name} exists ({})", if cur.state == RUNNING { "running" } else { "receiving" }));
        }
        self.check_ip(spec)?;
        self.check_capacity(spec.memory)?;
        let t0 = mono_ms();
        let mut from_template = false;
        let r = (|| -> Res<()> {
            let bundle = self.prepare(spec, true, sc)?;
            if self.try_restore_template(spec, bundle.as_str(), sc, t0) {
                from_template = true;
            } else {
                let log = log_file(name, false)?;
                let log_offset = log.metadata().map_or(0, |m| m.len());
                use std::os::fd::AsRawFd;
                let mut a = [""; 40];
                // --detach: runsc returns once the sandbox runs; the sandbox keeps the log file, not a pipe of ours
                let argv = runsc::argv(&mut a, &["run", "--bundle", bundle.as_str(), "--detach", name])?;
                let c = spawn(argv, &[], Io::Null, Io::Fd(log.as_raw_fd()), Io::Fd(log.as_raw_fd()))?;
                drop(log);
                let mut none = [0u8; 0];
                let o = collect(&c, &mut none, 5 * 60_000);
                if o.code != 0 {
                    let tail = runsc_log_tail(name, log_offset);
                    return if tail.is_empty() {
                        Err(err!(500, "runsc run exited {} (no stderr output)", o.code))
                    } else {
                        Err(err!(500, "runsc run exited {}: {}", o.code, tail.as_str()))
                    };
                }
            }
            configure_memory_cgroup(name, spec.memory);
            let e = Entry {
                spec: *spec,
                state: RUNNING,
                created_at: iso(now_ms()),
                port: 0,
                migrated: Str::new(),
                cpu_at: 0,
                cpu_usec: 0,
                cpu_rate: 0.0,
                cpu_have: false,
                alive: true,
                oom_kills: 0,
                stopped: false,
                paused: false,
                sending: false,
                orphan: false,
            };
            self.save(&lk, &e, sc.big)
        })();
        if let Err(e) = r {
            self.cleanup(&lk, name, Some(spec.ip.as_str()));
            return Err(e);
        }
        if !from_template {
            Log::info("sandbox created").s("sandbox", name).s("ip", spec.ip.as_str()).n("ms", mono_ms() - t0).emit();
        }
        self.write_one(w, name);
        Ok(())
    }

    fn cleanup(&self, lk: &OpLock, name: &str, ip: Option<&str>) {
        let mut a = [""; 40];
        if let Ok(argv) = runsc::argv(&mut a, &["kill", name, "KILL"]) {
            let mut o = [0u8; 256];
            let _ = run(argv, &mut o, 10_000);
        }
        let mut a = [""; 40];
        if let Ok(argv) = runsc::argv(&mut a, &["delete", "-force", name]) {
            let mut o = [0u8; 256];
            let _ = run(argv, &mut o, 30_000);
        }
        net::remove_sandbox_net(name, ip);
        quiet(&["rm", "-rf", path!("/var/lib/sbx/bundles/{name}").as_str(), path!("/run/sbx/ckpt/in-{name}").as_str()]);
        // older sandboxes (--overlay2=root:self) kept their upper layer as a file in the image's rootfs
        let _ = each_dir_entry(paths::images().as_str(), |d| {
            crate::util::remove_file(path!("/var/lib/sbx/images/{d}/rootfs/.gvisor.filestore.{name}").as_str());
        });
        crate::storage::teardown(name);
        self.forget(lk, name);
        // the console is served for LOG_KEEP_MS after the sandbox ended: from this mtime
        touch(path!("/var/log/sbx/{name}.log").as_str());
    }

    /// `GET …/log?tail=`: the last `tail` bytes (at most `out.len()`) of the sandbox's console
    /// (/var/log/sbx/<name>.log), into `out`; also for [`LOG_KEEP_MS`] after it ended (hermit spec 13.2 item 10).
    pub fn log_tail(&self, name: &str, tail: usize, out: &mut [u8]) -> Res<usize> {
        use std::io::{Read, Seek, SeekFrom};
        let p = path!("/var/log/sbx/{name}.log");
        let here = self.get(name).is_some() || self.receiving(name);
        let not_here = || err!(404, "{name} has no console here");
        let mut f = std::fs::File::open(p.as_str()).map_err(|_| not_here())?;
        let meta = f.metadata().map_err(|_| not_here())?;
        if !here {
            let age = meta.modified().ok().and_then(|m| std::time::SystemTime::now().duration_since(m).ok());
            if age.is_none_or(|a| a.as_millis() > u128::from(LOG_KEEP_MS)) {
                return Err(not_here());
            }
        }
        let want = tail.min(out.len()) as u64;
        let start = meta.len().saturating_sub(want);
        f.seek(SeekFrom::Start(start)).map_err(|e| crate::util::at(p.as_str(), e))?;
        let mut n = 0usize;
        let want = want as usize;
        while n < want {
            match f.read(&mut out[n..want]) {
                Ok(0) => break,
                Ok(k) => n += k,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(crate::util::at(p.as_str(), e)),
            }
        }
        Ok(n)
    }

    pub fn delete(&self, name: &str) -> Res<()> {
        // a receive in progress: stop its restore first (as the Node code did)
        {
            let m = self.migt();
            if let Some(x) = m.iter().find(|x| x.in_use && x.active && x.name.as_str() == name) {
                proc::kill(x.relay);
                proc::kill(x.pid);
            }
        }
        let lk = self.lock(name)?;
        let ip = self.get(name).map(|e| e.spec.ip);
        self.cleanup(&lk, name, ip.as_ref().map(super::fixed::Str::as_str));
        Log::info("sandbox deleted").s("sandbox", name).emit();
        Ok(())
    }

    fn alloc_port(&self) -> Res<PortLease<'_>> {
        let t = self.table();
        reserve_port(&self.ports, &t)
    }

    /// `POST …/pause` (jarvis4 docs/PLAN-fabric.md): `runsc pause` suspends it here, its memory and processes kept;
    /// a `resume` continues them, a `freeze` then records them off the host. 404 when it is not running here, 409
    /// while a send of it runs.
    pub fn pause(&self, name: &str, sc: &mut Scratch) -> Res<()> {
        let lk = self.lock(name)?;
        let e = match self.get(name) {
            Some(e) if e.state == RUNNING => e,
            _ => return Err(err!(404, "{name} is not running here")),
        };
        if e.paused {
            return Ok(());
        }
        if e.orphan || e.sending {
            return Err(err!(409, "a send of {name} runs here"));
        }
        let mut a = [""; 40];
        let argv = runsc::argv(&mut a, &["pause", name])?;
        let o = run(argv, sc.small, 60_000)?;
        if o.code != 0 {
            return Err(err!(502, "the pause failed: {}", tail_chars(o.err.as_str().trim(), 300)));
        }
        let f = Self::paused_file(name);
        if let Err(x) = crate::util::write_file_atomic(f.as_str(), b"", 0o600) {
            Log::error("pause marker not written").s("sandbox", name).s("error", x.msg.as_str()).emit();
        }
        let mut t = self.table();
        if t[lk.idx].used {
            t[lk.idx].entry.paused = true;
        }
        Log::info("sandbox paused").s("sandbox", name).emit();
        Ok(())
    }

    /// `POST …/resume`: its processes go on where the pause stopped them. 404 when it is not running here, 409 when
    /// it is not paused, or a send of it runs.
    pub fn resume(&self, name: &str, sc: &mut Scratch) -> Res<()> {
        let lk = self.lock(name)?;
        let e = match self.get(name) {
            Some(e) if e.state == RUNNING => e,
            _ => return Err(err!(404, "{name} is not running here")),
        };
        if !e.paused {
            return Err(err!(409, "{name} is not paused"));
        }
        if e.orphan || e.sending {
            return Err(err!(409, "a send of {name} runs here"));
        }
        let mut a = [""; 40];
        let argv = runsc::argv(&mut a, &["resume", name])?;
        let o = run(argv, sc.small, 60_000)?;
        if o.code != 0 {
            return Err(err!(502, "the resume failed: {}", tail_chars(o.err.as_str().trim(), 300)));
        }
        crate::util::remove_file(Self::paused_file(name).as_str());
        let mut t = self.table();
        if t[lk.idx].used {
            t[lk.idx].entry.paused = false;
        }
        Log::info("sandbox resumed").s("sandbox", name).emit();
        Ok(())
    }

    /// `POST …/freeze` (jarvis4 docs/PLAN-fabric.md, "How a frozen image travels"): the sandbox's memory recorded as
    /// a migration would send it (`runsc checkpoint --migrate-to` into `stream-sink | seal | s3-put <object>`),
    /// then, stopped, its scratch file (`tar --sparse | seal | s3-put <object>.scratch`), then the sandbox is
    /// gone from this host. 409 with it still running when the freeze failed before it stopped; 502 when it failed
    /// after (the sandbox is lost; its persistent folders are not).
    pub fn freeze(&self, name: &str, t: &crate::freeze::Transfer, sc: &mut Scratch) -> Res<FreezeStats> {
        let lk = self.lock(name)?;
        let e = match self.get(name) {
            Some(e) if e.state == RUNNING => e,
            _ => return Err(err!(404, "{name} is not running here")),
        };
        if e.orphan || e.sending {
            return Err(err!(409, "a send of {name} runs here"));
        }
        self.set_sending(&lk, true);
        let _sending = Sending { s: self, lk: &lk };
        let t0 = mono_ms();
        let port_lease = self.alloc_port()?;
        let sink_port = port_lease.port + RESTORE_PORT_OFFSET;
        let mut sink_at: Str<32> = Str::new();
        let _ = write!(sink_at, "127.0.0.1:{sink_port}");
        let aws_env = t.aws_env();
        let aws: [&str; 4] = [aws_env[0].as_str(), aws_env[1].as_str(), aws_env[2].as_str(), aws_env[3].as_str()];
        let seal_env = t.seal_env();
        let mem = proc::start_pipeline(&[
            (&["/proc/self/exe", "stream-sink", sink_at.as_str(), RELAY_TIMEOUT], &[]),
            (&["/proc/self/exe", "seal"], &[seal_env.as_str()]),
            (&["/proc/self/exe", "s3-put", t.object.as_str()], &aws),
        ])?;
        let listen_until = mono_ms() + 5_000;
        while !listening(sink_port) {
            if mono_ms() >= listen_until {
                mem.abort();
                return Err(err!(
                    409,
                    "the freeze failed before the sandbox stopped: stream-sink did not start listening on {sink_at}"
                ));
            }
            crate::util::sleep_ms(20);
        }
        let mut a = [""; 40];
        let argv = runsc::argv(
            &mut a,
            &[
                "checkpoint",
                "--migrate-to",
                sink_at.as_str(),
                "--migrate-downtime",
                "300ms",
                "--migrate-max-rounds",
                "3",
                name,
            ],
        )?;
        let o = run(argv, sc.small, 15 * 60_000)?;
        if o.code != 0 {
            let pipe_err = mem.abort_and_report();
            let tail = tail_chars(o.err.as_str().trim(), 220);
            let mut detail: Str<360> = Str::new();
            detail.push_lossy(tail);
            if !pipe_err.is_empty() {
                detail.push_lossy("; pipeline: ");
                detail.push_lossy(tail_chars(pipe_err.as_str(), 120));
            }
            // a paused one (a frozen sandbox's eviction) that is still paused is still here, as a running one is
            if matches!(self.status(name, sc.big).as_str(), "running" | "paused") {
                return Err(err!(
                    409,
                    "the freeze failed before the sandbox stopped; it still runs here: {}",
                    detail.as_str()
                ));
            }
            self.cleanup(&lk, name, Some(e.spec.ip.as_str()));
            return Err(err!(502, "the freeze failed after the sandbox stopped; it is lost: {}", detail.as_str()));
        }
        let memory_ms = mono_ms() - t0;
        let lost = |s: &Self, why: &str| {
            Log::error("sandbox freeze failed").s("sandbox", name).s("error", why).emit();
            s.cleanup(&lk, name, Some(e.spec.ip.as_str()));
            err!(502, "the freeze failed after the sandbox stopped; it is lost: {}", tail_chars(why, 300))
        };
        if let Err(x) = mem.finish(5 * 60_000) {
            return Err(lost(self, x.msg.as_str()));
        }
        drop(port_lease);
        // a checkpoint of a paused sandbox leaves it paused (runsc precopy-20261102.1; a running one it stops): it is
        // recorded, so it goes before its filesystems come off
        if e.paused {
            let mut a = [""; 40];
            quiet(runsc::argv(&mut a, &["delete", "-force", name])?);
        }
        // stopped: its root and scratch filesystems come off, and the scratch file follows the memory
        let t1 = mono_ms();
        let (root, sd, img) =
            (crate::storage::root_dir(name), crate::storage::scratch_dir(name), crate::storage::scratch_img(name));
        quiet(&["umount", root.as_str()]);
        quiet(&["umount", sd.as_str()]);
        let scratch_obj = t.scratch_object();
        let manifest_path = crate::storage::scratch_manifest(name);
        let scratch_env: [&str; 5] =
            [aws_env[0].as_str(), aws_env[1].as_str(), aws_env[2].as_str(), aws_env[3].as_str(), seal_env.as_str()];
        let up = proc::start_pipeline(&[(
            &["/proc/self/exe", "scratch-put", img.as_str(), scratch_obj.as_str(), manifest_path.as_str()],
            &scratch_env,
        )])
        .and_then(|p| p.finish(30 * 60_000));
        if let Err(x) = up {
            return Err(lost(self, x.msg.as_str()));
        }
        let scratch_ms = mono_ms() - t1;
        self.cleanup(&lk, name, Some(e.spec.ip.as_str()));
        let st = FreezeStats { ms: mono_ms() - t0, memory_ms, scratch_ms };
        Log::info("sandbox frozen")
            .s("sandbox", name)
            .n("ms", st.ms)
            .n("memoryMs", memory_ms)
            .n("scratchMs", scratch_ms)
            .emit();
        Ok(st)
    }

    /// `POST …/checkpoint`: non-destructive atomic snapshot of RAM + scratch image to `t` while keeping the sandbox
    /// running. Pauses the container briefly to capture a byte-consistent RAM stream and sparse local copy of its
    /// scratch ext4 image, immediately resumes the container, then uploads the scratch copy in the background.
    pub fn checkpoint(&self, name: &str, t: &crate::freeze::Transfer, sc: &mut Scratch) -> Res<FreezeStats> {
        struct ResumeGuard<'a> {
            name: &'a str,
            armed: bool,
        }
        impl Drop for ResumeGuard<'_> {
            fn drop(&mut self) {
                if self.armed {
                    let mut a = [""; 40];
                    if let Ok(argv) = runsc::argv(&mut a, &["resume", self.name]) {
                        quiet(argv);
                    }
                }
            }
        }
        let lk = self.lock(name)?;
        let e = match self.get(name) {
            Some(e) if e.state == RUNNING && !e.paused => e,
            _ => return Err(err!(404, "{name} is not running here")),
        };
        if e.orphan || e.sending {
            return Err(err!(409, "a send of {name} runs here"));
        }
        self.set_sending(&lk, true);
        let _sending = Sending { s: self, lk: &lk };
        let t0 = mono_ms();
        let port_lease = self.alloc_port()?;
        let sink_port = port_lease.port + RESTORE_PORT_OFFSET;
        let mut sink_at: Str<32> = Str::new();
        let _ = write!(sink_at, "127.0.0.1:{sink_port}");
        let aws_env = t.aws_env();
        let aws: [&str; 4] = [aws_env[0].as_str(), aws_env[1].as_str(), aws_env[2].as_str(), aws_env[3].as_str()];
        let seal_env = t.seal_env();

        let ckpt_dir = path!("/var/lib/sbx/scratch/.ckpt");
        let _ = crate::util::mkdir(ckpt_dir.as_str(), 0o700);
        let img = crate::storage::scratch_img(name);
        let file = img.as_str().rsplit('/').next().unwrap_or("");
        let mut ckpt_img: Str<256> = Str::new();
        let _ = write!(ckpt_img, "{}/{file}", ckpt_dir.as_str());
        crate::util::remove_file(ckpt_img.as_str());

        let mem = proc::start_pipeline(&[
            (&["/proc/self/exe", "stream-sink", sink_at.as_str(), RELAY_TIMEOUT], &[]),
            (&["/proc/self/exe", "seal"], &[seal_env.as_str()]),
            (&["/proc/self/exe", "s3-put", t.object.as_str()], &aws),
        ])?;
        let listen_until = mono_ms() + 5_000;
        while !listening(sink_port) {
            if mono_ms() >= listen_until {
                mem.abort();
                return Err(err!(409, "checkpoint stream-sink did not start listening on {sink_at}"));
            }
            crate::util::sleep_ms(20);
        }

        let mut a = [""; 40];
        let pause_argv = runsc::argv(&mut a, &["pause", name])?;
        let po = run(pause_argv, sc.small, 30_000)?;
        if po.code != 0 {
            mem.abort();
            return Err(err!(409, "checkpoint pause failed: {}", tail_chars(po.err.as_str().trim(), 200)));
        }
        let mut guard = ResumeGuard { name, armed: true };

        // Flush mounted scratch filesystem buffers and take a sparse local copy while RAM is paused.
        let sd = crate::storage::scratch_dir(name);
        quiet(&["sync", "-f", sd.as_str()]);
        let cp = run(&["cp", "--reflink=auto", "--sparse=always", img.as_str(), ckpt_img.as_str()], sc.small, 60_000)?;
        if cp.code != 0 {
            mem.abort();
            crate::util::remove_file(ckpt_img.as_str());
            return Err(err!(409, "checkpoint scratch copy failed: {}", tail_chars(cp.err.as_str().trim(), 200)));
        }

        // Checkpoint the paused sandbox with `--leave-running` so `runsc` does NOT stop/destroy the container.
        let mut b = [""; 40];
        let ckpt_argv = runsc::argv(
            &mut b,
            &[
                "checkpoint",
                "--leave-running",
                "--migrate-to",
                sink_at.as_str(),
                "--migrate-downtime",
                "300ms",
                "--migrate-max-rounds",
                "1",
                name,
            ],
        )?;
        let (co_code, co_err) = {
            let co = run(ckpt_argv, sc.small, 5 * 60_000)?;
            let mut err_buf: Str<256> = Str::new();
            let _ = err_buf.push(tail_chars(co.err.as_str().trim(), 250));
            (co.code, err_buf)
        };

        // Ensure the container is resumed immediately before finishing S3 uploads (`runsc resume` is a no-op if
        // `--leave-running` already resumed it).
        let mut c = [""; 40];
        let resume_argv = runsc::argv(&mut c, &["resume", name])?;
        let ro = run(resume_argv, sc.small, 30_000)?;
        guard.armed = false;

        let resume_failed = ro.code != 0 && !ro.err.as_str().contains("running");
        if co_code != 0 || resume_failed {
            let pipe_err = mem.abort_and_report();
            crate::util::remove_file(ckpt_img.as_str());
            let why = if co_code != 0 { co_err.as_str() } else { tail_chars(ro.err.as_str().trim(), 200) };
            let mut detail: Str<380> = Str::new();
            detail.push_lossy(tail_chars(why, 220));
            if !pipe_err.is_empty() {
                detail.push_lossy("; pipeline: ");
                detail.push_lossy(tail_chars(pipe_err.as_str(), 140));
            }
            return Err(err!(409, "checkpoint failed: {}", detail.as_str()));
        }
        if let Err(x) = mem.finish(5 * 60_000) {
            crate::util::remove_file(ckpt_img.as_str());
            return Err(err!(409, "checkpoint memory upload failed: {}", tail_chars(x.msg.as_str(), 250)));
        }
        drop(port_lease);
        let memory_ms = mono_ms() - t0;

        let t1 = mono_ms();
        let scratch_obj = t.scratch_object();
        let manifest_path = crate::storage::scratch_manifest(name);
        let scratch_env: [&str; 5] =
            [aws_env[0].as_str(), aws_env[1].as_str(), aws_env[2].as_str(), aws_env[3].as_str(), seal_env.as_str()];
        let up = proc::start_pipeline(&[(
            &["/proc/self/exe", "scratch-put", ckpt_img.as_str(), scratch_obj.as_str(), manifest_path.as_str()],
            &scratch_env,
        )])
        .and_then(|p| p.finish(30 * 60_000));
        crate::util::remove_file(ckpt_img.as_str());
        if let Err(x) = up {
            return Err(err!(409, "checkpoint scratch upload failed: {}", tail_chars(x.msg.as_str(), 250)));
        }
        let scratch_ms = mono_ms() - t1;
        let st = FreezeStats { ms: mono_ms() - t0, memory_ms, scratch_ms };
        Log::info("sandbox checkpointed")
            .s("sandbox", name)
            .n("ms", st.ms)
            .n("memoryMs", memory_ms)
            .n("scratchMs", scratch_ms)
            .emit();
        Ok(st)
    }

    /// `POST …/thaw`: a frozen sandbox back, here: its scratch file first (`s3-get <object>.scratch | open | tar -x`), then its network, bundle and storage as for a create, then `runsc restore --migrate-listen` with the
    /// recorded memory replayed into it (`s3-get <object> | open | stream-source`). Nothing is left on a failure.
    pub fn thaw(&self, spec: &Spec, t: &crate::freeze::Transfer, sc: &mut Scratch) -> Res<()> {
        let name = spec.name.as_str();
        let lk = self.lock(name)?;
        if let Some(cur) = self.get(name) {
            if cur.spec.ip == spec.ip && cur.state == RUNNING {
                return Ok(());
            }
            return Err(err!(409, "{name} is already here"));
        }
        self.check_ip(spec)?;
        self.check_capacity(spec.memory)?;
        let t0 = mono_ms();
        let aws_env = t.aws_env();
        let aws: [&str; 4] = [aws_env[0].as_str(), aws_env[1].as_str(), aws_env[2].as_str(), aws_env[3].as_str()];
        let seal_env = t.seal_env();
        let r = (|| -> Res<()> {
            let scratch_root = path!("/var/lib/sbx/scratch");
            crate::util::mkdir(scratch_root.as_str(), 0o700)?;
            let scratch_obj = t.scratch_object();
            let img = crate::storage::scratch_img(name);
            let manifest_path = crate::storage::scratch_manifest(name);
            let scratch_env: [&str; 5] =
                [aws_env[0].as_str(), aws_env[1].as_str(), aws_env[2].as_str(), aws_env[3].as_str(), seal_env.as_str()];
            proc::start_pipeline(&[(
                &["/proc/self/exe", "scratch-get", scratch_obj.as_str(), img.as_str(), manifest_path.as_str()],
                &scratch_env,
            )])?
            .finish(30 * 60_000)
            .map_err(|x| err!(502, "the scratch file did not come back: {}", tail_chars(x.msg.as_str(), 300)))?;
            if std::fs::metadata(crate::storage::scratch_img(name).as_str()).is_err() {
                return Err(err!(502, "the frozen scratch file is not {name}'s"));
            }
            let bundle = self.prepare(spec, true, sc)?;
            let port_lease = self.alloc_port()?;
            let port = port_lease.port + RESTORE_PORT_OFFSET;
            let mut listen: Str<32> = Str::new();
            let _ = write!(listen, "127.0.0.1:{port}");
            let dir = path!("/run/sbx/ckpt/in-{name}");
            quiet(&["rm", "-rf", dir.as_str()]);
            crate::util::mkdir(dir.as_str(), 0o700)?;
            let out = log_file(name, true)?;
            let errf = log_file(name, false)?;
            let err_offset = errf.metadata().map_or(0, |m| m.len());
            let mut a = [""; 40];
            let argv = runsc::argv(
                &mut a,
                &[
                    "restore",
                    "--migrate-listen",
                    listen.as_str(),
                    "--image-path",
                    dir.as_str(),
                    "--background",
                    "--bundle",
                    bundle.as_str(),
                    "--detach",
                    name,
                ],
            )?;
            use std::os::fd::AsRawFd;
            let restore = spawn(argv, &[], Io::Null, Io::Fd(out.as_raw_fd()), Io::Fd(errf.as_raw_fd()))?;
            drop((out, errf));
            let replay = proc::start_pipeline(&[
                (&["/proc/self/exe", "s3-get", t.object.as_str()], &aws),
                (&["/proc/self/exe", "open"], &[seal_env.as_str()]),
                (&["/proc/self/exe", "stream-source", listen.as_str(), RELAY_TIMEOUT], &[]),
            ]);
            let replay = match replay {
                Ok(p) => p,
                Err(x) => {
                    proc::kill(restore.pid);
                    proc::wait(restore.pid, true);
                    return Err(x);
                }
            };
            let replayed = replay.finish(15 * 60_000);
            if replayed.is_err() {
                proc::kill(restore.pid);
            }
            let mut none = [0u8; 0];
            let o = collect(&restore, &mut none, RESTORE_AFTER_END_MS);
            replayed
                .map_err(|x| err!(502, "the frozen memory did not come back: {}", tail_chars(x.msg.as_str(), 300)))?;
            if o.code != 0 {
                let tail = runsc_log_tail(name, err_offset);
                return if tail.is_empty() {
                    Err(err!(502, "runsc restore exited {} (no stderr output)", o.code))
                } else {
                    Err(err!(502, "runsc restore exited {}: {}", o.code, tail.as_str()))
                };
            }
            quiet(&["rm", "-rf", dir.as_str()]);
            configure_memory_cgroup(name, spec.memory);
            let e = Entry {
                spec: *spec,
                state: RUNNING,
                created_at: iso(now_ms()),
                port: 0,
                migrated: Str::new(),
                cpu_at: 0,
                cpu_usec: 0,
                cpu_rate: 0.0,
                cpu_have: false,
                alive: true,
                oom_kills: 0,
                stopped: false,
                paused: false,
                sending: false,
                orphan: false,
            };
            self.save(&lk, &e, sc.big)
        })();
        if let Err(x) = r {
            Log::error("sandbox thaw failed").s("sandbox", name).s("error", x.msg.as_str()).emit();
            self.cleanup(&lk, name, Some(spec.ip.as_str()));
            return Err(x);
        }
        Log::info("sandbox thawed").s("sandbox", name).s("ip", spec.ip.as_str()).n("ms", mono_ms() - t0).emit();
        Ok(())
    }

    /// Target side of a migration: same network (without the /32 route: traffic still goes to the source until the
    /// restore is done), bundle and storage (an empty scratch filesystem and the overlay on the same image), then
    /// `runsc restore --migrate-listen` on 127.0.0.1:<port+1000> and the migrate-relay (relay.rs) on the overlay
    /// address:<port>, which takes the source's scratch copy and passes the pre-copy stream on. Returns the port.
    pub fn receive(&self, spec: &Spec, sc: &mut Scratch) -> Res<(u16, &'static str)> {
        let mut relay_pid = 0;
        let name = spec.name.as_str();
        let lk = self.lock(name)?;
        if self.get(name).is_some() {
            return Err(err!(409, "{name} is already here"));
        }
        self.check_ip(spec)?;
        self.check_capacity(spec.memory)?;
        // a migration slot (a finished one older than 60 s, or any finished one, may be reused)
        let mi = {
            let mut m = self.migt();
            let now = mono_ms();
            let pick = m
                .iter()
                .position(|x| !x.in_use)
                .or_else(|| m.iter().position(|x| x.done && !x.assigned && now - x.finished_at > 60_000))
                .or_else(|| m.iter().position(|x| x.done && !x.assigned));
            let i = pick.ok_or_else(|| Error::new(503, "too many migrations in flight (limits.maxMigrations)"))?;
            m[i] = Mig {
                name: spec.name,
                pid: 0,
                relay: 0,
                active: false,
                assigned: false,
                done: false,
                in_use: true,
                error: Str::new(),
                finished_at: 0,
            };
            i
        };
        let r = (|| -> Res<(u16, i32)> {
            let port_lease = self.alloc_port()?;
            let port = port_lease.port;
            let bundle = self.prepare(spec, false, sc)?;
            let conf = crate::storage::rsyncd_conf(name, self.cfg.host_cidr.as_str(), spec.workspace_local, sc.big)?;
            let dir = path!("/run/sbx/ckpt/in-{name}");
            quiet(&["rm", "-rf", dir.as_str()]);
            crate::util::mkdir(dir.as_str(), 0o700)?;
            let e = Entry {
                spec: *spec,
                state: RECEIVING,
                created_at: iso(now_ms()),
                port,
                migrated: Str::new(),
                cpu_at: 0,
                cpu_usec: 0,
                cpu_rate: 0.0,
                cpu_have: false,
                alive: true,
                oom_kills: 0,
                stopped: false,
                paused: false,
                sending: false,
                orphan: false,
            };
            self.save(&lk, &e, sc.big)?;
            drop(port_lease);
            let out = log_file(name, true)?;
            let err = log_file(name, false)?;
            let mut listen: Str<32> = Str::new();
            let _ = write!(listen, "127.0.0.1:{}", port + RESTORE_PORT_OFFSET);
            let mut relay_at: Str<32> = Str::new();
            let _ = write!(relay_at, "{}:{port}", self.cfg.wg_address);
            let mut a = [""; 40];
            let argv = runsc::argv(
                &mut a,
                &[
                    "restore",
                    "--migrate-listen",
                    listen.as_str(),
                    "--image-path",
                    dir.as_str(),
                    "--background",
                    "--bundle",
                    bundle.as_str(),
                    "--detach",
                    name,
                ],
            )?;
            use std::os::fd::AsRawFd;
            let c = spawn(argv, &[], Io::Null, Io::Fd(out.as_raw_fd()), Io::Fd(err.as_raw_fd()))?;
            let relay = spawn(
                &["/proc/self/exe", "migrate-relay", relay_at.as_str(), listen.as_str(), conf.as_str(), RELAY_TIMEOUT],
                &[],
                Io::Null,
                Io::Fd(err.as_raw_fd()),
                Io::Fd(err.as_raw_fd()),
            );
            match relay {
                Ok(r) => relay_pid = r.pid,
                Err(e) => {
                    proc::kill(c.pid);
                    proc::wait(c.pid, true);
                    return Err(e);
                }
            }
            Ok((port, c.pid))
        })();
        let (port, pid) = match r {
            Ok(x) => x,
            Err(e) => {
                self.migt()[mi].in_use = false;
                self.cleanup(&lk, name, Some(spec.ip.as_str()));
                return Err(e);
            }
        };
        {
            let mut m = self.migt();
            m[mi].pid = pid;
            m[mi].relay = relay_pid;
            m[mi].active = true;
            m[mi].assigned = true;
        }
        self.mcv.notify_all();
        // listening?
        let until = mono_ms() + 30_000;
        while mono_ms() < until {
            if listening(port) && listening(port + RESTORE_PORT_OFFSET) {
                return Ok((port, self.cfg.wg_address.as_str()));
            }
            if !self.migt()[mi].active {
                break;
            }
            crate::util::sleep_ms(50);
        }
        proc::kill(relay_pid);
        proc::kill(pid);
        drop(lk);
        Err(Error::new(500, "the restore did not start listening"))
    }

    /// Slot thread `i`: waits for its restore child, then finishes the receive (route, stats, state) or cleans up.
    pub fn migration_thread(&self, i: usize, sc: &mut Scratch) -> ! {
        loop {
            let (pid, relay, name) = {
                let mut m = self.migt();
                while !m[i].assigned {
                    m = self.mcv.wait(m).unwrap_or_else(std::sync::PoisonError::into_inner);
                }
                (m[i].pid, m[i].relay, m[i].name)
            };
            // the relay ends first: 0 = End delivered (the restore goes on), else the restore can't succeed (it may
            // still wait for a stream that never comes). Both waits are bounded: the relay by its own limit (and
            // killed a minute past it), the restore after End by RESTORE_AFTER_END_MS.
            let rc = if relay > 0 { wait_or_kill(relay, (RELAY_TIMEOUT_S + 60) * 1000).unwrap_or(-1) } else { 0 };
            if rc != 0 {
                proc::kill(pid);
            }
            let restored = wait_or_kill(pid, RESTORE_AFTER_END_MS);
            let timed_out = restored.is_none();
            let code = restored.unwrap_or(-1);
            let code = if rc != 0 && code == 0 { -1 } else { code };
            {
                self.migt()[i].active = false;
            }
            let name = name.as_str();
            let mut error: Str<200> = Str::new();
            match self.lock(name) {
                Ok(lk) => {
                    let e = self.get(name);
                    if code == 0 {
                        if let Some(mut e) = e {
                            let r = net::route_sandbox(name, e.spec.ip.as_str());
                            configure_memory_cgroup(name, e.spec.memory);
                            e.migrated = restore_stats(name, sc.big);
                            e.state = RUNNING;
                            e.port = 0;
                            quiet(&["rm", "-rf", path!("/run/sbx/ckpt/in-{name}").as_str()]);
                            match r.and_then(|()| self.save(&lk, &e, sc.big)) {
                                Ok(()) => Log::info("sandbox received")
                                    .s("sandbox", name)
                                    .j("stats", if e.migrated.is_empty() { b"null" } else { e.migrated.as_bytes() })
                                    .emit(),
                                Err(x) => {
                                    error = Str::lossy(x.msg.as_str());
                                    Log::error("sandbox receive: finishing failed")
                                        .s("sandbox", name)
                                        .s("error", x.msg.as_str())
                                        .emit();
                                }
                            }
                        } else {
                            error = Str::lossy("deleted while receiving");
                        }
                    } else {
                        if timed_out {
                            let _ = write!(error, "the restore did not finish within {RESTORE_AFTER_END_MS} ms of End");
                        } else {
                            let tail = runsc_log_tail(name, 0);
                            if tail.is_empty() {
                                let _ = write!(error, "restore exited {code}");
                            } else {
                                let _ = write!(error, "restore exited {code}: {}", tail.as_str());
                            }
                        }
                        Log::error("sandbox receive failed").s("error", error.as_str()).s("sandbox", name).emit();
                        let ip = e.map(|e| e.spec.ip);
                        self.cleanup(&lk, name, ip.as_ref().map(super::fixed::Str::as_str));
                    }
                }
                Err(x) => error = Str::lossy(x.msg.as_str()),
            }
            {
                let mut m = self.migt();
                m[i].error = error;
                m[i].done = true;
                m[i].assigned = false;
                m[i].finished_at = mono_ms();
            }
            self.mcv.notify_all();
        }
    }

    /// Target: waits (up to wait_ms) for a receive to finish; running = restored and routed here.
    pub fn receive_result(&self, name: &str, wait_ms: u64, w: &mut W) {
        let deadline = mono_ms() + wait_ms;
        let mut err: Option<Str<200>> = None;
        let mut known = false;
        {
            let mut m = self.migt();
            while let Some(i) = m.iter().position(|x| x.in_use && x.name.as_str() == name) {
                known = true;
                if m[i].done {
                    if !m[i].error.is_empty() {
                        err = Some(m[i].error);
                    }
                    break;
                }
                let now = mono_ms();
                if now >= deadline {
                    break;
                }
                m = self
                    .mcv
                    .wait_timeout(m, std::time::Duration::from_millis((deadline - now).min(1000)))
                    .map_or_else(|p| p.into_inner().0, |r| r.0);
            }
        }
        match self.get(name) {
            Some(e) if e.state == RUNNING => {
                w.obj().kstr("state", "running");
                if !e.migrated.is_empty() {
                    w.key("stats").raw(e.migrated.as_bytes());
                }
                w.end();
            }
            Some(_) => {
                w.obj().kstr("state", "receiving").end();
            }
            // asked without a wait about a name with no receive record (hermit spec 13.2 item 11): nothing is known
            None if wait_ms == 0 && !known => {
                w.obj().kstr("state", "none").end();
            }
            None => {
                w.obj()
                    .kstr("state", "failed")
                    .kstr("error", err.as_ref().map_or("not here", super::fixed::Str::as_str))
                    .end();
            }
        }
    }

    /// Source side: copies the sandbox to `to` (host:port of a receive) while it runs, then stops it for the last
    /// dirty pages and its kernel state. 409 = not moved, still running here; 502 = lost after the switch.
    pub fn send(
        &self,
        name: &str,
        to: &str,
        downtime_ms: u64,
        rounds: u64,
        max_downtime_ms: u64,
        sc: &mut Scratch,
    ) -> Res<SendStats> {
        {
            let mut n = self.sends.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if *n >= self.cfg.limits.max_migrations {
                return Err(Error::new(503, "too many migrations in flight (limits.maxMigrations)"));
            }
            *n += 1;
        }
        let r = self.send_locked(name, to, downtime_ms, rounds, max_downtime_ms, sc);
        *self.sends.lock().unwrap_or_else(std::sync::PoisonError::into_inner) -= 1;
        r
    }

    fn send_locked(
        &self,
        name: &str,
        to: &str,
        downtime_ms: u64,
        rounds: u64,
        max_downtime_ms: u64,
        sc: &mut Scratch,
    ) -> Res<SendStats> {
        let lk = self.lock(name)?;
        let e = match self.get(name) {
            Some(e) if e.state == RUNNING => e,
            _ => return Err(err!(404, "{name} is not running here")),
        };
        if e.orphan {
            return Err(err!(409, "an earlier send of {name} still runs its checkpoint here"));
        }
        // listed `sending` from here until the entry goes; a send that leaves it running clears it on the way out
        self.set_sending(&lk, true);
        let _sending = Sending { s: self, lk: &lk };
        let t0 = mono_ms();
        let mut stats = SendStats::default();
        // the scratch filesystem, while the sandbox runs (a failure here leaves it running, untouched)
        for _ in 0..SCRATCH_LIVE_ROUNDS {
            let st = crate::storage::sync_scratch(name, to, false, sc.small).map_err(|x| {
                Log::error("sandbox send: scratch copy failed").s("sandbox", name).s("error", x.msg.as_str()).emit();
                err!(
                    409,
                    "copying the scratch filesystem failed; the sandbox still runs here: {}",
                    tail_chars(x.msg.as_str(), 300)
                )
            })?;
            stats.live_rounds += 1;
            stats.live.files += st.files;
            stats.live.bytes += st.bytes;
            stats.live.deleted += st.deleted;
            stats.live.ms += st.ms;
            let mut ws_small = true;
            if e.spec.workspace_local {
                let wst = crate::storage::sync_workspace(name, to, false, sc.small).map_err(|x| {
                    Log::error("sandbox send: workspace copy failed")
                        .s("sandbox", name)
                        .s("error", x.msg.as_str())
                        .emit();
                    err!(
                        409,
                        "copying the local workspace failed; the sandbox still runs here: {}",
                        tail_chars(x.msg.as_str(), 300)
                    )
                })?;
                stats.live.files += wst.files;
                stats.live.bytes += wst.bytes;
                stats.live.deleted += wst.deleted;
                stats.live.ms += wst.ms;
                ws_small = wst.bytes < SCRATCH_SMALL_BYTES && wst.files < SCRATCH_SMALL_FILES;
            }
            if st.bytes < SCRATCH_SMALL_BYTES && st.files < SCRATCH_SMALL_FILES && ws_small {
                break;
            }
        }
        let (mut d, mut r, mut md): (Str<24>, Str<24>, Str<24>) = (Str::new(), Str::new(), Str::new());
        let _ = write!(d, "{downtime_ms}ms");
        let _ = write!(r, "{rounds}");
        let _ = write!(md, "{max_downtime_ms}ms");
        let mut args: [&str; 10] = [
            "checkpoint",
            "--migrate-to",
            to,
            "--migrate-downtime",
            d.as_str(),
            "--migrate-max-rounds",
            r.as_str(),
            "",
            "",
            "",
        ];
        let mut n = 7;
        // a migration that won't converge is aborted before the sandbox stops (the fork's --migrate-max-downtime)
        if max_downtime_ms > 0 {
            args[7] = "--migrate-max-downtime";
            args[8] = md.as_str();
            n = 9;
        }
        args[n] = name;
        let mut a = [""; 40];
        let argv = runsc::argv(&mut a, &args[..=n])?;
        let o = run(argv, sc.small, 15 * 60_000)?;
        if o.code != 0 {
            let stderr = o.err;
            let st = self.status(name, sc.big);
            let tail = tail_chars(stderr.as_str().trim(), 300);
            Log::error("sandbox send failed").s("error", tail).s("sandbox", name).s("status", st.as_str()).emit();
            if st.as_str() == "running" {
                return Err(err!(409, "migration failed before the switch; the sandbox still runs here: {tail}"));
            }
            notify_relay(to, crate::relay::FAIL);
            self.cleanup(&lk, name, Some(e.spec.ip.as_str()));
            return Err(err!(502, "migration failed after the switch; the sandbox is lost: {tail}"));
        }
        self.mark_stopped(&lk);
        // The sandbox is stopped, its file data written to the host, its stream complete but for End, which the
        // destination's relay holds back. Now the scratch's final delta, while runsc deletes the stopped container:
        // its gofer closes the sandbox's files, so JuiceFS commits what was written to /workspace and ~/.claude
        // (the destination mounts the same volume). Then SBXDONE: the relay passes End on and the restore starts.
        let t1 = mono_ms();
        let mut a = [""; 40];
        let del = runsc::argv(&mut a, &["delete", "-force", name])
            .and_then(|argv| spawn(argv, &[], Io::Null, Io::Null, Io::Null));
        let fin = crate::storage::sync_scratch(name, to, true, sc.small);
        if let Ok(c) = del {
            proc::wait(c.pid, true);
        }
        let mut fin = match fin {
            Ok(f) => f,
            Err(x) => {
                notify_relay(to, crate::relay::FAIL);
                Log::error("sandbox send: final scratch copy failed")
                    .s("sandbox", name)
                    .s("error", x.msg.as_str())
                    .emit();
                self.cleanup(&lk, name, Some(e.spec.ip.as_str()));
                return Err(err!(
                    502,
                    "the final scratch copy failed after the switch; the sandbox is lost: {}",
                    tail_chars(x.msg.as_str(), 300)
                ));
            }
        };
        if e.spec.workspace_local {
            match crate::storage::sync_workspace(name, to, true, sc.small) {
                Ok(wfin) => {
                    fin.files += wfin.files;
                    fin.bytes += wfin.bytes;
                    fin.deleted += wfin.deleted;
                    fin.ms += wfin.ms;
                }
                Err(x) => {
                    notify_relay(to, crate::relay::FAIL);
                    Log::error("sandbox send: final workspace copy failed")
                        .s("sandbox", name)
                        .s("error", x.msg.as_str())
                        .emit();
                    self.cleanup(&lk, name, Some(e.spec.ip.as_str()));
                    return Err(err!(
                        502,
                        "the final workspace copy failed after the switch; the sandbox is lost: {}",
                        tail_chars(x.msg.as_str(), 300)
                    ));
                }
            }
        }
        stats.last = fin;
        if !notify_relay(to, crate::relay::DONE) {
            self.cleanup(&lk, name, Some(e.spec.ip.as_str()));
            return Err(err!(502, "the destination did not take the end of the migration; the sandbox is lost"));
        }
        stats.stopped_ms = mono_ms() - t1;
        self.cleanup(&lk, name, Some(e.spec.ip.as_str()));
        stats.ms = mono_ms() - t0;
        let mut jb = [0u8; 512];
        let mut buf = Buf::new(&mut jb);
        stats.write(&mut W::new(&mut buf));
        let jl = if buf.full { 0 } else { buf.len };
        Log::info("sandbox sent")
            .s("sandbox", name)
            .s("to", to)
            .n("ms", stats.ms)
            .j("stats", if jl == 0 { b"null" } else { &jb[..jl] })
            .emit();
        Ok(stats)
    }

    /// `POST /v1/sandboxes/{name}/workspace/restore`: prepares `/var/lib/sbx/scratch/ws/{name}` on local NVMe and
    /// restores the zstd tar archive from S3 when present (a missing S3 object leaves an empty directory).
    pub fn workspace_restore(name: &str, t: &crate::freeze::WorkspaceTransfer, sc: &mut Scratch) -> Res<(bool, u64)> {
        let t0 = mono_ms();
        crate::util::mkdir(path!("/var/lib/sbx/scratch").as_str(), 0o700)?;
        crate::util::mkdir(path!("/var/lib/sbx/scratch/ws").as_str(), 0o755)?;
        let ws = crate::storage::nvme_workspace_dir(name);
        let existed = std::fs::metadata(ws.as_str()).is_ok();
        crate::util::mkdir(ws.as_str(), 0o755)?;
        if !existed {
            let mut b = [0u8; 512];
            if let Some(c) = crate::fixed::cstr(ws.as_str(), &mut b) {
                // SAFETY: `c` is a NUL-terminated path buffer constructed by `fixed::cstr`.
                unsafe {
                    libc::chown(c.as_ptr(), 1000, 1000);
                }
            }
        }
        let aws_env = t.aws_env();
        let aws: [&str; 4] = [aws_env[0].as_str(), aws_env[1].as_str(), aws_env[2].as_str(), aws_env[3].as_str()];
        let head = proc::run_env(&["/proc/self/exe", "s3-head", t.object.as_str()], &aws, sc.small, 60_000)?;
        if head.code == crate::s3::EXIT_NOT_FOUND {
            return Ok((false, mono_ms() - t0));
        }
        if head.code != 0 {
            return Err(err!(502, "checking workspace archive failed: {}", tail_chars(head.err.as_str().trim(), 300)));
        }
        proc::start_pipeline(&[
            (&["/proc/self/exe", "s3-get", t.object.as_str()], &aws),
            (&["tar", "-I", "zstd -d -T0", "-C", ws.as_str(), "-xf", "-"], &[]),
        ])?
        .finish(30 * 60_000)
        .map_err(|x| err!(502, "workspace restore failed: {}", tail_chars(x.msg.as_str(), 300)))?;
        Ok((true, mono_ms() - t0))
    }

    /// `POST /v1/sandboxes/{name}/workspace/sync`: archives `/var/lib/sbx/scratch/ws/{name}` to S3 (`tar | zstd | s3-put`)
    /// and optionally writes the directory listing manifest to `manifestObject`.
    pub fn workspace_sync(name: &str, t: &crate::freeze::WorkspaceTransfer) -> Res<(u64, u64)> {
        let t0 = mono_ms();
        let ws = crate::storage::nvme_workspace_dir(name);
        if std::fs::metadata(ws.as_str()).is_err() {
            return Err(err!(404, "local workspace for {name} is not here"));
        }
        let aws_env = t.aws_env();
        let aws: [&str; 4] = [aws_env[0].as_str(), aws_env[1].as_str(), aws_env[2].as_str(), aws_env[3].as_str()];
        proc::start_pipeline(&[
            (&["tar", "-C", ws.as_str(), "-cf", "-", "."], &[]),
            (&["zstd", "-T0", "-3", "-q"], &[]),
            (&["/proc/self/exe", "s3-put", t.object.as_str()], &aws),
        ])?
        .finish(30 * 60_000)
        .map_err(|x| err!(502, "workspace archive upload failed: {}", tail_chars(x.msg.as_str(), 300)))?;
        if !t.manifest_object.is_empty() {
            proc::start_pipeline(&[
                (&["/proc/self/exe", "ws-manifest", ws.as_str()], &[]),
                (&["/proc/self/exe", "s3-put", t.manifest_object.as_str()], &aws),
            ])?
            .finish(5 * 60_000)
            .map_err(|x| err!(502, "workspace manifest upload failed: {}", tail_chars(x.msg.as_str(), 300)))?;
        }
        Ok((0, mono_ms() - t0))
    }

    /// `GET /v1/sandboxes/{name}/workspace/entries?path=<rel>`: list entries inside a local NVMe workspace.
    pub fn workspace_entries(name: &str, rel: &str, w: &mut W) -> Res<()> {
        use std::os::unix::fs::MetadataExt as _;
        let target = resolve_ws_path(name, rel, false)?;
        let rd = std::fs::read_dir(target.as_str()).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Error::new(404, "not found")
            } else {
                Error::new(400, "not a directory")
            }
        })?;
        w.obj().key("entries").arr();
        for entry in rd.flatten() {
            let Ok(fname) = entry.file_name().into_string() else { continue };
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else { continue };
            let ft = meta.file_type();
            let (kind, size) = if ft.is_symlink() {
                ("symlink", 0u64)
            } else if ft.is_dir() {
                ("dir", 0u64)
            } else {
                ("file", meta.len())
            };
            let ts = iso(u64::try_from(meta.mtime().max(0)).unwrap_or(0).saturating_mul(1000));
            w.obj().kstr("name", &fname).kstr("kind", kind).ku64("size", size).kstr("modified", ts.as_str()).end();
        }
        w.end_arr().end();
        Ok(())
    }

    /// `GET /v1/sandboxes/{name}/workspace/file?path=<rel>&offset=<u64>&len=<usize>`: read file slice into `out`.
    pub fn workspace_file(name: &str, rel: &str, offset: u64, max_len: usize, out: &mut [u8]) -> Res<usize> {
        use std::io::{Read as _, Seek as _, SeekFrom};
        let target = resolve_ws_path(name, rel, false)?;
        let meta = std::fs::symlink_metadata(target.as_str()).map_err(|_| Error::new(404, "not found"))?;
        if meta.file_type().is_symlink() || meta.is_dir() {
            return Err(Error::new(400, "not a regular file"));
        }
        let mut f = std::fs::File::open(target.as_str()).map_err(|_| Error::new(404, "not found"))?;
        if offset > 0 {
            f.seek(SeekFrom::Start(offset)).map_err(|_| Error::new(400, "bad offset"))?;
        }
        let want = max_len.min(out.len());
        let mut total = 0;
        while total < want {
            match f.read(&mut out[total..want]) {
                Ok(0) => break,
                Ok(n) => total += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => return Err(Error::new(500, "read failed")),
            }
        }
        Ok(total)
    }

    /// `PUT /v1/sandboxes/{name}/workspace/file?path=<rel>`: atomically write a file inside a local NVMe workspace.
    pub fn put_workspace_file(name: &str, rel: &str, data: &[u8]) -> Res<()> {
        let target = resolve_ws_path(name, rel, true)?;
        if let Some(parent) = std::path::Path::new(target.as_str()).parent() {
            std::fs::create_dir_all(parent).map_err(|_| Error::new(500, "mkdir failed"))?;
        }
        crate::util::write_file_atomic(target.as_str(), data, 0o644)
    }

    /// `DELETE /v1/sandboxes/{name}/workspace/file?path=<rel>`: delete a file or directory inside a local NVMe workspace.
    pub fn delete_workspace_file(name: &str, rel: &str) -> Res<()> {
        if rel.is_empty() {
            return Err(Error::new(400, "cannot delete workspace root"));
        }
        let target = resolve_ws_path(name, rel, false)?;
        let meta = std::fs::symlink_metadata(target.as_str()).map_err(|_| Error::new(404, "not found"))?;
        if meta.is_dir() {
            std::fs::remove_dir_all(target.as_str()).map_err(|_| Error::new(500, "remove failed"))
        } else {
            std::fs::remove_file(target.as_str()).map_err(|_| Error::new(500, "remove failed"))
        }
    }

    /// `sending` in the table and on disk: a sandboxd that starts while the marker is there lists the source
    /// `sending` until the checkpoint the earlier one started has ended (`init`, `orphan`).
    fn set_sending(&self, lk: &OpLock, on: bool) {
        let mut name: Str<48> = Str::new();
        {
            let mut t = self.table();
            let sl = &mut t[lk.idx];
            if sl.used {
                sl.entry.sending = on;
                name = sl.entry.spec.name;
            }
        }
        if name.is_empty() {
            return;
        }
        let f = Self::sending_file(name.as_str());
        if on {
            if let Err(e) = crate::util::write_file_atomic(f.as_str(), b"", 0o600) {
                Log::error("send marker not written").s("sandbox", name.as_str()).s("error", e.msg.as_str()).emit();
            }
        } else {
            crate::util::remove_file(f.as_str());
        }
    }

    /// The send's checkpoint returned: the sandbox no longer runs here (listed `alive:false` until its entry goes).
    fn mark_stopped(&self, lk: &OpLock) {
        let mut t = self.table();
        let sl = &mut t[lk.idx];
        if sl.used {
            sl.entry.stopped = true;
            sl.entry.alive = false;
        }
    }

    /// Removes runsc containers that have no state (left by a crash between run and save).
    pub fn sweep(&self, sc: &mut Scratch) {
        let mut a = [""; 40];
        let Ok(argv) = runsc::argv(&mut a, &["list", "-format", "json"]) else {
            return;
        };
        let o = match run(argv, sc.big, 30_000) {
            Ok(o) if o.code == 0 && !o.truncated => o,
            Ok(o) if o.truncated => {
                Log::error("sweep: runsc list output too large").emit();
                return;
            }
            _ => return,
        };
        let mut ids: [Str<48>; 128] = [Str::new(); 128];
        let mut n = 0;
        if let Ok(Val::Arr(arr)) = json::parse(o.out) {
            let _ = json::array::<Error>(arr, |c| {
                if let Val::Obj(co) = c {
                    json::object::<Error>(co, |k, v| {
                        if k.is("id") {
                            let mut b = [0u8; 64];
                            if let Some(id) = v.str().and_then(|s| s.decode(&mut b))
                                && crate::config::valid_name(id)
                                && n < ids.len()
                            {
                                ids[n] = Str::lossy(id);
                                n += 1;
                            }
                        }
                        Ok(())
                    })?;
                }
                Ok(())
            });
        }
        for id in &ids[..n] {
            let id = id.as_str();
            if self.get(id).is_some() || self.receiving(id) {
                continue;
            }
            let Ok(lk) = self.lock(id) else { continue };
            if self.get(id).is_some() || self.receiving(id) {
                continue;
            }
            Log::info("sweeping a container without state").s("sandbox", id).emit();
            self.cleanup(&lk, id, None);
        }
    }

    fn receiving(&self, name: &str) -> bool {
        self.migt().iter().any(|x| x.in_use && !x.done && x.name.as_str() == name)
    }
}

/// What a send did (its answer, additive to the old `{ms}`).
/// What a freeze took, ms: the whole of it, the memory (until the sandbox stopped and its stream was stored) and the
/// scratch file.
#[derive(Clone, Copy, Default)]
pub struct FreezeStats {
    pub ms: u64,
    pub memory_ms: u64,
    pub scratch_ms: u64,
}

impl FreezeStats {
    pub fn write(&self, w: &mut W) {
        w.obj().ku64("ms", self.ms).ku64("memoryMs", self.memory_ms).ku64("scratchMs", self.scratch_ms).end();
    }
}

#[derive(Clone, Copy, Default)]
pub struct SendStats {
    pub ms: u64,
    /// scratch rounds while the sandbox ran, and their sums
    pub live_rounds: u64,
    pub live: crate::storage::SyncStats,
    /// the final scratch delta (sandbox stopped)
    pub last: crate::storage::SyncStats,
    /// from the end of the stream (sandbox stopped) to the destination's ack of SBXDONE: the time the scratch adds to
    /// the pause (final delta, container delete, End to the restore)
    pub stopped_ms: u64,
}

impl SendStats {
    pub fn write(&self, w: &mut W) {
        w.obj().ku64("ms", self.ms).key("scratch").obj();
        w.ku64("liveRounds", self.live_rounds)
            .ku64("liveFiles", self.live.files)
            .ku64("liveBytes", self.live.bytes)
            .ku64("liveMs", self.live.ms)
            .ku64("finalFiles", self.last.files)
            .ku64("finalBytes", self.last.bytes)
            .ku64("finalDeleted", self.last.deleted)
            .ku64("finalMs", self.last.ms)
            .ku64("stoppedMs", self.stopped_ms);
        w.end().end();
    }
}

/// Sends SBXDONE/SBXFAIL to the destination's relay; true when it acknowledged (DONE: End is with the restore).
#[allow(clippy::trivially_copy_pass_by_ref)] // the two 8-byte wire words, passed as the constants they are
fn notify_relay(to: &str, msg: &[u8; 8]) -> bool {
    use std::io::{Read, Write};
    let Ok(addr) = to.parse::<std::net::SocketAddr>() else {
        return false;
    };
    let Ok(mut c) = std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_secs(10)) else {
        return false;
    };
    let _ = c.set_read_timeout(Some(std::time::Duration::from_secs(30)));
    if c.write_all(msg).is_err() {
        return false;
    }
    let mut ok = [0u8; 2];
    c.read_exact(&mut ok).is_ok() && &ok == b"OK"
}

/// How long a sandbox's console is served after it ended.
pub const LOG_KEEP_MS: u64 = 10 * 60_000;

/// Sets a file's times to now (a missing file stays missing).
fn touch(path: &str) {
    let mut b = [0u8; 512];
    if let Some(c) = crate::fixed::cstr(path, &mut b) {
        // SAFETY: `c` is a NUL-terminated path in `b`; a null `times` means now, and utimensat reads nothing else.
        unsafe {
            libc::utimensat(libc::AT_FDCWD, c.as_ptr(), core::ptr::null(), 0);
        }
    }
}

fn log_file(name: &str, restore_out: bool) -> Res<std::fs::File> {
    let p = if restore_out { path!("/var/log/sbx/{name}.restore.out") } else { path!("/var/log/sbx/{name}.log") };
    let mut o = std::fs::OpenOptions::new();
    if restore_out {
        o.write(true).create(true).truncate(true);
    } else {
        o.append(true).create(true);
    }
    o.open(p.as_str()).map_err(|e| crate::util::at(p.as_str(), e))
}

/// Flattens the tail of `runsc`'s stderr into a single concise line (zero heap allocations) so `sandboxd` returns
/// the actual failure cause instead of only a file path that upstream redactors mask.
fn format_runsc_tail(raw: &[u8]) -> Str<380> {
    let text = core::str::from_utf8(raw).unwrap_or_else(|e| {
        // If slicing the last N bytes cut a multi-byte UTF-8 sequence at the front, advance past it.
        let valid_from = if e.valid_up_to() == 0 { e.error_len().unwrap_or(raw.len()) } else { 0 };
        core::str::from_utf8(&raw[valid_from..]).unwrap_or("")
    });
    let mut out: Str<380> = Str::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !out.is_empty() && !out.push(" | ") {
            break;
        }
        out.push_lossy(trimmed);
        if out.len() >= 376 {
            break;
        }
    }
    out
}

/// Reads up to the last 512 bytes written to `path` at or after `since_offset`, returning a single-line summary.
fn read_runsc_log_tail(path: &str, since_offset: u64) -> Str<380> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else {
        return Str::new();
    };
    let len = f.metadata().map_or(0, |m| m.len());
    if len <= since_offset {
        return Str::new();
    }
    let start = len.saturating_sub(512).max(since_offset);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return Str::new();
    }
    let mut buf = [0u8; 512];
    let mut total = 0usize;
    while total < buf.len() {
        match f.read(&mut buf[total..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => total += n,
        }
    }
    format_runsc_tail(&buf[..total])
}

/// Returns the formatted stderr tail written by `runsc` to `/var/log/sbx/{name}.log` since `since_offset`.
fn runsc_log_tail(name: &str, since_offset: u64) -> Str<380> {
    let p = path!("/var/log/sbx/{name}.log");
    read_runsc_log_tail(p.as_str(), since_offset)
}

/// The stream statistics line ({"from"...) the restore printed.
fn restore_stats(name: &str, buf: &mut [u8]) -> Str<1024> {
    let p = path!("/var/log/sbx/{name}.restore.out");
    let Ok(text) = read_file(p.as_str(), buf) else {
        return Str::lossy("null");
    };
    let text = core::str::from_utf8(text).unwrap_or("");
    match text.lines().find(|l| l.starts_with("{\"from\"")) {
        Some(l) if json::parse(l.as_bytes()).is_ok() => Str::from(l).unwrap_or_else(|| Str::lossy("null")),
        _ => Str::lossy("null"),
    }
}

/// A TCP listener on `port` in this network namespace (/proc/net/tcp, state 0A).
pub fn listening(port: u16) -> bool {
    let mut hex: Str<8> = Str::new();
    let _ = write!(hex, ":{port:04X} ");
    for f in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let Ok(file) = std::fs::File::open(f) else { continue };
        use std::io::Read;
        let mut file = file;
        let mut buf = [0u8; 4096];
        let mut carry = 0usize;
        while let Ok(k) = file.read(&mut buf[carry..]) {
            if k == 0 {
                break;
            }
            let end = carry + k;
            let mut start = 0;
            while let Some(nl) = buf[start..end].iter().position(|c| *c == b'\n') {
                let line = core::str::from_utf8(&buf[start..start + nl]).unwrap_or("");
                // "  sl  local_address rem_address   st ..."
                let mut cols = line.split_whitespace();
                let local = cols.nth(1).unwrap_or("");
                let st = cols.nth(1).unwrap_or("");
                if st == "0A" && local.ends_with(&hex.as_str()[..5]) {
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
    }
    false
}

/// The first unreadable `cgroup.events` is logged (once per run).
static CGROUP_WARNED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

fn is_dir(p: &str) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.is_dir())
}

/// The relay's limit as its argument.
const RELAY_TIMEOUT: &str = "900";
const _: () = assert!(RELAY_TIMEOUT_S == 900, "RELAY_TIMEOUT is RELAY_TIMEOUT_S");

/// Waits up to `ms` for child `pid`; past that it is killed (and reaped) and the answer is None.
fn wait_or_kill(pid: i32, ms: u64) -> Option<i32> {
    let until = mono_ms() + ms;
    loop {
        if let Some(c) = proc::wait(pid, false) {
            return Some(c);
        }
        if mono_ms() >= until {
            proc::kill(pid);
            proc::wait(pid, true);
            return None;
        }
        crate::util::sleep_ms(50);
    }
}

/// Clears `sending` when a send returns with the entry still here (it left the sandbox running: 409).
struct Sending<'a, 'b> {
    s: &'a Sandboxes,
    lk: &'b OpLock<'a>,
}

impl Drop for Sending<'_, '_> {
    fn drop(&mut self) {
        self.s.set_sending(self.lk, false);
    }
}

/// Whether a `runsc checkpoint --migrate-to … <name>` (a send's checkpoint) runs on this host: /proc is scanned (a
/// restarted sandboxd has no handle on the one an earlier sandboxd started).
fn checkpoint_running(name: &str) -> bool {
    let mut found = false;
    let _ = crate::util::each_dir_entry("/proc", |pid| {
        if found || pid.is_empty() || !pid.bytes().all(|c| c.is_ascii_digit()) {
            return;
        }
        let mut p: Str<32> = Str::new();
        let _ = write!(p, "/proc/{pid}/cmdline");
        let mut b = [0u8; 4096];
        if let Ok(c) = read_file(p.as_str(), &mut b) {
            found = is_checkpoint_of(c, name);
        }
    });
    found
}

/// A process's `/proc/<pid>/cmdline` (NUL-separated) is a send's checkpoint of `name`: `checkpoint`, `--migrate-to`
/// and `name` last (runsc::argv puts runsc's own flags first).
fn is_checkpoint_of(cmdline: &[u8], name: &str) -> bool {
    let c = cmdline.strip_suffix(b"\0").unwrap_or(cmdline);
    let mut args = c.split(|b| *b == 0);
    let (mut ck, mut to, mut last) = (false, false, &b""[..]);
    for a in args.by_ref() {
        ck |= a == b"checkpoint";
        to |= a == b"--migrate-to";
        last = a;
    }
    ck && to && last == name.as_bytes()
}

/// A running sandbox's scratch figure read now (one statvfs), so a listing's `scratchUsed` is as of the listing, not
/// of the last 10 s sample (hermit 13.10 `movable` bounds the final delta's checksum by it).
fn listed_scratch(e: &Entry) -> Option<u64> {
    if e.state == RUNNING { scratch_used(e.spec.name.as_str()) } else { None }
}

/// Bytes in use on a sandbox's scratch filesystem (its loop-mounted ext4), or None when it is not mounted (the
/// directory is then on its parent's filesystem) or statvfs fails.
fn scratch_used(name: &str) -> Option<u64> {
    let vfs = |p: &str| -> Option<libc::statvfs> {
        let mut b = [0u8; 256];
        let c = crate::fixed::cstr(p, &mut b)?;
        // SAFETY: `c` is NUL-terminated and `st` is a valid out-parameter of statvfs.
        unsafe {
            let mut st: libc::statvfs = core::mem::zeroed();
            (libc::statvfs(c.as_ptr(), &raw mut st) == 0).then_some(st)
        }
    };
    let sd = crate::storage::scratch_dir(name);
    let st = vfs(sd.as_str())?;
    let parent = vfs(path!("/var/lib/sbx/scratch").as_str())?;
    if st.f_fsid == parent.f_fsid {
        return None;
    }
    Some(st.f_blocks.saturating_sub(st.f_bfree).saturating_mul(st.f_frsize))
}

/// Parses `oom_kill <N>` from a cgroup v2 `memory.events` file.
fn parse_oom_kills(text: &str) -> u64 {
    text.lines().find_map(|l| l.strip_prefix("oom_kill ")).and_then(|v| v.trim().parse().ok()).unwrap_or(0)
}

/// Parses `high <N>` from a cgroup v2 `memory.events` file.
fn parse_high_events(text: &str) -> u64 {
    text.lines().find_map(|l| l.strip_prefix("high ")).and_then(|v| v.trim().parse().ok()).unwrap_or(0)
}

/// Host cgroup v2 soft throttle (`memory.high`) and NVMe swap cushion (`memory.swap.max`) for a sandbox of `limit`
/// bytes: `memory.high` at 85% slows runaway allocators before they hit `memory.max`, while a bounded swap cushion
/// (up to 2 GiB, capped at half of `limit`) absorbs bursts long enough for the in-sandbox guard to kill the runaway
/// process group instead of the host kernel OOM-killing the whole gVisor sentry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MemoryPolicy {
    high: u64,
    swap_max: u64,
}

fn sandbox_memory_policy(limit: u64) -> MemoryPolicy {
    let mut high = limit.saturating_mul(85) / 100;
    if limit > (128 << 20) {
        high = high.min(limit.saturating_sub(64 << 20));
    }
    let swap_max = (limit / 2).min(2 << 30);
    MemoryPolicy { high, swap_max }
}

fn read_cgroup_u64(path: &str) -> Option<u64> {
    crate::util::read_small::<32>(path)?.as_str().parse().ok()
}

fn write_cgroup_u64(path: &str, value: u64) {
    let mut pb = [0u8; 320];
    let Some(cpath) = crate::fixed::cstr(path, &mut pb) else { return };
    let mut v: Str<32> = Str::new();
    if writeln!(v, "{value}").is_err() {
        return;
    }
    // SAFETY: `cpath` is a NUL-terminated path in `pb` and `v` is a valid byte slice for the write call.
    unsafe {
        let fd = libc::open(cpath.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
        if fd >= 0 {
            let _ = libc::write(fd, v.as_bytes().as_ptr().cast(), v.len());
            libc::close(fd);
        }
    }
}

/// Applies `memory.high` and `memory.swap.max` to a running sandbox's cgroup (best-effort: silently skipped on hosts
/// without cgroup v2 or swap accounting).
fn configure_memory_cgroup(name: &str, limit: u64) {
    if limit == 0 {
        return;
    }
    let policy = sandbox_memory_policy(limit);
    write_cgroup_u64(paths::sbx_cgroup(name, "memory.high").as_str(), policy.high);
    write_cgroup_u64(paths::sbx_cgroup(name, "memory.swap.max").as_str(), policy.swap_max);
}

fn format_host_mem(current: u64, swap: u64, limit: u64, high_events: u64) -> Str<96> {
    let mut s = Str::new();
    let _ = writeln!(s, "{current} {swap} {limit} {high_events}");
    s
}

/// Whether the host pressure file should be rewritten: always on the first sample or any new `memory.high` throttle
/// event; every 1 MiB change once at/above 70% of the limit; every 16 MiB change when cool.
fn should_publish_host_mem(prev: Option<(u64, u64)>, total: u64, limit: u64, high_events: u64) -> bool {
    let Some((prev_total, prev_high)) = prev else {
        return true;
    };
    if high_events != prev_high {
        return true;
    }
    let step = if total.saturating_mul(100) >= limit.saturating_mul(70) { 1 << 20 } else { 16 << 20 };
    total.abs_diff(prev_total) >= step
}

/// Atomically writes `data` to `<scratch_dir>/tmp/.sbx-host-mem` without following symlinks on any component inside
/// the sandbox's writable scratch directory (`O_NOFOLLOW`), using zero heap allocations.
fn write_host_mem_in(scratch_dir: &str, data: &[u8]) -> bool {
    let mut pb = [0u8; 320];
    let Some(csd) = crate::fixed::cstr(scratch_dir, &mut pb) else { return false };
    // SAFETY: `csd` is NUL-terminated in `pb`, C-string literals are NUL-terminated, and `data` is valid for `len`.
    unsafe {
        let sd_fd = libc::open(csd.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC);
        if sd_fd < 0 {
            return false;
        }
        let tmp_fd = libc::openat(
            sd_fd,
            c"tmp".as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        );
        libc::close(sd_fd);
        if tmp_fd < 0 {
            return false;
        }
        let f_fd = libc::openat(
            tmp_fd,
            c".sbx-host-mem.tmp".as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o644 as libc::c_uint,
        );
        if f_fd < 0 {
            libc::close(tmp_fd);
            return false;
        }
        let written = libc::write(f_fd, data.as_ptr().cast(), data.len());
        libc::close(f_fd);
        let ok = written == data.len() as isize
            && libc::renameat(tmp_fd, c".sbx-host-mem.tmp".as_ptr(), tmp_fd, c".sbx-host-mem".as_ptr()) == 0;
        libc::close(tmp_fd);
        ok
    }
}

/// Validates a relative path inside a sandbox's local NVMe workspace: rejects leading `/`, `..`, `.`, empty segments,
/// and NUL bytes.
fn validate_rel_path(rel: &str) -> Res<&str> {
    let trimmed = rel.trim_start_matches('/').trim_end_matches('/');
    if trimmed.contains('\0') {
        return Err(Error::new(400, "bad workspace path"));
    }
    if trimmed.is_empty() {
        return Ok("");
    }
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(Error::new(400, "bad workspace path"));
        }
    }
    Ok(trimmed)
}

/// Resolves a relative path safely inside `/var/lib/sbx/scratch/ws/<name>`, rejecting any symlink escape outside the
/// workspace root.
fn resolve_ws_path(name: &str, rel: &str, allow_missing_leaf: bool) -> Res<Str<512>> {
    let clean = validate_rel_path(rel)?;
    let root = crate::storage::nvme_workspace_dir(name);
    let canon_root = std::fs::canonicalize(root.as_str()).map_err(|_| Error::new(404, "local workspace not found"))?;
    if clean.is_empty() {
        return Str::from(canon_root.to_str().unwrap_or("")).ok_or_else(|| Error::new(500, "path too long"));
    }
    let full = canon_root.join(clean);
    if allow_missing_leaf {
        // Walk up to the deepest existing ancestor and verify it stays strictly inside `canon_root`.
        let mut cur = full.as_path();
        while !cur.exists() {
            cur = cur.parent().ok_or_else(|| Error::new(400, "bad workspace path"))?;
        }
        let canon_anc = std::fs::canonicalize(cur).map_err(|_| Error::new(400, "bad workspace path"))?;
        if !canon_anc.starts_with(&canon_root) {
            return Err(Error::new(403, "path escapes workspace"));
        }
        return Str::from(full.to_str().unwrap_or("")).ok_or_else(|| Error::new(500, "path too long"));
    }
    let canon_target = std::fs::canonicalize(&full).map_err(|_| Error::new(404, "not found"))?;
    if !canon_target.starts_with(&canon_root) {
        return Err(Error::new(403, "path escapes workspace"));
    }
    Str::from(canon_target.to_str().unwrap_or("")).ok_or_else(|| Error::new(500, "path too long"))
}

/// Checks whether a pre-baked template checkpoint's `template-meta.json` matches the mount topology,
/// egress mode, and CPU feature mask of `spec`. Any mismatch safely falls back to cold `runsc run`.
fn template_meta_matches(meta: &[u8], spec: &Spec, direct_egress: bool) -> bool {
    if spec.mounts().next().is_some() {
        return false;
    }
    let Ok(Val::Obj(o)) = json::parse(meta) else {
        return false;
    };
    let mut tpl_direct: Option<bool> = None;
    let mut tpl_ws: Option<bool> = None;
    let mut tpl_drive: Option<bool> = None;
    let mut tpl_cpu: Option<Str<512>> = None;
    let mut tmp = [0u8; 512];
    if json::object::<Error>(o, |k, v| {
        if k.is("directEgress") {
            if let Val::Bool(b) = v {
                tpl_direct = Some(b);
            }
        } else if k.is("workspace") {
            if let Val::Bool(b) = v {
                tpl_ws = Some(b);
            }
        } else if k.is("drive") {
            if let Val::Bool(b) = v {
                tpl_drive = Some(b);
            }
        } else if k.is("cpuFeatures")
            && let Val::Str(s) = v
            && let Some(decoded) = s.decode(&mut tmp)
        {
            tpl_cpu = Str::from(decoded);
        }
        Ok(())
    })
    .is_err()
    {
        return false;
    }
    let want_ws = spec.workspace_local || !spec.workspace.is_empty();
    let want_drive = !spec.drive.is_empty();
    tpl_direct == Some(direct_egress)
        && tpl_ws == Some(want_ws)
        && tpl_drive == Some(want_drive)
        && tpl_cpu.as_ref().is_some_and(|c| c.as_str() == spec.cpu_features.as_str())
}

/// Serializes the per-sandbox bind payload written to `/tmp/.sbx-bind.json` before `runsc restore`.
fn write_template_bind_json(b: &mut Buf, spec: &Spec) {
    let mut w = W::new(b);
    w.obj().kstr("ip", spec.ip.as_str()).key("env").obj();
    for (k, v) in spec.env_pairs() {
        w.kstr(k, v);
    }
    w.end().end();
}

/// What a list says of `alive`: a receive is alive (hermit judges a migration from both hosts); a running sandbox
/// while its cgroup holds a process and no send has stopped it.
fn listed_alive(e: &Entry) -> bool {
    !e.stopped && (e.alive || e.state != RUNNING)
}

#[cfg(test)]
mod tests {
    #[test]
    fn workspace_rel_path_rejects_traversal() {
        assert_eq!(super::validate_rel_path("").ok(), Some(""));
        assert_eq!(super::validate_rel_path("src/main.rs").ok(), Some("src/main.rs"));
        assert_eq!(super::validate_rel_path("/src/main.rs/").ok(), Some("src/main.rs"));
        for bad in ["..", "../etc/passwd", "a/../b", "a/./b", "a//b", "foo\0bar"] {
            assert!(super::validate_rel_path(bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn a_sandbox_fits_only_beside_what_the_host_holds() {
        const G: u64 = 1 << 30;
        // a 16 GiB host less 1.5 GiB: four 3.5 GiB sandboxes fit, a fifth does not (a paused one holds its memory)
        assert!(super::memory_fits(16 * G, 3 * G / 2, 7 * G, 7 * G / 2));
        assert!(super::memory_fits(16 * G, 3 * G / 2, 21 * G / 2, 7 * G / 2));
        assert!(!super::memory_fits(16 * G, 3 * G / 2, 14 * G, 7 * G / 2));
        assert!(super::memory_fits(0, 3 * G / 2, 99 * G, G), "an unknown total refuses nothing");
    }

    use super::*;

    #[test]
    fn a_source_stopped_by_its_send_is_not_alive() {
        let st = br#"{"spec":{"name":"sbx-alive1","ip":"10.98.250.22","image":"a18f79b442fee2d4bae0fc5da3b2d892f015af58446c3c4363863991b8d76eb5","env":{},"cpu":1,"memory":536870912},"state":"running","createdAt":"2026-11-02T02:13:58.974Z"}"#;
        let mut e = Sandboxes::parse_state(st, "10.98.0.0/16").ok().unwrap();
        assert_eq!((e.state, e.alive, e.stopped), (RUNNING, true, false));
        assert!(listed_alive(&e));
        // the checkpoint returned: alive:false at once, whatever the last sample said
        e.stopped = true;
        assert!(!listed_alive(&e));
        e.alive = false;
        e.stopped = false;
        assert!(!listed_alive(&e), "an empty cgroup");
        e.state = RECEIVING;
        assert!(listed_alive(&e), "a receive is alive");
    }

    /// A source while its send runs lists `sending: true` and its scratch in use, as sandboxd-api reads them; neither
    /// is listed when not set (a receive has no scratch figure).
    #[test]
    fn a_source_lists_its_send_and_scratch() {
        let st = br#"{"spec":{"name":"sbx-send1","ip":"10.98.250.23","image":"a18f79b442fee2d4bae0fc5da3b2d892f015af58446c3c4363863991b8d76eb5","env":{},"cpu":1,"memory":536870912},"state":"running","createdAt":"2026-11-02T02:13:58.974Z"}"#;
        let mut e = Sandboxes::parse_state(st, "10.98.0.0/16").ok().unwrap();
        let mut scratch = None;
        let listed = |e: &Entry, scratch: Option<u64>| -> sandboxd_api::Listed {
            let mut out = [0u8; 1024];
            let mut b = Buf::new(&mut out);
            Sandboxes::write_listed(&mut W::new(&mut b), e, scratch);
            assert!(!b.full);
            let n = b.len;
            serde_json::from_slice(&out[..n]).unwrap()
        };
        let l = listed(&e, scratch);
        assert_eq!((l.sending, l.scratch_used, l.alive), (false, None, Some(true)));
        (e.sending, scratch) = (true, Some(4_800 << 20));
        let l = listed(&e, scratch);
        assert_eq!((l.sending, l.scratch_used, l.alive), (true, Some(4_800 << 20), Some(true)));
        e.stopped = true;
        let l = listed(&e, scratch);
        assert_eq!((l.sending, l.alive), (true, Some(false)), "stopped by its checkpoint, the send still runs");
        e.state = RECEIVING;
        assert_eq!(listed(&e, scratch).scratch_used, None);
    }

    #[test]
    fn oom_kills_parsed_and_listed_only_when_nonzero() {
        assert_eq!(parse_oom_kills("low 0\nhigh 0\nmax 1\noom 1\noom_kill 2\n"), 2);
        assert_eq!(parse_oom_kills("low 0\noom 0\noom_kill 0\n"), 0);
        assert_eq!(parse_oom_kills(""), 0);

        let st = br#"{"spec":{"name":"sbx-oom1","ip":"10.98.250.24","image":"a18f79b442fee2d4bae0fc5da3b2d892f015af58446c3c4363863991b8d76eb5","env":{},"cpu":1,"memory":536870912},"state":"running","createdAt":"2026-11-02T02:13:58.974Z"}"#;
        let mut e = Sandboxes::parse_state(st, "10.98.0.0/16").ok().unwrap();
        let listed = |e: &Entry| -> sandboxd_api::Listed {
            let mut out = [0u8; 1024];
            let mut b = Buf::new(&mut out);
            Sandboxes::write_listed(&mut W::new(&mut b), e, None);
            assert!(!b.full);
            let n = b.len;
            serde_json::from_slice(&out[..n]).unwrap()
        };
        assert_eq!(listed(&e).oom_kills, None);
        e.oom_kills = 1;
        e.alive = false;
        let l = listed(&e);
        assert_eq!((l.alive, l.oom_kills), (Some(false), Some(1)));
    }

    /// A sandboxd restarted mid-send finds the earlier send's checkpoint by its command line.
    #[test]
    fn a_send_checkpoint_is_found_by_its_command_line() {
        let ck = b"/usr/local/bin/runsc\0--root=/run/sbx/runsc\0checkpoint\0--migrate-to\x0010.99.0.11:7100\0--migrate-downtime\x00300ms\0sbx-a\0";
        assert!(is_checkpoint_of(ck, "sbx-a"));
        assert!(!is_checkpoint_of(ck, "sbx-b"));
        assert!(!is_checkpoint_of(ck, "sbx-"));
        assert!(!is_checkpoint_of(b"/usr/local/bin/runsc\0state\0sbx-a\0", "sbx-a"));
        assert!(!is_checkpoint_of(b"/usr/local/bin/runsc\0checkpoint\0--image-path\0/x\0sbx-a\0", "sbx-a"));
        assert!(!is_checkpoint_of(b"", "sbx-a"));
    }

    #[test]
    fn state_roundtrip_with_node_files() {
        let node = br#"{"spec":{"name":"sbx-memtestb1","ip":"10.98.250.21","image":"a18f79b442fee2d4bae0fc5da3b2d892f015af58446c3c4363863991b8d76eb5","imageRef":"ghcr.io/de0ch/jarvis3-sandbox:2712e71c5178","env":{"HOME":"/home/sandbox","HTTP_PROXY":"http://x"},"cpu":1,"memory":536870912,"cpuFeatures":"fpu"},"state":"receiving","createdAt":"2026-10-21T02:13:58.974Z","port":7100,"migrated":{"from":"10.99.0.10:58490","bytes":30306113,"rounds":1}}"#;
        let e = Sandboxes::parse_state(node, "10.98.0.0/16").ok().unwrap();
        assert_eq!(e.state, RECEIVING);
        assert_eq!(e.port, 7100);
        assert_eq!(e.created_at.as_str(), "2026-10-21T02:13:58.974Z");
        assert!(e.migrated.as_str().starts_with("{\"from\""));
        assert_eq!(status_of(r#"{"ociVersion":"1","id":"x","status":"running","pid":3}"#).as_str(), "running");
        assert_eq!(tail_chars("abcdef", 3), "def");
    }

    #[test]
    fn finds_listeners() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert!(listening(port));
        drop(l);
        assert!(!listening(1));
    }

    #[test]
    fn concurrent_freezes_reserve_distinct_ports_and_release_on_drop() {
        let ports = Mutex::new([false; PORT_COUNT]);
        // SAFETY: Slot implements Zeroed; all-zero bytes are a valid Slot.
        let mut slot: Slot = unsafe { core::mem::zeroed() };
        slot.used = true;
        slot.entry.port = PORT_MIN; // already held by an active receive
        let slots = [slot];

        let a = reserve_port(&ports, &slots).ok().unwrap();
        let b = reserve_port(&ports, &slots).ok().unwrap();
        assert_eq!(a.port, PORT_MIN + 1, "skips port already in slots");
        assert_eq!(b.port, PORT_MIN + 2, "concurrent lease gets a distinct port");

        drop(a);
        let c = reserve_port(&ports, &slots).ok().unwrap();
        assert_eq!(c.port, PORT_MIN + 1, "dropped lease is reused");
        drop((b, c));
    }

    #[test]
    fn memory_policy_sets_soft_brake_and_bounded_swap() {
        const G: u64 = 1 << 30;
        let seven = sandbox_memory_policy(7 * G);
        assert_eq!(seven.high, (7 * G) * 85 / 100);
        assert_eq!(seven.swap_max, 2 * G);
        assert!(seven.high < 7 * G);

        let one = sandbox_memory_policy(G);
        assert_eq!(one.high, G * 85 / 100);
        assert_eq!(one.swap_max, G / 2);
    }

    #[test]
    fn high_events_and_host_mem_publish_policy() {
        const G: u64 = 1 << 30;
        const M: u64 = 1 << 20;
        assert_eq!(parse_high_events("low 0\nhigh 7\nmax 0\noom_kill 0\n"), 7);
        assert_eq!(parse_high_events(""), 0);
        assert_eq!(format_host_mem(100, 20, 200, 3).as_str(), "100 20 200 3\n");

        assert!(should_publish_host_mem(None, 500 * M, 7 * G, 0));
        assert!(!should_publish_host_mem(Some((500 * M, 0)), 505 * M, 7 * G, 0));
        assert!(should_publish_host_mem(Some((500 * M, 0)), 520 * M, 7 * G, 0));
        // Once at/above 70%, 1 MiB deltas publish immediately so guest memguard reacts fast.
        assert!(should_publish_host_mem(Some((5 * G, 0)), 5 * G + 2 * M, 7 * G, 0));
        // Any new memory.high throttle event always publishes.
        assert!(should_publish_host_mem(Some((5 * G, 0)), 5 * G, 7 * G, 1));
    }

    #[test]
    fn write_host_mem_writes_atomically_and_refuses_symlinks() {
        let base = std::env::temp_dir().join(format!("sbx-host-mem-{}", std::process::id()));
        let tmp = base.join("tmp");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&tmp).unwrap();

        let line = format_host_mem(1000, 50, 2000, 2);
        assert!(write_host_mem_in(base.to_str().unwrap(), line.as_bytes()));
        assert_eq!(std::fs::read_to_string(tmp.join(".sbx-host-mem")).unwrap(), "1000 50 2000 2\n");

        // A symlink at the temp path must be refused via O_NOFOLLOW (cannot trick host into writing elsewhere).
        let target = base.join("outside");
        std::fs::write(&target, "keep").unwrap();
        std::os::unix::fs::symlink(&target, tmp.join(".sbx-host-mem.tmp")).unwrap();
        assert!(!write_host_mem_in(base.to_str().unwrap(), b"9999 0 2000 9\n"));
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn runsc_log_tail_formats_stderr_since_offset() {
        let path = std::env::temp_dir().join(format!("sbx-runsc-tail-{}.log", std::process::id()));
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, "old line from previous run\n").unwrap();
        let offset = std::fs::metadata(&path).unwrap().len();

        let empty = read_runsc_log_tail(path.to_str().unwrap(), offset);
        assert!(empty.is_empty());

        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(f, "restoring container failed: mount /run/sbx-sup mismatch\n\n  detail: exit 128  ").unwrap();
        drop(f);

        let tail = read_runsc_log_tail(path.to_str().unwrap(), offset);
        assert_eq!(tail.as_str(), "restoring container failed: mount /run/sbx-sup mismatch | detail: exit 128");
        assert!(!tail.as_str().contains("old line"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn template_meta_matching_and_bind_json() {
        let body = br#"{"name":"sbx-abc","ip":"10.203.1.42","image":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","env":{"HTTP_PROXY":"http://sbx:tok@10.202.1.1:3128"},"cpu":1,"memory":1073741824,"workspace":"ws-1","workspaceLocal":true,"drive":"drive","cpuFeatures":"avx2,sse4_2"}"#;
        let spec = super::Spec::parse(body, "10.203.0.0/16").ok().unwrap();
        let good = br#"{"directEgress":false,"workspace":true,"drive":true,"cpuFeatures":"avx2,sse4_2"}"#;
        assert!(super::template_meta_matches(good, &spec, false));
        assert!(!super::template_meta_matches(good, &spec, true));
        let bad_cpu = br#"{"directEgress":false,"workspace":true,"drive":true,"cpuFeatures":"sse4_2"}"#;
        assert!(!super::template_meta_matches(bad_cpu, &spec, false));
        let bad_drive = br#"{"directEgress":false,"workspace":true,"drive":false,"cpuFeatures":"avx2,sse4_2"}"#;
        assert!(!super::template_meta_matches(bad_drive, &spec, false));

        let mut buf = [0u8; 4096];
        let mut b = super::Buf::new(&mut buf);
        super::write_template_bind_json(&mut b, &spec);
        assert!(!b.full);
        let s = b.as_str();
        assert!(s.contains(r#""ip":"10.203.1.42""#), "{s}");
        assert!(s.contains(r#""HTTP_PROXY":"http://sbx:tok@10.202.1.1:3128""#), "{s}");
    }
}
