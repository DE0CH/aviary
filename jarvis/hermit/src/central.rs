//! hermit-jarvis's gateway listener: the central half of the sandbox gateway (DE0CH/aviary docs/CONTRACTS.md "The
//! sandbox gateway contract"), reached by each session machine's `aviary-gateway` at `chat-gw.deyaochen.com` through
//! Cloudflare Access (src/wire.rs). The machine's half is in the session's own trust domain, so everything that names
//! an identity happens here: the sandbox token is verified, liveness checked, the identity headers and pair bearers
//! added. Plus the machine's boot, health and Jarvis's deliveries.

use std::net::Ipv4Addr;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, post};
use futures_util::TryStreamExt as _;
use gateway_api::FixedName;
use hermit_api::sandbox::{ReleaseReason, SandboxPhase, SandboxState};
use hermit_api::token::Claims;
use magpie_api::ops::{HermitCreateRequest, HermitSendRequest};
use magpie_api::turns::{ImageRef, SendRequest};
use magpie_api::uploads::{UPLOAD_MAX_BYTES, UploadKind};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use time::OffsetDateTime;

use crate::app::{App, LIFETIME};
use crate::db::{self, SandboxRow, SessionRow};
use crate::jarvis::{HARNESS, VerifyRequest};
use crate::wire::{self, BootReply, BootRequest, DeliverRequest, HealthReport, TOKEN_HEADER};

/// The machine gateway's proxy address, which the descriptor's proxy variables name.
pub const MACHINE_PROXY: &str = "127.0.0.1:3128";

/// The router of the gateway listener.
pub fn router(app: App) -> Router {
    Router::new()
        .route(wire::BOOT, post(boot))
        .route(wire::HEALTH, post(health))
        .route(wire::DELIVER, post(deliver))
        .route(wire::UPLOAD, post(upload))
        .route("/magpie/{*rest}", any(forward_magpie))
        .route("/hermit/{*rest}", any(forward_hermit))
        .route("/gemini/{*rest}", post(forward_gemini))
        .with_state(app)
}

fn refuse(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        axum::Json(json!({"code": code, "message": message})),
    )
        .into_response()
}

fn unavailable(e: impl std::fmt::Display) -> Response {
    tracing::error!(error = %e, "gateway listener: internal error");
    refuse(
        StatusCode::SERVICE_UNAVAILABLE,
        "unavailable",
        "try again in a moment",
    )
}

fn hdr<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).and_then(|v| v.to_str().ok())
}

/// `POST /jarvis/boot`: a session machine's signed boot.
async fn boot(State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    let (Some(machine), Some(at), Some(sig)) = (
        hdr(&headers, "x-machine"),
        hdr(&headers, "x-time"),
        hdr(&headers, "x-sig"),
    ) else {
        return refuse(
            StatusCode::UNAUTHORIZED,
            "unauthenticated",
            "a boot is signed with the machine key",
        );
    };
    let Ok(req) = serde_json::from_slice::<BootRequest>(&body) else {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", "not a boot request");
    };
    let v = VerifyRequest {
        machine: machine.to_owned(),
        method: "POST".into(),
        path: wire::BOOT.into(),
        time: at.to_owned(),
        body_sha256: hex(&Sha256::digest(&body)),
        sig: sig.to_owned(),
    };
    let verified = match app.jarvis.verify(&v).await {
        Ok(Some(v)) => v,
        Ok(None) => {
            return refuse(
                StatusCode::FORBIDDEN,
                "not_allowed",
                "the router does not know this signature",
            );
        }
        Err(e) => return unavailable(e),
    };
    if verified.session != req.session || verified.harness != HARNESS {
        return refuse(
            StatusCode::FORBIDDEN,
            "not_allowed",
            "the signing machine is not this aviary session's",
        );
    }
    match do_boot(&app, machine, &req).await {
        Ok(reply) => (StatusCode::OK, axum::Json(reply)).into_response(),
        Err(e) => unavailable(e),
    }
}

/// The session's model as the chat's menu names it (`SESSION_MODEL` is `aviary/<model id>`); none when the menu does
/// not hold it (the conversation then starts on the menu's default).
fn session_model(
    settings: &crate::settings::Settings,
    env: &std::collections::BTreeMap<String, String>,
) -> Option<String> {
    let model = env.get("SESSION_MODEL")?;
    let id = model.strip_prefix("aviary/").unwrap_or(model);
    settings.model(id).map(|m| m.id.clone())
}

