//! Freezing (jarvis4 docs/PLAN-fabric.md, Deyao 2026-11-18). The `freeze` task moves a sandbox one step along:
//!
//! - a `ready` sandbox is paused where it runs (`runsc pause`, its memory and processes kept) and the row goes
//!   `frozen` with its host and address kept, so a thaw there is a start whose create step resumes it (`starts.rs`,
//!   [`crate::fabric::Fabric::resume`]);
//! - a `frozen` sandbox still on its host is evicted: recorded into the bucket (`sandboxd freeze`, sealed under a key
//!   of its own) and deleted there; the row stays `frozen` with no host, and its thaw restores it on any host
//!   ([`crate::fabric::Fabric::thaw`]).
//!
//! When to evict is never this task's decision: the repacking decides it ([`crate::fabric::packing`]) and takes the
//! claim. A host that dies takes its paused sandboxes with it (they are lost as any sandbox of it is: a release, the
//! files kept).

use std::sync::Arc;

use hermit_api::sandbox::{ReleaseReason, SandboxState};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::Core;
use crate::db::{self, Frozen, SandboxRow};
use crate::fabric::CreateError;
use crate::fabric::ec2::Ec2;
use crate::fabric::freezekey::FreezeKey;
use crate::fabric::hosts::{self, HostDrain, HostStatus};
use crate::fabric::sandboxd::{self, Clients};
use crate::sandboxes;
use crate::tasks::{self, Claim};

/// What the task works with (the fabric's own parts).
pub struct Parts {
    pub clients: Clients,
    pub ec2: Option<Arc<dyn Ec2>>,
    pub key: Option<FreezeKey>,
    pub long_pauses: prometheus_client::metrics::counter::Counter,
}

impl std::fmt::Debug for Parts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Parts").finish_non_exhaustive()
    }
}

/// The objects of a frozen image: its memory, its scratch manifest/archive, and its per-sandbox chunk store prefix
/// (`frozen/<sandbox>/chunks/*`) for incremental 4 MiB LZ4 block-image scratch checkpoints and thaws.
#[must_use]
pub fn objects(object: &str) -> Vec<String> {
    let mut keys = vec![object.to_owned(), format!("{object}.scratch")];
    if let Some((prefix, _)) = object.rsplit_once('/') {
        keys.push(format!("{prefix}/chunks/*"));
    }
    keys
}

/// A new eviction's object for sandbox `id`: `frozen/<sandbox>/<freeze id>`.
#[must_use]
pub fn new_object(id: Uuid) -> String {
    format!("frozen/{id}/{}", Uuid::new_v4().simple())
}

/// What became of one step.
enum Done {
    /// The row moved on (or had nothing to do); the claim is cleared with the row's update.
    Moved,
    /// Not moved, the sandbox as it was (still running, or still paused there): the claim is cleared.
    Kept(String),
    /// Lost after it stopped: the sandbox is gone from its host; its files stay. Released forced.
    Lost(String),
}

/// The `freeze` task of a claim this replica holds.
pub async fn freeze(core: &Arc<Core>, claim: &Claim, parts: &Parts) {
    let row = match db::load(&core.pool, claim.id).await {
        Ok(Some(r)) if r.task.as_deref() == Some("freeze") && r.task_owner.as_deref() == Some(claim.owner.as_str()) => {
            r
        }
        Ok(_) => return,
        Err(e) => {
            tracing::warn!(sandbox = %claim.id, error = %e, "freeze: the row was not read (the takeover resumes it)");
            return;
        }
    };
    let done = match (row.status, row.frozen.as_ref().and_then(|f| f.host.clone())) {
        (SandboxState::Ready, _) => pause(core, claim, parts, &row).await,
        (SandboxState::Frozen, Some(host)) => evict(core, claim, parts, &row, &host).await,
        _ => Ok(Done::Kept("nothing to freeze or evict".into())),
    };
    match done {
        Ok(Done::Moved) => {}
        Ok(Done::Kept(why)) => {
            tracing::info!(sandbox = %row.id, why, "freeze step not taken (claim cleared)");
            let _ = tasks::clear(core, claim).await;
        }
        Ok(Done::Lost(why)) => {
            tracing::warn!(sandbox = %row.id, why, "frozen sandbox lost (released, its files kept)");
            let _ = tasks::clear(core, claim).await;
            let _ = sandboxes::request(core, row.id, ReleaseReason::Vanished, true, Some(db::clip(&why, 200))).await;
        }
        Err(e) => {
            tracing::warn!(sandbox = %row.id, error = %e, "freeze step failed (claim cleared)");
            let _ = tasks::clear(core, claim).await;
        }
    }
}

