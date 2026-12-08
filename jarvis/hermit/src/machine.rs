//! `aviary-gateway`: each aviary session machine's half of the sandbox gateway, on 127.0.0.1:3128 (the supervisor's
//! and Claude Code's `HTTP_PROXY`). The machine is in the session's own trust domain, so this half proves nothing
//! about identity: it moves the sandbox token into the central half's header and lets hermit-jarvis decide.
//!
//! - `http://magpie/…`, `http://hermit/…` (absolute form): to `<gateway URL>/magpie/…` / `/hermit/…` with the token
//!   and the Access service token.
//! - `http://model/…`: `GET /v1/aviary/models` from the deployment's settings; `POST /v1/messages[/count_tokens]` for
//!   OpenRouter models (`maker/model`) to OpenRouter's Messages API with `OPENROUTER_API` (store `openrouter`), the
//!   body as [`for_openrouter`] makes it; `POST /v1/embeddings` (the conversation search's vectors, which the
//!   supervisor makes) to OpenRouter's embeddings API with the same key, the body as it came. Antigravity models call
//!   Google directly outside `http://model/…`.
//! - `http://tools/…`: none in Jarvis 4 (404).
//! - anything else, and `CONNECT host:port`: the internet, directly (a session machine's egress is open).
//! - origin-form `POST /jarvis/deliver` (from harness-send on this machine): Jarvis's prompt into the conversation.
//! - origin-form `POST /jarvis/upload` (from harness-send): an image of that prompt, streamed to the central half.
//!
//! At start it boots the sandbox (`POST /jarvis/boot`, signed with the machine key by `jarvis-machine sign-request`),
//! writes the supervisor's boot environment to a file for the harness, and keeps reading the supervisor's `:7070`
//! health to tell hermit when it is ready.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::TryStreamExt as _;
use http_body_util::{BodyExt as _, Full, combinators::BoxBody};
use hyper::body::Incoming;
use hyper::header::{self, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::json;
use tokio::io::AsyncWriteExt as _;
use tokio::net::{TcpListener, TcpStream};

use crate::wire::{self, BootReply, BootRequest, HealthReport, TOKEN_HEADER};

type Body = BoxBody<Bytes, std::io::Error>;

/// The proxy's address.
pub const LISTEN: &str = "127.0.0.1:3128";
/// OpenRouter's API (its Messages API is `/v1/messages` under it).
pub const OPENROUTER: &str = "https://openrouter.ai/api";

/// What the gateway was started with.
#[derive(Clone, Debug)]
pub struct Config {
    /// `https://chat-gw.deyaochen.com`.
    pub gateway_url: String,
    pub access_id: String,
    pub access_secret: String,
    pub session: String,
    /// Where the supervisor's boot environment goes (mode 600).
    pub boot_file: PathBuf,
    pub image: String,
    pub env: BTreeMap<String, String>,
    /// Where an OpenRouter model's calls go: [`OPENROUTER`], or `AVIARY_OPENROUTER_URL` (the e2e's stand-in).
    pub openrouter_url: String,
    /// `OPENROUTER_API` (store `openrouter`); without it an OpenRouter model's call is refused.
    pub openrouter_key: Option<String>,
    /// Where direct Gemini API calls from Claude Code go: [`crate::anthropic_gemini::GEMINI_API_BASE`], or
    /// `AVIARY_GEMINI_URL` (tests).
    pub gemini_url: String,
    /// `GEMINI_API_KEY`; without it, Gemini calls under Claude Code return a graceful 503 error.
    pub gemini_api_key: Option<String>,
}

struct State {
    cfg: Config,
    boot: BootReply,
    /// The deployment's settings, as the boot reply gave them: the models route and each model's routing.
    settings: crate::settings::Settings,
    http: reqwest::Client,
    /// The supervisor's last health answer (for the harness's status shim).
    health: std::sync::Mutex<Option<HealthReport>>,
    /// The conversation's title as hermit last said it (for the shim: the session's card in the Jarvis 4 app).
    title: std::sync::Mutex<Option<String>>,
}

fn full(status: StatusCode, body: serde_json::Value) -> Response<Body> {
    let mut r = Response::new(
        Full::new(Bytes::from(body.to_string()))
            .map_err(|never| match never {})
            .boxed(),
    );
    *r.status_mut() = status;
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    r
}

fn refuse(status: StatusCode, code: &str, message: &str) -> Response<Body> {
    full(status, json!({"code": code, "message": message}))
}

fn http_client() -> anyhow::Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .tls_backend_preconfigured(aviary_core::http::tls_config())
        .connect_timeout(Duration::from_secs(10))
        .pool_idle_timeout(Duration::from_secs(90))
        .user_agent(concat!("aviary-gateway/", env!("CARGO_PKG_VERSION")))
        .build()?)
}

/// The machine's memory and CPUs, for the descriptor.
fn machine_size() -> (u64, u32) {
    let mem = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|m| {
            m.lines()
                .find(|l| l.starts_with("MemTotal:"))
                .and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok())
        })
        .map_or(4 << 30, |kb| kb * 1024);
    let cpus =
        std::thread::available_parallelism().map_or(2, |n| u32::try_from(n.get()).unwrap_or(2));
    (mem, cpus)
}

/// Signs `POST <path>` over `body` with the machine key: `jarvis-machine sign-request` prints the router's headers.
async fn sign(path: &str, body: &[u8]) -> anyhow::Result<BTreeMap<String, String>> {
    let mut child = tokio::process::Command::new("jarvis-machine")
        .args(["sign-request", "POST", path])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(body).await?;
    }
    let out = child.wait_with_output().await?;
    if !out.status.success() {
        anyhow::bail!("jarvis-machine sign-request exited {}", out.status);
    }
    Ok(serde_json::from_slice(&out.stdout)?)
}

