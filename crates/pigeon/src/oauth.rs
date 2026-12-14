//! Personal BYOA OAuth 2.0 PKCE flows (Google for Antigravity, with room for Claude).
//!
//! Stateless across `pigeon` replicas: the `state` parameter seals `{person, provider, verifier, redirectUri, exp}`
//! with AES-256-GCM using a key derived from `pigeon`'s shared secret (`PIGEON_TOKEN_MAGPIE`), so any replica can
//! complete `/oauth/callback` or `/oauth/exchange` with zero shared memory or database tables.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::digest::{SHA256, digest};
use ring::rand::{SecureRandom as _, SystemRandom};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

const STATE_AAD: &[u8] = b"pigeon/byoa-oauth-state/v1";
const STATE_TTL_SECS: u64 = 600;
const GOOGLE_AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const GOOGLE_USERINFO_URL: &str = "https://openidconnect.googleapis.com/v1/userinfo";
const GOOGLE_DEFAULT_REDIRECT: &str = "http://localhost:51121/oauth-callback";
const GOOGLE_SCOPES: &str = "openid email profile https://www.googleapis.com/auth/cloud-platform https://www.googleapis.com/auth/cclog https://www.googleapis.com/auth/experimentsandconfigs";

/// OAuth client configuration for one provider, read from optional environment variables.
#[derive(Clone, Debug)]
pub struct GoogleOAuthConfig {
    /// Google OAuth 2.0 client ID (`PIGEON_GOOGLE_OAUTH_CLIENT_ID`).
    pub client_id: String,
    /// Google OAuth 2.0 client secret (`PIGEON_GOOGLE_OAUTH_CLIENT_SECRET`).
    pub client_secret: String,
    /// Redirect URI (`PIGEON_GOOGLE_OAUTH_REDIRECT_URI`; defaults to `http://localhost:51121/oauth-callback`).
    pub redirect_uri: String,
    /// Authorization endpoint override (defaults to Google's production endpoint).
    pub auth_url: String,
    /// Token endpoint override (defaults to Google's production endpoint).
    pub token_url: String,
    /// Userinfo endpoint override (defaults to Google's production endpoint).
    pub userinfo_url: String,
}

impl GoogleOAuthConfig {
    /// Loads Google OAuth config from environment variables, returning `None` when not configured.
    #[must_use]
    pub fn from_env() -> Option<Self> {
        let client_id = aviary_core::env::try_required("PIGEON_GOOGLE_OAUTH_CLIENT_ID").ok()?;
        let client_secret = aviary_core::env::try_required("PIGEON_GOOGLE_OAUTH_CLIENT_SECRET").ok()?;
        let client_id = client_id.trim().to_owned();
        let client_secret = client_secret.trim().to_owned();
        if client_id.is_empty() || client_secret.is_empty() {
            return None;
        }
        let redirect_uri = aviary_core::env::try_required("PIGEON_GOOGLE_OAUTH_REDIRECT_URI")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| GOOGLE_DEFAULT_REDIRECT.to_owned());
        Some(Self {
            client_id,
            client_secret,
            redirect_uri,
            auth_url: GOOGLE_AUTH_URL.to_owned(),
            token_url: GOOGLE_TOKEN_URL.to_owned(),
            userinfo_url: GOOGLE_USERINFO_URL.to_owned(),
        })
    }

    /// `"redirect"` when `redirect_uri` is an HTTPS web callback; `"callback_paste"` for loopback (`http://localhost`).
    #[must_use]
    pub fn mode(&self) -> &'static str {
        if self.redirect_uri.starts_with("https://") {
            "redirect"
        } else {
            "callback_paste"
        }
    }
}

/// Sealed state payload carried through the OAuth round-trip.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PendingState {
    /// Owning person's email (from Cloudflare Access identity).
    pub person: String,
    /// Provider wire name (`"google"`).
    pub provider: String,
    /// PKCE code verifier (RFC 7636).
    pub verifier: String,
    /// Redirect URI sent in the authorization request.
    pub redirect_uri: String,
    /// Unix epoch seconds after which the state is rejected.
    pub exp: u64,
}

/// Answer to `GET /api/jarvis/accounts/{provider}/oauth/start`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthStartResponse {
    /// Provider authorization URL to open in the user's browser.
    pub authorize_url: String,
    /// Sealed state token to send back on `/oauth/exchange` (or verified on `/oauth/callback`).
    pub state: String,
    /// `"redirect"` (direct web callback) or `"callback_paste"` (loopback redirect URI).
    pub mode: String,
}

/// Body of `POST /api/jarvis/accounts/{provider}/oauth/exchange`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthExchangeRequest {
    /// Sealed state returned by `/oauth/start`.
    pub state: String,
    /// Full callback URL pasted from the browser (or raw authorization `code`).
    pub callback_url: String,
}

/// Result of exchanging an authorization code with Google.
#[derive(Debug, Clone)]
pub struct GoogleTokenBundle {
    /// Connected Google account email.
    pub email: String,
    /// JSON formatted for `~/.gemini/antigravity-cli/antigravity-oauth-token`.
    pub token_json: String,
}

