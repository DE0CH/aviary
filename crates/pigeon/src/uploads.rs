//! `POST /api/assets/files` (spec 5.7): one file per request, its bytes streamed straight to magpie's M13 with at
//! most one chunk in flight (backpressure to the client), never buffered whole. `?kind=image` uploads an image (magpie
//! keeps a model copy and refuses what is not one, 415): the app uploads a picture when it is attached, showing the
//! upload's progress, and the send names it by `images[].uploadId` (paseo/dispatch.rs), as a file by its path.

use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::Request;
use axum::http::request::Parts;
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse as _, Response};
use base64::Engine as _;
use magpie_api::client::ClientError;
use magpie_api::errors::ErrorCode;
use magpie_api::uploads::{
    CreateUploadSessionRequest, PatchUploadSessionQuery, UPLOAD_SESSION_MAX_BYTES, UploadKind, UploadSession,
};
use serde_json::json;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::App;
use crate::http::{api_error, json, person_calls};
use crate::identity::Identity;

const TUS_VERSION: &str = "1.0.0";
const TUS_MAX_SIZE: &str = "536870912000"; // 500 GiB (matching magpie UPLOAD_SESSION_MAX_BYTES)
const TUS_CALL_TIMEOUT: Duration = Duration::from_secs(15);
const TUS_PATCH_TIMEOUT: Duration = Duration::from_secs(300);
/// Public tus v1.0.0 endpoint prefix for resumable chat uploads.
pub const TUS_PREFIX: &str = "/api/assets/uploads";

/// The file part's cap: 50 MiB, the app's `FILE_UPLOAD_MAX_BYTES` and magpie's (spec 5.7).
pub const MAX_FILE: u64 = 52_428_800;
/// The whole multipart body's cap: 50 MiB plus 1 MiB of multipart overhead.
pub const MAX_BODY: u64 = 53_477_376;
/// The longest stored file name, bytes.
pub const MAX_NAME: usize = 255;
/// magpie's longest wait to answer once the whole body is sent (spec 5.7: the first byte of its answer).
pub const UPLOAD_FIRST_BYTE: Duration = Duration::from_secs(30);

/// The file name as stored: no `/`, `\`, NUL or control characters (each becomes `_`), at most 255 bytes.
#[must_use]
pub fn sanitise_name(raw: &str) -> String {
    let mut out = String::new();
    for c in raw.trim().chars() {
        let c = if c == '/' || c == '\\' || c.is_control() {
            '_'
        } else {
            c
        };
        if out.len() + c.len_utf8() > MAX_NAME {
            break;
        }
        out.push(c);
    }
    if out.is_empty() { "file".into() } else { out }
}

fn error(app: &App, status: StatusCode, name: &str) -> Response {
    let zh = app.0.identity.is_zh();
    let text = match (status, zh) {
        // the declared-length guard answers before the name is read: a sentence without it
        (StatusCode::PAYLOAD_TOO_LARGE, true) if name.is_empty() => "檔案太大（上限 50MB）。".into(),
        (StatusCode::PAYLOAD_TOO_LARGE, false) if name.is_empty() => "The file is too large (max 50MB).".into(),
        (StatusCode::PAYLOAD_TOO_LARGE, true) => format!("「{name}」太大（上限 50MB）。"),
        (StatusCode::PAYLOAD_TOO_LARGE, false) => format!("\"{name}\" is too large (max 50MB)."),
        (StatusCode::UNSUPPORTED_MEDIA_TYPE, true) => "不支援這種檔案。".into(),
        (StatusCode::UNSUPPORTED_MEDIA_TYPE, false) => "This kind of file is not supported.".into(),
        (StatusCode::BAD_REQUEST, true) => "每次只可上載一個檔案。".into(),
        (StatusCode::BAD_REQUEST, false) => "Send exactly one file.".into(),
        (_, true) => "上載失敗，請再試一次。".into(),
        (_, false) => "Upload failed. Please try again.".into(),
    };
    json(status, &json!({"error": text}))
}

/// What the upload is, from the query: `kind=image` an image, anything else a file.
#[must_use]
pub fn kind_of(query: Option<&str>) -> UploadKind {
    let image = query.unwrap_or("").split('&').any(|pair| pair == "kind=image");
    if image { UploadKind::Image } else { UploadKind::File }
}