async fn do_boot(app: &App, machine: &str, req: &BootRequest) -> anyhow::Result<BootReply> {
    let menu = &app.settings;
    let session = match db::session(&app.pool, &req.session).await? {
        Some(s) => s,
        None => {
            // the session's conversation, made once (magpie's create is idempotent by the session id too)
            let model = session_model(menu, &req.env);
            let route = menu.models_route();
            let harness = route.harness_of(model.as_deref().unwrap_or(&route.default));
            let created = app
                .magpie
                .service(None)
                .hermit_create_conversation(&HermitCreateRequest {
                    person: app.owner.clone(),
                    idempotency_key: format!("session:{}", req.session),
                    message: SendRequest {
                        client_message_id: format!("session:{}:open", req.session),
                        text: String::new(),
                        images: vec![],
                        files: vec![],
                    },
                    // the model the session was made on in the Jarvis 4 app: the conversation starts on it, and
                    // from then on the chat's menu is the one place it is changed (Deyao, 2026-11-16)
                    model,
                    harness,
                    // the name the session was given on the New session page: the conversation's title, kept as a
                    // rename so the title model leaves it alone (Deyao, 2026-11-17)
                    title: req.env.get("SESSION_LABEL").cloned(),
                })
                .await
                .map_err(|e| anyhow::anyhow!("magpie refused the conversation: {e}"))?
                .into_inner();
            let s = SessionRow {
                session_id: req.session.clone(),
                conversation_id: created.conversation.id,
                person: app.owner.clone(),
            };
            db::put_session(&app.pool, &s).await?;
            db::session(&app.pool, &req.session)
                .await?
                .ok_or_else(|| anyhow::anyhow!("the session row vanished"))?
        }
    };
    // the same machine again (its gateway restarted) keeps its sandbox; a resume this hermit asked for is adopted;
    // anything else live is an earlier boot of the session, which the new one replaces
    let adopt = db::newest(&app.pool, session.conversation_id)
        .await?
        .filter(|r| {
            r.state != SandboxState::Gone
                && (r.machine.as_deref() == Some(machine)
                    || (r.state == SandboxState::Starting && r.machine.is_none()))
        });
    let row = match adopt {
        Some(r) => r,
        None => {
            db::start(
                &app.pool,
                &session,
                Some(machine),
                SandboxPhase::Supervisor,
                LIFETIME,
                ReleaseReason::HostLost,
            )
            .await?
        }
    };
    let claims = Claims {
        sandbox_id: row.id,
        conversation_id: row.conversation_id,
        source: Ipv4Addr::UNSPECIFIED,
        expires_at: u64::try_from(row.expires_at.unix_timestamp()).unwrap_or(0),
        person: row.person.clone(),
        project_id: None,
    };
    let token = app
        .keys
        .signing
        .sign(&claims)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let env: serde_json::Map<String, Value> = req
        .env
        .iter()
        .filter(|(k, _)| wire::BOOT_ENV_NAMES.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), Value::String(v.clone())))
        .collect();
    let mut boot = json!({
        "env": env,
        "memoryBytes": req.memory_bytes,
        "cpus": req.cpus,
        "proxy": gateway_api::credential::proxy_url(&token, MACHINE_PROXY),
    });
    // a machine on aviary's fabric (src/fabric.rs): the fabric hermit's control hashes for its sandbox go into the
    // descriptor beside this hermit's, so the session's one supervisor answers both
    if let (Some(f), Some(sandbox)) = (&app.fabric, crate::fabric::sandbox_of_machine(machine)) {
        let hashes = f.control_hashes(&app.http, sandbox).await?;
        boot["fabricControl"] = json!(hashes);
    }
    let image = req.image.clone();
    let machine = machine.to_owned();
    db::update(&app.pool, row.id, |r| {
        r.machine = Some(machine.clone());
        r.phase = Some(SandboxPhase::Supervisor);
        r.image = Some(image.clone());
        r.boot = boot.clone();
        true
    })
    .await?;
    Ok(BootReply {
        sandbox_id: row.id,
        conversation_id: row.conversation_id,
        token,
        control_token: app.keys.control_token(row.id),
        reasoning: menu.reasoning(),
        harnesses: menu.harnesses(),
        modalities: menu.modalities(),
        embedding: menu.embedding.clone(),
        settings: Some(menu.clone()),
    })
}

