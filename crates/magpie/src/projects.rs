//! Personal projects/folders with shared `/project` storage (`AGENTS.md`, `MEMORY.md`, uploaded/AI files) and
//! project-scoped past-conversation search for sandboxes.

use aviary_pg::{Pool, Tx};
use axum::body::Body;
use axum::response::Response;
use hermit_api::sandbox::ConversationReleaseReason;
use hermit_api::workspaces::{CloneRequest, EntriesQuery, EntryType, FilesQuery, PROJECT_FILE_MAX_BYTES};
use magpie_api::Timestamp;
use magpie_api::changes::ChangeBody;
use magpie_api::conversations::ListState;
use magpie_api::errors::ErrorCode;
use magpie_api::projects::{
    CreateProjectRequest, CreateProjectUploadRequest, PROJECT_NAME_MAX_CHARS, PatchProjectRequest,
    PatchProjectUploadQuery, Project, ProjectFileEntry, ProjectFilesQuery, ProjectFilesResponse, ProjectList,
    ProjectListQuery, ProjectRawFileQuery, ProjectShareRef, ProjectShareView, ProjectSharesList, ProjectUpload,
    SANDBOX_MESSAGES_DEFAULT, SANDBOX_MESSAGES_MAX, SandboxProjectConversation, SandboxProjectConversations,
    SandboxProjectMessage, SandboxProjectMessages, SandboxProjectMessagesQuery, SandboxProjectSearchRequest,
};
use magpie_api::search::{ConversationSearchRequest, ConversationSearchResponse};
use magpie_api::server::Ctx;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::app::Magpie;
use crate::changes;
use crate::conversations::delete::{ShareRevoke, purge_locked as purge_conversation_locked};
use crate::conversations::{Person, ensure_person};
use crate::error::{Error, Result};
use crate::files::{not_satisfiable, range_of, read_body, relative_path, stream_hermit_download};
use crate::jobs::outbox::{self, Item};
use crate::limits;
use crate::search;
use crate::turns::caller::Sandbox;

fn clean_name(raw: &str) -> Result<String> {
    let trimmed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars = trimmed.chars().count();
    if chars == 0 || chars > PROJECT_NAME_MAX_CHARS {
        return Err(Error::bad_request(format!(
            "project name must be 1-{PROJECT_NAME_MAX_CHARS} characters"
        )));
    }
    Ok(trimmed)
}

fn project_from_row(r: &aviary_pg::Row) -> Project {
    let deleted_at: Option<OffsetDateTime> = r.get("deleted_at");
    Project {
        id: r.get("id"),
        name: r.get("name"),
        created_at: Timestamp(r.get::<_, OffsetDateTime>("created_at")),
        updated_at: Timestamp(r.get::<_, OffsetDateTime>("updated_at")),
        deleted_at: deleted_at.map(Timestamp),
        purge_at: deleted_at.map(|d| Timestamp(d + limits::RECENTLY_DELETED)),
        conversation_count: u64::try_from(r.get::<_, i64>("conversation_count")).unwrap_or(0),
        isolated: r.get("isolated"),
        search_space_id: r.get("search_space_id"),
    }
}

const PROJECT_SELECT: &str = "select p.id, p.name, p.created_at, p.updated_at, p.deleted_at,
    p.isolated, p.search_space_id,
    case when p.deleted_at is null
      then (select count(*) from conversations c where c.project_id = p.id and c.deleted_at is null)
      else (select count(*) from conversations c where c.project_id = p.id and c.deleted_at = p.deleted_at)
    end as conversation_count
  from projects p";

/// `GET /v1/projects`: active or Recently deleted projects of `person`.
///
/// # Errors
/// A statement error.
pub async fn list(app: &Magpie, person: &Person, q: &ProjectListQuery) -> Result<ProjectList> {
    let conn = app.pool.get().await?;
    let sql = match q.state.unwrap_or_default() {
        ListState::Active => format!(
            "{PROJECT_SELECT}
             where p.person = $1 and p.deleted_at is null
             order by p.updated_at desc, p.created_at desc"
        ),
        ListState::Deleted => format!(
            "{PROJECT_SELECT}
             where p.person = $1 and p.deleted_at is not null
             order by p.deleted_at desc, p.id desc"
        ),
    };
    let rows = conn.query(&sql, &[&person.email]).await?;
    Ok(ProjectList {
        projects: rows.iter().map(project_from_row).collect(),
    })
}

/// `GET /v1/projects/{projectId}`.
///
/// # Errors
/// 404 when not owned or deleted; a statement error.
pub async fn get(app: &Magpie, person: &Person, id: Uuid) -> Result<Project> {
    let conn = app.pool.get().await?;
    let row = conn
        .query_opt(
            &format!("{PROJECT_SELECT} where p.id = $1 and p.person = $2 and p.deleted_at is null"),
            &[&id, &person.email],
        )
        .await?
        .ok_or_else(Error::not_found)?;
    Ok(project_from_row(&row))
}

