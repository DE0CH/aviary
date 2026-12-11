//! The server side: a [`Server`] trait (what fake-sandboxd and test doubles implement) and [`router`], which serves it
//! with sandboxd's routes, limits and error shape, and reads bodies as sandboxd does: the content type is ignored, an
//! empty (or whitespace) body and a JSON value that is not an object are `{}`, a body that is not JSON is 400, over
//! [`MAX_BODY`] is 413, and a request with `transfer-encoding` (a chunked body) is 411. One difference is left: sandboxd
//! also accepts a number sent as a string and a string sent as a number in a field, the typed router does not (400)
//! (docs/CONTRACTS.md, "The sandboxd contract"). TLS and the client-certificate check are the listener's.

use std::future::Future;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{DefaultBodyLimit, Path, RawQuery, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde::de::DeserializeOwned;

use crate::{
    Deleted, EgressTargets, EnsureImage, ErrorBody, FreezeResult, Frozen, Host, ImageDigest, LOG_TAIL_MAX, Listed,
    MAX_BODY, Peers, RECEIVE_WAIT_MAX_MS, ReceiveResult, Receiving, Sandboxes, SendRequest, SendResult, SetPeers, Spec,
    ThawRequest, WorkspaceEntries, WorkspaceRestoreResult, WorkspaceSyncResult, WorkspaceTransfer, routes, valid_name,
};

/// An error answer: `status` with `{"error": error}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    /// The HTTP status.
    pub status: u16,
    /// The message.
    pub error: String,
}

