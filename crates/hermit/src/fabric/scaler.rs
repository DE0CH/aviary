//! The scaler (hermit 13.4-13.9): the leader of lock 7300/4 runs a pass every 5 s: the gateway row, heartbeats,
//! vanished sandboxes, host loss, `JuiceFS` gating, network pushes, cloud reconcile (via [`super::infra_pool`]),
//! capacity planning and launches, the release of one empty host, moves off retiring hosts (concurrent fast drain)
//! and packing (at most one terminate and one packing migration per pass). Every network call runs outside a
//! transaction; launches decide and record their `booting` rows under lock 7300/7 before `RunInstances`.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use hermit_api::sandbox::ReleaseReason;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::config::Config;
use crate::db::LOCK_CLASS;
use crate::fabric::gvisor::{Gvisor, bare_digest, now_ms};
use crate::fabric::hosts::{self, HostDrain, HostInfo, HostKind, HostRow, HostStatus, Sizing, Slot};
use crate::fabric::infra_pool::{self, InfraPool, Plan};
use crate::fabric::packing::{PackHost, PackSandbox, plan_packing};
use crate::fabric::placement::{self, LOCK_PLACE};
use crate::fabric::{Fabric as _, FabricError, Launch, images, network};
use crate::sandboxes;
use crate::tasks::{self, Claim, Kind};
use crate::{Core, ms};

/// A name a host lists with no row is an orphan once it is this old (12 step 8).
pub const ORPHAN_AGE: Duration = Duration::from_secs(60);
/// Upper bound on concurrent migrations per host in one fast-drain pass (bounded further by host `max_migrations`).
pub const FAST_DRAIN_PER_HOST: usize = 4;
/// Disk-size threshold (15 GiB) above which a bare 2-minute urgent Spot interruption skips cold host-to-host
/// rsync in favor of immediate parallel S3 emergency eviction.
pub const URGENT_LIVE_MIGRATE_MAX_BYTES: u64 = 15 << 30;

/// Whether a sandbox on a draining host should evacuate straight to object storage instead of live-migrating
/// host-to-host. When freezing is enabled, any urgent Spot interruption evacuates to S3 (with large-disk
/// sandboxes `> 15 GiB` prioritized first so they beat the 120 s termination window).
#[must_use]
pub fn prefer_urgent_s3_evict(drain: HostDrain, freezes: bool) -> bool {
    freezes && drain == HostDrain::Urgent
}

/// Returns `true` when a sandbox's reported disk usage exceeds [`URGENT_LIVE_MIGRATE_MAX_BYTES`], meaning a cold
/// 2-minute Spot interruption without prior pre-sync cannot finish host-to-host rsync in time and must start S3
/// emergency eviction immediately.
#[must_use]
pub fn is_large_urgent_evict(disk_bytes: Option<u64>) -> bool {
    disk_bytes.is_some_and(|b| b > URGENT_LIVE_MIGRATE_MAX_BYTES)
}

/// What one pass did (tests and the log read it).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub gateway_up: bool,
    pub activated: Vec<String>,
    pub retired: Vec<String>,
    pub lost_hosts: Vec<String>,
    pub vanished: Vec<Uuid>,
    pub launched: Vec<String>,
    pub terminated: Vec<String>,
    pub orphans: Vec<String>,
    pub migration: Option<(Uuid, String, String)>,
    pub migrations: Vec<(Uuid, String, String)>,
}

impl Report {
    #[must_use]
    pub fn is_quiet(&self) -> bool {
        Self {
            gateway_up: self.gateway_up,
            ..Self::default()
        } == *self
    }
}

fn secs(v: u32) -> Duration {
    Config::secs(v)
}

fn age(now: OffsetDateTime, t: OffsetDateTime) -> Duration {
    (now - t).try_into().unwrap_or(Duration::ZERO)
}

/// The host-role row of the configured gateway (13.4 step 1): upserted `active`; a row of another name at the same
/// overlay address goes `gone` (`replaced by <name>`).
async fn ensure_gateway(core: &Core) -> Result<(), FabricError> {
    let g = &core.cfg.file.fabric.gateway;
    let ip: IpAddr =
        gateway_ip(&g.url).ok_or_else(|| FabricError(format!("fabric.gateway.url {} has no address", g.url)))?;
    let (name, url) = (g.name.clone(), g.url.clone());
    // borrowed: the transaction may run more than once (aviary_pg::tx!)
    let (name, url) = (&name, &url);
    aviary_pg::tx!(&core.pool, |t| -> Result<(), aviary_pg::Error> {
        t.execute(
            "update hosts set status = 'gone', gone_at = now(), gone_reason = 'replaced by ' || $1
             where name <> $1 and wg_ip = $2 and status <> 'gone'",
            &[&name, &ip],
        )
        .await?;
        t.execute(
            "insert into hosts (name, kind, url, wg_ip, status) values ($1, 'gateway', $2, $3, 'active')
             on conflict (name) do update set url = excluded.url, wg_ip = excluded.wg_ip,
               status = case when hosts.status = 'gone' then 'active' else hosts.status end,
               gone_at = case when hosts.status = 'gone' then null else hosts.gone_at end,
               gone_reason = case when hosts.status = 'gone' then null else hosts.gone_reason end",
            &[&name, &url, &ip],
        )
        .await?;
        Ok(())
    })
    .await?;
    Ok(())
}

/// The address of `https://<ip>:<port>`.
#[must_use]
pub fn gateway_ip(url: &str) -> Option<IpAddr> {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let host = rest.split(['/', '?']).next()?;
    let host = host.rsplit_once(':').map_or(host, |(h, _)| h);
    host.trim_start_matches('[').trim_end_matches(']').parse().ok()
}

/// One heartbeat's outcome.
struct Beat {
    host: HostRow,
    answer: Option<sandboxd_api::Host>,
}

/// The CPU features of `want` (comma-separated) that `have` lacks.
#[must_use]
pub fn missing_features(want: &str, have: &str) -> Vec<String> {
    let have: HashSet<&str> = have.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
    want.split(',')
        .map(str::trim)
        .filter(|f| !f.is_empty() && !have.contains(f))
        .map(str::to_owned)
        .collect()
}

/// One scaler pass (hermit 13.4); its end is recorded on the gateway's row (`info.lastPassAt`) for the ops page.
///
/// # Errors
/// A database error (the pass stops; the next one starts over).
pub async fn pass(g: &Gvisor, core: &Arc<Core>) -> Result<Report, FabricError> {
    let r = steps(g, core).await?;
    let name = core.cfg.file.fabric.gateway.name.clone();
    core.pool
        .get()
        .await?
        .execute(
            "update hosts set info = jsonb_set(coalesce(info, '{}'::jsonb), '{lastPassAt}', to_jsonb($2::bigint))
             where name = $1 and status <> 'gone'",
            &[&name, &now_ms()],
        )
        .await?;
    Ok(r)
}

/// What the ops page shows of the fabric (hermit 18.3, 18.6): the plan, the leader's last pass, the gateway's egress
/// target count, the slots of every live host.
///
/// # Errors
/// A database error.
pub async fn ops(core: &Core) -> Result<crate::fabric::FabricOps, FabricError> {
    let sizing = Gvisor::sizing(&core.cfg);
    let dead = secs(core.cfg.file.fabric.host_dead_seconds);
    let needs_jfs = !core.cfg.file.sandbox.storage.is_nvme_s3();
    let cfg = core.cfg.clone();
    let cfg = &cfg; // borrowed: the transaction may run more than once (aviary_pg::tx!)
    let plan = aviary_pg::tx!(&core.pool, |t| -> Result<Plan, aviary_pg::Error> {
        let rules = placement::rules_in(t, sizing, dead, needs_jfs).await?;
        infra_pool::plan_in(t, cfg, &rules, false).await
    })
    .await?;
    let hosts = hosts::live(&core.pool).await?;
    let gw = hosts.iter().find(|h| h.is_gateway());
    let last_pass_at = gw
        .and_then(|h| h.info.as_ref())
        .and_then(|i| i.last_pass_at)
        .and_then(hermit_api::Timestamp::from_unix_millis);
    let egress_targets = gw.and_then(|h| h.info.as_ref()).map(|i| i.egress_targets.len());
    let planned = if plan.want > 0 {
        u32::try_from((plan.want + i64::from(plan.per_host.max(1)) - 1) / i64::from(plan.per_host.max(1)))
            .unwrap_or(u32::MAX)
    } else {
        0
    };
    Ok(crate::fabric::FabricOps {
        plan: Some(crate::fabric::ScalerPlan {
            need: plan.need,
            demand: plan.demand,
            waiting: plan.waiting,
            planned,
            available: plan.available,
            pending: plan.pending,
            per_host: plan.per_host,
        }),
        last_pass_at,
        egress_targets,
        slots: hosts.iter().map(|h| (h.name.clone(), sizing.host_slots(h))).collect(),
    })
}

