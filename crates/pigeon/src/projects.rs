//! REST handlers for personal projects, tus v1.0.0 resumable uploads, and project snapshot shares.

use std::time::Duration;

use axum::body::Body;
use axum::http::request::Parts;
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse as _, Response};
use base64::Engine as _;
use magpie_api::client::ClientError;
use magpie_api::conversations::ListState;
use magpie_api::errors::ErrorCode;
use magpie_api::projects::{
    CreateProjectRequest, CreateProjectUploadRequest, PatchProjectRequest, PatchProjectUploadQuery, ProjectFilesQuery,
    ProjectListQuery, ProjectRawFileQuery,
};
use serde_json::json;
use uuid::Uuid;

use crate::App;
use crate::blobs::{FIRST_BYTE, MAX_PATH, forwarded, relay};
use crate::http::{SMALL_BODY, api_error, json, person_calls, query_param, small_body, view_as_read_only};
use crate::identity::Identity;
use crate::paseo::compat;
use crate::shares::valid_share_id;

const CALL_TIMEOUT: Duration = Duration::from_secs(15);
const UPLOAD_MAX_BYTES: usize = 64 << 20;
const TUS_VERSION: &str = "1.0.0";
const TUS_MAX_SIZE: &str = "10737418240"; // 10 GiB (matching volume workspace scale)

fn map_err(e: ClientError) -> Response {
    match e {
        ClientError::Api(r) => match r.code {
            ErrorCode::BadRequest | ErrorCode::BadPath => api_error(StatusCode::BAD_REQUEST, "BAD_REQUEST", &r.message),
            ErrorCode::NotFound => api_error(StatusCode::NOT_FOUND, "NOT_FOUND", "Project not found."),
            ErrorCode::NotDeleted => api_error(
                StatusCode::CONFLICT,
                "NOT_DELETED",
                "Only a project in Recently deleted can be deleted for good.",
            ),
            ErrorCode::OffsetMismatch => api_error(StatusCode::CONFLICT, "OFFSET_MISMATCH", &r.message),
            ErrorCode::ViewAsReadOnly => view_as_read_only(),
            ErrorCode::TooLarge => api_error(StatusCode::PAYLOAD_TOO_LARGE, "TOO_LARGE", &r.message),
            _ => api_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "UNAVAILABLE",
                "The service is busy. Try again shortly.",
            ),
        },
        _ => api_error(
            StatusCode::BAD_GATEWAY,
            "UPSTREAM_UNAVAILABLE",
            "Could not reach the project store.",
        ),
    }
}

fn bad_id() -> Response {
    api_error(StatusCode::BAD_REQUEST, "BAD_REQUEST", "Invalid project id.")
}

fn bad_body() -> Response {
    api_error(StatusCode::BAD_REQUEST, "BAD_REQUEST", "Invalid request body.")
}

fn json_ok<T: serde::Serialize>(status: StatusCode, body: &T) -> Response {
    let v = serde_json::to_value(body).unwrap_or(serde_json::Value::Null);
    json(status, &v)
}