impl ApiError {
    /// An error answer.
    pub fn new(status: u16, error: impl Into<String>) -> Self {
        Self {
            status,
            error: error.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        (status, Json(ErrorBody { error: self.error })).into_response()
    }
}

/// What a route's handler returns.
pub type Answer<T> = Result<T, ApiError>;

/// sandboxd's API. Names reaching the per-sandbox methods are already [`valid_name`]s.
pub trait Server: Send + Sync + 'static {
    /// `GET /v1/host`.
    fn host(&self) -> impl Future<Output = Answer<Host>> + Send;
    /// `PUT /v1/peers`.
    fn set_peers(&self, req: SetPeers) -> impl Future<Output = Answer<Peers>> + Send;
    /// `PUT /v1/egress`.
    fn set_egress(&self, req: EgressTargets) -> impl Future<Output = Answer<EgressTargets>> + Send;
    /// `POST /v1/images`.
    fn ensure_image(&self, req: EnsureImage) -> impl Future<Output = Answer<ImageDigest>> + Send;
    /// `GET /v1/sandboxes`.
    fn list(&self) -> impl Future<Output = Answer<Sandboxes>> + Send;
    /// `POST /v1/sandboxes`.
    fn create(&self, spec: Spec) -> impl Future<Output = Answer<Listed>> + Send;
    /// `DELETE /v1/sandboxes/{name}`.
    fn delete(&self, name: String) -> impl Future<Output = Answer<Deleted>> + Send;
    /// `GET /v1/sandboxes/{name}/spec`.
    fn spec(&self, name: String) -> impl Future<Output = Answer<Spec>> + Send;
    /// `POST /v1/sandboxes/{name}/receive` (the router has checked `spec.name == name`).
    fn receive(&self, spec: Spec) -> impl Future<Output = Answer<Receiving>> + Send;
    /// `GET /v1/sandboxes/{name}/receive?wait=<ms>` (`wait_ms` clamped to [`RECEIVE_WAIT_MAX_MS`]).
    fn receive_result(&self, name: String, wait_ms: u64) -> impl Future<Output = Answer<ReceiveResult>> + Send;
    /// `POST /v1/sandboxes/{name}/send`.
    fn send(&self, name: String, req: SendRequest) -> impl Future<Output = Answer<SendResult>> + Send;
    /// `POST /v1/sandboxes/{name}/pause`: suspended here, memory and processes kept. 501 where unsupported.
    fn pause(&self, name: String) -> impl Future<Output = Answer<Listed>> + Send {
        let _ = name;
        async { Err(ApiError::new(501, "pausing is not supported here")) }
    }
    /// `POST /v1/sandboxes/{name}/resume`: its processes go on. 501 where unsupported.
    fn resume(&self, name: String) -> impl Future<Output = Answer<Listed>> + Send {
        let _ = name;
        async { Err(ApiError::new(501, "pausing is not supported here")) }
    }
    /// `POST /v1/sandboxes/{name}/freeze`. A server that cannot freeze answers 501.
    fn freeze(&self, name: String, frozen: Frozen) -> impl Future<Output = Answer<FreezeResult>> + Send {
        let _ = (name, frozen);
        async { Err(ApiError::new(501, "freezing is not supported here")) }
    }
    /// `POST /v1/sandboxes/{name}/checkpoint`. A server that cannot checkpoint answers 501.
    fn checkpoint(&self, name: String, frozen: Frozen) -> impl Future<Output = Answer<FreezeResult>> + Send {
        let _ = (name, frozen);
        async { Err(ApiError::new(501, "checkpointing is not supported here")) }
    }
    /// `POST /v1/sandboxes/{name}/thaw` (the router has checked `req.spec.name == name`). 501 where unsupported.
    fn thaw(&self, req: ThawRequest) -> impl Future<Output = Answer<Listed>> + Send {
        let _ = req;
        async { Err(ApiError::new(501, "freezing is not supported here")) }
    }
    /// `GET /v1/sandboxes/{name}/log?tail=<bytes>` (`tail` clamped to [`LOG_TAIL_MAX`]): the console's last bytes.
    /// A server without consoles answers 404.
    fn log(&self, name: String, tail: usize) -> impl Future<Output = Answer<Vec<u8>>> + Send {
        let _ = (name, tail);
        async { Err(ApiError::new(404, "no console")) }
    }
    /// `POST /v1/sandboxes/{name}/workspace/restore`. 501 where unsupported.
    fn workspace_restore(
        &self,
        name: String,
        transfer: WorkspaceTransfer,
    ) -> impl Future<Output = Answer<WorkspaceRestoreResult>> + Send {
        let _ = (name, transfer);
        async { Err(ApiError::new(501, "local workspaces are not supported here")) }
    }
    /// `POST /v1/sandboxes/{name}/workspace/sync`. 501 where unsupported.
    fn workspace_sync(
        &self,
        name: String,
        transfer: WorkspaceTransfer,
    ) -> impl Future<Output = Answer<WorkspaceSyncResult>> + Send {
        let _ = (name, transfer);
        async { Err(ApiError::new(501, "local workspaces are not supported here")) }
    }
    /// `GET /v1/sandboxes/{name}/workspace/entries?path=<rel>`. 501 where unsupported.
    fn workspace_entries(
        &self,
        name: String,
        rel_path: String,
    ) -> impl Future<Output = Answer<WorkspaceEntries>> + Send {
        let _ = (name, rel_path);
        async { Err(ApiError::new(501, "local workspaces are not supported here")) }
    }
    /// `GET /v1/sandboxes/{name}/workspace/file?path=<rel>`. 501 where unsupported.
    fn workspace_file(
        &self,
        name: String,
        rel_path: String,
        range: Option<String>,
    ) -> impl Future<Output = Answer<Vec<u8>>> + Send {
        let _ = (name, rel_path, range);
        async { Err(ApiError::new(501, "local workspaces are not supported here")) }
    }
    /// `PUT /v1/sandboxes/{name}/workspace/file?path=<rel>`. 501 where unsupported.
    fn put_workspace_file(
        &self,
        name: String,
        rel_path: String,
        data: Bytes,
    ) -> impl Future<Output = Answer<()>> + Send {
        let _ = (name, rel_path, data);
        async { Err(ApiError::new(501, "local workspaces are not supported here")) }
    }
    /// `DELETE /v1/sandboxes/{name}/workspace/file?path=<rel>`. 501 where unsupported.
    fn delete_workspace_file(&self, name: String, rel_path: String) -> impl Future<Output = Answer<()>> + Send {
        let _ = (name, rel_path);
        async { Err(ApiError::new(501, "local workspaces are not supported here")) }
    }
}

/// A request body as sandboxd reads it (the module docs).
type Body = Result<Bytes, BytesRejection>;

fn body<T: DeserializeOwned>(r: Body) -> Answer<T> {
    let bytes = r.map_err(|e| {
        let status = if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
            413
        } else {
            400
        };
        ApiError::new(status, e.body_text())
    })?;
    let value = if bytes.iter().all(u8::is_ascii_whitespace) {
        serde_json::Value::Object(serde_json::Map::new())
    } else {
        match serde_json::from_slice(&bytes) {
            Ok(v @ serde_json::Value::Object(_)) => v,
            Ok(_) => serde_json::Value::Object(serde_json::Map::new()),
            Err(e) => return Err(ApiError::new(400, format!("bad json: {e}"))),
        }
    };
    serde_json::from_value(value).map_err(|e| ApiError::new(400, e.to_string()))
}

