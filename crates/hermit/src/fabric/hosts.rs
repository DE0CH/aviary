//! The `hosts` table (hermit 10.2) as the fabric reads it, the slot arithmetic of hermit 13.3, and `host_events`
//! (today's `vm_events`, A3.F49).

use std::net::IpAddr;

use aviary_pg::{Row, Tx};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

/// A host's kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostKind {
    /// The `WireGuard` hub on a k3s node: no sandboxes, no `JuiceFS`.
    Gateway,
    /// An EC2 host.
    Aws,
}

impl HostKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gateway => "gateway",
            Self::Aws => "aws",
        }
    }
}

/// Why a host is draining its sandboxes, independent of the underlying infrastructure or cloud signal.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HostDrain {
    /// Host is not draining.
    #[default]
    None,
    /// Graceful drain (e.g. operator retire, rebalance recommendation, missing CPU features):
    /// live-migrate sandboxes off the host.
    Graceful,
    /// Urgent drain (e.g. imminent host termination): evacuate running and paused sandboxes
    /// immediately and relocate starting sandboxes.
    Urgent,
}

/// A host's status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostStatus {
    Booting,
    Active,
    Retiring,
    Gone,
}

impl HostStatus {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Booting => "booting",
            Self::Active => "active",
            Self::Retiring => "retiring",
            Self::Gone => "gone",
        }
    }

    fn parse(s: &str) -> Self {
        match s {
            "booting" => Self::Booting,
            "active" => Self::Active,
            "retiring" => Self::Retiring,
            _ => Self::Gone,
        }
    }
}

/// One sandbox of a host's last heartbeat (`info.sandboxes[]`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InfoSandbox {
    pub name: String,
    pub ip: String,
    /// `running` | `receiving` | another state of a newer sandboxd.
    pub state: String,
    pub memory: u64,
    pub cpu_usage: f64,
    /// `None`: the host's sandboxd does not report it (read as alive).
    pub alive: Option<bool>,
    /// Bytes in use on its scratch filesystem; `None`: not reported (a receive, an older sandboxd).
    pub scratch_used: Option<u64>,
    /// Cumulative host cgroup `oom_kill` count when non-zero; `None` when zero or unreported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oom_kills: Option<u64>,
    pub created_at: String,
}

/// `hosts.info`: the last `GET /v1/host` (13.4 step 2) and what the scaler derived from it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HostInfo {
    pub gateway: bool,
    pub public_ipv6: Option<String>,
    pub wg_port: Option<u16>,
    pub sandboxes: Vec<InfoSandbox>,
    pub cpu_features: String,
    pub images: Vec<String>,
    pub boot_id: String,
    pub gvisor_release: String,
    pub mem_available: Option<u64>,
    /// Total bytes on the host's `/var/lib/sbx/scratch` `NVMe` filesystem (`None` on gateway / older sandboxd).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_total_bytes: Option<u64>,
    /// Available bytes on the host's `/var/lib/sbx/scratch` `NVMe` filesystem (`None` on gateway / older sandboxd).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_free_bytes: Option<u64>,
    pub load_avg: Vec<f64>,
    pub uptime_s: Option<f64>,
    /// wg0's peer count.
    pub peers: usize,
    pub egress_targets: Vec<String>,
    /// `None` on a host without a `JuiceFS` mount (the gateway).
    pub jfs_mounted: Option<bool>,
    /// Since when an active host reports its mount missing (unix ms), `None` while it is there.
    pub jfs_unmounted_since: Option<i64>,
    /// Whether AWS EC2 `IMDSv2` issued a Spot interruption notice for this host.
    pub spot_interrupted: bool,
    /// Whether AWS EC2 `IMDSv2` issued an early Spot rebalance recommendation for this host.
    #[serde(default)]
    pub spot_rebalance: bool,
    /// sandboxd's own RSS and budget, bytes.
    pub sandboxd_rss: Option<u64>,
    pub sandboxd_budget: Option<u64>,
    /// sandboxd's concurrent migration limit per direction (`sandboxd.limits.maxMigrations`); `None` if unreported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_migrations: Option<u32>,
    /// When the host became active (unix ms): the fresh-host switch compares it (16).
    pub active_at: Option<i64>,
    /// The gateway only: when the scaler leader last finished a pass (unix ms), for the ops page.
    pub last_pass_at: Option<i64>,
    /// Subnet this AWS host was launched into (for Spot rebalance cooldown tracking).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subnet_id: Option<String>,
    /// EC2 instance type this AWS host was launched with (for Spot rebalance cooldown tracking).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_type: Option<String>,
    /// EC2 purchase market (`"on-demand"` or `"spot"`), recorded at launch for Spot consolidation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market: Option<String>,
}

