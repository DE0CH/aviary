//! hermit 24.2's fabric tests, ported from jarvis3 `vm.test.ts` (the scaler, placement, burst to AWS, packing by
//! live migration, host loss, `JuiceFS` gating, capacity planning) against fake sandboxd hosts (the `sandboxd-api`
//! router over an in-memory host) and a fake EC2, plus what the port adds: vanished sandboxes, the EC2 reconcile, a
//! migration resumed after a replica's death, and a start through the whole core on this fabric.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::missing_panics_doc,
    clippy::unused_async_trait_impl,
    clippy::many_single_char_names
)]

mod common;

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ::hermit::Timings;
use ::hermit::db;
use ::hermit::fabric::ec2::{Ec2, Ec2Error, Instance};
use ::hermit::fabric::gvisor::{ControlUrl, Deps, Gvisor, HostSecrets};
use ::hermit::fabric::network::Fixed;
use ::hermit::fabric::sandboxd::Connect;
use ::hermit::fabric::scaler::{self, Report};
use ::hermit::fabric::{Fabric, Fut, Launch, Place};
use aviary_core::auth::Caller;
use aviary_fakes::FakeSupervisor;
use aviary_fakes::supervisor::Running;
use common::{Harness, Replica, STAFF};
use hermit_api::routes;
use hermit_api::sandbox::SandboxState;
use sandboxd_api::{
    Answer, ApiError, Client, Deleted, EgressTargets, EnsureImage, Host, ImageDigest, Listed, Peer, Peers,
    ReceiveResult, Receiving, SandboxState as HostState, Sandboxes, ScratchStats, SendRequest, SendResult, Server,
    SetPeers, Spec,
};
use serde_json::json;
use tokio::sync::Notify;
use uuid::Uuid;

const GIB: u64 = 1 << 30;
const GATEWAY: &str = "hermit-gw";
const WAIT: Duration = Duration::from_secs(20);

// ---- the fake fleet ------------------------------------------------------------------------------------------

/// One sandbox on a fake host.
#[derive(Clone)]
struct OnHost {
    spec: Spec,
    state: HostState,
    alive: Option<bool>,
    /// Listed `sending` (a send of it runs here).
    sending: bool,
    scratch_used: Option<u64>,
    created_at: String,
}

/// One fake sandboxd.
struct HostSim {
    name: String,
    fleet: std::sync::Weak<Fleet>,
    info: Mutex<Host>,
    sandboxes: Mutex<BTreeMap<String, OnHost>>,
    peers: Mutex<Option<Vec<Peer>>>,
    egress: Mutex<Option<Vec<String>>>,
    images: Mutex<Vec<String>>,
    calls: Mutex<Vec<String>>,
    /// The next send answers 409 (would not converge).
    refuse_send: AtomicBool,
    /// Sends wait for `release_send` while set.
    hold_send: AtomicBool,
    send_gate: Notify,
    sends_waiting: AtomicU32,
    /// The next send stops the sandbox here (listed running, `alive: false`, as sandboxd lists a source its
    /// checkpoint stopped) and its answer is lost (500), with the target's receive still in progress; the test
    /// finishes the move itself (`Rig::finish_move`).
    stop_and_lose_answer: AtomicBool,
    /// The next send's answer is lost (500) while the send goes on here: the source lists the sandbox running,
    /// alive and `sending` until the test ends the send (`Rig::finish_move`, or `sending` cleared: it stayed).
    lose_answer_keep_sending: AtomicBool,
    /// This many deletes answer 500 and remove nothing (a host that does not answer one).
    fail_deletes: AtomicU32,
    /// Image pulls answer 500 and hold nothing (a gateway that cannot fetch: no room, no route to the registry).
    fail_images: AtomicBool,
}

impl HostSim {
    fn saw(&self, c: String) {
        self.calls.lock().unwrap().push(c);
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn listed(&self) -> Vec<Listed> {
        self.sandboxes
            .lock()
            .unwrap()
            .values()
            .map(|s| Listed {
                name: s.spec.name.clone(),
                ip: s.spec.ip.clone(),
                state: s.state,
                created_at: s.created_at.clone(),
                cpu: s.spec.cpu,
                memory: s.spec.memory,
                cpu_usage: 0.0,
                memory_current: 0,
                alive: s.alive,
                sending: s.sending,
                scratch_used: s.scratch_used,
                oom_kills: None,
            })
            .collect()
    }

    fn running(&self, name: &str) -> bool {
        self.sandboxes
            .lock()
            .unwrap()
            .get(name)
            .is_some_and(|s| s.state == HostState::Running)
    }

    fn set(&self, f: impl FnOnce(&mut Host)) {
        f(&mut self.info.lock().unwrap());
    }

    fn release_send(&self) {
        self.hold_send.store(false, Ordering::SeqCst);
        self.send_gate.notify_waiters();
    }
}

fn iso_now() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap()
}

impl Server for HostSim {
    async fn host(&self) -> Answer<Host> {
        let mut h = self.info.lock().unwrap().clone();
        h.sandboxes = self.listed();
        h.images.clone_from(&self.images.lock().unwrap());
        h.egress_targets = self.egress.lock().unwrap().clone().unwrap_or_default();
        Ok(h)
    }
    async fn set_peers(&self, req: SetPeers) -> Answer<Peers> {
        self.saw(format!("peers {}", req.peers.len()));
        *self.peers.lock().unwrap() = Some(req.peers);
        Ok(Peers { peers: vec![] })
    }
    async fn set_egress(&self, req: EgressTargets) -> Answer<EgressTargets> {
        self.saw("egress".into());
        *self.egress.lock().unwrap() = Some(req.targets.clone());
        Ok(req)
    }
    async fn ensure_image(&self, req: EnsureImage) -> Answer<ImageDigest> {
        let d = req.digest.unwrap_or_default();
        match req.reference {
            Some(r) => self.saw(format!("image {d} ref {r}")),
            None => self.saw(format!("image {d}")),
        }
        if self.fail_images.load(Ordering::SeqCst) {
            return Err(ApiError::new(500, "image: no space left on device"));
        }
        self.images.lock().unwrap().push(d.clone());
        Ok(ImageDigest { digest: d })
    }
    async fn list(&self) -> Answer<Sandboxes> {
        self.saw("list".into());
        Ok(Sandboxes {
            sandboxes: self.listed(),
        })
    }
    async fn create(&self, spec: Spec) -> Answer<Listed> {
        self.saw(format!("create {}", spec.name));
        if self.info.lock().unwrap().jfs_mounted == Some(false) {
            return Err(ApiError::new(503, "the shared filesystem is not mounted"));
        }
        {
            let s = self.sandboxes.lock().unwrap();
            if let Some(o) = s.values().find(|o| o.spec.ip == spec.ip && o.spec.name != spec.name) {
                return Err(ApiError::new(409, format!("ip {} is used by {}", spec.ip, o.spec.name)));
            }
        }
        let fleet = self.fleet.upgrade().unwrap();
        fleet.supervisor_for(&spec).await;
        self.sandboxes.lock().unwrap().insert(
            spec.name.clone(),
            OnHost {
                spec: spec.clone(),
                state: HostState::Running,
                alive: Some(true),
                sending: false,
                scratch_used: Some(0),
                created_at: iso_now(),
            },
        );
        Ok(self.listed().into_iter().find(|l| l.name == spec.name).unwrap())
    }
    async fn delete(&self, name: String) -> Answer<Deleted> {
        self.saw(format!("delete {name}"));
        if self.fail_deletes.load(Ordering::SeqCst) > 0 {
            self.fail_deletes.fetch_sub(1, Ordering::SeqCst);
            return Err(ApiError::new(500, "the delete did not answer"));
        }
        self.sandboxes.lock().unwrap().remove(&name);
        Ok(Deleted { deleted: name })
    }
    async fn spec(&self, name: String) -> Answer<Spec> {
        self.sandboxes
            .lock()
            .unwrap()
            .get(&name)
            .map(|s| s.spec.clone())
            .ok_or_else(|| ApiError::new(404, format!("{name} is not here")))
    }
    async fn receive(&self, spec: Spec) -> Answer<Receiving> {
        self.saw(format!("receive {}", spec.name));
        self.sandboxes.lock().unwrap().insert(
            spec.name.clone(),
            OnHost {
                spec: spec.clone(),
                state: HostState::Receiving,
                alive: Some(true),
                sending: false,
                scratch_used: None,
                created_at: iso_now(),
            },
        );
        Ok(Receiving {
            port: 7100,
            address: self.info.lock().unwrap().wg_address.clone(),
        })
    }
    async fn receive_result(&self, name: String, wait_ms: u64) -> Answer<ReceiveResult> {
        self.saw(format!("result {name} {wait_ms}"));
        let end = tokio::time::Instant::now() + Duration::from_millis(wait_ms.min(3000));
        loop {
            let st = self.sandboxes.lock().unwrap().get(&name).map(|s| s.state);
            match st {
                Some(HostState::Running) => {
                    return Ok(ReceiveResult::Running {
                        stats: Some(json!({"final_ms": 40, "restore_ms": 60, "rounds": 3, "bytes": 1024})),
                    });
                }
                Some(_) if tokio::time::Instant::now() >= end => return Ok(ReceiveResult::Receiving),
                Some(_) => tokio::time::sleep(Duration::from_millis(20)).await,
                None if wait_ms == 0 => return Ok(ReceiveResult::None),
                None => {
                    return Ok(ReceiveResult::Failed {
                        error: "not here".into(),
                    });
                }
            }
        }
    }
    async fn send(&self, name: String, req: SendRequest) -> Answer<SendResult> {
        self.saw(format!("send {name} {}", req.to));
        // sandboxd sends on its own: a client that goes away does not stop it
        let fleet = self.fleet.upgrade().unwrap();
        let me = fleet.sim(&self.name);
        let work = tokio::spawn(async move {
            me.sends_waiting.fetch_add(1, Ordering::SeqCst);
            while me.hold_send.load(Ordering::SeqCst) {
                let n = me.send_gate.notified();
                let _ = tokio::time::timeout(Duration::from_millis(50), n).await;
            }
            me.sends_waiting.fetch_sub(1, Ordering::SeqCst);
            if me.refuse_send.swap(false, Ordering::SeqCst) {
                return Err(ApiError::new(409, "not converging; the sandbox still runs here"));
            }
            if me.lose_answer_keep_sending.swap(false, Ordering::SeqCst) {
                if let Some(s) = me.sandboxes.lock().unwrap().get_mut(&name) {
                    s.sending = true;
                }
                return Err(ApiError::new(500, "connection reset"));
            }
            if me.stop_and_lose_answer.swap(false, Ordering::SeqCst) {
                if let Some(s) = me.sandboxes.lock().unwrap().get_mut(&name) {
                    s.alive = Some(false);
                }
                return Err(ApiError::new(500, "connection reset"));
            }
            let addr = req.to.split(':').next().unwrap_or_default().to_owned();
            let target = fleet
                .by_address(&addr)
                .ok_or_else(|| ApiError::new(502, "no such target"))?;
            let moved = me.sandboxes.lock().unwrap().remove(&name);
            let Some(mut s) = moved else {
                return Err(ApiError::new(404, "not here"));
            };
            s.state = HostState::Running;
            target.sandboxes.lock().unwrap().insert(name, s);
            Ok(())
        });
        work.await.map_err(|e| ApiError::new(500, e.to_string()))??;
        Ok(SendResult {
            ms: 5,
            scratch: ScratchStats {
                live_rounds: 1,
                live_files: 0,
                live_bytes: 0,
                live_ms: 0,
                final_files: 0,
                final_bytes: 0,
                final_deleted: 0,
                final_ms: 1,
                stopped_ms: 1,
            },
        })
    }
    async fn log(&self, name: String, _tail: usize) -> Answer<Vec<u8>> {
        Ok(format!("console of {name}\n").into_bytes())
    }
    async fn pause(&self, name: String) -> Answer<Listed> {
        self.saw(format!("pause {name}"));
        {
            let mut s = self.sandboxes.lock().unwrap();
            let Some(o) = s.get_mut(&name).filter(|o| o.state != HostState::Receiving) else {
                return Err(ApiError::new(404, format!("{name} is not running here")));
            };
            o.state = HostState::Paused;
        }
        Ok(self.listed().into_iter().find(|l| l.name == name).unwrap())
    }
    async fn resume(&self, name: String) -> Answer<Listed> {
        self.saw(format!("resume {name}"));
        {
            let mut s = self.sandboxes.lock().unwrap();
            let Some(o) = s.get_mut(&name).filter(|o| o.state == HostState::Paused) else {
                return Err(ApiError::new(409, format!("{name} is not paused")));
            };
            o.state = HostState::Running;
        }
        Ok(self.listed().into_iter().find(|l| l.name == name).unwrap())
    }
    async fn freeze(&self, name: String, frozen: sandboxd_api::Frozen) -> Answer<sandboxd_api::FreezeResult> {
        self.saw(format!("freeze {name} {}", frozen.object));
        if self.sandboxes.lock().unwrap().remove(&name).is_none() {
            return Err(ApiError::new(404, format!("{name} is not running here")));
        }
        Ok(sandboxd_api::FreezeResult {
            ms: 3,
            memory_ms: 2,
            scratch_ms: 1,
        })
    }
    async fn thaw(&self, req: sandboxd_api::ThawRequest) -> Answer<Listed> {
        self.saw(format!("thaw {} {}", req.spec.name, req.frozen.object));
        if self.sandboxes.lock().unwrap().contains_key(&req.spec.name) {
            return Err(ApiError::new(409, format!("{} is already here", req.spec.name)));
        }
        let fleet = self.fleet.upgrade().unwrap();
        fleet.supervisor_for(&req.spec).await;
        self.sandboxes.lock().unwrap().insert(
            req.spec.name.clone(),
            OnHost {
                spec: req.spec.clone(),
                state: HostState::Running,
                alive: Some(true),
                sending: false,
                scratch_used: Some(0),
                created_at: iso_now(),
            },
        );
        Ok(self.listed().into_iter().find(|l| l.name == req.spec.name).unwrap())
    }
}

/// A fake host served on a local port; `down` closes its listener and its connections.
struct FakeHost {
    sim: Arc<HostSim>,
    addr: Mutex<Option<SocketAddr>>,
    served: Mutex<Option<aviary_fakes::Served>>,
}

impl FakeHost {
    fn up(&self) {
        let listener = match *self.addr.lock().unwrap() {
            Some(a) => std::net::TcpListener::bind(a).unwrap(),
            None => std::net::TcpListener::bind("127.0.0.1:0").unwrap(),
        };
        listener.set_nonblocking(true).unwrap();
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        *self.addr.lock().unwrap() = Some(listener.local_addr().unwrap());
        let served = aviary_fakes::serve::serve_on(listener, sandboxd_api::router(self.sim.clone())).unwrap();
        *self.served.lock().unwrap() = Some(served);
    }

    fn down(&self) {
        self.served.lock().unwrap().take();
    }

    fn url(&self) -> String {
        format!("http://{}", self.addr.lock().unwrap().unwrap())
    }
}

/// Every fake host, the fake supervisors of their sandboxes, and the connector hermit uses to reach them.
struct Fleet {
    me: std::sync::Weak<Fleet>,
    hosts: Mutex<HashMap<String, Arc<FakeHost>>>,
    /// The fake supervisor of each sandbox address.
    supervisors: Mutex<HashMap<IpAddr, (Arc<FakeSupervisor>, Running)>>,
    keys: Arc<::hermit::tokens::Keys>,
    pool: aviary_pg::Pool,
}