/// sandboxd reads only `content-length` bodies: any `transfer-encoding` is 411.
async fn length_required(req: Request, next: Next) -> Response {
    if req.headers().contains_key(header::TRANSFER_ENCODING) {
        return ApiError::new(411, "send a content-length").into_response();
    }
    next.run(req).await
}

fn name_ok(name: String) -> Answer<String> {
    if valid_name(&name) {
        Ok(name)
    } else {
        Err(ApiError::new(400, "bad sandbox name"))
    }
}

/// The `wait` of `GET …/receive` as sandboxd reads it: the first `wait=` of the query as a number, clamped to
/// [0, [`RECEIVE_WAIT_MAX_MS`]]; missing, not a number or not finite is 0 (never a 400).
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped to [0, RECEIVE_WAIT_MAX_MS] first
fn wait_ms(query: Option<&str>) -> u64 {
    #[allow(clippy::cast_precision_loss)] // 120000 is exact
    let max = RECEIVE_WAIT_MAX_MS as f64;
    query
        .unwrap_or("")
        .split('&')
        .find_map(|kv| kv.strip_prefix("wait="))
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|x| x.is_finite())
        .unwrap_or(0.0)
        .clamp(0.0, max) as u64
}

/// The `tail` of `GET …/log`: the first `tail=` as a whole number, clamped to [`LOG_TAIL_MAX`]; missing or not a
/// number is the whole [`LOG_TAIL_MAX`].
fn tail(query: Option<&str>) -> usize {
    query
        .unwrap_or("")
        .split('&')
        .find_map(|kv| kv.strip_prefix("tail="))
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(LOG_TAIL_MAX)
        .min(LOG_TAIL_MAX)
}