#[allow(clippy::too_many_lines)] // the steps of hermit 13.4 in order
async fn steps(g: &Gvisor, core: &Arc<Core>) -> Result<Report, FabricError> {
    let mut report = Report::default();
    let f = &core.cfg.file.fabric;
    let infra = InfraPool::new(g, core);
    // 1. the gateway row
    ensure_gateway(core).await?;
    let live = hosts::live(&core.pool).await?;

    // 2. heartbeats, in parallel
    let t0 = OffsetDateTime::now_utc();
    let beats: Vec<Beat> = futures_util::future::join_all(live.iter().map(|h| async {
        let answer = match g.client(h) {
            Ok(c) => c.host().await.ok(),
            Err(_) => None,
        };
        Beat {
            host: h.clone(),
            answer,
        }
    }))
    .await;
    let now = OffsetDateTime::now_utc();
    let mut gateway_up = false;
    let mut down: Vec<(HostRow, Duration)> = Vec::new();
    let mut listed: HashMap<String, HostInfo> = HashMap::new();
    for b in &beats {
        let h = &b.host;
        let Some(a) = &b.answer else {
            if h.status == HostStatus::Booting {
                if age(now, h.created_at) > secs(f.boot_timeout_seconds) {
                    host_lost(g, core, h, "did not come up").await?;
                    report.lost_hosts.push(h.name.clone());
                }
            } else {
                down.push((h.clone(), age(now, h.last_seen_at.unwrap_or(h.created_at))));
            }
            continue;
        };
        if h.is_gateway() {
            gateway_up = true;
        }
        let (info, status, retire_by) = heartbeat(g, core, h, a, &mut report).await;
        let info_v = serde_json::to_value(&info).unwrap_or_default();
        let (mem_total, mem_reserve) = (
            i64::try_from(a.mem_total).unwrap_or(i64::MAX),
            i64::try_from(a.reserve_memory).unwrap_or(i64::MAX),
        );
        let cpus = i32::try_from(a.cpus).unwrap_or(i32::MAX);
        let name = h.name.clone();
        let st = status.as_str();
        core.pool
            .get()
            .await?
            .execute(
                "update hosts set last_seen_at = now(), mem_total = $2, mem_reserve = $3, cpus = $4,
                   wg_public_key = $5, info = $6, status = $7, retire_by = $8
                 where name = $1 and status <> 'gone'",
                &[
                    &name,
                    &mem_total,
                    &mem_reserve,
                    &cpus,
                    &a.wg_public_key,
                    &info_v,
                    &st,
                    &retire_by,
                ],
            )
            .await?;
        if status == HostStatus::Booting && age(now, h.created_at) > secs(f.boot_timeout_seconds) {
            host_lost(g, core, h, "JuiceFS not mounted").await?;
            report.lost_hosts.push(h.name.clone());
            continue;
        }
        if !h.is_gateway() {
            listed.insert(h.name.clone(), info);
        }
    }
    // the gateway's "answering since" is this replica's own hearing (12 step 3), never a row
    g.heard_gateway(gateway_up);
    report.gateway_up = gateway_up;

    // 2b. Urgent-drain evacuation runs IMMEDIATELY after heartbeats — before vanished, mesh pushes,
    // cloud reconcile, image pruning, and launches — so sandboxes on urgently draining hosts start
    // streaming to object storage within seconds instead of waiting behind unrelated API calls.
    if g.freezes() {
        evict_urgent_draining(core).await?;
    }

    // 3. vanished sandboxes: a ready row its reachable host does not list, or lists as not alive
    report.vanished = vanished(g, core, &listed, t0).await?;

    // 4. host loss
    for (h, silent) in &down {
        if h.is_gateway() {
            if *silent > secs(f.gateway_dead_seconds)
                && h.last_seen_at.is_some()
                && !g.gateway_lost_reported.swap(true, Ordering::AcqRel)
            {
                tracing::error!(host = %h.name, "gateway lost: every sandbox has lost its egress and control path");
                hosts::event(
                    &core.pool,
                    "host-lost",
                    Some(&h.name),
                    None,
                    serde_json::json!({"reason": "stopped answering", "sandboxes": 0}),
                )
                .await;
            }
            continue;
        }
        // AWS hosts are reached through the gateway: judged only once it has answered for hostDeadSeconds
        if g.gateway_up_for(secs(f.host_dead_seconds)) && *silent > secs(f.host_dead_seconds) {
            host_lost(g, core, h, "stopped answering").await?;
            report.lost_hosts.push(h.name.clone());
        }
    }
    if !gateway_up {
        // without the gateway nothing else can be trusted
        return Ok(report);
    }
    g.gateway_lost_reported.store(false, Ordering::Release);

    // 6. network
    if let Err(e) = g.push_gateway_peers(core).await {
        tracing::warn!(error = %e, "gateway peers");
    }
    push_mesh_and_egress(g, core).await;

    // 8. Cloud reconcile and the orphan sweep, at most every Timings::reconcile
    let due = {
        let mut last = g
            .last_reconcile
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let due = last.is_none_or(|l| l.elapsed() >= core.timings.reconcile);
        if due {
            *last = Some(tokio::time::Instant::now());
        }
        due
    };
    if due {
        match infra.reconcile().await {
            Ok(missing) => {
                for h in missing {
                    host_lost(g, core, &h, "instance no longer exists").await?;
                    report.lost_hosts.push(h.name);
                }
            }
            Err(e) => tracing::warn!(error = %e, "EC2 reconcile"),
        }
        if let Err(e) = infra.prune_images().await {
            tracing::warn!(error = %e, "image bucket pruning");
        }
        report.orphans = orphans(g, core, &beats).await?;
    }

    // 9. bookkeeping and launches
    let sizing = Gvisor::sizing(&core.cfg);
    let units = units(core, &sizing).await?;
    {
        let c = core.pool.get().await?;
        for h in hosts::live(&core.pool)
            .await?
            .iter()
            .filter(|h| h.kind == HostKind::Aws)
        {
            let empty = units.get(&h.name).copied().unwrap_or(0) == 0;
            c.execute(
                "update hosts set empty_since = case when $2::boolean then coalesce(empty_since, now()) else null end
                 where name = $1",
                &[&h.name, &empty],
            )
            .await?;
        }
        c.execute("delete from demand_hints where at < now() - interval '1 hour'", &[])
            .await?;
    }
    match infra.launch("scaler", false).await {
        Ok(Launch::Launched) => report.launched.push("scaler".into()),
        Ok(_) => {}
        Err(e) => tracing::warn!(error = %e, "launch"),
    }
    let hosts_now = hosts::live(&core.pool).await?;
    let retiring_busy = hosts_now
        .iter()
        .any(|h| h.drain_mode() != HostDrain::None && units.get(&h.name).copied().unwrap_or(0) > 0);
    if retiring_busy {
        match infra.launch("replacing a retiring host", true).await {
            Ok(Launch::Launched) => report.launched.push("transient".into()),
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "launch (transient)"),
        }
    }

    // 9b. Background Spot consolidation: demand launches always use On-Demand for fast cold starts;
    // once steady-state sandboxes are Ready and eligible for live migration, periodically probe Spot
    // capacity and live-migrate off On-Demand onto Spot with zero disruption.
    if let Ok(Launch::Launched) = consolidate_to_spot(g, core, &infra, &sizing, &units).await {
        report.launched.push("spot-consolidation".into());
    }

    // 10. a host that holds only frozen sandboxes is empty in the repacking (they take no capacity): they are
    // evicted, and the next pass finds the host empty and releases it. An urgently draining host evacuates every
    // sandbox (frozen and running) straight to object storage.
    if g.freezes() {
        evict_urgent_draining(core).await?;
        evict_lone_frozen(core).await?;
    }
    // release one empty host
    if let Some(name) = release_empty(g, core).await? {
        report.terminated.push(name);
        return Ok(report);
    }

    // 11. move off draining hosts (concurrent fast drain), 12. packing
    let started = moves(g, core, &sizing).await?;
    report.migration = started.first().cloned();
    report.migrations = started;

    // 13. Priority 1E Tier 4: schedule non-blocking generational checkpoints for ready sandboxes when enabled.
    if g.freezes() {
        let _ = crate::fabric::pausing::schedule_checkpoints(
            core,
            &g.clients,
            g.ec2.as_ref(),
            g.freeze_key.as_ref(),
            &g.in_flight_checkpoints,
        )
        .await;
    }
    Ok(report)
}