impl Fleet {
    fn new(h: &Harness) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            hosts: Mutex::default(),
            supervisors: Mutex::default(),
            keys: h.keys.clone(),
            pool: h.pool(),
        })
    }

    fn add(&self, name: &str, wg: &str, gateway: bool, mem: u64) -> Arc<HostSim> {
        let mut info: Host = serde_json::from_str(include_str!("../../sandboxd-api/fixtures/host.json")).unwrap();
        info.name = name.into();
        info.wg_address = wg.into();
        info.wg_public_key = ::hermit::fabric::ec2::wg_keys().unwrap().public_key;
        info.gateway = gateway;
        info.role = if gateway {
            sandboxd_api::Role::Hub
        } else {
            sandboxd_api::Role::Burst
        };
        info.public_ipv6 = (!gateway).then(|| "2001:db8::10".into());
        info.mem_total = mem;
        info.mem_available = mem;
        info.reserve_memory = if gateway { mem } else { GIB };
        info.cpus = 4;
        info.cpu_features = if gateway {
            String::new()
        } else {
            "fpu,sse4_2,avx2".into()
        };
        info.gvisor_release = "r1".into();
        info.jfs_mounted = if gateway { None } else { Some(true) };
        info.sandboxes = vec![];
        info.images = vec![];
        let sim = Arc::new(HostSim {
            name: name.into(),
            fleet: self.me.clone(),
            info: Mutex::new(info),
            sandboxes: Mutex::default(),
            peers: Mutex::default(),
            egress: Mutex::default(),
            images: Mutex::default(),
            calls: Mutex::default(),
            refuse_send: AtomicBool::new(false),
            hold_send: AtomicBool::new(false),
            send_gate: Notify::new(),
            sends_waiting: AtomicU32::new(0),
            stop_and_lose_answer: AtomicBool::new(false),
            lose_answer_keep_sending: AtomicBool::new(false),
            fail_deletes: AtomicU32::new(0),
            fail_images: AtomicBool::new(false),
        });
        let host = Arc::new(FakeHost {
            sim: sim.clone(),
            addr: Mutex::new(None),
            served: Mutex::new(None),
        });
        host.up();
        self.hosts.lock().unwrap().insert(name.into(), host);
        sim
    }

    fn host(&self, name: &str) -> Arc<FakeHost> {
        self.hosts.lock().unwrap().get(name).cloned().unwrap()
    }

    fn sim(&self, name: &str) -> Arc<HostSim> {
        self.host(name).sim.clone()
    }

    fn by_address(&self, addr: &str) -> Option<Arc<HostSim>> {
        self.hosts
            .lock()
            .unwrap()
            .values()
            .find(|h| h.sim.info.lock().unwrap().wg_address == addr)
            .map(|h| h.sim.clone())
    }

    /// A fake supervisor for a created sandbox (its control token is derived from the row's id).
    async fn supervisor_for(&self, spec: &Spec) {
        let ip: IpAddr = spec.ip.parse().unwrap();
        if self.supervisors.lock().unwrap().contains_key(&ip) {
            return;
        }
        let id: Option<Uuid> = self
            .pool
            .get()
            .await
            .unwrap()
            .query_opt("select id from sandboxes where name = $1", &[&spec.name])
            .await
            .unwrap()
            .map(|r| r.get(0));
        let Some(id) = id else { return };
        let token = self.keys.control_token(self.keys.newest(), id).unwrap();
        let sup = FakeSupervisor::new(&token);
        let running = sup.serve().await.unwrap();
        self.supervisors.lock().unwrap().insert(ip, (sup, running));
    }
}

impl Connect for Fleet {
    fn connect(&self, name: &str, _wg_ip: IpAddr) -> Result<Client, sandboxd_api::Error> {
        let url = self
            .hosts
            .lock()
            .unwrap()
            .get(name)
            .map_or_else(|| "http://127.0.0.1:9".to_owned(), |h| h.url());
        Client::plain(&url)
    }
}

impl ControlUrl for Fleet {
    fn url(&self, ip: IpAddr) -> String {
        self.supervisors
            .lock()
            .unwrap()
            .get(&ip)
            .map_or_else(|| "http://127.0.0.1:9".to_owned(), |(_, r)| r.url())
    }
}

/// One `RunInstances`: the instance id, the user data, the tags, and whether Spot was requested.
type Launched = (String, serde_json::Value, Vec<(String, String)>, bool);

/// EC2 in memory: a launched instance becomes a fake host named and addressed by its user data.
struct FakeEc2 {
    fleet: Arc<Fleet>,
    launched: Mutex<Vec<Launched>>,
    terminated: Mutex<Vec<String>>,
    /// Extra instances `DescribeInstances` lists (orphans).
    extra: Mutex<Vec<Instance>>,
    /// The next `RunInstances` fails with this code.
    fail: Mutex<Option<String>>,
    /// The next Spot `RunInstances` fails with this code (On-Demand succeeds).
    fail_spot: Mutex<Option<String>>,
    /// Hosts come up with their `JuiceFS` mount missing.
    unmounted: AtomicBool,
    n: AtomicU32,
    /// `bucket/key` of the objects S3 holds (the image bucket).
    objects: Mutex<Vec<String>>,
    /// The STS credentials asked for ("write|read bucket key,key").
    credentials: Mutex<Vec<String>>,
    /// `bucket/key` of the objects deleted.
    deleted: Mutex<Vec<String>>,
    /// `bucket/key` of the objects written just now (`ListObjectsV2` dates every other one 2020).
    fresh: Mutex<Vec<String>>,
}

impl FakeEc2 {
    fn new(fleet: Arc<Fleet>) -> Arc<Self> {
        Arc::new(Self {
            fleet,
            launched: Mutex::default(),
            terminated: Mutex::default(),
            extra: Mutex::default(),
            fail: Mutex::default(),
            fail_spot: Mutex::default(),
            unmounted: AtomicBool::new(false),
            n: AtomicU32::new(0),
            objects: Mutex::default(),
            credentials: Mutex::default(),
            deleted: Mutex::default(),
            fresh: Mutex::default(),
        })
    }

    fn launched(&self) -> usize {
        self.launched.lock().unwrap().len()
    }

    fn user_data(&self, i: usize) -> serde_json::Value {
        self.launched.lock().unwrap()[i].1.clone()
    }

    fn terminated(&self) -> Vec<String> {
        self.terminated.lock().unwrap().clone()
    }
}

impl Ec2 for FakeEc2 {
    fn run_instance<'a>(
        &'a self,
        _template: &'a str,
        user_data: &'a str,
        tags: &'a [(String, String)],
        spot: bool,
    ) -> Fut<'a, Result<Instance, Ec2Error>> {
        Box::pin(async move {
            if spot && let Some(code) = self.fail_spot.lock().unwrap().take() {
                return Err(Ec2Error {
                    code,
                    message: "We currently do not have sufficient capacity for Spot in the Availability Zone".into(),
                });
            }
            if let Some(code) = self.fail.lock().unwrap().take() {
                return Err(Ec2Error {
                    code,
                    message: "You have requested more vCPU capacity than your current vCPU limit".into(),
                });
            }
            let ud: serde_json::Value = serde_json::from_str(user_data).unwrap();
            let n = self.n.fetch_add(1, Ordering::SeqCst) + 1;
            let id = format!("i-{n:04}");
            let name = ud["host"]["name"].as_str().unwrap().to_owned();
            let wg = ud["host"]["wgAddress"].as_str().unwrap().to_owned();
            let sim = self.fleet.add(&name, &wg, false, 16 * GIB);
            if self.unmounted.load(Ordering::SeqCst) {
                sim.set(|h| h.jfs_mounted = Some(false));
            }
            self.launched
                .lock()
                .unwrap()
                .push((id.clone(), ud, tags.to_vec(), spot));
            Ok(Instance {
                id,
                state: "pending".into(),
                private_ip: Some(format!("172.31.0.{}", 10 + n).parse().unwrap()),
                launched_ms: now_ms(),
            })
        })
    }

    fn terminate<'a>(&'a self, ids: &'a [String]) -> Fut<'a, Result<(), Ec2Error>> {
        Box::pin(async move {
            self.terminated.lock().unwrap().extend(ids.iter().cloned());
            Ok(())
        })
    }

    fn describe<'a>(&'a self, _tags: &'a [(String, String)]) -> Fut<'a, Result<Vec<Instance>, Ec2Error>> {
        Box::pin(async move {
            let gone = self.terminated();
            let mut out: Vec<Instance> = self
                .launched
                .lock()
                .unwrap()
                .iter()
                .filter(|(id, ..)| !gone.contains(id))
                .map(|(id, ..)| Instance {
                    id: id.clone(),
                    state: "running".into(),
                    private_ip: None,
                    launched_ms: now_ms(),
                })
                .collect();
            out.extend(
                self.extra
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|i| !gone.contains(&i.id))
                    .cloned(),
            );
            Ok(out)
        })
    }

    fn has_object<'a>(&'a self, bucket: &'a str, key: &'a str) -> Fut<'a, Result<bool, Ec2Error>> {
        Box::pin(async move { Ok(self.objects.lock().unwrap().contains(&format!("{bucket}/{key}"))) })
    }

    fn object_credentials<'a>(
        &'a self,
        bucket: &'a str,
        keys: &'a [String],
        write: bool,
    ) -> Fut<'a, Result<::hermit::fabric::ec2::ObjectCredentials, Ec2Error>> {
        Box::pin(async move {
            self.credentials.lock().unwrap().push(format!(
                "{} {bucket} {}",
                if write { "write" } else { "read" },
                keys.join(",")
            ));
            Ok(::hermit::fabric::ec2::ObjectCredentials {
                access_key_id: "ASIAFAKE".into(),
                secret_access_key: "secret".into(),
                session_token: "token".into(),
            })
        })
    }

    fn delete_object<'a>(&'a self, bucket: &'a str, key: &'a str) -> Fut<'a, Result<(), Ec2Error>> {
        Box::pin(async move {
            self.deleted.lock().unwrap().push(format!("{bucket}/{key}"));
            Ok(())
        })
    }

    fn list_objects<'a>(&'a self, bucket: &'a str, prefix: &'a str) -> Fut<'a, Result<Vec<(String, i64)>, Ec2Error>> {
        Box::pin(async move {
            let fresh = self.fresh.lock().unwrap().clone();
            Ok(self
                .objects
                .lock()
                .unwrap()
                .iter()
                .filter_map(|o| o.strip_prefix(&format!("{bucket}/")))
                .filter(|k| k.starts_with(prefix))
                .map(|k| {
                    let at = if fresh.contains(&format!("{bucket}/{k}")) {
                        now_ms()
                    } else {
                        1_577_836_800_000
                    };
                    (k.to_owned(), at)
                })
                .collect())
        })
    }
}

fn now_ms() -> i64 {
    i64::try_from(time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000).unwrap()
}

// ---- the setup -----------------------------------------------------------------------------------------------

/// A test: its harness, fleet (with the gateway), EC2, egress source and the fabric of each replica.
struct Rig {
    h: Harness,
    fleet: Arc<Fleet>,
    ec2: Arc<FakeEc2>,
    egress: Arc<Fixed>,
}

impl Rig {
    async fn new(test: &str, edit: impl FnOnce(&mut serde_json::Value), timings: Timings) -> Self {
        let config = common::config(|v| {
            v["sandbox"]["memory"] = json!("2Gi");
            v["fabric"]["migration"]["minAgeSeconds"] = json!(0);
            v["fabric"]["cpuFeatures"] = json!("sse4_2,avx2");
            edit(v);
        });
        let h = Harness::with(test, config, timings).await;
        let fleet = Fleet::new(&h);
        fleet.add(GATEWAY, "198.19.0.1", true, 8 * GIB);
        let ec2 = FakeEc2::new(fleet.clone());
        Self {
            h,
            fleet,
            ec2,
            egress: Arc::new(Fixed::new(Some(vec!["10.244.1.5".into()]))),
        }
    }

    fn fabric(&self) -> Arc<Gvisor> {
        Arc::new(Gvisor::new(Deps {
            connect: self.fleet.clone(),
            ec2: Some(self.ec2.clone()),
            egress: self.egress.clone(),
            host_secrets: Some(HostSecrets {
                ca: "CA".into(),
                cert: "CERT".into(),
                key: "KEY".into(),
                juicefs_meta_url: "postgres://juicefs@192.0.2.2:30432/jfs".into(),
                juicefs_meta_password: "pw".into(),
            }),
            control: self.fleet.clone(),
            // a deployment that freezes has its key
            freeze_key: self.h.config.file.fabric.freeze.as_ref().map(|_| {
                ::hermit::fabric::freezekey::FreezeKey::parse("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=").unwrap()
            }),
        }))
    }

    async fn replica(&self, pod: &str) -> (Replica, Arc<Gvisor>) {
        let g = self.fabric();
        let r = self.h.replica_on(pod, g.clone()).await;
        (r, g)
    }

    async fn sql(&self, sql: &str) -> u64 {
        self.h.sql(sql).await
    }

    async fn host_status(&self, name: &str) -> String {
        self.h
            .pool()
            .get()
            .await
            .unwrap()
            .query_opt("select status from hosts where name = $1", &[&name])
            .await
            .unwrap()
            .map_or_else(|| "none".to_owned(), |r| r.get(0))
    }

    async fn host_of(&self, id: Uuid) -> Option<String> {
        db::load(&self.h.pool(), id).await.unwrap().unwrap().host
    }

    async fn events(&self, kind: &str) -> Vec<serde_json::Value> {
        self.h
            .pool()
            .get()
            .await
            .unwrap()
            .query("select data from host_events where kind = $1 order by id", &[&kind])
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect()
    }

    /// A ready sandbox on `host` (row and fake host both), as jarvis3's `newRow` + `ready`.
    async fn ready_on(&self, host: &str, ip: &str) -> (Uuid, String) {
        let id = Uuid::now_v7();
        let name = format!("sbx-{}", &id.simple().to_string()[..16]);
        let ipa: IpAddr = ip.parse().unwrap();
        let image = self.h.config.image_digest.clone();
        // the host lists it before the row exists, so no heartbeat can miss it
        let spec = Spec {
            name: name.clone(),
            ip: ip.into(),
            image: image.trim_start_matches("sha256:").into(),
            image_ref: None,
            env: sandboxd_api::Env::default(),
            cpu: 1.0,
            memory: 2 * GIB,
            cpu_features: String::new(),
            workspace: None,
            pids: None,
            scratch_bytes: None,
            mounts: Vec::new(),
            workspace_local: false,
            drive: None,
        };
        self.fleet.sim(host).sandboxes.lock().unwrap().insert(
            name.clone(),
            OnHost {
                spec,
                state: HostState::Running,
                alive: Some(true),
                sending: false,
                scratch_used: Some(0),
                created_at: iso_now(),
            },
        );
        self.h
            .pool()
            .get()
            .await
            .unwrap()
            .execute(
                "insert into sandboxes (id, conversation_id, person, status, name, token_kid, host, ip, image, cpu,
                   memory_bytes, start_deadline, expires_at, hard_expires_at, created_at, ready_at, last_heartbeat_at)
                 values ($1, $2, $3, 'ready', $4, 1, $5, $6, $7, 1, $8, now() + interval '1 hour',
                   now() + interval '8 hours', now() + interval '9 hours', now() - interval '1 minute',
                   now() - interval '1 minute', now())",
                &[
                    &id,
                    &Uuid::now_v7(),
                    &STAFF,
                    &name,
                    &host,
                    &ipa,
                    &image,
                    &i64::try_from(2 * GIB).unwrap(),
                ],
            )
            .await
            .unwrap();
        (id, name)
    }

    /// Completes a move [`HostSim::stop_and_lose_answer`] left half done: the target's receive restores it.
    fn finish_move(&self, name: &str, from: &str, to: &str) {
        let mut s = self.fleet.sim(from).sandboxes.lock().unwrap().remove(name).unwrap();
        s.state = HostState::Running;
        s.alive = Some(true);
        s.sending = false;
        s.scratch_used = Some(0);
        self.fleet.sim(to).sandboxes.lock().unwrap().insert(name.into(), s);
    }

    /// The AWS host names in launch order.
    fn aws(&self, i: usize) -> String {
        self.ec2.user_data(i)["host"]["name"].as_str().unwrap().to_owned()
    }
}

/// Timings for tests that run the scaler's passes themselves.
fn manual() -> Timings {
    Timings {
        scaler: Duration::from_secs(3600),
        reconcile: Duration::ZERO,
        ..common::timings()
    }
}

async fn pass(g: &Gvisor, r: &Replica) -> Report {
    scaler::pass(g, r.core()).await.unwrap()
}