/// Handles the upload.
#[allow(clippy::too_many_lines)] // one request's steps in order: the body, magpie's answer
pub async fn upload(app: &App, req: Request, id: &Identity) -> Response {
    let kind = kind_of(req.uri().query());
    let headers = req.headers().clone();
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    if declared.is_some_and(|n| n > MAX_BODY) {
        return error(app, StatusCode::PAYLOAD_TOO_LARGE, "");
    }
    let Some(boundary) = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|ct| multer::parse_boundary(ct).ok())
    else {
        return error(app, StatusCode::BAD_REQUEST, "");
    };
    let Some(calls) = person_calls(&app.0.magpie_upload, id) else {
        return error(app, StatusCode::BAD_GATEWAY, "");
    };
    let _guard = app.0.transfers.guard();
    let idle = app.0.tuning.transfer_idle;
    let body = req.into_body().into_data_stream();
    let mut parts = multer::Multipart::with_constraints(
        body,
        boundary,
        multer::Constraints::new().size_limit(multer::SizeLimit::new().whole_stream(MAX_BODY)),
    );
    let field = loop {
        match within(&app.0.tuning.clock, idle, parts.next_field()).await {
            Ok(Ok(Some(f))) if f.name() == Some("files") && f.file_name().is_some() => break f,
            Ok(Ok(Some(_))) => {}
            Ok(Ok(None) | Err(_)) | Err(_) => return error(app, StatusCode::BAD_REQUEST, ""),
        }
    };
    let name = sanitise_name(field.file_name().unwrap_or("file"));
    let content_type = match field.content_type().map(ToString::to_string) {
        Some(t) if !t.is_empty() && t != "application/octet-stream" => t,
        _ => magpie_api::mime::from_name(&name).to_owned(),
    };
    // one chunk in flight: the client is read only as fast as magpie takes the bytes
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(1);
    let stream = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|c| (c, rx)) });
    let upstream = calls_upload(calls, kind, &name, &content_type, reqwest::Body::wrap_stream(stream));
    tokio::pin!(upstream);
    let feeding = feed(field, parts, tx, idle, &app.0.tuning.clock);
    tokio::pin!(feeding);
    // the feed and magpie's answer run together; magpie answers early only when it refuses or fails
    let ended = tokio::select! {
        fed = &mut feeding => Ok(fed),
        sent = &mut upstream => Err(sent),
    };
    let fed = match ended {
        Ok(fed) => fed,
        // magpie answered before the body ended: the client's remainder is not read (the feed is dropped)
        Err(sent) => {
            let status = sent.err().unwrap_or(StatusCode::BAD_GATEWAY);
            return close(error(app, status, &name));
        }
    };
    let (total, sent) = match fed {
        Fed::Done(total) => {
            let Ok(sent) = tokio::time::timeout(UPLOAD_FIRST_BYTE, &mut upstream).await else {
                tracing::warn!("upload: magpie did not answer after the body");
                return error(app, StatusCode::BAD_GATEWAY, &name);
            };
            (total, sent)
        }
        Fed::Client(status, broken) => {
            if broken {
                // the upstream body ended in an error: let magpie see it (it stores nothing)
                let _ = tokio::time::timeout(UPLOAD_FIRST_BYTE, &mut upstream).await;
            }
            // otherwise the upstream request is dropped mid-body, which magpie never commits either
            return close(error(app, status, &name));
        }
        Fed::UpstreamGone => {
            let status = match tokio::time::timeout(UPLOAD_FIRST_BYTE, &mut upstream).await {
                Ok(Err(status)) => status,
                Ok(Ok(_)) | Err(_) => StatusCode::BAD_GATEWAY,
            };
            return close(error(app, status, &name));
        }
        Fed::UpstreamStalled => {
            tracing::warn!("upload: magpie took no bytes for the idle bound");
            return close(error(app, StatusCode::BAD_GATEWAY, &name));
        }
    };
    app.0.metrics.upload_bytes(total);
    match sent {
        Ok(u) => {
            let mut r = json(
                StatusCode::CREATED,
                // `uploadId`: what a send names an uploaded image by (`images[].uploadId`)
                &json!({"attachments": [{"path": u.path, "name": u.name, "size": u.size, "mimeType": u.mime_type,
                                         "uploadId": u.upload_id}]}),
            );
            r.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            r
        }
        Err(status) => error(app, status, &name),
    }
}