/// Step 2 for one answered host: the new info, status and `retire_by`, with their events.
#[allow(clippy::too_many_lines)]
async fn heartbeat(
    g: &Gvisor,
    core: &Core,
    h: &HostRow,
    a: &sandboxd_api::Host,
    report: &mut Report,
) -> (HostInfo, HostStatus, Option<String>) {
    let f = &core.cfg.file.fabric;
    let now = now_ms();
    let prev = h.info.as_ref();
    let mut info = HostInfo::from_host(a, prev);
    let mut status = h.status;
    let mut retire_by = h.retire_by.clone();
    if h.is_gateway() {
        // with an image bucket the gateway serves no image and is never asked for one
        if f.aws.image_bucket.is_none() && !info.has_image(&core.cfg.image_digest) {
            images::warm_gateway(g, h, &core.cfg.file.sandbox.image, &core.cfg.image_digest);
        }
        return (info, status, retire_by);
    }
    // a booting host is active once sandboxd answers (and JuiceFS is mounted when JuiceFS storage is active)
    let needs_jfs = !core.cfg.file.sandbox.storage.is_nvme_s3();
    if status == HostStatus::Booting && (!needs_jfs || a.jfs_mounted != Some(false)) {
        status = HostStatus::Active;
        info.active_at = Some(now);
        let boot_ms = now - h.created_at.unix_timestamp() * 1000;
        tracing::info!(host = %h.name, boot_ms, "host active");
        hosts::event(
            &core.pool,
            "active",
            Some(&h.name),
            None,
            serde_json::json!({"bootMs": boot_ms}),
        )
        .await;
        report.activated.push(h.name.clone());
        images::warm(g, h, &core.cfg.image_digest);
    }
    // JuiceFS gating (step 5) — skipped when running on local NVMe + S3 storage
    let jfs_down = needs_jfs && status == HostStatus::Active && a.jfs_mounted == Some(false);
    if jfs_down {
        if prev.and_then(|p| p.jfs_mounted) != Some(false) || info.jfs_unmounted_since.is_none() {
            tracing::error!(host = %h.name, "JuiceFS not mounted on an active host (no new sandboxes there)");
            hosts::event(&core.pool, "jfs-unmounted", Some(&h.name), None, serde_json::json!({})).await;
        }
        let since = *info.jfs_unmounted_since.get_or_insert(now);
        if h.kind == HostKind::Aws && now - since > ms(secs(f.jfs_retire_seconds)) {
            tracing::error!(host = %h.name, "JuiceFS not remounted: retiring the host");
            hosts::event(
                &core.pool,
                "jfs-retire",
                Some(&h.name),
                None,
                serde_json::json!({"since": since}),
            )
            .await;
            status = HostStatus::Retiring;
            retire_by = Some("system".into());
        }
    } else {
        if h.status == HostStatus::Active
            && a.jfs_mounted == Some(true)
            && prev.and_then(|p| p.jfs_mounted) == Some(false)
        {
            let down_ms = info.jfs_unmounted_since.map(|s| now - s);
            hosts::event(
                &core.pool,
                "jfs-mounted",
                Some(&h.name),
                None,
                serde_json::json!({"downMs": down_ms}),
            )
            .await;
        }
        info.jfs_unmounted_since = None;
    }
    let missing = missing_features(&f.cpu_features, &a.cpu_features);
    if !missing.is_empty() && matches!(status, HostStatus::Active | HostStatus::Booting) {
        tracing::error!(host = %h.name, missing = %missing.join(","), "host lacks CPU features of the pool: retiring");
        hosts::event(
            &core.pool,
            "retire",
            Some(&h.name),
            None,
            serde_json::json!({"missing": missing}),
        )
        .await;
        status = HostStatus::Retiring;
        retire_by = Some("system".into());
    }
    if status != HostStatus::Retiring
        && let Some(sig) = infra_pool::classify_host_signals(h.kind, a)
    {
        match sig.drain {
            HostDrain::Urgent => tracing::error!(host = %h.name, "{}", sig.message),
            HostDrain::Graceful | HostDrain::None => tracing::warn!(host = %h.name, "{}", sig.message),
        }
        let age_ms = now.saturating_sub(h.created_at.unix_timestamp() * 1000);
        if age_ms < infra_pool::EARLY_REBALANCE_MS {
            let sub = info.subnet_id.as_deref().unwrap_or(f.aws.subnet.as_str());
            let ity = info
                .instance_type
                .as_deref()
                .or(f.aws.instance_type.as_deref())
                .unwrap_or("default");
            let cd_ms = i64::try_from(f.aws.rebalance_cooldown_seconds.saturating_mul(1000)).unwrap_or(1_200_000);
            g.spot_cooldowns
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .record(sub, ity, now, cd_ms);
            tracing::warn!(
                host = %h.name,
                subnet = sub,
                instance_type = ity,
                age_ms,
                cooldown_s = f.aws.rebalance_cooldown_seconds,
                "early Spot signal; cooling down (AZ/subnet, instanceType) candidate"
            );
        }
        hosts::event(&core.pool, sig.event_kind, Some(&h.name), None, serde_json::json!({})).await;
        status = HostStatus::Retiring;
        retire_by = Some("system".into());
    }
    if status == HostStatus::Retiring && h.status != HostStatus::Retiring {
        report.retired.push(h.name.clone());
    }
    (info, status, retire_by)
}

