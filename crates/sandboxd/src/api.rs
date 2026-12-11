//! The API (same as the Node sandboxd; docs/HOST.md "sandboxd"):
//!
//!   GET    /v1/host                        host facts: capacity, CPU features, images, WireGuard key/peers, sandboxes
//!                                          (+ `memory`: sandboxd's own budget and use; new, additive)
//!   PUT    /v1/peers {peers}               wg0's peers, exactly these
//!   PUT    /v1/egress {targets}            hub: egress pod addresses behind the egress VIP
//!   POST   /v1/images {ref?, digest?}      make sure an image is unpacked here; returns its digest
//!   GET    /v1/sandboxes                   the sandboxes here
//!   POST   /v1/sandboxes {spec}            create and start one (idempotent for the same name and ip)
//!   DELETE /v1/sandboxes/{name}            remove it (a missing one is fine)
//!   POST   /v1/sandboxes/{name}/receive {spec}   migration target: prepare and listen; returns {port, address}
//!   GET    /v1/sandboxes/{name}/receive?wait=ms  migration target: the receive's result
//!   GET    /v1/sandboxes/{name}/spec       its spec
//!   GET    /v1/sandboxes/{name}/log?tail=bytes   text/plain: the console's last bytes (at most 64 KiB; also for 10
//!                                          min after the sandbox ended)
//!   POST   /v1/sandboxes/{name}/send {to, downtimeMs?, maxRounds?, maxDowntimeMs?}   migration source (scratch
//!                                          rounds, memory pre-copy, final scratch delta; returns {ms, scratch})
//!   POST   /v1/sandboxes/{name}/pause    suspended here, memory and processes kept (runsc pause; a resume goes on)
//!   POST   /v1/sandboxes/{name}/resume   its processes continue where the pause stopped them
//!   POST   /v1/sandboxes/{name}/freeze {object, region, accessKeyId, secretAccessKey, sessionToken, key}   its
//!                                          memory and scratch, sealed, to S3, then gone; returns {ms, memoryMs,
//!                                          scratchMs} (freeze.rs)
//!   POST   /v1/sandboxes/{name}/thaw {spec, frozen: {…the same}}   a frozen sandbox back, here; returns it listed
//!
//! Every handler writes its JSON answer into the worker's fixed `out` buffer.
use crate::config::{Peer, Spec, parse_peer};
use crate::fixed::{Buf, Str};
use crate::json::{self, Val, W};
use crate::net::{self, HostNet, MAX_PEERS, MAX_TARGETS};
use crate::sandboxes::{Sandboxes, Scratch};
use crate::server::{self, Conn, IoErr, ReadErr, Req, Stream, Tls, error_body, respond, respond_as};
use crate::util::{Error, Log, Res, in_cidr, read_small};
use crate::{alloc, err, images, storage};
use core::fmt::Write as _;
use rustls::ServerConfig;
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;

/// Facts read once at start.
pub struct Facts {
    pub cpu_features: Str<2048>,
    pub runsc: Str<200>,
    pub release: Str<100>,
    pub boot_id: Str<64>,
    pub started_at: Str<24>,
    pub budget: crate::budget::Budget,
    pub imds_addr: std::net::SocketAddr,
}

pub struct App {
    pub cfg: &'static crate::config::HostConfig,
    pub net: HostNet,
    pub sbx: Sandboxes,
    pub facts: Facts,
    pub tls: Arc<ServerConfig>,
    pub spot_interrupted: core::sync::atomic::AtomicBool,
    pub spot_rebalance: core::sync::atomic::AtomicBool,
}

/// One API worker's buffers (from the region).
pub struct Worker {
    pub head: &'static mut [u8],
    pub body: &'static mut [u8],
    pub out: &'static mut [u8],
    pub big: &'static mut [u8],
    pub small: &'static mut [u8],
}

pub fn set_sock_opts(s: &TcpStream) {
    let _ = s.set_nodelay(true);
    crate::sock::bound_buffers(s);
}