/// How feeding the file part to magpie ended.
enum Fed {
    /// The whole multipart body was read, with exactly one file part of this many bytes, and the upstream body ended.
    Done(u64),
    /// The client's body is refused (a second file, too large, malformed or idle); `true` when the upstream body was
    /// broken with an error (otherwise the upstream request must be dropped).
    Client(StatusCode, bool),
    /// magpie stopped reading the body: its answer says why.
    UpstreamGone,
    /// magpie took no chunk for the idle bound.
    UpstreamStalled,
}

/// Feeds the file part to magpie. Every wait (the client's next chunk, magpie taking a chunk) is bounded by `idle`
/// on its own, so an upload that keeps moving never times out (spec 5.7, 11.2). The upstream body ends only after
/// the rest of the multipart body has been read, so a second `files` part breaks the upstream body and magpie
/// stores nothing (spec 5.7 step 3).
async fn feed(
    mut field: multer::Field<'static>,
    mut parts: multer::Multipart<'static>,
    tx: mpsc::Sender<Result<Bytes, std::io::Error>>,
    idle: Duration,
    clock: &aviary_core::clock::Clock,
) -> Fed {
    let mut total: u64 = 0;
    let refused = loop {
        match within(clock, idle, field.chunk()).await {
            Ok(Ok(Some(chunk))) => {
                total += chunk.len() as u64;
                if total > MAX_FILE {
                    break StatusCode::PAYLOAD_TOO_LARGE;
                }
                match within(clock, idle, tx.send(Ok(chunk))).await {
                    Ok(Ok(())) => {}
                    Ok(Err(_)) => return Fed::UpstreamGone,
                    Err(_) => return Fed::UpstreamStalled,
                }
            }
            Ok(Ok(None)) => {
                // exactly one file part (multer hands out the next part once this one is dropped)
                drop(field);
                match rest(&mut parts, idle, clock).await {
                    None => {
                        drop(tx);
                        return Fed::Done(total);
                    }
                    Some(status) => break status,
                }
            }
            Ok(Err(multer::Error::StreamSizeExceeded { .. })) => break StatusCode::PAYLOAD_TOO_LARGE,
            Ok(Err(_)) | Err(_) => break StatusCode::BAD_REQUEST,
        }
    };
    // a broken upstream body: magpie stores nothing
    let broken = matches!(
        within(clock, idle, tx.send(Err(std::io::Error::other("upload aborted")))).await,
        Ok(Ok(()))
    );
    Fed::Client(refused, broken)
}

/// Reads the multipart body after the file part: `None` when it ends with no other `files` part, else the refusal.
async fn rest(
    parts: &mut multer::Multipart<'static>,
    idle: Duration,
    clock: &aviary_core::clock::Clock,
) -> Option<StatusCode> {
    loop {
        match within(clock, idle, parts.next_field()).await {
            Ok(Ok(None)) => return None,
            Ok(Ok(Some(f))) if f.name() == Some("files") => return Some(StatusCode::BAD_REQUEST),
            Ok(Ok(Some(mut f))) => {
                // another field's bytes, each wait bounded on its own
                loop {
                    match within(clock, idle, f.chunk()).await {
                        Ok(Ok(Some(_))) => {}
                        Ok(Ok(None)) => break,
                        Ok(Err(multer::Error::StreamSizeExceeded { .. })) => {
                            return Some(StatusCode::PAYLOAD_TOO_LARGE);
                        }
                        Ok(Err(_)) | Err(_) => return Some(StatusCode::BAD_REQUEST),
                    }
                }
            }
            Ok(Err(multer::Error::StreamSizeExceeded { .. })) => return Some(StatusCode::PAYLOAD_TOO_LARGE),
            Ok(Err(_)) | Err(_) => return Some(StatusCode::BAD_REQUEST),
        }
    }
}

/// An answer that closes its connection: the client's body was not read to its end.
fn close(mut r: Response) -> Response {
    r.headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("close"));
    r
}

