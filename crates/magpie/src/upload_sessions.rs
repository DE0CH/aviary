//! Resumable chunked chat upload sessions (`POST`/`GET`/`PATCH`/`DELETE /v1/uploads/sessions`).
//!
//! Stateless across `magpie` replicas: each session's byte offset, incremental SHA-256 state ([`ResumableSha256`]),
//! uploaded S3 multipart part list, and any `< 5 MiB` pending tail live in Postgres (`upload_sessions`).
//!
//! - Chunks ≥ 5 MiB (S3's minimum non-final part size) flush directly as S3 multipart parts under `uploads-wip/<id>`,
//!   holding at most one chunk in memory under `BODY_MEMORY_BYTES`.
//! - On the final byte:
//!   - If no S3 multipart part was created yet (small file uploaded in `< 5 MiB` pieces or 0 bytes), the bytes go
//!     directly to `blobs/<first2>/<sha256>` via [`blobs::Blobs::put_bytes`].
//!   - Otherwise, any remaining tail is uploaded as the final S3 part, `CompleteMultipartUpload` seals `uploads-wip/<id>`,
//!     [`blobs::Blobs::put_from_wip`] server-side copies it into `blobs/<first2>/<sha256>` (skipped when deduplicated),
//!     and `uploads-wip/<id>` is deleted after commit.

use aviary_pg::Pool;
use axum::body::{Body, Bytes};
use magpie_api::errors::ErrorCode;
use magpie_api::ops::ViewAsEvent;
use magpie_api::uploads::{
    CreateUploadSessionRequest, PatchUploadSessionQuery, UPLOAD_SESSION_CHUNK_MAX_BYTES, UPLOAD_SESSION_MAX_BYTES,
    UploadResponse, UploadSession,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::app::Magpie;
use crate::blobs::sha256_state::ResumableSha256;
use crate::blobs::{self, RawBlob, SharedLock, store};
use crate::conversations::{Person, ensure_person};
use crate::error::{Error, Result};
use crate::files::{raw_facts, read_body_held};
use crate::limits;
use crate::uploads::mime_of;
use crate::viewas;

/// One uploaded S3 multipart part persisted in `upload_sessions.parts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Part {
    n: i32,
    etag: String,
}

struct SessionRow {
    id: Uuid,
    name: String,
    mime: String,
    length: u64,
    bytes_received: u64,
    s3_key: String,
    s3_upload_id: Option<String>,
    parts: Vec<Part>,
    tail: Vec<u8>,
    sha256_state: Vec<u8>,
    completed_upload_id: Option<Uuid>,
}

fn clean_name(raw: &str) -> Result<String> {
    let name: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c == '/' || c == '\\' || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    if name.is_empty() || name.len() > 255 {
        return Err(Error::bad_request("upload name must be 1-255 bytes"));
    }
    Ok(name)
}

fn initial_mime(name: &str, content_type: &str) -> String {
    mime_of(&[], name, content_type)
}

async fn load_upload_response(pool: &Pool, upload_id: Uuid) -> Result<Option<UploadResponse>> {
    let conn = pool.get().await?;
    let row = conn
        .query_opt(
            "select id, name, size, mime, width, height from uploads where id = $1",
            &[&upload_id],
        )
        .await?;
    Ok(row.map(|r| {
        let id: Uuid = r.get(0);
        let name: String = r.get(1);
        let size = u64::try_from(r.get::<_, i64>(2)).unwrap_or(0);
        let mime_type: String = r.get(3);
        let width = r.get::<_, Option<i32>>(4).and_then(|v| u32::try_from(v).ok());
        let height = r.get::<_, Option<i32>>(5).and_then(|v| u32::try_from(v).ok());
        UploadResponse {
            upload_id: id,
            path: format!("uploads/{id}/{name}"),
            name,
            size,
            mime_type,
            width,
            height,
        }
    }))
}

async fn load_session(pool: &Pool, person: &str, id: Uuid) -> Result<SessionRow> {
    let conn = pool.get().await?;
    let row = conn
        .query_opt(
            "select id, name, mime, length, bytes_received, s3_key, s3_upload_id, parts, tail, sha256_state,
                    completed_upload_id
             from upload_sessions
             where id = $1 and person = $2",
            &[&id, &person],
        )
        .await?
        .ok_or_else(Error::not_found)?;
    let parts_val: serde_json::Value = row.get(7);
    let parts: Vec<Part> = serde_json::from_value(parts_val)
        .map_err(|e| Error::Internal(format!("upload_sessions.parts corrupt: {e}")))?;
    Ok(SessionRow {
        id: row.get(0),
        name: row.get(1),
        mime: row.get(2),
        length: u64::try_from(row.get::<_, i64>(3)).unwrap_or(0),
        bytes_received: u64::try_from(row.get::<_, i64>(4)).unwrap_or(0),
        s3_key: row.get(5),
        s3_upload_id: row.get(6),
        parts,
        tail: row.get(8),
        sha256_state: row.get(9),
        completed_upload_id: row.get(10),
    })
}