/// The worker loop: one connection at a time, each in catch_unwind (a bug answers nothing and closes that
/// connection; the process and the other workers go on).
pub fn api_worker(app: &'static App, l: &TcpListener, w: &mut Worker) -> ! {
    loop {
        let Ok((sock, _)) = l.accept() else {
            crate::util::sleep_ms(10);
            continue;
        };
        set_sock_opts(&sock);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| connection(app, sock, w)));
        if r.is_err() {
            Log::error("request handler panicked; connection closed").emit();
        }
        let (used, _) = alloc::current_usage();
        if used != 0 {
            Log::error("worker arena not empty after a connection").n("bytes", used as u64).emit();
        }
    }
}

fn connection(app: &App, sock: TcpStream, w: &mut Worker) {
    let _ = sock.set_read_timeout(Some(std::time::Duration::from_secs(10)));
    let _ = sock.set_write_timeout(Some(std::time::Duration::from_secs(10)));
    let deadline = crate::util::mono_ms() + 10_000;
    let mut tls = match Tls::accept(&app.tls, sock, deadline) {
        Ok(t) => t,
        Err(IoErr::Budget) => {
            Log::error("TLS handshake refused: connection memory budget").emit();
            return;
        }
        Err(IoErr::Closed) => return,
    };
    let controller = tls.peer_cn().is_some_and(|cn| cn.as_str() == server::CONTROLLER_CN);
    let mut conn = Conn { head: &mut *w.head, have: 0 };
    loop {
        let req = match conn.next(&mut tls, w.body) {
            Ok(r) => r,
            Err(ReadErr::Closed) => break,
            Err(ReadErr::Budget) => {
                Log::error("connection closed: memory budget").emit();
                break;
            }
            Err(ReadErr::Status(st, msg)) => {
                let _ = respond(&mut tls, st, error_body(w.out, msg), true);
                break;
            }
        };
        let close = req.close;
        let t0 = crate::util::mono_ms();
        let (status, len, text) = if controller {
            let mut sc = Scratch { big: &mut *w.big, small: &mut *w.small };
            handle(app, &req, w.out, &mut sc)
        } else {
            let b = error_body(w.out, "not the controller");
            (403, b.len(), false)
        };
        if status >= 500 {
            let msg = core::str::from_utf8(&w.out[..len]).unwrap_or("");
            Log::error("request")
                .s("method", req.method)
                .s("url", req.path)
                .n("status", u64::from(status))
                .j("body", msg.as_bytes())
                .n("ms", crate::util::mono_ms() - t0)
                .emit();
        }
        let ctype = if text { "text/plain; charset=utf-8" } else { "application/json" };
        if respond_as(&mut tls, status, ctype, &w.out[..len], close || !controller).is_err() || close || !controller {
            break;
        }
    }
    tls.close();
}

/// The longest console tail `GET …/log` answers (sandboxd-api `LOG_TAIL_MAX`; `out` holds it: budget::out_size).
pub const LOG_TAIL_MAX: usize = 64 << 10;

/// `GET /v1/sandboxes/{name}/log` on a host with sandboxes: the name, if this request is one.
fn log_request<'a>(app: &App, req: &Req<'a>) -> Option<&'a str> {
    let rest = req.path.strip_prefix("/v1/sandboxes/")?;
    let name = rest.strip_suffix("/log")?;
    (req.method == "GET" && !app.cfg.gateway && !name.contains('/')).then_some(name)
}

/// The `tail=` of a query: a whole number, at most [`LOG_TAIL_MAX`]; missing or not a number is [`LOG_TAIL_MAX`].
fn tail_of(query: &str) -> usize {
    query
        .split('&')
        .find_map(|kv| kv.strip_prefix("tail="))
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(LOG_TAIL_MAX)
        .min(LOG_TAIL_MAX)
}

/// `GET /v1/sandboxes/{name}/workspace/file` on a host with sandboxes: the name, if this request is one.
fn ws_file_get_request<'a>(app: &App, req: &Req<'a>) -> Option<&'a str> {
    let rest = req.path.strip_prefix("/v1/sandboxes/")?;
    let name = rest.strip_suffix("/workspace/file")?;
    (req.method == "GET" && !app.cfg.gateway && !name.contains('/')).then_some(name)
}

