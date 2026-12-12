//! Per-person OAuth (BYOA) account storage and per-user AES-256-GCM token encryption.
//!
//! Tokens are encrypted at rest with a 256-bit key derived via HKDF-SHA256 (`"aviary/user-oauth-v1"`)
//! and bound to `"{person}\0{provider}"` as AES-GCM AAD so a ciphertext row can never be decrypted
//! under another person or provider.

use aviary_pg::{Pool, Tx};
use magpie_api::accounts::{
    AccountsResponse, AuthSource, OAuthAccountSummary, OAuthProvider, SandboxOAuthToken, UpdateAccountRequest,
    UpsertAccountRequest,
};
use magpie_api::errors::ErrorCode;
use magpie_api::{Harness, Timestamp};
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::hkdf::{HKDF_SHA256, KeyType, Salt};
use ring::rand::{SecureRandom as _, SystemRandom};
use time::OffsetDateTime;

use crate::changes;
use crate::conversations::Person;
use crate::error::{Error, Result};

const HKDF_INFO: &[u8] = b"aviary/user-oauth-v1";
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;
const MAX_TOKEN_BYTES: usize = 16 * 1024;
const MAX_FIELD_CHARS: usize = 200;

struct KeyLen32;
impl KeyType for KeyLen32 {
    fn len(&self) -> usize {
        32
    }
}

/// Derives the 32-byte AES-256-GCM key for `user_oauth_accounts.encrypted_token`.
///
/// Uses `MAGPIE_OAUTH_KEY` when set, else deterministically derives from `fallback_secret`
/// (e.g. `MAGPIE_TOKEN_HERMIT`) under the dedicated HKDF domain `"aviary/user-oauth-v1"`.
#[must_use]
pub fn derive_key(fallback_secret: &str) -> [u8; 32] {
    let raw = aviary_core::env::try_required("MAGPIE_OAUTH_KEY")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| fallback_secret.to_owned());
    derive_key_from_bytes(raw.as_bytes())
}

fn derive_key_from_bytes(ikm: &[u8]) -> [u8; 32] {
    let prk = Salt::new(HKDF_SHA256, b"aviary-magpie-oauth").extract(ikm);
    let info = [HKDF_INFO];
    let mut out = [0u8; 32];
    if let Ok(okm) = prk.expand(&info, KeyLen32) {
        let _ = okm.fill(&mut out);
    }
    out
}

fn aad_bytes(person: &str, provider: OAuthProvider) -> Vec<u8> {
    let mut v = Vec::with_capacity(person.len() + 1 + provider.as_str().len());
    v.extend_from_slice(person.as_bytes());
    v.push(0);
    v.extend_from_slice(provider.as_str().as_bytes());
    v
}

/// Encrypts `token` for `(person, provider)` into `nonce(12B) || ciphertext || tag(16B)`.
fn seal_token(key: &[u8; 32], person: &str, provider: OAuthProvider, token: &str) -> Result<Vec<u8>> {
    let rng = SystemRandom::new();
    let mut nonce_bytes = [0u8; NONCE_LEN];
    rng.fill(&mut nonce_bytes)
        .map_err(|_| Error::Internal("oauth nonce generation failed".to_owned()))?;
    let unbound =
        UnboundKey::new(&AES_256_GCM, key).map_err(|_| Error::Internal("oauth key init failed".to_owned()))?;
    let cipher = LessSafeKey::new(unbound);
    let aad = aad_bytes(person, provider);
    let mut buf = token.as_bytes().to_vec();
    cipher
        .seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce_bytes), Aad::from(&aad), &mut buf)
        .map_err(|_| Error::Internal("oauth token encryption failed".to_owned()))?;
    let mut out = Vec::with_capacity(NONCE_LEN + buf.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&buf);
    Ok(out)
}

