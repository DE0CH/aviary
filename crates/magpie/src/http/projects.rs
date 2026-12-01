//! HTTP handlers for personal projects and sandbox project recall ([`crate::projects`]).

use axum::body::Body;
use axum::response::Response;
use magpie_api::projects::{
    CreateProjectRequest, CreateProjectUploadRequest, PatchProjectRequest, PatchProjectUploadQuery, Project,
    ProjectFilesQuery, ProjectFilesResponse, ProjectList, ProjectListQuery, ProjectRawFileQuery, ProjectShareRef,
    ProjectShareView, ProjectSharesList, ProjectUpload, SandboxProjectConversations, SandboxProjectMessages,
    SandboxProjectMessagesQuery, SandboxProjectSearchRequest,
};
use magpie_api::search::ConversationSearchResponse;
use magpie_api::server::Ctx;
use uuid::Uuid;

use super::{Answer, answer};
use crate::app::Magpie;
use crate::conversations::Person;
use crate::projects;

pub async fn list(app: &Magpie, ctx: Ctx, q: ProjectListQuery) -> Answer<ProjectList> {
    answer(async { projects::list(app, &Person::from_ctx(&ctx)?, &q).await }.await)
}

pub async fn create(app: &Magpie, ctx: Ctx, body: CreateProjectRequest) -> Answer<Project> {
    answer(async { projects::create(app, &Person::from_ctx(&ctx)?, &body).await }.await)
}

pub async fn get(app: &Magpie, ctx: Ctx, id: Uuid) -> Answer<Project> {
    answer(async { projects::get(app, &Person::from_ctx(&ctx)?, id).await }.await)
}

pub async fn rename(app: &Magpie, ctx: Ctx, id: Uuid, body: PatchProjectRequest) -> Answer<Project> {
    answer(async { projects::rename(app, &Person::from_ctx(&ctx)?, id, &body).await }.await)
}

pub async fn delete(app: &Magpie, ctx: Ctx, id: Uuid) -> Answer<Project> {
    answer(async { projects::delete(app, &Person::from_ctx(&ctx)?, id).await }.await)
}

pub async fn restore(app: &Magpie, ctx: Ctx, id: Uuid) -> Answer<Project> {
    answer(async { projects::restore(app, &Person::from_ctx(&ctx)?, id).await }.await)
}

pub async fn purge(app: &Magpie, ctx: Ctx, id: Uuid) -> Answer<()> {
    answer(async { projects::purge(app, &Person::from_ctx(&ctx)?, id).await }.await)
}

pub async fn files_list(app: &Magpie, ctx: Ctx, id: Uuid, q: ProjectFilesQuery) -> Answer<ProjectFilesResponse> {
    answer(async { projects::files_list(app, &Person::from_ctx(&ctx)?, id, &q).await }.await)
}

pub async fn file_get(app: &Magpie, ctx: Ctx, id: Uuid, q: ProjectRawFileQuery) -> Answer<Response> {
    answer(
        async {
            let person = Person::from_ctx(&ctx)?;
            projects::file_get(app, &ctx, &person, id, &q).await
        }
        .await,
    )
}

pub async fn file_put(app: &Magpie, ctx: Ctx, id: Uuid, q: ProjectRawFileQuery, body: Body) -> Answer<()> {
    answer(async { projects::file_put(app, &Person::from_ctx(&ctx)?, id, &q, body).await }.await)
}

pub async fn file_delete(app: &Magpie, ctx: Ctx, id: Uuid, q: ProjectRawFileQuery) -> Answer<()> {
    answer(async { projects::file_delete(app, &Person::from_ctx(&ctx)?, id, &q).await }.await)
}

pub async fn upload_create(
    app: &Magpie,
    ctx: Ctx,
    id: Uuid,
    body: CreateProjectUploadRequest,
) -> Answer<ProjectUpload> {
    answer(async { projects::upload_create(app, &Person::from_ctx(&ctx)?, id, &body).await }.await)
}

pub async fn upload_get(app: &Magpie, ctx: Ctx, id: Uuid, upload_id: Uuid) -> Answer<ProjectUpload> {
    answer(async { projects::upload_get(app, &Person::from_ctx(&ctx)?, id, upload_id).await }.await)
}

pub async fn upload_patch(
    app: &Magpie,
    ctx: Ctx,
    id: Uuid,
    upload_id: Uuid,
    q: PatchProjectUploadQuery,
    body: Body,
) -> Answer<ProjectUpload> {
    answer(async { projects::upload_patch(app, &Person::from_ctx(&ctx)?, id, upload_id, &q, body).await }.await)
}

pub async fn upload_delete(app: &Magpie, ctx: Ctx, id: Uuid, upload_id: Uuid) -> Answer<()> {
    answer(async { projects::upload_delete(app, &Person::from_ctx(&ctx)?, id, upload_id).await }.await)
}

pub async fn list_shares(app: &Magpie, ctx: Ctx, id: Uuid) -> Answer<ProjectSharesList> {
    answer(async { projects::list_shares(app, &Person::from_ctx(&ctx)?, id).await }.await)
}

pub async fn create_share(app: &Magpie, ctx: Ctx, id: Uuid) -> Answer<ProjectShareRef> {
    answer(async { projects::create_share(app, &Person::from_ctx(&ctx)?, id).await }.await)
}

pub async fn get_share(app: &Magpie, ctx: Ctx, share_id: String) -> Answer<ProjectShareView> {
    answer(async { projects::get_share(app, &Person::from_ctx(&ctx)?, &share_id).await }.await)
}

pub async fn revoke_share(app: &Magpie, ctx: Ctx, share_id: String) -> Answer<()> {
    answer(async { projects::revoke_share(app, &Person::from_ctx(&ctx)?, &share_id).await }.await)
}

pub async fn share_file_get(app: &Magpie, ctx: Ctx, share_id: String, q: ProjectRawFileQuery) -> Answer<Response> {
    answer(
        async {
            let _ = Person::from_ctx(&ctx)?;
            projects::share_file_get(app, &ctx, &share_id, &q).await
        }
        .await,
    )
}

pub async fn copy_share(app: &Magpie, ctx: Ctx, share_id: String) -> Answer<Project> {
    answer(async { projects::copy_share(app, &Person::from_ctx(&ctx)?, &share_id).await }.await)
}

pub async fn sandbox_conversations(app: &Magpie, ctx: Ctx) -> Answer<SandboxProjectConversations> {
    answer(projects::sandbox_conversations(app, &ctx).await)
}

pub async fn sandbox_search(
    app: &Magpie,
    ctx: Ctx,
    body: SandboxProjectSearchRequest,
) -> Answer<ConversationSearchResponse> {
    answer(projects::sandbox_search(app, &ctx, body).await)
}

pub async fn sandbox_messages(
    app: &Magpie,
    ctx: Ctx,
    other_id: Uuid,
    q: SandboxProjectMessagesQuery,
) -> Answer<SandboxProjectMessages> {
    answer(projects::sandbox_messages(app, &ctx, other_id, q).await)
}