async fn calls_upload(
    calls: magpie_api::client::PersonCalls<'_>,
    kind: UploadKind,
    name: &str,
    content_type: &str,
    body: reqwest::Body,
) -> Result<magpie_api::uploads::UploadResponse, StatusCode> {
    match calls.upload(name, kind, content_type, body).await {
        Ok(u) => Ok(u),
        Err(e) => {
            let status = e.api().map(|r| r.status);
            tracing::warn!(error = %e, "upload: magpie refused or failed");
            Err(match status {
                Some(413) => StatusCode::PAYLOAD_TOO_LARGE,
                Some(415) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
                _ => StatusCode::BAD_GATEWAY,
            })
        }
    }
}

/// The transfer's idle bound passed with nothing moving.
#[derive(Debug)]
struct Idle;

/// `f`, or `Err` once `idle` of the clock passes first (the transfer's idle rule, [`crate::Tuning::transfer_idle`]).
async fn within<F: std::future::Future>(
    clock: &aviary_core::clock::Clock,
    idle: std::time::Duration,
    f: F,
) -> Result<F::Output, Idle> {
    tokio::select! {
        v = f => Ok(v),
        () = clock.sleep(idle) => Err(Idle),
    }
}

fn with_tus_header(mut res: Response) -> Response {
    res.headers_mut()
        .insert("tus-resumable", HeaderValue::from_static(TUS_VERSION));
    res
}

fn map_tus_err(app: &App, e: ClientError) -> Response {
    let zh = app.0.identity.is_zh();
    match e {
        ClientError::Api(r) => match r.code {
            ErrorCode::BadRequest | ErrorCode::BadPath => api_error(StatusCode::BAD_REQUEST, "BAD_REQUEST", &r.message),
            ErrorCode::NotFound => api_error(StatusCode::NOT_FOUND, "NOT_FOUND", "Upload session not found."),
            ErrorCode::OffsetMismatch => api_error(StatusCode::CONFLICT, "OFFSET_MISMATCH", &r.message),
            ErrorCode::TooLarge => {
                let msg = if zh {
                    "檔案太大，超出上限。".to_owned()
                } else {
                    r.message
                };
                api_error(StatusCode::PAYLOAD_TOO_LARGE, "TOO_LARGE", &msg)
            }
            _ => api_error(StatusCode::BAD_GATEWAY, "UPSTREAM_ERROR", &r.message),
        },
        _ => api_error(
            StatusCode::BAD_GATEWAY,
            "UPSTREAM_UNAVAILABLE",
            if zh {
                "上載失敗，請再試一次。"
            } else {
                "Upload failed. Please try again."
            },
        ),
    }
}

/// Decodes tus `Upload-Metadata` (`key base64val, ...`) into `(sanitised_filename, content_type)`.
fn parse_tus_meta(headers: &axum::http::HeaderMap) -> Option<(String, String)> {
    let raw = headers.get("upload-metadata")?.to_str().ok()?;
    let mut filename = None;
    let mut filetype = None;
    for pair in raw.split(',') {
        let pair = pair.trim();
        let Some((k, v)) = pair.split_once(' ') else { continue };
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(v.trim()) else {
            continue;
        };
        let Ok(val) = String::from_utf8(bytes) else { continue };
        let val = val.trim().to_owned();
        if val.is_empty() {
            continue;
        }
        match k.trim() {
            "filename" => filename = Some(val),
            "filetype" => filetype = Some(val),
            _ => {}
        }
    }
    let name = sanitise_name(&filename?);
    let ct = match filetype {
        Some(t) if !t.is_empty() && t != "application/octet-stream" => t,
        _ => magpie_api::mime::from_name(&name).to_owned(),
    };
    Some((name, ct))
}

fn session_json(s: &UploadSession) -> serde_json::Value {
    let attachments = s.upload.as_ref().map_or_else(Vec::new, |u| {
        vec![json!({
            "path": u.path,
            "name": u.name,
            "size": u.size,
            "mimeType": u.mime_type,
            "uploadId": u.upload_id,
        })]
    });
    json!({
        "id": s.id,
        "name": s.name,
        "length": s.length,
        "offset": s.offset,
        "completed": s.completed,
        "attachments": attachments,
    })
}