/// Decrypts `blob` (`nonce(12B) || ciphertext || tag(16B)`) bound to `(person, provider)`.
fn open_token(key: &[u8; 32], person: &str, provider: OAuthProvider, blob: &[u8]) -> Result<String> {
    if blob.len() < NONCE_LEN + TAG_LEN {
        return Err(Error::Internal("stored oauth ciphertext is truncated".to_owned()));
    }
    let nonce_arr: [u8; NONCE_LEN] = blob[..NONCE_LEN]
        .try_into()
        .map_err(|_| Error::Internal("stored oauth nonce length".to_owned()))?;
    let unbound =
        UnboundKey::new(&AES_256_GCM, key).map_err(|_| Error::Internal("oauth key init failed".to_owned()))?;
    let cipher = LessSafeKey::new(unbound);
    let aad = aad_bytes(person, provider);
    let mut ct = blob[NONCE_LEN..].to_vec();
    let pt = cipher
        .open_in_place(Nonce::assume_unique_for_key(nonce_arr), Aad::from(&aad), &mut ct)
        .map_err(|_| Error::Internal("oauth token authentication failed".to_owned()))?;
    String::from_utf8(pt.to_vec()).map_err(|_| Error::Internal("oauth token is not valid utf-8".to_owned()))
}

fn disconnected_summary(provider: OAuthProvider) -> OAuthAccountSummary {
    OAuthAccountSummary {
        provider,
        connected: false,
        email: String::new(),
        plan: String::new(),
        show_in_model_selector: true,
        connected_at: None,
    }
}

/// `GET /v1/accounts`: lists every supported provider's connection state for `person`.
///
/// # Errors
/// Database errors.
pub async fn list(pool: &Pool, person: &str) -> Result<AccountsResponse> {
    let conn = pool.get().await?;
    let rows = conn
        .query(
            "select provider, email, plan, show_in_model_selector, connected_at
               from user_oauth_accounts
              where person = $1",
            &[&person],
        )
        .await?;
    let mut accounts: Vec<OAuthAccountSummary> = OAuthProvider::ALL.into_iter().map(disconnected_summary).collect();
    for row in rows {
        let raw_provider: String = row.get(0);
        let Some(provider) = OAuthProvider::parse(&raw_provider) else {
            continue;
        };
        if let Some(slot) = accounts.iter_mut().find(|a| a.provider == provider) {
            slot.connected = true;
            slot.email = row.get(1);
            slot.plan = row.get(2);
            slot.show_in_model_selector = row.get(3);
            slot.connected_at = Some(Timestamp(row.get::<_, OffsetDateTime>(4)));
        }
    }
    Ok(AccountsResponse { accounts })
}

/// `PUT /v1/accounts/{provider}`: connects or updates a personal OAuth account for `person`.
///
/// # Errors
/// 400 on bad provider/email/token, 403 on view-as, or database errors.
pub async fn upsert(
    pool: &Pool,
    key: &[u8; 32],
    person: &Person,
    raw_provider: &str,
    req: UpsertAccountRequest,
) -> Result<OAuthAccountSummary> {
    person.refuse_view_as()?;
    let provider = OAuthProvider::parse(raw_provider)
        .ok_or_else(|| Error::bad_request("provider must be 'google' or 'claude'"))?;
    let email = req.email.trim().to_owned();
    if email.is_empty() || email.chars().count() > MAX_FIELD_CHARS {
        return Err(Error::bad_request("email must be 1-200 characters"));
    }
    let plan = req.plan.trim().to_owned();
    if plan.chars().count() > MAX_FIELD_CHARS {
        return Err(Error::bad_request("plan must be at most 200 characters"));
    }
    let token = req.refresh_token.trim();
    if token.is_empty() || token.len() > MAX_TOKEN_BYTES {
        return Err(Error::bad_request("refreshToken must be 1-16384 bytes"));
    }
    let encrypted = seal_token(key, &person.email, provider, token)?;
    let show = req.show_in_model_selector.unwrap_or(true);
    let prov = provider.as_str();
    let conn = pool.get().await?;
    let row = conn
        .query_one(
            "insert into user_oauth_accounts
                (person, provider, email, plan, encrypted_token, show_in_model_selector, connected_at, updated_at)
             values ($1, $2, $3, $4, $5, $6, now(), now())
             on conflict (person, provider) do update
                set email = excluded.email,
                    plan = excluded.plan,
                    encrypted_token = excluded.encrypted_token,
                    show_in_model_selector = coalesce($7, user_oauth_accounts.show_in_model_selector),
                    updated_at = now()
             returning email, plan, show_in_model_selector, connected_at",
            &[
                &person.email,
                &prov,
                &email,
                &plan,
                &encrypted,
                &show,
                &req.show_in_model_selector,
            ],
        )
        .await?;
    Ok(OAuthAccountSummary {
        provider,
        connected: true,
        email: row.get(0),
        plan: row.get(1),
        show_in_model_selector: row.get(2),
        connected_at: Some(Timestamp(row.get::<_, OffsetDateTime>(3))),
    })
}