/// The caller's verified token and its live row (a refusal is the answer as it is sent).
#[allow(clippy::result_large_err)]
async fn sandbox_of(app: &App, headers: &HeaderMap) -> Result<(Claims, SandboxRow), Response> {
    let Some(token) = hdr(headers, TOKEN_HEADER) else {
        return Err(refuse(
            StatusCode::UNAUTHORIZED,
            "unauthenticated",
            "no sandbox token",
        ));
    };
    let now = u64::try_from(OffsetDateTime::now_utc().unix_timestamp()).unwrap_or(0);
    let Ok(claims) = app.keys.verify.verify(token, now) else {
        return Err(refuse(
            StatusCode::FORBIDDEN,
            "not_allowed",
            "the sandbox token does not verify",
        ));
    };
    let row = match db::sandbox(&app.pool, claims.sandbox_id).await {
        Ok(Some(r)) => r,
        Ok(None) => {
            return Err(refuse(
                StatusCode::FORBIDDEN,
                "not_allowed",
                "no such sandbox",
            ));
        }
        Err(e) => return Err(unavailable(e)),
    };
    if !crate::hermit::liveness(&row, &app.owner).live {
        return Err(refuse(
            StatusCode::FORBIDDEN,
            "not_allowed",
            "the sandbox has ended",
        ));
    }
    Ok((claims, row))
}

/// `POST /jarvis/health`: the supervisor is up and ready on the machine → the sandbox is `ready`.
async fn health(State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    let (_, row) = match sandbox_of(&app, &headers).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let Ok(h) = serde_json::from_slice::<HealthReport>(&body) else {
        return refuse(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "not a health report",
        );
    };
    let info = hermit_api::sandbox::SupervisorInfo {
        protocol: h.protocol,
        version: h.version.clone(),
        boot_id: h.boot_id.clone(),
    };
    let r = db::update(&app.pool, row.id, |r| {
        let mut changed = false;
        if r.state == SandboxState::Starting && h.ok && h.ready {
            r.state = SandboxState::Ready;
            r.phase = None;
            r.ready_at = Some(OffsetDateTime::now_utc());
            changed = true;
        }
        if h.ok && r.supervisor.as_ref() != Some(&info) {
            r.supervisor = Some(info.clone());
            changed = true;
        }
        changed
    })
    .await;
    match r {
        Ok(Some(r)) => {
            // the conversation's title for the session's card (a failure is no title this time: the next report asks
            // again)
            // and when its next schedule fires, for the router (a paused session with one keeps its runners)
            let conversation = app
                .magpie
                .service(None)
                .hermit_conversation(r.conversation_id)
                .await
                .ok();
            if let Some(c) = &conversation {
                app.report_chat_schedule(&r.session_id, c.next_schedule_at)
                    .await;
            }
            let title = conversation.and_then(|c| c.title);
            let reply = wire::HealthReply {
                state: r.state.as_str().to_owned(),
                title,
            };
            (StatusCode::OK, axum::Json(reply)).into_response()
        }
        Ok(None) => refuse(StatusCode::FORBIDDEN, "not_allowed", "no such sandbox"),
        Err(e) => unavailable(e),
    }
}

/// `POST /jarvis/deliver`: a prompt from Jarvis into the session's conversation, as its person. While a turn runs
/// it joins that turn (magpie's `joinRunning`: Claude Code takes it in after its next tool result), or, when the
/// delivery says `interrupt` (the memory and disk watchdog: the running tool call may be what fills the machine),
/// stops it and runs next (magpie's `interruptRunning`); a refusal magpie still makes (409 `turn_running`) goes back
/// as it is, and Jarvis delivers it again later.
async fn deliver(State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    let (_, row) = match sandbox_of(&app, &headers).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let Ok(d) = serde_json::from_slice::<DeliverRequest>(&body) else {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", "not a delivery");
    };
    let sent = app
        .magpie
        .service(None)
        .hermit_send_turn(
            row.conversation_id,
            &HermitSendRequest {
                person: row.person.clone(),
                message: SendRequest {
                    client_message_id: d.id,
                    text: d.text,
                    images: d
                        .images
                        .into_iter()
                        .map(|upload_id| ImageRef { upload_id })
                        .collect(),
                    files: vec![],
                },
                // Jarvis's message joins a turn that runs at its next tool result, as Deyao's own mid-reply
                // messages do; the memory and disk watchdog's interrupts it
                join_running: true,
                interrupt_running: d.interrupt,
            },
        )
        .await;
    match sent {
        Ok(a) => {
            let status = if a.is_new() {
                StatusCode::ACCEPTED
            } else {
                StatusCode::OK
            };
            (status, axum::Json(a.into_inner())).into_response()
        }
        Err(e) => match e.api() {
            Some(r) => {
                let status = StatusCode::from_u16(r.status).unwrap_or(StatusCode::BAD_GATEWAY);
                (
                    status,
                    axum::Json(json!({"code": r.code.as_str(), "message": r.message})),
                )
                    .into_response()
            }
            None => unavailable(e),
        },
    }
}