/// 13.4 step 3: every reachable host's `ready` rows with no live claim and no `migrating_to` that it does not list
/// (or lists with `alive: false`) are lost `vanished`. Only rows ready before the heartbeat was asked count, and
/// none moved since (a heartbeat taken before a row became ready or moved cannot list it).
#[allow(clippy::too_many_lines)]
async fn vanished(
    g: &Gvisor,
    core: &Arc<Core>,
    listed: &HashMap<String, HostInfo>,
    t0: OffsetDateTime,
) -> Result<Vec<Uuid>, FabricError> {
    if listed.is_empty() {
        return Ok(Vec::new());
    }
    let rollback_enabled = core
        .cfg
        .file
        .fabric
        .checkpoints
        .as_ref()
        .is_some_and(|c| c.enabled && c.rollback_on_vanished);
    let names: Vec<String> = listed.keys().cloned().collect();
    let rows = core
        .pool
        .get()
        .await?
        .query(
            "select s.id, s.name, s.host from sandboxes s
             where s.status in ('ready', 'frozen') and s.host = any($1) and s.migrating_to is null
               and (s.task is null or s.task_until < now()) and s.ready_at < $2
               and not exists (select 1 from host_events e where e.sandbox_id = s.id
                               and e.kind in ('migration', 'migration-adopted') and e.at >= $2)",
            &[&names, &t0],
        )
        .await?;
    let mut out = Vec::new();
    for r in rows {
        let (id, name, host): (Uuid, String, String) = (r.try_get(0)?, r.try_get(1)?, r.try_get(2)?);
        let Some(info) = listed.get(&host) else { continue };
        let (gone, oom_kills) = match info.sandbox(&name) {
            None => (Some("not listed by its host"), 0),
            Some(s) if s.alive == Some(false) => {
                let oom = s.oom_kills.unwrap_or(0);
                if oom > 0 {
                    (Some("its host OOM-killed it"), oom)
                } else {
                    (Some("its host lists it as not alive"), 0)
                }
            }
            Some(_) => (None, 0),
        };
        if let Some(why) = gone {
            if rollback_enabled
                && oom_kills == 0
                && let Ok(Some(cp)) = crate::db::latest_checkpoint(&core.pool, id).await
            {
                let taken_rfc = cp
                    .taken_at
                    .format(&time::format_description::well_known::Rfc3339)
                    .unwrap_or_default();
                let frozen = crate::db::Frozen {
                    host: None,
                    bucket: Some(cp.bucket.clone()),
                    object: cp.ram_object.clone(),
                    key: cp.key_sealed.clone(),
                    frozen_at: Some(taken_rfc.clone()),
                    rollback_gen: Some(cp.generation),
                    rollback_taken_at: Some(taken_rfc.clone()),
                    transcript_cursor: Some(cp.transcript_cursor),
                };
                if let Ok(val) = serde_json::to_value(&frozen) {
                    let val_ref = &val;
                    let updated = aviary_pg::tx!(&core.pool, |t| -> Result<u64, aviary_pg::Error> {
                        let n = t
                            .execute(
                                "update sandboxes
                                 set status = 'frozen', host = null, phase = null, frozen = $2, frozen_until = now(),
                                     task = null, task_owner = null, task_until = null
                                 where id = $1 and status in ('ready', 'frozen')",
                                &[&id, val_ref],
                            )
                            .await?;
                        if n > 0 {
                            crate::db::bump(t, id).await?;
                        }
                        Ok(n)
                    })
                    .await?;
                    if updated > 0 {
                        g.rollbacks.inc();
                        tracing::error!(
                            event = "sandbox_rollback",
                            sandbox = %id,
                            host = %host,
                            rollback_gen = cp.generation,
                            taken_at = %taken_rfc,
                            transcript_cursor = cp.transcript_cursor,
                            why,
                            "sandbox vanished; triggering Tier-4 generational rollback thaw"
                        );
                        hosts::event(
                            &core.pool,
                            "rollback",
                            Some(&host),
                            Some(id),
                            serde_json::json!({
                                "why": why,
                                "gen": cp.generation,
                                "takenAt": taken_rfc,
                                "transcriptCursor": cp.transcript_cursor,
                            }),
                        )
                        .await;
                        core.wake_janitor.notify_one();
                        out.push(id);
                        continue;
                    }
                }
            }
            tracing::warn!(sandbox = %id, host = %host, why, oom_kills, "sandbox vanished");
            let detail = if oom_kills > 0 {
                serde_json::json!({"why": why, "oom_kills": oom_kills})
            } else {
                serde_json::json!({"why": why})
            };
            hosts::event(&core.pool, "vanished", Some(&host), Some(id), detail).await;
            sandboxes::request(core, id, ReleaseReason::Vanished, true, Some(why.to_owned())).await?;
            out.push(id);
        }
    }
    Ok(out)
}

/// 13.7: every non-gone sandbox on the host (or migrating to it with its source also gone) goes `gone`
/// (`host_lost`, `sandbox_lost`); an AWS host is then terminated.
///
/// # Errors
/// A database error.
pub async fn host_lost(g: &Gvisor, core: &Arc<Core>, h: &HostRow, reason: &str) -> Result<(), FabricError> {
    let name = h.name.clone();
    let gone_reason = format!("lost: {reason}");
    if h.kind == HostKind::Aws {
        core.pool
            .get()
            .await?
            .execute(
                "update hosts set status = 'gone', gone_at = now(), gone_reason = $2 where name = $1 and status <> 'gone'",
                &[&name, &gone_reason],
            )
            .await?;
        g.clients.forget(&name);
    }
    let ids: Vec<Uuid> = core
        .pool
        .get()
        .await?
        .query(
            "select id from sandboxes s where s.status <> 'gone'
               and (s.host = $1 or (s.migrating_to = $1 and (s.host is null or not exists
                    (select 1 from hosts h where h.name = s.host and h.status <> 'gone'))))",
            &[&name],
        )
        .await?
        .iter()
        .filter_map(|r| r.try_get(0).ok())
        .collect();
    for id in &ids {
        // nothing can be fetched from a lost host (platform 15.4): the row says so, and the release's destroy
        // does not spend 5 s asking
        crate::console::record_lost(core, *id).await;
        sandboxes::request(core, *id, ReleaseReason::HostLost, true, Some(reason.to_owned())).await?;
    }
    tracing::error!(host = %name, reason, sandboxes = ids.len(), "host lost");
    hosts::event(
        &core.pool,
        "host-lost",
        Some(&name),
        None,
        serde_json::json!({"reason": reason, "sandboxes": ids.len()}),
    )
    .await;
    if h.kind == HostKind::Aws {
        InfraPool::new(g, core).terminate_instance(h, &gone_reason).await;
    }
    Ok(())
}

/// The mesh peers of every fresh non-booting AWS host and the egress targets on the gateway (13.8).
async fn push_mesh_and_egress(g: &Gvisor, core: &Core) {
    let Ok(hosts) = hosts::live(&core.pool).await else {
        return;
    };
    let dead = secs(core.cfg.file.fabric.host_dead_seconds);
    let now = OffsetDateTime::now_utc();
    let aws: Vec<&HostRow> = hosts
        .iter()
        .filter(|h| h.kind == HostKind::Aws && h.status != HostStatus::Booting && h.fresh(now, dead))
        .collect();
    futures_util::future::join_all(aws.iter().map(|h| async {
        let peers = network::mesh_peers(h, &hosts);
        if let Ok(c) = g.client(h)
            && let Err(e) = c.set_peers(peers).await
        {
            tracing::warn!(host = %h.name, error = %e, "mesh peers");
        }
    }))
    .await;
    if let (Some(targets), Some(gw)) = (g.egress.targets(), hosts.iter().find(|h| h.is_gateway())) {
        // with no ready endpoints the last list is kept (the ops page shows the problem)
        if targets.is_empty() {
            tracing::warn!("no ready egress endpoints: the gateway keeps its last targets");
        } else if let Ok(c) = g.client(gw)
            && let Err(e) = c.set_egress(targets).await
        {
            tracing::warn!(error = %e, "egress targets");
        }
    }
}

/// Janitor step 8 (here, where the hosts' lists are): a name listed by a reachable host with no non-gone row, older
/// than 60 s, is destroyed there (`host_events` `orphan`).
async fn orphans(g: &Gvisor, core: &Core, beats: &[Beat]) -> Result<Vec<String>, FabricError> {
    let live: HashSet<String> = core
        .pool
        .get()
        .await?
        .query("select name from sandboxes where status <> 'gone'", &[])
        .await?
        .iter()
        .filter_map(|r| r.try_get(0).ok())
        .collect();
    let now = OffsetDateTime::now_utc();
    let mut out = Vec::new();
    for b in beats {
        let Some(a) = &b.answer else { continue };
        for s in &a.sandboxes {
            if live.contains(&s.name) {
                continue;
            }
            let created = OffsetDateTime::parse(&s.created_at, &time::format_description::well_known::Rfc3339).ok();
            if created.is_none_or(|c| age(now, c) < ORPHAN_AGE) {
                continue;
            }
            let Ok(c) = g.client(&b.host) else { continue };
            match c.delete(&s.name).await {
                Ok(_) => {
                    tracing::warn!(host = %b.host.name, sandbox = %s.name, "orphan destroyed");
                    hosts::event(
                        &core.pool,
                        "orphan",
                        Some(&b.host.name),
                        None,
                        serde_json::json!({"name": s.name}),
                    )
                    .await;
                    out.push(s.name.clone());
                }
                Err(e) => tracing::warn!(host = %b.host.name, sandbox = %s.name, error = %e, "orphan not destroyed"),
            }
        }
    }
    Ok(out)
}