async fn demand(rig: &Rig, person: &str) {
    rig.h
        .pool()
        .get()
        .await
        .unwrap()
        .execute(
            "insert into demand_hints (person, at) values ($1, now()) on conflict (person) do update set at = now()",
            &[&person],
        )
        .await
        .unwrap();
}

/// A starting row (as a `PUT` inserts it), for placement.
async fn starting(rig: &Rig) -> Uuid {
    let id = Uuid::now_v7();
    let name = format!("sbx-{}", &id.simple().to_string()[..16]);
    rig.h
        .pool()
        .get()
        .await
        .unwrap()
        .execute(
            "insert into sandboxes (id, conversation_id, person, status, phase, name, token_kid, cpu, memory_bytes,
               start_deadline, expires_at, hard_expires_at)
             values ($1, $2, $3, 'starting', 'placing', $4, 1, 1, $5, now() + interval '1 hour',
               now() + interval '8 hours', now() + interval '9 hours')",
            &[&id, &Uuid::now_v7(), &STAFF, &name, &i64::try_from(2 * GIB).unwrap()],
        )
        .await
        .unwrap();
    id
}

async fn eventually<F, Fu>(f: F) -> bool
where
    F: FnMut() -> Fu,
    Fu: std::future::Future<Output = bool>,
{
    common::eventually(WAIT, f).await
}

// ---- the tests -----------------------------------------------------------------------------------------------

/// `vm.test.ts` "placement, burst to AWS, drain-back by live migration, termination", for a fabric whose gateway
/// runs no sandboxes: demand launches an AWS host with the right user data, it becomes active once mounted, takes
/// the placements, packing moves a sandbox onto the fuller host (not across gVisor releases, not when the send would
/// not converge), and the emptied host is terminated once past its minimum lifetime.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn burst_placement_packing_and_release() {
    let rig = Rig::new("fabric_burst", |_| {}, manual()).await;
    let (r, g) = rig.replica("hermit-a").await;
    let first = pass(&g, &r).await;
    assert!(first.gateway_up);
    assert_eq!(rig.host_status(GATEWAY).await, "active");
    // no demand, no spare slots: nothing launched; a placement finds no slot
    assert_eq!(rig.ec2.launched(), 0);
    let s0 = starting(&rig).await;
    assert_eq!(
        g.place(s0, 2 * GIB).await.unwrap(),
        Place::NoSlot,
        "the gateway runs no sandboxes"
    );

    // someone types: one host
    demand(&rig, "a@example.org").await;
    let p = pass(&g, &r).await;
    assert_eq!(p.launched, vec!["scaler".to_owned()]);
    assert_eq!(rig.ec2.launched(), 1);
    let ud = rig.ec2.user_data(0);
    let a = rig.aws(0);
    assert_eq!(ud["host"]["role"], "burst");
    assert_eq!(ud["host"]["wgAddress"], "198.19.0.10");
    assert_eq!(ud["host"]["sandboxCidr"], "198.18.0.0/16");
    assert_eq!(ud["host"]["imageSource"], "http://198.19.0.1:7444");
    assert_eq!(ud["host"]["egressPorts"], json!([[3128, 3128]]));
    let gw_key = rig.fleet.sim(GATEWAY).info.lock().unwrap().wg_public_key.clone();
    assert_eq!(ud["host"]["hub"]["publicKey"], json!(gw_key));
    assert_eq!(ud["host"]["hub"]["endpoint"], "[2001:db8::1]:51821");
    assert_eq!(ud["tls"], json!({"ca": "CA", "cert": "CERT", "key": "KEY"}));
    assert_eq!(ud["juicefs"]["rootSquash"], "1000:1000");
    assert!(ud.to_string().len() < 16 << 10);
    let tags = rig.ec2.launched.lock().unwrap()[0].2.clone();
    assert!(tags.contains(&("app".into(), "hermit-host".into())));
    assert!(tags.contains(&("Name".into(), format!("hermit-host-{a}"))));
    assert_eq!(rig.host_status(&a).await, "booting");
    // the private key is only in the user data; the row has the public one
    let k: String = rig
        .h
        .pool()
        .get()
        .await
        .unwrap()
        .query_one("select wg_public_key from hosts where name = $1", &[&a])
        .await
        .unwrap()
        .get(0);
    assert_ne!(json!(k), ud["wgPrivateKey"]);

    // the next pass: active (mounted), the image warmed, no second host while its slots count
    let p = pass(&g, &r).await;
    assert_eq!(p.activated, vec![a.clone()]);
    assert_eq!(rig.ec2.launched(), 1);
    assert_eq!(rig.host_status(&a).await, "active");
    let digest = rig.h.config.image_digest.trim_start_matches("sha256:").to_owned();
    assert!(eventually(|| async { rig.fleet.sim(&a).calls().contains(&format!("image {digest}")) }).await);
    assert_eq!(rig.events("active").await.len(), 1);
    // the gateway, the image server of hosts without registry access, pulls the configured image (by its ref), once
    let pulled = format!("image {digest} ref {}", rig.h.config.file.sandbox.image);
    assert!(eventually(|| async { rig.fleet.sim(GATEWAY).calls().contains(&pulled) }).await);
    let _ = pass(&g, &r).await;
    let asked = rig
        .fleet
        .sim(GATEWAY)
        .calls()
        .iter()
        .filter(|c| c.starts_with("image "))
        .count();
    assert_eq!(asked, 1, "the gateway is asked once per digest");

    // placement: the AWS host, the first sandbox address; the gateway routes its /32 there
    let Place::Placed(pl) = g.place(s0, 2 * GIB).await.unwrap() else {
        panic!("not placed")
    };
    assert_eq!(
        (pl.host.as_str(), pl.ip.to_string().as_str()),
        (a.as_str(), "198.18.0.10")
    );
    assert_eq!(
        g.place(s0, 2 * GIB).await.unwrap(),
        Place::Placed(pl.clone()),
        "a placed row keeps its place"
    );
    rig.sql(&format!("update sandboxes set status = 'gone' where id = '{s0}'"))
        .await;
    pass(&g, &r).await;
    let peers = rig.fleet.sim(GATEWAY).peers.lock().unwrap().clone().unwrap();
    assert_eq!(peers.len(), 1);
    assert_eq!(peers[0].endpoint.as_deref(), Some("[2001:db8::10]:51820"));
    assert_eq!(peers[0].allowed_ips, vec!["198.19.0.10/32".to_owned()]);
    assert_eq!(
        *rig.fleet.sim(GATEWAY).egress.lock().unwrap(),
        Some(vec!["10.244.1.5".to_owned()])
    );

    // a second host (the cap of the first is 1), one sandbox on each
    rig.sql(&format!("update hosts set max_sandboxes = 1 where name = '{a}'"))
        .await;
    let (x, _) = rig.ready_on(&a, "198.18.0.20").await;
    demand(&rig, "b@example.org").await;
    pass(&g, &r).await;
    assert_eq!(rig.ec2.launched(), 2);
    let b = rig.aws(1);
    pass(&g, &r).await;
    assert_eq!(rig.host_status(&b).await, "active");
    let (y, y_name) = rig.ready_on(&b, "198.18.0.21").await;
    rig.sql("delete from demand_hints").await;
    rig.sql(&format!("update hosts set max_sandboxes = null where name = '{a}'"))
        .await;
    // hosts on different gVisor releases: no move (runsc restore refuses another release's checkpoint)
    rig.fleet.sim(&b).set(|h| h.gvisor_release = "r2".into());
    let p = pass(&g, &r).await;
    assert_eq!(p.migration, None);
    let p = pass(&g, &r).await;
    assert_eq!(p.migration, None);
    let peers = rig.fleet.sim(GATEWAY).peers.lock().unwrap().clone().unwrap();
    let all: Vec<String> = peers.iter().flat_map(|p| p.allowed_ips.clone()).collect();
    assert!(all.contains(&"198.18.0.20/32".to_owned()) && all.contains(&"198.18.0.21/32".to_owned()));
    rig.fleet.sim(&b).set(|h| h.gvisor_release = "r1".into());
    // a send that would not converge leaves it where it was, the target's half-received copy removed
    let (from_x, from_y) = (rig.fleet.sim(&a), rig.fleet.sim(&b));
    from_x.refuse_send.store(true, Ordering::SeqCst);
    from_y.refuse_send.store(true, Ordering::SeqCst);
    let p = pass(&g, &r).await;
    let (moved, from, to) = p.migration.clone().expect("a packing move");
    assert!(eventually(|| async { !rig.events("migration-skipped").await.is_empty() }).await);
    assert_eq!(rig.host_of(moved).await.as_deref(), Some(from.as_str()));
    assert!(eventually(|| async { db::load(&rig.h.pool(), moved).await.unwrap().unwrap().task.is_none() }).await);
    assert!(
        !rig.fleet
            .sim(&to)
            .sandboxes
            .lock()
            .unwrap()
            .values()
            .any(|s| s.state == HostState::Receiving)
    );
    from_x.refuse_send.store(false, Ordering::SeqCst);
    from_y.refuse_send.store(false, Ordering::SeqCst);
    // now it moves: the row follows, the gateway's peers with it, the event has the pause
    let p = pass(&g, &r).await;
    let (moved, from, to) = p.migration.expect("a packing move");
    assert!(eventually(|| async { rig.host_of(moved).await.as_deref() == Some(to.as_str()) }).await);
    let row = db::load(&rig.h.pool(), moved).await.unwrap().unwrap();
    assert_eq!((row.migrating_to, row.task), (None, None));
    let m = rig.events("migration").await;
    assert_eq!(m.last().unwrap()["pause_ms"], json!(100.0));
    assert_eq!(m.last().unwrap()["reason"], "packing");
    assert_ne!(rig.events("pack").await.len(), 0);
    let moved_name = row.name.clone();
    assert!(moved == x || moved == y);
    let _ = y_name;
    assert!(rig.fleet.sim(&to).running(&moved_name));
    let peers = rig.fleet.sim(GATEWAY).peers.lock().unwrap().clone().unwrap();
    let ip = row.ip.unwrap().to_string();
    let holder = peers
        .iter()
        .find(|p| p.allowed_ips.contains(&format!("{ip}/32")))
        .unwrap();
    assert!(
        holder
            .allowed_ips
            .contains(&format!("{}/32", if to == a { "198.19.0.10" } else { "198.19.0.11" }))
    );
    // the emptied host: kept within its minimum lifetime, then terminated
    pass(&g, &r).await;
    assert_eq!(rig.host_status(&from).await, "active");
    rig.sql(&format!(
        "update hosts set created_at = now() - interval '16 minutes' where name = '{from}'"
    ))
    .await;
    let p = pass(&g, &r).await;
    assert_eq!(p.terminated, vec![from.clone()]);
    assert_eq!(rig.host_status(&from).await, "gone");
    assert_eq!(rig.ec2.terminated().len(), 1);
    assert_eq!(rig.events("terminate").await.last().unwrap()["reason"], "empty");
    // destroy follows the sandbox to where it is now
    g.destroy(Some(&to), None, &moved_name).await.unwrap();
    assert!(!rig.fleet.sim(&to).running(&moved_name));
}

/// `vm.test.ts` "never more than maxHosts AWS hosts; a full pool is reported, not waited out", and capacity
/// planning across replicas: two people typing at once start one host (pending slots count), a burst starts
/// enough at once, and the next launch finds it planned.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn launches_are_capped_and_planned_once_across_replicas() {
    let rig = Rig::new("fabric_cap", |v| v["fabric"]["aws"]["maxHosts"] = json!(2), manual()).await;
    let (r1, g1) = rig.replica("hermit-a").await;
    let (_r2, g2) = rig.replica("hermit-b").await;
    pass(&g1, &r1).await;
    demand(&rig, "a@example.org").await;
    demand(&rig, "b@example.org").await;
    let (l1, l2) = tokio::join!(g1.request_host(), g2.request_host());
    assert_eq!(
        rig.ec2.launched(),
        1,
        "the second signal fits into the booting host's pending slots"
    );
    assert!(matches!(
        (l1, l2),
        (Launch::Launched, Launch::Planned) | (Launch::Planned, Launch::Launched)
    ));
    let b: i64 = rig
        .h
        .pool()
        .get()
        .await
        .unwrap()
        .query_one(
            "select count(*) from hosts where kind = 'aws' and status = 'booting'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(b, 1);
    // nothing is placed on a booting host
    assert_eq!(g2.place(starting(&rig).await, 2 * GIB).await.unwrap(), Place::NoSlot);
    // a burst bigger than one host's slots (7): the second host at once, then the cap
    rig.sql("update sandboxes set status = 'gone'").await;
    for i in 0..9 {
        demand(&rig, &format!("u{i}@example.org")).await;
    }
    assert_eq!(g2.request_host().await, Launch::Launched);
    assert_eq!(
        rig.ec2.launched(),
        2,
        "9 people typing, 7 pending: one more host (the cap is 2)"
    );
    assert_eq!(
        g1.request_host().await,
        Launch::Planned,
        "14 pending slots cover 11 people"
    );
    for i in 9..20 {
        demand(&rig, &format!("u{i}@example.org")).await;
    }
    assert_eq!(
        g1.request_host().await,
        Launch::Full,
        "at the cap: reported, not waited out"
    );
    assert_eq!(rig.ec2.launched(), 2);
    // off: the operator's switch and maxHosts 0
    rig.sql("update controls set sandboxes_enabled = false").await;
    assert_eq!(g1.request_host().await, Launch::Off);
}

/// `vm.test.ts` "typing starts an AWS host only when no slot is free; an empty host goes once past its minimum
/// lifetime", with the demand window.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn demand_counts_for_its_window_and_a_host_with_a_sandbox_is_kept() {
    let rig = Rig::new("fabric_demand", |_| {}, manual()).await;
    let (r, g) = rig.replica("hermit-a").await;
    pass(&g, &r).await;
    assert_eq!(rig.ec2.launched(), 0);
    // a hint older than 120 s does not count
    demand(&rig, "old@example.org").await;
    rig.sql("update demand_hints set at = now() - interval '125 seconds'")
        .await;
    pass(&g, &r).await;
    assert_eq!(rig.ec2.launched(), 0);
    demand(&rig, "a@example.org").await;
    pass(&g, &r).await;
    assert_eq!(rig.ec2.launched(), 1);
    pass(&g, &r).await;
    let a = rig.aws(0);
    assert_eq!(rig.host_status(&a).await, "active");
    // a free slot now: typing again starts nothing
    demand(&rig, "b@example.org").await;
    pass(&g, &r).await;
    assert_eq!(rig.ec2.launched(), 1);
    rig.sql("delete from demand_hints").await;
    // a sandbox keeps it past the minimum lifetime
    let (s, _) = rig.ready_on(&a, "198.18.0.30").await;
    rig.sql(&format!(
        "update hosts set created_at = now() - interval '16 minutes' where name = '{a}'"
    ))
    .await;
    pass(&g, &r).await;
    assert_eq!(rig.host_status(&a).await, "active");
    let empty: Option<time::OffsetDateTime> = rig
        .h
        .pool()
        .get()
        .await
        .unwrap()
        .query_one("select empty_since from hosts where name = $1", &[&a])
        .await
        .unwrap()
        .get(0);
    assert!(empty.is_none());
    // no sandbox and past 15 minutes: terminated
    rig.sql(&format!("update sandboxes set status = 'gone' where id = '{s}'"))
        .await;
    let p = pass(&g, &r).await;
    assert_eq!(p.terminated, vec![a.clone()]);
    // hints older than an hour are pruned
    demand(&rig, "c@example.org").await;
    rig.sql("update demand_hints set at = now() - interval '2 hours'").await;
    pass(&g, &r).await;
    let n: i64 = rig
        .h
        .pool()
        .get()
        .await
        .unwrap()
        .query_one("select count(*) from demand_hints", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(n, 0);
}

