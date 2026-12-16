//! EC2 / Spot host provisioning and infrastructure pool lifecycle (hermit 13.5, 13.6, 13.9).
//!
//! Isolates AWS EC2-specific host operations — Spot signal translation, capacity planning, `RunInstances` with
//! Spot-to-On-Demand fallback, `TerminateInstances`, EC2 reconcile, and S3 image bucket pruning — so the scaler,
//! start task, and freeze/evict paths stay cloud- and Spot-agnostic (reading only [`HostDrain`]).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::net::IpAddr;
use std::time::Duration;

use time::OffsetDateTime;

use crate::config::{Config, parse_quantity};
use crate::db::LOCK_CLASS;
use crate::fabric::ec2::{self, Instance};
use crate::fabric::gvisor::now_ms;
use crate::fabric::hosts::{self, HostDrain, HostKind, HostRow, HostStatus};
use crate::fabric::placement::{self, Rules};
use crate::fabric::{FabricError, Launch, gvisor::Gvisor};
use crate::{Core, ms};

/// Lock 7300/7: a host launch (the `booting` rows are inserted and committed; `RunInstances` runs after).
pub const LOCK_LAUNCH: i32 = 7;
/// Demand hints count for this long (13.5).
pub const DEMAND_WINDOW: Duration = Duration::from_secs(120);
/// A live row whose instance is missing is lost after this long (13.9).
pub const MISSING_INSTANCE: Duration = Duration::from_secs(120);
/// Random names drawn for a new host before the launch pass gives up (one in 16.7 million is taken per held name).
pub const HOST_NAME_TRIES: usize = 8;
/// EC2's user data limit.
pub const USER_DATA_MAX: usize = 16 << 10;
/// How long an image stays in the bucket after it was put there, used or not (a pin follows its publish by minutes).
const IMAGE_FRESH: Duration = Duration::from_hours(24);
/// Images of sandboxes started this recently are kept (a replica of a rollout may still start on the image before).
const IMAGE_RECENT_STARTS: Duration = Duration::from_hours(7 * 24);

fn secs(v: u32) -> Duration {
    Config::secs(v)
}

fn age(now: OffsetDateTime, t: OffsetDateTime) -> Duration {
    (now - t).try_into().unwrap_or(Duration::ZERO)
}

/// Threshold below which a Spot rebalance or interruption triggers a cooldown on `(subnet, instance_type)` (5 min).
pub const EARLY_REBALANCE_MS: i64 = 5 * 60 * 1000;

/// Tracks temporary cooldowns for `(subnet_id, instance_type)` pairs that recently received an early (<5 min)
/// AWS Spot rebalance recommendation or interruption notice, avoiding repeated launches into a churning Spot pool.
#[derive(Clone, Debug, Default)]
pub struct SpotCooldowns {
    until_ms: std::collections::BTreeMap<(String, String), i64>,
}

impl SpotCooldowns {
    /// Marks `(subnet, instance_type)` cooled down until `now_ms + cooldown_ms`.
    pub fn record(&mut self, subnet: &str, instance_type: &str, now_ms: i64, cooldown_ms: i64) {
        self.until_ms.insert(
            (subnet.to_owned(), instance_type.to_owned()),
            now_ms.saturating_add(cooldown_ms),
        );
    }

    /// Returns true if `(subnet, instance_type)` is currently in cooldown at `now_ms`.
    #[must_use]
    pub fn is_cooled_down(&self, subnet: &str, instance_type: &str, now_ms: i64) -> bool {
        self.until_ms
            .get(&(subnet.to_owned(), instance_type.to_owned()))
            .is_some_and(|&u| now_ms < u)
    }

    /// Orders candidate `(subnet, instance_type)` pairs for Spot launch: non-cooled-down candidates first.
    #[must_use]
    pub fn spot_candidates<'a>(
        &self,
        subnets: &[&'a str],
        instance_types: &[Option<&'a str>],
        now_ms: i64,
    ) -> Vec<(&'a str, Option<&'a str>)> {
        let mut healthy = Vec::new();
        for &sub in subnets {
            for &ity in instance_types {
                let key_ty = ity.unwrap_or("default");
                if !self.is_cooled_down(sub, key_ty, now_ms) {
                    healthy.push((sub, ity));
                }
            }
        }
        healthy
    }
}

/// Cloud/infrastructure drain signal decoded from a host's heartbeat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostSignal {
    pub drain: HostDrain,
    pub event_kind: &'static str,
    pub message: &'static str,
}

/// Translates cloud-specific host heartbeat flags (EC2 Spot interruption notice / rebalance recommendation) into
/// a generic [`HostDrain`] decision and audit event metadata.
#[must_use]
pub fn classify_host_signals(kind: HostKind, heartbeat: &sandboxd_api::Host) -> Option<HostSignal> {
    if kind != HostKind::Aws {
        return None;
    }
    if heartbeat.spot_interrupted {
        Some(HostSignal {
            drain: HostDrain::Urgent,
            event_kind: "spot-interrupted",
            message: "EC2 Spot interruption notice: retiring host",
        })
    } else if heartbeat.spot_rebalance {
        Some(HostSignal {
            drain: HostDrain::Graceful,
            event_kind: "spot-rebalance",
            message: "EC2 Spot rebalance recommendation: retiring host early",
        })
    } else {
        None
    }
}

/// The numbers behind a launch decision (13.5).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// Free slots on placeable hosts.
    pub available: u32,
    /// Booting AWS hosts x `per_host`.
    pub pending: u32,
    pub per_host: u32,
    /// Demand hints younger than 120 s.
    pub demand: u32,
    /// Starting rows in phase `host`.
    pub waiting: u32,
    /// Sandboxes on retiring hosts (transient launches only).
    pub retiring: u32,
    pub need: u32,
    pub want: i64,
}

/// The plan, inside the launch's transaction.
///
/// # Errors
/// A database error.
pub async fn plan_in(
    t: &aviary_pg::Tx<'_>,
    cfg: &Config,
    rules: &Rules,
    transient: bool,
) -> Result<Plan, aviary_pg::Error> {
    let f = &cfg.file.fabric;
    let sizing = rules.sizing;
    let available: u32 = placement::slots_in(t, rules).await?.iter().map(|s| s.free).sum();
    let latest = t
        .query_opt(
            "select mem_total, mem_reserve, cpus from hosts where kind = 'aws' and mem_total is not null
             order by created_at desc limit 1",
            &[],
        )
        .await?;
    let per_host = if let Some(r) = latest {
        sizing.slots(r.try_get(0)?, r.try_get(1)?, r.try_get(2)?, None)
    } else {
        let fb = &f.aws.fallback_host;
        sizing.slots(
            i64::try_from(parse_quantity(&fb.memory).unwrap_or(0)).unwrap_or(0),
            i64::try_from(parse_quantity(&fb.reserve).unwrap_or(0)).unwrap_or(0),
            i32::try_from(fb.cpus).unwrap_or(0),
            None,
        )
    }
    .max(1);
    let count = |r: aviary_pg::Row| -> Result<u32, aviary_pg::Error> {
        Ok(u32::try_from(r.try_get::<_, i64>(0)?).unwrap_or(u32::MAX))
    };
    let booting = count(
        t.query_one(
            "select count(*) from hosts where kind = 'aws' and status = 'booting'",
            &[],
        )
        .await?,
    )?;
    let waiting = count(
        t.query_one(
            "select count(*) from sandboxes where status = 'starting' and phase = 'host'",
            &[],
        )
        .await?,
    )?;
    let window = ms(DEMAND_WINDOW);
    let demand = count(
        t.query_one(
            "select count(*) from demand_hints d
             where d.at > now() - $1::bigint * interval '1 millisecond'
               and not exists (
                 select 1 from sandboxes s
                 where s.person = d.person
                   and s.status in ('starting', 'ready')
                   and greatest(s.created_at, coalesce(s.ready_at, s.created_at)) >= d.at
               )",
            &[&window],
        )
        .await?,
    )?;
    let retiring = if transient {
        count(
            t.query_one(
                "select count(*) from sandboxes s join hosts h on h.name = s.host
                 where s.status <> 'gone' and h.status = 'retiring'",
                &[],
            )
            .await?,
        )?
    } else {
        0
    };
    let pending = booting.saturating_mul(per_host);
    let need = f.spare_slots + demand + waiting + retiring;
    Ok(Plan {
        available,
        pending,
        per_host,
        demand,
        waiting,
        retiring,
        need,
        want: i64::from(need) - i64::from(available) - i64::from(pending),
    })
}