/// `POST /v1/projects`: creates a personal project and ensures its shared folder exists on hermit.
///
/// # Errors
/// 400 `bad_request`, 403 `view_as_read_only`, 503 when hermit cannot create the folder; a statement error.
pub async fn create(app: &Magpie, person: &Person, req: &CreateProjectRequest) -> Result<Project> {
    person.refuse_view_as()?;
    let name = clean_name(&req.name)?;
    let id = Uuid::now_v7();
    let now = OffsetDateTime::now_utc();
    // Make sure hermit's project folder exists before advertising the project so uploads work immediately.
    if let Err(e) = app.hermit.put_project(id).await {
        tracing::warn!(project = %id, error = %e, "hermit put_project failed");
        return Err(Error::code(ErrorCode::Unavailable, "project storage is unavailable"));
    }
    let name_ref = &name;
    let isolated = req.isolated;
    let search_space_id = isolated.then_some(id);
    let project = aviary_pg::tx!(&app.pool, |t| -> Result<Project> {
        ensure_person(t, &person.email).await?;
        t.execute(
            "insert into projects (id, person, name, isolated, search_space_id, created_at, updated_at)
             values ($1, $2, $3, $4, $5, $6, $6)",
            &[&id, &person.email, name_ref, &isolated, &search_space_id, &now],
        )
        .await?;
        let p = Project {
            id,
            name: name_ref.clone(),
            created_at: Timestamp(now),
            updated_at: Timestamp(now),
            deleted_at: None,
            purge_at: None,
            conversation_count: 0,
            isolated,
            search_space_id,
        };
        changes::emit(
            t,
            &person.email,
            id,
            &ChangeBody::ProjectUpserted {
                project: Box::new(p.clone()),
            },
        )
        .await?;
        Ok(p)
    })
    .await?;
    Ok(project)
}

/// `PATCH /v1/projects/{projectId}`: renames a project.
///
/// # Errors
/// 400 `bad_request`, 403 `view_as_read_only`, 404; a statement error.
pub async fn rename(app: &Magpie, person: &Person, id: Uuid, req: &PatchProjectRequest) -> Result<Project> {
    person.refuse_view_as()?;
    let name = clean_name(&req.name)?;
    let now = OffsetDateTime::now_utc();
    let name_ref = &name;
    aviary_pg::tx!(&app.pool, |t| -> Result<Project> {
        let updated = t
            .query_opt(
                "update projects set name = $3, updated_at = $4
                 where id = $1 and person = $2 and deleted_at is null
                 returning id",
                &[&id, &person.email, name_ref, &now],
            )
            .await?;
        if updated.is_none() {
            return Err(Error::not_found());
        }
        let row = t
            .query_one(&format!("{PROJECT_SELECT} where p.id = $1"), &[&id])
            .await?;
        let p = project_from_row(&row);
        changes::emit(
            t,
            &person.email,
            id,
            &ChangeBody::ProjectUpserted {
                project: Box::new(p.clone()),
            },
        )
        .await?;
        Ok(p)
    })
    .await
}

/// `POST /v1/projects/{projectId}/delete`: soft-deletes the project and its active conversations into Recently
/// deleted in one atomic transaction (idempotent). The project's `/project` folder on hermit stays intact until
/// purged so the whole project can be restored within 30 days.
///
/// # Errors
/// 403 `view_as_read_only`, 404; a statement error.
pub async fn delete(app: &Magpie, person: &Person, id: Uuid) -> Result<Project> {
    person.refuse_view_as()?;
    let now = OffsetDateTime::now_utc();
    aviary_pg::tx!(&app.pool, |t| -> Result<Project> {
        let locked = t
            .query_opt(
                "select deleted_at from projects where id = $1 and person = $2 for update",
                &[&id, &person.email],
            )
            .await?
            .ok_or_else(Error::not_found)?;
        let existing_deleted: Option<OffsetDateTime> = locked.get(0);
        if existing_deleted.is_none() {
            t.execute(
                "update projects set deleted_at = $2, updated_at = $2 where id = $1",
                &[&id, &now],
            )
            .await?;
            let conv_rows = t
                .query(
                    "update conversations set deleted_at = $3
                     where project_id = $1 and person = $2 and deleted_at is null
                     returning id",
                    &[&id, &person.email, &now],
                )
                .await?;
            for r in &conv_rows {
                let cid: Uuid = r.get(0);
                outbox::enqueue(
                    t,
                    &Item::ReleaseSandbox {
                        conversation_id: cid,
                        reason: ConversationReleaseReason::Deleted,
                    },
                )
                .await?;
                changes::upserted(t, &person.email, cid).await?;
            }
            changes::emit(t, &person.email, id, &ChangeBody::ProjectRemoved { project_id: id }).await?;
        }
        let row = t
            .query_one(&format!("{PROJECT_SELECT} where p.id = $1"), &[&id])
            .await?;
        Ok(project_from_row(&row))
    })
    .await
}