/// `vm.test.ts` "a hub renamed in config (the same overlay address) replaces the old row instead of failing".
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_renamed_gateway_replaces_the_old_row() {
    let rig = Rig::new("fabric_rename", |_| {}, manual()).await;
    let (r, g) = rig.replica("hermit-a").await;
    rig.sql("insert into hosts (name, kind, url, wg_ip, status) values ('old-gw', 'gateway', 'https://198.19.0.1:7443', '198.19.0.1', 'active')").await;
    pass(&g, &r).await;
    assert_eq!(rig.host_status("old-gw").await, "gone");
    assert_eq!(rig.host_status(GATEWAY).await, "active");
    let why: String = rig
        .h
        .pool()
        .get()
        .await
        .unwrap()
        .query_one("select gone_reason from hosts where name = 'old-gw'", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(why, format!("replaced by {GATEWAY}"));
}

/// Brings one AWS host up (launch, active) and returns its name.
async fn one_host(rig: &Rig, g: &Gvisor, r: &Replica) -> String {
    pass(g, r).await;
    demand(rig, "a@example.org").await;
    pass(g, r).await;
    pass(g, r).await;
    rig.sql("delete from demand_hints").await;
    let a = rig.aws(rig.ec2.launched() - 1);
    assert_eq!(rig.host_status(&a).await, "active");
    a
}

/// The gateway of `snap`'s live hosts.
fn gateway_of(snap: &serde_json::Value) -> serde_json::Value {
    snap["hosts"]["list"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["gateway"] == true)
        .cloned()
        .unwrap_or_else(|| panic!("no gateway in {}", snap["hosts"]))
}

/// The findings of `snap`'s verdict about the gateway.
fn gateway_findings(snap: &serde_json::Value) -> Vec<String> {
    snap["health"]["findings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["about"] == "gateway")
        .map(|r| r["text"].as_str().unwrap_or_default().to_owned())
        .collect()
}

/// YYC, 2026-11-20 08:28-08:47 UTC: the gateway answered all along, but hermit's Postgres stopped committing, the
/// scaler could not write the gateway row's `last_seen_at`, and every replica reported "Gateway hermit-gw not
/// answering" for 19 minutes. Whether the gateway answers is what each replica last heard from it (the leader and
/// every other replica alike), never what a row says, in both directions.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_gateway_answering_is_heard_from_it_not_read_from_a_row() {
    let rig = Rig::new("fabric_gw_heard", |_| {}, manual()).await;
    let (lead, g) = rig.replica("hermit-a").await;
    let (other, g2) = rig.replica("hermit-b").await;
    assert!(pass(&g, &lead).await.gateway_up);
    // the database's copy goes stale, as when the scaler cannot write
    rig.sql("update hosts set last_seen_at = now() - interval '10 minutes' where kind = 'gateway'")
        .await;
    for (r, g) in [(&lead, &g), (&other, &g2)] {
        g.tick(r.core(), false).await; // a tick that does not lead: it writes nothing
        let snap = Box::pin(::hermit::snapshot::build(r.core(), "UTC")).await;
        assert_eq!(
            gateway_of(&snap)["reachable"],
            true,
            "{}: the gateway answers this replica",
            r.core().pod
        );
        assert_eq!(gateway_findings(&snap), Vec::<String>::new(), "{}", r.core().pod);
    }
    // and the other way: a gateway that stops answering is not answering, however fresh its row
    rig.fleet.host(GATEWAY).down();
    rig.sql("update hosts set last_seen_at = now() where kind = 'gateway'")
        .await;
    for (r, g) in [(&lead, &g), (&other, &g2)] {
        g.tick(r.core(), false).await;
        let snap = Box::pin(::hermit::snapshot::build(r.core(), "UTC")).await;
        assert_eq!(gateway_of(&snap)["reachable"], false, "{}", r.core().pod);
        assert!(
            !g.gateway_settled(),
            "{}: a silent gateway is not settled",
            r.core().pod
        );
    }
}

/// hermit 13.7 and `vm.test.ts` "a host that stops answering loses its sandboxes and is terminated": not while the
/// gateway is away or has only just come back, then `gone`/`sandbox_lost` at the first scaler pass once the host has
/// been silent for `hostDeadSeconds`. The test runs the passes itself and ages the host's `last_seen_at` in the
/// database (where the rule reads it), so no pass depends on how fast the machine is.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn host_loss_ends_its_sandboxes() {
    let rig = Rig::new("fabric_loss", |v| v["fabric"]["hostDeadSeconds"] = json!(2), manual()).await;
    let (r, g) = rig.replica("hermit-a").await;
    let silent_for =
        |host: &str| format!("update hosts set last_seen_at = now() - interval '1 minute' where name = '{host}'");
    passes_until(&g, &r, "the gateway active", || async {
        rig.host_status(GATEWAY).await == "active"
    })
    .await;
    // the gateway counts as settled from long ago (the settle time is its own test's)
    g.set_gateway_up_since(now_ms() - 3_600_000);
    demand(&rig, "a@example.org").await;
    passes_until(&g, &r, "a launch", || async { rig.ec2.launched() == 1 }).await;
    let a = rig.aws(0);
    passes_until(&g, &r, "the host active", || async {
        rig.host_status(&a).await == "active"
    })
    .await;
    rig.sql("delete from demand_hints").await;
    let (s, _) = rig.ready_on(&a, "198.18.0.40").await;
    // the gateway goes away first: nothing is judged while it is away, however long the host has been silent
    rig.fleet.host(GATEWAY).down();
    rig.fleet.host(&a).down();
    rig.sql(&silent_for(&a)).await;
    assert!(!pass(&g, &r).await.gateway_up);
    assert_eq!(
        rig.host_status(&a).await,
        "active",
        "AWS hosts are not judged while the gateway is away"
    );
    assert!(!g.gateway_settled());
    // the gateway returns: not yet settled, nothing is judged
    rig.fleet.host(GATEWAY).up();
    rig.sql(&silent_for(&a)).await;
    assert!(pass(&g, &r).await.gateway_up);
    assert!(!g.gateway_settled());
    assert_eq!(
        rig.host_status(&a).await,
        "active",
        "not judged before the gateway settled"
    );
    // settled: the first pass judges the silent host
    g.set_gateway_up_since(now_ms() - 3_600_000);
    rig.sql(&silent_for(&a)).await;
    pass(&g, &r).await;
    assert_eq!(
        db::load(&rig.h.pool(), s).await.unwrap().unwrap().status,
        SandboxState::Gone
    );
    let row = db::load(&rig.h.pool(), s).await.unwrap().unwrap();
    assert_eq!(row.release_reason.as_deref(), Some("host_lost"));
    assert_eq!(row.release_code.as_deref(), Some("sandbox_lost"));
    assert_eq!(rig.host_status(&a).await, "gone");
    assert_eq!(rig.ec2.terminated(), vec!["i-0001".to_owned()]);
    let lost = rig.events("host-lost").await;
    assert_eq!(lost.last().unwrap()["sandboxes"], json!(1));
    // platform 15.4: nothing could be fetched from the lost host, and the row says so
    let (bytes, reason): (Option<Vec<u8>>, String) = {
        let r = rig
            .h
            .pool()
            .get()
            .await
            .unwrap()
            .query_one("select bytes, reason from sandbox_logs where sandbox_id = $1", &[&s])
            .await
            .unwrap();
        (r.get(0), r.get(1))
    };
    assert_eq!((bytes, reason.as_str()), (None, "host_lost"));

    // a host that dies with the gateway answering: the first pass after its `hostDeadSeconds` of silence
    demand(&rig, "b@example.org").await;
    passes_until(&g, &r, "a second launch", || async { rig.ec2.launched() == 2 }).await;
    let b = rig.aws(1);
    passes_until(&g, &r, "the second host active", || async {
        rig.host_status(&b).await == "active"
    })
    .await;
    rig.sql("delete from demand_hints").await;
    let (t, _) = rig.ready_on(&b, "198.18.0.41").await;
    pass(&g, &r).await;
    assert_eq!(
        db::load(&rig.h.pool(), t).await.unwrap().unwrap().status,
        SandboxState::Ready
    );
    rig.fleet.host(&b).down();
    rig.sql(&silent_for(&b)).await;
    pass(&g, &r).await;
    assert_eq!(
        db::load(&rig.h.pool(), t).await.unwrap().unwrap().status,
        SandboxState::Gone
    );
    drop(r);
}

/// Waits until a migration's settle has asked both hosts `rounds` more times than `before` (the hosts' `list` calls
/// then): while a send or a receive still runs it decides nothing, however long that takes.
async fn settle_rounds(src: &HostSim, dst: &HostSim, before: (usize, usize), rounds: usize) {
    let lists = |h: &HostSim| h.calls().iter().filter(|c| *c == "list").count();
    assert!(
        eventually(|| async { lists(src) >= before.0 + rounds && lists(dst) >= before.1 + rounds }).await,
        "the settle asked both hosts {rounds} times"
    );
}

fn list_calls(src: &HostSim, dst: &HostSim) -> (usize, usize) {
    let lists = |h: &HostSim| h.calls().iter().filter(|c| *c == "list").count();
    (lists(src), lists(dst))
}

/// Runs scaler passes until `f` holds (each pass is one step of the scaler; at most 50).
async fn passes_until<F: std::future::Future<Output = bool>>(
    g: &Gvisor,
    r: &Replica,
    what: &str,
    mut f: impl FnMut() -> F,
) {
    for _ in 0..50 {
        if f().await {
            return;
        }
        pass(g, r).await;
    }
    assert!(f().await, "never: {what} (50 passes)");
}

/// hermit 13.4 step 3: a sandbox its host no longer lists, or lists with `alive: false` (an OOM-killed sentry),
/// is `gone`/`sandbox_lost` (`vanished`) at the next scaler pass (the test runs them); a row being migrated is never
/// judged from its source alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn vanished_sandboxes_are_lost_at_the_next_pass() {
    let rig = Rig::new("fabric_vanished", |_| {}, manual()).await;
    let (r, g) = rig.replica("hermit-a").await;
    passes_until(&g, &r, "the gateway active", || async {
        rig.host_status(GATEWAY).await == "active"
    })
    .await;
    g.set_gateway_up_since(now_ms() - 3_600_000);
    demand(&rig, "a@example.org").await;
    passes_until(&g, &r, "a launch", || async { rig.ec2.launched() == 1 }).await;
    let a = rig.aws(0);
    passes_until(&g, &r, "the host active", || async {
        rig.host_status(&a).await == "active"
    })
    .await;
    rig.sql("delete from demand_hints").await;
    let (oom, oom_name) = rig.ready_on(&a, "198.18.0.50").await;
    let (gone, gone_name) = rig.ready_on(&a, "198.18.0.51").await;
    let (moving, moving_name) = rig.ready_on(&a, "198.18.0.52").await;
    rig.sql(&format!(
        "update sandboxes set migrating_to = 'aws-elsewhere' where id = '{moving}'"
    ))
    .await;
    pass(&g, &r).await;
    rig.fleet
        .sim(&a)
        .sandboxes
        .lock()
        .unwrap()
        .get_mut(&oom_name)
        .unwrap()
        .alive = Some(false);
    rig.fleet.sim(&a).sandboxes.lock().unwrap().remove(&gone_name);
    rig.fleet.sim(&a).sandboxes.lock().unwrap().remove(&moving_name);
    pass(&g, &r).await;
    for id in [oom, gone] {
        assert_eq!(
            db::load(&rig.h.pool(), id).await.unwrap().unwrap().status,
            SandboxState::Gone
        );
        let row = db::load(&rig.h.pool(), id).await.unwrap().unwrap();
        assert_eq!(
            (row.release_reason.as_deref(), row.release_code.as_deref()),
            (Some("vanished"), Some("sandbox_lost"))
        );
    }
    pass(&g, &r).await;
    assert_eq!(
        db::load(&rig.h.pool(), moving).await.unwrap().unwrap().status,
        SandboxState::Ready
    );
    drop((r, g));
}

/// `vm.test.ts` "a new AWS host stays booting until its `JuiceFS` mount is there; an active host without it takes no
/// sandbox and retires if it stays so", and the boot timeout.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn juicefs_gates_hosts() {
    let rig = Rig::new(
        "fabric_jfs",
        |v| {
            v["fabric"]["jfsRetireSeconds"] = json!(1);
        },
        manual(),
    )
    .await;
    let (r, g) = rig.replica("hermit-a").await;
    pass(&g, &r).await;
    rig.ec2.unmounted.store(true, Ordering::SeqCst);
    demand(&rig, "a@example.org").await;
    pass(&g, &r).await;
    let a = rig.aws(0);
    // sandboxd answers but the mount is not there: still booting, its slots pending, no second host
    pass(&g, &r).await;
    assert_eq!(rig.host_status(&a).await, "booting");
    assert_eq!(rig.ec2.launched(), 1);
    assert_eq!(rig.events("active").await.len(), 0);
    // mounted: active once
    rig.fleet.sim(&a).set(|h| h.jfs_mounted = Some(true));
    pass(&g, &r).await;
    pass(&g, &r).await;
    assert_eq!(rig.host_status(&a).await, "active");
    assert_eq!(rig.events("active").await.len(), 1);
    rig.sql("delete from demand_hints").await;
    let s = starting(&rig).await;
    assert!(matches!(g.place(s, 2 * GIB).await.unwrap(), Place::Placed(p) if p.host == a));
    // the mount went away: active, keeps its sandbox, takes no new one; recorded once
    rig.fleet.sim(&a).set(|h| h.jfs_mounted = Some(false));
    pass(&g, &r).await;
    pass(&g, &r).await;
    assert_eq!(rig.host_status(&a).await, "active");
    assert_eq!(rig.events("jfs-unmounted").await.len(), 1);
    assert_eq!(g.place(starting(&rig).await, 2 * GIB).await.unwrap(), Place::NoSlot);
    // back: placeable again
    rig.fleet.sim(&a).set(|h| h.jfs_mounted = Some(true));
    pass(&g, &r).await;
    assert_eq!(rig.events("jfs-mounted").await.len(), 1);
    assert!(matches!(
        g.place(starting(&rig).await, 2 * GIB).await.unwrap(),
        Place::Placed(_)
    ));
    // unmounted for longer than jfsRetireSeconds: retiring (system), its sandboxes move off
    rig.fleet.sim(&a).set(|h| h.jfs_mounted = Some(false));
    pass(&g, &r).await;
    // the mount missing since past `jfsRetireSeconds`, in the row where the scaler keeps it
    rig.sql(&format!(
        "update hosts set info = jsonb_set(info, '{{jfsUnmountedSince}}',
            to_jsonb((extract(epoch from now()) * 1000)::bigint - 3600000)) where name = '{a}'"
    ))
    .await;
    let p = pass(&g, &r).await;
    assert_eq!(p.retired, vec![a.clone()]);
    assert_eq!(rig.host_status(&a).await, "retiring");
    assert_eq!(rig.events("jfs-retire").await.len(), 1);
    // a retiring host with sandboxes gets a replacement (one over the cap if need be)
    assert_eq!(rig.ec2.launched(), 2);
    // a booting host that never mounts is lost after the boot timeout
    let b = rig.aws(1);
    rig.sql(&format!(
        "update hosts set created_at = now() - interval '9 minutes' where name = '{b}'"
    ))
    .await;
    let p = pass(&g, &r).await;
    assert!(p.lost_hosts.contains(&b), "{p:?}");
    assert_eq!(rig.host_status(&b).await, "gone");
}

/// hermit 13.4 step 2: a host without a CPU feature of the pool retires (`retire_by` system).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_host_missing_a_cpu_feature_retires() {
    let rig = Rig::new("fabric_cpu", |_| {}, manual()).await;
    let (r, g) = rig.replica("hermit-a").await;
    let a = one_host(&rig, &g, &r).await;
    rig.fleet.sim(&a).set(|h| h.cpu_features = "fpu,sse4_2".into());
    pass(&g, &r).await;
    assert_eq!(rig.host_status(&a).await, "retiring");
    let by: Option<String> = rig
        .h
        .pool()
        .get()
        .await
        .unwrap()
        .query_one("select retire_by from hosts where name = $1", &[&a])
        .await
        .unwrap()
        .get(0);
    assert_eq!(by.as_deref(), Some("system"));
    assert_eq!(rig.events("retire").await[0]["missing"], json!(["avx2"]));
}

