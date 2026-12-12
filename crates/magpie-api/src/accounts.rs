//! Per-person OAuth (BYOA) account contract (LOCKED §7.3).
//!
//! Users may connect personal OAuth accounts (`google`, `claude`) stored encrypted per `person` in magpie.
//! Conversations carry `authSource: "org" | "personal"` (default `"org"`). Sandboxes only ever read the
//! owning `person`'s decrypted token when `authSource == "personal"`.

use serde::{Deserialize, Serialize};

use crate::{Harness, Timestamp};

/// Which credential source a conversation uses for model calls.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AuthSource {
    /// Org-billed API credentials (default).
    #[default]
    Org,
    /// User's connected personal OAuth (BYOA) account.
    Personal,
}

impl AuthSource {
    /// Wire/DB representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Org => "org",
            Self::Personal => "personal",
        }
    }

    /// Parses `"org"` or `"personal"`.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "org" => Some(Self::Org),
            "personal" => Some(Self::Personal),
            _ => None,
        }
    }

    /// `true` when `Org` (used for `skip_serializing_if` to keep wire payloads clean).
    #[must_use]
    pub const fn is_org(&self) -> bool {
        matches!(self, Self::Org)
    }
}

/// Supported personal OAuth (BYOA) providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OAuthProvider {
    /// Google OAuth (Antigravity / Gemini personal subscription).
    Google,
    /// Claude OAuth (Claude Code personal subscription).
    Claude,
}

impl OAuthProvider {
    /// All supported providers in display order.
    pub const ALL: [Self; 2] = [Self::Google, Self::Claude];

    /// Wire/DB identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::Claude => "claude",
        }
    }

    /// Parses `"google"` or `"claude"`.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "google" => Some(Self::Google),
            "claude" => Some(Self::Claude),
            _ => None,
        }
    }

    /// Maps a harness to its personal OAuth provider, if supported.
    #[must_use]
    pub fn for_harness(harness: Harness) -> Option<Self> {
        match harness.as_str() {
            "antigravity" => Some(Self::Google),
            "claude" => Some(Self::Claude),
            _ => None,
        }
    }

    /// The harness whose models this personal OAuth provider powers.
    #[must_use]
    pub const fn harness_name(self) -> &'static str {
        match self {
            Self::Google => "antigravity",
            Self::Claude => "claude",
        }
    }
}

/// Safe public summary of one provider's connection state for the signed-in person (never carries tokens).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthAccountSummary {
    /// `"google"` or `"claude"`.
    pub provider: OAuthProvider,
    /// Whether the person currently has a connected OAuth token stored.
    pub connected: bool,
    /// Connected account email (empty when disconnected).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub email: String,
    /// Connected subscription plan label (e.g. `"Google AI Ultra"`, empty when disconnected or unknown).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub plan: String,
    /// Whether personal model rows for this provider appear in the model selector (default true).
    #[serde(default = "default_true")]
    pub show_in_model_selector: bool,
    /// When connected, if connected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connected_at: Option<Timestamp>,
}

const fn default_true() -> bool {
    true
}

/// Response body for `GET /v1/accounts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountsResponse {
    /// One entry per supported provider (`google`, `claude`).
    #[serde(default)]
    pub accounts: Vec<OAuthAccountSummary>,
}

/// Request body for `PUT /v1/accounts/{provider}` (connect / update personal OAuth token).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpsertAccountRequest {
    /// Connected account email displayed as the subtitle in Settings and the model selector.
    pub email: String,
    /// Optional plan name (e.g. `"Google AI Ultra"`, `"Claude Max"`).
    #[serde(default)]
    pub plan: String,
    /// OAuth refresh/access token stored encrypted at rest, scoped strictly to `(person, provider)`.
    pub refresh_token: String,
    /// Initial visibility in the model selector (defaults to `true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_in_model_selector: Option<bool>,
}

/// Request body for `PATCH /v1/accounts/{provider}` (toggle visibility without revoking token).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAccountRequest {
    /// Show or hide personal model rows for this provider in the model selector.
    pub show_in_model_selector: bool,
}

/// Query for `GET /v1/sandbox/oauth-token`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxOAuthTokenQuery {
    /// `"google"` or `"claude"`.
    pub provider: String,
}

/// Response body for `GET /v1/sandbox/oauth-token` (lease-authenticated, scoped strictly to owning person).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxOAuthToken {
    /// `"google"` or `"claude"`.
    pub provider: OAuthProvider,
    /// Connected account email.
    pub email: String,
    /// Decrypted OAuth token for the owning person.
    pub token: String,
}