/// sandboxd's 404 for a sandbox it does not run, as opposed to a host on a sandboxd that predates the route (its 404
/// says nothing of the sandbox: the sandbox is kept as it is, never ended for it).
fn not_here(body: &str) -> bool {
    body.contains("is not running here")
}

fn unreachable(e: impl std::fmt::Display) -> CreateError {
    CreateError::Unreachable(e.to_string())
}

async fn client_of(core: &Core, clients: &Clients, host: &str) -> Result<sandboxd_api::Client, CreateError> {
    let h = hosts::get(&core.pool, host)
        .await
        .map_err(unreachable)?
        .filter(|h| h.status != HostStatus::Gone)
        .ok_or_else(|| CreateError::Failed {
            class: "host_gone".into(),
            message: format!("the sandbox's host ({host}) is gone"),
        })?;
    clients.of(&h).map_err(|e| sandboxd::create_error(&e))
}

fn now_rfc3339() -> String {
    OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

/// The row as it is now, to the live view (what magpie's feed and the apps show).
async fn show(core: &Core, id: Uuid) {
    if let Ok(Some(r)) = db::load(&core.pool, id).await {
        core.live.apply(&r);
    }
}

/// Writes the row under the claim (the claim cleared with it); `false` when the claim was not ours any more.
async fn record(core: &Core, claim: &Claim, sql: &str, frozen: &Frozen) -> Result<bool, CreateError> {
    let json = serde_json::to_value(frozen).map_err(unreachable)?;
    let n = core
        .pool
        .get()
        .await
        .map_err(unreachable)?
        .execute(sql, &[&claim.id, &claim.owner, &json])
        .await
        .map_err(unreachable)?;
    Ok(n == 1)
}

async fn pause(core: &Arc<Core>, claim: &Claim, parts: &Parts, row: &SandboxRow) -> Result<Done, CreateError> {
    let Some(host) = row.host.clone() else {
        return Ok(Done::Kept("no host".into()));
    };
    let evict_now = hosts::get(&core.pool, &host)
        .await
        .ok()
        .flatten()
        .is_some_and(|h| h.drain_mode() == HostDrain::Urgent);
    let client = client_of(core, &parts.clients, &host).await?;
    match client.pause(&row.name).await {
        Ok(_) => {}
        Err(sandboxd_api::Error::Status { status: 404, body }) if not_here(&body) => return Ok(Done::Lost(body)),
        Err(e) => return Ok(Done::Kept(e.to_string())),
    }
    let frozen = Frozen {
        host: Some(host.clone()),
        bucket: None,
        object: String::new(),
        key: String::new(),
        frozen_at: Some(now_rfc3339()),
        ..Frozen::default()
    };
    let sql = if evict_now {
        "update sandboxes set status = 'frozen', phase = null, slot_claimed = false, frozen = $3
         where id = $1 and task = 'freeze' and task_owner = $2 and status = 'ready'"
    } else {
        "update sandboxes set status = 'frozen', phase = null, slot_claimed = false, frozen = $3,
           task = null, task_owner = null, task_until = null
         where id = $1 and task = 'freeze' and task_owner = $2 and status = 'ready'"
    };
    let ours = record(core, claim, sql, &frozen).await?;
    if !ours {
        // another task took the row meanwhile: what it does next finds the sandbox paused, so resume it
        let _ = client.resume(&row.name).await;
        return Ok(Done::Moved);
    }
    tracing::info!(sandbox = %row.id, host = %host, evict_now, "sandbox frozen (paused where it runs)");
    show(core, row.id).await;
    if evict_now {
        let mut paused = row.clone();
        paused.status = SandboxState::Frozen;
        paused.frozen = Some(frozen);
        return evict(core, claim, parts, &paused, &host).await;
    }
    Ok(Done::Moved)
}

async fn evict(
    core: &Arc<Core>,
    claim: &Claim,
    parts: &Parts,
    row: &SandboxRow,
    host: &str,
) -> Result<Done, CreateError> {
    let (Some(cfg), Some(key), Some(ec2)) = (&core.cfg.file.fabric.freeze, &parts.key, &parts.ec2) else {
        return Ok(Done::Kept("this fabric does not freeze".into()));
    };
    let client = client_of(core, &parts.clients, host).await?;
    if let Some((ws_bucket, ws_region)) = core.cfg.file.sandbox.storage.nvme_s3() {
        let arch_key = crate::nvme_workspaces::workspace_archive_key(row.conversation_id);
        let manifest_key = crate::nvme_workspaces::workspace_manifest_key(row.conversation_id);
        let ws_creds = ec2
            .object_credentials(ws_bucket, &[arch_key.clone(), manifest_key.clone()], true)
            .await
            .map_err(|e| unreachable(format!("credentials for workspace sync before freeze: {e}")))?;
        let ws_req = sandboxd_api::WorkspaceTransfer {
            object: format!("s3://{ws_bucket}/{arch_key}"),
            manifest_object: Some(format!("s3://{ws_bucket}/{manifest_key}")),
            region: ws_region.unwrap_or(core.cfg.file.fabric.aws.region.as_str()).to_owned(),
            access_key_id: ws_creds.access_key_id,
            secret_access_key: ws_creds.secret_access_key,
            session_token: ws_creds.session_token,
        };
        match client.workspace_sync(&row.name, &ws_req).await {
            Ok(res) => {
                tracing::info!(sandbox = %row.id, host, ms = res.ms, "local NVMe workspace synced before freeze");
            }
            Err(sandboxd_api::Error::Status { status: 404, .. }) => {}
            Err(e) => return Ok(Done::Kept(format!("workspace sync before freeze: {e}"))),
        }
    }
    let object = new_object(row.id);
    let creds = ec2
        .object_credentials(&cfg.bucket, &objects(&object), true)
        .await
        .map_err(|e| unreachable(format!("credentials for the frozen image: {e}")))?;
    let (hex, sealed) = key.fresh(row.id).map_err(unreachable)?;
    let req = sandboxd_api::Frozen {
        object: format!("s3://{}/{object}", cfg.bucket),
        region: core.cfg.file.fabric.aws.region.clone(),
        access_key_id: creds.access_key_id,
        secret_access_key: creds.secret_access_key,
        session_token: creds.session_token,
        key: hex,
    };
    match client.freeze(&row.name, &req).await {
        Ok(stats) => {
            tracing::info!(sandbox = %row.id, host, ms = stats.ms, memory_ms = stats.memory_ms, scratch_ms = stats.scratch_ms, "frozen sandbox evicted to the bucket");
            if stats.ms > 1000 && row.frozen_until.is_some_and(|u| u <= time::OffsetDateTime::now_utc()) {
                parts.long_pauses.inc();
                tracing::error!(
                    event = "sandbox_pause_over_1s",
                    sandbox = %row.id,
                    host,
                    pause_ms = stats.ms,
                    reason = "spot_evict",
                    "active sandbox paused > 1s during Spot eviction to S3"
                );
                hosts::event(
                    &core.pool,
                    "pause-over-1s",
                    Some(host),
                    Some(row.id),
                    serde_json::json!({"pauseMs": stats.ms, "reason": "spot_evict"}),
                )
                .await;
            }
        }
        // 409: not recorded, still paused there
        Err(sandboxd_api::Error::Status { status: 409, body }) => return Ok(Done::Kept(body)),
        Err(sandboxd_api::Error::Status { status: 404, body }) if not_here(&body) => return Ok(Done::Lost(body)),
        Err(sandboxd_api::Error::Status { status: 502, body }) => return Ok(Done::Lost(body)),
        // no answer: it may have gone either way; the row stays as it was and the next eviction asks again (a
        // sandbox no longer listed by its host is then found vanished)
        Err(e) => return Ok(Done::Kept(e.to_string())),
    }
    let frozen = Frozen {
        host: None,
        bucket: Some(cfg.bucket.clone()),
        object,
        key: sealed,
        frozen_at: row
            .frozen
            .as_ref()
            .and_then(|f| f.frozen_at.clone())
            .or_else(|| Some(now_rfc3339())),
        ..Frozen::default()
    };
    record(
        core,
        claim,
        "update sandboxes set host = null, frozen = $3, task = null, task_owner = null, task_until = null
         where id = $1 and task = 'freeze' and task_owner = $2 and status = 'frozen'",
        &frozen,
    )
    .await?;
    show(core, row.id).await;
    // Signal the janitor immediately when using normal schedules so urgently evacuated sandboxes
    // (`frozen_until <= now()`) thaw right away instead of waiting up to 30 s, while manual tests
    // (`timings.janitor = 3600 s`) keep deterministic observation of the evicted state.
    if core.timings.janitor < std::time::Duration::from_secs(600) {
        core.wake_janitor.notify_one();
    }
    if let Err(e) = crate::fabric::gvisor::push_gateway_peers(&parts.clients, core).await {
        tracing::warn!(sandbox = %row.id, error = %e, "gateway peers after an eviction (the next pass pushes them)");
    }
    Ok(Done::Moved)
}

/// Allocates the S3 object prefix for generational checkpoint `gen` of sandbox `id`.
/// Uses the `frozen/{id}/` prefix so it is authorized by the freeze bucket IAM policy (`frozen/*`) and shares
/// the per-sandbox incremental chunk store (`frozen/{id}/chunks/*`) with freeze/evict.
#[must_use]
pub fn checkpoint_object(id: Uuid, generation: i64) -> String {
    format!("frozen/{id}/gen-{generation}-{}", Uuid::new_v4().simple())
}

/// Exponential backoff after consecutive background generational checkpoint failures: 2m -> 5m -> 15m.
#[must_use]
pub const fn checkpoint_backoff(consecutive_failures: u32) -> std::time::Duration {
    match consecutive_failures {
        0 => std::time::Duration::ZERO,
        1 => std::time::Duration::from_secs(120),
        2 => std::time::Duration::from_secs(300),
        _ => std::time::Duration::from_secs(900),
    }
}

#[derive(Debug, Clone, Copy)]
struct CheckpointFailure {
    consecutive: u32,
    next_allowed_at: std::time::Instant,
}

/// Tracks in-flight background generational checkpoints (max 2 concurrent) and per-sandbox failure backoff so a
/// failing checkpoint never storms gVisor every scaler tick.
#[derive(Debug, Default)]
pub struct CheckpointTracker {
    in_flight: std::collections::HashSet<Uuid>,
    failures: std::collections::HashMap<Uuid, CheckpointFailure>,
}

impl CheckpointTracker {
    /// Reserves a slot for `id` if under the concurrency cap, not already running, and not in failure backoff.
    pub fn try_begin(&mut self, id: Uuid, now: std::time::Instant) -> bool {
        if self.in_flight.len() >= 2 || self.in_flight.contains(&id) {
            return false;
        }
        if self.failures.get(&id).is_some_and(|f| now < f.next_allowed_at) {
            return false;
        }
        self.in_flight.insert(id);
        true
    }

    /// Releases the in-flight slot for `id`, resetting backoff on commit or advancing exponential backoff on failure.
    /// Returns the backoff duration applied on failure (`None` on success).
    pub fn finish(&mut self, id: Uuid, ok: bool, now: std::time::Instant) -> Option<std::time::Duration> {
        self.in_flight.remove(&id);
        if ok {
            self.failures.remove(&id);
            return None;
        }
        let consecutive = self.failures.get(&id).map_or(1, |f| f.consecutive.saturating_add(1));
        let wait = checkpoint_backoff(consecutive);
        self.failures.insert(
            id,
            CheckpointFailure {
                consecutive,
                next_allowed_at: now + wait,
            },
        );
        if self.failures.len() > 256 {
            let cutoff = now.checked_sub(std::time::Duration::from_secs(3600));
            if let Some(cutoff) = cutoff {
                self.failures.retain(|k, v| *k == id || v.next_allowed_at >= cutoff);
            }
        }
        Some(wait)
    }
}

/// Spawns non-blocking background generational checkpoints (Priority 1E Tier 4) for up to 2 `ready` sandboxes whose
/// latest committed checkpoint is missing or older than `checkpoints.interval_seconds`.
pub async fn schedule_checkpoints(
    core: &Arc<Core>,
    clients: &Clients,
    ec2: Option<&Arc<dyn Ec2>>,
    key: Option<&FreezeKey>,
    tracker: &Arc<std::sync::Mutex<CheckpointTracker>>,
) -> usize {
    let Some(cp_cfg) = core.cfg.file.fabric.checkpoints.as_ref().filter(|c| c.enabled) else {
        return 0;
    };
    let (Some(freeze_cfg), Some(ec2), Some(key)) = (&core.cfg.file.fabric.freeze, ec2, key) else {
        return 0;
    };
    let interval_secs = i64::try_from(cp_cfg.interval_seconds.max(60)).unwrap_or(300);
    let Ok(c) = core.pool.get().await else {
        return 0;
    };
    let Ok(rows) = c
        .query(
            "select s.id, s.conversation_id, s.name, s.host,
                    coalesce((select max(cp.gen) from sandbox_checkpoints cp where cp.sandbox_id = s.id), 0) as max_gen
             from sandboxes s
             where s.status = 'ready' and s.host is not null and s.migrating_to is null
               and (s.task is null or s.task_until < now())
               and coalesce(
                     (select max(cp.taken_at) from sandbox_checkpoints cp where cp.sandbox_id = s.id),
                     s.ready_at
                   ) <= now() - ($1::bigint * interval '1 second')
             order by s.ready_at asc
             limit 8",
            &[&interval_secs],
        )
        .await
    else {
        return 0;
    };

    let now = std::time::Instant::now();
    let mut spawned = 0usize;
    for r in rows {
        let id: Uuid = match r.try_get(0) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let conversation_id: Uuid = match r.try_get(1) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let name: String = match r.try_get(2) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let host: String = match r.try_get(3) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let max_gen: i64 = r.try_get(4).unwrap_or(0);
        {
            let mut tr = tracker.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if !tr.try_begin(id, now) {
                continue;
            }
        }
        let core = Arc::clone(core);
        let clients = clients.clone();
        let ec2 = Arc::clone(ec2);
        let key = key.clone();
        let bucket = freeze_cfg.bucket.clone();
        let tracker = Arc::clone(tracker);
        tokio::spawn(async move {
            let res = run_one_checkpoint(
                &core,
                &clients,
                ec2.as_ref(),
                &key,
                &bucket,
                id,
                conversation_id,
                &name,
                &host,
                max_gen + 1,
            )
            .await;
            let backoff = tracker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .finish(id, res.is_ok(), std::time::Instant::now());
            if let Err(e) = res {
                let retry_in_secs = backoff.map_or(0, |d| d.as_secs());
                tracing::warn!(
                    sandbox = %id,
                    host = %host,
                    retry_in_secs,
                    error = %e,
                    "background generational checkpoint skipped"
                );
            }
        });
        spawned += 1;
    }
    spawned
}

#[allow(clippy::too_many_arguments)]
async fn run_one_checkpoint(
    core: &Core,
    clients: &Clients,
    ec2: &dyn Ec2,
    key: &FreezeKey,
    bucket: &str,
    id: Uuid,
    conversation_id: Uuid,
    name: &str,
    host: &str,
    next_gen: i64,
) -> Result<(), String> {
    let client = client_of(core, clients, host).await.map_err(|e| e.to_string())?;
    let mut workspace_snapshot_ref = String::new();
    if let Some((ws_bucket, ws_region)) = core.cfg.file.sandbox.storage.nvme_s3() {
        let arch_key = crate::nvme_workspaces::workspace_archive_key(conversation_id);
        let manifest_key = crate::nvme_workspaces::workspace_manifest_key(conversation_id);
        let ws_creds = ec2
            .object_credentials(ws_bucket, &[arch_key.clone(), manifest_key.clone()], true)
            .await
            .map_err(|e| format!("workspace creds: {e}"))?;
        let ws_req = sandboxd_api::WorkspaceTransfer {
            object: format!("s3://{ws_bucket}/{arch_key}"),
            manifest_object: Some(format!("s3://{ws_bucket}/{manifest_key}")),
            region: ws_region.unwrap_or(core.cfg.file.fabric.aws.region.as_str()).to_owned(),
            access_key_id: ws_creds.access_key_id,
            secret_access_key: ws_creds.secret_access_key,
            session_token: ws_creds.session_token,
        };
        if client.workspace_sync(name, &ws_req).await.is_ok() {
            workspace_snapshot_ref = format!("s3://{ws_bucket}/{arch_key}");
        }
    }
    let object = checkpoint_object(id, next_gen);
    let objs = objects(&object);
    let creds = ec2
        .object_credentials(bucket, &objs, true)
        .await
        .map_err(|e| format!("checkpoint creds: {e}"))?;
    let (hex, sealed) = key.fresh(id)?;
    let req = sandboxd_api::Frozen {
        object: format!("s3://{bucket}/{object}"),
        region: core.cfg.file.fabric.aws.region.clone(),
        access_key_id: creds.access_key_id,
        secret_access_key: creds.secret_access_key,
        session_token: creds.session_token,
        key: hex,
    };
    let taken_at = OffsetDateTime::now_utc();
    let stats = client.checkpoint(name, &req).await.map_err(|e| e.to_string())?;
    let cp = db::CheckpointRow {
        sandbox_id: id,
        generation: next_gen,
        taken_at,
        bucket: bucket.to_owned(),
        ram_object: object.clone(),
        scratch_object: format!("{object}.scratch"),
        workspace_snapshot_ref,
        transcript_cursor: 0,
        key_sealed: sealed,
    };
    let pruned = db::record_checkpoint(&core.pool, &cp)
        .await
        .map_err(|e| format!("record_checkpoint: {e}"))?;
    for old in pruned {
        let _ = ec2.delete_object(&old.bucket, &old.ram_object).await;
        let _ = ec2.delete_object(&old.bucket, &old.scratch_object).await;
    }
    tracing::info!(
        sandbox = %id,
        host,
        gen = next_gen,
        ms = stats.ms,
        memory_ms = stats.memory_ms,
        scratch_ms = stats.scratch_ms,
        "generational checkpoint committed"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_sandboxds_own_not_here_is_a_lost_sandbox() {
        assert!(not_here("sbx-1 is not running here"));
        // an older sandboxd without the route answers a bare 404: the sandbox is not ended for that
        assert!(!not_here("not found"));
        assert!(!not_here(""));
    }

    #[test]
    fn a_frozen_image_is_two_objects_under_its_sandbox() {
        let id = Uuid::from_u128(5);
        let o = new_object(id);
        assert!(o.starts_with(&format!("frozen/{id}/")), "{o}");
        assert_ne!(new_object(id), o, "two evictions share an object");
        assert_eq!(
            objects(&o),
            vec![o.clone(), format!("{o}.scratch"), format!("frozen/{id}/chunks/*")]
        );
    }

    #[test]
    fn checkpoint_object_uses_frozen_prefix_and_shared_chunk_store() {
        let id = Uuid::from_u128(9);
        let o = checkpoint_object(id, 3);
        assert!(o.starts_with(&format!("frozen/{id}/gen-3-")), "{o}");
        assert_eq!(
            objects(&o),
            vec![o.clone(), format!("{o}.scratch"), format!("frozen/{id}/chunks/*")]
        );
    }

    #[test]
    fn checkpoint_tracker_enforces_concurrency_and_exponential_backoff() {
        let mut tr = CheckpointTracker::default();
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let c = Uuid::from_u128(3);
        let t0 = std::time::Instant::now();

        assert!(tr.try_begin(a, t0));
        assert!(!tr.try_begin(a, t0), "duplicate in-flight must be skipped");
        assert!(tr.try_begin(b, t0));
        assert!(!tr.try_begin(c, t0), "concurrency cap of 2 must be enforced");

        // 1st failure -> 2m backoff
        assert_eq!(tr.finish(a, false, t0), Some(std::time::Duration::from_secs(120)));
        assert!(!tr.try_begin(a, t0 + std::time::Duration::from_secs(119)));
        assert!(tr.try_begin(a, t0 + std::time::Duration::from_secs(120)));

        // 2nd failure -> 5m backoff
        let t1 = t0 + std::time::Duration::from_secs(120);
        assert_eq!(tr.finish(a, false, t1), Some(std::time::Duration::from_secs(300)));
        assert!(!tr.try_begin(a, t1 + std::time::Duration::from_secs(299)));
        assert!(tr.try_begin(a, t1 + std::time::Duration::from_secs(300)));

        // 3rd+ failure -> 15m cap
        let t2 = t1 + std::time::Duration::from_secs(300);
        assert_eq!(tr.finish(a, false, t2), Some(std::time::Duration::from_secs(900)));
        let t3 = t2 + std::time::Duration::from_secs(900);
        assert!(tr.try_begin(a, t3));
        assert_eq!(tr.finish(a, false, t3), Some(std::time::Duration::from_secs(900)));

        // Commit resets failure count completely
        let t4 = t3 + std::time::Duration::from_secs(900);
        assert!(tr.try_begin(a, t4));
        assert_eq!(tr.finish(a, true, t4), None);
        assert!(tr.try_begin(a, t4));
        assert_eq!(tr.finish(a, false, t4), Some(std::time::Duration::from_secs(120)));
    }
}
