//! The YYC fabric (hermit 13): gVisor sandboxes on AWS hosts behind the `WireGuard` gateway. [`Gvisor`] is the
//! [`Fabric`] the binary runs; its parts are the sandboxd clients ([`super::sandboxd`]), placement
//! ([`super::placement`]), the scaler ([`super::scaler`]), EC2 ([`super::ec2`]), network pushes ([`super::network`]),
//! live migration ([`super::migrate`]) and image warm-ups ([`super::images`]).

use std::collections::HashSet;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::Duration;

use sandboxd_api::{Client, Env, Spec};
use uuid::Uuid;

use crate::Core;
use crate::config::{Config, parse_quantity};
use crate::fabric::ec2::Ec2;
use crate::fabric::hosts::{self, HostRow, HostStatus, Sizing};
use crate::fabric::network::{self, EgressSource};
use crate::fabric::sandboxd::{self, Clients, Connect};
use crate::fabric::{
    CreateError, CreateSpec, Fabric, FabricError, Fut, Launch, Place, ThawOutcome, infra_pool, migrate, placement,
    scaler,
};
use crate::tasks::Claim;

/// The secrets a new AWS host gets in its user data (hermit 13.5): the shared host server certificate and the CA
/// that signs hermit's client certificate, and the `JuiceFS` metadata URL and password.
#[derive(Clone)]
pub struct HostSecrets {
    pub ca: String,
    pub cert: String,
    pub key: String,
    pub juicefs_meta_url: String,
    pub juicefs_meta_password: String,
}

impl std::fmt::Debug for HostSecrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HostSecrets(..)")
    }
}

/// The supervisor's control address of a sandbox (`http://<ip>:7070` on the real fabric; tests map addresses to
/// local fake supervisors).
pub trait ControlUrl: Send + Sync + 'static {
    fn url(&self, ip: IpAddr) -> String;
}

/// `http://<ip>:7070`.
#[derive(Debug, Default, Clone, Copy)]
pub struct Port7070;

impl ControlUrl for Port7070 {
    fn url(&self, ip: IpAddr) -> String {
        format!("http://{}", std::net::SocketAddr::new(ip, supervisor_api::CONTROL_PORT))
    }
}

/// What the fabric is built from: everything that talks to the outside world, so tests replace it.
pub struct Deps {
    pub connect: Arc<dyn Connect>,
    /// `None`: no AWS credentials, launches answer `off`.
    pub ec2: Option<Arc<dyn Ec2>>,
    pub egress: Arc<dyn EgressSource>,
    /// `None`: launches answer `off` (a host could not join).
    pub host_secrets: Option<HostSecrets>,
    pub control: Arc<dyn ControlUrl>,
    /// Hermit's freeze key (`HERMIT_FREEZE_KEY`); `None`: the fabric does not freeze, whatever hermit.json says.
    pub freeze_key: Option<crate::fabric::freezekey::FreezeKey>,
}

impl std::fmt::Debug for Deps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Deps").finish_non_exhaustive()
    }
}

/// A spec's `mounts` from `sandbox.mounts` plus an optional project folder (`projects/<project>` at `/project`).
#[must_use]
pub fn spec_mounts(
    mounts: &[crate::config::MountJson],
    workspace: Uuid,
    project: Option<Uuid>,
) -> Vec<sandboxd_api::Mount> {
    let mut out: Vec<sandboxd_api::Mount> = mounts
        .iter()
        .map(|m| sandboxd_api::Mount {
            folder: format!("{}/{workspace}", m.name),
            path: m.path.clone(),
        })
        .collect();
    if let Some(pid) = project {
        out.push(sandboxd_api::Mount {
            folder: format!("projects/{pid}"),
            path: "/project".to_owned(),
        });
    }
    out
}