/// The units each host carries (13.3).
async fn units(core: &Core, sizing: &Sizing) -> Result<HashMap<String, u32>, FabricError> {
    let s = *sizing;
    Ok(aviary_pg::tx!(&core.pool, |t| placement::units_in(t, &s).await).await?)
}

/// 13.6: an AWS host with no non-gone rows (none migrating to it either), not booting, older than
/// `minHostLifetimeSeconds` -> `TerminateInstances`, row `gone`. Decided under the placement lock, so no placement
/// lands on it meanwhile. An active host whose free slots are still needed to cover active warm typing hints,
/// waiting sandboxes, or `spareSlots` (`plan.need`) is kept even when `minHostLifetimeSeconds` is 0.
/// Background Spot consolidation (Step 9b):
/// - Phase B: if an Active Spot host already has free slots for an Active On-Demand host whose sandboxes are all
///   `ready` and past `migration.min_age_seconds`, mark the On-Demand host `retiring` (`spot-consolidation`) so
///   `moves()` live-migrates them onto Spot with zero disruption.
/// - Phase A: otherwise, when no host is booting or retiring and `spot_probe_seconds` has elapsed since the last
///   probe, try launching 1 transient Spot host (`LaunchMarket::SpotOnly`); if Spot is dry, keep On-Demand untouched.
#[allow(clippy::too_many_lines)]
async fn consolidate_to_spot(
    g: &Gvisor,
    core: &Core,
    infra: &InfraPool<'_>,
    sizing: &Sizing,
    units: &HashMap<String, u32>,
) -> Result<Launch, FabricError> {
    let f = &core.cfg.file.fabric;
    if !f.aws.spot || f.aws.spot_probe_seconds == 0 {
        return Ok(Launch::Planned);
    }
    let live = hosts::live(&core.pool).await?;
    let aws_hosts: Vec<&HostRow> = live.iter().filter(|h| h.kind == HostKind::Aws).collect();
    if aws_hosts.is_empty() {
        return Ok(Launch::Planned);
    }
    let min_age_ms = ms(secs(f.migration.min_age_seconds));
    let conn = core.pool.get().await?;

    // Active, non-draining On-Demand hosts with >= 1 sandbox where EVERY sandbox is ready & past min_age_seconds.
    let mut eligible_od: Vec<(&HostRow, u32)> = Vec::new();
    for &h in &aws_hosts {
        if !h.is_on_demand() || h.status != HostStatus::Active || h.drain_mode() != HostDrain::None {
            continue;
        }
        let u = units.get(&h.name).copied().unwrap_or(0);
        if u == 0 {
            continue;
        }
        let all_migratable: bool = conn
            .query_one(
                "select not exists(
                   select 1 from sandboxes s
                   where s.host = $1 and s.status <> 'gone'
                     and (s.status <> 'ready' or s.migrating_to is not null
                          or s.created_at > now() - $2::bigint * interval '1 millisecond')
                 )",
                &[&h.name, &min_age_ms],
            )
            .await?
            .get(0);
        if all_migratable {
            eligible_od.push((h, u));
        }
    }
    if eligible_od.is_empty() {
        return Ok(Launch::Planned);
    }

    // Phase B: if an Active, non-draining Spot host can absorb an eligible On-Demand host, retire On-Demand now.
    let fb = &f.aws.fallback_host;
    let default_slots = sizing
        .slots(
            i64::try_from(crate::config::parse_quantity(&fb.memory).unwrap_or(0)).unwrap_or(0),
            i64::try_from(crate::config::parse_quantity(&fb.reserve).unwrap_or(0)).unwrap_or(0),
            i32::try_from(fb.cpus).unwrap_or(1),
            None,
        )
        .max(1);
    let active_spot: Vec<(&HostRow, u32)> = aws_hosts
        .iter()
        .copied()
        .filter(|h| h.is_spot() && h.status == HostStatus::Active && h.drain_mode() == HostDrain::None)
        .map(|h| {
            let total = match (h.mem_total, h.mem_reserve, h.cpus) {
                (Some(mt), Some(mr), Some(c)) => sizing.slots(mt, mr, c, h.max_sandboxes),
                _ => default_slots,
            };
            let used = units.get(&h.name).copied().unwrap_or(0);
            (h, total.saturating_sub(used))
        })
        .collect();

    for (od, od_units) in &eligible_od {
        if let Some((sp, _)) = active_spot.iter().find(|(_, free)| *free >= *od_units) {
            let changed = conn
                .execute(
                    "update hosts set status = 'retiring', retire_by = 'spot-consolidation'
                     where name = $1 and status = 'active'",
                    &[&od.name],
                )
                .await?;
            if changed > 0 {
                tracing::info!(
                    on_demand = %od.name,
                    spot = %sp.name,
                    units = od_units,
                    "retiring On-Demand host for live migration onto Spot host"
                );
                hosts::event(
                    &core.pool,
                    "retire",
                    Some(&od.name),
                    None,
                    serde_json::json!({"reason": "spot-consolidation", "target": sp.name}),
                )
                .await;
            }
            return Ok(Launch::Planned);
        }
    }

    // Phase A: no Active Spot host can absorb yet; periodically probe Spot if no host is booting or retiring.
    let any_booting_or_retiring = aws_hosts
        .iter()
        .any(|h| h.status == HostStatus::Booting || h.drain_mode() != HostDrain::None);
    if any_booting_or_retiring {
        return Ok(Launch::Planned);
    }
    let probe_every = std::time::Duration::from_secs(f.aws.spot_probe_seconds);
    let due = {
        let mut last = g
            .last_spot_probe
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let due = last.is_none_or(|l| l.elapsed() >= probe_every);
        if due {
            *last = Some(tokio::time::Instant::now());
        }
        due
    };
    if !due {
        return Ok(Launch::Planned);
    }
    infra.launch_spot_consolidation().await
}

async fn release_empty(g: &Gvisor, core: &Core) -> Result<Option<String>, FabricError> {
    let min_life = ms(secs(core.cfg.file.fabric.min_host_lifetime_seconds));
    let sizing = Gvisor::sizing(&core.cfg);
    let dead = secs(core.cfg.file.fabric.host_dead_seconds);
    let needs_jfs = !core.cfg.file.sandbox.storage.is_nvme_s3();
    let cfg = &core.cfg;
    let gone = aviary_pg::tx!(&core.pool, |t| -> Result<Option<HostRow>, aviary_pg::Error> {
        t.execute(
            "select pg_advisory_xact_lock($1::int4, $2::int4)",
            &[&LOCK_CLASS, &LOCK_PLACE],
        )
        .await?;
        let Some(r) = t
            .query_opt(
                "select * from hosts h where h.kind = 'aws' and h.status in ('active', 'retiring')
                   and h.created_at < now() - $1::bigint * interval '1 millisecond'
                   and not exists (select 1 from sandboxes s where s.status <> 'gone'
                                   and (s.host = h.name or s.migrating_to = h.name))
                 order by h.created_at limit 1",
                &[&min_life],
            )
            .await?
        else {
            return Ok(None);
        };
        let h = HostRow::from_row(&r)?;
        if h.status == HostStatus::Active {
            let rules = placement::rules_in(t, sizing, dead, needs_jfs).await?;
            let plan = infra_pool::plan_in(t, cfg, &rules, true).await?;
            if plan.need > 0 {
                let host_slots = match (h.mem_total, h.mem_reserve, h.cpus) {
                    (Some(mt), Some(mr), Some(c)) => sizing.slots(mt, mr, c, h.max_sandboxes),
                    _ => plan.per_host,
                };
                if plan.available.saturating_sub(host_slots) < plan.need {
                    return Ok(None);
                }
            }
            // Keep a freshly-booted empty Spot consolidation host alive while an Active On-Demand host holds
            // sandboxes ready to live-migrate onto it.
            if h.is_spot() && cfg.file.fabric.aws.spot {
                let od_busy: bool = t
                    .query_one(
                        "select exists(
                           select 1 from hosts od
                           where od.kind = 'aws' and od.status = 'active'
                             and od.info->>'market' = 'on-demand'
                             and exists(select 1 from sandboxes s where s.host = od.name and s.status <> 'gone')
                         )",
                        &[],
                    )
                    .await?
                    .get(0);
                if od_busy {
                    return Ok(None);
                }
            }
        }
        let reason = if h.status == HostStatus::Active {
            "empty".to_owned()
        } else {
            format!("{}, empty", h.status.as_str())
        };
        t.execute(
            "update hosts set status = 'gone', gone_at = now(), gone_reason = $2 where name = $1",
            &[&h.name, &reason],
        )
        .await?;
        Ok(Some(h))
    })
    .await?;
    let Some(h) = gone else {
        return Ok(None);
    };
    let reason = if h.status == HostStatus::Active {
        "empty".to_owned()
    } else {
        format!("{}, empty", h.status.as_str())
    };
    g.clients.forget(&h.name);
    tracing::info!(host = %h.name, reason = %reason, "AWS host released");
    InfraPool::new(g, core).terminate_instance(&h, &reason).await;
    Ok(Some(h.name))
}