fn query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query.split('&').find_map(|kv| kv.strip_prefix(key).and_then(|rest| rest.strip_prefix('=')))
}

fn decode_query_path(query: &str) -> Str<512> {
    let raw = query_param(query, "path").unwrap_or("");
    let b = raw.as_bytes();
    let mut out = [0u8; 512];
    let mut len = 0usize;
    let mut i = 0usize;
    while i < b.len() && len < out.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(h) = core::str::from_utf8(&b[i + 1..i + 3])
            && let Ok(v) = u8::from_str_radix(h, 16)
        {
            out[len] = v;
            len += 1;
            i += 3;
            continue;
        }
        out[len] = b[i];
        len += 1;
        i += 1;
    }
    Str::lossy(core::str::from_utf8(&out[..len]).unwrap_or(""))
}

/// Runs one request; returns (status, length of the body in `out`, whether it is raw/text rather than JSON).
pub fn handle(app: &App, req: &Req, out: &mut [u8], sc: &mut Scratch) -> (u16, usize, bool) {
    if let Some(name) = log_request(app, req) {
        let r = if crate::config::valid_name(name) {
            app.sbx.log_tail(name, tail_of(req.query), out)
        } else {
            Err(Error::new(400, "bad sandbox name"))
        };
        return match r {
            Ok(n) => (200, n, true),
            Err(e) => (e.status, error_body(out, e.msg.as_str()).len(), false),
        };
    }
    if let Some(name) = ws_file_get_request(app, req) {
        let r = if crate::config::valid_name(name) {
            let rel = decode_query_path(req.query);
            let offset = query_param(req.query, "offset").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            let max_len = query_param(req.query, "len").and_then(|v| v.parse::<usize>().ok()).unwrap_or(out.len());
            crate::sandboxes::Sandboxes::workspace_file(name, rel.as_str(), offset, max_len, out)
        } else {
            Err(Error::new(400, "bad sandbox name"))
        };
        return match r {
            Ok(n) => (200, n, true),
            Err(e) => (e.status, error_body(out, e.msg.as_str()).len(), false),
        };
    }
    let (status, len) = handle_json(app, req, out, sc);
    (status, len, false)
}

fn handle_json(app: &App, req: &Req, out: &mut [u8], sc: &mut Scratch) -> (u16, usize) {
    let mut b = Buf::new(out);
    let r = route(app, req, &mut W::new(&mut b), sc);
    match r {
        Ok(status) if !b.full => (status, b.len),
        Ok(_) => {
            let n = error_body(out, "response too large").len();
            (500, n)
        }
        Err(e) => {
            let n = error_body(out, e.msg.as_str()).len();
            (e.status, n)
        }
    }
}

fn body_obj<'a>(req: &Req<'a>) -> Res<&'a [u8]> {
    if req.body.iter().all(u8::is_ascii_whitespace) {
        return Ok(b"{}");
    }
    match json::parse(req.body)? {
        Val::Obj(o) => Ok(o),
        _ => Ok(b"{}"),
    }
}

fn get_str<const N: usize>(o: &[u8], key: &str) -> Res<Option<Str<N>>> {
    let mut r = None;
    json::object::<Error>(o, |k, v| {
        if k.is(key) {
            let mut tmp = [0u8; 1024];
            r = match v {
                Val::Str(s) => Some(Str::lossy(s.decode(&mut tmp).ok_or_else(|| Error::new(400, "value too long"))?)),
                Val::Num(n) => {
                    let mut s = Str::new();
                    let _ = write!(s, "{n}");
                    Some(s)
                }
                Val::Null => None,
                Val::Bool(b) => Some(Str::lossy(if b { "true" } else { "false" })),
                _ => None,
            };
        }
        Ok(())
    })?;
    Ok(r)
}

fn get_num(o: &[u8], key: &str) -> Res<Option<f64>> {
    let mut r = None;
    json::object::<Error>(o, |k, v| {
        if k.is(key) {
            r = match v {
                Val::Num(n) => Some(n),
                Val::Str(s) => {
                    let mut tmp = [0u8; 64];
                    s.decode(&mut tmp).and_then(|t| t.trim().parse().ok())
                }
                _ => None,
            };
        }
        Ok(())
    })?;
    Ok(r)
}