/// `PATCH /v1/accounts/{provider}`: updates `showInModelSelector` without revoking the token.
///
/// When toggled off, existing conversations using `personal` auth for that provider fall back cleanly
/// to `org` on the next turn (and are also updated so the UI immediately reflects org fallback).
///
/// # Errors
/// 400 on bad provider, 403 on view-as, 404 when not connected, or database errors.
pub async fn update(
    pool: &Pool,
    person: &Person,
    raw_provider: &str,
    req: UpdateAccountRequest,
) -> Result<OAuthAccountSummary> {
    person.refuse_view_as()?;
    let provider = OAuthProvider::parse(raw_provider)
        .ok_or_else(|| Error::bad_request("provider must be 'google' or 'claude'"))?;
    let prov = provider.as_str();
    let harness = provider.harness_name();
    let show = req.show_in_model_selector;
    let person_email = &person.email;
    let summary = aviary_pg::tx!(pool, |t| -> Result<OAuthAccountSummary> {
        let Some(row) = t
            .query_opt(
                "update user_oauth_accounts
                    set show_in_model_selector = $3, updated_at = now()
                  where person = $1 and provider = $2
                 returning email, plan, show_in_model_selector, connected_at",
                &[person_email, &prov, &show],
            )
            .await?
        else {
            return Err(Error::code(ErrorCode::NotFound, "account is not connected"));
        };
        if !show {
            fallback_conversations_to_org(t, person_email, harness).await?;
        }
        Ok(OAuthAccountSummary {
            provider,
            connected: true,
            email: row.get(0),
            plan: row.get(1),
            show_in_model_selector: row.get(2),
            connected_at: Some(Timestamp(row.get::<_, OffsetDateTime>(3))),
        })
    })
    .await?;
    Ok(summary)
}

/// `DELETE /v1/accounts/{provider}`: disconnects `provider` for `person` and falls back any personal conversations to `org`.
///
/// # Errors
/// 400 on bad provider, 403 on view-as, or database errors.
pub async fn delete(pool: &Pool, person: &Person, raw_provider: &str) -> Result<OAuthAccountSummary> {
    person.refuse_view_as()?;
    let provider = OAuthProvider::parse(raw_provider)
        .ok_or_else(|| Error::bad_request("provider must be 'google' or 'claude'"))?;
    let prov = provider.as_str();
    let harness = provider.harness_name();
    let person_email = &person.email;
    aviary_pg::tx!(pool, |t| -> Result<()> {
        t.execute(
            "delete from user_oauth_accounts where person = $1 and provider = $2",
            &[person_email, &prov],
        )
        .await?;
        fallback_conversations_to_org(t, person_email, harness).await?;
        Ok(())
    })
    .await?;
    Ok(disconnected_summary(provider))
}

async fn fallback_conversations_to_org(t: &Tx<'_>, person: &str, harness: &str) -> Result<()> {
    let rows = t
        .query(
            "update conversations
                set picked_auth_source = 'org'
              where person = $1
                and picked_harness = $2
                and picked_auth_source = 'personal'
             returning id",
            &[&person, &harness],
        )
        .await?;
    for row in rows {
        let id: uuid::Uuid = row.get(0);
        changes::upserted(t, person, id).await?;
    }
    Ok(())
}