/// A host the launch decided on: its row is committed `booting` before `RunInstances`.
struct Planned {
    name: String,
    keys: ec2::WgKeys,
    wg_ip: IpAddr,
}

/// Cloud host pool operations bound to a fabric and replica core.
pub struct InfraPool<'a> {
    g: &'a Gvisor,
    core: &'a Core,
}

impl std::fmt::Debug for InfraPool<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InfraPool").finish_non_exhaustive()
    }
}

impl<'a> InfraPool<'a> {
    #[must_use]
    pub fn new(g: &'a Gvisor, core: &'a Core) -> Self {
        Self { g, core }
    }

    /// `launch(reason, transient)` (13.5): under lock 7300/7 decides and inserts the `booting` rows and commits;
    /// then `RunInstances` for each (Spot with automatic On-Demand fallback when enabled).
    ///
    /// # Errors
    /// A database error.
    pub async fn launch(&self, reason: &str, transient: bool) -> Result<Launch, FabricError> {
        launch(self.g, self.core, reason, transient).await
    }

    /// Probes AWS for Spot capacity to launch a single transient Spot consolidation host (never falls back to On-Demand).
    ///
    /// # Errors
    /// A database or non-capacity EC2 error.
    pub async fn launch_spot_consolidation(&self) -> Result<Launch, FabricError> {
        launch_spot_consolidation(self.g, self.core).await
    }

    /// `TerminateInstances` for a host whose row is already `gone`, and its `terminate` event.
    pub async fn terminate_instance(&self, h: &HostRow, reason: &str) {
        terminate_instance(self.g, self.core, h, reason).await;
    }

    /// 13.9: terminates unknown instances older than `orphanInstanceSeconds`, fills in missing private addresses,
    /// and returns live host rows whose cloud instances have vanished past [`MISSING_INSTANCE`].
    ///
    /// # Errors
    /// A database or EC2 API error.
    pub async fn reconcile(&self) -> Result<Vec<HostRow>, FabricError> {
        reconcile(self.g, self.core).await
    }

    /// `fabric.aws.pruneImages`: removes unused image objects from the S3 image bucket.
    ///
    /// # Errors
    /// A database or S3 API error.
    pub async fn prune_images(&self) -> Result<(), FabricError> {
        prune_images(self.g, self.core).await
    }
}

/// `launch(reason, transient)` (13.5): under lock 7300/7 decides and inserts the `booting` rows and commits; then
/// `RunInstances` for each. `transient`: one more than `maxHosts` while a retiring host still has sandboxes.
///
/// # Errors
/// A database error.
pub async fn launch(g: &Gvisor, core: &Core, reason: &str, transient: bool) -> Result<Launch, FabricError> {
    let f = &core.cfg.file.fabric;
    let enabled: bool = core
        .pool
        .get()
        .await?
        .query_one("select sandboxes_enabled from controls where id = 1", &[])
        .await?
        .try_get(0)?;
    if f.aws.max_hosts == 0 || !enabled || g.ec2.is_none() || g.host_secrets.is_none() {
        return Ok(Launch::Off);
    }
    let sizing = Gvisor::sizing(&core.cfg);
    let dead = secs(f.host_dead_seconds);
    let cfg = core.cfg.clone();
    let max_hosts = f.aws.max_hosts;
    let host_cidr = f.host_cidr.clone();
    let gateway = f.gateway.name.clone();
    // borrowed: the transaction may run more than once (aviary_pg::tx!)
    let (cfg, host_cidr, gateway) = (&cfg, &host_cidr, &gateway);
    let decided = aviary_pg::tx!(&core.pool, |t| -> Result<
        (Launch, Vec<Planned>, Plan, String),
        FabricError,
    > {
        t.execute(
            "select pg_advisory_xact_lock($1::int4, $2::int4)",
            &[&LOCK_CLASS, &LOCK_LAUNCH],
        )
        .await?;
        let rules = placement::rules_in(t, sizing, dead, !cfg.file.sandbox.storage.is_nvme_s3()).await?;
        let plan = plan_in(t, cfg, &rules, transient).await?;
        if plan.want <= 0 {
            return Ok((Launch::Planned, Vec::new(), plan, String::new()));
        }
        let hosts = hosts::live_in(t).await?;
        let aws: Vec<&HostRow> = hosts.iter().filter(|h| h.kind == HostKind::Aws).collect();
        let retiring = aws.iter().filter(|h| h.status == HostStatus::Retiring).count();
        let cap = if transient && retiring > 0 {
            max_hosts + 1
        } else {
            max_hosts
        };
        let count = if transient { aws.len() } else { aws.len() - retiring };
        let room = i64::from(cap) - i64::try_from(count).unwrap_or(i64::MAX);
        let n = (plan.want + i64::from(plan.per_host) - 1) / i64::from(plan.per_host);
        let n = n.min(room);
        if n <= 0 {
            return Ok((Launch::Full, Vec::new(), plan, String::new()));
        }
        let Some(gw_key) = hosts
            .iter()
            .find(|h| h.name == *gateway)
            .and_then(|h| h.wg_public_key.clone())
        else {
            // before the gateway's first heartbeat: the next pass launches (the waiting start counts)
            return Ok((Launch::Planned, Vec::new(), plan, String::new()));
        };
        let mut used: BTreeSet<IpAddr> = hosts.iter().map(|h| h.wg_ip).collect();
        let mut planned = Vec::new();
        for _ in 0..n {
            let ip = placement::free_address(host_cidr, &used, 10, Some(251))
                .ok_or_else(|| FabricError("no free host address".into()))?;
            let ip = IpAddr::V4(ip);
            used.insert(ip);
            let keys = ec2::wg_keys().map_err(|_| FabricError("no random source".into()))?;
            let url = format!("https://{ip}:{}", sandboxd_api::PORT);
            let name = insert_host(t, &url, ip, &keys.public_key, &|| {
                ec2::host_name().map_err(|_| FabricError("no random source".into()))
            })
            .await?;
            planned.push(Planned { name, keys, wg_ip: ip });
        }
        Ok((Launch::Launched, planned, plan, gw_key))
    })
    .await?;
    let (answer, planned, plan, gw_key) = decided;
    if planned.is_empty() {
        return Ok(answer);
    }
    let why = format!(
        "{reason}; need {} (demand {}, waiting {}), planned {} (available {}, pending {}), {} slots per host",
        plan.need,
        plan.demand,
        plan.waiting,
        plan.available + plan.pending,
        plan.available,
        plan.pending,
        plan.per_host
    );
    for p in planned {
        // Demand and retiring-host replacement launches always pick On-Demand for fast, predictable cold start
        // and disruption-free Spot eviction recovery; background Spot consolidation moves steady-state sandboxes
        // onto Spot via live migration once capacity is available.
        run_instance(g, core, &p, &gw_key, &why, transient, LaunchMarket::OnDemandOnly).await?;
    }
    Ok(Launch::Launched)
}