/// `POST /jarvis/upload`: an image of a delivery, streamed to magpie as an upload of the session's person (magpie's
/// `POST /v1/hermit/persons/{person}/uploads`, M13's headers and answer), so the delivery shows it as the turn's image
/// as Deyao's own uploads in the chat are.
async fn upload(State(app): State<App>, req: Request) -> Response {
    let (_, row) = match sandbox_of(&app, req.headers()).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let h = req.headers();
    let Some(name) = hdr(h, "aviary-upload-name")
        .map(magpie_api::routes::decode_percent)
        .filter(|n| !n.is_empty())
    else {
        return refuse(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "missing Aviary-Upload-Name",
        );
    };
    let Some(kind) = hdr(h, "aviary-upload-kind").and_then(UploadKind::parse) else {
        return refuse(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "Aviary-Upload-Kind must be file or image",
        );
    };
    let content_type = hdr(h, header::CONTENT_TYPE.as_str())
        .unwrap_or("application/octet-stream")
        .to_owned();
    let limit = usize::try_from(UPLOAD_MAX_BYTES).unwrap_or(usize::MAX);
    let stream =
        http_body_util::BodyDataStream::new(http_body_util::Limited::new(req.into_body(), limit))
            .map_err(|e| std::io::Error::other(e.to_string()));
    let up = app
        .magpie
        .service(None)
        .hermit_upload(
            &row.person,
            &name,
            kind,
            &content_type,
            reqwest::Body::wrap_stream(stream),
        )
        .await;
    match up {
        Ok(u) => (StatusCode::CREATED, axum::Json(u)).into_response(),
        Err(e) => match e.api() {
            Some(r) => {
                let status = StatusCode::from_u16(r.status).unwrap_or(StatusCode::BAD_GATEWAY);
                (
                    status,
                    axum::Json(json!({"code": r.code.as_str(), "message": r.message})),
                )
                    .into_response()
            }
            None => unavailable(e),
        },
    }
}

async fn forward_magpie(State(app): State<App>, req: Request) -> Response {
    forward(&app, FixedName::Magpie, req).await
}

async fn forward_hermit(State(app): State<App>, req: Request) -> Response {
    forward(&app, FixedName::Hermit, req).await
}