/// The YYC fabric.
pub struct Gvisor {
    core: OnceLock<Weak<Core>>,
    pub(crate) clients: Clients,
    pub(crate) ec2: Option<Arc<dyn Ec2>>,
    pub(crate) egress: Arc<dyn EgressSource>,
    pub(crate) host_secrets: Option<HostSecrets>,
    control: Arc<dyn ControlUrl>,
    pub(crate) freeze_key: Option<crate::fabric::freezekey::FreezeKey>,
    /// Since when the gateway has answered every heartbeat of this replica (unix ms), 0 while it does not. Every
    /// replica asks the gateway itself ([`Gvisor::beat_gateway`], each tick, before any database work): whether the
    /// gateway answers is what this replica hears from it, never a row (YYC, 2026-11-20: a stalled Postgres stopped
    /// the scaler's writes and every replica called a gateway that answered all along "not answering" for 19 min).
    pub(crate) gateway_up_since: AtomicI64,
    /// When this replica last heard the gateway answer (unix ms), 0 never.
    pub(crate) gateway_heard_at: AtomicI64,
    /// The gateway's loss is reported once per outage.
    pub(crate) gateway_lost_reported: AtomicBool,
    /// When the last EC2 reconcile and orphan sweep ran (at most every [`crate::Timings::reconcile`]).
    pub(crate) last_reconcile: Mutex<Option<tokio::time::Instant>>,
    /// Migrations the scaler just started on this replica (the task runs from step 2; a takeover asks the target).
    pub(crate) fresh_migrations: Mutex<HashSet<Uuid>>,
    /// The sandbox image digest the gateway is being asked to pull right now ([`super::images::warm_gateway`]);
    /// `None` when no ask is under way
    pub(crate) gateway_image: Arc<Mutex<Option<String>>>,
    /// The configured image digest once it was seen in the image bucket ([`Fabric::image_ready`])
    pub(crate) published: Mutex<Option<String>>,
    /// Per-(`subnet`, `instance_type`) Spot rebalance cooldowns (Priority 1E Phase 2).
    pub(crate) spot_cooldowns: Mutex<crate::fabric::infra_pool::SpotCooldowns>,
    /// Last time the scaler probed AWS for Spot capacity to consolidate On-Demand hosts.
    pub(crate) last_spot_probe: Mutex<Option<tokio::time::Instant>>,
    /// Prometheus error counter for active-sandbox pauses > 1 s (live migration / Spot evacuation).
    pub(crate) long_pauses: prometheus_client::metrics::counter::Counter,
    /// Prometheus error counter for Tier-4 generational rollbacks after sudden host loss.
    pub(crate) rollbacks: prometheus_client::metrics::counter::Counter,
    /// Background generational checkpoint concurrency + per-sandbox failure backoff tracker.
    pub(crate) in_flight_checkpoints: Arc<Mutex<crate::fabric::pausing::CheckpointTracker>>,
}

impl std::fmt::Debug for Gvisor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Gvisor").finish_non_exhaustive()
    }
}

/// Process-wide Prometheus error counter for active-sandbox pauses > 1 s (exposed on `/metrics`).
#[must_use]
pub fn long_pauses_counter() -> prometheus_client::metrics::counter::Counter {
    static COUNTER: OnceLock<prometheus_client::metrics::counter::Counter> = OnceLock::new();
    COUNTER.get_or_init(Default::default).clone()
}

/// Process-wide Prometheus error counter for Tier-4 generational rollbacks (exposed on `/metrics`).
#[must_use]
pub fn rollbacks_counter() -> prometheus_client::metrics::counter::Counter {
    static COUNTER: OnceLock<prometheus_client::metrics::counter::Counter> = OnceLock::new();
    COUNTER.get_or_init(Default::default).clone()
}

impl Gvisor {
    #[must_use]
    pub fn new(d: Deps) -> Self {
        Self {
            core: OnceLock::new(),
            clients: Clients::new(d.connect),
            ec2: d.ec2,
            egress: d.egress,
            host_secrets: d.host_secrets,
            control: d.control,
            freeze_key: d.freeze_key,
            gateway_up_since: AtomicI64::new(0),
            gateway_heard_at: AtomicI64::new(0),
            gateway_lost_reported: AtomicBool::new(false),
            last_reconcile: Mutex::new(None),
            fresh_migrations: Mutex::default(),
            gateway_image: Arc::default(),
            published: Mutex::default(),
            spot_cooldowns: Mutex::default(),
            last_spot_probe: Mutex::new(None),
            long_pauses: long_pauses_counter(),
            rollbacks: rollbacks_counter(),
            in_flight_checkpoints: Arc::default(),
        }
    }