/// Boots the sandbox, retrying until hermit answers (a machine is useless without it).
async fn boot(cfg: &Config, http: &reqwest::Client) -> BootReply {
    let (memory_bytes, cpus) = machine_size();
    let req = BootRequest {
        session: cfg.session.clone(),
        image: cfg.image.clone(),
        memory_bytes,
        cpus,
        env: cfg
            .env
            .iter()
            .filter(|(k, _)| wire::BOOT_ENV_NAMES.contains(&k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    };
    let body = serde_json::to_vec(&req).unwrap_or_default();
    let mut wait = Duration::from_secs(1);
    loop {
        let attempt = async {
            let headers = sign(wire::BOOT, &body).await?;
            let mut r = http
                .post(format!("{}{}", cfg.gateway_url, wire::BOOT))
                .header("CF-Access-Client-Id", &cfg.access_id)
                .header("CF-Access-Client-Secret", &cfg.access_secret)
                .header(header::CONTENT_TYPE, "application/json")
                .timeout(Duration::from_secs(60));
            for (k, v) in &headers {
                r = r.header(k.as_str(), v.as_str());
            }
            let r = r.body(body.clone()).send().await?;
            let status = r.status();
            if !status.is_success() {
                anyhow::bail!(
                    "boot answered {status}: {}",
                    r.text().await.unwrap_or_default()
                );
            }
            let reply = r.json::<BootReply>().await?;
            // the deployment's settings come with the boot: without them no model can be routed
            anyhow::ensure!(
                reply.settings.is_some(),
                "hermit-jarvis sent no settings (it predates them)"
            );
            Ok::<_, anyhow::Error>(reply)
        };
        match attempt.await {
            Ok(b) => return b,
            Err(e) => {
                tracing::warn!(error = %e, retry_in_s = wait.as_secs(), "boot failed");
                tokio::time::sleep(wait).await;
                wait = (wait * 2).min(Duration::from_secs(30));
            }
        }
    }
}

/// The supervisor's boot environment (DE0CH/aviary docs/CONTRACTS.md "Addressing"), as `KEY=VALUE` lines.
fn boot_env(b: &BootReply) -> String {
    let mut s = String::new();
    for (k, v) in gateway_api::credential::boot_env(&b.token, LISTEN) {
        s.push_str(k);
        s.push('=');
        s.push_str(&v);
        s.push('\n');
    }
    s.push_str(&format!(
        "AVIARY_SANDBOX_ID={}\nAVIARY_CONVERSATION_ID={}\n",
        b.sandbox_id, b.conversation_id
    ));
    s
}

/// The deployment's settings as the boot reply gives them, each model's level, harness, modalities and the search's
/// embedding model put back on them.
fn settings_of(b: &BootReply) -> crate::settings::Settings {
    let mut s = b
        .settings
        .clone()
        .unwrap_or_else(|| unreachable!("boot() returns only a reply with settings"))
        .with_reasoning(&b.reasoning)
        .with_harnesses(&b.harnesses)
        .with_modalities(&b.modalities);
    s.embedding.clone_from(&b.embedding);
    s
}

/// Runs the gateway for ever.
///
/// # Errors
/// The listener cannot be bound or the boot file written.
pub async fn run(cfg: Config) -> anyhow::Result<()> {
    let http = http_client()?;
    let listener = TcpListener::bind(LISTEN).await?;
    let b = boot(&cfg, &http).await;
    tracing::info!(sandbox = %b.sandbox_id, conversation = %b.conversation_id, "booted");
    write_private(&cfg.boot_file, boot_env(&b).as_bytes())?;
    let state = Arc::new(State {
        settings: settings_of(&b),
        cfg,
        boot: b,
        http,
        health: std::sync::Mutex::new(None),
        title: std::sync::Mutex::new(None),
    });
    tokio::spawn(health_loop(state.clone()));
    serve(listener, state).await
}

/// The proxy's accept loop.
async fn serve(listener: TcpListener, state: Arc<State>) -> anyhow::Result<()> {
    loop {
        let (stream, _) = match listener.accept().await {
            Ok(x) => x,
            Err(e) => {
                tracing::warn!(error = %e, "accept");
                continue;
            }
        };
        let state = state.clone();
        tokio::spawn(async move {
            let io = TokioIo::new(stream);
            let svc = hyper::service::service_fn(move |req| {
                let state = state.clone();
                async move { Ok::<_, Infallible>(handle(state, req).await) }
            });
            if let Err(e) = hyper::server::conn::http1::Builder::new()
                .preserve_header_case(true)
                .serve_connection(io, svc)
                .with_upgrades()
                .await
            {
                tracing::debug!(error = %e, "connection");
            }
        });
    }
}

fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let tmp = path.with_extension("tmp");
    {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        std::io::Write::write_all(&mut f, bytes)?;
    }
    std::fs::rename(tmp, path)
}

async fn handle(state: Arc<State>, req: Request<Incoming>) -> Response<Body> {
    if req.method() == Method::CONNECT {
        return connect(req);
    }
    let Some(host) = req.uri().authority().map(|a| a.as_str().to_owned()) else {
        // origin form: the gateway's own paths
        return own(&state, req).await;
    };
    let pq = req
        .uri()
        .path_and_query()
        .map_or("/", |p| p.as_str())
        .to_owned();
    match gateway_api::FixedName::from_host(&host) {
        Some(gateway_api::FixedName::Magpie) => to_central(&state, "magpie", &pq, req).await,
        Some(gateway_api::FixedName::Hermit) => to_central(&state, "hermit", &pq, req).await,
        Some(gateway_api::FixedName::Model) => model(&state, &pq, req).await,
        Some(gateway_api::FixedName::Tools) => {
            refuse(StatusCode::NOT_FOUND, "not_found", "no tools in Jarvis 4")
        }
        None => internet(&state, req).await,
    }
}

/// `CONNECT host:port`: a tunnel to the internet (never to a fixed name).
fn connect(req: Request<Incoming>) -> Response<Body> {
    let Some(target) = req.uri().authority().map(|a| a.as_str().to_owned()) else {
        return refuse(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "CONNECT needs host:port",
        );
    };
    let host = target.rsplit_once(':').map_or(target.as_str(), |(h, _)| h);
    if gateway_api::FixedName::ALL
        .iter()
        .any(|n| n.as_str().eq_ignore_ascii_case(host))
    {
        return refuse(
            StatusCode::FORBIDDEN,
            "not_allowed",
            "a fixed name is never tunnelled",
        );
    }
    tokio::spawn(async move {
        match hyper::upgrade::on(req).await {
            Ok(up) => match TcpStream::connect(&target).await {
                Ok(mut server) => {
                    let mut client = TokioIo::new(up);
                    let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
                }
                Err(e) => tracing::debug!(target = %target, error = %e, "connect"),
            },
            Err(e) => tracing::debug!(error = %e, "upgrade"),
        }
    });
    Response::new(
        http_body_util::Empty::new()
            .map_err(|never| match never {})
            .boxed(),
    )
}

fn hop(name: &str) -> bool {
    matches!(
        name,
        "connection"
            | "keep-alive"
            | "proxy-connection"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "host"
            | "content-length"
    )
}

fn stream_of(body: Incoming) -> reqwest::Body {
    reqwest::Body::wrap_stream(
        http_body_util::BodyDataStream::new(body).map_err(|e| std::io::Error::other(e.to_string())),
    )
}

fn body_of(req: Request<Incoming>) -> reqwest::Body {
    stream_of(req.into_body())
}

async fn relay(r: Result<reqwest::Response, reqwest::Error>) -> Response<Body> {
    let r = match r {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(error = %e, "upstream unreachable");
            return refuse(
                StatusCode::BAD_GATEWAY,
                "upstream_unreachable",
                "the upstream did not answer",
            );
        }
    };
    let mut out = Response::builder().status(r.status().as_u16());
    for (k, v) in r.headers() {
        if !hop(k.as_str()) {
            out = out.header(k, v);
        }
    }
    let stream = r
        .bytes_stream()
        .map_err(|e| std::io::Error::other(e.to_string()));
    out.body(http_body_util::StreamBody::new(stream.map_ok(hyper::body::Frame::data)).boxed())
        .unwrap_or_else(|_| {
            refuse(
                StatusCode::BAD_GATEWAY,
                "upstream_unreachable",
                "a bad upstream answer",
            )
        })
}