/// Probes AWS for Spot capacity and launches a single transient Spot consolidation host (never falling back to
/// On-Demand). Returns `Launch::Planned` silently when Spot capacity is unavailable or all candidates are cooled down.
///
/// # Errors
/// Database errors or non-capacity EC2 errors.
pub async fn launch_spot_consolidation(g: &Gvisor, core: &Core) -> Result<Launch, FabricError> {
    let f = &core.cfg.file.fabric;
    if g.ec2.is_none() || !f.aws.spot || f.aws.spot_probe_seconds == 0 {
        return Ok(Launch::Planned);
    }
    let subnets = f.aws.effective_subnets();
    let instance_types = f.aws.effective_instance_types();
    let now_ms = time::OffsetDateTime::now_utc().unix_timestamp() * 1000;
    let candidates = g
        .spot_cooldowns
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .spot_candidates(&subnets, &instance_types, now_ms);
    if candidates.is_empty() {
        return Ok(Launch::Planned);
    }
    let max_hosts = usize::try_from(f.aws.max_hosts).unwrap_or(usize::MAX).saturating_add(1);
    let host_cidr = &f.host_cidr;
    let gateway = &f.gateway.name;
    let planned: Option<(Planned, String)> =
        aviary_pg::tx!(&core.pool, |t| -> Result<Option<(Planned, String)>, FabricError> {
            t.execute(
                "select pg_advisory_xact_lock($1::int4, $2::int4)",
                &[&LOCK_CLASS, &LOCK_LAUNCH],
            )
            .await?;
            let live = hosts::live_in(t).await?;
            let Some(gw_key) = live
                .iter()
                .find(|h| h.name == *gateway)
                .and_then(|h| h.wg_public_key.clone())
            else {
                return Ok(None);
            };
            let aws_count = live.iter().filter(|h| h.kind == HostKind::Aws).count();
            if aws_count >= max_hosts {
                return Ok(None);
            }
            if live
                .iter()
                .any(|h| h.kind == HostKind::Aws && h.status == HostStatus::Booting)
            {
                return Ok(None);
            }
            let used: BTreeSet<IpAddr> = live.iter().map(|h| h.wg_ip).collect();
            let Some(ip) = placement::free_address(host_cidr, &used, 10, Some(251)) else {
                return Ok(None);
            };
            let ip = IpAddr::V4(ip);
            let keys = ec2::wg_keys().map_err(|_| FabricError("no random source".into()))?;
            let url = format!("https://{ip}:{}", sandboxd_api::PORT);
            let name = insert_host(t, &url, ip, &keys.public_key, &|| {
                ec2::host_name().map_err(|_| FabricError("no random source".into()))
            })
            .await?;
            Ok(Some((Planned { name, keys, wg_ip: ip }, gw_key)))
        })
        .await?;
    let Some((p, gw_key)) = planned else {
        return Ok(Launch::Planned);
    };
    let launched = run_instance(g, core, &p, &gw_key, "spot consolidation", true, LaunchMarket::SpotOnly).await?;
    Ok(if launched { Launch::Launched } else { Launch::Planned })
}

/// Inserts a new host's `booting` row under a name from `names` (the launch pass: [`ec2::host_name`], random), drawn
/// again while the name is one `hosts` holds already (an imported old host, hermit 22.3, or an earlier one of
/// hermit's own); returns the name.
///
/// # Errors
/// The database, `names`, or [`HOST_NAME_TRIES`] names all taken.
pub async fn insert_host(
    t: &aviary_pg::Tx<'_>,
    url: &str,
    ip: IpAddr,
    public_key: &str,
    names: &(dyn Fn() -> Result<String, FabricError> + Sync),
) -> Result<String, FabricError> {
    for _ in 0..HOST_NAME_TRIES {
        let name = names()?;
        let made = t
            .execute(
                "insert into hosts (name, kind, url, wg_ip, wg_public_key, status)
                 values ($1, 'aws', $2, $3, $4, 'booting') on conflict (name) do nothing",
                &[&name, &url, &ip, &public_key],
            )
            .await?;
        if made == 1 {
            return Ok(name);
        }
    }
    Err(FabricError("no free host name".into()))
}

/// The user data of a new host (13.5); at most 16 KiB.
#[must_use]
pub fn user_data(
    cfg: &Config,
    name: &str,
    wg_ip: IpAddr,
    private_key: &str,
    gateway_key: &str,
    s: &crate::fabric::gvisor::HostSecrets,
) -> serde_json::Value {
    let f = &cfg.file.fabric;
    let gw_ip = crate::fabric::scaler::gateway_ip(&f.gateway.url)
        .map(|i| i.to_string())
        .unwrap_or_default();
    let mut ud = serde_json::json!({
        "host": {
            "name": name,
            "role": "burst",
            "wgAddress": wg_ip.to_string(),
            "hostCidr": f.host_cidr,
            "controlCidr": f.control_cidr,
            "sandboxCidr": f.sandbox_cidr,
            "egressVip": f.egress_vip.to_string(),
            "egressPorts": f.egress_ports.iter().map(|p| [p.vip, p.target]).collect::<Vec<_>>(),
            "reserveMemory": parse_quantity(&f.aws.fallback_host.reserve).unwrap_or(1 << 30),
            // the image bucket when the deployment has one, else the gateway's image server
            "imageSource": f.aws.image_source().unwrap_or_else(|| format!("http://{gw_ip}:{}", sandboxd_api::IMAGE_PORT)),
            // sandboxd's host.json names the hub peer `hub` (crates/sandboxd/src/config.rs)
            "hub": {
                "publicKey": gateway_key,
                "endpoint": f.gateway.endpoint,
                "allowedIps": [f.host_cidr.clone(), f.control_cidr.clone(), format!("{}/32", f.egress_vip)],
            },
        },
        "wgPrivateKey": private_key,
        "tls": { "ca": s.ca, "cert": s.cert, "key": s.key },
    });
    if !s.juicefs_meta_url.is_empty() {
        ud["juicefs"] = serde_json::json!({
            "metaUrl": s.juicefs_meta_url,
            "metaPassword": s.juicefs_meta_password,
            "rootSquash": "1000:1000",
        });
    }
    // named only when on: a deployment without it sends the host.json it always sent
    if f.direct_egress {
        ud["host"]["directEgress"] = true.into();
    }
    ud
}

