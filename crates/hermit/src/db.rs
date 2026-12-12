//! hermit's database (hermit 10): the pool, the embedded migrations, the `sandboxes` row as the core reads it, and
//! `bump`, the one function through which every visible change of a row becomes a feed event and a wake-up.

use std::net::IpAddr;
use std::time::Duration;

use aviary_pg::{LockKey, Pool, Row, Tx};
use hermit_api::Timestamp;
use hermit_api::sandbox::{Release, ReleaseCode, ReleaseReason, Sandbox, SandboxPhase, SandboxState, SupervisorInfo};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;
use uuid::Uuid;

/// The advisory lock class of every hermit lock (hermit 10.3).
pub const LOCK_CLASS: i32 = 7300;
pub const LOCK_MIGRATIONS: LockKey = LockKey::Pair(LOCK_CLASS, 1);
pub const LOCK_CAPACITY: i32 = 2;
pub const LOCK_JANITOR: LockKey = LockKey::Pair(LOCK_CLASS, 3);
pub const LOCK_SCALER: LockKey = LockKey::Pair(LOCK_CLASS, 4);
pub const LOCK_EVENTS: i32 = 8;

/// The NOTIFY channel of row changes; the payload is `<conversation id>:<sandbox id>` (the listener keys waiters
/// by the part before the colon, so a held `GET` of a conversation wakes on any of its sandboxes).
pub const CHANNEL: &str = "hermit_sandbox";

/// The pool: `pool_size` connections for requests and tasks (10 in production), statement timeout 15 s.
///
/// # Errors
/// A malformed URL.
pub fn connect(url: &str, pod: &str, pool_size: usize) -> Result<Pool, aviary_pg::Error> {
    aviary_pg::connect(url, &format!("hermit:{pod}"), pool_size, Duration::from_secs(15))
}

/// Applies the embedded migrations under lock 7300/1.
///
/// # Errors
/// A migration failure or an edited shipped migration.
pub async fn migrate(pool: &Pool) -> Result<Vec<i32>, aviary_pg::Error> {
    let list = aviary_pg::migrations![
        "0001_init.sql",
        "0002_replicas.sql",
        "0003_created_handovers_fresh_host.sql",
        "0004_image_ref_workspace_deletes.sql",
        "0005_legacy_shares.sql",
        "0006_legacy_share_deletes.sql",
        "0007_legacy_share_tombstones.sql",
        "0008_start_person_limit.sql",
        "0009_frozen.sql",
        "0010_freeze_tasks.sql",
        "0011_project_id.sql",
        "0012_sandbox_checkpoints.sql",
        "0013_thaw_fallback.sql"
    ]?;
    aviary_pg::migrate(pool, &LOCK_MIGRATIONS, &list).await
}

/// A workspace's stable creation time (`workspaces`, migration 0003): `made` (ensure made the folder, a clone made
/// the copy) writes `seen`; otherwise the stored time, and a workspace with no row yet (made before hermit kept
/// one) gets `seen`, the store's stand-in. When the database does not answer the store's time is used.
pub async fn workspace_created(pool: &Pool, wid: Uuid, seen: Timestamp, made: bool) -> Timestamp {
    let at = seen.datetime();
    let res = async {
        let c = pool.get().await?;
        let r = if made {
            c.query_one(
                "insert into workspaces (id, created_at) values ($1, $2)
                 on conflict (id) do update set created_at = excluded.created_at returning created_at",
                &[&wid, &at],
            )
            .await?
        } else {
            // two statements: a select in the insert's statement would read that statement's snapshot, which misses
            // the row of a concurrent first read the insert waited for
            c.execute(
                "insert into workspaces (id, created_at) values ($1, $2) on conflict (id) do nothing",
                &[&wid, &at],
            )
            .await?;
            c.query_one("select created_at from workspaces where id = $1", &[&wid])
                .await?
        };
        r.try_get::<_, OffsetDateTime>(0).map_err(aviary_pg::Error::from)
    }
    .await;
    match res {
        Ok(t) => Timestamp::from(t),
        Err(e) => {
            tracing::warn!(workspace = %wid, error = %e, "workspace creation time not read (the store's is used)");
            seen
        }
    }
}