async fn to_central(state: &State, name: &str, pq: &str, req: Request<Incoming>) -> Response<Body> {
    let method = req.method().clone();
    let mut r = state
        .http
        .request(
            method.clone(),
            format!("{}/{name}{pq}", state.cfg.gateway_url),
        )
        .header("CF-Access-Client-Id", &state.cfg.access_id)
        .header("CF-Access-Client-Secret", &state.cfg.access_secret)
        .header(TOKEN_HEADER, &state.boot.token);
    for (k, v) in req.headers() {
        if !hop(k.as_str()) {
            r = r.header(k, v);
        }
    }
    if method != Method::GET && method != Method::HEAD {
        r = r.body(body_of(req));
    }
    relay(r.send().await).await
}

async fn model(state: &State, pq: &str, req: Request<Incoming>) -> Response<Body> {
    let method = req.method().clone();
    if !gateway_api::FixedName::Model.allows(method.as_str(), pq) {
        return refuse(StatusCode::FORBIDDEN, "not_allowed", "not a model path");
    }
    if method == Method::GET {
        // the menu as the chat has it, default included: the conversation's model is the chat's alone (magpie's
        // `pickedModel`, which starts as the session's model and reaches the supervisor in each `start_turn`)
        let m = state.settings.models_route();
        return full(StatusCode::OK, serde_json::to_value(m).unwrap_or_default());
    }
    let (parts, incoming) = req.into_parts();
    let Ok(body) = incoming
        .collect()
        .await
        .map(http_body_util::Collected::to_bytes)
    else {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", "no body");
    };
    let path = pq.split_once('?').map_or(pq, |(p, _)| p);
    if path == gateway_api::models::EMBEDDINGS {
        // the search's embedding model is OpenRouter's whatever its id looks like, and its body is no Messages body
        return openrouter_as_is(state, method, pq, &parts.headers, body).await;
    }
    if let Some(route) = gateway_api::models::parse_gemini_path(pq) {
        return gemini_openrouter(state, &route, &body).await;
    }
    if model_of(&body).is_some_and(|m| crate::settings::openrouter(&m)) {
        return openrouter(state, method, pq, &parts.headers, &body).await;
    }
    if model_of(&body).is_some_and(|m| crate::settings::is_gemini_api(&m)) {
        return gemini_anthropic(state, path, &body).await;
    }
    refuse(
        StatusCode::BAD_REQUEST,
        "unsupported_model",
        "only OpenRouter models (maker/model) and Gemini API models (gemini-*) are routed through aviary-gateway",
    )
}

/// Translates an Anthropic Messages API call from Claude Code (`POST /v1/messages` or `/v1/messages/count_tokens`)
/// for a Gemini model (`gemini-4-neon@claude`).
///
/// In production (`gemini_api_key` absent on the sandbox), forwards to `hermit-jarvis` (`POST /gemini{path}`),
/// which holds `HERMIT_GEMINI_KEY` centrally and enforces the real-time Postgres USD budget cap. When a local
/// `gemini_api_key` is explicitly configured (tests/overrides), translates directly.
async fn gemini_anthropic(state: &State, path: &str, body: &Bytes) -> Response<Body> {
    let Some(key) = state.cfg.gemini_api_key.as_deref() else {
        let url = format!("{}/gemini{path}", state.cfg.gateway_url);
        let resp = match state
            .http
            .post(url)
            .header(TOKEN_HEADER, &state.boot.token)
            .header("CF-Access-Client-Id", &state.cfg.access_id)
            .header("CF-Access-Client-Secret", &state.cfg.access_secret)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.clone())
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(error = %e, "central gemini proxy unreachable");
                return full(
                    StatusCode::BAD_GATEWAY,
                    crate::anthropic_gemini::anthropic_error_json(
                        "api_error",
                        "hermit-jarvis Gemini proxy did not answer",
                    ),
                );
            }
        };
        let status =
            StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
        let content_type = resp
            .headers()
            .get(header::CONTENT_TYPE)
            .cloned()
            .unwrap_or_else(|| HeaderValue::from_static("application/json; charset=utf-8"));
        let stream = resp
            .bytes_stream()
            .map_ok(hyper::body::Frame::data)
            .map_err(|e| std::io::Error::other(e.to_string()));
        let mut r = Response::new(http_body_util::StreamBody::new(stream).boxed());
        *r.status_mut() = status;
        r.headers_mut().insert(header::CONTENT_TYPE, content_type);
        r.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        return r;
    };
    if path == gateway_api::models::COUNT_TOKENS {
        let (upstream_model, req_body) =
            match crate::anthropic_gemini::anthropic_count_tokens_to_gemini(body) {
                Ok(r) => r,
                Err(msg) => {
                    return full(
                        StatusCode::BAD_REQUEST,
                        crate::anthropic_gemini::anthropic_error_json(
                            "invalid_request_error",
                            &msg,
                        ),
                    );
                }
            };
        let url = format!(
            "{}/v1beta/models/{upstream_model}:countTokens",
            state.cfg.gemini_url
        );
        let resp = match state
            .http
            .post(url)
            .header("x-goog-api-key", key)
            .header(header::CONTENT_TYPE, "application/json")
            .body(req_body.to_string())
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(error = %e, "gemini API unreachable (count_tokens)");
                return full(
                    StatusCode::BAD_GATEWAY,
                    crate::anthropic_gemini::anthropic_error_json(
                        "api_error",
                        "the Gemini API did not answer",
                    ),
                );
            }
        };
        let status =
            StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
        let bytes = resp.bytes().await.unwrap_or_default();
        if !status.is_success() {
            return full(
                status,
                crate::anthropic_gemini::extract_gemini_error(status.as_u16(), &bytes),
            );
        }
        let total = serde_json::from_slice::<serde_json::Value>(&bytes)
            .ok()
            .and_then(|v| v.get("totalTokens").and_then(serde_json::Value::as_u64))
            .unwrap_or(0);
        return full(StatusCode::OK, json!({"input_tokens": total}));
    }

    let tr = match crate::anthropic_gemini::anthropic_to_gemini(body) {
        Ok(r) => r,
        Err(msg) => {
            return full(
                StatusCode::BAD_REQUEST,
                crate::anthropic_gemini::anthropic_error_json("invalid_request_error", &msg),
            );
        }
    };
    let url = if tr.stream {
        format!(
            "{}/v1beta/models/{}:streamGenerateContent?alt=sse",
            state.cfg.gemini_url, tr.upstream_model
        )
    } else {
        format!(
            "{}/v1beta/models/{}:generateContent",
            state.cfg.gemini_url, tr.upstream_model
        )
    };
    let resp = match state
        .http
        .post(url)
        .header("x-goog-api-key", key)
        .header(header::CONTENT_TYPE, "application/json")
        .body(tr.body.to_string())
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(error = %e, "gemini API unreachable");
            return full(
                StatusCode::BAD_GATEWAY,
                crate::anthropic_gemini::anthropic_error_json(
                    "api_error",
                    "the Gemini API did not answer",
                ),
            );
        }
    };
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    if !status.is_success() {
        let err_bytes = resp.bytes().await.unwrap_or_default();
        return full(
            status,
            crate::anthropic_gemini::extract_gemini_error(status.as_u16(), &err_bytes),
        );
    }
    let msg_id = format!("msg_{}", uuid::Uuid::new_v4().simple());
    if !tr.stream {
        let bytes = match resp.bytes().await {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!(error = %e, "gemini API body read failed");
                return full(
                    StatusCode::BAD_GATEWAY,
                    crate::anthropic_gemini::anthropic_error_json(
                        "api_error",
                        "the Gemini API closed early",
                    ),
                );
            }
        };
        let parsed: serde_json::Value = match serde_json::from_slice(&bytes) {
            Ok(v) => v,
            Err(e) => {
                return full(
                    StatusCode::BAD_GATEWAY,
                    crate::anthropic_gemini::anthropic_error_json(
                        "api_error",
                        &format!("invalid Gemini API response: {e}"),
                    ),
                );
            }
        };
        return full(
            StatusCode::OK,
            crate::anthropic_gemini::gemini_response_to_anthropic(
                &tr.request_model,
                &msg_id,
                &parsed,
            ),
        );
    }
    let upstream = resp.bytes_stream();
    let translated = futures_util::stream::unfold(
        (
            upstream,
            crate::anthropic_gemini::GeminiToAnthropicStream::new(tr.request_model, msg_id),
            false,
        ),
        |(mut upstream, mut translator, done)| async move {
            use futures_util::StreamExt as _;
            if done {
                return None;
            }
            loop {
                match upstream.next().await {
                    Some(Ok(chunk)) => {
                        let out = translator.push(&chunk);
                        if !out.is_empty() {
                            return Some((
                                Ok::<_, std::io::Error>(hyper::body::Frame::data(Bytes::from(out))),
                                (upstream, translator, false),
                            ));
                        }
                    }
                    Some(Err(e)) => {
                        tracing::warn!(error = %e, "gemini API stream read error");
                        let tail = translator.finish();
                        if !tail.is_empty() {
                            return Some((
                                Ok::<_, std::io::Error>(hyper::body::Frame::data(Bytes::from(
                                    tail,
                                ))),
                                (upstream, translator, true),
                            ));
                        }
                        return None;
                    }
                    None => {
                        let tail = translator.finish();
                        if !tail.is_empty() {
                            return Some((
                                Ok::<_, std::io::Error>(hyper::body::Frame::data(Bytes::from(
                                    tail,
                                ))),
                                (upstream, translator, true),
                            ));
                        }
                        return None;
                    }
                }
            }
        },
    );
    let mut r = Response::new(http_body_util::StreamBody::new(translated).boxed());
    *r.status_mut() = StatusCode::OK;
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    r
}