fn path_param(query: Option<&str>) -> String {
    let raw = query
        .unwrap_or("")
        .split('&')
        .find_map(|kv| kv.strip_prefix("path="))
        .unwrap_or("");
    percent_decode(raw)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(hex) = std::str::from_utf8(&b[i + 1..i + 3])
            && let Ok(v) = u8::from_str_radix(hex, 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// sandboxd's routes over `server`, with its 64 KiB body limit, its reading of bodies (the module docs) and `{"error"}`
/// answers: 404 `not found` for any other path and for a known path with another method, as sandboxd answers both.
#[allow(clippy::too_many_lines)] // the route table, one route after another
pub fn router<S: Server>(server: Arc<S>) -> Router {
    Router::new()
        .route(routes::HOST, get(|State(s): State<Arc<S>>| async move { s.host().await.map(Json) }))
        .route(
            routes::PEERS,
            put(|State(s): State<Arc<S>>, b: Body| async move {
                s.set_peers(body::<SetPeers>(b)?).await.map(Json)
            }),
        )
        .route(
            routes::EGRESS,
            put(|State(s): State<Arc<S>>, b: Body| async move {
                s.set_egress(body::<EgressTargets>(b)?).await.map(Json)
            }),
        )
        .route(
            routes::IMAGES,
            post(|State(s): State<Arc<S>>, b: Body| async move {
                s.ensure_image(body::<EnsureImage>(b)?).await.map(Json)
            }),
        )
        .route(
            routes::SANDBOXES,
            get(|State(s): State<Arc<S>>| async move { s.list().await.map(Json) }).post(
                |State(s): State<Arc<S>>, b: Body| async move {
                    let spec: Spec = body(b)?;
                    name_ok(spec.name.clone())?;
                    s.create(spec).await.map(Json)
                },
            ),
        )
        .route(
            routes::SANDBOX,
            delete(|State(s): State<Arc<S>>, Path(name): Path<String>| async move {
                s.delete(name_ok(name)?).await.map(Json)
            }),
        )
        .route(
            routes::SANDBOX_SPEC,
            get(|State(s): State<Arc<S>>, Path(name): Path<String>| async move {
                s.spec(name_ok(name)?).await.map(Json)
            }),
        )
        .route(
            routes::SANDBOX_RECEIVE,
            post(
                |State(s): State<Arc<S>>, Path(name): Path<String>, b: Body| async move {
                    let name = name_ok(name)?;
                    let spec: Spec = body(b)?;
                    if spec.name != name {
                        return Err(ApiError::new(400, "name mismatch"));
                    }
                    s.receive(spec).await.map(Json)
                },
            )
            .get(|State(s): State<Arc<S>>, Path(name): Path<String>, RawQuery(q): RawQuery| async move {
                s.receive_result(name_ok(name)?, wait_ms(q.as_deref())).await.map(Json)
            }),
        )
        .route(
            routes::SANDBOX_SEND,
            post(
                |State(s): State<Arc<S>>,
                 Path(name): Path<String>,
                 b: Body| async move {
                    s.send(name_ok(name)?, body::<SendRequest>(b)?).await.map(Json)
                },
            ),
        )
        .route(
            routes::SANDBOX_PAUSE,
            post(|State(s): State<Arc<S>>, Path(name): Path<String>| async move {
                s.pause(name_ok(name)?).await.map(Json)
            }),
        )
        .route(
            routes::SANDBOX_RESUME,
            post(|State(s): State<Arc<S>>, Path(name): Path<String>| async move {
                s.resume(name_ok(name)?).await.map(Json)
            }),
        )
        .route(
            routes::SANDBOX_FREEZE,
            post(
                |State(s): State<Arc<S>>,
                 Path(name): Path<String>,
                 b: Body| async move {
                    s.freeze(name_ok(name)?, body::<Frozen>(b)?).await.map(Json)
                },
            ),
        )
        .route(
            routes::SANDBOX_CHECKPOINT,
            post(
                |State(s): State<Arc<S>>,
                 Path(name): Path<String>,
                 b: Body| async move {
                    s.checkpoint(name_ok(name)?, body::<Frozen>(b)?).await.map(Json)
                },
            ),
        )
        .route(
            routes::SANDBOX_THAW,
            post(
                |State(s): State<Arc<S>>,
                 Path(name): Path<String>,
                 b: Body| async move {
                    let name = name_ok(name)?;
                    let req = body::<ThawRequest>(b)?;
                    if req.spec.name != name {
                        return Err(ApiError::new(400, "name mismatch"));
                    }
                    s.thaw(req).await.map(Json)
                },
            ),
        )
        .route(
            routes::SANDBOX_LOG,
            get(|State(s): State<Arc<S>>, Path(name): Path<String>, RawQuery(q): RawQuery| async move {
                let bytes = s.log(name_ok(name)?, tail(q.as_deref())).await?;
                Ok::<_, ApiError>(([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], bytes))
            }),
        )
        .route(
            routes::SANDBOX_WORKSPACE_RESTORE,
            post(|State(s): State<Arc<S>>, Path(name): Path<String>, b: Body| async move {
                s.workspace_restore(name_ok(name)?, body::<WorkspaceTransfer>(b)?)
                    .await
                    .map(Json)
            }),
        )
        .route(
            routes::SANDBOX_WORKSPACE_SYNC,
            post(|State(s): State<Arc<S>>, Path(name): Path<String>, b: Body| async move {
                s.workspace_sync(name_ok(name)?, body::<WorkspaceTransfer>(b)?)
                    .await
                    .map(Json)
            }),
        )
        .route(
            routes::SANDBOX_WORKSPACE_ENTRIES,
            get(|State(s): State<Arc<S>>, Path(name): Path<String>, RawQuery(q): RawQuery| async move {
                s.workspace_entries(name_ok(name)?, path_param(q.as_deref()))
                    .await
                    .map(Json)
            }),
        )
        .route(
            routes::SANDBOX_WORKSPACE_FILE,
            get(
                |State(s): State<Arc<S>>,
                 Path(name): Path<String>,
                 RawQuery(q): RawQuery,
                 headers: axum::http::HeaderMap| async move {
                    let range = headers
                        .get(header::RANGE)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned);
                    let bytes = s.workspace_file(name_ok(name)?, path_param(q.as_deref()), range).await?;
                    Ok::<_, ApiError>(([(header::CONTENT_TYPE, "application/octet-stream")], bytes))
                },
            )
            .put(
                |State(s): State<Arc<S>>, Path(name): Path<String>, RawQuery(q): RawQuery, b: Body| async move {
                    let data = b.map_err(|e| ApiError::new(400, e.body_text()))?;
                    s.put_workspace_file(name_ok(name)?, path_param(q.as_deref()), data)
                        .await?;
                    Ok::<_, ApiError>(StatusCode::NO_CONTENT)
                },
            )
            .delete(
                |State(s): State<Arc<S>>, Path(name): Path<String>, RawQuery(q): RawQuery| async move {
                    s.delete_workspace_file(name_ok(name)?, path_param(q.as_deref())).await?;
                    Ok::<_, ApiError>(StatusCode::NO_CONTENT)
                },
            ),
        )
        .fallback(|| async { ApiError::new(404, "not found") })
        .method_not_allowed_fallback(|| async { ApiError::new(404, "not found") })
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .layer(middleware::from_fn(length_required))
        .with_state(server)
}