fn anthropic_json(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

/// `POST /gemini/v1/messages` and `/gemini/v1/messages/count_tokens`: central Gemini proxy for Claude Code
/// (`gemini-4-neon@claude`), keeping `HERMIT_GEMINI_KEY` off session sandboxes and enforcing the real-time
/// Postgres monthly USD hard cap before every upstream Google AI Studio request.
async fn forward_gemini(State(app): State<App>, req: Request) -> Response {
    let (claims, row) = match sandbox_of(&app, req.headers()).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let Some(key) = app.gemini_api_key.as_deref() else {
        return anthropic_json(
            StatusCode::SERVICE_UNAVAILABLE,
            crate::anthropic_gemini::anthropic_error_json(
                "unavailable",
                "HERMIT_GEMINI_KEY is not configured on hermit-jarvis",
            ),
        );
    };
    let path = req
        .uri()
        .path()
        .strip_prefix("/gemini")
        .unwrap_or("/")
        .to_owned();
    let Ok(body) = axum::body::to_bytes(req.into_body(), 32 << 20).await else {
        return anthropic_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            crate::anthropic_gemini::anthropic_error_json(
                "invalid_request_error",
                "request body too large",
            ),
        );
    };

    if path == gateway_api::models::COUNT_TOKENS {
        let (upstream_model, req_body) =
            match crate::anthropic_gemini::anthropic_count_tokens_to_gemini(&body) {
                Ok(r) => r,
                Err(msg) => {
                    return anthropic_json(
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
            app.gemini_url
        );
        let resp = match app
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
                tracing::warn!(error = %e, "gemini API unreachable (central count_tokens)");
                return anthropic_json(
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
            return anthropic_json(
                status,
                crate::anthropic_gemini::extract_gemini_error(status.as_u16(), &bytes),
            );
        }
        let total = serde_json::from_slice::<Value>(&bytes)
            .ok()
            .and_then(|v| v.get("totalTokens").and_then(Value::as_u64))
            .unwrap_or(0);
        return anthropic_json(StatusCode::OK, json!({"input_tokens": total}));
    }

    if path != gateway_api::models::MESSAGES {
        return anthropic_json(
            StatusCode::NOT_FOUND,
            crate::anthropic_gemini::anthropic_error_json(
                "not_found_error",
                "unknown Gemini proxy path",
            ),
        );
    }

    match crate::gemini_budget::check_budget(&app.pool, app.gemini_budget_usd).await {
        Ok(crate::gemini_budget::BudgetDecision::Allowed { .. }) => {}
        Ok(crate::gemini_budget::BudgetDecision::Exceeded {
            month,
            spent_usd,
            limit_usd,
        }) => {
            tracing::warn!(
                month,
                spent_usd,
                limit_usd,
                conversation = %row.conversation_id,
                "blocked Gemini API call: monthly budget cap reached"
            );
            return anthropic_json(
                StatusCode::TOO_MANY_REQUESTS,
                crate::anthropic_gemini::anthropic_error_json(
                    "rate_limit_error",
                    &format!(
                        "Gemini API monthly budget cap reached (USD {spent_usd:.2} / USD {limit_usd:.2} for {month}). Raise HERMIT_GEMINI_BUDGET_USD or wait for next month."
                    ),
                ),
            );
        }
        Err(e) => {
            tracing::error!(error = %e, "gemini budget check failed (failing closed)");
            return anthropic_json(
                StatusCode::SERVICE_UNAVAILABLE,
                crate::anthropic_gemini::anthropic_error_json(
                    "api_error",
                    "budget ledger unavailable; refusing upstream call to protect spend cap",
                ),
            );
        }
    }

    let tr = match crate::anthropic_gemini::anthropic_to_gemini(&body) {
        Ok(r) => r,
        Err(msg) => {
            return anthropic_json(
                StatusCode::BAD_REQUEST,
                crate::anthropic_gemini::anthropic_error_json("invalid_request_error", &msg),
            );
        }
    };
    let url = if tr.stream {
        format!(
            "{}/v1beta/models/{}:streamGenerateContent?alt=sse",
            app.gemini_url, tr.upstream_model
        )
    } else {
        format!(
            "{}/v1beta/models/{}:generateContent",
            app.gemini_url, tr.upstream_model
        )
    };
    let resp = match app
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
            tracing::warn!(error = %e, "gemini API unreachable (central)");
            return anthropic_json(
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
        return anthropic_json(
            status,
            crate::anthropic_gemini::extract_gemini_error(status.as_u16(), &err_bytes),
        );
    }

    let msg_id = format!("msg_{}", uuid::Uuid::new_v4().simple());
    let pool = app.pool.clone();
    let conv_id = row.conversation_id;
    let sbx_id = claims.sandbox_id;
    let model_name = tr.upstream_model.clone();
    let limit_usd = app.gemini_budget_usd;

    if !tr.stream {
        let Ok(bytes) = resp.bytes().await else {
            return anthropic_json(
                StatusCode::BAD_GATEWAY,
                crate::anthropic_gemini::anthropic_error_json(
                    "api_error",
                    "the Gemini API closed early",
                ),
            );
        };
        let Ok(parsed) = serde_json::from_slice::<Value>(&bytes) else {
            return anthropic_json(
                StatusCode::BAD_GATEWAY,
                crate::anthropic_gemini::anthropic_error_json(
                    "api_error",
                    "invalid Gemini API response",
                ),
            );
        };
        let u = crate::anthropic_gemini::extract_usage(&parsed);
        crate::gemini_budget::record_spend(
            &pool,
            conv_id,
            sbx_id,
            &model_name,
            u.uncached_input_tokens,
            u.cached_input_tokens,
            u.output_tokens,
            limit_usd,
        )
        .await;
        return anthropic_json(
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
            Some(pool),
            conv_id,
            sbx_id,
            model_name,
            limit_usd,
        ),
        |(mut upstream, mut translator, done, mut pool, conv_id, sbx_id, model_name, limit_usd)| async move {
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
                                Ok::<_, std::io::Error>(Bytes::from(out)),
                                (
                                    upstream, translator, false, pool, conv_id, sbx_id, model_name,
                                    limit_usd,
                                ),
                            ));
                        }
                    }
                    Some(Err(e)) => {
                        tracing::warn!(error = %e, "gemini API stream read error (central)");
                        let tail = translator.finish();
                        let u = translator.usage();
                        if let Some(p) = pool.take() {
                            let m = model_name.clone();
                            tokio::spawn(async move {
                                crate::gemini_budget::record_spend(
                                    &p,
                                    conv_id,
                                    sbx_id,
                                    &m,
                                    u.uncached_input_tokens,
                                    u.cached_input_tokens,
                                    u.output_tokens,
                                    limit_usd,
                                )
                                .await;
                            });
                        }
                        if !tail.is_empty() {
                            return Some((
                                Ok::<_, std::io::Error>(Bytes::from(tail)),
                                (
                                    upstream, translator, true, None, conv_id, sbx_id, model_name,
                                    limit_usd,
                                ),
                            ));
                        }
                        return None;
                    }
                    None => {
                        let tail = translator.finish();
                        let u = translator.usage();
                        if let Some(p) = pool.take() {
                            let m = model_name.clone();
                            tokio::spawn(async move {
                                crate::gemini_budget::record_spend(
                                    &p,
                                    conv_id,
                                    sbx_id,
                                    &m,
                                    u.uncached_input_tokens,
                                    u.cached_input_tokens,
                                    u.output_tokens,
                                    limit_usd,
                                )
                                .await;
                            });
                        }
                        if !tail.is_empty() {
                            return Some((
                                Ok::<_, std::io::Error>(Bytes::from(tail)),
                                (
                                    upstream, translator, true, None, conv_id, sbx_id, model_name,
                                    limit_usd,
                                ),
                            ));
                        }
                        return None;
                    }
                }
            }
        },
    );
    let mut r = Response::new(Body::from_stream(translated));
    *r.status_mut() = StatusCode::OK;
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    r
}