    /// The replica's core (set by [`Fabric::attach`] when the replica starts).
    pub(crate) fn core(&self) -> Result<Arc<Core>, FabricError> {
        self.core
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| FabricError("the fabric is not attached to a replica".into()))
    }

    /// The client of a host row.
    ///
    /// # Errors
    /// When the client cannot be built.
    pub fn client(&self, h: &HostRow) -> Result<Client, sandboxd_api::Error> {
        self.clients.of(h)
    }

    /// The sandboxd spec of a create or a thaw.
    fn sandboxd_spec(core: &Core, spec: &CreateSpec) -> Spec {
        let workspace_local = core.cfg.file.sandbox.storage.is_nvme_s3();
        let mut env = spec.env.clone();
        if workspace_local {
            // Keep ephemeral build/package caches on scratch (`/tmp`, excluded from S3 persistence).
            for (k, v) in [
                ("CARGO_TARGET_DIR", "/tmp/cargo-target"),
                ("UV_CACHE_DIR", "/tmp/uv-cache"),
                ("npm_config_cache", "/tmp/npm-cache"),
                ("XDG_CACHE_HOME", "/tmp/.cache"),
            ] {
                if !env.iter().any(|(ek, _)| ek == k) {
                    env.push((k.to_owned(), v.to_owned()));
                }
            }
        }
        Spec {
            name: spec.name.clone(),
            ip: spec.ip.to_string(),
            image: bare_digest(&spec.image).to_owned(),
            image_ref: Some(spec.image_ref.clone()),
            env: Env(env),
            cpu: f64::from(spec.cpu),
            memory: spec.memory_bytes,
            cpu_features: core.cfg.file.fabric.cpu_features.clone(),
            workspace: Some(spec.workspace.to_string()),
            // named only when the deployment has one (a host on an older sandboxd refuses the field)
            drive: core.cfg.file.sandbox.drive.clone(),
            pids: Some(spec.pids),
            // named only when it is not sandboxd's default, so a host still on a sandboxd that predates the
            // field (and refuses unknown ones) keeps taking default-sized sandboxes
            scratch_bytes: Some(core.cfg.tmp_bytes).filter(|b| *b != sandboxd_api::DEFAULT_SCRATCH_BYTES),
            // named only when the deployment has some (a host on an older sandboxd refuses the field)
            mounts: spec_mounts(&core.cfg.file.sandbox.mounts, spec.workspace, spec.project),
            workspace_local,
        }
    }

    /// Restores a conversation's S3 workspace archive onto local `NVMe` before `create` or `thaw` when `nvmeS3` is active.
    async fn restore_nvme_workspace(
        &self,
        core: &Core,
        client: &Client,
        name: &str,
        workspace: Uuid,
    ) -> Result<(), CreateError> {
        let Some((bucket, region_override)) = core.cfg.file.sandbox.storage.nvme_s3() else {
            return Ok(());
        };
        let Some(ec2) = &self.ec2 else {
            return Ok(());
        };
        let arch_key = crate::nvme_workspaces::workspace_archive_key(workspace);
        // Check if an archive exists yet (avoids S3 403-on-missing without ListBucket in STS policy and skips brand-new).
        let existing = ec2
            .list_objects(bucket, &arch_key)
            .await
            .map_err(|e| CreateError::Unreachable(format!("checking workspace archive: {e}")))?;
        if !existing.iter().any(|(k, _)| k == &arch_key) {
            return Ok(());
        }
        let creds = ec2
            .object_credentials(bucket, std::slice::from_ref(&arch_key), false)
            .await
            .map_err(|e| CreateError::Unreachable(format!("credentials for workspace restore: {e}")))?;
        let region = region_override
            .unwrap_or(core.cfg.file.fabric.aws.region.as_str())
            .to_owned();
        let transfer = sandboxd_api::WorkspaceTransfer {
            object: format!("s3://{bucket}/{arch_key}"),
            manifest_object: None,
            region,
            access_key_id: creds.access_key_id,
            secret_access_key: creds.secret_access_key,
            session_token: creds.session_token,
        };
        let res = client
            .workspace_restore(name, &transfer)
            .await
            .map_err(|e| sandboxd::create_error(&e))?;
        tracing::info!(sandbox = name, workspace = %workspace, restored = res.restored, ms = res.ms, "local NVMe workspace restored from S3");
        Ok(())
    }

    /// The slot sizes from the configuration.
    #[must_use]
    pub fn sizing(cfg: &Config) -> Sizing {
        let f = &cfg.file.fabric;
        Sizing {
            memory: cfg.memory_bytes,
            cpu: cfg.file.sandbox.cpu,
            overcommit: f.cpu_overcommit,
            min_available: parse_quantity(&f.min_available_memory).unwrap_or(256 << 20),
        }
    }

    /// Pushes the gateway's peers from the rows (13.8).
    ///
    /// # Errors
    /// A database error or the gateway's answer.
    pub async fn push_gateway_peers(&self, core: &Core) -> Result<(), FabricError> {
        push_gateway_peers(&self.clients, core).await
    }

    /// Whether the gateway has answered for `d` without a gap.
    #[must_use]
    pub fn gateway_up_for(&self, d: Duration) -> bool {
        let since = self.gateway_up_since.load(Ordering::Acquire);
        since > 0 && now_ms() - since >= i64::try_from(d.as_millis()).unwrap_or(i64::MAX)
    }

    /// Sets the gateway's "answering since" (tests use it to skip the settle time).
    pub fn set_gateway_up_since(&self, unix_ms: i64) {
        self.gateway_up_since.store(unix_ms, Ordering::Release);
    }

    /// Records one heartbeat of the gateway as this replica heard it: an answer starts or continues "answering
    /// since"; no answer ends it.
    pub(crate) fn heard_gateway(&self, answered: bool) {
        if answered {
            let now = now_ms();
            self.gateway_heard_at.store(now, Ordering::Release);
            let _ = self
                .gateway_up_since
                .compare_exchange(0, now, Ordering::AcqRel, Ordering::Acquire);
        } else {
            self.gateway_up_since.store(0, Ordering::Release);
        }
    }

    /// Asks the configured gateway for its state and records whether it answered ([`Gvisor::heard_gateway`]). Needs
    /// no database: the gateway's name and address are the configuration's.
    pub async fn beat_gateway(&self, core: &Core) -> bool {
        let gw = &core.cfg.file.fabric.gateway;
        let answered = match scaler::gateway_ip(&gw.url).map(|ip| self.clients.get(&gw.name, ip)) {
            Some(Ok(c)) => c.host().await.is_ok(),
            _ => false,
        };
        self.heard_gateway(answered);
        answered
    }
}