fn clamp(v: Option<f64>, default: f64, lo: f64, hi: f64) -> f64 {
    let v = v.filter(|x| x.is_finite()).unwrap_or(default);
    v.max(lo).min(hi)
}

fn route(app: &App, req: &Req, w: &mut W, sc: &mut Scratch) -> Res<u16> {
    let m = req.method;
    let path = req.path;
    let mut parts: [&str; 6] = [""; 6];
    let mut np = 0;
    for p in path.split('/').filter(|p| !p.is_empty()) {
        if np == parts.len() {
            np += 1;
            break;
        }
        parts[np] = p;
        np += 1;
    }
    if m == "GET" && path == "/v1/host" {
        host(app, w, sc)?;
        return Ok(200);
    }
    if m == "PUT" && path == "/v1/peers" {
        let o = body_obj(req)?;
        let mut peers = [Peer::default(); MAX_PEERS];
        let n = parse_peers(o, &mut peers)?;
        net::set_peers(app.cfg, &peers[..n], sc.big)?;
        // the hub's peer set survives its process (a gateway pod's restart, a node reboot): restored at start
        if app.cfg.hub {
            net::save_peers(req.body);
        }
        w.obj().key("peers");
        write_peers(w, sc)?;
        w.end();
        return Ok(200);
    }
    if m == "PUT" && path == "/v1/egress" {
        if !app.cfg.hub {
            return Err(Error::new(400, "only the hub translates the egress address"));
        }
        let o = body_obj(req)?;
        let mut t = [Str::<16>::new(); MAX_TARGETS];
        let mut n = 0;
        json::object::<Error>(o, |k, v| {
            if let (true, Val::Arr(a)) = (k.is("targets"), v) {
                {
                    json::array::<Error>(a, |e| {
                        let mut tmp = [0u8; 64];
                        if let Some(s) = e.str().and_then(|s| s.decode(&mut tmp)) {
                            if n == MAX_TARGETS {
                                return Err(Error::new(400, "too many targets"));
                            }
                            t[n] = Str::lossy(s);
                            n += 1;
                        }
                        Ok(())
                    })?;
                }
            }
            Ok(())
        })?;
        app.net.set_egress_targets(app.cfg, &t[..n])?;
        let st = app.net.lock();
        w.obj().key("targets").arr();
        for x in &st.targets[..st.ntargets] {
            w.str(x.as_str());
        }
        w.end_arr().end();
        return Ok(200);
    }
    if m == "POST" && path == "/v1/images" {
        let o = body_obj(req)?;
        let digest: Option<Str<128>> = get_str(o, "digest")?.filter(|s: &Str<128>| !s.is_empty());
        let r: Option<Str<300>> = get_str(o, "ref")?.filter(|s: &Str<300>| !s.is_empty());
        let d = images::ensure_image(
            app.cfg,
            &app.sbx.pulls,
            digest.as_ref().map(super::fixed::Str::as_str),
            r.as_ref().map(super::fixed::Str::as_str),
        )?;
        w.obj().kstr("digest", d.as_str()).end();
        return Ok(200);
    }
    if np >= 2 && parts[0] == "v1" && parts[1] == "sandboxes" {
        if app.cfg.gateway {
            if np == 2 && m == "GET" {
                w.obj().key("sandboxes").arr().end_arr().end();
                return Ok(200);
            }
            return Err(Error::new(409, "a gateway runs no sandboxes"));
        }
        if np == 2 && m == "GET" {
            w.obj().key("sandboxes");
            app.sbx.write_list(w);
            w.end();
            return Ok(200);
        }
        if np == 2 && m == "POST" {
            let spec = Spec::parse(req.body, app.cfg.sandbox_cidr.as_str())?;
            app.sbx.create(&spec, sc, w)?;
            return Ok(200);
        }
        let name = parts[2];
        if np > 2 && !crate::config::valid_name(name) {
            return Err(Error::new(400, "bad sandbox name"));
        }
        if np == 3 && m == "DELETE" {
            app.sbx.delete(name)?;
            w.obj().kstr("deleted", name).end();
            return Ok(200);
        }
        if np == 4 && parts[3] == "spec" && m == "GET" {
            let e = app.sbx.get(name).ok_or_else(|| err!(404, "{name} is not here"))?;
            e.spec.write(w);
            return Ok(200);
        }
        if np == 4 && parts[3] == "receive" && m == "POST" {
            let spec = Spec::parse(req.body, app.cfg.sandbox_cidr.as_str())?;
            if spec.name.as_str() != name {
                return Err(Error::new(400, "name mismatch"));
            }
            let (port, address) = app.sbx.receive(&spec, sc)?;
            w.obj().ku64("port", u64::from(port)).kstr("address", address).end();
            return Ok(200);
        }
        if np == 4 && parts[3] == "receive" && m == "GET" {
            let wait = req
                .query
                .split('&')
                .find_map(|kv| kv.strip_prefix("wait="))
                .and_then(|v| v.parse::<f64>().ok())
                .filter(|x| x.is_finite())
                .unwrap_or(0.0);
            let wait = wait.clamp(0.0, 120_000.0) as u64;
            app.sbx.receive_result(name, wait, w);
            return Ok(200);
        }
        if np == 4 && parts[3] == "pause" && m == "POST" {
            app.sbx.pause(name, sc)?;
            app.sbx.write_one(w, name);
            return Ok(200);
        }
        if np == 4 && parts[3] == "resume" && m == "POST" {
            app.sbx.resume(name, sc)?;
            app.sbx.write_one(w, name);
            return Ok(200);
        }
        if np == 4 && parts[3] == "freeze" && m == "POST" {
            let t = crate::freeze::Transfer::parse(body_obj(req)?)?;
            let st = app.sbx.freeze(name, &t, sc)?;
            st.write(w);
            return Ok(200);
        }
        if np == 4 && parts[3] == "checkpoint" && m == "POST" {
            let t = crate::freeze::Transfer::parse(body_obj(req)?)?;
            let st = app.sbx.checkpoint(name, &t, sc)?;
            st.write(w);
            return Ok(200);
        }
        if np == 4 && parts[3] == "thaw" && m == "POST" {
            let (mut spec_obj, mut frozen_obj): (&[u8], &[u8]) = (b"", b"");
            json::object::<Error>(body_obj(req)?, |k, v| {
                if let Val::Obj(o) = v {
                    if k.is("spec") {
                        spec_obj = o;
                    } else if k.is("frozen") {
                        frozen_obj = o;
                    }
                }
                Ok(())
            })?;
            if spec_obj.is_empty() || frozen_obj.is_empty() {
                return Err(Error::new(400, "a thaw names its spec and where it was frozen (frozen)"));
            }
            let spec = Spec::parse_obj(spec_obj, app.cfg.sandbox_cidr.as_str(), true)?;
            if spec.name.as_str() != name {
                return Err(Error::new(400, "name mismatch"));
            }
            let t = crate::freeze::Transfer::parse(frozen_obj)?;
            app.sbx.thaw(&spec, &t, sc)?;
            app.sbx.write_one(w, name);
            return Ok(200);
        }
        if np == 4 && parts[3] == "send" && m == "POST" {
            let o = body_obj(req)?;
            let to: Str<64> = get_str(o, "to")?.unwrap_or_default();
            let (host, port) = to.as_str().split_once(':').unwrap_or((to.as_str(), ""));
            if host.is_empty()
                || !in_cidr(host, app.cfg.host_cidr.as_str())
                || port.is_empty()
                || !port.bytes().all(|c| c.is_ascii_digit())
            {
                return Err(Error::new(400, "to must be <overlay host address>:<port>"));
            }
            let downtime = clamp(get_num(o, "downtimeMs")?, 100.0, 10.0, 5000.0) as u64;
            let rounds = clamp(get_num(o, "maxRounds")?, 20.0, 1.0, 50.0) as u64;
            let max_downtime = clamp(get_num(o, "maxDowntimeMs")?, 0.0, 0.0, 60_000.0) as u64;
            let st = app.sbx.send(name, to.as_str(), downtime, rounds, max_downtime, sc)?;
            st.write(w);
            return Ok(200);
        }
        if np == 5 && parts[3] == "workspace" {
            if parts[4] == "restore" && m == "POST" {
                let t = crate::freeze::WorkspaceTransfer::parse(body_obj(req)?)?;
                let (restored, ms) = crate::sandboxes::Sandboxes::workspace_restore(name, &t, sc)?;
                w.obj().key("restored").bool(restored).ku64("ms", ms).end();
                return Ok(200);
            }
            if parts[4] == "sync" && m == "POST" {
                let t = crate::freeze::WorkspaceTransfer::parse(body_obj(req)?)?;
                let (entries, ms) = crate::sandboxes::Sandboxes::workspace_sync(name, &t)?;
                w.obj().ku64("entries", entries).ku64("ms", ms).end();
                return Ok(200);
            }
            if parts[4] == "entries" && m == "GET" {
                let rel = decode_query_path(req.query);
                crate::sandboxes::Sandboxes::workspace_entries(name, rel.as_str(), w)?;
                return Ok(200);
            }
            if parts[4] == "file" && m == "PUT" {
                let rel = decode_query_path(req.query);
                crate::sandboxes::Sandboxes::put_workspace_file(name, rel.as_str(), req.body)?;
                w.obj().key("ok").bool(true).end();
                return Ok(200);
            }
            if parts[4] == "file" && m == "DELETE" {
                let rel = decode_query_path(req.query);
                crate::sandboxes::Sandboxes::delete_workspace_file(name, rel.as_str())?;
                w.obj().key("ok").bool(true).end();
                return Ok(200);
            }
        }
    }
    Err(Error::new(404, "not found"))
}