fn state_key(secret: &str) -> Result<LessSafeKey, String> {
    let mut input = Vec::with_capacity(secret.len() + 32);
    input.extend_from_slice(b"pigeon/byoa-oauth-key/v1\0");
    input.extend_from_slice(secret.as_bytes());
    let d = digest(&SHA256, &input);
    let unbound = UnboundKey::new(&AES_256_GCM, d.as_ref()).map_err(|_| "invalid oauth key".to_owned())?;
    Ok(LessSafeKey::new(unbound))
}

fn random_b64(bytes: usize) -> Result<String, String> {
    let rng = SystemRandom::new();
    let mut buf = vec![0u8; bytes];
    rng.fill(&mut buf).map_err(|_| "random generator failed".to_owned())?;
    Ok(URL_SAFE_NO_PAD.encode(buf))
}

/// Computes RFC 7636 `S256` PKCE code challenge.
#[must_use]
pub fn pkce_s256(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(digest(&SHA256, verifier.as_bytes()).as_ref())
}

/// Seals a [`PendingState`] into an opaque URL-safe token.
///
/// # Errors
/// When encryption or random nonce generation fails.
pub fn seal_state(secret: &str, pending: &PendingState) -> Result<String, String> {
    let rng = SystemRandom::new();
    let mut nonce_bytes = [0u8; NONCE_LEN];
    rng.fill(&mut nonce_bytes)
        .map_err(|_| "random nonce failed".to_owned())?;
    let mut buf = serde_json::to_vec(pending).map_err(|e| format!("encode state: {e}"))?;
    let key = state_key(secret)?;
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce_bytes),
        Aad::from(STATE_AAD),
        &mut buf,
    )
    .map_err(|_| "seal state failed".to_owned())?;
    let mut out = Vec::with_capacity(NONCE_LEN + buf.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&buf);
    Ok(URL_SAFE_NO_PAD.encode(out))
}

/// Opens and validates a sealed state token for `expected_person` and `expected_provider`.
///
/// # Errors
/// When the token is malformed, tampered, expired, or belongs to another person/provider.
pub fn open_state(
    secret: &str,
    token: &str,
    expected_person: &str,
    expected_provider: &str,
    now_secs: u64,
) -> Result<PendingState, String> {
    let raw = URL_SAFE_NO_PAD
        .decode(token.trim())
        .map_err(|_| "invalid oauth state".to_owned())?;
    if raw.len() <= NONCE_LEN {
        return Err("invalid oauth state".to_owned());
    }
    let mut nonce_bytes = [0u8; NONCE_LEN];
    nonce_bytes.copy_from_slice(&raw[..NONCE_LEN]);
    let mut ciphertext = raw[NONCE_LEN..].to_vec();
    let key = state_key(secret)?;
    let plain = key
        .open_in_place(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::from(STATE_AAD),
            &mut ciphertext,
        )
        .map_err(|_| "invalid oauth state".to_owned())?;
    let pending: PendingState = serde_json::from_slice(plain).map_err(|_| "invalid oauth state".to_owned())?;
    if pending.exp < now_secs {
        return Err("oauth sign-in session expired; please try again".to_owned());
    }
    if pending.person != expected_person || pending.provider != expected_provider {
        return Err("oauth state does not match current user".to_owned());
    }
    Ok(pending)
}

/// Builds a Google OAuth 2.0 PKCE start response for `person`.
///
/// # Errors
/// When random byte generation or URL construction fails.
pub fn start_google(cfg: &GoogleOAuthConfig, secret: &str, person: &str) -> Result<OAuthStartResponse, String> {
    let verifier = random_b64(32)?;
    let challenge = pkce_s256(&verifier);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs();
    let pending = PendingState {
        person: person.to_owned(),
        provider: "google".to_owned(),
        verifier,
        redirect_uri: cfg.redirect_uri.clone(),
        exp: now.saturating_add(STATE_TTL_SECS),
    };
    let state = seal_state(secret, &pending)?;
    let mut url = reqwest::Url::parse(&cfg.auth_url).map_err(|e| format!("invalid auth url: {e}"))?;
    url.query_pairs_mut()
        .append_pair("client_id", &cfg.client_id)
        .append_pair("redirect_uri", &cfg.redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("scope", GOOGLE_SCOPES)
        .append_pair("access_type", "offline")
        .append_pair("prompt", "consent")
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", &state);
    Ok(OAuthStartResponse {
        authorize_url: url.to_string(),
        state,
        mode: cfg.mode().to_owned(),
    })
}

/// Extracts `(code, optional_state)` from either a full pasted redirect URL or a raw authorization code.
///
/// # Errors
/// When the input is empty or contains an OAuth `error` query parameter.
pub fn extract_code_and_state(input: &str) -> Result<(String, Option<String>), String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("paste the redirect URL or authorization code from Google".to_owned());
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        let url = reqwest::Url::parse(trimmed).map_err(|_| "invalid redirect URL".to_owned())?;
        let mut code = None;
        let mut state = None;
        let mut err = None;
        for (k, v) in url.query_pairs() {
            match k.as_ref() {
                "code" if !v.is_empty() => code = Some(v.into_owned()),
                "state" if !v.is_empty() => state = Some(v.into_owned()),
                "error" if !v.is_empty() => err = Some(v.into_owned()),
                _ => {}
            }
        }
        if let Some(e) = err {
            return Err(format!("Google OAuth returned error: {e}"));
        }
        let code = code.ok_or_else(|| "redirect URL does not contain a code parameter".to_owned())?;
        return Ok((code, state));
    }
    Ok((trimmed.to_owned(), None))
}