impl HostInfo {
    /// The heartbeat's facts, keeping what the scaler derived (`jfsUnmountedSince`, `activeAt`).
    #[must_use]
    pub fn from_host(h: &sandboxd_api::Host, prev: Option<&Self>) -> Self {
        Self {
            gateway: h.gateway,
            public_ipv6: h.public_ipv6.clone(),
            wg_port: Some(h.wg_port),
            sandboxes: h
                .sandboxes
                .iter()
                .map(|s| InfoSandbox {
                    name: s.name.clone(),
                    ip: s.ip.clone(),
                    state: match s.state {
                        sandboxd_api::SandboxState::Running => "running".into(),
                        sandboxd_api::SandboxState::Receiving => "receiving".into(),
                        sandboxd_api::SandboxState::Paused => "paused".into(),
                        sandboxd_api::SandboxState::Unknown => "unknown".into(),
                    },
                    memory: s.memory,
                    cpu_usage: s.cpu_usage,
                    alive: s.alive,
                    scratch_used: s.scratch_used,
                    oom_kills: s.oom_kills,
                    created_at: s.created_at.clone(),
                })
                .collect(),
            cpu_features: h.cpu_features.clone(),
            images: h.images.clone(),
            boot_id: h.boot_id.clone(),
            gvisor_release: h.gvisor_release.clone(),
            mem_available: Some(h.mem_available),
            disk_total_bytes: h.disk_total_bytes,
            disk_free_bytes: h.disk_free_bytes,
            load_avg: h.load_avg.clone(),
            uptime_s: Some(h.uptime_s),
            peers: h.peers.len(),
            egress_targets: h.egress_targets.clone(),
            jfs_mounted: h.jfs_mounted,
            jfs_unmounted_since: prev.and_then(|p| p.jfs_unmounted_since),
            spot_interrupted: h.spot_interrupted,
            spot_rebalance: h.spot_rebalance,
            sandboxd_rss: Some(h.sandboxd.memory.rss),
            sandboxd_budget: Some(h.sandboxd.memory.budget),
            max_migrations: u32::try_from(h.sandboxd.limits.max_migrations).ok().filter(|&n| n > 0),
            active_at: prev.and_then(|p| p.active_at),
            last_pass_at: prev.and_then(|p| p.last_pass_at),
            subnet_id: prev.and_then(|p| p.subnet_id.clone()),
            instance_type: prev.and_then(|p| p.instance_type.clone()),
            market: prev.and_then(|p| p.market.clone()),
        }
    }

    /// The sandbox `name` of this heartbeat.
    #[must_use]
    pub fn sandbox(&self, name: &str) -> Option<&InfoSandbox> {
        self.sandboxes.iter().find(|s| s.name == name)
    }

    /// Whether the image digest (`sha256:<hex>` or bare hex) is unpacked there.
    #[must_use]
    pub fn has_image(&self, digest: &str) -> bool {
        let hex = digest.strip_prefix("sha256:").unwrap_or(digest);
        self.images
            .iter()
            .any(|i| i.strip_prefix("sha256:").unwrap_or(i) == hex)
    }

    /// Cloud-agnostic drain urgency implied by this host's heartbeat signals (`Urgent` takes precedence).
    #[must_use]
    pub fn drain_mode(&self) -> HostDrain {
        if self.spot_interrupted {
            HostDrain::Urgent
        } else if self.spot_rebalance {
            HostDrain::Graceful
        } else {
            HostDrain::None
        }
    }
}

/// A `hosts` row.
#[derive(Clone, Debug)]
pub struct HostRow {
    pub name: String,
    pub kind: HostKind,
    pub url: String,
    pub wg_ip: IpAddr,
    pub wg_public_key: Option<String>,
    pub instance_id: Option<String>,
    pub private_ip: Option<IpAddr>,
    pub status: HostStatus,
    pub retire_by: Option<String>,
    pub max_sandboxes: Option<i32>,
    pub mem_total: Option<i64>,
    pub mem_reserve: Option<i64>,
    pub cpus: Option<i32>,
    pub info: Option<HostInfo>,
    pub created_at: OffsetDateTime,
    pub last_seen_at: Option<OffsetDateTime>,
    pub empty_since: Option<OffsetDateTime>,
}