/// `POST /v1/projects/{projectId}/restore`: restores a project (and all conversations deleted with it) out of
/// Recently deleted in one atomic transaction (idempotent). Conversations deleted individually before the project
/// was deleted remain in Recently deleted.
///
/// # Errors
/// 403 `view_as_read_only`, 404; a statement error.
pub async fn restore(app: &Magpie, person: &Person, id: Uuid) -> Result<Project> {
    person.refuse_view_as()?;
    let now = OffsetDateTime::now_utc();
    aviary_pg::tx!(&app.pool, |t| -> Result<Project> {
        let locked = t
            .query_opt(
                "select deleted_at from projects where id = $1 and person = $2 for update",
                &[&id, &person.email],
            )
            .await?
            .ok_or_else(Error::not_found)?;
        let existing_deleted: Option<OffsetDateTime> = locked.get(0);
        if let Some(proj_deleted_at) = existing_deleted {
            t.execute(
                "update projects set deleted_at = null, updated_at = $2 where id = $1",
                &[&id, &now],
            )
            .await?;
            let conv_rows = t
                .query(
                    "update conversations set deleted_at = null
                     where project_id = $1 and person = $2 and deleted_at = $3
                     returning id",
                    &[&id, &person.email, &proj_deleted_at],
                )
                .await?;
            for r in &conv_rows {
                let cid: Uuid = r.get(0);
                outbox::cancel_deleted_release(t, cid).await?;
                changes::upserted(t, &person.email, cid).await?;
            }
            let row = t
                .query_one(&format!("{PROJECT_SELECT} where p.id = $1"), &[&id])
                .await?;
            let p = project_from_row(&row);
            changes::emit(
                t,
                &person.email,
                id,
                &ChangeBody::ProjectUpserted {
                    project: Box::new(p.clone()),
                },
            )
            .await?;
            return Ok(p);
        }
        let row = t
            .query_one(&format!("{PROJECT_SELECT} where p.id = $1"), &[&id])
            .await?;
        Ok(project_from_row(&row))
    })
    .await
}

/// `DELETE /v1/projects/{projectId}`: permanently purges a project in Recently deleted, together with all of its
/// conversations, shares, and `/project` storage on hermit.
///
/// # Errors
/// 403 `view_as_read_only`, 404, 409 `not_deleted`; a statement error.
pub async fn purge(app: &Magpie, person: &Person, id: Uuid) -> Result<()> {
    person.refuse_view_as()?;
    aviary_pg::tx!(&app.pool, |t| -> Result<()> {
        let locked = t
            .query_opt(
                "select deleted_at from projects where id = $1 and person = $2 for update",
                &[&id, &person.email],
            )
            .await?
            .ok_or_else(Error::not_found)?;
        let existing_deleted: Option<OffsetDateTime> = locked.get(0);
        if existing_deleted.is_none() {
            return Err(Error::code(
                ErrorCode::NotDeleted,
                "only a project in Recently deleted can be deleted for good",
            ));
        }
        purge_locked(t, &person.email, id, ShareRevoke::Deleted).await?;
        Ok(())
    })
    .await
}

/// Permanently removes a locked `project_id` and everything it owns (all conversations, shares, frozen snapshots, and
/// `/project` folder queued via outbox), in `tx`. Returns how many conversations were purged.
///
/// # Errors
/// When a statement fails.
pub async fn purge_locked(tx: &Tx<'_>, person: &str, project_id: Uuid, why: ShareRevoke) -> Result<u64> {
    let convs = tx
        .query(
            "select id from conversations where project_id = $1 order by created_at for update",
            &[&project_id],
        )
        .await?;
    let mut purged_convs = 0u64;
    for r in &convs {
        let cid: Uuid = r.get(0);
        purge_conversation_locked(tx, person, cid, why).await?;
        purged_convs += 1;
    }
    let shares = tx
        .query(
            "delete from project_shares where project_id = $1 returning snapshot_project_id",
            &[&project_id],
        )
        .await?;
    for s in &shares {
        let snapshot_id: Uuid = s.get(0);
        outbox::enqueue(
            tx,
            &Item::DeleteProject {
                project_id: snapshot_id,
            },
        )
        .await?;
    }
    tx.execute("delete from projects where id = $1", &[&project_id]).await?;
    outbox::enqueue(tx, &Item::DeleteProject { project_id }).await?;
    changes::emit(tx, person, project_id, &ChangeBody::ProjectRemoved { project_id }).await?;
    tracing::info!(project = %project_id, conversations = purged_convs, "project purged");
    Ok(purged_convs)
}