#[derive(Deserialize)]
struct GoogleTokenReply {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    token_type: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
}

#[derive(Deserialize)]
struct GoogleUserInfo {
    #[serde(default)]
    email: String,
}

/// Exchanges a Google authorization `code` + PKCE `verifier` for an `antigravity-oauth-token` JSON bundle and email.
///
/// # Errors
/// When Google's token or userinfo endpoint rejects the request or returns no refresh token / email.
pub async fn exchange_google_code(
    http: &reqwest::Client,
    cfg: &GoogleOAuthConfig,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> Result<GoogleTokenBundle, String> {
    let mut form = reqwest::Url::parse("https://form.invalid").map_err(|e| format!("form url: {e}"))?;
    form.query_pairs_mut()
        .append_pair("client_id", cfg.client_id.as_str())
        .append_pair("client_secret", cfg.client_secret.as_str())
        .append_pair("code", code)
        .append_pair("code_verifier", verifier)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("grant_type", "authorization_code");
    let form_body = form.query().unwrap_or_default().to_owned();
    let resp = http
        .post(&cfg.token_url)
        .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(form_body)
        .send()
        .await
        .map_err(|e| format!("Google token request failed: {e}"))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        return Err(format!(
            "Google token exchange failed (HTTP {status}): {}",
            text.chars().take(200).collect::<String>()
        ));
    }
    let tok: GoogleTokenReply = resp
        .json()
        .await
        .map_err(|e| format!("invalid Google token response: {e}"))?;
    let refresh_token = tok
        .refresh_token
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "Google did not return a refresh token; revoke previous access and retry".to_owned())?;
    let expiry_secs = tok.expires_in.unwrap_or(3600).max(60);
    let expiry = (OffsetDateTime::now_utc() + time::Duration::seconds(expiry_secs))
        .format(&Rfc3339)
        .unwrap_or_else(|_| "2099-01-01T00:00:00Z".to_owned());

    let ui_resp = http
        .get(&cfg.userinfo_url)
        .bearer_auth(&tok.access_token)
        .send()
        .await
        .map_err(|e| format!("Google userinfo request failed: {e}"))?;
    let email = if ui_resp.status().is_success() {
        ui_resp
            .json::<GoogleUserInfo>()
            .await
            .map(|u| u.email.trim().to_owned())
            .unwrap_or_default()
    } else {
        String::new()
    };
    if email.is_empty() {
        return Err("could not read account email from Google".to_owned());
    }

    let token_json = serde_json::json!({
        "access_token": tok.access_token,
        "token_type": tok.token_type.unwrap_or_else(|| "Bearer".to_owned()),
        "refresh_token": refresh_token,
        "expiry": expiry,
    })
    .to_string();

    Ok(GoogleTokenBundle { email, token_json })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_round_trip_and_checks() {
        let pending = PendingState {
            person: "chendeyao000@gmail.com".to_owned(),
            provider: "google".to_owned(),
            verifier: "v-123".to_owned(),
            redirect_uri: GOOGLE_DEFAULT_REDIRECT.to_owned(),
            exp: 2000,
        };
        let sealed = seal_state("secret-key", &pending).unwrap();
        let opened = open_state("secret-key", &sealed, "chendeyao000@gmail.com", "google", 1500).unwrap();
        assert_eq!(opened, pending);
        assert!(open_state("secret-key", &sealed, "other@example.com", "google", 1500).is_err());
        assert!(open_state("secret-key", &sealed, "chendeyao000@gmail.com", "google", 2001).is_err());
        assert!(open_state("wrong-key", &sealed, "chendeyao000@gmail.com", "google", 1500).is_err());
    }

    #[test]
    fn extract_code_from_url_and_raw() {
        let (code, state) =
            extract_code_and_state("http://localhost:51121/oauth-callback?state=st1&code=4/abc&scope=email").unwrap();
        assert_eq!(code, "4/abc");
        assert_eq!(state.as_deref(), Some("st1"));

        let (raw, st) = extract_code_and_state("4/raw-code").unwrap();
        assert_eq!(raw, "4/raw-code");
        assert_eq!(st, None);

        assert!(extract_code_and_state("http://localhost:51121/oauth-callback?error=access_denied").is_err());
    }

    #[test]
    fn pkce_s256_matches_rfc7636_vector() {
        // RFC 7636 Appendix B test vector
        assert_eq!(
            pkce_s256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }
}