/// `OPTIONS /api/assets/uploads`: tus v1.0.0 capability discovery for chat uploads.
#[must_use]
pub fn tus_options() -> Response {
    let mut res = StatusCode::NO_CONTENT.into_response();
    let h = res.headers_mut();
    h.insert("tus-resumable", HeaderValue::from_static(TUS_VERSION));
    h.insert("tus-version", HeaderValue::from_static(TUS_VERSION));
    h.insert("tus-extension", HeaderValue::from_static("creation,termination"));
    h.insert("tus-max-size", HeaderValue::from_static(TUS_MAX_SIZE));
    res
}

/// `POST /api/assets/uploads`: tus v1.0.0 resumable chat upload creation.
pub async fn tus_create(app: &App, parts: &Parts, id: &Identity) -> Response {
    let Some(calls) = person_calls(&app.0.magpie, id) else {
        return with_tus_header(api_error(StatusCode::UNAUTHORIZED, "NOT_SIGNED_IN", "Not signed in."));
    };
    let Some(length) = parts
        .headers
        .get("upload-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
    else {
        return with_tus_header(api_error(
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Missing or invalid Upload-Length header.",
        ));
    };
    if length > UPLOAD_SESSION_MAX_BYTES {
        return with_tus_header(api_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "TOO_LARGE",
            "Upload exceeds maximum size.",
        ));
    }
    let Some((name, content_type)) = parse_tus_meta(&parts.headers) else {
        return with_tus_header(api_error(
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Missing filename in Upload-Metadata.",
        ));
    };
    let req = CreateUploadSessionRequest {
        name,
        content_type,
        length,
    };
    match tokio::time::timeout(TUS_CALL_TIMEOUT, calls.upload_session_create(&req)).await {
        Ok(Ok(u)) => {
            let loc = format!("{TUS_PREFIX}/{}", u.id);
            let mut res = json(StatusCode::CREATED, &session_json(&u));
            let h = res.headers_mut();
            h.insert("tus-resumable", HeaderValue::from_static(TUS_VERSION));
            if let Ok(v) = HeaderValue::from_str(&loc) {
                h.insert(header::LOCATION, v);
            }
            if let Ok(v) = HeaderValue::from_str(&u.offset.to_string()) {
                h.insert("upload-offset", v);
            }
            res
        }
        Ok(Err(e)) => with_tus_header(map_tus_err(app, e)),
        Err(_) => with_tus_header(api_error(StatusCode::GATEWAY_TIMEOUT, "UPSTREAM_TIMEOUT", "Timed out.")),
    }
}