/// A workspace delete in flight younger than this guards its workspace (migration 0004): its release waits at most
/// a minute and its `juicefs rmr` a minute more, so an older row belongs to a delete that ended with its replica.
pub const DELETE_GUARD: std::time::Duration = std::time::Duration::from_mins(10);

/// Marks `wid`'s delete as in flight (before its sandbox is released): starts and ensures refuse the workspace until
/// [`forget_workspace`] or [`DELETE_GUARD`].
///
/// # Errors
/// The database.
pub async fn mark_workspace_deleting(pool: &Pool, wid: Uuid) -> Result<(), aviary_pg::Error> {
    pool.get()
        .await?
        .execute(
            "insert into workspace_deletes (id) values ($1) on conflict (id) do update set started_at = now()",
            &[&wid],
        )
        .await?;
    Ok(())
}

/// Whether a delete of `wid` is in flight ([`mark_workspace_deleting`], younger than [`DELETE_GUARD`]).
///
/// # Errors
/// The database.
pub async fn workspace_deleting(pool: &Pool, wid: Uuid) -> Result<bool, aviary_pg::Error> {
    let guard_ms = i64::try_from(DELETE_GUARD.as_millis()).unwrap_or(i64::MAX);
    Ok(pool
        .get()
        .await?
        .query_opt(
            "select 1 from workspace_deletes
              where id = $1 and started_at > now() - $2::bigint * interval '1 millisecond'",
            &[&wid, &guard_ms],
        )
        .await?
        .is_some())
}

/// Records that `wid` is deleted on purpose (`legacy_share_deletes`, migration 0007), before its delete removes
/// anything, whether or not the switch's import has read an old share for it yet: the import never clones that share
/// again (hermit 22.3 step 3) and `legacy-cleanup` counts it carried over. Written for every workspace, since the id
/// alone cannot tell an old share's clone from any other.
///
/// # Errors
/// The database.
pub async fn record_share_deleted(pool: &Pool, wid: Uuid) -> Result<(), aviary_pg::Error> {
    pool.get()
        .await?
        .execute(
            "insert into legacy_share_deletes (workspace) values ($1) on conflict (workspace) do nothing",
            &[&wid],
        )
        .await?;
    Ok(())
}

/// Removes a deleted workspace's creation time and its delete mark (best effort: a leftover creation time is
/// overwritten by the next make, a leftover mark lapses after [`DELETE_GUARD`]).
pub async fn forget_workspace(pool: &Pool, wid: Uuid) {
    let res = async {
        let c = pool.get().await?;
        c.execute("delete from workspaces where id = $1", &[&wid]).await?;
        c.execute("delete from workspace_deletes where id = $1", &[&wid]).await
    }
    .await;
    if let Err(e) = res {
        tracing::warn!(workspace = %wid, error = %e, "workspace creation time not removed");
    }
}

/// A pending release (`release_pending`, hermit 13.12).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    pub reason: ReleaseReason,
    pub note: Option<String>,
    pub force: bool,
    /// When a forced release stops waiting for the supervisor: written when the row enters `releasing`.
    pub deadline_at: Timestamp,
    pub asked_at: Timestamp,
    #[serde(default)]
    pub refusals: u32,
    /// A soft release the release task sent (or was about to send) to the supervisor: written under the claim
    /// before the call, so a takeover knows the supervisor may have agreed.
    #[serde(default)]
    pub sent: bool,
    /// A soft release a `PUT` cancelled while it may be out (3.6.2, 13.12): kept on the row instead of cleared, so
    /// the release task stays if the supervisor refuses and goes if it agreed; a takeover of a sent one asks the
    /// supervisor again before keeping the sandbox.
    #[serde(default)]
    pub cancelled: bool,
}

impl Pending {
    #[must_use]
    pub fn code(&self) -> ReleaseCode {
        self.reason.code().unwrap_or(ReleaseCode::SandboxReleased)
    }

    /// The same ask (`sent`, `cancelled`, `refusals` and the deadline are what became of it).
    #[must_use]
    pub fn same_ask(&self, o: &Self) -> bool {
        self.reason == o.reason && self.force == o.force && self.note == o.note && self.asked_at == o.asked_at
    }
}