/// `GET` (`?state=active|deleted`) / `POST` on the projects collection.
pub async fn collection(app: &App, method: &Method, query: Option<&str>, body: Body, id: &Identity) -> Response {
    let Some(calls) = person_calls(&app.0.magpie, id) else {
        return api_error(StatusCode::UNAUTHORIZED, "NOT_SIGNED_IN", "Not signed in.");
    };
    match *method {
        Method::GET => {
            let state = match query_param(query, "state").as_deref() {
                None | Some("" | "active") => Some(ListState::Active),
                Some("deleted") => Some(ListState::Deleted),
                Some(_) => {
                    return api_error(StatusCode::BAD_REQUEST, "BAD_REQUEST", "Invalid state filter.");
                }
            };
            let q = ProjectListQuery { state };
            match tokio::time::timeout(CALL_TIMEOUT, calls.list_projects(&q)).await {
                Ok(Ok(list)) => json_ok(StatusCode::OK, &list),
                Ok(Err(e)) => map_err(e),
                Err(_) => api_error(StatusCode::GATEWAY_TIMEOUT, "UPSTREAM_TIMEOUT", "Timed out."),
            }
        }
        Method::POST => {
            let Some(bytes) = small_body(body, SMALL_BODY).await else {
                return bad_body();
            };
            let Ok(req) = serde_json::from_slice::<CreateProjectRequest>(&bytes) else {
                return bad_body();
            };
            match tokio::time::timeout(CALL_TIMEOUT, calls.create_project(&req)).await {
                Ok(Ok(p)) => json_ok(StatusCode::CREATED, &p),
                Ok(Err(e)) => map_err(e),
                Err(_) => api_error(StatusCode::GATEWAY_TIMEOUT, "UPSTREAM_TIMEOUT", "Timed out."),
            }
        }
        _ => api_error(
            StatusCode::METHOD_NOT_ALLOWED,
            "METHOD_NOT_ALLOWED",
            "Method not allowed.",
        ),
    }
}

/// `GET` / `PATCH` / `DELETE` (purge) on a single project.
pub async fn item(app: &App, method: &Method, body: Body, id: &Identity, raw_id: &str) -> Response {
    let Ok(pid) = Uuid::parse_str(raw_id) else {
        return bad_id();
    };
    let Some(calls) = person_calls(&app.0.magpie, id) else {
        return api_error(StatusCode::UNAUTHORIZED, "NOT_SIGNED_IN", "Not signed in.");
    };
    match *method {
        Method::GET => match tokio::time::timeout(CALL_TIMEOUT, calls.get_project(pid)).await {
            Ok(Ok(p)) => json_ok(StatusCode::OK, &p),
            Ok(Err(e)) => map_err(e),
            Err(_) => api_error(StatusCode::GATEWAY_TIMEOUT, "UPSTREAM_TIMEOUT", "Timed out."),
        },
        Method::PATCH => {
            let Some(bytes) = small_body(body, SMALL_BODY).await else {
                return bad_body();
            };
            let Ok(req) = serde_json::from_slice::<PatchProjectRequest>(&bytes) else {
                return bad_body();
            };
            match tokio::time::timeout(CALL_TIMEOUT, calls.rename_project(pid, &req)).await {
                Ok(Ok(p)) => json_ok(StatusCode::OK, &p),
                Ok(Err(e)) => map_err(e),
                Err(_) => api_error(StatusCode::GATEWAY_TIMEOUT, "UPSTREAM_TIMEOUT", "Timed out."),
            }
        }
        Method::DELETE => match tokio::time::timeout(CALL_TIMEOUT, calls.purge_project(pid)).await {
            Ok(Ok(())) => Response::builder()
                .status(StatusCode::NO_CONTENT)
                .body(Body::empty())
                .unwrap_or_else(|_| StatusCode::NO_CONTENT.into_response()),
            Ok(Err(e)) => map_err(e),
            Err(_) => api_error(StatusCode::GATEWAY_TIMEOUT, "UPSTREAM_TIMEOUT", "Timed out."),
        },
        _ => api_error(
            StatusCode::METHOD_NOT_ALLOWED,
            "METHOD_NOT_ALLOWED",
            "Method not allowed.",
        ),
    }
}

/// `POST /api/jarvis/projects/{id}/delete`: soft-deletes a project into Recently deleted.
pub async fn delete(app: &App, id: &Identity, raw_id: &str) -> Response {
    let Ok(pid) = Uuid::parse_str(raw_id) else {
        return bad_id();
    };
    let Some(calls) = person_calls(&app.0.magpie, id) else {
        return api_error(StatusCode::UNAUTHORIZED, "NOT_SIGNED_IN", "Not signed in.");
    };
    match tokio::time::timeout(CALL_TIMEOUT, calls.delete_project(pid)).await {
        Ok(Ok(p)) => json_ok(StatusCode::OK, &p),
        Ok(Err(e)) => map_err(e),
        Err(_) => api_error(StatusCode::GATEWAY_TIMEOUT, "UPSTREAM_TIMEOUT", "Timed out."),
    }
}