/// Translates a Gemini API call from `agy` (`GOOGLE_GEMINI_BASE_URL=http://model/v1/gemini/...`) to OpenRouter's
/// OpenAI Chat Completions endpoint, streaming translated Gemini SSE chunks back.
async fn gemini_openrouter(
    state: &State,
    route: &gateway_api::models::GeminiRoute,
    body: &Bytes,
) -> Response<Body> {
    let Some(key) = state.cfg.openrouter_key.as_deref() else {
        return refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
            "no OpenRouter key on this machine (OPENROUTER_API, store openrouter)",
        );
    };
    let (openai_body, stream) = match crate::gemini::to_openai_request(body, route, &state.settings)
    {
        Ok(pair) => pair,
        Err(msg) => return refuse(StatusCode::BAD_REQUEST, "bad_request", &msg),
    };
    let resp = match state
        .http
        .post(format!(
            "{}{}",
            state.cfg.openrouter_url,
            gateway_api::models::CHAT_COMPLETIONS
        ))
        .header(header::AUTHORIZATION, format!("Bearer {key}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(openai_body)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(error = %e, "openrouter unreachable (gemini bridge)");
            return refuse(
                StatusCode::BAD_GATEWAY,
                "upstream_unreachable",
                "the upstream did not answer",
            );
        }
    };
    let status = resp.status();
    if !status.is_success() {
        let bytes = resp.bytes().await.unwrap_or_default();
        return Response::builder()
            .status(status.as_u16())
            .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
            .body(Full::new(bytes).map_err(|never| match never {}).boxed())
            .unwrap_or_else(|_| {
                refuse(
                    StatusCode::BAD_GATEWAY,
                    "upstream_unreachable",
                    "a bad upstream error",
                )
            });
    }
    if !stream {
        let bytes = match resp.bytes().await {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!(error = %e, "openrouter body read failed");
                return refuse(
                    StatusCode::BAD_GATEWAY,
                    "upstream_unreachable",
                    "the upstream closed early",
                );
            }
        };
        return match crate::gemini::openai_response_to_gemini(&bytes) {
            Ok(out) => Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
                .body(
                    Full::new(Bytes::from(out))
                        .map_err(|never| match never {})
                        .boxed(),
                )
                .unwrap_or_else(|_| {
                    refuse(
                        StatusCode::BAD_GATEWAY,
                        "upstream_unreachable",
                        "failed to build Gemini response",
                    )
                }),
            Err(msg) => refuse(StatusCode::BAD_GATEWAY, "upstream_bad_response", &msg),
        };
    }
    let upstream = resp.bytes_stream();
    let translated = futures_util::stream::unfold(
        (upstream, crate::gemini::StreamTranslator::default(), false),
        |(mut upstream, mut tr, done)| async move {
            use futures_util::StreamExt as _;
            if done {
                return None;
            }
            loop {
                match upstream.next().await {
                    Some(Ok(chunk)) => {
                        let out = tr.push(&chunk);
                        if !out.is_empty() {
                            return Some((
                                Ok::<_, std::io::Error>(hyper::body::Frame::data(Bytes::from(out))),
                                (upstream, tr, false),
                            ));
                        }
                    }
                    Some(Err(e)) => {
                        return Some((
                            Err(std::io::Error::other(e.to_string())),
                            (upstream, tr, true),
                        ));
                    }
                    None => {
                        let tail = tr.finish();
                        if tail.is_empty() {
                            return None;
                        }
                        return Some((
                            Ok(hyper::body::Frame::data(Bytes::from(tail))),
                            (upstream, tr, true),
                        ));
                    }
                }
            }
        },
    );
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(http_body_util::StreamBody::new(translated).boxed())
        .unwrap_or_else(|_| {
            refuse(
                StatusCode::BAD_GATEWAY,
                "upstream_unreachable",
                "failed to build Gemini SSE stream",
            )
        })
}