/// Checks whether `person` currently has a connected, visible BYOA account for `harness`.
///
/// When `requested == AuthSource::Personal` but the user disconnected the provider or turned off
/// *"Show in model selector"*, gracefully falls back to `AuthSource::Org` and updates the conversation
/// row so subsequent turns never error (§7.3 C).
///
/// # Errors
/// Database errors.
pub async fn resolve_for_turn(
    t: &Tx<'_>,
    conversation_id: uuid::Uuid,
    person: &str,
    harness: Harness,
    requested: AuthSource,
) -> Result<AuthSource> {
    if requested.is_org() {
        return Ok(AuthSource::Org);
    }
    let Some(provider) = OAuthProvider::for_harness(harness) else {
        t.execute(
            "update conversations set picked_auth_source = 'org' where id = $1",
            &[&conversation_id],
        )
        .await?;
        return Ok(AuthSource::Org);
    };
    let prov = provider.as_str();
    let active: bool = t
        .query_opt(
            "select show_in_model_selector from user_oauth_accounts where person = $1 and provider = $2",
            &[&person, &prov],
        )
        .await?
        .is_some_and(|r| r.get::<_, bool>(0));
    if active {
        Ok(AuthSource::Personal)
    } else {
        t.execute(
            "update conversations set picked_auth_source = 'org' where id = $1",
            &[&conversation_id],
        )
        .await?;
        changes::upserted(t, person, conversation_id).await?;
        Ok(AuthSource::Org)
    }
}

/// `GET /v1/sandbox/oauth-token`: returns the owning `person`'s decrypted token when connected and visible.
///
/// Scoped strictly to `person` (from the gateway-verified `Aviary-Sandbox-Person` header).
///
/// # Errors
/// 400 on bad provider, 404 when disconnected or hidden, or database/decryption errors.
pub async fn sandbox_token(pool: &Pool, key: &[u8; 32], person: &str, raw_provider: &str) -> Result<SandboxOAuthToken> {
    let provider = OAuthProvider::parse(raw_provider)
        .ok_or_else(|| Error::bad_request("provider must be 'google' or 'claude'"))?;
    let prov = provider.as_str();
    let conn = pool.get().await?;
    let Some(row) = conn
        .query_opt(
            "select email, encrypted_token, show_in_model_selector
               from user_oauth_accounts
              where person = $1 and provider = $2",
            &[&person, &prov],
        )
        .await?
    else {
        return Err(Error::code(ErrorCode::NotFound, "personal oauth account not connected"));
    };
    let show: bool = row.get(2);
    if !show {
        return Err(Error::code(
            ErrorCode::NotFound,
            "personal oauth account is disabled in model selector",
        ));
    }
    let email: String = row.get(0);
    let blob: Vec<u8> = row.get(1);
    let token = open_token(key, person, provider, &blob)?;
    Ok(SandboxOAuthToken { provider, email, token })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn token_encryption_roundtrip_and_cross_person_aad_rejection() {
        let key = derive_key_from_bytes(b"unit-test-key-material");
        let blob = seal_token(&key, "alice@example.com", OAuthProvider::Google, "1//refresh-secret").unwrap();
        assert_ne!(&blob[NONCE_LEN..], b"1//refresh-secret");

        let plain = open_token(&key, "alice@example.com", OAuthProvider::Google, &blob).unwrap();
        assert_eq!(plain, "1//refresh-secret");

        // Cross-person decryption MUST fail authentication (strict per-user isolation).
        assert!(open_token(&key, "bob@example.com", OAuthProvider::Google, &blob).is_err());
        // Cross-provider decryption MUST fail authentication.
        assert!(open_token(&key, "alice@example.com", OAuthProvider::Claude, &blob).is_err());
    }
}