/// Step 2b / Step 10 (urgent drain): every sandbox (frozen or ready) on a host with [`HostDrain::Urgent`]
/// is immediately claimed for `Kind::Freeze` so its memory and scratch are evacuated to object storage before
/// the host terminates. Sandboxes are ordered largest-disk-first so multi-GiB disks (`> 15 GiB`) begin their
/// parallel S3 upload immediately at `t = 0s` of the 2-minute notice. Running sandboxes get `frozen_until = now()`
/// so `wake_due` thaws them onto a replacement host once eviction clears their host.
async fn evict_urgent_draining(core: &Arc<Core>) -> Result<(), FabricError> {
    let c = core.clone();
    let c = &c;
    let claimed = aviary_pg::tx!(&core.pool, |t| -> Result<
        Vec<(Uuid, bool, Option<u64>)>,
        aviary_pg::Error,
    > {
        t.execute(
            "select pg_advisory_xact_lock($1::int4, $2::int4)",
            &[&LOCK_CLASS, &LOCK_PLACE],
        )
        .await?;
        let live_hosts = hosts::live_in(t).await?;
        let urgent_hosts: Vec<HostRow> = live_hosts
            .into_iter()
            .filter(|h| h.drain_mode() == HostDrain::Urgent)
            .collect();
        if urgent_hosts.is_empty() {
            return Ok(Vec::new());
        }
        let urgent_names: Vec<String> = urgent_hosts.iter().map(|h| h.name.clone()).collect();
        let disk_by_name: HashMap<String, u64> = urgent_hosts
            .iter()
            .flat_map(|h| h.info.iter().flat_map(|i| i.sandboxes.iter()))
            .filter_map(|s| s.scratch_used.map(|b| (s.name.clone(), b)))
            .collect();
        let mut rows: Vec<(Uuid, String, String, Option<u64>)> = t
            .query(
                "select s.id, s.name, s.status from sandboxes s
                 where s.host = any($1)
                   and s.status in ('ready', 'frozen') and s.task is null
                   and s.migrating_to is null and s.release_pending is null",
                &[&urgent_names],
            )
            .await?
            .iter()
            .map(|r| {
                let name: String = r.get(1);
                let disk = disk_by_name.get(&name).copied();
                (r.get(0), name, r.get(2), disk)
            })
            .collect();
        // Largest disks start S3 emergency evacuation first so > 15 GiB sandboxes beat the 2-min Spot cutoff.
        rows.sort_by_key(|r| std::cmp::Reverse(r.3.unwrap_or(0)));
        let mut out = Vec::new();
        for (id, _name, st, disk) in rows {
            if tasks::take_in(t, c, id, Kind::Freeze).await? {
                let was_ready = st == "ready";
                if was_ready {
                    t.execute("update sandboxes set frozen_until = now() where id = $1", &[&id])
                        .await?;
                }
                out.push((id, was_ready, disk));
            }
        }
        Ok(out)
    })
    .await?;
    for (id, was_ready, disk) in claimed {
        let large = is_large_urgent_evict(disk);
        tracing::warn!(
            sandbox = %id,
            was_ready,
            scratch_used_bytes = disk.unwrap_or(0),
            large_disk_fallback = large,
            "evacuating sandbox from urgently draining host to object store"
        );
        tasks::run(core, Claim::adopt(core, id, Kind::Freeze));
    }
    Ok(())
}

/// Step 10 on a fabric that freezes: every frozen sandbox paused on an AWS host (past `minHostLifetimeSeconds`)
/// whose other rows are all frozen too gets its eviction (a `freeze` claim and task each). Decided under the
/// placement lock, so no placement lands on that host meanwhile.
async fn evict_lone_frozen(core: &Arc<Core>) -> Result<(), FabricError> {
    let min_life = ms(secs(core.cfg.file.fabric.min_host_lifetime_seconds));
    let c = core.clone();
    let c = &c;
    let claimed = aviary_pg::tx!(&core.pool, |t| -> Result<Vec<Uuid>, aviary_pg::Error> {
        t.execute(
            "select pg_advisory_xact_lock($1::int4, $2::int4)",
            &[&LOCK_CLASS, &LOCK_PLACE],
        )
        .await?;
        let ids: Vec<Uuid> = t
            .query(
                "select s.id from sandboxes s join hosts h on h.name = s.host
                 where s.status = 'frozen' and s.task is null
                   and h.kind = 'aws' and h.status in ('active', 'retiring')
                   and h.created_at < now() - $1::bigint * interval '1 millisecond'
                   and not exists (select 1 from sandboxes o where o.status not in ('gone', 'frozen')
                                   and (o.host = h.name or o.migrating_to = h.name))",
                &[&min_life],
            )
            .await?
            .iter()
            .map(|r| r.get(0))
            .collect();
        let mut out = Vec::new();
        for id in ids {
            if tasks::take_in(t, c, id, Kind::Freeze).await? {
                out.push(id);
            }
        }
        Ok(out)
    })
    .await?;
    for id in claimed {
        tracing::info!(sandbox = %id, "evicting a frozen sandbox: its host holds nothing running");
        tasks::run(core, Claim::adopt(core, id, Kind::Freeze));
    }
    Ok(())
}

/// A `ready` row the scaler may move.
#[derive(Clone, Debug)]
struct Movable {
    id: Uuid,
    name: String,
    host: String,
    image: Option<String>,
    memory: u64,
    created_at: OffsetDateTime,
    moved_at: i64,
}

/// Per-host concurrent migration limit for fast retiring drain, respecting `sandboxd.limits.maxMigrations`.
#[must_use]
fn fast_drain_cap(h: &HostRow) -> usize {
    h.max_migrations().clamp(1, FAST_DRAIN_PER_HOST)
}

/// Picks the fullest target slot with `free >= need`, not `exclude`, and with incoming migration headroom.
#[must_use]
fn pick_drain_target<'a>(
    slots: &'a [Slot],
    exclude: &str,
    need: u32,
    in_flight_in: &HashMap<String, usize>,
) -> Option<&'a Slot> {
    slots
        .iter()
        .filter(|s| {
            s.free >= need
                && s.host.name != exclude
                && in_flight_in.get(&s.host.name).copied().unwrap_or(0) < fast_drain_cap(&s.host)
        })
        .min_by(|a, b| a.free.cmp(&b.free).then_with(|| a.host.name.cmp(&b.host.name)))
}