/// A Messages body's `model`.
fn model_of(body: &[u8]) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct OnlyModel {
        model: Option<String>,
    }
    serde_json::from_slice::<OnlyModel>(body).ok()?.model
}

/// An OpenRouter model's call: to OpenRouter's Messages API with the machine's key. Nothing of the session's Claude
/// login goes there (the caller's credentials are dropped as on the Anthropic path).
async fn openrouter(
    state: &State,
    method: Method,
    pq: &str,
    headers: &hyper::HeaderMap,
    body: &Bytes,
) -> Response<Body> {
    let body = for_openrouter(body, &state.settings).map_or_else(|| body.clone(), Bytes::from);
    openrouter_as_is(state, method, pq, headers, body).await
}

/// A call to OpenRouter with the machine's key, the body as given.
async fn openrouter_as_is(
    state: &State,
    method: Method,
    pq: &str,
    headers: &hyper::HeaderMap,
    body: Bytes,
) -> Response<Body> {
    let Some(key) = state.cfg.openrouter_key.as_deref() else {
        return refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
            "no OpenRouter key on this machine (OPENROUTER_API, store openrouter)",
        );
    };
    let mut r = state
        .http
        .request(method, format!("{}{pq}", state.cfg.openrouter_url));
    for (k, v) in headers {
        let n = k.as_str();
        if hop(n) || n == "authorization" || n == "x-api-key" || n == "content-length" {
            continue;
        }
        r = r.header(k, v);
    }
    r = r
        .header(header::AUTHORIZATION, format!("Bearer {key}"))
        .body(body);
    relay(r.send().await).await
}

/// A Messages body as OpenRouter gets it, by the deployment's settings for its model: the model's hosts first
/// (`provider.order`), Claude Code's effort level as OpenRouter's `reasoning.effort` when it is one of the model's
/// levels, and no `thinking: {type: "disabled"}` for a model with no level `none` (its hosts refuse a call that
/// switches thinking off; it then thinks at its own level). A model the settings do not list goes as it came, minus
/// a switched-off thinking. `None` when the body is not a JSON object.
#[must_use]
pub fn for_openrouter(body: &[u8], settings: &crate::settings::Settings) -> Option<Vec<u8>> {
    let mut v: serde_json::Value = serde_json::from_slice(body).ok()?;
    let o = v.as_object_mut()?;
    let model = o
        .get("model")
        .and_then(|m| m.as_str())
        .unwrap_or_default()
        .to_owned();
    let upstream = crate::settings::upstream_model_id(&model);
    let listed = settings.model(&model).or_else(|| settings.model(upstream));
    if upstream != model {
        o.insert("model".to_owned(), json!(upstream));
    }
    let is_small = upstream == settings.small_model
        && !o.contains_key("tools")
        && !o.contains_key("thinking")
        && !o.contains_key("reasoning")
        && !o.contains_key("output_config");
    if let Some(hosts) = listed
        .and_then(|m| m.openrouter.as_ref())
        .map(|r| &r.providers)
        .filter(|hosts| !hosts.is_empty())
    {
        o.insert("provider".to_owned(), json!({"order": hosts}));
    }
    // Small-model side calls (such as conversation titles) on a reasoning model (e.g. DeepSeek V4.1 Flash)
    // would otherwise burn all max_tokens in thinking and emit no text.
    if is_small && listed.is_none_or(|m| m.thinking.iter().any(|l| l == "none")) {
        o.insert("thinking".to_owned(), json!({"type": "disabled"}));
    }
    let disabled = o
        .get("thinking")
        .and_then(|t| t.get("type"))
        .and_then(|t| t.as_str())
        == Some("disabled");
    if disabled && !is_small && listed.is_none_or(|m| !m.thinking.iter().any(|l| l == "none")) {
        o.remove("thinking");
    }
    let effort = o
        .get("output_config")
        .and_then(|c| c.get("effort"))
        .and_then(|e| e.as_str())
        .filter(|e| listed.is_none_or(|m| m.thinking.iter().any(|l| l == e)))
        .map(str::to_owned);
    if let Some(effort) = effort {
        o.insert("reasoning".to_owned(), json!({"effort": effort}));
    }
    crate::gemini::strip_anthropic_media(o, &model, listed);
    serde_json::to_vec(&v).ok()
}

async fn internet(state: &State, req: Request<Incoming>) -> Response<Body> {
    let method = req.method().clone();
    let url = req.uri().to_string();
    let mut r = state.http.request(method.clone(), url);
    for (k, v) in req.headers() {
        if !hop(k.as_str()) {
            r = r.header(k, v);
        }
    }
    if method != Method::GET && method != Method::HEAD {
        r = r.body(body_of(req));
    }
    relay(r.send().await).await
}

/// Origin-form requests to the gateway itself (only from this machine: it listens on 127.0.0.1).
async fn own(state: &State, req: Request<Incoming>) -> Response<Body> {
    match (req.method().clone(), req.uri().path()) {
        (Method::POST, wire::DELIVER) => {
            let body = match req.into_body().collect().await {
                Ok(b) => b.to_bytes(),
                Err(_) => return refuse(StatusCode::BAD_REQUEST, "bad_request", "no body"),
            };
            let r = state
                .http
                .post(format!("{}{}", state.cfg.gateway_url, wire::DELIVER))
                .header("CF-Access-Client-Id", &state.cfg.access_id)
                .header("CF-Access-Client-Secret", &state.cfg.access_secret)
                .header(TOKEN_HEADER, &state.boot.token)
                .header(header::CONTENT_TYPE, "application/json")
                .timeout(Duration::from_secs(30))
                .body(body)
                .send()
                .await;
            relay(r).await
        }
        (Method::POST, wire::UPLOAD) => {
            let mut r = state
                .http
                .post(format!("{}{}", state.cfg.gateway_url, wire::UPLOAD))
                .header("CF-Access-Client-Id", &state.cfg.access_id)
                .header("CF-Access-Client-Secret", &state.cfg.access_secret)
                .header(TOKEN_HEADER, &state.boot.token)
                .timeout(Duration::from_secs(300));
            for name in ["aviary-upload-name", "aviary-upload-kind", "content-type"] {
                if let Some(v) = req.headers().get(name) {
                    r = r.header(name, v);
                }
            }
            relay(r.body(body_of(req)).send().await).await
        }
        (Method::GET, "/jarvis/state") => {
            let h = state.health.lock().ok().and_then(|h| h.clone());
            full(
                StatusCode::OK,
                json!({
                    "sandboxId": state.boot.sandbox_id,
                    "conversationId": state.boot.conversation_id,
                    "ready": h.as_ref().is_some_and(|h| h.ok && h.ready),
                    "busy": h.as_ref().is_some_and(|h| h.busy),
                    // what the session is doing, in the words Jarvis 4's registry takes (the harness's shim)
                    "status": h.as_ref().map(|h| jarvis_status(&h.state, h.busy)),
                    "backgroundTasks": h.as_ref().map_or(0, |h| h.background_tasks),
                    "title": state.title.lock().ok().and_then(|t| t.clone()),
                }),
            )
        }
        _ => refuse(StatusCode::NOT_FOUND, "not_found", "no such path"),
    }
}