/// `{"peers": [...]}` (PUT /v1/peers, and the hub's saved set) into `peers`; how many.
pub fn parse_peers(o: &[u8], peers: &mut [Peer; MAX_PEERS]) -> Res<usize> {
    let mut n = 0;
    let mut is_list = false;
    json::object::<Error>(o, |k, v| {
        if let (true, Val::Arr(a)) = (k.is("peers"), v) {
            is_list = true;
            json::array::<Error>(a, |e| {
                let Val::Obj(po) = e else {
                    return Err(Error::new(400, "peers must be a list of objects"));
                };
                if n == MAX_PEERS {
                    return Err(Error::new(400, "too many peers"));
                }
                peers[n] = parse_peer(po)?;
                n += 1;
                Ok(())
            })?;
        }
        Ok(())
    })?;
    if !is_list {
        return Err(Error::new(400, "peers must be a list"));
    }
    Ok(n)
}

fn write_peers(w: &mut W, sc: &mut Scratch) -> Res<()> {
    let dump = net::wg_dump(sc.small)?;
    w.arr();
    net::parse_dump(dump, |d| {
        w.obj().kstr("publicKey", d.key).kstr("endpoint", d.endpoint).key("allowedIps").arr();
        for a in d.allowed.split(',').filter(|s| !s.is_empty()) {
            w.str(a);
        }
        w.end_arr().ku64("latestHandshake", d.handshake).end();
    });
    w.end_arr();
    Ok(())
}