/// Builds EC2 launch overrides only when deviating from the launch template's default subnet or instance type.
///
/// Leaving `subnet_id` as `None` for the template's primary subnet avoids `InvalidParameterCombination` when the
/// launch template defines `NetworkInterfaces[0]`; overriding to a secondary AZ passes `security_group_id` so
/// `ec2::Aws` replaces `NetworkInterfaces[0]` cleanly with public IPv4 + IPv6 + the host security group.
#[must_use]
pub(crate) fn launch_overrides<'a>(
    default_subnet: &str,
    default_type: Option<&str>,
    security_group: Option<&'a str>,
    chosen_subnet: &'a str,
    chosen_type: Option<&'a str>,
) -> ec2::LaunchOverrides<'a> {
    let subnet_id = (chosen_subnet != default_subnet).then_some(chosen_subnet);
    let security_group_id = subnet_id.and(security_group);
    let instance_type = chosen_type.filter(|t| Some(*t) != default_type);
    ec2::LaunchOverrides {
        subnet_id,
        security_group_id,
        instance_type,
    }
}

/// Builds the `(subnet, instance_type, spot)` dry-run verification matrix for `hermit check-aws`.
#[must_use]
pub fn aws_launch_matrix(aws: &crate::config::AwsJson) -> Vec<(&str, Option<&str>, bool)> {
    let subnets = aws.effective_subnets();
    let types = aws.effective_instance_types();
    let markets: &[bool] = if aws.spot { &[true, false] } else { &[false] };
    let mut out = Vec::with_capacity(subnets.len() * types.len() * markets.len());
    for &sub in &subnets {
        for &ity in &types {
            for &spot in markets {
                out.push((sub, ity, spot));
            }
        }
    }
    out
}

/// Validates every configured AWS launch candidate via `RunInstances(DryRun = true)` (`$0`, launches 0 instances).
///
/// # Errors
/// Returns an error naming the first failing `(subnet, instance_type, market)` and its AWS error code/message.
pub async fn check_aws_launches(ec2: &dyn ec2::Ec2, aws: &crate::config::AwsJson) -> Result<usize, String> {
    let mut tags: Vec<(String, String)> = aws.tags.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    tags.push(("Name".into(), "hermit-host-dry-run".into()));
    let matrix = aws_launch_matrix(aws);
    for &(sub, ity, spot) in &matrix {
        let ov = launch_overrides(
            &aws.subnet,
            aws.instance_type.as_deref(),
            aws.security_group.as_deref(),
            sub,
            ity,
        );
        ec2.dry_run_instance_with(&aws.launch_template, "{}", &tags, spot, ov)
            .await
            .map_err(|e| {
                let market = if spot { "spot" } else { "on-demand" };
                let ty = ity.unwrap_or("template-default");
                format!("subnet={sub} type={ty} market={market}: {}: {}", e.code, e.message)
            })?;
    }
    Ok(matrix.len())
}

struct LaunchOutcome {
    result: Result<ec2::Instance, ec2::Ec2Error>,
    subnet: String,
    instance_type: Option<String>,
    market: &'static str,
    spot_fallback: Option<String>,
}

/// Launches a host across `(subnet, instance_type)` candidates using one unified market loop (`[Spot, On-Demand]`
/// when `aws.spot` is true, or `[On-Demand]` when false). For each market with multiple candidates, tries
/// `CreateFleet(Type=instant)` first (falling back to sequential `RunInstances` only if `CreateFleet` is unsupported
/// or unauthorized); on capacity exhaustion, advances across candidates and markets identically for Spot and On-Demand.
/// Which EC2 purchase market(s) a launch attempt may try.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchMarket {
    /// On-Demand only: used for demand cold-starts and retiring-host replacements (fast, predictable boot).
    OnDemandOnly,
    /// Spot only: used for background consolidation probes (no On-Demand fallback if Spot is dry).
    SpotOnly,
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
async fn launch_across_candidates(
    ec2: &dyn ec2::Ec2,
    aws: &crate::config::AwsJson,
    host: &str,
    ud: &str,
    tags: &[(String, String)],
    candidates: &[(&str, Option<&str>)],
    fallback_subnet: &str,
    fallback_type: Option<&str>,
    launch_market: LaunchMarket,
) -> LaunchOutcome {
    let fallback_pair = [(fallback_subnet, fallback_type)];
    let list = if candidates.is_empty() {
        &fallback_pair[..]
    } else {
        candidates
    };
    let markets: &[bool] = match launch_market {
        LaunchMarket::OnDemandOnly => &[false],
        LaunchMarket::SpotOnly => &[true],
    };
    let mut spot_fallback: Option<String> = None;
    let mut last_err: Option<ec2::Ec2Error> = None;
    let mut last_subnet = fallback_subnet.to_owned();
    let mut last_type = fallback_type.map(str::to_owned);

    for &spot in markets {
        let market = if spot { "spot" } else { "on-demand" };
        let mut try_sequential = true;
        if list.len() > 1 {
            match ec2
                .create_fleet_instant(&aws.launch_template, ud, tags, spot, list)
                .await
            {
                Ok(fi) => {
                    return LaunchOutcome {
                        result: Ok(fi.instance),
                        subnet: fi.subnet_id.unwrap_or_else(|| fallback_subnet.to_owned()),
                        instance_type: fi.instance_type.or_else(|| fallback_type.map(str::to_owned)),
                        market,
                        spot_fallback,
                    };
                }
                Err(e) if ec2::is_spot_fallback_error(&e.code) => {
                    tracing::warn!(
                        host,
                        market,
                        code = %e.code,
                        error = %e.message,
                        "EC2 CreateFleet(instant) capacity unavailable across candidates"
                    );
                    if spot {
                        spot_fallback = Some(e.code.clone());
                    }
                    last_err = Some(e);
                    try_sequential = false;
                }
                Err(e) if e.code == "not_supported" || e.code == "UnauthorizedOperation" => {
                    tracing::debug!(
                        host,
                        market,
                        code = %e.code,
                        "EC2 CreateFleet(instant) unavailable; falling back to RunInstances candidate loop"
                    );
                }
                Err(e) => {
                    return LaunchOutcome {
                        result: Err(e),
                        subnet: last_subnet,
                        instance_type: last_type,
                        market,
                        spot_fallback,
                    };
                }
            }
        }

        if try_sequential {
            for &(sub, ity) in list {
                let ov = launch_overrides(
                    &aws.subnet,
                    aws.instance_type.as_deref(),
                    aws.security_group.as_deref(),
                    sub,
                    ity,
                );
                last_subnet = sub.to_owned();
                last_type = ity.map(str::to_owned);
                match ec2.run_instance_with(&aws.launch_template, ud, tags, spot, ov).await {
                    Ok(inst) => {
                        return LaunchOutcome {
                            result: Ok(inst),
                            subnet: last_subnet,
                            instance_type: last_type,
                            market,
                            spot_fallback,
                        };
                    }
                    Err(e) if ec2::is_spot_fallback_error(&e.code) => {
                        tracing::warn!(
                            host,
                            market,
                            subnet = sub,
                            instance_type = ity.unwrap_or("template-default"),
                            code = %e.code,
                            error = %e.message,
                            "AWS launch failed on candidate; trying next AZ/type"
                        );
                        if spot {
                            spot_fallback = Some(e.code.clone());
                        }
                        last_err = Some(e);
                    }
                    Err(e) => {
                        return LaunchOutcome {
                            result: Err(e),
                            subnet: last_subnet,
                            instance_type: last_type,
                            market,
                            spot_fallback,
                        };
                    }
                }
            }
        }

        if spot {
            if spot_fallback.is_none() {
                spot_fallback = Some("SpotCooldownExhausted".into());
            }
            tracing::warn!(
                host,
                subnet = %last_subnet,
                reason = spot_fallback.as_deref().unwrap_or("unknown"),
                "all Spot candidates failed or cooled down; falling back to on-demand"
            );
        }
    }

    LaunchOutcome {
        result: Err(last_err.unwrap_or_else(|| ec2::Ec2Error {
            code: "InsufficientInstanceCapacity".into(),
            message: "no launch candidates succeeded".into(),
        })),
        subnet: last_subnet,
        instance_type: last_type,
        market: "on-demand",
        spot_fallback,
    }
}