impl HostRow {
    /// Decodes a `select *` row.
    ///
    /// # Errors
    /// A column of an unexpected type.
    pub fn from_row(r: &Row) -> Result<Self, aviary_pg::Error> {
        let kind: String = r.try_get("kind")?;
        let status: String = r.try_get("status")?;
        let info: Option<serde_json::Value> = r.try_get("info")?;
        Ok(Self {
            name: r.try_get("name")?,
            kind: if kind == "gateway" {
                HostKind::Gateway
            } else {
                HostKind::Aws
            },
            url: r.try_get("url")?,
            wg_ip: r.try_get("wg_ip")?,
            wg_public_key: r.try_get("wg_public_key")?,
            instance_id: r.try_get("instance_id")?,
            private_ip: r.try_get("private_ip")?,
            status: HostStatus::parse(&status),
            retire_by: r.try_get("retire_by")?,
            max_sandboxes: r.try_get("max_sandboxes")?,
            mem_total: r.try_get("mem_total")?,
            mem_reserve: r.try_get("mem_reserve")?,
            cpus: r.try_get("cpus")?,
            info: info.and_then(|v| serde_json::from_value(v).ok()),
            created_at: r.try_get("created_at")?,
            last_seen_at: r.try_get("last_seen_at")?,
            empty_since: r.try_get("empty_since")?,
        })
    }

    #[must_use]
    pub fn is_gateway(&self) -> bool {
        self.kind == HostKind::Gateway
    }

    /// Whether this AWS host was launched as On-Demand (eligible for background Spot consolidation).
    #[must_use]
    pub fn is_on_demand(&self) -> bool {
        self.kind == HostKind::Aws && self.info.as_ref().and_then(|i| i.market.as_deref()) == Some("on-demand")
    }

    /// Whether this AWS host was launched as Spot.
    #[must_use]
    pub fn is_spot(&self) -> bool {
        self.kind == HostKind::Aws && self.info.as_ref().and_then(|i| i.market.as_deref()) == Some("spot")
    }

    /// Answered within `dead` (13.3: placeable only while seen within `hostDeadSeconds`).
    #[must_use]
    pub fn fresh(&self, now: OffsetDateTime, dead: std::time::Duration) -> bool {
        self.last_seen_at.is_some_and(|s| now - s < dead)
    }

    /// The `JuiceFS` mount is not reported missing (absent and `null` count as there).
    #[must_use]
    pub fn jfs_ok(&self) -> bool {
        self.info.as_ref().and_then(|i| i.jfs_mounted) != Some(false)
    }

    #[must_use]
    pub fn gvisor_release(&self) -> Option<&str> {
        self.info
            .as_ref()
            .map(|i| i.gvisor_release.as_str())
            .filter(|r| !r.is_empty())
    }

    /// Cloud-agnostic drain mode for this host (`Urgent` takes precedence over `Graceful` and `Retiring`).
    #[must_use]
    pub fn drain_mode(&self) -> HostDrain {
        match self.info.as_ref().map(HostInfo::drain_mode).unwrap_or_default() {
            HostDrain::Urgent => HostDrain::Urgent,
            HostDrain::Graceful => HostDrain::Graceful,
            HostDrain::None if self.status == HostStatus::Retiring => HostDrain::Graceful,
            HostDrain::None => HostDrain::None,
        }
    }

    /// Concurrent migrations this host accepts per direction (defaults to 4 when unreported).
    #[must_use]
    pub fn max_migrations(&self) -> usize {
        self.info
            .as_ref()
            .and_then(|i| i.max_migrations)
            .and_then(|n| usize::try_from(n).ok())
            .filter(|&n| n > 0)
            .unwrap_or(4)
    }
}

/// Every non-gone host, gateway first, then by age.
///
/// # Errors
/// A database error.
pub async fn live(pool: &aviary_pg::Pool) -> Result<Vec<HostRow>, aviary_pg::Error> {
    let c = pool.get().await?;
    c.query(
        "select * from hosts where status <> 'gone' order by kind desc, created_at, name",
        &[],
    )
    .await?
    .iter()
    .map(HostRow::from_row)
    .collect()
}