/// `POST /v1/uploads/sessions`: opens a new resumable upload session (immediately commits 0-byte uploads).
///
/// # Errors
/// 400 `bad_request`, 413 `too_large`, 503 `unavailable`; a statement error.
pub async fn create(app: &Magpie, person: &Person, req: &CreateUploadSessionRequest) -> Result<UploadSession> {
    if req.length > UPLOAD_SESSION_MAX_BYTES {
        return Err(Error::code(
            ErrorCode::TooLarge,
            format!("upload exceeds {} GiB limit", UPLOAD_SESSION_MAX_BYTES >> 30),
        ));
    }
    let name = clean_name(&req.name)?;
    let mime = initial_mime(&name, &req.content_type);
    let id = Uuid::now_v7();
    let s3_key = store::upload_wip_key(id);
    let len_i = i64::try_from(req.length).unwrap_or(i64::MAX);
    let state_bytes = ResumableSha256::new().to_bytes().to_vec();

    if req.length == 0 {
        let (sha, lock) = app.blobs.put_bytes(&app.pool, Bytes::new()).await?;
        let facts = raw_facts(sha, &[], Some(&mime));
        let upload_id = Uuid::now_v7();
        let (name_r, mime_r, s3_key_r, state_r, facts_r, lock_r) = (&name, &mime, &s3_key, &state_bytes, &facts, &lock);
        let r = aviary_pg::tx!(&app.pool, |t| -> Result<()> {
            ensure_person(t, &person.email).await?;
            blobs::record_stored(t, facts_r).await?;
            t.execute(
                "insert into uploads (id, person, role, name, mime, size, blob, model_blob, width, height)
                 values ($1, $2, 'file', $3, $4, 0, $5, null, null, null)",
                &[&upload_id, &person.email, name_r, mime_r, &sha.as_slice()],
            )
            .await?;
            blobs::reference(t, upload_id, "upload", &sha).await?;
            t.execute(
                "insert into upload_sessions
                 (id, person, name, mime, length, bytes_received, s3_key, sha256_state, completed_upload_id)
                 values ($1, $2, $3, $4, 0, 0, $5, $6, $7)",
                &[&id, &person.email, name_r, mime_r, s3_key_r, state_r, &upload_id],
            )
            .await?;
            viewas::record(t, person, ViewAsEvent::Upload, None, None, Some(0)).await?;
            lock_r.check(t).await
        })
        .await;
        lock.release().await;
        r?;
        return Ok(UploadSession {
            id,
            name: name.clone(),
            length: 0,
            offset: 0,
            completed: true,
            upload: Some(UploadResponse {
                upload_id,
                path: format!("uploads/{upload_id}/{name}"),
                name,
                size: 0,
                mime_type: mime,
                width: None,
                height: None,
            }),
        });
    }

    let (name_r, mime_r, s3_key_r, state_r) = (&name, &mime, &s3_key, &state_bytes);
    aviary_pg::tx!(&app.pool, |t| -> Result<()> {
        ensure_person(t, &person.email).await?;
        t.execute(
            "insert into upload_sessions (id, person, name, mime, length, bytes_received, s3_key, sha256_state)
             values ($1, $2, $3, $4, $5, 0, $6, $7)",
            &[&id, &person.email, name_r, mime_r, &len_i, s3_key_r, state_r],
        )
        .await?;
        Ok(())
    })
    .await?;

    Ok(UploadSession {
        id,
        name,
        length: req.length,
        offset: 0,
        completed: false,
        upload: None,
    })
}

/// `GET /v1/uploads/sessions/{uploadId}`: returns the persisted offset and, when finished, the upload reference.
///
/// # Errors
/// 404, a statement error.
pub async fn get(app: &Magpie, person: &Person, id: Uuid) -> Result<UploadSession> {
    let s = load_session(&app.pool, &person.email, id).await?;
    let upload = match s.completed_upload_id {
        Some(uid) => load_upload_response(&app.pool, uid).await?,
        None => None,
    };
    Ok(UploadSession {
        id: s.id,
        name: s.name,
        length: s.length,
        offset: s.bytes_received,
        completed: s.completed_upload_id.is_some(),
        upload,
    })
}