pub(crate) fn meminfo() -> (u64, u64) {
    let mut b = [0u8; 4096];
    let Ok(t) = crate::util::read_file("/proc/meminfo", &mut b) else {
        return (0, 0);
    };
    let t = core::str::from_utf8(t).unwrap_or("");
    let kb = |k: &str| -> u64 {
        t.lines()
            .find_map(|l| l.strip_prefix(k).and_then(|r| r.strip_prefix(':')))
            .and_then(|v| v.split_whitespace().next())
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0)
            * 1024
    };
    (kb("MemTotal"), kb("MemAvailable"))
}

/// This process's resident memory (VmRSS), bytes.
pub fn rss() -> u64 {
    let mut b = [0u8; 2048];
    let Ok(t) = crate::util::read_file("/proc/self/status", &mut b) else {
        return 0;
    };
    let t = core::str::from_utf8(t).unwrap_or("");
    t.lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .and_then(|v| v.split_whitespace().next())
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0)
        * 1024
}

fn host(app: &App, w: &mut W, sc: &mut Scratch) -> Res<()> {
    let cfg = app.cfg;
    let (total, avail) = meminfo();
    let (pk, public_if) = {
        let st = app.net.lock();
        (st.public_key, st.public_if)
    };
    w.obj()
        .kstr("name", cfg.name.as_str())
        .kstr("role", if cfg.hub { "hub" } else { "burst" })
        .key("gateway")
        .bool(cfg.gateway);
    w.kstr("wgAddress", cfg.wg_address.as_str())
        .kstr("wgPublicKey", pk.as_str())
        .ku64("wgPort", u64::from(cfg.wg_port));
    w.key("publicIpv6");
    match net::public_ipv6(public_if.as_str()) {
        Some(a) => w.str(a.as_str()),
        None => w.null(),
    };
    w.key("peers");
    write_peers(w, sc)?;
    {
        let st = app.net.lock();
        w.key("egressTargets").arr();
        for x in &st.targets[..st.ntargets] {
            w.str(x.as_str());
        }
        w.end_arr();
    }
    // a gateway offers no room for sandboxes
    w.ku64("memTotal", total)
        .ku64("memAvailable", avail)
        .ku64("reserveMemory", if cfg.gateway { total } else { cfg.reserve_memory });
    if !cfg.gateway
        && let Some((disk_total, disk_free)) = storage::scratch_disk_usage()
    {
        w.ku64("diskTotalBytes", disk_total).ku64("diskFreeBytes", disk_free);
    }
    // SAFETY: sysconf has no memory arguments.
    let cpus = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) }.max(1) as u64;
    w.ku64("cpus", cpus);
    let la = read_small::<128>("/proc/loadavg").unwrap_or_default();
    w.key("loadAvg").arr();
    for x in la.as_str().split_whitespace().take(3) {
        w.f64(x.parse().unwrap_or(0.0));
    }
    w.end_arr();
    let up = read_small::<128>("/proc/uptime").unwrap_or_default();
    let up: f64 = up.as_str().split_whitespace().next().and_then(|x| x.parse().ok()).unwrap_or(0.0);
    w.kf64("uptimeS", up.round());
    let f = &app.facts;
    w.kstr("cpuFeatures", f.cpu_features.as_str())
        .kstr("runsc", f.runsc.as_str())
        .kstr("gvisorRelease", f.release.as_str());
    w.key("images").arr();
    images::each_image(|d| {
        w.str(d);
    });
    w.end_arr();
    w.kstr("bootId", f.boot_id.as_str()).kstr("startedAt", f.started_at.as_str());
    // whether the JuiceFS mount is there (null on a host without one: the gateway): the scaler keeps a host that
    // lacks it out of placement (after a cold boot sbx-jfs needs sandboxd's WireGuard to reach the metadata store).
    // From mountinfo, never a stat of the FUSE root: a wedged juicefs must not stop this endpoint answering
    w.key("jfsMounted");
    if std::fs::metadata("/etc/sbx/juicefs.env").is_ok() {
        w.bool(storage::jfs_mount_listed());
    } else {
        w.null();
    }
    if app.spot_interrupted.load(core::sync::atomic::Ordering::Relaxed) {
        w.key("spotInterrupted").bool(true);
    }
    if app.spot_rebalance.load(core::sync::atomic::Ordering::Relaxed) {
        w.key("spotRebalance").bool(true);
    }
    w.key("sandboxes");
    app.sbx.write_list(w);
    // new: sandboxd's own memory (docs/MEMORY.md)
    let s = alloc::stats();
    w.key("sandboxd")
        .obj()
        .kstr("implementation", "rust")
        .kstr("version", env!("CARGO_PKG_VERSION"))
        .key("memory")
        .obj();
    w.ku64("budget", f.budget.total())
        .ku64("rss", rss())
        .ku64("bootArena", s.boot_size as u64)
        .ku64("bootUsed", s.boot_used as u64)
        .ku64("bootPeak", s.boot_peak as u64);
    w.ku64("tlsArenas", s.arenas as u64)
        .ku64("tlsArenaSize", s.arena_size as u64)
        .ku64("tlsUsed", s.arena_used as u64)
        .ku64("tlsPeak", s.arena_peak as u64);
    w.ku64("apiStack", crate::budget::API_STACK as u64)
        .ku64("apiStackPeak", crate::stack::peak(crate::stack::API) as u64);
    w.ku64("otherStack", crate::budget::OTHER_STACK as u64)
        .ku64("otherStackPeak", crate::stack::peak(crate::stack::OTHER) as u64);
    w.ku64("stray", s.stray as u64).ku64("overflow", s.overflow as u64).ku64("failed", s.failed as u64);
    w.end().key("limits").obj();
    let l = &cfg.limits;
    w.ku64("maxConnections", l.max_connections as u64)
        .ku64("maxSandboxes", l.max_sandboxes as u64)
        .ku64("maxMigrations", l.max_migrations as u64);
    w.end().end();
    w.end();
    Ok(())
}