/// `HEAD|GET|PATCH|DELETE /api/assets/uploads/{id}`: tus v1.0.0 offset/read/append/termination.
#[allow(clippy::too_many_lines)]
pub async fn tus_item(app: &App, parts: &Parts, body: Body, id: &Identity, raw_id: &str) -> Response {
    let Ok(uid) = Uuid::parse_str(raw_id) else {
        return with_tus_header(api_error(StatusCode::BAD_REQUEST, "BAD_REQUEST", "Invalid upload id."));
    };
    match parts.method {
        Method::HEAD => {
            let Some(calls) = person_calls(&app.0.magpie, id) else {
                return with_tus_header(api_error(StatusCode::UNAUTHORIZED, "NOT_SIGNED_IN", "Not signed in."));
            };
            match tokio::time::timeout(TUS_CALL_TIMEOUT, calls.upload_session_get(uid)).await {
                Ok(Ok(u)) => {
                    let mut res = StatusCode::OK.into_response();
                    let h = res.headers_mut();
                    h.insert("tus-resumable", HeaderValue::from_static(TUS_VERSION));
                    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
                    if let Ok(v) = HeaderValue::from_str(&u.offset.to_string()) {
                        h.insert("upload-offset", v);
                    }
                    if let Ok(v) = HeaderValue::from_str(&u.length.to_string()) {
                        h.insert("upload-length", v);
                    }
                    res
                }
                Ok(Err(e)) => with_tus_header(map_tus_err(app, e)),
                Err(_) => with_tus_header(api_error(StatusCode::GATEWAY_TIMEOUT, "UPSTREAM_TIMEOUT", "Timed out.")),
            }
        }
        Method::GET => {
            let Some(calls) = person_calls(&app.0.magpie, id) else {
                return with_tus_header(api_error(StatusCode::UNAUTHORIZED, "NOT_SIGNED_IN", "Not signed in."));
            };
            match tokio::time::timeout(TUS_CALL_TIMEOUT, calls.upload_session_get(uid)).await {
                Ok(Ok(u)) => {
                    let mut res = json(StatusCode::OK, &session_json(&u));
                    res.headers_mut()
                        .insert("tus-resumable", HeaderValue::from_static(TUS_VERSION));
                    res
                }
                Ok(Err(e)) => with_tus_header(map_tus_err(app, e)),
                Err(_) => with_tus_header(api_error(StatusCode::GATEWAY_TIMEOUT, "UPSTREAM_TIMEOUT", "Timed out.")),
            }
        }
        Method::PATCH => {
            let Some(calls) = person_calls(&app.0.magpie_upload, id) else {
                return with_tus_header(api_error(StatusCode::UNAUTHORIZED, "NOT_SIGNED_IN", "Not signed in."));
            };
            let Some(offset) = parts
                .headers
                .get("upload-offset")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok())
            else {
                return with_tus_header(api_error(
                    StatusCode::BAD_REQUEST,
                    "BAD_REQUEST",
                    "Missing or invalid Upload-Offset header.",
                ));
            };
            let _guard = app.0.transfers.guard();
            let stream = body.into_data_stream();
            let q = PatchUploadSessionQuery { offset };
            match tokio::time::timeout(
                TUS_PATCH_TIMEOUT,
                calls.upload_session_patch(uid, &q, reqwest::Body::wrap_stream(stream)),
            )
            .await
            {
                Ok(Ok(u)) => {
                    let delta = u.offset.saturating_sub(offset);
                    if delta > 0 {
                        app.0.metrics.upload_bytes(delta);
                    }
                    let mut res = StatusCode::NO_CONTENT.into_response();
                    let h = res.headers_mut();
                    h.insert("tus-resumable", HeaderValue::from_static(TUS_VERSION));
                    if let Ok(v) = HeaderValue::from_str(&u.offset.to_string()) {
                        h.insert("upload-offset", v);
                    }
                    res
                }
                Ok(Err(e)) => with_tus_header(map_tus_err(app, e)),
                Err(_) => with_tus_header(api_error(
                    StatusCode::GATEWAY_TIMEOUT,
                    "UPSTREAM_TIMEOUT",
                    "Upload chunk timed out.",
                )),
            }
        }
        Method::DELETE => {
            let Some(calls) = person_calls(&app.0.magpie, id) else {
                return with_tus_header(api_error(StatusCode::UNAUTHORIZED, "NOT_SIGNED_IN", "Not signed in."));
            };
            match tokio::time::timeout(TUS_CALL_TIMEOUT, calls.upload_session_delete(uid)).await {
                Ok(Ok(())) => with_tus_header(StatusCode::NO_CONTENT.into_response()),
                Ok(Err(e)) => with_tus_header(map_tus_err(app, e)),
                Err(_) => with_tus_header(api_error(StatusCode::GATEWAY_TIMEOUT, "UPSTREAM_TIMEOUT", "Timed out.")),
            }
        }
        _ => with_tus_header(api_error(
            StatusCode::METHOD_NOT_ALLOWED,
            "METHOD_NOT_ALLOWED",
            "Method not allowed.",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(sanitise_name("a/b\\c\u{0}d.txt"), "a_b_c_d.txt");
        assert_eq!(sanitise_name("  "), "file");
        assert!(sanitise_name(&"報".repeat(200)).len() <= MAX_NAME);
    }

    #[test]
    fn tus_metadata_parses_filename_and_filetype() {
        let mut h = axum::http::HeaderMap::new();
        let fname = base64::engine::general_purpose::STANDARD.encode("clip 01.mp4");
        let ftype = base64::engine::general_purpose::STANDARD.encode("video/mp4");
        h.insert(
            "upload-metadata",
            HeaderValue::from_str(&format!("filename {fname}, filetype {ftype}")).unwrap(),
        );
        let (name, ct) = parse_tus_meta(&h).unwrap();
        assert_eq!(name, "clip 01.mp4");
        assert_eq!(ct, "video/mp4");
    }
}