/// [`live`] inside a transaction.
///
/// # Errors
/// A database error.
pub async fn live_in(t: &Tx<'_>) -> Result<Vec<HostRow>, aviary_pg::Error> {
    t.query(
        "select * from hosts where status <> 'gone' order by kind desc, created_at, name",
        &[],
    )
    .await?
    .iter()
    .map(HostRow::from_row)
    .collect()
}

/// The host `name` (any status).
///
/// # Errors
/// A database error.
pub async fn get(pool: &aviary_pg::Pool, name: &str) -> Result<Option<HostRow>, aviary_pg::Error> {
    let c = pool.get().await?;
    c.query_opt("select * from hosts where name = $1", &[&name])
        .await?
        .as_ref()
        .map(HostRow::from_row)
        .transpose()
}

/// Records a `host_events` row (best effort: a failed insert is logged, never an error of the caller).
pub async fn event(
    pool: &aviary_pg::Pool,
    kind: &str,
    host: Option<&str>,
    sandbox: Option<Uuid>,
    data: serde_json::Value,
) {
    let r = async {
        pool.get()
            .await?
            .execute(
                "insert into host_events (kind, host, sandbox_id, data) values ($1, $2, $3, $4)",
                &[&kind, &host, &sandbox, &data],
            )
            .await
    }
    .await;
    if let Err(e) = r {
        tracing::warn!(kind, error = %e, "host event not recorded");
    }
}

/// The sizes the slot arithmetic of hermit 13.3 uses.
#[derive(Clone, Copy, Debug)]
pub struct Sizing {
    /// `sandbox.memory`, bytes.
    pub memory: u64,
    /// `sandbox.cpu`.
    pub cpu: f32,
    /// `fabric.cpuOvercommit`.
    pub overcommit: u32,
    /// `fabric.minAvailableMemory`, bytes.
    pub min_available: u64,
}

impl Sizing {
    /// `min(floor((mem_total - mem_reserve) / memory), floor(cpus * overcommit / cpu), max_sandboxes)`, at least 0.
    #[must_use]
    pub fn slots(&self, mem_total: i64, mem_reserve: i64, cpus: i32, max: Option<i32>) -> u32 {
        let mem = u64::try_from(mem_total.saturating_sub(mem_reserve)).unwrap_or(0);
        let by_mem = mem / self.memory.max(1);
        let cpu = f64::from(cpus.max(0)) * f64::from(self.overcommit) / f64::from(self.cpu.max(0.001));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // floor of a small non-negative value
        let by_cpu = cpu.floor().max(0.0) as u64;
        let mut n = by_mem.min(by_cpu);
        if let Some(m) = max {
            n = n.min(u64::try_from(m.max(0)).unwrap_or(0));
        }
        u32::try_from(n).unwrap_or(u32::MAX)
    }

    /// [`Sizing::slots`] of a row (0 until its size is known).
    #[must_use]
    pub fn host_slots(&self, h: &HostRow) -> u32 {
        match (h.mem_total, h.mem_reserve, h.cpus) {
            (Some(t), Some(r), Some(c)) => self.slots(t, r, c, h.max_sandboxes),
            _ => 0,
        }
    }

    /// The slots a sandbox of `memory` bytes takes: `ceil(memory / sandbox.memory)`, at least 1.
    #[must_use]
    pub fn size(&self, memory: u64) -> u32 {
        u32::try_from(memory.div_ceil(self.memory.max(1)).max(1)).unwrap_or(u32::MAX)
    }

    /// Maximum `NVMe` utilization percentage allowed before rejecting new placements on a host.
    pub const MAX_NVME_USED_PCT: u64 = 88;
    /// Minimum free `NVMe` bytes required on `/var/lib/sbx/scratch` to accept a new placement (20 GiB).
    pub const MIN_NVME_FREE_BYTES: u64 = 20 << 30;

    /// Short of host `NVMe` scratch space: `>= 88%` used or `< 20 GiB` free.
    #[must_use]
    pub fn disk_under_pressure(h: &HostRow) -> bool {
        let Some(info) = h.info.as_ref() else {
            return false;
        };
        let (Some(total), Some(free)) = (info.disk_total_bytes, info.disk_free_bytes) else {
            return false;
        };
        if total == 0 {
            return false;
        }
        let used = total.saturating_sub(free);
        free < Self::MIN_NVME_FREE_BYTES
            || u128::from(used) * 100 >= u128::from(total) * u128::from(Self::MAX_NVME_USED_PCT)
    }

