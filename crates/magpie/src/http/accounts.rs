//! Per-person OAuth (BYOA) HTTP handlers (`/v1/accounts`, `/v1/accounts/{provider}`, `/v1/sandbox/oauth-token`).

use magpie_api::accounts::{
    AccountsResponse, OAuthAccountSummary, SandboxOAuthToken, SandboxOAuthTokenQuery, UpdateAccountRequest,
    UpsertAccountRequest,
};
use magpie_api::server::Ctx;

use super::{Answer, answer};
use crate::accounts;
use crate::app::Magpie;
use crate::conversations::Person;
use crate::turns::caller::Sandbox;

/// `GET /v1/accounts`.
pub async fn list(app: &Magpie, ctx: Ctx) -> Answer<AccountsResponse> {
    answer(async { accounts::list(&app.pool, &Person::from_ctx(&ctx)?.email).await }.await)
}

/// `PUT /v1/accounts/{provider}`.
pub async fn upsert(
    app: &Magpie,
    ctx: Ctx,
    provider: String,
    body: UpsertAccountRequest,
) -> Answer<OAuthAccountSummary> {
    answer(async { accounts::upsert(&app.pool, &app.oauth_key, &Person::from_ctx(&ctx)?, &provider, body).await }.await)
}

/// `PATCH /v1/accounts/{provider}`.
pub async fn update(
    app: &Magpie,
    ctx: Ctx,
    provider: String,
    body: UpdateAccountRequest,
) -> Answer<OAuthAccountSummary> {
    answer(async { accounts::update(&app.pool, &Person::from_ctx(&ctx)?, &provider, body).await }.await)
}

/// `DELETE /v1/accounts/{provider}`.
pub async fn delete(app: &Magpie, ctx: Ctx, provider: String) -> Answer<OAuthAccountSummary> {
    answer(async { accounts::delete(&app.pool, &Person::from_ctx(&ctx)?, &provider).await }.await)
}

/// `GET /v1/sandbox/oauth-token`.
pub async fn sandbox_token(app: &Magpie, ctx: Ctx, q: SandboxOAuthTokenQuery) -> Answer<SandboxOAuthToken> {
    answer(
        async {
            let sbx = Sandbox::from_ctx(&ctx)?;
            accounts::sandbox_token(&app.pool, &app.oauth_key, &sbx.person, &q.provider).await
        }
        .await,
    )
}