/// Hop-by-hop headers and what Cloudflare and the machine's half add: never forwarded either way.
fn dropped(name: &str) -> bool {
    matches!(
        name,
        "connection"
            | "keep-alive"
            | "proxy-connection"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "host"
            | "content-length"
            | TOKEN_HEADER
    ) || name.starts_with("cf-")
        || name.starts_with("x-forwarded-")
        || name == "cdn-loop"
        || name == "true-client-ip"
        || name == "x-real-ip"
}

async fn forward(app: &App, name: FixedName, req: Request) -> Response {
    let (claims, _) = match sandbox_of(app, req.headers()).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let prefix = format!("/{}", name.as_str());
    let pq = req
        .uri()
        .path_and_query()
        .map_or("/", |p| p.as_str())
        .strip_prefix(&prefix)
        .unwrap_or("/")
        .to_owned();
    let method = req.method().clone();
    if !name.allows(method.as_str(), &pq) {
        return refuse(
            StatusCode::FORBIDDEN,
            "not_allowed",
            "not a path a sandbox may use",
        );
    }
    let (base, bearer) = match name {
        FixedName::Magpie => (&app.magpie_url, &app.gateway_to_magpie),
        _ => (&app.hermit_url, &app.gateway_to_hermit),
    };
    let mut out = reqwest::header::HeaderMap::new();
    let mut request_id = None;
    for (k, v) in req.headers() {
        let n = k.as_str();
        if dropped(n) {
            continue;
        }
        if n == "aviary-request" {
            request_id = v
                .to_str()
                .ok()
                .filter(|s| gateway_api::headers::keep_request_id(s))
                .map(str::to_owned);
            continue;
        }
        if gateway_api::headers::is_stripped(n) {
            continue;
        }
        out.append(k.clone(), v.clone());
    }
    for (k, v) in gateway_api::headers::identity(&claims) {
        if let Ok(v) = HeaderValue::from_str(&v) {
            out.insert(k, v);
        }
    }
    let rid = request_id.unwrap_or_else(|| uuid::Uuid::now_v7().to_string());
    if let Ok(v) = HeaderValue::from_str(&rid) {
        out.insert(HeaderName::from_static("aviary-request"), v);
    }
    if let Ok(v) = HeaderValue::from_str(&format!("Bearer {bearer}")) {
        out.insert(header::AUTHORIZATION, v);
    }
    let limit = usize::try_from(name.body_limit()).unwrap_or(usize::MAX);
    let body = req.into_body();
    let stream = http_body_util::BodyDataStream::new(http_body_util::Limited::new(body, limit))
        .map_err(|e| std::io::Error::other(e.to_string()));
    let mut up = app
        .http
        .request(method.clone(), format!("{base}{pq}"))
        .headers(out);
    if method != Method::GET && method != Method::HEAD {
        up = up.body(reqwest::Body::wrap_stream(stream));
    }
    let r = match up.send().await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(name = name.as_str(), error = %e, "upstream unreachable");
            return refuse(
                StatusCode::BAD_GATEWAY,
                "upstream_unreachable",
                "the service did not answer",
            );
        }
    };
    let mut resp = Response::builder().status(r.status().as_u16());
    for (k, v) in r.headers() {
        if !dropped(k.as_str()) {
            resp = resp.header(k, v);
        }
    }
    resp.body(Body::from_stream(r.bytes_stream()))
        .unwrap_or_else(|_| {
            refuse(
                StatusCode::BAD_GATEWAY,
                "upstream_unreachable",
                "a bad upstream answer",
            )
        })
}