#[allow(clippy::many_single_char_names, clippy::too_many_lines)]
async fn run_instance(
    g: &Gvisor,
    core: &Core,
    p: &Planned,
    gw_key: &str,
    reason: &str,
    transient: bool,
    launch_market: LaunchMarket,
) -> Result<bool, FabricError> {
    let (Some(ec2), Some(secrets)) = (&g.ec2, &g.host_secrets) else {
        return Ok(false);
    };
    let f = &core.cfg.file.fabric;
    let ud = user_data(&core.cfg, &p.name, p.wg_ip, &p.keys.private_key, gw_key, secrets).to_string();
    let mut tags: Vec<(String, String)> = f.aws.tags.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    tags.push(("Name".into(), format!("hermit-host-{}", p.name)));
    let subnets = f.aws.effective_subnets();
    let instance_types = f.aws.effective_instance_types();
    let default_subnet = subnets.first().copied().unwrap_or(f.aws.subnet.as_str());
    let default_type = instance_types.first().copied().flatten();
    let now_ms = time::OffsetDateTime::now_utc().unix_timestamp() * 1000;
    let LaunchOutcome {
        result: r,
        subnet: chosen_subnet,
        instance_type: chosen_type,
        market,
        spot_fallback,
    } = if ud.len() > USER_DATA_MAX {
        LaunchOutcome {
            result: Err(ec2::Ec2Error {
                code: "UserDataTooLarge".into(),
                message: format!("{} bytes of user data", ud.len()),
            }),
            subnet: default_subnet.to_owned(),
            instance_type: default_type.map(str::to_owned),
            market: if launch_market == LaunchMarket::SpotOnly {
                "spot"
            } else {
                "on-demand"
            },
            spot_fallback: None,
        }
    } else {
        let candidates = if launch_market == LaunchMarket::SpotOnly {
            g.spot_cooldowns
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .spot_candidates(&subnets, &instance_types, now_ms)
        } else {
            let mut all = Vec::with_capacity(subnets.len() * instance_types.len());
            for &s in &subnets {
                for &ity in &instance_types {
                    all.push((s, ity));
                }
            }
            all
        };
        launch_across_candidates(
            ec2.as_ref(),
            &f.aws,
            &p.name,
            &ud,
            &tags,
            &candidates,
            default_subnet,
            default_type,
            launch_market,
        )
        .await
    };
    let c = core.pool.get().await?;
    match r {
        Ok(inst) => {
            let init_info = serde_json::json!({
                "subnetId": chosen_subnet,
                "instanceType": chosen_type,
                "market": market,
            });
            c.execute(
                "update hosts set instance_id = $2, private_ip = $3, info = coalesce(info, '{}'::jsonb) || $4::jsonb where name = $1",
                &[&p.name, &inst.id, &inst.private_ip, &init_info],
            )
            .await?;
            tracing::info!(
                host = %p.name,
                instance = %inst.id,
                subnet = %chosen_subnet,
                instance_type = chosen_type.as_deref().unwrap_or("template-default"),
                market,
                reason,
                "AWS host launched"
            );
            let mut ev = serde_json::json!({
                "instance": inst.id,
                "subnet": chosen_subnet,
                "instanceType": chosen_type,
                "reason": reason,
                "transient": transient,
                "market": market
            });
            if let Some(code) = &spot_fallback {
                ev["spotFallback"] = serde_json::json!(code);
            }
            hosts::event(&core.pool, "launch", Some(&p.name), None, ev).await;
            // Push the new host's WireGuard public key to hermit-gw immediately (tens of ms) while EC2 is still
            // provisioning, instead of waiting for the next scaler tick.
            if let Err(e) = g.push_gateway_peers(core).await {
                tracing::warn!(host = %p.name, error = %e, "immediate gateway peer push after launch failed");
            }
            Ok(true)
        }
        Err(e) if launch_market == LaunchMarket::SpotOnly && ec2::is_spot_fallback_error(&e.code) => {
            c.execute(
                "update hosts set status = 'gone', gone_at = now(), gone_reason = 'spot capacity unavailable' where name = $1",
                &[&p.name],
            )
            .await?;
            tracing::info!(
                host = %p.name,
                code = %e.code,
                "spot consolidation probe: no Spot capacity available; keeping On-Demand host"
            );
            Ok(false)
        }
        Err(e) => {
            let why = crate::db::clip(&format!("launch failed: {e}"), 500);
            c.execute(
                "update hosts set status = 'gone', gone_at = now(), gone_reason = $2 where name = $1",
                &[&p.name, &why],
            )
            .await?;
            tracing::error!(host = %p.name, code = %e.code, error = %e.message, "AWS launch failed");
            hosts::event(
                &core.pool,
                "launch-failed",
                Some(&p.name),
                None,
                serde_json::json!({"reason": reason, "code": e.code, "error": crate::db::clip(&e.message, 300)}),
            )
            .await;
            Ok(false)
        }
    }
}

/// `TerminateInstances` for a host whose row is already `gone`, and its `terminate` event.
pub async fn terminate_instance(g: &Gvisor, core: &Core, h: &HostRow, reason: &str) {
    if let (Some(id), Some(ec2)) = (&h.instance_id, &g.ec2)
        && let Err(e) = ec2.terminate(std::slice::from_ref(id)).await
    {
        // the reconcile terminates it as an orphan later
        tracing::warn!(host = %h.name, error = %e, "terminate failed");
    }
    let up_ms = ms(age(OffsetDateTime::now_utc(), h.created_at));
    hosts::event(
        &core.pool,
        "terminate",
        Some(&h.name),
        None,
        serde_json::json!({"instance": h.instance_id, "reason": reason, "upMs": up_ms}),
    )
    .await;
}