/// Pure helper deciding whether `combined_len` bytes should be flushed to S3 as a multipart part right now.
#[must_use]
pub fn should_flush_part(combined_len: usize, new_offset: u64, total_length: u64, has_parts: bool) -> bool {
    if new_offset < total_length {
        combined_len >= limits::UPLOAD_SESSION_PART_MIN
    } else {
        has_parts && combined_len > 0
    }
}

/// `PATCH /v1/uploads/sessions/{uploadId}?offset=`: appends a chunk, flushing ≥ 5 MiB buffers to S3 Multipart
/// and finalizing atomically on the last byte.
///
/// # Errors
/// 400, 404, 409 `offset_mismatch`, 413 `too_large`, 503 `unavailable`; a statement error.
#[allow(clippy::too_many_lines)] // sequential resumable-chunk steps with explicit cleanup
pub async fn patch(
    app: &Magpie,
    person: &Person,
    id: Uuid,
    q: &PatchUploadSessionQuery,
    body: Body,
) -> Result<UploadSession> {
    let s = load_session(&app.pool, &person.email, id).await?;
    if let Some(uid) = s.completed_upload_id {
        if q.offset == s.length {
            let upload = load_upload_response(&app.pool, uid).await?;
            return Ok(UploadSession {
                id: s.id,
                name: s.name,
                length: s.length,
                offset: s.length,
                completed: true,
                upload,
            });
        }
        return Err(Error::code(
            ErrorCode::OffsetMismatch,
            format!("expected offset {}, got {}", s.length, q.offset),
        ));
    }
    if s.bytes_received != q.offset {
        return Err(Error::code(
            ErrorCode::OffsetMismatch,
            format!("expected offset {}, got {}", s.bytes_received, q.offset),
        ));
    }

    let (chunk, _held) = read_body_held(app, body, UPLOAD_SESSION_CHUNK_MAX_BYTES).await?;
    let chunk_len = u64::try_from(chunk.len()).unwrap_or(u64::MAX);
    let new_offset = s
        .bytes_received
        .checked_add(chunk_len)
        .ok_or_else(|| Error::code(ErrorCode::TooLarge, "upload offset overflow"))?;
    if new_offset > s.length {
        return Err(Error::code(ErrorCode::TooLarge, "chunk exceeds declared upload length"));
    }
    if chunk_len == 0 {
        return Ok(UploadSession {
            id: s.id,
            name: s.name,
            length: s.length,
            offset: s.bytes_received,
            completed: false,
            upload: None,
        });
    }

    let mime = if s.bytes_received == 0 {
        mime_of(&chunk, &s.name, &s.mime)
    } else {
        s.mime.clone()
    };
    let mut hasher = ResumableSha256::from_bytes(&s.sha256_state)
        .ok_or_else(|| Error::Internal("upload_sessions.sha256_state corrupt".into()))?;
    hasher.update(&chunk);

    // Combine any < 5 MiB tail with the incoming chunk (only allocates a copy when tail is non-empty).
    let combined: Bytes = if s.tail.is_empty() {
        chunk
    } else {
        let mut buf = Vec::with_capacity(s.tail.len() + chunk.len());
        buf.extend_from_slice(&s.tail);
        buf.extend_from_slice(&chunk);
        Bytes::from(buf)
    };

    let mut s3_upload_id = s.s3_upload_id.clone();
    let mut created_multipart = false;
    let mut parts = s.parts.clone();
    let mut new_tail: Vec<u8> = Vec::new();

    if should_flush_part(combined.len(), new_offset, s.length, !parts.is_empty()) {
        let uid_s3 = if let Some(u) = &s3_upload_id {
            u.clone()
        } else {
            let u = app
                .blobs
                .bucket
                .create_multipart(&s.s3_key, Some(&mime))
                .await
                .map_err(|e| blobs::unavailable(&e))?;
            s3_upload_id = Some(u.clone());
            created_multipart = true;
            u
        };
        let part_no = i32::try_from(parts.len() + 1)
            .map_err(|_| Error::code(ErrorCode::TooLarge, "too many multipart upload parts"))?;
        if part_no > 10_000 {
            return Err(Error::code(ErrorCode::TooLarge, "too many multipart upload parts"));
        }
        let etag = match app
            .blobs
            .bucket
            .upload_part(&s.s3_key, &uid_s3, part_no, combined.clone())
            .await
        {
            Ok(e) => e,
            Err(e) => {
                if created_multipart {
                    let _ = app.blobs.bucket.abort_multipart(&s.s3_key, &uid_s3).await;
                }
                return Err(blobs::unavailable(&e));
            }
        };
        parts.push(Part { n: part_no, etag });
    } else if new_offset < s.length {
        new_tail = combined.to_vec();
    }

    // Intermediate chunk: persist new offset, state, parts, and tail with optimistic concurrency check.
    if new_offset < s.length {
        let next_state = hasher.to_bytes().to_vec();
        let parts_json = serde_json::to_value(&parts).unwrap_or_else(|_| serde_json::json!([]));
        let old_off_i = i64::try_from(s.bytes_received).unwrap_or(i64::MAX);
        let new_off_i = i64::try_from(new_offset).unwrap_or(i64::MAX);
        let updated = app
            .pool
            .get()
            .await?
            .execute(
                "update upload_sessions
                 set bytes_received = $3, s3_upload_id = $4, parts = $5, tail = $6, sha256_state = $7, mime = $8,
                     updated_at = now()
                 where id = $1 and person = $2 and bytes_received = $9 and completed_upload_id is null",
                &[
                    &id,
                    &person.email,
                    &new_off_i,
                    &s3_upload_id,
                    &parts_json,
                    &new_tail,
                    &next_state,
                    &mime,
                    &old_off_i,
                ],
            )
            .await?;
        if updated == 0 {
            if created_multipart && let Some(u) = &s3_upload_id {
                let _ = app.blobs.bucket.abort_multipart(&s.s3_key, u).await;
            }
            return Err(Error::code(
                ErrorCode::OffsetMismatch,
                "concurrent chunk updated upload offset",
            ));
        }
        return Ok(UploadSession {
            id: s.id,
            name: s.name,
            length: s.length,
            offset: new_offset,
            completed: false,
            upload: None,
        });
    }

    // Final byte arrived: finalize S3 object, promote to content-addressed blob key, and commit upload row.
    let sha = hasher.finalize();
    let used_multipart = !parts.is_empty();
    let lock: SharedLock = if used_multipart {
        let uid_s3 = s3_upload_id
            .as_deref()
            .ok_or_else(|| Error::Internal("multipart parts without s3_upload_id".into()))?;
        let part_list: Vec<(i32, String)> = parts.iter().map(|p| (p.n, p.etag.clone())).collect();
        app.blobs
            .bucket
            .complete_multipart(&s.s3_key, uid_s3, &part_list)
            .await
            .map_err(|e| blobs::unavailable(&e))?;
        app.blobs.put_from_wip(&app.pool, sha, &s.s3_key, s.length).await?
    } else {
        let (computed_sha, lock) = app.blobs.put_bytes(&app.pool, combined).await?;
        debug_assert_eq!(computed_sha, sha);
        lock
    };

    let size_i = i64::try_from(s.length).unwrap_or(i64::MAX);
    let old_off_i = i64::try_from(s.bytes_received).unwrap_or(i64::MAX);
    let kind_str = if mime.starts_with("image/") || mime == "application/pdf" {
        "media"
    } else {
        "file"
    };
    let facts = RawBlob {
        sha,
        size: size_i,
        kind: kind_str,
        mime: Some(mime.clone()),
        width: None,
        height: None,
    };
    let upload_id = Uuid::now_v7();
    let parts_json = serde_json::to_value(&parts).unwrap_or_else(|_| serde_json::json!([]));
    let final_state = [0u8; crate::blobs::sha256_state::STATE_BYTES].to_vec();
    let (name_r, mime_r, facts_r, parts_r, state_r, lock_r, s3_uid_r) =
        (&s.name, &mime, &facts, &parts_json, &final_state, &lock, &s3_upload_id);

    let r = aviary_pg::tx!(&app.pool, |t| -> Result<bool> {
        ensure_person(t, &person.email).await?;
        // Lock the session row first to guard against a concurrent final PATCH.
        let claimed = t
            .query_opt(
                "select completed_upload_id, bytes_received from upload_sessions
                 where id = $1 and person = $2 for update",
                &[&id, &person.email],
            )
            .await?;
        let Some(row) = claimed else {
            return Err(Error::not_found());
        };
        if row.get::<_, Option<Uuid>>(0).is_some() || row.get::<_, i64>(1) != old_off_i {
            return Ok(false);
        }
        blobs::record_stored(t, facts_r).await?;
        t.execute(
            "insert into uploads (id, person, role, name, mime, size, blob, model_blob, width, height)
             values ($1, $2, 'file', $3, $4, $5, $6, null, null, null)",
            &[&upload_id, &person.email, name_r, mime_r, &size_i, &sha.as_slice()],
        )
        .await?;
        blobs::reference(t, upload_id, "upload", &sha).await?;
        t.execute(
            "update upload_sessions
             set bytes_received = $3, s3_upload_id = $4, parts = $5, tail = ''::bytea, sha256_state = $6, mime = $7,
                 completed_upload_id = $8, updated_at = now()
             where id = $1 and person = $2",
            &[
                &id,
                &person.email,
                &size_i,
                s3_uid_r,
                parts_r,
                state_r,
                mime_r,
                &upload_id,
            ],
        )
        .await?;
        viewas::record(t, person, ViewAsEvent::Upload, None, None, Some(s.length)).await?;
        lock_r.check(t).await?;
        Ok(true)
    })
    .await;
    lock.release().await;

    if used_multipart {
        let _ = app.blobs.bucket.delete(&s.s3_key).await;
    }

    let won = r?;
    if !won {
        return Err(Error::code(
            ErrorCode::OffsetMismatch,
            "concurrent chunk completed upload session",
        ));
    }

    Ok(UploadSession {
        id: s.id,
        name: s.name.clone(),
        length: s.length,
        offset: s.length,
        completed: true,
        upload: Some(UploadResponse {
            upload_id,
            path: format!("uploads/{upload_id}/{}", s.name),
            name: s.name,
            size: s.length,
            mime_type: mime,
            width: None,
            height: None,
        }),
    })
}