pub(crate) fn hex(b: &[u8]) -> String {
    use std::fmt::Write as _;
    b.iter()
        .fold(String::with_capacity(b.len() * 2), |mut s, x| {
            let _ = write!(s, "{x:02x}");
            s
        })
}

/// The outbound client of the gateway listener: no overall timeout (long-polls and streams), keep-alive.
///
/// # Errors
/// When the client cannot be built.
pub fn http() -> anyhow::Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .tls_backend_preconfigured(aviary_core::http::tls_config())
        .connect_timeout(Duration::from_secs(5))
        .pool_idle_timeout(Duration::from_secs(90))
        .user_agent(concat!("hermit-jarvis/", env!("CARGO_PKG_VERSION")))
        .build()?)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn deploy_session_model_resolves_antigravity_harness() {
        let deploy =
            crate::settings::Settings::parse(include_str!("../../deploy/settings.json")).unwrap();
        let env: std::collections::BTreeMap<String, String> = [(
            "SESSION_MODEL".to_owned(),
            "aviary/gemini-4-neon".to_owned(),
        )]
        .into_iter()
        .collect();
        let model = session_model(&deploy, &env);
        assert_eq!(model.as_deref(), Some("gemini-4-neon"));
        let route = deploy.models_route();
        assert_eq!(
            route.harness_of(model.as_deref().unwrap_or(&route.default)),
            magpie_api::Harness::Antigravity
        );
        // Even with no SESSION_MODEL, the default model's harness is Antigravity.
        let none = session_model(&deploy, &std::collections::BTreeMap::new());
        assert_eq!(none, None);
        assert_eq!(
            route.harness_of(none.as_deref().unwrap_or(&route.default)),
            magpie_api::Harness::Antigravity
        );
        // OpenRouter models in deploy settings also run on Antigravity (dual-mode agy).
        for (session_m, expected_id) in [
            (
                "aviary/deepseek/deepseek-v4.1-flash-1017",
                "deepseek/deepseek-v4.1-flash-1017",
            ),
            ("aviary/z-ai/glm-5.3", "z-ai/glm-5.3"),
            ("aviary/z-ai/glm-5.3-flash", "z-ai/glm-5.3-flash"),
        ] {
            let env: std::collections::BTreeMap<String, String> =
                [("SESSION_MODEL".to_owned(), session_m.to_owned())]
                    .into_iter()
                    .collect();
            let got = session_model(&deploy, &env);
            assert_eq!(got.as_deref(), Some(expected_id));
            assert_eq!(
                route.harness_of(got.as_deref().unwrap()),
                magpie_api::Harness::Antigravity
            );
        }
    }
}