/// Pushes the gateway's peers from the rows (13.8): after every placement and committed migration, and in each
/// pass. Never inside a transaction.
///
/// # Errors
/// A database error or the gateway's answer.
pub async fn push_gateway_peers(clients: &Clients, core: &Core) -> Result<(), FabricError> {
    let hosts = hosts::live(&core.pool).await?;
    let Some(gw) = hosts.iter().find(|h| h.is_gateway()) else {
        return Ok(());
    };
    let placed: Vec<(String, IpAddr)> = core
        .pool
        .get()
        .await?
        .query(
            "select host, ip from sandboxes where status <> 'gone' and host is not null and ip is not null",
            &[],
        )
        .await?
        .iter()
        .filter_map(|r| Some((r.try_get(0).ok()?, r.try_get(1).ok()?)))
        .collect();
    let peers = network::gateway_peers(&hosts, &placed);
    clients
        .of(gw)
        .map_err(|e| FabricError(e.to_string()))?
        .set_peers(peers)
        .await
        .map_err(|e| FabricError(format!("gateway peers: {e}")))?;
    Ok(())
}

/// Now as unix milliseconds.
#[must_use]
pub fn now_ms() -> i64 {
    i64::try_from(time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000).unwrap_or(0)
}

/// `sha256:<hex>` -> `<hex>` (sandboxd takes the bare digest).
#[must_use]
pub fn bare_digest(d: &str) -> &str {
    d.strip_prefix("sha256:").unwrap_or(d)
}

impl Fabric for Gvisor {
    fn attach(&self, core: &Arc<Core>) {
        let _ = self.core.set(Arc::downgrade(core));
    }