/// `POST /api/jarvis/projects/{id}/restore`: restores a soft-deleted project from Recently deleted.
pub async fn restore(app: &App, id: &Identity, raw_id: &str) -> Response {
    let Ok(pid) = Uuid::parse_str(raw_id) else {
        return bad_id();
    };
    let Some(calls) = person_calls(&app.0.magpie, id) else {
        return api_error(StatusCode::UNAUTHORIZED, "NOT_SIGNED_IN", "Not signed in.");
    };
    match tokio::time::timeout(CALL_TIMEOUT, calls.restore_project(pid)).await {
        Ok(Ok(p)) => json_ok(StatusCode::OK, &p),
        Ok(Err(e)) => map_err(e),
        Err(_) => api_error(StatusCode::GATEWAY_TIMEOUT, "UPSTREAM_TIMEOUT", "Timed out."),
    }
}

/// `GET` on `/files` of a project.
pub async fn files_list(app: &App, id: &Identity, raw_id: &str, query: Option<&str>) -> Response {
    let Ok(pid) = Uuid::parse_str(raw_id) else {
        return bad_id();
    };
    let Some(calls) = person_calls(&app.0.magpie, id) else {
        return api_error(StatusCode::UNAUTHORIZED, "NOT_SIGNED_IN", "Not signed in.");
    };
    let q = ProjectFilesQuery {
        path: query_param(query, "path").filter(|s| !s.is_empty()),
        cursor: query_param(query, "cursor").filter(|s| !s.is_empty()),
    };
    match tokio::time::timeout(CALL_TIMEOUT, calls.project_files(pid, &q)).await {
        Ok(Ok(list)) => json_ok(StatusCode::OK, &list),
        Ok(Err(e)) => map_err(e),
        Err(_) => api_error(StatusCode::GATEWAY_TIMEOUT, "UPSTREAM_TIMEOUT", "Timed out."),
    }
}

fn parse_raw_query(query: Option<&str>) -> Result<ProjectRawFileQuery, Box<Response>> {
    let path = query_param(query, "path").unwrap_or_default();
    if path.is_empty() || path.len() > MAX_PATH || path.contains('\0') {
        return Err(Box::new(api_error(
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Invalid path.",
        )));
    }
    let inline = match query_param(query, "inline").as_deref() {
        None | Some("" | "0") => false,
        Some("1") => true,
        Some(_) => {
            return Err(Box::new(api_error(
                StatusCode::BAD_REQUEST,
                "BAD_REQUEST",
                "Invalid inline flag.",
            )));
        }
    };
    Ok(ProjectRawFileQuery { path, inline })
}