/// hermit 13.9: an instance hermit does not know is terminated once older than `orphanInstanceSeconds`; a live
/// row whose instance is gone is lost; a failed `RunInstances` leaves the row `gone` with the AWS error code; a
/// sandbox name a host lists with no row is destroyed there (janitor step 8).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ec2_reconcile_and_orphans() {
    let rig = Rig::new(
        "fabric_ec2",
        |v| v["fabric"]["orphanInstanceSeconds"] = json!(1),
        manual(),
    )
    .await;
    let (r, g) = rig.replica("hermit-a").await;
    let a = one_host(&rig, &g, &r).await;
    rig.ec2.extra.lock().unwrap().push(Instance {
        id: "i-orphan".into(),
        state: "running".into(),
        private_ip: None,
        launched_ms: now_ms() - 5000,
    });
    rig.ec2.extra.lock().unwrap().push(Instance {
        id: "i-young".into(),
        state: "running".into(),
        private_ip: None,
        launched_ms: now_ms() + 60_000,
    });
    pass(&g, &r).await;
    assert_eq!(rig.ec2.terminated(), vec!["i-orphan".to_owned()]);
    // the private address is filled in
    let ip: Option<IpAddr> = rig
        .h
        .pool()
        .get()
        .await
        .unwrap()
        .query_one("select private_ip from hosts where name = $1", &[&a])
        .await
        .unwrap()
        .get(0);
    assert!(ip.is_some());
    // an orphan sandbox name (no row), older than 60 s
    rig.fleet.sim(&a).sandboxes.lock().unwrap().insert(
        "sbx-0rphan".into(),
        OnHost {
            spec: Spec {
                name: "sbx-0rphan".into(),
                ip: "198.18.9.9".into(),
                image: "x".into(),
                image_ref: None,
                env: sandboxd_api::Env::default(),
                cpu: 1.0,
                memory: GIB,
                cpu_features: String::new(),
                workspace: None,
                pids: None,
                scratch_bytes: None,
                mounts: Vec::new(),
                workspace_local: false,
                drive: None,
            },
            state: HostState::Running,
            alive: Some(true),
            sending: false,
            scratch_used: Some(0),
            created_at: "2026-01-01T00:00:00.000Z".into(),
        },
    );
    let p = pass(&g, &r).await;
    assert_eq!(p.orphans, vec!["sbx-0rphan".to_owned()]);
    assert!(rig.fleet.sim(&a).calls().contains(&"delete sbx-0rphan".to_owned()));
    // the instance disappears: lost (after 2 min of the row's life)
    rig.ec2.terminated.lock().unwrap().push("i-0001".into());
    rig.sql(&format!(
        "update hosts set created_at = now() - interval '3 minutes' where name = '{a}'"
    ))
    .await;
    let p = pass(&g, &r).await;
    assert!(p.lost_hosts.contains(&a), "{p:?}");
    // a launch that fails: the row gone with the code, event launch-failed
    *rig.ec2.fail.lock().unwrap() = Some("VcpuLimitExceeded".into());
    demand(&rig, "a@example.org").await;
    pass(&g, &r).await;
    let failed = rig.events("launch-failed").await;
    assert_eq!(failed[0]["code"], "VcpuLimitExceeded");
    let n: i64 = rig
        .h
        .pool()
        .get()
        .await
        .unwrap()
        .query_one(
            "select count(*) from hosts where kind = 'aws' and status = 'gone' and gone_reason like 'launch failed: VcpuLimitExceeded%'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(n, 1);
}

/// hermit 13.8: no ready egress endpoint keeps the gateway's last targets; a new list replaces them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn egress_targets_follow_the_ready_endpoints() {
    let rig = Rig::new("fabric_egress", |_| {}, manual()).await;
    let (r, g) = rig.replica("hermit-a").await;
    pass(&g, &r).await;
    let gw = rig.fleet.sim(GATEWAY);
    assert_eq!(*gw.egress.lock().unwrap(), Some(vec!["10.244.1.5".to_owned()]));
    rig.egress.set(Some(vec![]));
    pass(&g, &r).await;
    assert_eq!(
        *gw.egress.lock().unwrap(),
        Some(vec!["10.244.1.5".to_owned()]),
        "the last list is kept"
    );
    rig.egress.set(Some(vec!["10.244.2.6".into(), "10.244.3.7".into()]));
    pass(&g, &r).await;
    assert_eq!(
        *gw.egress.lock().unwrap(),
        Some(vec!["10.244.2.6".to_owned(), "10.244.3.7".to_owned()])
    );
    // the ops page's part (18.3, 18.6): the plan, the last pass, the gateway's egress targets, slots per host
    let a = one_host(&rig, &g, &r).await;
    let ops = g.ops().await.unwrap();
    let plan = ops.plan.unwrap();
    assert_eq!((plan.per_host, plan.available, plan.need), (7, 7, 0));
    assert!(ops.last_pass_at.is_some());
    assert_eq!(ops.egress_targets, Some(2));
    assert_eq!(ops.slots.get(&a), Some(&7));
    assert_eq!(ops.slots.get(GATEWAY), Some(&0));
}

/// hermit 13.10 "Takeover": a replica that dies mid-migration leaves its claim to lapse; the replica that takes it
/// over asks the target where the receive stands and finishes the move (the sandbox is adopted on the target,
/// never declared vanished from its source, and the target's copy is never swept as an orphan).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_migration_resumes_after_a_replica_dies() {
    let rig = Rig::new("fabric_takeover", |_| {}, manual()).await;
    let (r1, g1) = rig.replica("hermit-a").await;
    // two hosts with one sandbox each
    let a = one_host(&rig, &g1, &r1).await;
    rig.sql(&format!("update hosts set max_sandboxes = 1 where name = '{a}'"))
        .await;
    let (_, _) = rig.ready_on(&a, "198.18.0.60").await;
    demand(&rig, "b@example.org").await;
    pass(&g1, &r1).await;
    pass(&g1, &r1).await;
    rig.sql("delete from demand_hints").await;
    let b = rig.aws(1);
    let (_, _) = rig.ready_on(&b, "198.18.0.61").await;
    rig.sql(&format!("update hosts set max_sandboxes = null where name = '{a}'"))
        .await;
    // the send is held on whichever host packing picks as the source
    for h in [&a, &b] {
        rig.fleet.sim(h).hold_send.store(true, Ordering::SeqCst);
    }
    let p = pass(&g1, &r1).await;
    let (id, from, to) = p.migration.expect("a packing move");
    let src = rig.fleet.sim(&from);
    assert!(eventually(|| async { src.sends_waiting.load(Ordering::SeqCst) == 1 }).await);
    // the replica dies while sandboxd sends
    r1.kill();
    let r2 = rig.replica("hermit-b").await;
    // sandboxd finishes on its own while nobody watches
    src.release_send();
    // the new owner's sweep takes the lapsed claim and adopts the sandbox on the target
    assert!(eventually(|| async { rig.host_of(id).await.as_deref() == Some(to.as_str()) }).await);
    let row = db::load(&rig.h.pool(), id).await.unwrap().unwrap();
    assert_eq!(
        (row.status, row.migrating_to, row.task),
        (SandboxState::Ready, None, None)
    );
    assert!(
        rig.fleet
            .sim(&to)
            .calls()
            .iter()
            .any(|c| c.starts_with(&format!("result {} 0", row.name))),
        "asked the target without a wait"
    );
    let kinds = [rig.events("migration").await, rig.events("migration-adopted").await].concat();
    assert_eq!(kinds.len(), 1);
    // the scaler on the new replica keeps it (listed by its new host) and does not sweep it
    let p = pass(&r2.1, &r2.0).await;
    assert!(p.vanished.is_empty() && p.orphans.is_empty(), "{p:?}");
    assert_eq!(
        db::load(&rig.h.pool(), id).await.unwrap().unwrap().status,
        SandboxState::Ready
    );
    let _ = from;
}

/// WP-19 review: a send whose answer is lost after the source's checkpoint stopped the sandbox, with the target's
/// receive still in progress when hermit's wait ends. The source lists it `alive: false` (sandboxd marks a source
/// stopped at once, not at its next 10 s sample), so the settle neither keeps it on the source (which would delete
/// the target's copy, the only one) nor declares it lost while the receive runs: it waits, then adopts it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stopped_source_never_settles_as_kept() {
    let rig = Rig::new("fabric_stopped_source", |_| {}, manual()).await;
    let (r1, g1) = rig.replica("hermit-a").await;
    let a = one_host(&rig, &g1, &r1).await;
    rig.sql(&format!("update hosts set max_sandboxes = 1 where name = '{a}'"))
        .await;
    let (_, _) = rig.ready_on(&a, "198.18.0.70").await;
    demand(&rig, "b@example.org").await;
    pass(&g1, &r1).await;
    pass(&g1, &r1).await;
    rig.sql("delete from demand_hints").await;
    let b = rig.aws(1);
    let (_, _) = rig.ready_on(&b, "198.18.0.71").await;
    rig.sql(&format!("update hosts set max_sandboxes = null where name = '{a}'"))
        .await;
    for h in [&a, &b] {
        rig.fleet.sim(h).stop_and_lose_answer.store(true, Ordering::SeqCst);
    }
    let p = pass(&g1, &r1).await;
    let (id, from, to) = p.migration.expect("a packing move");
    let name = db::load(&rig.h.pool(), id).await.unwrap().unwrap().name;
    let (src, dst) = (rig.fleet.sim(&from), rig.fleet.sim(&to));
    // hermit's wait on the receive (3 s in the fake) ends, then the settle asks both hosts, round after round
    assert!(eventually(|| async { src.calls().iter().any(|c| c.starts_with("send ")) }).await);
    settle_rounds(&src, &dst, list_calls(&src, &dst), 2).await;
    let row = db::load(&rig.h.pool(), id).await.unwrap().unwrap();
    assert_eq!(
        (row.status, row.host.as_deref(), row.migrating_to.as_deref()),
        (SandboxState::Ready, Some(from.as_str()), Some(to.as_str())),
        "undecided while the receive runs"
    );
    assert!(
        dst.sandboxes.lock().unwrap().get(&name).map(|s| s.state) == Some(HostState::Receiving),
        "the target's copy is kept"
    );
    // the receive finishes: adopted on the target
    rig.finish_move(&name, &from, &to);
    assert!(eventually(|| async { rig.host_of(id).await.as_deref() == Some(to.as_str()) }).await);
    let row = db::load(&rig.h.pool(), id).await.unwrap().unwrap();
    assert_eq!((row.status, row.migrating_to), (SandboxState::Ready, None));
    assert!(
        !dst.calls().iter().any(|c| c == &format!("delete {name}")),
        "{:?}",
        dst.calls()
    );
    assert_eq!(rig.events("migration-adopted").await.len(), 1);
    assert_eq!(rig.events("migration-failed").await, Vec::<serde_json::Value>::new());
}

/// Two sandboxes on host a, one on a fuller host b with room for a's: the setup of a packing move a -> b (the
/// stopped-source test's), with every send of either host set up by `arm`. Returns the rig's replica and gvisor.
async fn packing_pair(rig: &Rig, arm: impl Fn(&HostSim)) -> (Replica, Arc<Gvisor>) {
    let (r1, g1) = rig.replica("hermit-a").await;
    let a = one_host(rig, &g1, &r1).await;
    rig.sql(&format!("update hosts set max_sandboxes = 1 where name = '{a}'"))
        .await;
    let (_, _) = rig.ready_on(&a, "198.18.0.80").await;
    demand(rig, "b@example.org").await;
    pass(&g1, &r1).await;
    pass(&g1, &r1).await;
    rig.sql("delete from demand_hints").await;
    let b = rig.aws(1);
    let (_, _) = rig.ready_on(&b, "198.18.0.81").await;
    rig.sql(&format!("update hosts set max_sandboxes = null where name = '{a}'"))
        .await;
    for h in [&a, &b] {
        arm(&rig.fleet.sim(h));
    }
    (r1, g1)
}

/// WP-19 review: a send that keeps running on the source after hermit's call failed (its answer lost) and its wait
/// on the receive ended. The source lists the sandbox alive but `sending`, so the settle neither keeps it there
/// (which would delete the target's receive while the send may still switch to it) nor declares it lost: it waits.
/// The send then ends with the sandbox still on its source (not converged): kept, and the receive deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_source_still_sending_is_not_kept_until_its_send_ends() {
    let rig = Rig::new("fabric_still_sending", |_| {}, manual()).await;
    let (r1, g1) = packing_pair(&rig, |h| h.lose_answer_keep_sending.store(true, Ordering::SeqCst)).await;
    let p = pass(&g1, &r1).await;
    let (id, from, to) = p.migration.expect("a packing move");
    let name = db::load(&rig.h.pool(), id).await.unwrap().unwrap().name;
    let (src, dst) = (rig.fleet.sim(&from), rig.fleet.sim(&to));
    assert!(eventually(|| async { src.calls().iter().any(|c| c.starts_with("send ")) }).await);
    // hermit's wait on the receive (3 s in the fake) ends; the settle asks both hosts, round after round
    settle_rounds(&src, &dst, list_calls(&src, &dst), 2).await;
    let row = db::load(&rig.h.pool(), id).await.unwrap().unwrap();
    assert_eq!(
        (row.status, row.host.as_deref(), row.migrating_to.as_deref()),
        (SandboxState::Ready, Some(from.as_str()), Some(to.as_str())),
        "undecided while the send runs"
    );
    assert!(
        !dst.calls().iter().any(|c| c == &format!("delete {name}")),
        "the target's receive is kept while the source sends: {:?}",
        dst.calls()
    );
    // the send ends without the switch: the sandbox still runs on its source
    src.sandboxes.lock().unwrap().get_mut(&name).unwrap().sending = false;
    assert!(
        eventually(|| async {
            db::load(&rig.h.pool(), id)
                .await
                .unwrap()
                .unwrap()
                .migrating_to
                .is_none()
        })
        .await
    );
    let row = db::load(&rig.h.pool(), id).await.unwrap().unwrap();
    assert_eq!(
        (row.status, row.host.as_deref()),
        (SandboxState::Ready, Some(from.as_str()))
    );
    assert!(dst.calls().iter().any(|c| c == &format!("delete {name}")));
    let failed = rig.events("migration-failed").await;
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0]["kept"], json!(true));
}

/// WP-19 review: the same lost answer, but the send then switches and hands over: adopted on the target, whose
/// receive was never deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_source_still_sending_is_adopted_when_its_send_switches() {
    let rig = Rig::new("fabric_sending_adopt", |_| {}, manual()).await;
    let (r1, g1) = packing_pair(&rig, |h| h.lose_answer_keep_sending.store(true, Ordering::SeqCst)).await;
    let p = pass(&g1, &r1).await;
    let (id, from, to) = p.migration.expect("a packing move");
    let name = db::load(&rig.h.pool(), id).await.unwrap().unwrap().name;
    let (src, dst) = (rig.fleet.sim(&from), rig.fleet.sim(&to));
    assert!(eventually(|| async { src.calls().iter().any(|c| c.starts_with("send ")) }).await);
    settle_rounds(&src, &dst, list_calls(&src, &dst), 2).await;
    // the checkpoint stops it (alive:false, still sending), then the hand-over
    src.sandboxes.lock().unwrap().get_mut(&name).unwrap().alive = Some(false);
    settle_rounds(&src, &dst, list_calls(&src, &dst), 2).await;
    assert_eq!(rig.host_of(id).await.as_deref(), Some(from.as_str()));
    rig.finish_move(&name, &from, &to);
    assert!(eventually(|| async { rig.host_of(id).await.as_deref() == Some(to.as_str()) }).await);
    assert!(
        !dst.calls().iter().any(|c| c == &format!("delete {name}")),
        "{:?}",
        dst.calls()
    );
    assert_eq!(rig.events("migration-adopted").await.len(), 1);
    assert_eq!(rig.events("migration-failed").await, Vec::<serde_json::Value>::new());
}