/// `movable(s, from, to, retiring)` (13.10): no live claim and no pending release (the query), older than
/// `minAgeSeconds` (skipped for retiring hosts unless `directEgress` is enabled), the same gVisor release on both
/// hosts, the target has the image or it is the configured one (every host fetches that), scratch within
/// `maxScratchMib`, and, across kinds only, idle.
fn movable(cfg: &Config, s: &Movable, from: &HostRow, to: &HostRow, retiring: bool) -> bool {
    let m = &cfg.file.fabric.migration;
    let rebalanced = from.info.as_ref().is_some_and(|i| i.spot_rebalance);
    let skip_min_age = retiring && (!cfg.file.fabric.direct_egress || rebalanced);
    if !skip_min_age && age(OffsetDateTime::now_utc(), s.created_at) < secs(m.min_age_seconds) {
        return false;
    }
    if from.gvisor_release() != to.gvisor_release() || from.gvisor_release().is_none() {
        return false;
    }
    let image_ok = s.image.as_deref().is_none_or(|i| {
        bare_digest(i) == bare_digest(&cfg.image_digest) || to.info.as_ref().is_some_and(|x| x.has_image(i))
    });
    if !image_ok {
        return false;
    }
    // the stop of a full scratch's checksummed final delta (13.10). Unknown (a sandboxd that does not report it,
    // which also predates the checksummed delta, or a scratch that is not mounted, whose size nobody knows) is not
    // movable while the bound is on. The figure is the source's last listing (sandboxd reads it at each listing);
    // what the scratch grows during the send's live rounds is not bounded here.
    if m.max_scratch_mib > 0 {
        let scratch = from
            .info
            .as_ref()
            .and_then(|i| i.sandbox(&s.name))
            .and_then(|x| x.scratch_used);
        if scratch.is_none_or(|b| b > u64::from(m.max_scratch_mib) << 20) {
            return false;
        }
    }
    if from.kind != to.kind {
        let usage = from
            .info
            .as_ref()
            .and_then(|i| i.sandbox(&s.name))
            .map_or(1.0, |x| x.cpu_usage);
        if usage > m.idle_cpu {
            return false;
        }
    }
    true
}

/// Steps 11 and 12: concurrent moves off draining hosts (longest idle first, up to `fast_drain_cap` per host),
/// else at most one packing move.
#[allow(clippy::too_many_lines)]
async fn moves(g: &Gvisor, core: &Arc<Core>, sizing: &Sizing) -> Result<Vec<(Uuid, String, String)>, FabricError> {
    let f = &core.cfg.file.fabric;
    let dead = secs(f.host_dead_seconds);
    let needs_jfs = !core.cfg.file.sandbox.storage.is_nvme_s3();
    let rules = aviary_pg::tx!(&core.pool, |t| placement::rules_in(t, *sizing, dead, needs_jfs).await).await?;
    let mut slots: Vec<Slot> = aviary_pg::tx!(&core.pool, |t| placement::slots_in(t, &rules).await).await?;
    let hosts = hosts::live(&core.pool).await?;
    let mut in_flight_out: HashMap<String, usize> = HashMap::new();
    let mut in_flight_in: HashMap<String, usize> = HashMap::new();
    for r in core
        .pool
        .get()
        .await?
        .query(
            "select host, migrating_to from sandboxes where status <> 'gone' and migrating_to is not null",
            &[],
        )
        .await?
    {
        if let Some(src) = r.try_get::<_, Option<String>>(0)? {
            *in_flight_out.entry(src).or_default() += 1;
        }
        if let Some(dst) = r.try_get::<_, Option<String>>(1)? {
            *in_flight_in.entry(dst).or_default() += 1;
        }
    }
    let rows: Vec<Movable> = core
        .pool
        .get()
        .await?
        .query(
            "select s.id, s.name, s.host, s.image, s.memory_bytes, s.created_at,
                    (select max(e.at) from host_events e where e.sandbox_id = s.id and e.kind in ('migration', 'migration-adopted'))
             from sandboxes s
             where s.status = 'ready' and s.host is not null and s.migrating_to is null and s.release_pending is null
               and (s.task is null or s.task_until < now())
             order by s.last_active_at",
            &[],
        )
        .await?
        .iter()
        .map(|r| {
            Ok(Movable {
                id: r.try_get(0)?,
                name: r.try_get(1)?,
                host: r.try_get(2)?,
                image: r.try_get(3)?,
                memory: u64::try_from(r.try_get::<_, i64>(4)?).unwrap_or(0),
                created_at: r.try_get(5)?,
                moved_at: r
                    .try_get::<_, Option<OffsetDateTime>>(6)?
                    .map_or(0, |t| i64::try_from(t.unix_timestamp_nanos() / 1_000_000).unwrap_or(0)),
            })
        })
        .collect::<Result<_, aviary_pg::Error>>()?;
    let host = |n: &str| hosts.iter().find(|h| h.name == n);

    // 11. fast drain off retiring hosts (concurrent migrations up to host max_migrations; skip urgent hosts when
    // freezing is enabled because step 2b evacuates them directly to object storage).
    let mut started = Vec::new();
    for from in hosts.iter().filter(|h| match h.drain_mode() {
        HostDrain::Graceful => true,
        HostDrain::Urgent => !g.freezes(),
        HostDrain::None => false,
    }) {
        let cap = fast_drain_cap(from);
        for s in rows.iter().filter(|s| s.host == from.name) {
            if in_flight_out.get(&from.name).copied().unwrap_or(0) >= cap {
                break;
            }
            let need = sizing.size(s.memory);
            let Some(to) = pick_drain_target(&slots, &from.name, need, &in_flight_in) else {
                break;
            };
            let to_name = to.host.name.clone();
            if !movable(&core.cfg, s, from, &to.host, true) {
                continue;
            }
            if start_migration(g, core, s.id, &from.name, &to_name, "retiring").await? {
                if let Some(slot) = slots.iter_mut().find(|x| x.host.name == to_name) {
                    slot.used += need;
                    slot.free = slot.free.saturating_sub(need);
                }
                *in_flight_out.entry(from.name.clone()).or_default() += 1;
                *in_flight_in.entry(to_name.clone()).or_default() += 1;
                started.push((s.id, from.name.clone(), to_name));
            }
        }
    }
    if !started.is_empty() {
        return Ok(started);
    }

    // 12. packing over active, fresh, non-draining hosts (at most one move per pass)
    let now = OffsetDateTime::now_utc();
    let active: Vec<&HostRow> = hosts
        .iter()
        .filter(|h| {
            h.kind == HostKind::Aws
                && h.status == HostStatus::Active
                && h.drain_mode() == HostDrain::None
                && h.fresh(now, dead)
        })
        .collect();
    let pack_hosts: Vec<PackHost> = active
        .iter()
        .map(|h| PackHost {
            name: h.name.clone(),
            slots: sizing.host_slots(h),
            open: !sizing.under_pressure(h) && h.jfs_ok() && rules.placeable(h, now),
        })
        .collect();
    let pack: Vec<PackSandbox> = rows
        .iter()
        .filter(|s| active.iter().any(|h| h.name == s.host))
        .map(|s| PackSandbox {
            id: s.id.to_string(),
            host: s.host.clone(),
            size: sizing.size(s.memory),
            moved_at: s.moved_at,
        })
        .collect();
    let plan = plan_packing(&pack_hosts, &pack);
    for m in &plan {
        let (Some(s), Some(from), Some(to)) = (
            rows.iter().find(|r| r.id.to_string() == m.id),
            host(&m.from),
            host(&m.to),
        ) else {
            continue;
        };
        if !movable(&core.cfg, s, from, to, false) {
            continue;
        }
        hosts::event(
            &core.pool,
            "pack",
            Some(&from.name),
            Some(s.id),
            serde_json::json!({"to": to.name, "moves": plan.len(),
                               "plan": plan.iter().map(|x| format!("{}->{}", x.from, x.to)).collect::<Vec<_>>()}),
        )
        .await;
        if start_migration(g, core, s.id, &from.name, &to.name, "packing").await? {
            started.push((s.id, from.name.clone(), to.name.clone()));
            return Ok(started);
        }
    }
    Ok(started)
}