/// 13.9: unknown instances older than `orphanInstanceSeconds` are terminated; missing private addresses are filled
/// in; live rows whose instance has vanished past [`MISSING_INSTANCE`] are returned so the caller marks them lost.
///
/// # Errors
/// A database or EC2 API error.
pub async fn reconcile(g: &Gvisor, core: &Core) -> Result<Vec<HostRow>, FabricError> {
    let Some(ec2) = &g.ec2 else {
        return Ok(Vec::new());
    };
    let f = &core.cfg.file.fabric;
    let tags: Vec<(String, String)> = f.aws.tags.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let insts = ec2.describe(&tags).await.map_err(|e| FabricError(e.to_string()))?;
    let rows: Vec<HostRow> = core
        .pool
        .get()
        .await?
        .query("select * from hosts where kind = 'aws'", &[])
        .await?
        .iter()
        .map(HostRow::from_row)
        .collect::<Result<_, _>>()?;
    let known: HashMap<&str, &HostRow> = rows
        .iter()
        .filter(|r| r.status != HostStatus::Gone)
        .filter_map(|r| Some((r.instance_id.as_deref()?, r)))
        .collect();
    let now = now_ms();
    let orphans: Vec<String> = insts
        .iter()
        .filter(|i| {
            !known.contains_key(i.id.as_str())
                && i.state != "shutting-down"
                && now - i.launched_ms > ms(secs(f.orphan_instance_seconds))
        })
        .map(|i| i.id.clone())
        .collect();
    if !orphans.is_empty() {
        tracing::warn!(instances = ?orphans, "terminating instances hermit does not know");
        ec2.terminate(&orphans).await.map_err(|e| FabricError(e.to_string()))?;
        for id in &orphans {
            hosts::event(
                &core.pool,
                "terminate",
                None,
                None,
                serde_json::json!({"instance": id, "reason": "orphan"}),
            )
            .await;
        }
    }
    let running: HashMap<&str, &Instance> = insts.iter().map(|i| (i.id.as_str(), i)).collect();
    let mut missing = Vec::new();
    for h in known.values() {
        let id = h.instance_id.as_deref().unwrap_or_default();
        match running.get(id) {
            None if age(OffsetDateTime::now_utc(), h.created_at) > MISSING_INSTANCE => {
                missing.push((*h).clone());
            }
            Some(i) if h.private_ip.is_none() && i.private_ip.is_some() => {
                core.pool
                    .get()
                    .await?
                    .execute(
                        "update hosts set private_ip = $2 where name = $1",
                        &[&h.name, &i.private_ip],
                    )
                    .await?;
            }
            _ => {}
        }
    }
    Ok(missing)
}

/// The image objects to delete: `images/<64 hex>.tar.zst` whose digest (`sha256:<hex>`) is not in `keep` and that were
/// written before `fresh_before` (unix ms). Any other key is left alone.
#[must_use]
pub fn unused_images<S: std::hash::BuildHasher>(
    objects: &[(String, i64)],
    keep: &HashSet<String, S>,
    fresh_before: i64,
) -> Vec<String> {
    objects
        .iter()
        .filter(|(k, at)| {
            let Some(hex) = k.strip_prefix("images/").and_then(|r| r.strip_suffix(".tar.zst")) else {
                return false;
            };
            hex.len() == 64
                && hex.bytes().all(|c| c.is_ascii_hexdigit())
                && !keep.contains(&format!("sha256:{hex}"))
                && *at < fresh_before
        })
        .map(|(k, _)| k.clone())
        .collect()
}