/// WP-19 review: a target that lists the receive `receiving` forever (a sandboxd that does not bound it) and a
/// source its checkpoint stopped. Past `migration_limit` from `migration_started_at` the settle deletes the receive
/// and ends the sandbox lost (`migration_failed` / `sandbox_lost`), so the conversation is not left on a row whose
/// sandbox no longer runs anywhere.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_receive_that_never_ends_is_ended_at_the_migration_limit() {
    let rig = Rig::new(
        "fabric_receive_forever",
        |_| {},
        Timings {
            migration_limit: Duration::from_secs(3600),
            ..manual()
        },
    )
    .await;
    let (r1, g1) = packing_pair(&rig, |h| h.stop_and_lose_answer.store(true, Ordering::SeqCst)).await;
    let p = pass(&g1, &r1).await;
    let (id, from, to) = p.migration.expect("a packing move");
    let name = db::load(&rig.h.pool(), id).await.unwrap().unwrap().name;
    let (src, dst) = (rig.fleet.sim(&from), rig.fleet.sim(&to));
    settle_rounds(&src, &dst, list_calls(&src, &dst), 2).await;
    assert_eq!(
        db::load(&rig.h.pool(), id).await.unwrap().unwrap().status,
        SandboxState::Ready,
        "waits while the receive runs, within the limit"
    );
    // the migration started past its limit (the settle reads `migration_started_at`)
    rig.sql(&format!(
        "update sandboxes set migration_started_at = now() - interval '2 hours' where id = '{id}'"
    ))
    .await;
    assert!(
        eventually(|| async { db::load(&rig.h.pool(), id).await.unwrap().unwrap().status == SandboxState::Gone }).await
    );
    let row = db::load(&rig.h.pool(), id).await.unwrap().unwrap();
    assert_eq!(row.release_code.as_deref(), Some("sandbox_lost"), "{row:?}");
    assert!(
        dst.calls().iter().any(|c| c == &format!("delete {name}")),
        "{:?}",
        dst.calls()
    );
    let failed = rig.events("migration-failed").await;
    assert_eq!(failed.len(), 1);
    assert_eq!(
        (&failed[0]["kept"], &failed[0]["overdue"]),
        (&json!(false), &json!(true))
    );
}

/// Past the migration limit, a target whose delete of the receive does not land (500) is asked to delete it again
/// while it still lists the receive; the sandbox then ends lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_receive_whose_delete_fails_is_deleted_again() {
    let rig = Rig::new(
        "fabric_receive_delete_fails",
        |_| {},
        Timings {
            migration_limit: Duration::from_secs(3600),
            ..manual()
        },
    )
    .await;
    let (r1, g1) = packing_pair(&rig, |h| h.stop_and_lose_answer.store(true, Ordering::SeqCst)).await;
    let p = pass(&g1, &r1).await;
    let (id, _from, to) = p.migration.expect("a packing move");
    let name = db::load(&rig.h.pool(), id).await.unwrap().unwrap().name;
    let dst = rig.fleet.sim(&to);
    // the migration started past its limit (the settle reads `migration_started_at`)
    dst.fail_deletes.store(1, Ordering::SeqCst);
    rig.sql(&format!(
        "update sandboxes set migration_started_at = now() - interval '2 hours' where id = '{id}'"
    ))
    .await;
    assert!(
        eventually(|| async { db::load(&rig.h.pool(), id).await.unwrap().unwrap().status == SandboxState::Gone }).await
    );
    let deletes = dst.calls().iter().filter(|c| *c == &format!("delete {name}")).count();
    assert!(deletes >= 2, "{:?}", dst.calls());
    let failed = rig.events("migration-failed").await;
    assert_eq!(failed.len(), 1);
    assert_eq!(
        (&failed[0]["kept"], &failed[0]["overdue"]),
        (&json!(false), &json!(true))
    );
}

/// WP-19 review: past the migration limit with the source still sending (alive), a target whose delete of the
/// receive does not land keeps the migration open: the receive is deleted again until the target lists none, and only
/// then is the sandbox kept on its source (the send can then no longer switch to a receive).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn past_the_limit_a_sending_source_is_kept_only_once_the_receive_is_gone() {
    let rig = Rig::new(
        "fabric_sending_overdue",
        |_| {},
        Timings {
            migration_limit: Duration::from_secs(3600),
            ..manual()
        },
    )
    .await;
    let (r1, g1) = packing_pair(&rig, |h| h.lose_answer_keep_sending.store(true, Ordering::SeqCst)).await;
    let p = pass(&g1, &r1).await;
    let (id, from, to) = p.migration.expect("a packing move");
    let name = db::load(&rig.h.pool(), id).await.unwrap().unwrap().name;
    let dst = rig.fleet.sim(&to);
    // two deletes fail: the one at the limit and the first of the kept branch; the migration started past its limit
    dst.fail_deletes.store(2, Ordering::SeqCst);
    rig.sql(&format!(
        "update sandboxes set migration_started_at = now() - interval '2 hours' where id = '{id}'"
    ))
    .await;
    assert!(
        eventually(|| async {
            db::load(&rig.h.pool(), id)
                .await
                .unwrap()
                .unwrap()
                .migrating_to
                .is_none()
        })
        .await
    );
    let row = db::load(&rig.h.pool(), id).await.unwrap().unwrap();
    assert_eq!(
        (row.status, row.host.as_deref()),
        (SandboxState::Ready, Some(from.as_str()))
    );
    let deletes = dst.calls().iter().filter(|c| *c == &format!("delete {name}")).count();
    assert!(deletes >= 3, "{:?}", dst.calls());
    assert!(
        !dst.sandboxes.lock().unwrap().contains_key(&name),
        "no receive left on the target when the sandbox is kept"
    );
    let failed = rig.events("migration-failed").await;
    assert_eq!(failed.len(), 1);
    assert_eq!(
        (&failed[0]["kept"], &failed[0]["overdue"]),
        (&json!(true), &json!(true))
    );
}

/// hermit 13.10 `movable`: a sandbox with more than `maxScratchMib` in use on its scratch, or whose figure its source
/// does not report, is not moved (its checksummed final delta would stop it for seconds); under the bound it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_full_scratch_is_not_moved() {
    let rig = Rig::new("fabric_full_scratch", |_| {}, manual()).await;
    let (r1, g1) = packing_pair(&rig, |_| {}).await;
    let set = |mib: u64| {
        for h in [rig.aws(0), rig.aws(1)] {
            for s in rig.fleet.sim(&h).sandboxes.lock().unwrap().values_mut() {
                s.scratch_used = Some(mib << 20);
            }
        }
    };
    set(600);
    let p = pass(&g1, &r1).await;
    assert!(p.migration.is_none(), "{p:?}");
    // a figure the source does not report (an older sandboxd, a scratch not mounted) is not under the bound
    for h in [rig.aws(0), rig.aws(1)] {
        for s in rig.fleet.sim(&h).sandboxes.lock().unwrap().values_mut() {
            s.scratch_used = None;
        }
    }
    let p = pass(&g1, &r1).await;
    assert!(p.migration.is_none(), "{p:?}");
    set(100);
    let p = pass(&g1, &r1).await;
    assert!(p.migration.is_some(), "{p:?}");
}

/// The gateway is the hosts' image server and its store is a cache: a gateway that comes back without the image (a
/// new pod, an emptied store) is asked for it again. Asked once per digest, it was never asked again, and a host
/// without the image got 404 (2026-11-16).
#[tokio::test]
async fn a_gateway_that_lost_the_image_is_asked_again() {
    let rig = Rig::new("fabric_image_again", |_| {}, manual()).await;
    let (r, g) = rig.replica("hermit-a").await;
    let digest = rig.h.config.image_digest.trim_start_matches("sha256:").to_owned();
    let pulled = format!("image {digest} ref {}", rig.h.config.file.sandbox.image);
    let asked = || rig.fleet.sim(GATEWAY).calls().iter().filter(|c| **c == pulled).count();
    assert!(
        eventually(|| async {
            let _ = pass(&g, &r).await;
            asked() == 1 && !rig.fleet.sim(GATEWAY).images.lock().unwrap().is_empty()
        })
        .await
    );
    // it holds the image: passes ask nothing more
    for _ in 0..3 {
        let _ = pass(&g, &r).await;
    }
    assert_eq!(asked(), 1, "a gateway that holds the image is not asked again");
    // its store is emptied
    rig.fleet.sim(GATEWAY).images.lock().unwrap().clear();
    assert!(
        eventually(|| async {
            let _ = pass(&g, &r).await;
            asked() == 2
        })
        .await,
        "the gateway is asked again once it reports no image"
    );
}

/// A new `sandbox.image` reaches new sandboxes only once the gateway holds it: until then a start is created on the
/// image the last ready sandbox ran. The switch was immediate, and with a gateway that could not fetch the image
/// every new sandbox failed (2026-11-12, 2026-11-16).
#[tokio::test]
async fn a_new_image_waits_until_the_gateway_holds_it() {
    let rig = Rig::new(
        "fabric_image_gate",
        |_| {},
        Timings {
            scaler: Duration::from_millis(200),
            ..manual()
        },
    )
    .await;
    // the gateway cannot fetch the configured image
    rig.fleet.sim(GATEWAY).fail_images.store(true, Ordering::SeqCst);
    let (r, _g) = rig.replica("hermit-a").await;
    assert!(eventually(|| async { rig.host_status(GATEWAY).await == "active" }).await);
    // the image before it: a sandbox that ran on it
    let (old, old_ref) = (
        format!("sha256:{}", "5a".repeat(32)),
        format!("r.example/sbx@sha256:{}", "5a".repeat(32)),
    );
    rig.h
        .pool()
        .get()
        .await
        .unwrap()
        .execute(
            "insert into sandboxes (id, conversation_id, person, status, name, token_kid, image, image_ref, cpu,
               memory_bytes, start_deadline, expires_at, hard_expires_at, created_at, ready_at, released_at)
             values ($1, $2, $3, 'gone', 'sbx-before', 1, $4, $5, 1, $6, now(), now(), now(),
               now() - interval '2 hours', now() - interval '2 hours', now() - interval '1 hour')",
            &[
                &Uuid::now_v7(),
                &Uuid::now_v7(),
                &STAFF,
                &old,
                &old_ref,
                &i64::try_from(2 * GIB).unwrap(),
            ],
        )
        .await
        .unwrap();
    let start = |cid: Uuid| {
        let (h, url) = (&rig.h, r.url.clone());
        async move {
            let path = routes::fill(routes::SANDBOX, &[&cid.to_string()]);
            let a = h
                .client(Caller::Magpie)
                .call(&url, "PUT", &path, Some(json!({"person": STAFF})), &[])
                .await;
            assert!(matches!(a.status, 200 | 202), "{}: {}", a.status, a.body);
        }
    };
    let image_of = |cid: Uuid| {
        let h = &rig.h;
        async move {
            let row = db::latest_of(&h.pool(), cid).await.unwrap().unwrap();
            (row.image.unwrap_or_default(), row.image_ref.unwrap_or_default())
        }
    };
    let first = Uuid::now_v7();
    start(first).await;
    assert_eq!(
        image_of(first).await,
        (old.clone(), old_ref.clone()),
        "the image before, while the gateway lacks the new one"
    );
    assert!(
        eventually(|| async {
            db::latest_of(&rig.h.pool(), first)
                .await
                .unwrap()
                .is_some_and(|r| r.status == SandboxState::Ready)
        })
        .await
    );
    // the gateway fetches it: the next start is on the configured image
    rig.fleet.sim(GATEWAY).fail_images.store(false, Ordering::SeqCst);
    let digest = rig.h.config.image_digest.trim_start_matches("sha256:").to_owned();
    assert!(eventually(|| async { rig.fleet.sim(GATEWAY).images.lock().unwrap().contains(&digest) }).await);
    assert!(
        eventually(|| async {
            let c = Uuid::now_v7();
            start(c).await;
            image_of(c).await
                == (
                    rig.h.config.image_digest.clone(),
                    rig.h.config.file.sandbox.image.clone(),
                )
        })
        .await,
        "the configured image once the gateway holds it"
    );
}

/// With an image bucket (`fabric.aws.imageBucket`) the gateway only passes packets: hosts are sent to the bucket for
/// an image they lack, the gateway is never asked for one, and a new `sandbox.image` reaches new sandboxes once it is
/// published in the bucket.
#[tokio::test]
async fn with_an_image_bucket_the_gateway_serves_no_image() {
    let rig = Rig::new(
        "fabric_image_bucket",
        |v| v["fabric"]["aws"]["imageBucket"] = json!("imgs"),
        Timings {
            scaler: Duration::from_millis(200),
            ..manual()
        },
    )
    .await;
    let (r, _g) = rig.replica("hermit-a").await;
    assert!(eventually(|| async { rig.host_status(GATEWAY).await == "active" }).await);
    let (old, old_ref) = (
        format!("sha256:{}", "5a".repeat(32)),
        format!("r.example/sbx@sha256:{}", "5a".repeat(32)),
    );
    rig.h
        .pool()
        .get()
        .await
        .unwrap()
        .execute(
            "insert into sandboxes (id, conversation_id, person, status, name, token_kid, image, image_ref, cpu,
               memory_bytes, start_deadline, expires_at, hard_expires_at, created_at, ready_at, released_at)
             values ($1, $2, $3, 'gone', 'sbx-before', 1, $4, $5, 1, $6, now(), now(), now(),
               now() - interval '2 hours', now() - interval '2 hours', now() - interval '1 hour')",
            &[
                &Uuid::now_v7(),
                &Uuid::now_v7(),
                &STAFF,
                &old,
                &old_ref,
                &i64::try_from(2 * GIB).unwrap(),
            ],
        )
        .await
        .unwrap();
    let start = |cid: Uuid| {
        let (h, url) = (&rig.h, r.url.clone());
        async move {
            let path = routes::fill(routes::SANDBOX, &[&cid.to_string()]);
            let a = h
                .client(Caller::Magpie)
                .call(&url, "PUT", &path, Some(json!({"person": STAFF})), &[])
                .await;
            assert!(matches!(a.status, 200 | 202), "{}: {}", a.status, a.body);
        }
    };
    let image_of = |cid: Uuid| {
        let h = &rig.h;
        async move {
            let row = db::latest_of(&h.pool(), cid).await.unwrap().unwrap();
            (row.image.unwrap_or_default(), row.image_ref.unwrap_or_default())
        }
    };
    // not published yet: the image before
    let first = Uuid::now_v7();
    start(first).await;
    assert_eq!(image_of(first).await, (old, old_ref));
    assert!(
        eventually(|| async {
            db::latest_of(&rig.h.pool(), first)
                .await
                .unwrap()
                .is_some_and(|r| r.status == SandboxState::Ready)
        })
        .await
    );
    // the host it launched fetches images from the bucket, in the fabric's region
    let ud = rig.ec2.launched.lock().unwrap()[0].1.clone();
    assert_eq!(ud["host"]["imageSource"], "https://imgs.s3.eu-central-1.amazonaws.com");
    // published: the next start is on the configured image
    let digest = rig.h.config.image_digest.trim_start_matches("sha256:").to_owned();
    rig.ec2
        .objects
        .lock()
        .unwrap()
        .push(format!("imgs/images/{digest}.tar.zst"));
    assert!(
        eventually(|| async {
            let c = Uuid::now_v7();
            start(c).await;
            image_of(c).await
                == (
                    rig.h.config.image_digest.clone(),
                    rig.h.config.file.sandbox.image.clone(),
                )
        })
        .await,
        "the configured image once it is in the bucket"
    );
    // the gateway was never asked for an image
    let asked = rig
        .fleet
        .sim(GATEWAY)
        .calls()
        .iter()
        .filter(|c| c.starts_with("image "))
        .count();
    assert_eq!(asked, 0, "{:?}", rig.fleet.sim(GATEWAY).calls());
}