/// Starts a live migration (13.10 step 1): in one transaction under the placement lock, takes the row's `migrate`
/// claim (the row still `ready` on `from`, nothing pending), checks the target still has room, and records the
/// intent (`migrating_to`, `migration_started_at`, event `migration-start`); then hands the task to this replica.
///
/// # Errors
/// A database error.
pub async fn start_migration(
    g: &Gvisor,
    core: &Arc<Core>,
    id: Uuid,
    from: &str,
    to: &str,
    reason: &str,
) -> Result<bool, FabricError> {
    if core.is_draining() {
        return Ok(false);
    }
    let sizing = Gvisor::sizing(&core.cfg);
    let dead = secs(core.cfg.file.fabric.host_dead_seconds);
    let needs_jfs = !core.cfg.file.sandbox.storage.is_nvme_s3();
    let (from_s, to_s, reason_s) = (from.to_owned(), to.to_owned(), reason.to_owned());
    let c = core.clone();
    // borrowed: the transaction may run more than once (aviary_pg::tx!)
    let (from_s, to_s, reason_s, c) = (&from_s, &to_s, &reason_s, &c);
    let took = aviary_pg::tx!(&core.pool, |t| -> Result<bool, aviary_pg::Error> {
        t.execute(
            "select pg_advisory_xact_lock($1::int4, $2::int4)",
            &[&LOCK_CLASS, &LOCK_PLACE],
        )
        .await?;
        let Some(r) = t
            .query_opt(
                "select memory_bytes from sandboxes where id = $1 and status = 'ready' and host = $2
                   and migrating_to is null and release_pending is null for update",
                &[&id, &from_s],
            )
            .await?
        else {
            return Ok(false);
        };
        let need = sizing.size(u64::try_from(r.try_get::<_, i64>(0)?).unwrap_or(0));
        let rules = placement::rules_in(t, sizing, dead, needs_jfs).await?;
        let room = placement::slots_in(t, &rules)
            .await?
            .iter()
            .any(|s| s.host.name == *to_s && s.free >= need);
        if !room || !tasks::take_in(t, c, id, Kind::Migrate).await? {
            return Ok(false);
        }
        t.execute(
            "update sandboxes set migrating_to = $2, migration_started_at = now() where id = $1",
            &[&id, &to_s],
        )
        .await?;
        crate::db::bump(t, id).await?;
        t.execute(
            "insert into host_events (kind, host, sandbox_id, data) values ('migration-start', $1, $2, $3)",
            &[
                &from_s,
                &id,
                &serde_json::json!({"from": from_s, "to": to_s, "reason": reason_s}),
            ],
        )
        .await?;
        Ok(true)
    })
    .await?;
    if took {
        g.fresh_migrations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id);
        tasks::run(core, Claim::adopt(core, id, Kind::Migrate));
    }
    Ok(took)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::fabric::hosts::InfoSandbox;

    fn test_config(edit: impl FnOnce(&mut serde_json::Value)) -> Config {
        let mut v: serde_json::Value = serde_json::from_str(include_str!("../../tests/fixtures/hermit.json")).unwrap();
        edit(&mut v);
        Config::from_parts(serde_json::from_value(v).unwrap(), "i", "r", "t").unwrap()
    }

    fn test_host(name: &str, status: HostStatus, max_migrations: Option<u32>, scratch_used: Option<u64>) -> HostRow {
        HostRow {
            name: name.into(),
            kind: HostKind::Aws,
            url: String::new(),
            wg_ip: "198.19.0.10".parse().unwrap(),
            wg_public_key: None,
            instance_id: None,
            private_ip: None,
            status,
            retire_by: None,
            max_sandboxes: None,
            mem_total: Some(16 << 30),
            mem_reserve: Some(1 << 30),
            cpus: Some(4),
            info: Some(HostInfo {
                gvisor_release: "r1".into(),
                max_migrations,
                sandboxes: vec![InfoSandbox {
                    name: "sbx-1".into(),
                    scratch_used,
                    ..InfoSandbox::default()
                }],
                ..HostInfo::default()
            }),
            created_at: OffsetDateTime::now_utc(),
            last_seen_at: Some(OffsetDateTime::now_utc()),
            empty_since: None,
        }
    }

    #[test]
    fn helpers() {
        assert_eq!(
            gateway_ip("https://10.99.0.1:7443"),
            Some("10.99.0.1".parse().unwrap_or(IpAddr::from([0, 0, 0, 0])))
        );
        assert_eq!(gateway_ip("https://[fd00::1]:7443/x"), "fd00::1".parse().ok());
        assert_eq!(gateway_ip("https://sandboxd:7443"), None);
        assert_eq!(missing_features("sse4_2, avx2", "fpu,sse4_2"), vec!["avx2".to_owned()]);
        assert_eq!(missing_features("", "fpu"), Vec::<String>::new());
        let r = Report {
            gateway_up: true,
            ..Report::default()
        };
        assert!(r.is_quiet());
    }

    #[test]
    fn fast_drain_skips_min_age_on_retiring_hosts_unless_direct_egress() {
        let cfg = test_config(|v| {
            v["fabric"]["migration"]["minAgeSeconds"] = serde_json::json!(300);
            v["fabric"]["directEgress"] = serde_json::json!(false);
        });
        let from = test_host("aws-a", HostStatus::Retiring, Some(4), Some(10 << 20));
        let to = test_host("aws-b", HostStatus::Active, Some(4), None);
        let young = Movable {
            id: Uuid::now_v7(),
            name: "sbx-1".into(),
            host: "aws-a".into(),
            image: None,
            memory: 1 << 30,
            created_at: OffsetDateTime::now_utc(),
            moved_at: 0,
        };
        // Normal packing respects minAgeSeconds
        assert!(!movable(&cfg, &young, &from, &to, false));
        // Retiring host skips minAgeSeconds so fast drain does not stall on young sandboxes
        assert!(movable(&cfg, &young, &from, &to, true));

        // Still respects scratch_used cap even on retiring hosts
        let big_scratch = test_host("aws-a", HostStatus::Retiring, Some(4), Some(900 << 20));
        assert!(!movable(&cfg, &young, &big_scratch, &to, true));

        // Still respects gvisor_release mismatch even on retiring hosts
        let mut diff_rel = to.clone();
        diff_rel.info.as_mut().unwrap().gvisor_release = "r2".into();
        assert!(!movable(&cfg, &young, &from, &diff_rel, true));

        // When directEgress is enabled, minAgeSeconds is still honored on retiring hosts
        let direct_cfg = test_config(|v| {
            v["fabric"]["migration"]["minAgeSeconds"] = serde_json::json!(300);
            v["fabric"]["directEgress"] = serde_json::json!(true);
        });
        assert!(!movable(&direct_cfg, &young, &from, &to, true));
    }

    #[test]
    fn pick_drain_target_respects_max_migrations_and_capacity() {
        let slots = vec![
            Slot {
                host: test_host("aws-a", HostStatus::Active, Some(2), None),
                used: 3,
                free: 2,
            },
            Slot {
                host: test_host("aws-b", HostStatus::Active, Some(4), None),
                used: 1,
                free: 4,
            },
        ];
        let mut in_flight = HashMap::new();
        // Fullest host with room and headroom is aws-a
        assert_eq!(
            pick_drain_target(&slots, "aws-retiring", 1, &in_flight)
                .unwrap()
                .host
                .name,
            "aws-a"
        );
        // Once aws-a hits its max_migrations (2), fast drain spills onto aws-b
        in_flight.insert("aws-a".into(), 2);
        assert_eq!(
            pick_drain_target(&slots, "aws-retiring", 1, &in_flight)
                .unwrap()
                .host
                .name,
            "aws-b"
        );
        // Once aws-b also hits cap (4), no target is available until one completes
        in_flight.insert("aws-b".into(), 4);
        assert!(pick_drain_target(&slots, "aws-retiring", 1, &in_flight).is_none());
    }

    #[test]
    fn urgent_spot_eviction_policy_flags_large_disks_and_requires_freezing() {
        assert!(!prefer_urgent_s3_evict(HostDrain::Graceful, true));
        assert!(!prefer_urgent_s3_evict(HostDrain::Urgent, false));
        assert!(prefer_urgent_s3_evict(HostDrain::Urgent, true));
        assert!(!is_large_urgent_evict(None));
        assert!(!is_large_urgent_evict(Some(15 << 30)));
        assert!(is_large_urgent_evict(Some((15 << 30) + 1)));
    }
}