/// The 30-day purge for projects in Recently deleted, at most `batch` per pass, each in its own transaction.
///
/// # Errors
/// When a statement fails.
pub async fn purge_due(pool: &Pool, batch: i64) -> Result<usize> {
    let rows = pool
        .get()
        .await?
        .query(
            "select id from projects
             where deleted_at <= now() - interval '30 days'
             order by deleted_at limit $1",
            &[&batch],
        )
        .await?;
    let mut n = 0;
    for r in rows {
        let id: Uuid = r.get(0);
        let purged = aviary_pg::tx!(pool, |t| -> Result<bool> {
            let Some(row) = t
                .query_opt(
                    "select person from projects
                     where id = $1 and deleted_at <= now() - interval '30 days'
                     for update",
                    &[&id],
                )
                .await?
            else {
                return Ok(false);
            };
            let person: String = row.get(0);
            purge_locked(t, &person, id, ShareRevoke::Deleted).await?;
            Ok(true)
        })
        .await?;
        if purged {
            n += 1;
        }
    }
    Ok(n)
}

async fn ensure_owned_project(app: &Magpie, person: &Person, id: Uuid) -> Result<()> {
    let conn = app.pool.get().await?;
    let found = conn
        .query_opt(
            "select 1 from projects where id = $1 and person = $2 and deleted_at is null",
            &[&id, &person.email],
        )
        .await?;
    if found.is_none() {
        return Err(Error::not_found());
    }
    Ok(())
}

/// `GET /v1/projects/{projectId}/files`.
///
/// # Errors
/// 400 `bad_path`, 404, 503; a statement error.
pub async fn files_list(
    app: &Magpie,
    person: &Person,
    id: Uuid,
    q: &ProjectFilesQuery,
) -> Result<ProjectFilesResponse> {
    ensure_owned_project(app, person, id).await?;
    let path = q.path.as_deref().unwrap_or("");
    if !path.is_empty() {
        relative_path(path)?;
    }
    let hq = EntriesQuery {
        path: (!path.is_empty()).then(|| path.to_owned()),
        cursor: q.cursor.clone(),
    };
    let res = match app.hermit.project_entries(id, &hq).await {
        Ok(e) => e,
        Err(e) if e.status() == Some(404) => {
            // A project created before storage existed or empty root: ensure it and return empty.
            let _ = app.hermit.put_project(id).await;
            return Ok(ProjectFilesResponse {
                path: path.to_owned(),
                entries: Vec::new(),
                next_cursor: None,
            });
        }
        Err(e) => {
            tracing::warn!(project = %id, error = %e, "project entries: hermit failed");
            return Err(Error::code(ErrorCode::Unavailable, "project storage is unavailable"));
        }
    };
    let entries = res
        .entries
        .into_iter()
        .map(|e| ProjectFileEntry {
            name: e.name,
            kind: match e.kind {
                EntryType::File => "file",
                EntryType::Dir => "dir",
                EntryType::Symlink => "symlink",
                EntryType::Other => "other",
            }
            .to_owned(),
            size: e.size,
            mtime: Timestamp(e.mtime.datetime()),
        })
        .collect();
    Ok(ProjectFilesResponse {
        path: res.path,
        entries,
        next_cursor: res.next_cursor,
    })
}

fn map_hermit_upload(u: hermit_api::workspaces::ProjectUpload) -> ProjectUpload {
    ProjectUpload {
        id: u.id,
        path: u.path,
        length: u.length,
        offset: u.offset,
        completed: u.completed,
    }
}

fn map_hermit_upload_err(e: &hermit_api::ClientError) -> Error {
    match e.status() {
        Some(400) => Error::code(ErrorCode::BadPath, "invalid project file path"),
        Some(404) => Error::not_found(),
        Some(409) => Error::code(ErrorCode::OffsetMismatch, "upload offset mismatch"),
        Some(413) => Error::code(ErrorCode::TooLarge, "upload exceeds limit"),
        _ => {
            tracing::warn!(error = %e, "project upload: hermit failed");
            Error::code(ErrorCode::Unavailable, "project storage is unavailable")
        }
    }
}

/// `POST /v1/projects/{projectId}/uploads`: starts a resumable chunked project file upload.
///
/// # Errors
/// 400 `bad_path`, 403 `view_as_read_only`, 404, 413 `too_large`, 503.
pub async fn upload_create(
    app: &Magpie,
    person: &Person,
    id: Uuid,
    req: &CreateProjectUploadRequest,
) -> Result<ProjectUpload> {
    person.refuse_view_as()?;
    ensure_owned_project(app, person, id).await?;
    let path = relative_path(&req.path)?;
    let _ = app.hermit.put_project(id).await;
    let hreq = hermit_api::workspaces::CreateProjectUploadRequest {
        path,
        length: req.length,
    };
    app.hermit
        .create_project_upload(id, &hreq)
        .await
        .map(map_hermit_upload)
        .map_err(|e| map_hermit_upload_err(&e))
}

/// `GET /v1/projects/{projectId}/uploads/{uploadId}`: returns persisted byte offset.
///
/// # Errors
/// 404, 503.
pub async fn upload_get(app: &Magpie, person: &Person, id: Uuid, upload_id: Uuid) -> Result<ProjectUpload> {
    ensure_owned_project(app, person, id).await?;
    app.hermit
        .get_project_upload(id, upload_id)
        .await
        .map(map_hermit_upload)
        .map_err(|e| map_hermit_upload_err(&e))
}