/// The `sandboxes` row.
#[derive(Clone, Debug)]
pub struct SandboxRow {
    pub id: Uuid,
    pub conversation_id: Uuid,
    pub person: String,
    pub status: SandboxState,
    pub phase: Option<SandboxPhase>,
    pub version: i32,
    pub name: String,
    pub token_kid: Option<i16>,
    pub slot_claimed: bool,
    pub host: Option<String>,
    pub ip: Option<IpAddr>,
    pub image: Option<String>,
    /// The pinned reference of `image` (`<repo>@sha256:…`), fixed with it at insert (migration 0004).
    pub image_ref: Option<String>,
    pub cpu: f32,
    pub memory_bytes: i64,
    pub busy: bool,
    pub busy_turn: Option<String>,
    pub background_tasks: i32,
    pub supervisor_version: Option<String>,
    pub supervisor_protocol: Option<i32>,
    pub boot_id: Option<String>,
    pub task: Option<String>,
    pub task_owner: Option<String>,
    pub task_until: Option<OffsetDateTime>,
    pub migrating_to: Option<String>,
    pub start_deadline: OffsetDateTime,
    pub reserved_until: Option<OffsetDateTime>,
    pub release_pending: Option<Pending>,
    pub created_at: OffsetDateTime,
    pub ready_at: Option<OffsetDateTime>,
    pub last_active_at: OffsetDateTime,
    pub last_heartbeat_at: Option<OffsetDateTime>,
    pub last_busy_at: Option<OffsetDateTime>,
    pub expires_at: OffsetDateTime,
    pub hard_expires_at: OffsetDateTime,
    pub released_at: Option<OffsetDateTime>,
    pub release_reason: Option<String>,
    pub release_note: Option<String>,
    pub release_code: Option<String>,
    pub release_message: Option<String>,
    /// While frozen with an `until` (migration 0009).
    pub frozen_until: Option<OffsetDateTime>,
    /// Where a frozen sandbox is (migration 0009; set from the freeze's start until the thaw has it back).
    pub frozen: Option<Frozen>,
    /// The conversation's project (migration 0011): mounts `projects/<id>` at `/project` in the sandbox.
    pub project_id: Option<Uuid>,
    /// True when the sandbox's most recent thaw fell back to a fresh boot from `/workspace` (migration 0013).
    pub thaw_fallback: bool,
}

/// Where a frozen sandbox is: its memory is `object`, its scratch file `object` + `.scratch`, both sealed under a key
/// of the freeze's own, kept here sealed under hermit's freeze key (`key`: base64 of nonce ‖ ciphertext).
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Frozen {
    /// Where it was paused, while it is still there (a thaw resumes it in place); absent once evicted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// S3 bucket that holds `object` and `object.scratch` (dual-bucket compatibility during regional S3 cutover;
    /// falls back to the configured `fabric.freeze.bucket` for legacy rows without this field).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bucket: Option<String>,
    pub object: String,
    pub key: String,
    /// When the freeze finished (absent while it runs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frozen_at: Option<String>,
    /// Set when this frozen row represents a Tier-4 generational rollback after sudden host loss.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollback_gen: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollback_taken_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_cursor: Option<i64>,
}

/// One committed generational checkpoint tuple from `sandbox_checkpoints` (Priority 1E Tier 4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckpointRow {
    pub sandbox_id: Uuid,
    pub generation: i64,
    pub taken_at: OffsetDateTime,
    pub bucket: String,
    pub ram_object: String,
    pub scratch_object: String,
    pub workspace_snapshot_ref: String,
    pub transcript_cursor: i64,
    pub key_sealed: String,
}