    /// Short of memory (`memAvailable < minAvailableMemory`) or host `NVMe` scratch headroom.
    #[must_use]
    pub fn under_pressure(&self, h: &HostRow) -> bool {
        h.info
            .as_ref()
            .and_then(|i| i.mem_available)
            .is_some_and(|a| a < self.min_available)
            || Self::disk_under_pressure(h)
    }
}

/// A placeable host with its use (13.3).
#[derive(Clone, Debug)]
pub struct Slot {
    pub host: HostRow,
    pub used: u32,
    pub free: u32,
}

/// `pick`: the fullest host with `free >= need` (tie by name), never `exclude` (13.3).
#[must_use]
pub fn pick<'a>(slots: &'a [Slot], exclude: Option<&str>, need: u32) -> Option<&'a Slot> {
    slots
        .iter()
        .filter(|s| s.free >= need && Some(s.host.name.as_str()) != exclude)
        .min_by(|a, b| a.free.cmp(&b.free).then_with(|| a.host.name.cmp(&b.host.name)))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const GIB: u64 = 1 << 30;

    fn sizing() -> Sizing {
        Sizing {
            memory: 2 * GIB,
            cpu: 1.0,
            overcommit: 3,
            min_available: 256 << 20,
        }
    }

    fn row(name: &str, mem: u64, max: Option<i32>, info: Option<HostInfo>) -> HostRow {
        HostRow {
            name: name.into(),
            kind: HostKind::Aws,
            url: String::new(),
            wg_ip: "192.0.2.1".parse().unwrap(),
            wg_public_key: None,
            instance_id: None,
            private_ip: None,
            status: HostStatus::Active,
            retire_by: None,
            max_sandboxes: max,
            mem_total: Some(i64::try_from(mem).unwrap()),
            mem_reserve: Some(i64::try_from(GIB).unwrap()),
            cpus: Some(4),
            info,
            created_at: OffsetDateTime::now_utc(),
            last_seen_at: Some(OffsetDateTime::now_utc()),
            empty_since: None,
        }
    }

    /// Ported from jarvis3 `vm.test.ts` ("slots: a sandbox made with a bigger limit takes more of them; a host short
    /// of memory takes no new one").
    #[test]
    fn slots_sizes_and_pressure() {
        let s = sizing();
        assert_eq!(s.host_slots(&row("a", 8 * GIB, None, None)), 3, "(8 - 1) GiB / 2 GiB");
        assert_eq!(s.host_slots(&row("a", 8 * GIB, Some(1), None)), 1, "the operator's cap");
        assert_eq!(s.host_slots(&row("a", 8 * GIB, Some(0), None)), 0);
        // m7i.xlarge with 1 GiB sandboxes: min(14, 12) = 12 (13.3)
        let one = Sizing { memory: GIB, ..s };
        assert_eq!(
            one.slots(16 * 1024 * 1024 * 1024 - 512 * 1024 * 1024, 1 << 30, 4, None),
            12
        );
        // the gateway reports all memory reserved: 0 slots
        assert_eq!(one.slots(8 << 30, 8 << 30, 4, None), 0);
        assert_eq!(
            s.size(4 * GIB),
            2,
            "a 4 GiB sandbox from before a smaller sandbox.memory counts as two"
        );
        assert_eq!(s.size(2 * GIB), 1);
        assert_eq!(s.size(1), 1);
        let low = HostInfo {
            mem_available: Some(100 << 20),
            ..HostInfo::default()
        };
        assert!(s.under_pressure(&row("a", 8 * GIB, None, Some(low))));
        let ok = HostInfo {
            mem_available: Some(2 * GIB),
            ..HostInfo::default()
        };
        assert!(!s.under_pressure(&row("a", 8 * GIB, None, Some(ok))));
        assert!(!s.under_pressure(&row("a", 8 * GIB, None, None)));

        // NVMe scratch headroom: >= 88% used or < 20 GiB free blocks new placement
        let high_pct = HostInfo {
            mem_available: Some(4 * GIB),
            disk_total_bytes: Some(220 * GIB),
            disk_free_bytes: Some(25 * GIB), // ~88.6% used
            ..HostInfo::default()
        };
        assert!(Sizing::disk_under_pressure(&row(
            "a",
            8 * GIB,
            None,
            Some(high_pct.clone())
        )));
        assert!(s.under_pressure(&row("a", 8 * GIB, None, Some(high_pct))));

        let low_free = HostInfo {
            mem_available: Some(4 * GIB),
            disk_total_bytes: Some(100 * GIB),
            disk_free_bytes: Some(18 * GIB), // < 20 GiB free
            ..HostInfo::default()
        };
        assert!(Sizing::disk_under_pressure(&row("a", 8 * GIB, None, Some(low_free))));

        let healthy_disk = HostInfo {
            mem_available: Some(4 * GIB),
            disk_total_bytes: Some(220 * GIB),
            disk_free_bytes: Some(60 * GIB), // ~72.7% used, 60 GiB free
            ..HostInfo::default()
        };
        assert!(!Sizing::disk_under_pressure(&row(
            "a",
            8 * GIB,
            None,
            Some(healthy_disk.clone())
        )));
        assert!(!s.under_pressure(&row("a", 8 * GIB, None, Some(healthy_disk))));
    }

    /// Ported from `vm.test.ts` ("pick: the fullest AWS host"; the hub-first rule is gone, 13.3).
    #[test]
    fn pick_the_fullest_with_room() {
        let slot = |n: &str, used, free| Slot {
            host: row(n, 16 * GIB, None, None),
            used,
            free,
        };
        let s = [slot("a", 1, 6), slot("b", 5, 2), slot("c", 3, 0)];
        assert_eq!(pick(&s, None, 1).unwrap().host.name, "b");
        assert_eq!(pick(&s, Some("b"), 1).unwrap().host.name, "a");
        assert_eq!(
            pick(&s, None, 3).unwrap().host.name,
            "a",
            "a 3-slot sandbox needs 3 free"
        );
        assert!(pick(&s, None, 7).is_none());
        let tie = [slot("y", 1, 2), slot("x", 1, 2)];
        assert_eq!(pick(&tie, None, 1).unwrap().host.name, "x", "tie by name");
    }

    #[test]
    fn jfs_and_images() {
        let mut h = row("a", 8 * GIB, None, None);
        assert!(h.jfs_ok(), "a sandboxd that does not report it");
        h.info = Some(HostInfo {
            jfs_mounted: None,
            ..HostInfo::default()
        });
        assert!(h.jfs_ok(), "no JuiceFS on the host (the gateway)");
        h.info = Some(HostInfo {
            jfs_mounted: Some(false),
            images: vec!["ab".repeat(32)],
            ..HostInfo::default()
        });
        assert!(!h.jfs_ok());
        let i = h.info.as_ref().unwrap();
        assert!(i.has_image(&format!("sha256:{}", "ab".repeat(32))));
        assert!(!i.has_image("sha256:00"));
    }

    #[test]
    fn drain_mode_maps_signals_with_urgent_precedence() {
        let info = HostInfo::default();
        assert_eq!(info.drain_mode(), HostDrain::None);

        let rebalance = HostInfo {
            spot_rebalance: true,
            ..HostInfo::default()
        };
        assert_eq!(rebalance.drain_mode(), HostDrain::Graceful);

        let interrupted = HostInfo {
            spot_interrupted: true,
            spot_rebalance: true,
            ..HostInfo::default()
        };
        assert_eq!(interrupted.drain_mode(), HostDrain::Urgent);

        // Active host with no signals -> None
        let mut h = row("a", 8 * GIB, None, Some(HostInfo::default()));
        assert_eq!(h.drain_mode(), HostDrain::None);
        assert_eq!(h.max_migrations(), 4);

        // Active host with rebalance -> Graceful
        h.info = Some(rebalance);
        assert_eq!(h.drain_mode(), HostDrain::Graceful);

        // Retiring host with no spot flags -> Graceful
        h.status = HostStatus::Retiring;
        h.info = Some(HostInfo {
            max_migrations: Some(2),
            ..HostInfo::default()
        });
        assert_eq!(h.drain_mode(), HostDrain::Graceful);
        assert_eq!(h.max_migrations(), 2);

        // Retiring host with spot_interrupted -> Urgent takes precedence over Graceful/Retiring
        h.info = Some(interrupted);
        assert_eq!(h.drain_mode(), HostDrain::Urgent);

        // Active host with spot_interrupted -> Urgent
        h.status = HostStatus::Active;
        assert_eq!(h.drain_mode(), HostDrain::Urgent);
    }
}