/// `GET|HEAD|PUT|DELETE` on `/files/raw` of a project.
pub async fn files_raw(
    app: &App,
    parts: &Parts,
    body: Body,
    id: &Identity,
    raw_id: &str,
    query: Option<&str>,
) -> Response {
    let Ok(pid) = Uuid::parse_str(raw_id) else {
        return bad_id();
    };
    let q = match parse_raw_query(query) {
        Ok(q) => q,
        Err(r) => return *r,
    };
    match parts.method {
        Method::GET | Method::HEAD => {
            let Some(calls) = person_calls(&app.0.magpie_transfer, id) else {
                return api_error(StatusCode::UNAUTHORIZED, "NOT_SIGNED_IN", "Not signed in.");
            };
            let guard = app.0.transfers.guard();
            match tokio::time::timeout(
                FIRST_BYTE,
                calls.project_file_get_relay(pid, &q, &forwarded(&parts.headers)),
            )
            .await
            {
                Ok(Ok(res)) => relay(res, guard, None),
                Ok(Err(e)) => {
                    tracing::warn!(error = %e, "project file get: magpie failed");
                    api_error(
                        StatusCode::BAD_GATEWAY,
                        "UPSTREAM_UNAVAILABLE",
                        "The file could not be fetched.",
                    )
                }
                Err(_) => api_error(
                    StatusCode::GATEWAY_TIMEOUT,
                    "UPSTREAM_TIMEOUT",
                    "The file could not be fetched.",
                ),
            }
        }
        Method::PUT => {
            let Some(calls) = person_calls(&app.0.magpie_transfer, id) else {
                return api_error(StatusCode::UNAUTHORIZED, "NOT_SIGNED_IN", "Not signed in.");
            };
            let Ok(bytes) = axum::body::to_bytes(body, UPLOAD_MAX_BYTES).await else {
                return api_error(StatusCode::PAYLOAD_TOO_LARGE, "TOO_LARGE", "File exceeds 64 MiB limit.");
            };
            match tokio::time::timeout(
                Duration::from_secs(120),
                calls.project_file_put(pid, &q, bytes.to_vec()),
            )
            .await
            {
                Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
                Ok(Err(e)) => map_err(e),
                Err(_) => api_error(StatusCode::GATEWAY_TIMEOUT, "UPSTREAM_TIMEOUT", "Upload timed out."),
            }
        }
        Method::DELETE => {
            let Some(calls) = person_calls(&app.0.magpie, id) else {
                return api_error(StatusCode::UNAUTHORIZED, "NOT_SIGNED_IN", "Not signed in.");
            };
            match tokio::time::timeout(CALL_TIMEOUT, calls.project_file_delete(pid, &q)).await {
                Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
                Ok(Err(e)) => map_err(e),
                Err(_) => api_error(StatusCode::GATEWAY_TIMEOUT, "UPSTREAM_TIMEOUT", "Timed out."),
            }
        }
        _ => api_error(
            StatusCode::METHOD_NOT_ALLOWED,
            "METHOD_NOT_ALLOWED",
            "Method not allowed.",
        ),
    }
}

fn with_tus_header(mut res: Response) -> Response {
    res.headers_mut()
        .insert("tus-resumable", HeaderValue::from_static(TUS_VERSION));
    res
}

/// `OPTIONS` tus v1.0.0 capability discovery for project uploads.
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

/// Decodes tus `Upload-Metadata` (`key base64val, ...`) and returns `path` or `filename`.
fn parse_tus_path(headers: &axum::http::HeaderMap) -> Option<String> {
    let raw = headers.get("upload-metadata")?.to_str().ok()?;
    let mut path = None;
    let mut filename = None;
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
            "path" => path = Some(val),
            "filename" => filename = Some(val),
            _ => {}
        }
    }
    path.or(filename)
}