/// Commits generation `generation` into `sandbox_checkpoints` and prunes generations older than `generation - 1`
/// (2-generation retention: `gen N-1` stays intact until `gen N` commits). Returns pruned rows so
/// callers can delete their S3 objects only after the commit succeeded.
///
/// # Errors
/// A database error.
pub async fn record_checkpoint(pool: &Pool, cp: &CheckpointRow) -> Result<Vec<CheckpointRow>, aviary_pg::Error> {
    let c = pool.get().await?;
    c.execute(
        "insert into sandbox_checkpoints
            (sandbox_id, gen, taken_at, bucket, ram_object, scratch_object, workspace_snapshot_ref, transcript_cursor, key_sealed)
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9)
         on conflict (sandbox_id, gen) do nothing",
        &[
            &cp.sandbox_id,
            &cp.generation,
            &cp.taken_at,
            &cp.bucket,
            &cp.ram_object,
            &cp.scratch_object,
            &cp.workspace_snapshot_ref,
            &cp.transcript_cursor,
            &cp.key_sealed,
        ],
    )
    .await?;
    let keep_min = cp.generation.saturating_sub(1);
    let old = c
        .query(
            "delete from sandbox_checkpoints
             where sandbox_id = $1 and gen < $2
             returning sandbox_id, gen, taken_at, bucket, ram_object, scratch_object, workspace_snapshot_ref, transcript_cursor, key_sealed",
            &[&cp.sandbox_id, &keep_min],
        )
        .await?;
    let mut pruned = Vec::with_capacity(old.len());
    for r in old {
        pruned.push(CheckpointRow {
            sandbox_id: r.try_get(0)?,
            generation: r.try_get(1)?,
            taken_at: r.try_get(2)?,
            bucket: r.try_get(3)?,
            ram_object: r.try_get(4)?,
            scratch_object: r.try_get(5)?,
            workspace_snapshot_ref: r.try_get(6)?,
            transcript_cursor: r.try_get(7)?,
            key_sealed: r.try_get(8)?,
        });
    }
    Ok(pruned)
}

/// Loads the newest committed generational checkpoint tuple for `sandbox_id`.
///
/// # Errors
/// A database error.
pub async fn latest_checkpoint(pool: &Pool, sandbox_id: Uuid) -> Result<Option<CheckpointRow>, aviary_pg::Error> {
    let c = pool.get().await?;
    let row = c
        .query_opt(
            "select sandbox_id, gen, taken_at, bucket, ram_object, scratch_object, workspace_snapshot_ref, transcript_cursor, key_sealed
             from sandbox_checkpoints
             where sandbox_id = $1
             order by gen desc
             limit 1",
            &[&sandbox_id],
        )
        .await?;
    row.map(|r| {
        Ok(CheckpointRow {
            sandbox_id: r.try_get(0)?,
            generation: r.try_get(1)?,
            taken_at: r.try_get(2)?,
            bucket: r.try_get(3)?,
            ram_object: r.try_get(4)?,
            scratch_object: r.try_get(5)?,
            workspace_snapshot_ref: r.try_get(6)?,
            transcript_cursor: r.try_get(7)?,
            key_sealed: r.try_get(8)?,
        })
    })
    .transpose()
}

fn wire<T: serde::de::DeserializeOwned>(s: &str) -> Option<T> {
    serde_json::from_value(Value::String(s.to_owned())).ok()
}