/// `PATCH /v1/projects/{projectId}/uploads/{uploadId}?offset=`: streams a chunk straight to hermit.
///
/// # Errors
/// 403 `view_as_read_only`, 404, 409 `offset_mismatch`, 413 `too_large`, 503.
pub async fn upload_patch(
    app: &Magpie,
    person: &Person,
    id: Uuid,
    upload_id: Uuid,
    q: &PatchProjectUploadQuery,
    body: Body,
) -> Result<ProjectUpload> {
    person.refuse_view_as()?;
    ensure_owned_project(app, person, id).await?;
    let stream = body.into_data_stream();
    app.hermit
        .patch_project_upload(id, upload_id, q.offset, reqwest::Body::wrap_stream(stream))
        .await
        .map(map_hermit_upload)
        .map_err(|e| map_hermit_upload_err(&e))
}

/// `DELETE /v1/projects/{projectId}/uploads/{uploadId}`: cancels an in-flight upload.
///
/// # Errors
/// 403 `view_as_read_only`, 404, 503.
pub async fn upload_delete(app: &Magpie, person: &Person, id: Uuid, upload_id: Uuid) -> Result<()> {
    person.refuse_view_as()?;
    ensure_owned_project(app, person, id).await?;
    app.hermit
        .delete_project_upload(id, upload_id)
        .await
        .map_err(|e| map_hermit_upload_err(&e))
}

/// `GET /v1/projects/{projectId}/shares`: live snapshot share links for a project.
///
/// # Errors
/// 404; a statement error.
pub async fn list_shares(app: &Magpie, person: &Person, id: Uuid) -> Result<ProjectSharesList> {
    ensure_owned_project(app, person, id).await?;
    let conn = app.pool.get().await?;
    let rows = conn
        .query(
            "select id, created_at from project_shares
             where project_id = $1 and person = $2 and revoked_at is null
             order by created_at desc",
            &[&id, &person.email],
        )
        .await?;
    let shares = rows
        .iter()
        .map(|r| ProjectShareRef {
            id: r.get("id"),
            created_at: Timestamp(r.get::<_, OffsetDateTime>("created_at")),
        })
        .collect();
    Ok(ProjectSharesList { shares })
}

/// `POST /v1/projects/{projectId}/shares`: freezes a copy-on-write snapshot of `/project` (`AGENTS.md`, `MEMORY.md`,
/// files; never private conversations).
///
/// # Errors
/// 403 `view_as_read_only`, 404, 500 `share_failed`; a statement error.
pub async fn create_share(app: &Magpie, person: &Person, id: Uuid) -> Result<ProjectShareRef> {
    person.refuse_view_as()?;
    let proj = get(app, person, id).await?;
    let _ = app.hermit.put_project(id).await;
    let share_id = crate::shares::new_id()?;
    let snapshot_id = Uuid::now_v7();
    if let Err(e) = app.hermit.clone_project(snapshot_id, &CloneRequest { from: id }).await {
        tracing::warn!(project = %id, snapshot = %snapshot_id, error = %e, "hermit clone_project failed");
        return Err(Error::code(ErrorCode::ShareFailed, "the project could not be shared"));
    }
    let now = OffsetDateTime::now_utc();
    let conn = app.pool.get().await?;
    if let Err(e) = conn
        .execute(
            "insert into project_shares (id, project_id, person, name, snapshot_project_id, created_at)
             values ($1, $2, $3, $4, $5, $6)",
            &[&share_id, &id, &person.email, &proj.name, &snapshot_id, &now],
        )
        .await
    {
        let _ = app.hermit.delete_project(snapshot_id).await;
        return Err(e.into());
    }
    Ok(ProjectShareRef {
        id: share_id,
        created_at: Timestamp(now),
    })
}