/// The session's status as Jarvis 4's registry names it (router/registry.go), from the supervisor's run state. The
/// supervisor's `busy` is true while background tasks outlive a turn (`held`), which Jarvis showed as working: no
/// "idle with background jobs" on the card and no idle watchdog (Deyao, 2026-11-13). `held` is `shell` (the registry's
/// idle with at least one background task), `asking` is `waiting` (on Deyao's answer); a state this build does not
/// know goes by `busy`.
#[must_use]
pub fn jarvis_status(state: &str, busy: bool) -> &'static str {
    match state {
        "held" => "shell",
        "asking" => "waiting",
        "idle" => "idle",
        "starting" | "running" | "stopping" => "busy",
        _ if busy => "busy",
        _ => "idle",
    }
}

/// Reads the supervisor's health every 2 s (it is local and cheap: the status shim's busy/idle comes from it) and tells
/// hermit while it starts, then every 15 s.
async fn health_loop(state: Arc<State>) {
    let url = format!(
        "http://127.0.0.1:{}{}",
        supervisor_api::CONTROL_PORT,
        supervisor_api::routes::HEALTH
    );
    let protocol = format!(
        "{}={}",
        supervisor_api::CONTROL.0,
        supervisor_api::CONTROL.1
    );
    let mut ready = false;
    let mut last_told = tokio::time::Instant::now();
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let h = state
            .http
            .get(&url)
            .bearer_auth(&state.boot.control_token)
            .header("aviary-protocol", &protocol)
            .timeout(Duration::from_secs(3))
            .send()
            .await;
        let Ok(h) = h else { continue };
        let Ok(h) = h.json::<HealthReport>().await else {
            continue;
        };
        if let Ok(mut slot) = state.health.lock() {
            *slot = Some(h.clone());
        }
        if ready && h.ready && last_told.elapsed() < Duration::from_secs(15) {
            continue;
        }
        last_told = tokio::time::Instant::now();
        let r = state
            .http
            .post(format!("{}{}", state.cfg.gateway_url, wire::HEALTH))
            .header("CF-Access-Client-Id", &state.cfg.access_id)
            .header("CF-Access-Client-Secret", &state.cfg.access_secret)
            .header(TOKEN_HEADER, &state.boot.token)
            .timeout(Duration::from_secs(10))
            .json(&h)
            .send()
            .await;
        match r {
            Ok(r) if r.status().is_success() => {
                ready = h.ready;
                // a title hermit names stays until it names another (an answer without one changes nothing)
                if let Ok(reply) = r.json::<wire::HealthReply>().await
                    && let Some(t) = reply.title
                    && let Ok(mut slot) = state.title.lock()
                {
                    *slot = Some(t);
                }
            }
            Ok(r) => tracing::warn!(status = %r.status(), "health report refused"),
            Err(e) => tracing::warn!(error = %e, "health report failed"),
        }
    }
}