impl SandboxRow {
    /// Decodes a `select *` row.
    ///
    /// # Errors
    /// A column of an unexpected type.
    pub fn from_row(r: &Row) -> Result<Self, aviary_pg::Error> {
        let status: String = r.try_get("status")?;
        let phase: Option<String> = r.try_get("phase")?;
        let pending: Option<Value> = r.try_get("release_pending")?;
        Ok(Self {
            id: r.try_get("id")?,
            conversation_id: r.try_get("conversation_id")?,
            person: r.try_get("person")?,
            status: wire(&status).unwrap_or(SandboxState::Unknown),
            phase: phase.as_deref().and_then(wire),
            version: r.try_get("version")?,
            name: r.try_get("name")?,
            token_kid: r.try_get("token_kid")?,
            slot_claimed: r.try_get("slot_claimed")?,
            host: r.try_get("host")?,
            ip: r.try_get("ip")?,
            image: r.try_get("image")?,
            image_ref: r.try_get("image_ref")?,
            cpu: r.try_get("cpu")?,
            memory_bytes: r.try_get("memory_bytes")?,
            busy: r.try_get("busy")?,
            busy_turn: r.try_get("busy_turn")?,
            background_tasks: r.try_get("background_tasks")?,
            supervisor_version: r.try_get("supervisor_version")?,
            supervisor_protocol: r.try_get("supervisor_protocol")?,
            boot_id: r.try_get("boot_id")?,
            task: r.try_get("task")?,
            task_owner: r.try_get("task_owner")?,
            task_until: r.try_get("task_until")?,
            migrating_to: r.try_get("migrating_to")?,
            start_deadline: r.try_get("start_deadline")?,
            reserved_until: r.try_get("reserved_until")?,
            release_pending: pending.and_then(|v| serde_json::from_value(v).ok()),
            created_at: r.try_get("created_at")?,
            ready_at: r.try_get("ready_at")?,
            last_active_at: r.try_get("last_active_at")?,
            last_heartbeat_at: r.try_get("last_heartbeat_at")?,
            last_busy_at: r.try_get("last_busy_at")?,
            expires_at: r.try_get("expires_at")?,
            hard_expires_at: r.try_get("hard_expires_at")?,
            released_at: r.try_get("released_at")?,
            release_reason: r.try_get("release_reason")?,
            release_note: r.try_get("release_note")?,
            release_code: r.try_get("release_code")?,
            release_message: r.try_get("release_message")?,
            frozen_until: r.try_get("frozen_until")?,
            frozen: r
                .try_get::<_, Option<Value>>("frozen")?
                .and_then(|v| serde_json::from_value(v).ok()),
            project_id: r.try_get("project_id")?,
            thaw_fallback: r.try_get("thaw_fallback")?,
        })
    }

    #[must_use]
    pub fn is_live(&self) -> bool {
        self.status != SandboxState::Gone
    }

    /// The release a gone row records.
    #[must_use]
    pub fn release(&self) -> Option<Release> {
        if self.status != SandboxState::Gone {
            return None;
        }
        let reason = self
            .release_reason
            .as_deref()
            .and_then(wire)
            .unwrap_or(ReleaseReason::Unknown);
        Some(Release {
            reason,
            note: self.release_note.clone(),
            code: self
                .release_code
                .as_deref()
                .and_then(wire)
                .unwrap_or(ReleaseCode::Unknown),
            message: self.release_message.clone().unwrap_or_default(),
        })
    }

    /// The contract's `Sandbox` (3.6.1): no address, no credential.
    #[must_use]
    pub fn to_sandbox(&self) -> Sandbox {
        let supervisor = match (&self.supervisor_version, self.supervisor_protocol, &self.boot_id) {
            (Some(v), Some(p), Some(b)) => Some(SupervisorInfo {
                protocol: u32::try_from(p).unwrap_or(0),
                version: v.clone(),
                boot_id: b.clone(),
            }),
            _ => None,
        };
        Sandbox {
            id: self.id,
            conversation_id: self.conversation_id,
            person: self.person.clone(),
            state: self.status,
            phase: if self.status == SandboxState::Starting {
                self.phase
            } else if self.status == SandboxState::Ready && self.migrating_to.is_some() {
                Some(SandboxPhase::Migrating)
            } else if self.status == SandboxState::Frozen
                && self.frozen.as_ref().is_some_and(|f| f.rollback_gen.is_some())
            {
                Some(SandboxPhase::Rollback)
            } else {
                None
            },
            version: u64::try_from(self.version).unwrap_or(0),
            created_at: self.created_at.into(),
            ready_at: self.ready_at.map(Into::into),
            last_active_at: self.last_active_at.into(),
            expires_at: self.expires_at.into(),
            released_at: self.released_at.map(Into::into),
            busy: self.busy,
            image: self.image.clone(),
            supervisor,
            release: self.release(),
            frozen_until: if self.status == SandboxState::Frozen {
                self.frozen_until.map(Into::into)
            } else {
                None
            },
            frozen_since: None,
            frozen_detail: None,
            frozen_phase: thaw_phase(self.status, self.phase, self.frozen.is_some()),
            frozen_waking_since: (self.status == SandboxState::Starting && self.frozen.is_some())
                .then(|| self.last_active_at.into()),
            thaw_fallback: self.thaw_fallback,
        }
    }