// ---- the image server (role hub; plain HTTP on the overlay, overlay hosts only) ----------------------------------

pub fn image_worker(app: &'static App, l: &TcpListener, buf: &mut [u8], head: &mut [u8]) -> ! {
    loop {
        let Ok((mut sock, peer)) = l.accept() else {
            crate::util::sleep_ms(10);
            continue;
        };
        set_sock_opts(&sock);
        let mut ip: Str<48> = Str::new();
        let _ = write!(ip, "{}", peer.ip());
        let ip = ip.as_str().trim_start_matches("::ffff:");
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| serve_image(app, &mut sock, ip, buf, head)));
    }
}

fn serve_image(app: &App, sock: &mut TcpStream, from: &str, buf: &mut [u8], head: &mut [u8]) {
    let mut conn = Conn { head, have: 0 };
    let mut body = [0u8; 2048];
    let Ok(req) = conn.next(sock, &mut body) else { return };
    let empty = |s: &mut TcpStream, st: u16| {
        let mut h: Str<128> = Str::new();
        let _ = write!(h, "HTTP/1.1 {st} {}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n", server::reason(st));
        let _ = s.write_all_bytes(h.as_bytes());
    };
    if !in_cidr(from, app.cfg.host_cidr.as_str()) {
        return empty(sock, 403);
    }
    let digest =
        req.path.strip_prefix("/images/").and_then(|p| p.strip_suffix(".tar.zst")).filter(|d| images::valid_digest(d));
    let Some(d) = digest.filter(|d| req.method == "GET" && images::have_image(d)) else {
        return empty(sock, 404);
    };
    let dir = crate::path!("/var/lib/sbx/images/{d}");
    let Ok(c) = crate::proc::spawn(
        &["tar", "--zstd", "-C", dir.as_str(), "--exclude=./rootfs/.gvisor.filestore.*", "-cf", "-", "."],
        &[],
        crate::proc::Io::Null,
        crate::proc::Io::Pipe,
        crate::proc::Io::Null,
    ) else {
        return empty(sock, 500);
    };
    let _ = sock.set_write_timeout(Some(std::time::Duration::from_secs(60)));
    if sock.write_all_bytes(b"HTTP/1.1 200 OK\r\ncontent-type: application/zstd\r\nconnection: close\r\n\r\n").is_ok() {
        loop {
            // SAFETY: `buf` is writable for `buf.len()` bytes and `c.stdout` is the pipe this function opened.
            let n = unsafe { libc::read(c.stdout, buf.as_mut_ptr().cast(), buf.len()) };
            if n < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            if n <= 0 {
                break;
            }
            if sock.write_all_bytes(&buf[..n as usize]).is_err() {
                break;
            }
        }
    }
    crate::proc::kill(c.pid);
    // SAFETY: closes the pipe this function opened, once.
    unsafe { libc::close(c.stdout) };
    crate::proc::wait(c.pid, true);
}