async fn read_optional_doc(app: &Magpie, pid: Uuid, name: &str) -> Option<String> {
    let fq = FilesQuery { path: name.to_owned() };
    let dl = app.hermit.project_file(pid, &fq, None).await.ok()?;
    let bytes = dl.bytes().await.ok()?;
    if bytes.len() > 256 * 1024 {
        return Some(String::from_utf8_lossy(&bytes[..256 * 1024]).into_owned());
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// `GET /v1/project-shares/{shareId}`: read-only preview of a shared project snapshot.
///
/// # Errors
/// 404, 503; a statement error.
pub async fn get_share(app: &Magpie, person: &Person, share_id: &str) -> Result<ProjectShareView> {
    let conn = app.pool.get().await?;
    let row = conn
        .query_opt(
            "select ps.id, ps.person, ps.name, ps.snapshot_project_id, ps.created_at
             from project_shares ps
             join projects p on p.id = ps.project_id and p.deleted_at is null
             where ps.id = $1 and ps.revoked_at is null",
            &[&share_id],
        )
        .await?
        .ok_or_else(Error::not_found)?;
    let owner: String = row.get("person");
    let snapshot_id: Uuid = row.get("snapshot_project_id");
    let entries_res = app
        .hermit
        .project_entries(snapshot_id, &EntriesQuery::default())
        .await
        .map_err(|e| {
            tracing::warn!(share = %share_id, error = %e, "project share entries failed");
            Error::code(ErrorCode::Unavailable, "project share storage is unavailable")
        })?;
    let files: Vec<ProjectFileEntry> = entries_res
        .entries
        .into_iter()
        .map(|e| ProjectFileEntry {
            name: e.name,
            kind: match e.kind {
                EntryType::File => "file",
                EntryType::Dir => "dir",
                EntryType::Symlink => "symlink",
                EntryType::Other => "other",
            }
            .to_owned(),
            size: e.size,
            mtime: Timestamp(e.mtime.datetime()),
        })
        .collect();
    let has_agents = files.iter().any(|f| f.name == "AGENTS.md" && f.kind == "file");
    let has_memory = files.iter().any(|f| f.name == "MEMORY.md" && f.kind == "file");
    let instructions = if has_agents {
        read_optional_doc(app, snapshot_id, "AGENTS.md").await
    } else {
        None
    };
    let memory = if has_memory {
        read_optional_doc(app, snapshot_id, "MEMORY.md").await
    } else {
        None
    };
    Ok(ProjectShareView {
        id: row.get("id"),
        name: row.get("name"),
        owner_name: crate::shares::local_part(&owner).to_owned(),
        is_owner: owner == person.email,
        created_at: Timestamp(row.get::<_, OffsetDateTime>("created_at")),
        instructions,
        memory,
        files,
    })
}

/// `DELETE /v1/project-shares/{shareId}`: revokes a project share link (owner only).
///
/// # Errors
/// 403 `view_as_read_only`, 404; a statement error.
pub async fn revoke_share(app: &Magpie, person: &Person, share_id: &str) -> Result<()> {
    person.refuse_view_as()?;
    let conn = app.pool.get().await?;
    let row = conn
        .query_opt(
            "update project_shares set revoked_at = now()
             where id = $1 and person = $2 and revoked_at is null
             returning snapshot_project_id",
            &[&share_id, &person.email],
        )
        .await?
        .ok_or_else(Error::not_found)?;
    let snapshot_id: Uuid = row.get("snapshot_project_id");
    let _ = app.hermit.delete_project(snapshot_id).await;
    Ok(())
}

/// `GET /v1/project-shares/{shareId}/files/raw`: streams a file from the frozen project share snapshot.
///
/// # Errors
/// 400 `bad_path`, 404, 503; a statement error.
pub async fn share_file_get(app: &Magpie, ctx: &Ctx, share_id: &str, q: &ProjectRawFileQuery) -> Result<Response> {
    let conn = app.pool.get().await?;
    let row = conn
        .query_opt(
            "select ps.snapshot_project_id
             from project_shares ps
             join projects p on p.id = ps.project_id and p.deleted_at is null
             where ps.id = $1 and ps.revoked_at is null",
            &[&share_id],
        )
        .await?
        .ok_or_else(Error::not_found)?;
    let snapshot_id: Uuid = row.get("snapshot_project_id");
    let path = relative_path(&q.path)?;
    let fq = FilesQuery { path: path.clone() };
    let dl = match app.hermit.project_file(snapshot_id, &fq, range_of(ctx)).await {
        Ok(d) => d,
        Err(e) => {
            return match e.status() {
                Some(404 | 409) => Err(Error::not_found()),
                Some(416) => Ok(not_satisfiable(0)),
                _ => {
                    tracing::warn!(share = %share_id, error = %e, "project share file get: hermit failed");
                    Err(Error::code(
                        ErrorCode::Unavailable,
                        "project share storage is unavailable",
                    ))
                }
            };
        }
    };
    Ok(stream_hermit_download(&path, q.inline, dl))
}

/// `POST /v1/project-shares/{shareId}/copy`: clones a project share snapshot into a brand-new personal project
/// owned by the caller (with 0 conversations).
///
/// # Errors
/// 403 `view_as_read_only`, 404, 500 `continue_failed`; a statement error.
pub async fn copy_share(app: &Magpie, person: &Person, share_id: &str) -> Result<Project> {
    person.refuse_view_as()?;
    let conn = app.pool.get().await?;
    let row = conn
        .query_opt(
            "select ps.name, ps.snapshot_project_id
             from project_shares ps
             join projects p on p.id = ps.project_id and p.deleted_at is null
             where ps.id = $1 and ps.revoked_at is null",
            &[&share_id],
        )
        .await?
        .ok_or_else(Error::not_found)?;
    let name: String = row.get("name");
    let snapshot_id: Uuid = row.get("snapshot_project_id");
    let new_id = Uuid::now_v7();
    if let Err(e) = app
        .hermit
        .clone_project(new_id, &CloneRequest { from: snapshot_id })
        .await
    {
        tracing::warn!(share = %share_id, target = %new_id, error = %e, "copy_share clone_project failed");
        return Err(Error::code(
            ErrorCode::ContinueFailed,
            "the shared project could not be copied",
        ));
    }
    let now = OffsetDateTime::now_utc();
    let name_ref = &name;
    let created = aviary_pg::tx!(&app.pool, |t| -> Result<Project> {
        ensure_person(t, &person.email).await?;
        t.execute(
            "insert into projects (id, person, name, created_at, updated_at) values ($1, $2, $3, $4, $4)",
            &[&new_id, &person.email, name_ref, &now],
        )
        .await?;
        let p = Project {
            id: new_id,
            name: name_ref.clone(),
            created_at: Timestamp(now),
            updated_at: Timestamp(now),
            deleted_at: None,
            purge_at: None,
            conversation_count: 0,
            isolated: false,
            search_space_id: None,
        };
        changes::emit(
            t,
            &person.email,
            new_id,
            &ChangeBody::ProjectUpserted {
                project: Box::new(p.clone()),
            },
        )
        .await?;
        Ok(p)
    })
    .await;
    match created {
        Ok(p) => Ok(p),
        Err(e) => {
            let _ = app.hermit.delete_project(new_id).await;
            Err(e)
        }
    }
}

/// `GET /v1/projects/{projectId}/files/raw`.
///
/// # Errors
/// 400 `bad_path`, 404, 503; a statement error.
pub async fn file_get(app: &Magpie, ctx: &Ctx, person: &Person, id: Uuid, q: &ProjectRawFileQuery) -> Result<Response> {
    ensure_owned_project(app, person, id).await?;
    let path = relative_path(&q.path)?;
    let fq = FilesQuery { path: path.clone() };
    let dl = match app.hermit.project_file(id, &fq, range_of(ctx)).await {
        Ok(d) => d,
        Err(e) => {
            return match e.status() {
                Some(404 | 409) => Err(Error::not_found()),
                Some(416) => Ok(not_satisfiable(0)),
                _ => {
                    tracing::warn!(project = %id, error = %e, "project file get: hermit failed");
                    Err(Error::code(ErrorCode::Unavailable, "project storage is unavailable"))
                }
            };
        }
    };
    Ok(stream_hermit_download(&path, q.inline, dl))
}

/// `PUT /v1/projects/{projectId}/files/raw`.
///
/// # Errors
/// 400 `bad_path`, 403 `view_as_read_only`, 404, 413 `too_large`, 503; a statement error.
pub async fn file_put(app: &Magpie, person: &Person, id: Uuid, q: &ProjectRawFileQuery, body: Body) -> Result<()> {
    person.refuse_view_as()?;
    ensure_owned_project(app, person, id).await?;
    let path = relative_path(&q.path)?;
    let bytes = read_body(body, PROJECT_FILE_MAX_BYTES).await?;
    if let Err(e) = app.hermit.put_project_file(id, &path, bytes.to_vec()).await {
        if e.status() == Some(404) {
            app.hermit
                .put_project(id)
                .await
                .map_err(|_| Error::code(ErrorCode::Unavailable, "project storage is unavailable"))?;
            app.hermit
                .put_project_file(id, &path, bytes.to_vec())
                .await
                .map_err(|_| Error::code(ErrorCode::Unavailable, "project storage is unavailable"))?;
        } else if e.status() == Some(413) {
            return Err(Error::code(ErrorCode::TooLarge, "project file is too large"));
        } else {
            tracing::warn!(project = %id, error = %e, "project file put: hermit failed");
            return Err(Error::code(ErrorCode::Unavailable, "project storage is unavailable"));
        }
    }
    let _ = app
        .pool
        .get()
        .await?
        .execute("update projects set updated_at = now() where id = $1", &[&id])
        .await;
    Ok(())
}

/// `DELETE /v1/projects/{projectId}/files/raw`.
///
/// # Errors
/// 400 `bad_path`, 403 `view_as_read_only`, 404, 503; a statement error.
pub async fn file_delete(app: &Magpie, person: &Person, id: Uuid, q: &ProjectRawFileQuery) -> Result<()> {
    person.refuse_view_as()?;
    ensure_owned_project(app, person, id).await?;
    let path = relative_path(&q.path)?;
    match app.hermit.delete_project_file(id, &path).await {
        Ok(()) => Ok(()),
        Err(e) if e.status() == Some(404) => Ok(()),
        Err(e) => {
            tracing::warn!(project = %id, error = %e, "project file delete: hermit failed");
            Err(Error::code(ErrorCode::Unavailable, "project storage is unavailable"))
        }
    }
}

/// Resolves `(person, project_id, project_name, search_space_id, conversation_id)` for a sandbox caller.
async fn sandbox_project(app: &Magpie, ctx: &Ctx) -> Result<(String, Uuid, String, Option<Uuid>, Uuid)> {
    let who = Sandbox::from_ctx(ctx)?;
    let conn = app.pool.get().await?;
    let row = conn
        .query_opt(
            "select c.person, p.id, p.name, p.search_space_id
             from conversations c
             join projects p on p.id = c.project_id and p.deleted_at is null
             where c.id = $1 and c.deleted_at is null",
            &[&who.conversation],
        )
        .await?
        .ok_or_else(Error::not_found)?;
    let person: String = row.get(0);
    if person != who.person {
        return Err(Error::not_found());
    }
    Ok((person, row.get(1), row.get(2), row.get(3), who.conversation))
}

/// `GET /v1/sandbox/project/conversations`: other active conversations in the sandbox's own project.
///
/// # Errors
/// 400 when sandbox headers are missing, 404 when the conversation is not in a project; a statement error.
pub async fn sandbox_conversations(app: &Magpie, ctx: &Ctx) -> Result<SandboxProjectConversations> {
    let (person, project_id, project_name, _space, current_conv) = sandbox_project(app, ctx).await?;
    let conn = app.pool.get().await?;
    let rows = conn
        .query(
            "select id, title, created_at, activity_at
             from conversations
             where person = $1 and project_id = $2 and id <> $3 and deleted_at is null
             order by activity_at desc
             limit 200",
            &[&person, &project_id, &current_conv],
        )
        .await?;
    let conversations = rows
        .into_iter()
        .map(|r| SandboxProjectConversation {
            id: r.get(0),
            title: r.get(1),
            created_at: Timestamp(r.get::<_, OffsetDateTime>(2)),
            updated_at: Timestamp(r.get::<_, OffsetDateTime>(3)),
        })
        .collect();
    Ok(SandboxProjectConversations {
        project_id,
        project_name,
        conversations,
    })
}

/// `POST /v1/sandbox/project/search`: hybrid keyword + optional semantic search scoped strictly to other active
/// conversations in the sandbox's own project.
///
/// # Errors
/// 400 for invalid query, 404 when not in a project; a statement error.
pub async fn sandbox_search(
    app: &Magpie,
    ctx: &Ctx,
    req: SandboxProjectSearchRequest,
) -> Result<ConversationSearchResponse> {
    let (person, project_id, _name, search_space_id, current_conv) = sandbox_project(app, ctx).await?;
    search::conversation_search_scoped(
        &app.pool,
        &person,
        ConversationSearchRequest {
            q: req.q,
            limit: req.limit,
            embedding: req.embedding,
            search_space_id,
        },
        search::SearchScope {
            search_space_id,
            project_id: Some(project_id),
            exclude_conversation: Some(current_conv),
        },
    )
    .await
}

/// `GET /v1/sandbox/project/conversations/{otherId}/messages`: paginated user & assistant messages of another
/// conversation in the same project.
///
/// # Errors
/// 400 for bad limit, 404 when `other_id` is not in the caller's project; a statement error.
pub async fn sandbox_messages(
    app: &Magpie,
    ctx: &Ctx,
    other_id: Uuid,
    q: SandboxProjectMessagesQuery,
) -> Result<SandboxProjectMessages> {
    let (person, project_id, _name, _space, _current_conv) = sandbox_project(app, ctx).await?;
    let limit = q.limit.unwrap_or(SANDBOX_MESSAGES_DEFAULT);
    if limit == 0 || limit > SANDBOX_MESSAGES_MAX {
        return Err(Error::bad_request(format!("limit must be 1-{SANDBOX_MESSAGES_MAX}")));
    }
    let after = i64::try_from(q.after.unwrap_or(0)).map_err(|_| Error::bad_request("after out of range"))?;
    let conn = app.pool.get().await?;
    let conv_row = conn
        .query_opt(
            "select title from conversations
             where id = $1 and person = $2 and project_id = $3 and deleted_at is null",
            &[&other_id, &person, &project_id],
        )
        .await?
        .ok_or_else(Error::not_found)?;
    let title: Option<String> = conv_row.get(0);
    let fetch = i64::from(limit) + 1;
    let rows = conn
        .query(
            "select e.seq, r.kind, e.at, e.text
             from events e
             join lateral (
                 select kind from rows r
                 where r.conversation_id = e.conversation_id
                   and r.source_seqs[1] = e.seq
                   and r.kind in ('user', 'assistant')
                 order by row_id limit 1
             ) r on true
             where e.conversation_id = $1 and e.seq > $2 and e.text is not null
             order by e.seq asc
             limit $3",
            &[&other_id, &after, &fetch],
        )
        .await?;
    let has_more = rows.len() > limit as usize;
    let messages: Vec<SandboxProjectMessage> = rows
        .into_iter()
        .take(limit as usize)
        .map(|r| SandboxProjectMessage {
            seq: u64::try_from(r.get::<_, i64>(0)).unwrap_or(0),
            role: r.get(1),
            at: Timestamp(r.get::<_, OffsetDateTime>(2)),
            text: r.get(3),
        })
        .collect();
    let next_after = if has_more { messages.last().map(|m| m.seq) } else { None };
    Ok(SandboxProjectMessages {
        conversation_id: other_id,
        title,
        messages,
        has_more,
        next_after,
    })
}