    fn place(&self, id: Uuid, memory_bytes: u64) -> Fut<'_, Result<Place, FabricError>> {
        Box::pin(async move {
            let core = self.core()?;
            let f = &core.cfg.file.fabric;
            let (place, evicting) = placement::place(
                &core,
                Self::sizing(&core.cfg),
                Config::secs(f.host_dead_seconds),
                &f.sandbox_cidr,
                id,
                memory_bytes,
                self.freezes(),
            )
            .await?;
            // the frozen sandboxes whose slot this placement took: their evictions (the start's create waits for
            // the room: sandboxd answers busy until the memory is free)
            for e in evicting {
                tracing::info!(sandbox = %e, for_sandbox = %id, "evicting a frozen sandbox for a placement");
                crate::tasks::run(&core, crate::tasks::Claim::adopt(&core, e, crate::tasks::Kind::Freeze));
            }
            Ok(place)
        })
    }

    fn request_host(&self) -> Fut<'_, Launch> {
        Box::pin(async move {
            let Ok(core) = self.core() else {
                return Launch::Off;
            };
            match infra_pool::launch(self, &core, "a sandbox waits for a host", false).await {
                Ok(l) => l,
                Err(e) => {
                    tracing::warn!(error = %e, "launch failed");
                    Launch::Planned
                }
            }
        })
    }

    fn image_ready<'a>(&'a self, digest: &'a str) -> Fut<'a, bool> {
        Box::pin(async move {
            let Ok(core) = self.core() else { return true };
            // the hosts' image bucket: the image is there once it is published. An image seen there stays (nothing
            // deletes from the bucket), so one yes per digest is kept; a bucket that does not answer is a no
            if let (Some(bucket), Some(ec2)) = (&core.cfg.file.fabric.aws.image_bucket, &self.ec2) {
                if self
                    .published
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .as_deref()
                    == Some(digest)
                {
                    return true;
                }
                let key = format!("images/{}.tar.zst", bare_digest(digest));
                return match ec2.has_object(bucket, &key).await {
                    Ok(true) => {
                        *self.published.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                            Some(digest.to_owned());
                        true
                    }
                    Ok(false) => false,
                    Err(e) => {
                        tracing::warn!(error = %e.message, code = %e.code, "image bucket");
                        false
                    }
                };
            }
            // else the gateway is the hosts' image server: its last answer lists what it holds. No gateway row (or
            // no answer from the database): nothing to wait for
            let Ok(hosts) = hosts::live(&core.pool).await else {
                return true;
            };
            hosts
                .iter()
                .find(|h| h.is_gateway())
                .is_none_or(|gw| gw.info.as_ref().is_some_and(|i| i.has_image(digest)))
        })
    }

    fn freezes(&self) -> bool {
        self.freeze_key.is_some() && self.core().is_ok_and(|c| c.cfg.file.fabric.freeze.is_some())
    }

    fn freeze(&self, core: Arc<Core>, claim: Claim) -> Fut<'static, ()> {
        let parts = crate::fabric::pausing::Parts {
            clients: self.clients.clone(),
            ec2: self.ec2.clone(),
            key: self.freeze_key.clone(),
            long_pauses: self.long_pauses.clone(),
        };
        Box::pin(async move {
            crate::fabric::pausing::freeze(&core, &claim, &parts).await;
        })
    }

    fn drop_frozen<'a>(&'a self, id: Uuid, frozen: &'a crate::db::Frozen) -> Fut<'a, ()> {
        Box::pin(async move {
            let (Ok(core), Some(ec2)) = (self.core(), &self.ec2) else {
                return;
            };
            let Some(cfg) = &core.cfg.file.fabric.freeze else {
                return;
            };
            if frozen.object.is_empty() {
                return;
            }
            let bucket = frozen.bucket.as_deref().unwrap_or(&cfg.bucket);
            for o in crate::fabric::pausing::objects(&frozen.object) {
                if let Err(e) = ec2.delete_object(bucket, &o).await {
                    tracing::warn!(sandbox = %id, bucket, object = %o, error = %e, "frozen object not deleted");
                }
            }
        })
    }

    fn thaw<'a>(
        &'a self,
        spec: &'a CreateSpec,
        frozen: &'a crate::db::Frozen,
    ) -> Fut<'a, Result<ThawOutcome, CreateError>> {
        Box::pin(async move {
            let core = self.core().map_err(|e| CreateError::Unreachable(e.0))?;
            let fail = |class: &str, message: String| CreateError::Failed {
                class: class.into(),
                message,
            };
            let (Some(cfg), Some(key), Some(ec2)) = (&core.cfg.file.fabric.freeze, &self.freeze_key, &self.ec2) else {
                return Err(fail("not_supported", "this fabric does not freeze".into()));
            };
            let bucket = frozen.bucket.as_deref().unwrap_or(&cfg.bucket);
            let host = hosts::get(&core.pool, &spec.host)
                .await
                .map_err(|e| CreateError::Unreachable(e.to_string()))?
                .filter(|h| h.status != HostStatus::Gone)
                .ok_or_else(|| fail("host_gone", format!("host {} is gone", spec.host)))?;
            let client = self.client(&host).map_err(|e| sandboxd::create_error(&e))?;
            self.restore_nvme_workspace(&core, &client, &spec.name, spec.workspace)
                .await?;
            let objects = crate::fabric::pausing::objects(&frozen.object);
            let outcome = if frozen.rollback_gen.is_some() {
                // Tier-4 rollback after sudden host loss: NEVER resume a mid-turn RAM snapshot, because the
                // harness would wake up mid-turn and execute external side effects before reading the rollback
                // recovery notice. Boot cleanly on the restored `/workspace` snapshot so the harness starts idle
                // and processes the verify-first recovery turn before taking any action.
                tracing::info!(
                    event = "sandbox_rollback_clean_restart",
                    sandbox = %spec.sandbox_id,
                    host = %spec.host,
                    rollback_gen = ?frozen.rollback_gen,
                    "skipping mid-turn RAM restore on rollback; booting cleanly from /workspace checkpoint"
                );
                let s = Self::sandboxd_spec(&core, spec);
                client.create(&s).await.map_err(|ce| sandboxd::create_error(&ce))?;
                ThawOutcome::FreshBootFallback
            } else {
                let creds = ec2
                    .object_credentials(bucket, &objects, false)
                    .await
                    .map_err(|e| CreateError::Unreachable(format!("credentials for the frozen image: {e}")))?;
                let hex = key
                    .open(spec.sandbox_id, &frozen.key)
                    .map_err(|e| fail("frozen_key", e))?;
                let req = sandboxd_api::ThawRequest {
                    spec: Self::sandboxd_spec(&core, spec),
                    frozen: sandboxd_api::Frozen {
                        object: format!("s3://{bucket}/{}", frozen.object),
                        region: core.cfg.file.fabric.aws.region.clone(),
                        access_key_id: creds.access_key_id,
                        secret_access_key: creds.secret_access_key,
                        session_token: creds.session_token,
                        key: hex,
                    },
                };
                match client.thaw(&req).await {
                    Ok(_) => ThawOutcome::Restored,
                    Err(e) if sandboxd::is_already_here(&e) => {
                        if !is_running_on_host(&client, &spec.name, Some(spec.ip)).await {
                            return Err(sandboxd::create_error(&e));
                        }
                        tracing::info!(
                            sandbox = %spec.sandbox_id,
                            host = %spec.host,
                            "sandbox already running on host after thaw takeover; adopting"
                        );
                        ThawOutcome::Restored
                    }
                    Err(e) if sandboxd::is_fatal_restore_error(&e) => {
                        // Frozen RAM failed to restore (e.g. runsc restore 128 across bundle/mount changes or corrupt
                        // checkpoint): boot a fresh container on `/workspace` instead of stranding the session.
                        tracing::error!(
                            event = "sandbox_thaw_fresh_boot_fallback",
                            sandbox = %spec.sandbox_id,
                            host = %spec.host,
                            error = %e,
                            "frozen RAM restore failed; falling back to fresh boot from /workspace"
                        );
                        let s = Self::sandboxd_spec(&core, spec);
                        client.create(&s).await.map_err(|ce| sandboxd::create_error(&ce))?;
                        ThawOutcome::FreshBootFallback
                    }
                    Err(e) => return Err(sandboxd::create_error(&e)),
                }
            };
            if let Err(e) = self.push_gateway_peers(&core).await {
                tracing::warn!(sandbox = %spec.sandbox_id, error = %e, "gateway peers after a thaw (the next pass pushes them)");
            }
            // it runs: the frozen image goes (keep generational checkpoint objects when rollback_gen is set)
            if frozen.rollback_gen.is_none() {
                for o in &objects {
                    if let Err(e) = ec2.delete_object(bucket, o).await {
                        tracing::warn!(sandbox = %spec.sandbox_id, bucket, object = %o, error = %e, "frozen object not deleted");
                    }
                }
            }
            Ok(outcome)
        })
    }

    fn resume<'a>(&'a self, host: &'a str, name: &'a str) -> Fut<'a, Result<(), CreateError>> {
        Box::pin(async move {
            let core = self.core().map_err(|e| CreateError::Unreachable(e.0))?;
            let h = hosts::get(&core.pool, host)
                .await
                .map_err(|e| CreateError::Unreachable(e.to_string()))?
                .filter(|h| h.status != HostStatus::Gone)
                .ok_or_else(|| CreateError::Failed {
                    class: "host_gone".into(),
                    message: format!("the host it was paused on ({host}) is gone"),
                })?;
            let client = self.client(&h).map_err(|e| sandboxd::create_error(&e))?;
            match client.resume(name).await {
                Ok(_) => Ok(()),
                Err(e) if sandboxd::is_not_paused(&e) => {
                    if is_running_on_host(&client, name, None).await {
                        tracing::info!(
                            host,
                            sandbox = name,
                            "sandbox already running on host after resume takeover; adopting"
                        );
                        return Ok(());
                    }
                    Err(sandboxd::create_error(&e))
                }
                Err(e) => Err(sandboxd::create_error(&e)),
            }
        })
    }

    fn create<'a>(&'a self, spec: &'a CreateSpec) -> Fut<'a, Result<(), CreateError>> {
        Box::pin(async move {
            let core = self.core().map_err(|e| CreateError::Unreachable(e.0))?;
            let host = hosts::get(&core.pool, &spec.host)
                .await
                .map_err(|e| CreateError::Unreachable(e.to_string()))?
                .filter(|h| h.status != HostStatus::Gone)
                .ok_or_else(|| CreateError::Failed {
                    class: "host_gone".into(),
                    message: format!("host {} is gone", spec.host),
                })?;
            let client = self.client(&host).map_err(|e| sandboxd::create_error(&e))?;
            self.restore_nvme_workspace(&core, &client, &spec.name, spec.workspace)
                .await?;
            let s = Self::sandboxd_spec(&core, spec);
            client.create(&s).await.map_err(|e| sandboxd::create_error(&e))?;
            // the gateway routes the new /32 to its host
            if let Err(e) = self.push_gateway_peers(&core).await {
                tracing::warn!(sandbox = %spec.sandbox_id, error = %e, "gateway peers after a create (the next pass pushes them)");
            }
            Ok(())
        })
    }

    fn sync_workspace<'a>(&'a self, host: &'a str, name: &'a str, workspace: Uuid) -> Fut<'a, Result<(), FabricError>> {
        Box::pin(async move {
            let core = self.core()?;
            let Some((bucket, region_override)) = core.cfg.file.sandbox.storage.nvme_s3() else {
                return Ok(());
            };
            let Some(ec2) = &self.ec2 else {
                return Ok(());
            };
            let Some(h) = hosts::get(&core.pool, host)
                .await?
                .filter(|h| h.status != HostStatus::Gone)
            else {
                return Ok(());
            };
            let client = self.client(&h).map_err(|e| FabricError(e.to_string()))?;
            let arch_key = crate::nvme_workspaces::workspace_archive_key(workspace);
            let manifest_key = crate::nvme_workspaces::workspace_manifest_key(workspace);
            let creds = ec2
                .object_credentials(bucket, &[arch_key.clone(), manifest_key.clone()], true)
                .await
                .map_err(|e| FabricError(format!("workspace sync credentials: {e}")))?;
            let region = region_override
                .unwrap_or(core.cfg.file.fabric.aws.region.as_str())
                .to_owned();
            let transfer = sandboxd_api::WorkspaceTransfer {
                object: format!("s3://{bucket}/{arch_key}"),
                manifest_object: Some(format!("s3://{bucket}/{manifest_key}")),
                region,
                access_key_id: creds.access_key_id,
                secret_access_key: creds.secret_access_key,
                session_token: creds.session_token,
            };
            match client.workspace_sync(name, &transfer).await {
                Ok(res) => {
                    tracing::info!(sandbox = name, workspace = %workspace, host, ms = res.ms, "local NVMe workspace synced to S3");
                    Ok(())
                }
                Err(sandboxd_api::Error::Status { status: 404, .. }) => Ok(()),
                Err(e) => Err(FabricError(e.to_string())),
            }
        })
    }

    fn control_url(&self, _host: &str, ip: IpAddr) -> String {
        self.control.url(ip)
    }

    fn console_tail<'a>(&'a self, host: &'a str, name: &'a str) -> Fut<'a, Option<Vec<u8>>> {
        Box::pin(async move {
            let core = self.core().ok()?;
            let h = hosts::get(&core.pool, host).await.ok()??;
            if h.status == HostStatus::Gone {
                return None;
            }
            self.client(&h).ok()?.log(name, sandboxd_api::LOG_TAIL_MAX).await.ok()
        })
    }

    fn destroy<'a>(
        &'a self,
        host: Option<&'a str>,
        also: Option<&'a str>,
        name: &'a str,
    ) -> Fut<'a, Result<(), FabricError>> {
        Box::pin(async move {
            let core = self.core()?;
            let live: Vec<HostRow> = hosts::live(&core.pool)
                .await?
                .into_iter()
                .filter(|h| !h.is_gateway())
                .collect();
            let on = |n: &str| live.iter().find(|h| h.name == n).cloned();
            // its own host while it lives; every reachable host when it is unknown or gone
            let mut targets: Vec<(HostRow, bool)> = match host.and_then(on) {
                Some(h) => vec![(h, true)],
                None => live.iter().cloned().map(|h| (h, false)).collect(),
            };
            if let Some(t) = also.and_then(on)
                && !targets.iter().any(|(h, _)| h.name == t.name)
            {
                targets.push((t, true));
            }
            let mut failed = Vec::new();
            for (h, must) in targets {
                let r = match self.client(&h) {
                    Ok(c) => c.delete(name).await.map(|_| ()),
                    Err(e) => Err(e),
                };
                match r {
                    // a host that does not answer while it was only searched contributes nothing
                    Err(e) if must && sandboxd::status(&e) != Some(404) => failed.push(format!("{}: {e}", h.name)),
                    Ok(()) | Err(_) => {}
                }
            }
            if failed.is_empty() {
                Ok(())
            } else {
                Err(FabricError(failed.join("; ")))
            }
        })
    }

    fn gateway_settled(&self) -> bool {
        let settle = self.core().map_or(Duration::from_secs(120), |c| {
            Config::secs(c.cfg.file.fabric.gateway_settle_seconds)
        });
        self.gateway_up_for(settle)
    }

    fn tick<'a>(&'a self, core: &'a Arc<Core>, leader: bool) -> Fut<'a, ()> {
        Box::pin(async move {
            // first, and on every replica: the gateway itself, with no database in the way
            self.beat_gateway(core).await;
            if leader {
                match scaler::pass(self, core).await {
                    Ok(r) if !r.is_quiet() => tracing::info!(?r, "scaler pass"),
                    Ok(_) => {}
                    Err(e) => tracing::warn!(error = %e, "scaler pass failed"),
                }
            }
        })
    }

    fn gateway_heard(&self) -> Option<(bool, i64)> {
        let at = self.gateway_heard_at.load(Ordering::Acquire);
        Some((self.gateway_up_since.load(Ordering::Acquire) > 0, at))
    }

    fn ops(&self) -> Fut<'_, Result<crate::fabric::FabricOps, String>> {
        Box::pin(async move {
            let core = self.core().map_err(|e| e.to_string())?;
            scaler::ops(&core).await.map_err(|e| e.to_string())
        })
    }

    fn migrate(&self, core: Arc<Core>, claim: Claim) -> Fut<'static, ()> {
        let fresh = self
            .fresh_migrations
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&claim.id);
        Box::pin(migrate::run(
            core,
            claim,
            fresh,
            self.clients.clone(),
            self.long_pauses.clone(),
        ))
    }
}