/// A start through the whole core on this fabric: `PUT` -> placed on the AWS host, created with the spec hermit
/// 13.2 asks for (the image's digest bare, `pids`, the workspace, no `user`), the supervisor's control address, the
/// gateway peers; a release takes the console tail and deletes it on its host.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_start_and_release_through_the_core() {
    let rig = Rig::new(
        "fabric_start",
        |_| {},
        Timings {
            scaler: Duration::from_millis(200),
            ..manual()
        },
    )
    .await;
    let (r, _g) = rig.replica("hermit-a").await;
    assert!(eventually(|| async { rig.host_status(GATEWAY).await == "active" }).await);
    let cid = Uuid::now_v7();
    let path = routes::fill(routes::SANDBOX, &[&cid.to_string()]);
    let a = rig
        .h
        .client(Caller::Magpie)
        .call(&r.url, "PUT", &path, Some(json!({"person": STAFF})), &[])
        .await;
    assert!(matches!(a.status, 200 | 202), "{}: {}", a.status, a.body);
    // no host: the start asks for one (phase host), the launch comes up, the start lands there
    assert!(
        eventually(|| async {
            db::latest_of(&rig.h.pool(), cid)
                .await
                .unwrap()
                .is_some_and(|r| r.status == SandboxState::Ready)
        })
        .await,
        "{:?}",
        db::latest_of(&rig.h.pool(), cid).await.unwrap()
    );
    let row = db::latest_of(&rig.h.pool(), cid).await.unwrap().unwrap();
    let host = row.host.clone().unwrap();
    assert_eq!(host, rig.aws(0));
    let spec = rig
        .fleet
        .sim(&host)
        .sandboxes
        .lock()
        .unwrap()
        .get(&row.name)
        .unwrap()
        .spec
        .clone();
    assert_eq!(spec.image, rig.h.config.image_digest.trim_start_matches("sha256:"));
    assert_eq!(spec.pids, Some(4096));
    // `sandbox.tmpGiB` 5 is sandboxd's default: not named, so an older sandboxd takes the spec
    assert_eq!(spec.scratch_bytes, None);
    assert_eq!(spec.workspace, Some(cid.to_string()));
    assert_eq!(spec.cpu_features, "sse4_2,avx2");
    assert!(
        spec.env
            .0
            .iter()
            .any(|(k, v)| k == "HTTPS_PROXY" && v.contains("@198.19.1.1:3128"))
    );
    let peers = rig.fleet.sim(GATEWAY).peers.lock().unwrap().clone().unwrap();
    assert!(
        peers
            .iter()
            .any(|p| p.allowed_ips.contains(&format!("{}/32", row.ip.unwrap())))
    );
    // an earlier destroy whose host did not answer for the tail left a row without bytes: the next capture
    // fetches again (only a stored tail or a lost host is final)
    rig.h
        .pool()
        .get()
        .await
        .unwrap()
        .execute(
            "insert into sandbox_logs (sandbox_id, bytes, reason) values ($1, null, 'tail_unavailable')",
            &[&row.id],
        )
        .await
        .unwrap();
    // the conversation's delete: forced release, console tail kept, deleted on its host
    let rel = routes::fill(routes::SANDBOX_RELEASE, &[&cid.to_string()]);
    let a = rig
        .h
        .client(Caller::Magpie)
        .call(&r.url, "POST", &rel, Some(json!({"reason": "deleted"})), &[])
        .await;
    assert!(a.status < 300, "{}: {}", a.status, a.body);
    assert!(
        eventually(|| async { db::load(&rig.h.pool(), row.id).await.unwrap().unwrap().status == SandboxState::Gone })
            .await
    );
    assert!(!rig.fleet.sim(&host).running(&row.name));
    let tail: Vec<u8> = rig
        .h
        .pool()
        .get()
        .await
        .unwrap()
        .query_one("select bytes from sandbox_logs where sandbox_id = $1", &[&row.id])
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        tail,
        format!("console of {}\n", row.name).into_bytes(),
        "a tail_unavailable row is fetched again"
    );
}

/// `sandbox.tmpGiB` other than sandboxd's 5 GiB reaches the host as the spec's `scratchBytes`: the sandbox's scratch
/// filesystem is that size, not the text of the rules only.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_scratch_size_reaches_the_host() {
    let rig = Rig::new(
        "fabric_scratch",
        |v| v["sandbox"]["tmpGiB"] = json!(100),
        Timings {
            scaler: Duration::from_millis(200),
            ..manual()
        },
    )
    .await;
    let (r, _g) = rig.replica("hermit-a").await;
    assert!(eventually(|| async { rig.host_status(GATEWAY).await == "active" }).await);
    let cid = Uuid::now_v7();
    let path = routes::fill(routes::SANDBOX, &[&cid.to_string()]);
    let a = rig
        .h
        .client(Caller::Magpie)
        .call(&r.url, "PUT", &path, Some(json!({"person": STAFF})), &[])
        .await;
    assert!(matches!(a.status, 200 | 202), "{}: {}", a.status, a.body);
    assert!(
        eventually(|| async {
            db::latest_of(&rig.h.pool(), cid)
                .await
                .unwrap()
                .is_some_and(|r| r.status == SandboxState::Ready)
        })
        .await,
        "{:?}",
        db::latest_of(&rig.h.pool(), cid).await.unwrap()
    );
    let row = db::latest_of(&rig.h.pool(), cid).await.unwrap().unwrap();
    let spec = rig
        .fleet
        .sim(&row.host.clone().unwrap())
        .sandboxes
        .lock()
        .unwrap()
        .get(&row.name)
        .unwrap()
        .spec
        .clone();
    assert_eq!(spec.scratch_bytes, Some(100 << 30));
}

/// The `until` of a freeze `secs` from now.
fn until_in(secs: i64) -> hermit_api::sandbox::FreezeSandboxRequest {
    hermit_api::sandbox::FreezeSandboxRequest {
        until: hermit_api::time::Timestamp::from_unix_millis(now_ms() + secs * 1000),
    }
}

async fn row(rig: &Rig, id: Uuid) -> db::SandboxRow {
    db::load(&rig.h.pool(), id).await.unwrap().unwrap()
}

/// Frozen, paused where it ran (its host kept), no task under way.
async fn frozen_here(rig: &Rig, id: Uuid) -> bool {
    let r = row(rig, id).await;
    r.status == SandboxState::Frozen && r.task.is_none() && r.host.is_some()
}

/// Frozen, evicted to the bucket (no host), no task under way.
async fn evicted(rig: &Rig, id: Uuid) -> bool {
    let r = row(rig, id).await;
    r.status == SandboxState::Frozen && r.host.is_none() && r.task.is_none()
}

/// Freezing (jarvis4 docs/PLAN-fabric.md, Deyao 2026-11-18): a freeze pauses the sandbox where it runs and its row
/// keeps the host; a frozen sandbox's slot is free to a placement, which evicts the frozen sandbox with the most time
/// left to the bucket (no host launched); one with less time left stays paused; a host left with only frozen
/// sandboxes has them evicted and is then released; an evicted image's objects go with its row.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn frozen_sandboxes_are_evicted_only_when_their_slot_is_needed() {
    let rig = Rig::new(
        "fabric_freeze",
        |v| v["fabric"]["freeze"] = json!({"bucket": "frozen-images"}),
        manual(),
    )
    .await;
    let (r, g) = rig.replica("hermit-a").await;
    assert!(g.freezes());
    let a = one_host(&rig, &g, &r).await;
    rig.sql(&format!("update hosts set max_sandboxes = 2 where name = '{a}'"))
        .await;
    let launched = rig.ec2.launched();
    let (x, x_name) = rig.ready_on(&a, "198.18.0.20").await;
    let (y, y_name) = rig.ready_on(&a, "198.18.0.21").await;

    // a freeze pauses each where it runs: the row is frozen with its host kept, nothing goes to the bucket
    ::hermit::freezing::freeze(r.core(), row(&rig, x).await.conversation_id, &until_in(86_400))
        .await
        .unwrap();
    ::hermit::freezing::freeze(r.core(), row(&rig, y).await.conversation_id, &until_in(600))
        .await
        .unwrap();
    assert!(eventually(|| frozen_here(&rig, x)).await && eventually(|| frozen_here(&rig, y)).await);
    let sim = rig.fleet.sim(&a);
    assert!(sim.calls().contains(&format!("pause {x_name}")) && sim.calls().contains(&format!("pause {y_name}")));
    assert_eq!(
        db::load(&rig.h.pool(), x)
            .await
            .unwrap()
            .unwrap()
            .frozen
            .unwrap()
            .host
            .as_deref(),
        Some(a.as_str())
    );
    assert!(
        rig.ec2.credentials.lock().unwrap().is_empty(),
        "a freeze uploaded something"
    );
    // the scaler leaves a host holding running sandboxes alone, frozen ones beside them included
    pass(&g, &r).await;
    assert!(!sim.calls().iter().any(|c| c.starts_with("freeze ")));

    // a new sandbox finds no free slot: it takes the slot of the frozen one with the most time left (x), which is
    // evicted to the bucket; y (less time left) stays paused; no host is launched
    let s = starting(&rig).await;
    let Place::Placed(pl) = g.place(s, 2 * GIB).await.unwrap() else {
        panic!("not placed on a frozen sandbox's slot")
    };
    assert_eq!(pl.host, a);
    assert!(eventually(|| evicted(&rig, x)).await, "x was not evicted");
    let fx = db::load(&rig.h.pool(), x).await.unwrap().unwrap().frozen.unwrap();
    assert!(fx.object.starts_with(&format!("frozen/{x}/")), "{}", fx.object);
    assert!(!fx.key.is_empty() && fx.host.is_none());
    assert!(
        sim.calls()
            .contains(&format!("freeze {x_name} s3://frozen-images/{}", fx.object))
    );
    assert!(!sim.sandboxes.lock().unwrap().contains_key(&x_name));
    assert_eq!(
        rig.ec2.credentials.lock().unwrap().clone(),
        vec![format!(
            "write frozen-images {o},{o}.scratch,frozen/{x}/chunks/*",
            o = fx.object
        )],
        "the eviction's credentials name its objects and chunk prefix only, to write"
    );
    assert!(frozen_here(&rig, y).await, "y (less time left) was evicted too");
    assert_eq!(
        rig.ec2.launched(),
        launched,
        "a host was launched though a frozen slot was free"
    );

    // the new sandbox goes; the host holds only y, frozen: the scaler evicts it, then releases the host
    rig.sql(&format!("update sandboxes set status = 'gone' where id = '{s}'"))
        .await;
    rig.sql(&format!(
        "update hosts set created_at = now() - interval '16 minutes' where name = '{a}'"
    ))
    .await;
    let first = pass(&g, &r).await;
    assert!(
        eventually(|| evicted(&rig, y)).await,
        "y was not evicted from a host holding nothing running"
    );
    // the pass that evicts y releases the host when the eviction ends before its release step (CI, 2026-11-20),
    // else a following pass does; one may still do nothing (a pass whose gateway heartbeat went unanswered returns
    // before any release; CI under load, 2026-11-19)
    let mut terminated = first.terminated.clone();
    let mut reports = vec![format!("{first:?}")];
    // passes until one releases it (30 s only stops a test that would hang)
    let started = tokio::time::Instant::now();
    while terminated.is_empty() && started.elapsed() < Duration::from_secs(30) {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let p = pass(&g, &r).await;
        terminated.clone_from(&p.terminated);
        reports.push(format!("{p:?}"));
    }
    if terminated != vec![a.clone()] {
        // what kept the host (it failed only in CI, 2026-11-19): the host's row and every row on it
        let c = rig.h.pool().get().await.unwrap();
        let host: Vec<String> = c
            .query(
                "select status, created_at::text, coalesce(gone_reason, '') from hosts where name = $1",
                &[&a],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| {
                format!(
                    "{} {} {}",
                    r.get::<_, String>(0),
                    r.get::<_, String>(1),
                    r.get::<_, String>(2)
                )
            })
            .collect();
        let rows: Vec<String> = c
            .query(
                "select id::text, status, coalesce(host, ''), coalesce(task, ''), coalesce(migrating_to, '') from sandboxes
                  where host = $1 or migrating_to = $1 or status <> 'gone'",
                &[&a],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| (0..5).map(|i| r.get::<_, String>(i)).collect::<Vec<_>>().join(" "))
            .collect();
        panic!("the host holding nothing was not released: host {host:?}; rows {rows:?}; passes {reports:#?}");
    }

    // an evicted image goes with its row's release
    let fy = db::load(&rig.h.pool(), y).await.unwrap().unwrap().frozen.unwrap();
    ::hermit::sandboxes::request(r.core(), y, hermit_api::sandbox::ReleaseReason::Requested, false, None)
        .await
        .unwrap();
    assert!(
        eventually(|| async { db::load(&rig.h.pool(), y).await.unwrap().unwrap().status == SandboxState::Gone }).await
    );
    let deleted = rig.ec2.deleted.lock().unwrap().clone();
    assert!(
        deleted.contains(&format!("frozen-images/{}", fy.object))
            && deleted.contains(&format!("frozen-images/{}.scratch", fy.object)),
        "{deleted:?}"
    );
}

/// A deployment that names no `fabric.freeze` keeps release: the routes answer 501, and a full host is no slot.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_fabric_without_freeze_never_freezes() {
    let rig = Rig::new("fabric_nofreeze", |_| {}, manual()).await;
    let (r, g) = rig.replica("hermit-a").await;
    assert!(!g.freezes());
    let a = one_host(&rig, &g, &r).await;
    rig.sql(&format!("update hosts set max_sandboxes = 1 where name = '{a}'"))
        .await;
    let (x, _) = rig.ready_on(&a, "198.18.0.20").await;
    let cid = db::load(&rig.h.pool(), x).await.unwrap().unwrap().conversation_id;
    let e = ::hermit::freezing::freeze(r.core(), cid, &until_in(60))
        .await
        .unwrap_err();
    assert_eq!(e.status().as_u16(), 501);
    let s = starting(&rig).await;
    assert_eq!(g.place(s, 2 * GIB).await.unwrap(), Place::NoSlot);
}

/// `fabric.aws.pruneImages` (Jarvis 4's fabric, Deyao 2026-11-20): the bucket's images no one uses go, with the EC2
/// reconcile; kept are the configured image, those of sandboxes not gone, those of sandboxes started in the last 7
/// days and those put there in the last day. Without the setting nothing ever goes (YYC AI).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn images_no_one_uses_go_from_the_bucket() {
    for prune in [true, false] {
        let rig = Rig::new(
            if prune { "fabric_prune" } else { "fabric_prune_off" },
            |v| {
                v["fabric"]["aws"]["imageBucket"] = json!("imgs");
                v["fabric"]["aws"]["pruneImages"] = json!(prune);
            },
            manual(),
        )
        .await;
        let (r, g) = rig.replica("hermit-a").await;
        let configured = rig.h.config.image_digest.trim_start_matches("sha256:").to_owned();
        let (live, recent, old, fresh) = ("1f".repeat(32), "2e".repeat(32), "3d".repeat(32), "4c".repeat(32));
        // a sandbox not gone on `live`, a gone one started 2 days ago on `recent`, one started 30 days ago on `old`
        for (status, image, age) in [
            ("ready", &live, "0 days"),
            ("gone", &recent, "2 days"),
            ("gone", &old, "30 days"),
        ] {
            rig.h
                .pool()
                .get()
                .await
                .unwrap()
                .execute(
                    &format!(
                        "insert into sandboxes (id, conversation_id, person, status, name, token_kid, image, cpu,
                           memory_bytes, start_deadline, expires_at, hard_expires_at, created_at)
                         values ($1, $2, $3, '{status}', $4, 1, $5, 1, $6, now(), now() + interval '1 hour',
                           now() + interval '2 hours', now() - interval '{age}')"
                    ),
                    &[
                        &Uuid::now_v7(),
                        &Uuid::now_v7(),
                        &STAFF,
                        &format!("sbx-{}", &image[..12]),
                        &format!("sha256:{image}"),
                        &i64::try_from(2 * GIB).unwrap(),
                    ],
                )
                .await
                .unwrap();
        }
        let key = |h: &str| format!("imgs/images/{h}.tar.zst");
        *rig.ec2.objects.lock().unwrap() = vec![
            key(&configured),
            key(&live),
            key(&recent),
            key(&old),
            key(&fresh),
            "imgs/frozen/x/abc".into(),
            "imgs/images/not-a-digest.tar.zst".into(),
        ];
        rig.ec2.fresh.lock().unwrap().push(key(&fresh));
        pass(&g, &r).await;
        let deleted = rig.ec2.deleted.lock().unwrap().clone();
        if prune {
            assert_eq!(
                deleted,
                vec![key(&old)],
                "only the image no one uses, put there long ago"
            );
        } else {
            assert!(deleted.is_empty(), "nothing goes without pruneImages: {deleted:?}");
        }
    }
}