    /// Whether a claim of another task holds the row now.
    #[must_use]
    pub fn claimed(&self, now: OffsetDateTime) -> bool {
        self.task.is_some() && self.task_until.is_some_and(|u| u > now)
    }
}

/// Maps a thawing sandbox's `(state, phase, has_frozen)` to its UI thaw phase (`"host"`, `"restoring"`, `"ready"`),
/// returning `None` when the sandbox is not actively thawing from a frozen checkpoint.
#[must_use]
pub fn thaw_phase(state: SandboxState, phase: Option<SandboxPhase>, has_frozen: bool) -> Option<String> {
    if state != SandboxState::Starting || !has_frozen {
        return None;
    }
    Some(
        match phase {
            Some(SandboxPhase::Creating) => "restoring",
            Some(SandboxPhase::Supervisor) => "ready",
            _ => "host",
        }
        .into(),
    )
}

/// Text of a `SandboxState`/`SandboxPhase`/`ReleaseReason` for SQL.
#[must_use]
pub fn txt<T: std::fmt::Display>(v: T) -> String {
    v.to_string()
}

/// The row of `id`.
///
/// # Errors
/// A database error.
pub async fn load(pool: &Pool, id: Uuid) -> Result<Option<SandboxRow>, aviary_pg::Error> {
    let c = pool.get().await?;
    c.query_opt("select * from sandboxes where id = $1", &[&id])
        .await?
        .as_ref()
        .map(SandboxRow::from_row)
        .transpose()
}

/// The live row of a conversation, else its latest gone row.
///
/// # Errors
/// A database error.
pub async fn latest_of(pool: &Pool, cid: Uuid) -> Result<Option<SandboxRow>, aviary_pg::Error> {
    let c = pool.get().await?;
    c.query_opt(
        "select * from sandboxes where conversation_id = $1 order by (status <> 'gone') desc, created_at desc limit 1",
        &[&cid],
    )
    .await?
    .as_ref()
    .map(SandboxRow::from_row)
    .transpose()
}

/// Every visible change of a row ends with this, as the last statements of its transaction (hermit 10.4-10.5):
/// `version + 1`, the feed event under lock 7300/8 (so events commit in seq order), and the NOTIFY.
///
/// # Errors
/// A database error (the transaction then rolls back).
pub async fn bump(t: &Tx<'_>, id: Uuid) -> Result<SandboxRow, aviary_pg::Error> {
    let row = t
        .query_one(
            "update sandboxes set version = version + 1 where id = $1 returning *",
            &[&id],
        )
        .await?;
    let row = SandboxRow::from_row(&row)?;
    t.execute(
        "select pg_advisory_xact_lock($1::int4, $2::int4)",
        &[&LOCK_CLASS, &LOCK_EVENTS],
    )
    .await?;
    let release = row.release().and_then(|r| serde_json::to_value(r).ok());
    let phase = if row.status == SandboxState::Starting {
        row.phase.map(txt)
    } else if row.status == SandboxState::Ready && row.migrating_to.is_some() {
        Some(txt(SandboxPhase::Migrating))
    } else if row.status == SandboxState::Frozen && row.frozen.as_ref().is_some_and(|f| f.rollback_gen.is_some()) {
        Some(txt(SandboxPhase::Rollback))
    } else {
        None
    };
    t.execute(
        "insert into sandbox_events (sandbox_id, conversation_id, person, state, phase, version, busy, release)
         values ($1, $2, $3, $4, $5, $6, $7, $8)",
        &[
            &row.id,
            &row.conversation_id,
            &row.person,
            &txt(row.status),
            &phase,
            &row.version,
            &row.busy,
            &release,
        ],
    )
    .await?;
    t.notify(CHANNEL, &format!("{}:{}", row.conversation_id, row.id))
        .await?;
    Ok(row)
}

/// A redacted, bounded message (3.6.1: at most 300 characters, no credentials).
#[must_use]
pub fn message(m: &str) -> String {
    clip(&aviary_core::log::redact(m), 300)
}

/// At most `n` characters.
#[must_use]
pub fn clip(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}
