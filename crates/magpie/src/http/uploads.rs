//! M13 and resumable chat upload sessions.

use axum::body::Body;
use magpie_api::server::Ctx;
use magpie_api::uploads::{
    CreateUploadSessionRequest, PatchUploadSessionQuery, UploadMeta, UploadResponse, UploadSession,
};
use uuid::Uuid;

use super::{Answer, answer};
use crate::app::Magpie;
use crate::conversations::Person;
use crate::{upload_sessions, uploads};

/// M13 `POST /v1/uploads`.
pub async fn upload(app: &Magpie, ctx: Ctx, meta: UploadMeta, body: Body) -> Answer<UploadResponse> {
    answer(async { uploads::upload(app, &Person::from_ctx(&ctx)?, meta, body).await }.await)
}

/// `POST /v1/uploads/sessions`.
pub async fn session_create(app: &Magpie, ctx: Ctx, body: CreateUploadSessionRequest) -> Answer<UploadSession> {
    answer(async { upload_sessions::create(app, &Person::from_ctx(&ctx)?, &body).await }.await)
}

/// `GET /v1/uploads/sessions/{uploadId}`.
pub async fn session_get(app: &Magpie, ctx: Ctx, id: Uuid) -> Answer<UploadSession> {
    answer(async { upload_sessions::get(app, &Person::from_ctx(&ctx)?, id).await }.await)
}

/// `PATCH /v1/uploads/sessions/{uploadId}?offset=`.
pub async fn session_patch(
    app: &Magpie,
    ctx: Ctx,
    id: Uuid,
    q: PatchUploadSessionQuery,
    body: Body,
) -> Answer<UploadSession> {
    answer(async { upload_sessions::patch(app, &Person::from_ctx(&ctx)?, id, &q, body).await }.await)
}

/// `DELETE /v1/uploads/sessions/{uploadId}`.
pub async fn session_delete(app: &Magpie, ctx: Ctx, id: Uuid) -> Answer<()> {
    answer(async { upload_sessions::delete(app, &Person::from_ctx(&ctx)?, id).await }.await)
}