/// Checks whether `sandboxd` already reports `name` as [`sandboxd_api::SandboxState::Running`] (and on `expected_ip`
/// when specified), so a rolling-restart `start` takeover can adopt an already-thawed or already-resumed sandbox.
async fn is_running_on_host(client: &sandboxd_api::Client, name: &str, expected_ip: Option<IpAddr>) -> bool {
    let Ok(listed) = client.list().await else {
        return false;
    };
    listed.sandboxes.iter().any(|s| {
        s.name == name
            && s.state == sandboxd_api::SandboxState::Running
            && expected_ip.is_none_or(|ip| s.ip == ip.to_string())
    })
}

#[cfg(test)]
mod mount_tests {
    use super::*;

    #[test]
    fn a_specs_mounts_are_the_conversations_folders_in_the_deployments_order() {
        let wid = Uuid::from_u128(0x00c0_ffee);
        let pid = Uuid::from_u128(0x00be_ef01);
        assert!(
            spec_mounts(&[], wid, None).is_empty(),
            "none named: the field stays out of the spec"
        );
        let cfg: Vec<crate::config::MountJson> = serde_json::from_value(serde_json::json!([
            {"name": "home", "path": "/home/claude", "quotaGiB": 20, "quotaInodes": 2_000_000},
            {"name": "cache", "path": "/var/cache/x", "quotaGiB": 5, "quotaInodes": 100_000},
        ]))
        .unwrap();
        let got = spec_mounts(&cfg, wid, Some(pid));
        assert_eq!(
            got,
            [
                sandboxd_api::Mount {
                    folder: format!("home/{wid}"),
                    path: "/home/claude".into()
                },
                sandboxd_api::Mount {
                    folder: format!("cache/{wid}"),
                    path: "/var/cache/x".into()
                },
                sandboxd_api::Mount {
                    folder: format!("projects/{pid}"),
                    path: "/project".into()
                },
            ]
        );
    }
}