/// `fabric.aws.spot`: demand cold-start launches always pick On-Demand for fast boot; once an On-Demand host holds
/// steady-state Ready sandboxes past `minAgeSeconds`, background Spot consolidation probes Spot and launches a Spot
/// replacement without falling back to On-Demand when Spot is dry.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn spot_launches_and_falls_back_to_on_demand() {
    let rig = Rig::new(
        "fabric_spot",
        |v| {
            v["fabric"]["aws"]["spot"] = json!(true);
            v["fabric"]["aws"]["spotProbeSeconds"] = json!(1);
            v["fabric"]["migration"]["minAgeSeconds"] = json!(0);
        },
        manual(),
    )
    .await;
    let (r, g) = rig.replica("hermit-a").await;
    pass(&g, &r).await;

    // 1. Demand launch always picks On-Demand for fast cold start
    demand(&rig, "spot1@example.org").await;
    pass(&g, &r).await;
    {
        let launched = rig.ec2.launched.lock().unwrap();
        assert_eq!(launched.len(), 1);
        assert!(!launched[0].3, "demand cold-start launch should pick On-Demand");
    }

    // 2. Activate the On-Demand host with a Ready sandbox; Spot dry -> probe fails quietly, no On-Demand fallback
    let host_a = rig.ec2.launched.lock().unwrap()[0].0.clone();
    let _ = rig.fleet.add(&host_a).await;
    pass(&g, &r).await;
    let _ = rig.ready_on(&host_a, "198.18.0.29").await;
    *rig.ec2.fail_spot.lock().unwrap() = Some("InsufficientInstanceCapacity".into());
    pass(&g, &r).await;
    {
        let launched = rig.ec2.launched.lock().unwrap();
        assert_eq!(launched.len(), 1, "dry Spot probe should not launch an extra On-Demand host");
    }

    // 3. Once Spot capacity returns (after spotProbeSeconds), background consolidation launches a Spot host
    *rig.ec2.fail_spot.lock().unwrap() = None;
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    pass(&g, &r).await;
    {
        let launched = rig.ec2.launched.lock().unwrap();
        assert_eq!(launched.len(), 2, "background consolidation should launch a Spot host");
        assert!(launched[1].3, "consolidation launch should request Spot");
    }
}

/// When sandboxd reports a Spot interruption notice (`spotInterrupted: true`), hermit retires the host,
/// immediately evacuates both running and paused-frozen sandboxes on that host to S3, and thaws the running
/// ones onto a healthy replacement host via `wake_due`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn spot_interruption_retires_host_and_evacuates_sandboxes_to_s3() {
    let rig = Rig::new(
        "fabric_spot_drain",
        |v| {
            v["fabric"]["aws"]["spot"] = json!(true);
            v["fabric"]["freeze"] = json!({"bucket": "frozen-images"});
            v["fabric"]["migration"]["minAgeSeconds"] = json!(315_360_000);
        },
        manual(),
    )
    .await;
    let (r, g) = rig.replica("hermit-a").await;
    let a = one_host(&rig, &g, &r).await;
    let (running_id, _) = rig.ready_on(&a, "198.18.0.30").await;
    let (frozen_id, _) = rig.ready_on(&a, "198.18.0.31").await;

    // Freeze one sandbox in place (still on host a) while the other stays running.
    ::hermit::freezing::freeze(r.core(), row(&rig, frozen_id).await.conversation_id, &until_in(3600))
        .await
        .unwrap();
    assert!(eventually(|| frozen_here(&rig, frozen_id)).await);

    // EC2 Spot 2-minute interruption notice arrives on host a.
    rig.fleet.sim(&a).set(|h| h.spot_interrupted = true);
    let rep = pass(&g, &r).await;
    assert!(
        rep.retired.contains(&a),
        "host should retire on spot interruption: {rep:?}"
    );
    let host_row = ::hermit::fabric::hosts::get(&rig.h.pool(), &a).await.unwrap().unwrap();
    assert_eq!(host_row.status, ::hermit::fabric::hosts::HostStatus::Retiring);
    assert_eq!(host_row.retire_by.as_deref(), Some("system"));
    assert!(host_row.info.as_ref().is_some_and(|i| i.spot_interrupted));

    // Both sandboxes are evacuated to S3 (host cleared).
    assert!(
        eventually(|| evicted(&rig, frozen_id)).await,
        "paused-frozen sandbox should be evicted to S3"
    );
    assert!(
        eventually(|| evicted(&rig, running_id)).await,
        "running sandbox should be paused and evicted to S3"
    );
    // The previously running sandbox has frozen_until due immediately so wake_due thaws it, while the paused-frozen
    // one keeps its future until.
    let rr = row(&rig, running_id).await;
    let fr = row(&rig, frozen_id).await;
    assert!(rr.frozen_until.is_some_and(|u| u <= time::OffsetDateTime::now_utc()));
    assert!(fr.frozen_until.is_some_and(|u| u > time::OffsetDateTime::now_utc()));
}

/// When a Spot interruption notice hits a host while a fresh sandbox is still `starting` (e.g. waiting in `supervisor`
/// phase), the start task tears down the partial sandbox on the dying Spot host and re-places it onto a healthy
/// replacement host instead of dying with `host_lost`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn spot_interruption_while_starting_relocates_sandbox_to_replacement_host() {
    let rig = Rig::new(
        "fabric_spot_starting",
        |v| {
            v["fabric"]["aws"]["spot"] = json!(true);
            v["fabric"]["freeze"] = json!({"bucket": "frozen-images"});
            v["fabric"]["migration"]["minAgeSeconds"] = json!(315_360_000);
        },
        manual(),
    )
    .await;
    let (r, g) = rig.replica("hermit-a").await;
    let a = one_host(&rig, &g, &r).await;

    // Insert a fresh sandbox mid-start (`phase = 'supervisor'`) on Spot host `a` with no supervisor answering yet.
    let id = Uuid::now_v7();
    let name = format!("sbx-{}", &id.simple().to_string()[..16]);
    let ip: IpAddr = "198.18.0.40".parse().unwrap();
    let image = rig.h.config.image_digest.clone();
    let spec = Spec {
        name: name.clone(),
        ip: ip.to_string(),
        image: image.trim_start_matches("sha256:").into(),
        image_ref: None,
        env: sandboxd_api::Env::default(),
        cpu: 1.0,
        memory: 2 * GIB,
        cpu_features: String::new(),
        workspace: None,
        pids: None,
        scratch_bytes: None,
        mounts: Vec::new(),
        workspace_local: false,
        drive: None,
    };
    rig.fleet.sim(&a).sandboxes.lock().unwrap().insert(
        name.clone(),
        OnHost {
            spec,
            state: HostState::Running,
            alive: Some(true),
            sending: false,
            scratch_used: Some(0),
            created_at: iso_now(),
        },
    );
    rig.h
        .pool()
        .get()
        .await
        .unwrap()
        .execute(
            "insert into sandboxes (id, conversation_id, person, status, phase, name, token_kid, host, ip, image, cpu,
               memory_bytes, start_deadline, expires_at, hard_expires_at, created_at)
             values ($1, $2, $3, 'starting', 'supervisor', $4, 1, $5, $6, $7, 1, $8, now() + interval '1 hour',
               now() + interval '8 hours', now() + interval '9 hours', now())",
            &[
                &id,
                &Uuid::now_v7(),
                &STAFF,
                &name,
                &a,
                &ip,
                &image,
                &i64::try_from(2 * GIB).unwrap(),
            ],
        )
        .await
        .unwrap();

    // Spot interruption retires host `a` and launches/activates replacement host `b`.
    rig.fleet.sim(&a).set(|h| h.spot_interrupted = true);
    let rep = pass(&g, &r).await;
    assert!(
        rep.retired.contains(&a),
        "host should retire on spot interruption: {rep:?}"
    );
    pass(&g, &r).await;
    let b = rig.aws(rig.ec2.launched() - 1);
    assert_ne!(a, b);
    assert_eq!(rig.host_status(&b).await, "active");

    // Start task observes `a` is Spot-interrupted, destroys the partial sandbox on `a`, and boots on `b`.
    let claim = ::hermit::tasks::take(r.core(), id, ::hermit::tasks::Kind::Start)
        .await
        .unwrap()
        .unwrap();
    ::hermit::tasks::run(r.core(), claim);
    assert!(
        eventually(|| async { row(&rig, id).await.status == SandboxState::Ready }).await,
        "starting sandbox should relocate and reach ready on replacement host"
    );
    assert_eq!(row(&rig, id).await.host.as_deref(), Some(b.as_str()));
    assert!(rig.fleet.sim(&a).sandboxes.lock().unwrap().is_empty());
}

/// When a rolling restart hands a `start` task to a new hermit pod after the old pod's `sandboxd` thaw already
/// restored the sandbox, `sandboxd` returns HTTP 409 `"sbx-... is already here"`. Hermit must verify the sandbox is
/// running on that host and adopt it to `ready` instead of failing with `sandboxd_409` and releasing it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn thaw_takeover_adopts_already_running_sandbox() {
    let rig = Rig::new(
        "fabric_thaw_takeover",
        |v| {
            v["fabric"]["freeze"] = json!({"bucket": "frozen-images"});
            v["fabric"]["migration"]["minAgeSeconds"] = json!(315_360_000);
        },
        manual(),
    )
    .await;
    let (r, g) = rig.replica("hermit-a").await;
    let a = one_host(&rig, &g, &r).await;

    let id = Uuid::now_v7();
    let name = format!("sbx-{}", &id.simple().to_string()[..16]);
    let ip: IpAddr = "198.18.0.45".parse().unwrap();
    let image = rig.h.config.image_digest.clone();
    let spec = Spec {
        name: name.clone(),
        ip: ip.to_string(),
        image: image.trim_start_matches("sha256:").into(),
        image_ref: None,
        env: sandboxd_api::Env::default(),
        cpu: 1.0,
        memory: 2 * GIB,
        cpu_features: String::new(),
        workspace: None,
        pids: None,
        scratch_bytes: None,
        mounts: Vec::new(),
        workspace_local: false,
        drive: None,
    };

    // Simulate Pod A having already finished `sandboxd` thaw (sandbox running + supervisor ready) before dying, while
    // the database row is still in `starting / creating` with `frozen` set.
    rig.fleet.sim(&a).sandboxes.lock().unwrap().insert(
        name.clone(),
        OnHost {
            spec: spec.clone(),
            state: HostState::Running,
            alive: Some(true),
            sending: false,
            scratch_used: Some(0),
            created_at: iso_now(),
        },
    );
    let fk = ::hermit::fabric::freezekey::FreezeKey::parse("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=").unwrap();
    let (_, sealed) = fk.fresh(id).unwrap();
    let frozen_json = json!({
        "object": format!("frozen/{id}.mem"),
        "key": sealed,
    });
    rig.h
        .pool()
        .get()
        .await
        .unwrap()
        .execute(
            "insert into sandboxes (id, conversation_id, person, status, phase, name, token_kid, host, ip, image, cpu,
               memory_bytes, frozen, start_deadline, expires_at, hard_expires_at, created_at)
             values ($1, $2, $3, 'starting', 'creating', $4, 1, $5, $6, $7, 1, $8, $9, now() + interval '1 hour',
               now() + interval '8 hours', now() + interval '9 hours', now())",
            &[
                &id,
                &Uuid::now_v7(),
                &STAFF,
                &name,
                &a,
                &ip,
                &image,
                &i64::try_from(2 * GIB).unwrap(),
                &frozen_json,
            ],
        )
        .await
        .unwrap();
    rig.fleet.supervisor_for(&spec).await;

    // Pod B takes over the `start` task, calls `client.thaw`, receives 409 `is already here`, adopts it, and reaches Ready.
    let claim = ::hermit::tasks::take(r.core(), id, ::hermit::tasks::Kind::Start)
        .await
        .unwrap()
        .unwrap();
    ::hermit::tasks::run(r.core(), claim);
    assert!(
        eventually(|| async { row(&rig, id).await.status == SandboxState::Ready }).await,
        "thaw takeover should adopt the already-running sandbox instead of releasing it: {:?}",
        row(&rig, id).await
    );
    let got = row(&rig, id).await;
    assert_eq!(got.host.as_deref(), Some(a.as_str()));
    assert!(got.frozen.is_none(), "frozen metadata should be cleared once adopted");
}

/// Priority 1C: frozen (Time Machine) sandboxes do not consume `max_active` slots, so starting a new sandbox with
/// frozen sandboxes in the pool claims a slot immediately without evicting a live `ready` sandbox, and thawing a
/// frozen sandbox re-claims a slot through `capacity()`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn frozen_sandboxes_do_not_consume_active_slots() {
    let rig = Rig::new(
        "fabric_frozen_slots",
        |v| {
            v["fabric"]["freeze"] = json!({"bucket": "frozen-images"});
            v["sandbox"]["maxActive"] = json!(2);
        },
        manual(),
    )
    .await;
    let (r, g) = rig.replica("hermit-a").await;
    let a = one_host(&rig, &g, &r).await;
    rig.sql(&format!("update hosts set max_sandboxes = 4 where name = '{a}'"))
        .await;

    // Two sandboxes freeze (e.g. Time Machine waits), releasing their active slots.
    let (f1, _) = rig.ready_on(&a, "198.18.0.60").await;
    let (f2, _) = rig.ready_on(&a, "198.18.0.61").await;
    rig.sql("update sandboxes set slot_claimed = true").await;
    ::hermit::freezing::freeze(r.core(), row(&rig, f1).await.conversation_id, &until_in(3600))
        .await
        .unwrap();
    ::hermit::freezing::freeze(r.core(), row(&rig, f2).await.conversation_id, &until_in(3600))
        .await
        .unwrap();
    assert!(eventually(|| frozen_here(&rig, f1)).await && eventually(|| frozen_here(&rig, f2)).await);
    assert!(
        !row(&rig, f1).await.slot_claimed,
        "frozen sandbox must release slot_claimed"
    );
    assert!(
        !row(&rig, f2).await.slot_claimed,
        "frozen sandbox must release slot_claimed"
    );
    // Simulate a legacy frozen row that still has slot_claimed = true: capacity() must still ignore frozen rows.
    rig.sql(&format!("update sandboxes set slot_claimed = true where id = '{f1}'"))
        .await;

    // One active `ready` sandbox sits alongside the two frozen ones; starting a second active sandbox must claim a
    // slot immediately (live=1 < max_active=2) without asking the ready sandbox to release.
    let (live_ready, _) = rig.ready_on(&a, "198.18.0.62").await;
    rig.sql(&format!(
        "update sandboxes set slot_claimed = true where id = '{live_ready}'"
    ))
    .await;
    let fresh_cid = Uuid::now_v7();
    let req = hermit_api::sandbox::PutSandboxRequest {
        person: STAFF.into(),
        project_id: None,
        image: None,
    };
    let started = match ::hermit::sandboxes::put(r.core(), fresh_cid, &req).await.unwrap() {
        hermit_api::sandbox::PutSandbox::Starting(s) | hermit_api::sandbox::PutSandbox::Ready(s) => s,
    };
    assert!(
        eventually(|| async { row(&rig, started.id).await.slot_claimed }).await,
        "new sandbox should claim an active slot immediately despite 2 frozen sandboxes: {:?}",
        row(&rig, started.id).await
    );
    assert_eq!(
        row(&rig, live_ready).await.status,
        SandboxState::Ready,
        "existing ready sandbox must not be evicted when frozen sandboxes are excluded from max_active"
    );
    assert!(
        row(&rig, live_ready).await.release_pending.is_none(),
        "existing ready sandbox must not have release_pending set"
    );
}