/// `DELETE /v1/uploads/sessions/{uploadId}`: cancels an in-flight upload session and cleans up S3 multipart state.
///
/// # Errors
/// 404, a statement error.
pub async fn delete(app: &Magpie, person: &Person, id: Uuid) -> Result<()> {
    let conn = app.pool.get().await?;
    let row = conn
        .query_opt(
            "delete from upload_sessions
             where id = $1 and person = $2
             returning s3_key, s3_upload_id, completed_upload_id",
            &[&id, &person.email],
        )
        .await?
        .ok_or_else(Error::not_found)?;
    let s3_key: String = row.get(0);
    let s3_upload_id: Option<String> = row.get(1);
    let completed: Option<Uuid> = row.get(2);
    drop(conn);
    if completed.is_none() {
        if let Some(uid) = s3_upload_id {
            let _ = app.blobs.bucket.abort_multipart(&s3_key, &uid).await;
        }
        let _ = app.blobs.bucket.delete(&s3_key).await;
    }
    Ok(())
}

/// Sweeps expired `upload_sessions` older than `age`, aborting any open S3 multipart uploads.
///
/// # Errors
/// When a statement fails.
pub async fn expire_stale(pool: &Pool, blobs: &blobs::Blobs, age: std::time::Duration) -> Result<u64> {
    let secs = age.as_secs_f64();
    let conn = pool.get().await?;
    let rows = conn
        .query(
            "delete from upload_sessions
             where updated_at < now() - make_interval(secs => $1)
             returning s3_key, s3_upload_id, completed_upload_id",
            &[&secs],
        )
        .await?;
    drop(conn);
    let count = u64::try_from(rows.len()).unwrap_or(0);
    for r in rows {
        let s3_key: String = r.get(0);
        let s3_upload_id: Option<String> = r.get(1);
        let completed: Option<Uuid> = r.get(2);
        if completed.is_none() {
            if let Some(uid) = s3_upload_id {
                let _ = blobs.bucket.abort_multipart(&s3_key, &uid).await;
            }
            let _ = blobs.bucket.delete(&s3_key).await;
        }
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flush_policy_respects_s3_5mib_minimum() {
        let five_mib = limits::UPLOAD_SESSION_PART_MIN;
        // Intermediate chunks flush only once >= 5 MiB.
        assert!(!should_flush_part(
            five_mib - 1,
            (five_mib - 1) as u64,
            100 << 20,
            false
        ));
        assert!(should_flush_part(five_mib, five_mib as u64, 100 << 20, false));
        // Final chunk of a small file with no prior parts does NOT use multipart (goes straight to put_bytes).
        assert!(!should_flush_part(1024, 1024, 1024, false));
        // Final chunk after prior multipart parts DOES flush even if < 5 MiB.
        assert!(should_flush_part(1, (10 << 20) + 1, (10 << 20) + 1, true));
    }

    #[test]
    fn clean_name_strips_path_separators_and_controls() {
        assert_eq!(clean_name("  a/b\\c\0.mp4  ").unwrap(), "a_b_c_.mp4");
        assert!(clean_name("   ").is_err());
        assert!(clean_name(&"x".repeat(256)).is_err());
    }
}