/// `fabric.aws.pruneImages`: the bucket's images no one uses go ([`unused_images`] over the configured image, the
/// images of the sandboxes not gone and of those started in the last [`IMAGE_RECENT_STARTS`]).
///
/// # Errors
/// A database or S3 API error.
pub async fn prune_images(g: &Gvisor, core: &Core) -> Result<(), FabricError> {
    let aws = &core.cfg.file.fabric.aws;
    let (Some(ec2), Some(bucket), true) = (&g.ec2, &aws.image_bucket, aws.prune_images) else {
        return Ok(());
    };
    let recent = ms(IMAGE_RECENT_STARTS);
    let mut keep: HashSet<String> = core
        .pool
        .get()
        .await?
        .query(
            "select distinct image from sandboxes
              where image is not null and (status <> 'gone' or created_at > now() - $1::bigint * interval '1 millisecond')",
            &[&recent],
        )
        .await?
        .iter()
        .map(|r| r.get::<_, String>(0))
        .collect();
    keep.insert(core.cfg.image_digest.clone());
    let objects = ec2
        .list_objects(bucket, "images/")
        .await
        .map_err(|e| FabricError(e.to_string()))?;
    for key in unused_images(&objects, &keep, now_ms() - ms(IMAGE_FRESH)) {
        match ec2.delete_object(bucket, &key).await {
            Ok(()) => tracing::info!(bucket = %bucket, key = %key, "image no one uses deleted"),
            Err(e) => tracing::warn!(bucket = %bucket, key = %key, error = %e, "image no one uses: delete failed"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn sample_host() -> sandboxd_api::Host {
        serde_json::from_str(include_str!("../../../sandboxd-api/fixtures/host.json")).unwrap()
    }

    #[test]
    fn classify_host_signals_translates_spot_notices_to_host_drain() {
        let mut h = sample_host();
        assert_eq!(classify_host_signals(HostKind::Aws, &h), None);
        assert_eq!(classify_host_signals(HostKind::Gateway, &h), None);

        h.spot_rebalance = true;
        let sig = classify_host_signals(HostKind::Aws, &h).unwrap();
        assert_eq!(sig.drain, HostDrain::Graceful);
        assert_eq!(sig.event_kind, "spot-rebalance");
        assert_eq!(classify_host_signals(HostKind::Gateway, &h), None);

        h.spot_interrupted = true;
        let sig = classify_host_signals(HostKind::Aws, &h).unwrap();
        assert_eq!(sig.drain, HostDrain::Urgent);
        assert_eq!(sig.event_kind, "spot-interrupted");
    }

    #[test]
    fn unused_images_keep_what_is_used_or_fresh_and_only_touch_image_keys() {
        let h = |c: &str| c.repeat(32);
        let objects = vec![
            (format!("images/{}.tar.zst", h("aa")), 10),
            (format!("images/{}.tar.zst", h("bb")), 10),
            (format!("images/{}.tar.zst", h("cc")), 1_000),
            ("images/short.tar.zst".to_owned(), 10),
            ("frozen/x/y".to_owned(), 10),
        ];
        let keep: HashSet<String> = [format!("sha256:{}", h("aa"))].into_iter().collect();
        assert_eq!(
            unused_images(&objects, &keep, 500),
            vec![format!("images/{}.tar.zst", h("bb"))]
        );
    }

    #[test]
    fn spot_cooldowns_skip_early_rebalanced_az_type_pairs_until_expiry() {
        let mut cd = SpotCooldowns::default();
        let subnets = ["subnet-1a", "subnet-1b", "subnet-1c"];
        let types = [Some("m6id.xlarge"), Some("m7id.xlarge")];
        cd.record("subnet-1a", "m6id.xlarge", 1_000, 1_200_000);
        assert!(cd.is_cooled_down("subnet-1a", "m6id.xlarge", 500_000));
        assert!(!cd.is_cooled_down("subnet-1a", "m6id.xlarge", 1_201_000));

        let cands = cd.spot_candidates(&subnets, &types, 500_000);
        assert_eq!(cands.len(), 5);
        assert!(!cands.contains(&("subnet-1a", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1b", Some("m6id.xlarge"))));
        assert!(cands.contains(&("subnet-1a", Some("m7id.xlarge"))));
    }

    #[test]
    fn launch_overrides_omit_defaults_and_include_sg_for_secondary_az() {
        let same = launch_overrides(
            "subnet-1a",
            Some("m6id.xlarge"),
            Some("sg-123"),
            "subnet-1a",
            Some("m6id.xlarge"),
        );
        assert_eq!(same, ec2::LaunchOverrides::default());

        let secondary = launch_overrides(
            "subnet-1a",
            Some("m6id.xlarge"),
            Some("sg-123"),
            "subnet-1b",
            Some("c6id.xlarge"),
        );
        assert_eq!(
            secondary,
            ec2::LaunchOverrides {
                subnet_id: Some("subnet-1b"),
                security_group_id: Some("sg-123"),
                instance_type: Some("c6id.xlarge"),
            }
        );
    }

    #[test]
    fn aws_launch_matrix_covers_every_subnet_type_and_market() {
        let aws = crate::config::AwsJson {
            region: "eu-central-1".into(),
            launch_template: "lt-test".into(),
            max_hosts: 5,
            subnet: "subnet-1a".into(),
            subnets: vec!["subnet-1a".into(), "subnet-1b".into()],
            security_group: Some("sg-123".into()),
            instance_type: Some("m6id.xlarge".into()),
            instance_types: vec!["m6id.xlarge".into(), "c6id.xlarge".into()],
            rebalance_cooldown_seconds: 1800,
            spot_probe_seconds: 300,
            tags: std::collections::BTreeMap::new(),
            fallback_host: crate::config::FallbackHost {
                memory: "15Gi".into(),
                reserve: "1Gi".into(),
                cpus: 4,
            },
            disk_gib: Some(220),
            image_bucket: None,
            prune_images: false,
            spot: true,
        };
        let m = aws_launch_matrix(&aws);
        assert_eq!(m.len(), 8);
        assert!(m.contains(&("subnet-1a", Some("m6id.xlarge"), true)));
        assert!(m.contains(&("subnet-1a", Some("m6id.xlarge"), false)));
        assert!(m.contains(&("subnet-1b", Some("c6id.xlarge"), true)));
        assert!(m.contains(&("subnet-1b", Some("c6id.xlarge"), false)));
    }

    type DryRunCall = (String, Option<String>, Option<String>, Option<String>, bool);

    struct DryRunFakeEc2 {
        fail_on_subnet: Option<String>,
        calls: std::sync::Mutex<Vec<DryRunCall>>,
    }

    impl ec2::Ec2 for DryRunFakeEc2 {
        fn run_instance<'a>(
            &'a self,
            _template: &'a str,
            _user_data: &'a str,
            _tags: &'a [(String, String)],
            _spot: bool,
        ) -> crate::fabric::Fut<'a, Result<ec2::Instance, ec2::Ec2Error>> {
            Box::pin(async { unreachable!("check_aws_launches must only use dry_run_instance_with") })
        }

        fn dry_run_instance_with<'a>(
            &'a self,
            template: &'a str,
            _user_data: &'a str,
            _tags: &'a [(String, String)],
            spot: bool,
            overrides: ec2::LaunchOverrides<'a>,
        ) -> crate::fabric::Fut<'a, Result<(), ec2::Ec2Error>> {
            self.calls.lock().unwrap().push((
                template.to_owned(),
                overrides.subnet_id.map(ToOwned::to_owned),
                overrides.security_group_id.map(ToOwned::to_owned),
                overrides.instance_type.map(ToOwned::to_owned),
                spot,
            ));
            let fail = self.fail_on_subnet.is_some() && self.fail_on_subnet.as_deref() == overrides.subnet_id;
            Box::pin(async move {
                if fail {
                    Err(ec2::Ec2Error {
                        code: "InvalidParameterCombination".into(),
                        message: "Network interfaces and an instance-level subnet ID may not be specified".into(),
                    })
                } else {
                    Ok(())
                }
            })
        }

        fn terminate<'a>(&'a self, _ids: &'a [String]) -> crate::fabric::Fut<'a, Result<(), ec2::Ec2Error>> {
            Box::pin(async { Ok(()) })
        }

        fn describe<'a>(
            &'a self,
            _tags: &'a [(String, String)],
        ) -> crate::fabric::Fut<'a, Result<Vec<ec2::Instance>, ec2::Ec2Error>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn has_object<'a>(
            &'a self,
            _bucket: &'a str,
            _key: &'a str,
        ) -> crate::fabric::Fut<'a, Result<bool, ec2::Ec2Error>> {
            Box::pin(async { Ok(true) })
        }
    }

    #[tokio::test]
    async fn check_aws_launches_validates_all_candidates_and_fails_on_aws_error() {
        let aws = crate::config::AwsJson {
            region: "eu-central-1".into(),
            launch_template: "hermit-host".into(),
            max_hosts: 5,
            subnet: "subnet-1a".into(),
            subnets: vec!["subnet-1a".into(), "subnet-1b".into()],
            security_group: Some("sg-123".into()),
            instance_type: Some("m6id.xlarge".into()),
            instance_types: vec!["m6id.xlarge".into()],
            rebalance_cooldown_seconds: 1800,
            spot_probe_seconds: 300,
            tags: std::collections::BTreeMap::new(),
            fallback_host: crate::config::FallbackHost {
                memory: "15Gi".into(),
                reserve: "1Gi".into(),
                cpus: 4,
            },
            disk_gib: Some(220),
            image_bucket: None,
            prune_images: false,
            spot: true,
        };
        let ok_ec2 = DryRunFakeEc2 {
            fail_on_subnet: None,
            calls: std::sync::Mutex::new(Vec::new()),
        };
        let checked = check_aws_launches(&ok_ec2, &aws).await.expect("all dry-runs pass");
        assert_eq!(checked, 4);
        {
            let calls = ok_ec2.calls.lock().unwrap();
            assert!(calls.iter().any(|c| c.1.is_none() && c.2.is_none() && c.4));
            assert!(
                calls
                    .iter()
                    .any(|c| c.1.as_deref() == Some("subnet-1b") && c.2.as_deref() == Some("sg-123") && c.4)
            );
        }

        let bad_ec2 = DryRunFakeEc2 {
            fail_on_subnet: Some("subnet-1b".into()),
            calls: std::sync::Mutex::new(Vec::new()),
        };
        let err = check_aws_launches(&bad_ec2, &aws).await.unwrap_err();
        assert!(err.contains("subnet-1b"), "error should name failing subnet: {err}");
        assert!(
            err.contains("InvalidParameterCombination"),
            "error should include AWS code: {err}"
        );
    }

    type RunCall = (bool, Option<String>, Option<String>);

    struct FleetFakeEc2 {
        spot_fleet_err: Option<&'static str>,
        ondemand_fleet_ok: bool,
        fleet_calls: std::sync::Mutex<Vec<(bool, usize)>>,
        run_calls: std::sync::Mutex<Vec<RunCall>>,
    }

    impl ec2::Ec2 for FleetFakeEc2 {
        fn run_instance<'a>(
            &'a self,
            template: &'a str,
            user_data: &'a str,
            tags: &'a [(String, String)],
            spot: bool,
        ) -> crate::fabric::Fut<'a, Result<ec2::Instance, ec2::Ec2Error>> {
            self.run_instance_with(template, user_data, tags, spot, ec2::LaunchOverrides::default())
        }

        fn run_instance_with<'a>(
            &'a self,
            _template: &'a str,
            _user_data: &'a str,
            _tags: &'a [(String, String)],
            spot: bool,
            overrides: ec2::LaunchOverrides<'a>,
        ) -> crate::fabric::Fut<'a, Result<ec2::Instance, ec2::Ec2Error>> {
            self.run_calls.lock().unwrap().push((
                spot,
                overrides.subnet_id.map(ToOwned::to_owned),
                overrides.instance_type.map(ToOwned::to_owned),
            ));
            Box::pin(async {
                Ok(ec2::Instance {
                    id: "i-run".into(),
                    state: "pending".into(),
                    private_ip: None,
                    launched_ms: 1,
                })
            })
        }

        fn create_fleet_instant<'a>(
            &'a self,
            _template: &'a str,
            _user_data: &'a str,
            _tags: &'a [(String, String)],
            spot: bool,
            candidates: &'a [(&'a str, Option<&'a str>)],
        ) -> crate::fabric::Fut<'a, Result<ec2::FleetInstance, ec2::Ec2Error>> {
            self.fleet_calls.lock().unwrap().push((spot, candidates.len()));
            let spot_err = self.spot_fleet_err;
            let od_ok = self.ondemand_fleet_ok;
            Box::pin(async move {
                if spot {
                    if let Some(code) = spot_err {
                        return Err(ec2::Ec2Error {
                            code: code.into(),
                            message: "fleet error".into(),
                        });
                    }
                    Ok(ec2::FleetInstance {
                        instance: ec2::Instance {
                            id: "i-fleet-spot".into(),
                            state: "pending".into(),
                            private_ip: None,
                            launched_ms: 1,
                        },
                        subnet_id: Some("subnet-1b".into()),
                        instance_type: Some("r6id.xlarge".into()),
                    })
                } else if od_ok {
                    Ok(ec2::FleetInstance {
                        instance: ec2::Instance {
                            id: "i-fleet-od".into(),
                            state: "pending".into(),
                            private_ip: None,
                            launched_ms: 1,
                        },
                        subnet_id: Some("subnet-1c".into()),
                        instance_type: Some("m6id.xlarge".into()),
                    })
                } else {
                    Err(ec2::Ec2Error {
                        code: "InsufficientInstanceCapacity".into(),
                        message: "no od".into(),
                    })
                }
            })
        }

        fn terminate<'a>(&'a self, _ids: &'a [String]) -> crate::fabric::Fut<'a, Result<(), ec2::Ec2Error>> {
            Box::pin(async { Ok(()) })
        }

        fn describe<'a>(
            &'a self,
            _tags: &'a [(String, String)],
        ) -> crate::fabric::Fut<'a, Result<Vec<ec2::Instance>, ec2::Ec2Error>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn has_object<'a>(
            &'a self,
            _bucket: &'a str,
            _key: &'a str,
        ) -> crate::fabric::Fut<'a, Result<bool, ec2::Ec2Error>> {
            Box::pin(async { Ok(true) })
        }
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn launch_across_candidates_uses_create_fleet_instant_with_fallback() {
        let aws = crate::config::AwsJson {
            region: "eu-central-1".into(),
            launch_template: "hermit-host".into(),
            max_hosts: 5,
            subnet: "subnet-1a".into(),
            subnets: vec!["subnet-1a".into(), "subnet-1b".into()],
            security_group: Some("sg-123".into()),
            instance_type: Some("m6id.xlarge".into()),
            instance_types: vec!["m6id.xlarge".into(), "r6id.xlarge".into()],
            rebalance_cooldown_seconds: 1800,
            spot_probe_seconds: 300,
            tags: std::collections::BTreeMap::new(),
            fallback_host: crate::config::FallbackHost {
                memory: "15Gi".into(),
                reserve: "1Gi".into(),
                cpus: 4,
            },
            disk_gib: Some(220),
            image_bucket: None,
            prune_images: false,
            spot: true,
        };
        let cands = [("subnet-1a", Some("m6id.xlarge")), ("subnet-1b", Some("r6id.xlarge"))];

        // 1. Happy path: single CreateFleet(instant) Spot call selects subnet-1b/r6id.xlarge
        let ok = FleetFakeEc2 {
            spot_fleet_err: None,
            ondemand_fleet_ok: true,
            fleet_calls: std::sync::Mutex::new(Vec::new()),
            run_calls: std::sync::Mutex::new(Vec::new()),
        };
        // 1. SpotOnly probe succeeds via CreateFleet(instant)
        let out = launch_across_candidates(
            &ok,
            &aws,
            "aws-1",
            "{}",
            &[],
            &cands,
            "subnet-1a",
            Some("m6id.xlarge"),
            LaunchMarket::SpotOnly,
        )
        .await;
        assert_eq!(out.result.unwrap().id, "i-fleet-spot");
        assert_eq!(out.subnet, "subnet-1b");
        assert_eq!(out.instance_type.as_deref(), Some("r6id.xlarge"));
        assert_eq!(out.market, "spot");
        assert_eq!(*ok.fleet_calls.lock().unwrap(), vec![(true, 2)]);
        assert!(ok.run_calls.lock().unwrap().is_empty());

        // 2. OnDemandOnly demand launch skips Spot completely (1 call, fast cold start)
        let od = FleetFakeEc2 {
            spot_fleet_err: Some("InsufficientInstanceCapacity"),
            ondemand_fleet_ok: true,
            fleet_calls: std::sync::Mutex::new(Vec::new()),
            run_calls: std::sync::Mutex::new(Vec::new()),
        };
        let out = launch_across_candidates(
            &od,
            &aws,
            "aws-2",
            "{}",
            &[],
            &cands,
            "subnet-1a",
            Some("m6id.xlarge"),
            LaunchMarket::OnDemandOnly,
        )
        .await;
        assert_eq!(out.result.unwrap().id, "i-fleet-od");
        assert_eq!(out.market, "on-demand");
        assert_eq!(*od.fleet_calls.lock().unwrap(), vec![(false, 2)]);
        assert!(od.run_calls.lock().unwrap().is_empty());

        // 3. SpotOnly when Spot is dry: returns error without falling back to On-Demand
        let dry = FleetFakeEc2 {
            spot_fleet_err: Some("InsufficientInstanceCapacity"),
            ondemand_fleet_ok: true,
            fleet_calls: std::sync::Mutex::new(Vec::new()),
            run_calls: std::sync::Mutex::new(Vec::new()),
        };
        let out = launch_across_candidates(
            &dry,
            &aws,
            "aws-2b",
            "{}",
            &[],
            &cands,
            "subnet-1a",
            Some("m6id.xlarge"),
            LaunchMarket::SpotOnly,
        )
        .await;
        assert!(out.result.is_err());
        assert_eq!(*dry.fleet_calls.lock().unwrap(), vec![(true, 2)]);

        // 4. UnauthorizedOperation before IAM rollout: falls back to sequential RunInstances
        let unauth = FleetFakeEc2 {
            spot_fleet_err: Some("UnauthorizedOperation"),
            ondemand_fleet_ok: false,
            fleet_calls: std::sync::Mutex::new(Vec::new()),
            run_calls: std::sync::Mutex::new(Vec::new()),
        };
        let out = launch_across_candidates(
            &unauth,
            &aws,
            "aws-3",
            "{}",
            &[],
            &cands,
            "subnet-1a",
            Some("m6id.xlarge"),
            LaunchMarket::SpotOnly,
        )
        .await;
        assert_eq!(out.result.unwrap().id, "i-run");
        assert_eq!(out.market, "spot");
        assert_eq!(unauth.run_calls.lock().unwrap().len(), 1);
    }
}