/// The address the gateway listens on.
///
/// # Panics
/// Never: [`LISTEN`] is a constant address.
#[must_use]
pub fn listen_addr() -> SocketAddr {
    LISTEN
        .parse()
        .unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], 3128)))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// The deployment's settings as the tests' boot reply gives them (tests/settings.json).
    fn settings() -> crate::settings::Settings {
        crate::settings::Settings::parse(include_str!("../tests/settings.json")).unwrap()
    }

    /// Background tasks after a turn are idle with background jobs, an open question is waiting, never "working".
    #[test]
    fn the_supervisors_state_is_the_sessions_status() {
        assert_eq!(jarvis_status("running", true), "busy");
        assert_eq!(jarvis_status("starting", true), "busy");
        assert_eq!(jarvis_status("held", true), "shell");
        assert_eq!(jarvis_status("asking", false), "waiting");
        assert_eq!(jarvis_status("idle", false), "idle");
        // a supervisor that names no state, or one this build does not know: by its busy flag
        assert_eq!(jarvis_status("", true), "busy");
        assert_eq!(jarvis_status("", false), "idle");
        assert_eq!(jarvis_status("migrating", true), "busy");
        // HealthReport defaults backgroundTasks to 0 for older supervisors and preserves non-zero counts
        let old: HealthReport = serde_json::from_value(json!({
            "ok": true, "ready": true, "protocol": 1, "version": "v1", "bootId": "b", "busy": false, "state": "idle"
        }))
        .unwrap();
        assert_eq!(old.background_tasks, 0);
        let held: HealthReport = serde_json::from_value(json!({
            "ok": true, "ready": true, "protocol": 1, "version": "v1", "bootId": "b", "busy": true, "state": "held", "backgroundTasks": 2
        }))
        .unwrap();
        assert_eq!(held.background_tasks, 2);
    }

    #[test]
    fn a_call_is_openrouters_by_its_model() {
        let of =
            |m: &str| model_of(&serde_json::to_vec(&json!({"model": m, "messages": []})).unwrap());
        assert!(crate::settings::openrouter(&of("z-ai/glm-5.3").unwrap()));
        assert!(crate::settings::openrouter(
            &of("deepseek/deepseek-v4.1-flash-1017").unwrap()
        ));
        assert!(!crate::settings::openrouter(&of("gemini-4-neon").unwrap()));
        assert_eq!(model_of(b"{}"), None);
        assert_eq!(model_of(b"not json"), None);
    }

    #[test]
    fn an_openrouter_body_names_the_hosts_and_the_effort_and_never_switches_thinking_off() {
        let to = |b: serde_json::Value| -> serde_json::Value {
            serde_json::from_slice(
                &for_openrouter(&serde_json::to_vec(&b).unwrap(), &settings()).unwrap(),
            )
            .unwrap()
        };
        // a turn at an effort level: the hosts in order, the level as OpenRouter's, the rest as it came
        let turn = json!({"model": "z-ai/glm-5.3", "max_tokens": 64, "thinking": {"type": "adaptive"},
            "output_config": {"effort": "xhigh"}, "messages": [{"role": "user", "content": "hi"}]});
        let out = to(turn.clone());
        assert_eq!(out["provider"], json!({"order": ["z-ai/fp8"]}));
        assert_eq!(out["reasoning"], json!({"effort": "xhigh"}));
        assert_eq!(out["thinking"], turn["thinking"]);
        assert_eq!(out["messages"], turn["messages"]);
        assert_eq!(out["model"], "z-ai/glm-5.3");
        // thinking switched off (the hosts answer that 400): the member goes, no level is named
        let off =
            to(json!({"model": "z-ai/glm-5.3", "thinking": {"type": "disabled"}, "messages": []}));
        assert_eq!(off.get("thinking"), None);
        assert_eq!(off.get("reasoning"), None);
        // a model with no hosts named gets no `provider`
        assert_eq!(
            to(json!({"model": "other/model", "messages": []})).get("provider"),
            None
        );
        // a level the model does not have is not passed on
        let odd = to(
            json!({"model": "z-ai/glm-5.3", "output_config": {"effort": "none"}, "messages": []}),
        );
        assert_eq!(odd.get("reasoning"), None);
        assert_eq!(for_openrouter(b"not json", &settings()), None);
        assert_eq!(for_openrouter(b"[1]", &settings()), None);
        // The deployment's smallModel on OpenRouter (e.g. DeepSeek V4.1 Flash for titles) disables thinking on
        // tool-less side calls even when the same model is also offered in `models`, while main turns keep their
        // effort and provider pin.
        let deploy =
            crate::settings::Settings::parse(include_str!("../../deploy/settings.json")).unwrap();
        let title_req = json!({
            "model": deploy.small_model,
            "max_tokens": 100,
            "messages": [{"role": "user", "content": "hi"}],
        });
        let title_out: serde_json::Value = serde_json::from_slice(
            &for_openrouter(&serde_json::to_vec(&title_req).unwrap(), &deploy).unwrap(),
        )
        .unwrap();
        assert_eq!(title_out["thinking"], json!({"type": "disabled"}));
        assert_eq!(title_out["provider"], json!({"order": ["deepseek"]}));

        let ds_turn = json!({
            "model": "deepseek/deepseek-v4.1-flash-1017",
            "max_tokens": 1024,
            "tools": [{"name": "Bash"}],
            "output_config": {"effort": "high"},
            "messages": [{"role": "user", "content": "hi"}],
        });
        let ds_out: serde_json::Value = serde_json::from_slice(
            &for_openrouter(&serde_json::to_vec(&ds_turn).unwrap(), &deploy).unwrap(),
        )
        .unwrap();
        assert_eq!(ds_out.get("thinking"), None);
        assert_eq!(ds_out["reasoning"], json!({"effort": "high"}));
        assert_eq!(ds_out["provider"], json!({"order": ["deepseek"]}));

        let ds_off = json!({
            "model": "deepseek/deepseek-v4.1-flash-1017",
            "thinking": {"type": "disabled"},
            "messages": [{"role": "user", "content": "hi"}],
        });
        let ds_off_out: serde_json::Value = serde_json::from_slice(
            &for_openrouter(&serde_json::to_vec(&ds_off).unwrap(), &deploy).unwrap(),
        )
        .unwrap();
        assert_eq!(ds_off_out["thinking"], json!({"type": "disabled"}));

        let glm_turn = json!({
            "model": "z-ai/glm-5.3",
            "output_config": {"effort": "high"},
            "messages": [{"role": "user", "content": "hi"}],
        });
        let glm_out: serde_json::Value = serde_json::from_slice(
            &for_openrouter(&serde_json::to_vec(&glm_turn).unwrap(), &deploy).unwrap(),
        )
        .unwrap();
        assert_eq!(glm_out["provider"], json!({"order": ["z-ai/fp8"]}));
        assert_eq!(glm_out["reasoning"], json!({"effort": "high"}));
    }

    /// What a stand-in upstream saw: (authorization, anthropic-beta, body).
    type Seen = Arc<std::sync::Mutex<Vec<(String, String, serde_json::Value)>>>;

    /// A stand-in upstream on a free port: records each `POST /v1/messages` and answers a small message.
    async fn upstream() -> (String, Seen) {
        let seen: Seen = Arc::default();
        let s = seen.clone();
        let app = axum::Router::new().route(
            "/v1/{*api}",
            axum::routing::post(move |h: axum::http::HeaderMap, b: Bytes| {
                let s = s.clone();
                async move {
                    let get = |n: &str| {
                        h.get(n)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_owned()
                    };
                    let parsed: serde_json::Value = serde_json::from_slice(&b).unwrap();
                    let is_stream = parsed.get("stream").and_then(|v| v.as_bool()) == Some(true);
                    s.lock().unwrap().push((
                        get("authorization"),
                        get("anthropic-beta"),
                        parsed,
                    ));
                    if is_stream {
                        let sse = concat!(
                            "data: {\"choices\":[{\"delta\":{\"reasoning\":\"plan\"}}]}\n\n",
                            "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
                            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"Path\\\":\\\"/a\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
                            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5,\"total_tokens\":15}}\n\n",
                            "data: [DONE]\n\n"
                        );
                        axum::response::IntoResponse::into_response((
                            [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                            sse,
                        ))
                    } else {
                        axum::response::IntoResponse::into_response(axum::Json(
                            json!({"type": "message", "content": [{"type": "text", "text": "ok"}]}),
                        ))
                    }
                }
            }),
        );
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await });
        (url, seen)
    }

    /// The gateway's proxy on a free port over a stand-in OpenRouter upstream, and a client that uses it as its proxy.
    async fn gateway(openrouter_key: Option<&str>) -> (reqwest::Client, Seen) {
        let (openrouter, seen_o) = upstream().await;
        let dir = std::env::temp_dir().join(format!("aviary-gw-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        // the boot reply as a machine reads it off the wire
        let boot: BootReply = serde_json::from_value(
            serde_json::to_value(BootReply {
                sandbox_id: uuid::Uuid::new_v4(),
                conversation_id: uuid::Uuid::new_v4(),
                token: "hst1.test".to_owned(),
                control_token: "hct_test".to_owned(),
                settings: Some(settings()),
                reasoning: settings().reasoning(),
                harnesses: settings().harnesses(),
                modalities: settings().modalities(),
                embedding: settings().embedding,
            })
            .unwrap(),
        )
        .unwrap();
        let state = Arc::new(State {
            cfg: Config {
                gateway_url: "http://127.0.0.1:1".to_owned(),
                access_id: String::new(),
                access_secret: String::new(),
                session: "s".to_owned(),
                boot_file: dir.join("boot.env"),
                image: String::new(),
                env: BTreeMap::new(),
                openrouter_url: openrouter,
                openrouter_key: openrouter_key.map(str::to_owned),
                gemini_url: crate::anthropic_gemini::GEMINI_API_BASE.to_owned(),
                gemini_api_key: None,
            },
            settings: settings_of(&boot),
            boot,
            http: http_client().unwrap(),
            health: std::sync::Mutex::new(None),
            title: std::sync::Mutex::new(None),
        });
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(serve(l, state));
        let client = reqwest::Client::builder()
            .tls_backend_preconfigured(aviary_core::http::tls_config())
            .proxy(reqwest::Proxy::http(proxy).unwrap())
            .build()
            .unwrap();
        (client, seen_o)
    }

    async fn call(client: &reqwest::Client, body: &serde_json::Value) -> reqwest::StatusCode {
        client
            .post("http://model/v1/messages")
            .header("user-agent", "claude-cli/2.1.0 (external, cli)")
            .header("x-api-key", "placeholder")
            .json(body)
            .send()
            .await
            .unwrap()
            .status()
    }

    /// The models route a machine's supervisor reads is the chat's menu, its default included.
    #[tokio::test]
    async fn the_models_route_is_the_chats_menu() {
        let (client, _) = gateway(None).await;
        let m: serde_json::Value = client
            .get("http://model/v1/aviary/models")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(m["default"], settings().models[0].id.as_str());
        assert_eq!(
            m["models"].as_array().unwrap().len(),
            settings().models.len()
        );
        // each model's own level, which the supervisor applies while nobody has picked one
        assert_eq!(m["models"][0]["reasoning"], "high");
        assert_eq!(m["models"][2]["reasoning"], "low");
    }

    /// OpenRouter models go to OpenRouter with the machine's key and rewritten body; non-OpenRouter models are refused.
    #[tokio::test]
    async fn openrouter_turns_go_to_openrouter_and_other_models_are_refused() {
        let (client, seen_o) = gateway(Some("or-key")).await;
        let glm = json!({"model": "z-ai/glm-5.3@claude", "max_tokens": 64, "thinking": {"type": "disabled"},
            "output_config": {"effort": "high"}, "messages": [{"role": "user", "content": "hi"}]});
        assert_eq!(call(&client, &glm).await, StatusCode::OK);
        // Gemini API model without local GEMINI_API_KEY proxies to central /gemini/v1/messages
        // (unreachable gateway_url 127.0.0.1:1 in this unit test -> 502).
        let gemini = json!({"model": "gemini-4-neon@claude", "max_tokens": 64,
            "messages": [{"role": "user", "content": "hi"}]});
        assert_eq!(call(&client, &gemini).await, StatusCode::BAD_GATEWAY);
        // Unknown non-OpenRouter, non-Gemini model is refused with 400
        let unknown = json!({"model": "claude-opus-5-5", "max_tokens": 64,
            "messages": [{"role": "user", "content": "hi"}]});
        assert_eq!(call(&client, &unknown).await, StatusCode::BAD_REQUEST);

        let o = seen_o.lock().unwrap().clone();
        assert_eq!(o.len(), 1);
        assert_eq!(o[0].0, "Bearer or-key");
        assert_eq!(o[0].2["model"], "z-ai/glm-5.3");
        assert_eq!(o[0].2["provider"], json!({"order": ["z-ai/fp8"]}));
        assert_eq!(o[0].2["reasoning"], json!({"effort": "high"}));
        assert_eq!(o[0].2.get("thinking"), None);
        assert_eq!(o[0].2["messages"], glm["messages"]);
    }

    /// The conversation search (Deyao, 2026-11-17): the models route names the embedding model, and the
    /// supervisor's embeddings call reaches OpenRouter with the machine's key and its body as it came.
    #[tokio::test]
    async fn an_embeddings_call_goes_to_openrouter_as_it_came() {
        let (client, seen_o) = gateway(Some("or-key")).await;
        let m: serde_json::Value = client
            .get("http://model/v1/aviary/models")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(m["embedding"]["id"], "qwen/qwen3-embedding-8b");
        let body = json!({"model": "qwen/qwen3-embedding-8b", "input": ["the shuttle bus"], "dimensions": 1024,
            "encoding_format": "float"});
        let status = client
            .post("http://model/v1/embeddings")
            .json(&body)
            .send()
            .await
            .unwrap()
            .status();
        assert_eq!(status, StatusCode::OK);
        let o = seen_o.lock().unwrap().clone();
        assert_eq!(o.len(), 1);
        assert_eq!(o[0].0, "Bearer or-key");
        assert_eq!(o[0].2, body);
        // no key: refused here
        let (client, seen_o) = gateway(None).await;
        let status = client
            .post("http://model/v1/embeddings")
            .json(&body)
            .send()
            .await
            .unwrap()
            .status();
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(seen_o.lock().unwrap().is_empty());
    }

    /// A machine without the store `openrouter`: the turn is refused here.
    #[tokio::test]
    async fn an_openrouter_turn_without_the_key_is_refused() {
        let (client, seen_o) = gateway(None).await;
        let glm = json!({"model": "z-ai/glm-5.3", "messages": []});
        assert_eq!(call(&client, &glm).await, StatusCode::SERVICE_UNAVAILABLE);
        assert!(seen_o.lock().unwrap().is_empty());
    }

    /// Dual-mode `agy`: `/v1/gemini/<effort>/<model>/v1beta/models/<g>:streamGenerateContent?alt=sse` translates
    /// Gemini requests to OpenRouter chat completions and streams Gemini SSE chunks back with skip thought signatures.
    #[tokio::test]
    async fn gemini_route_translates_streaming_openrouter_turns() {
        let (client, seen_o) = gateway(Some("or-key")).await;
        let body = json!({
            "contents": [{"role": "user", "parts": [{"text": "hello"}]}],
            "tools": [{"functionDeclarations": [{"name": "read_file", "description": "read", "parametersJsonSchema": {"type": "object", "properties": {}}}]}]
        });
        let resp = client
            .post("http://model/v1/gemini/high/deepseek/deepseek-v4.1-flash-1017/v1beta/models/gemini-4-neon:streamGenerateContent?alt=sse")
            .header("x-goog-api-key", "sandbox")
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let text = resp.text().await.unwrap();
        assert!(text.contains("\"thought\":true"), "{text}");
        assert!(text.contains("\"text\":\"hi\""), "{text}");
        assert!(text.contains("\"functionCall\""), "{text}");
        assert!(
            text.contains(crate::gemini::SKIP_THOUGHT_SIGNATURE_B64),
            "{text}"
        );
        let o = seen_o.lock().unwrap().clone();
        assert_eq!(o.len(), 1);
        assert_eq!(o[0].0, "Bearer or-key");
        assert_eq!(o[0].2["model"], "deepseek/deepseek-v4.1-flash-1017");
        assert_eq!(o[0].2["provider"], json!({"order": ["deepseek"]}));
        assert_eq!(o[0].2["reasoning"], json!({"effort": "high"}));
    }
}