/// `POST` tus v1.0.0 resumable upload creation.
pub async fn tus_create(app: &App, parts: &Parts, id: &Identity, raw_id: &str) -> Response {
    let Ok(pid) = Uuid::parse_str(raw_id) else {
        return with_tus_header(bad_id());
    };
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
    let Some(path) = parse_tus_path(&parts.headers) else {
        return with_tus_header(api_error(
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "Missing filename in Upload-Metadata.",
        ));
    };
    if path.len() > MAX_PATH || path.contains('\0') {
        return with_tus_header(api_error(StatusCode::BAD_REQUEST, "BAD_REQUEST", "Invalid path."));
    }
    let req = CreateProjectUploadRequest { path, length };
    match tokio::time::timeout(CALL_TIMEOUT, calls.project_upload_create(pid, &req)).await {
        Ok(Ok(u)) => {
            let loc = format!("{}{pid}/uploads/{}", compat::PROJECTS_PREFIX, u.id);
            let mut res = StatusCode::CREATED.into_response();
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
        Ok(Err(e)) => with_tus_header(map_err(e)),
        Err(_) => with_tus_header(api_error(StatusCode::GATEWAY_TIMEOUT, "UPSTREAM_TIMEOUT", "Timed out.")),
    }
}

/// `HEAD|PATCH|DELETE` tus v1.0.0 offset/append/termination.
#[allow(clippy::too_many_lines)]
pub async fn tus_item(
    app: &App,
    parts: &Parts,
    body: Body,
    id: &Identity,
    project_str: &str,
    upload_str: &str,
) -> Response {
    let (Ok(pid), Ok(uid)) = (Uuid::parse_str(project_str), Uuid::parse_str(upload_str)) else {
        return with_tus_header(bad_id());
    };
    match parts.method {
        Method::HEAD => {
            let Some(calls) = person_calls(&app.0.magpie, id) else {
                return with_tus_header(api_error(StatusCode::UNAUTHORIZED, "NOT_SIGNED_IN", "Not signed in."));
            };
            match tokio::time::timeout(CALL_TIMEOUT, calls.project_upload_get(pid, uid)).await {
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
                Ok(Err(e)) => with_tus_header(map_err(e)),
                Err(_) => with_tus_header(api_error(StatusCode::GATEWAY_TIMEOUT, "UPSTREAM_TIMEOUT", "Timed out.")),
            }
        }
        Method::PATCH => {
            let Some(calls) = person_calls(&app.0.magpie_transfer, id) else {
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
            let q = PatchProjectUploadQuery { offset };
            match tokio::time::timeout(
                Duration::from_secs(120),
                calls.project_upload_patch(pid, uid, &q, reqwest::Body::wrap_stream(stream)),
            )
            .await
            {
                Ok(Ok(u)) => {
                    let mut res = StatusCode::NO_CONTENT.into_response();
                    let h = res.headers_mut();
                    h.insert("tus-resumable", HeaderValue::from_static(TUS_VERSION));
                    if let Ok(v) = HeaderValue::from_str(&u.offset.to_string()) {
                        h.insert("upload-offset", v);
                    }
                    res
                }
                Ok(Err(e)) => with_tus_header(map_err(e)),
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
            match tokio::time::timeout(CALL_TIMEOUT, calls.project_upload_delete(pid, uid)).await {
                Ok(Ok(())) => with_tus_header(StatusCode::NO_CONTENT.into_response()),
                Ok(Err(e)) => with_tus_header(map_err(e)),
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

fn share_link_json(id: &str, created_at: magpie_api::Timestamp) -> serde_json::Value {
    json!({"id": id, "url": format!("/p/{id}"), "createdAt": created_at})
}

/// `GET|POST` snapshot shares of a project.
pub async fn project_shares(app: &App, method: &Method, id: &Identity, raw_id: &str) -> Response {
    let Ok(pid) = Uuid::parse_str(raw_id) else {
        return bad_id();
    };
    let Some(calls) = person_calls(&app.0.magpie, id) else {
        return api_error(StatusCode::UNAUTHORIZED, "NOT_SIGNED_IN", "Not signed in.");
    };
    match *method {
        Method::GET => match tokio::time::timeout(CALL_TIMEOUT, calls.list_project_shares(pid)).await {
            Ok(Ok(list)) => {
                let shares: Vec<_> = list
                    .shares
                    .iter()
                    .map(|s| share_link_json(&s.id, s.created_at))
                    .collect();
                json(StatusCode::OK, &json!({"shares": shares}))
            }
            Ok(Err(e)) => map_err(e),
            Err(_) => api_error(StatusCode::GATEWAY_TIMEOUT, "UPSTREAM_TIMEOUT", "Timed out."),
        },
        Method::POST => match tokio::time::timeout(Duration::from_secs(60), calls.create_project_share(pid)).await {
            Ok(Ok(s)) => json(StatusCode::CREATED, &share_link_json(&s.id, s.created_at)),
            Ok(Err(e)) => map_err(e),
            Err(_) => api_error(StatusCode::GATEWAY_TIMEOUT, "UPSTREAM_TIMEOUT", "Timed out."),
        },
        _ => api_error(
            StatusCode::METHOD_NOT_ALLOWED,
            "METHOD_NOT_ALLOWED",
            "Method not allowed.",
        ),
    }
}

/// `GET|DELETE` a project snapshot share.
pub async fn project_share_item(app: &App, method: &Method, id: &Identity, share_id: &str) -> Response {
    if !valid_share_id(share_id) {
        return api_error(StatusCode::NOT_FOUND, "SHARE_NOT_FOUND", "Share not found.");
    }
    let Some(calls) = person_calls(&app.0.magpie, id) else {
        return api_error(StatusCode::UNAUTHORIZED, "NOT_SIGNED_IN", "Not signed in.");
    };
    match *method {
        Method::GET => match tokio::time::timeout(CALL_TIMEOUT, calls.get_project_share(share_id)).await {
            Ok(Ok(view)) => json_ok(StatusCode::OK, &view),
            Ok(Err(e)) => map_err(e),
            Err(_) => api_error(StatusCode::GATEWAY_TIMEOUT, "UPSTREAM_TIMEOUT", "Timed out."),
        },
        Method::DELETE => match tokio::time::timeout(CALL_TIMEOUT, calls.revoke_project_share(share_id)).await {
            Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
            Ok(Err(e)) => map_err(e),
            Err(_) => api_error(StatusCode::GATEWAY_TIMEOUT, "UPSTREAM_TIMEOUT", "Timed out."),
        },
        _ => api_error(
            StatusCode::METHOD_NOT_ALLOWED,
            "METHOD_NOT_ALLOWED",
            "Method not allowed.",
        ),
    }
}

/// `GET|HEAD` raw file download from a project snapshot share.
pub async fn project_share_files_raw(
    app: &App,
    parts: &Parts,
    id: &Identity,
    share_id: &str,
    query: Option<&str>,
) -> Response {
    if !valid_share_id(share_id) {
        return api_error(StatusCode::NOT_FOUND, "SHARE_NOT_FOUND", "Share not found.");
    }
    let q = match parse_raw_query(query) {
        Ok(q) => q,
        Err(r) => return *r,
    };
    let Some(calls) = person_calls(&app.0.magpie_transfer, id) else {
        return api_error(StatusCode::UNAUTHORIZED, "NOT_SIGNED_IN", "Not signed in.");
    };
    let guard = app.0.transfers.guard();
    match tokio::time::timeout(
        FIRST_BYTE,
        calls.project_share_file_get_relay(share_id, &q, &forwarded(&parts.headers)),
    )
    .await
    {
        Ok(Ok(res)) => relay(res, guard, None),
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "project share file get: magpie failed");
            api_error(
                StatusCode::BAD_GATEWAY,
                "UPSTREAM_UNAVAILABLE",
                "The file could not be fetched.",
            )
        }
        Err(_) => api_error(
            StatusCode::GATEWAY_TIMEOUT,
            "UPSTREAM_TIMEOUT",
            "The file could not be fetched.",
        ),
    }
}

/// `POST` copy a project snapshot share into a new personal project.
pub async fn project_share_copy(app: &App, id: &Identity, share_id: &str) -> Response {
    if !valid_share_id(share_id) {
        return api_error(StatusCode::NOT_FOUND, "SHARE_NOT_FOUND", "Share not found.");
    }
    let Some(calls) = person_calls(&app.0.magpie, id) else {
        return api_error(StatusCode::UNAUTHORIZED, "NOT_SIGNED_IN", "Not signed in.");
    };
    match tokio::time::timeout(Duration::from_secs(60), calls.copy_project_share(share_id)).await {
        Ok(Ok(p)) => json_ok(StatusCode::CREATED, &p),
        Ok(Err(e)) => map_err(e),
        Err(_) => api_error(StatusCode::GATEWAY_TIMEOUT, "UPSTREAM_TIMEOUT", "Timed out."),
    }
}
