//! Per-person Personal Environment HTTP handlers (`/v1/user-env`, `/v1/sandbox/user-env`, `/v1/hermit/persons/{person}/user-env`).

use magpie_api::server::Ctx;
use magpie_api::user_env::{
    PutUserEnvRequest, RevertUserEnvRequest, UserEnv, UserEnvRevisionsQuery, UserEnvRevisionsResponse,
};

use super::{Answer, answer};
use crate::app::Magpie;
use crate::conversations::Person;
use crate::turns::caller::Sandbox;
use crate::user_env;

/// `GET /v1/user-env`.
pub async fn get(app: &Magpie, ctx: Ctx) -> Answer<UserEnv> {
    answer(async { user_env::get(&app.pool, &Person::from_ctx(&ctx)?.email).await }.await)
}

/// `PUT /v1/user-env`.
pub async fn put(app: &Magpie, ctx: Ctx, body: PutUserEnvRequest) -> Answer<UserEnv> {
    answer(async { user_env::put(&app.pool, &Person::from_ctx(&ctx)?, body.claude_md, body.skills).await }.await)
}

/// `GET /v1/user-env/revisions`.
pub async fn revisions(app: &Magpie, ctx: Ctx, q: UserEnvRevisionsQuery) -> Answer<UserEnvRevisionsResponse> {
    answer(
        async {
            let p = Person::from_ctx(&ctx)?;
            let revisions = user_env::history(&app.pool, &p.email, q.limit.unwrap_or(20)).await?;
            Ok(UserEnvRevisionsResponse { revisions })
        }
        .await,
    )
}

/// `POST /v1/user-env/revert`.
pub async fn revert(app: &Magpie, ctx: Ctx, body: RevertUserEnvRequest) -> Answer<UserEnv> {
    answer(async { user_env::revert(&app.pool, &Person::from_ctx(&ctx)?, body.revision).await }.await)
}

/// `GET /v1/sandbox/user-env`.
pub async fn sandbox_get(app: &Magpie, ctx: Ctx) -> Answer<UserEnv> {
    answer(async { user_env::get(&app.pool, &Sandbox::from_ctx(&ctx)?.person).await }.await)
}

/// `PUT /v1/sandbox/user-env`.
pub async fn sandbox_put(app: &Magpie, ctx: Ctx, body: PutUserEnvRequest) -> Answer<UserEnv> {
    answer(
        async {
            let sbx = Sandbox::from_ctx(&ctx)?;
            user_env::put_email(&app.pool, &sbx.person, body.claude_md, body.skills).await
        }
        .await,
    )
}

/// `GET /v1/hermit/persons/{person}/user-env`.
pub async fn hermit_get(app: &Magpie, person: String) -> Answer<UserEnv> {
    let email = person.trim().to_lowercase();
    answer(user_env::get(&app.pool, &email).await)
}
