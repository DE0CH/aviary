//! Per-person Personal Environment contract (`CLAUDE.md` + named skill Markdown files with atomic revision history).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::Timestamp;

/// A person's current personal environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserEnv {
    /// Personal instructions Markdown (empty when unset).
    #[serde(default)]
    pub claude_md: String,
    /// Personal skills keyed by skill name (`"skill-name" -> markdown body`).
    #[serde(default)]
    pub skills: BTreeMap<String, String>,
    /// Current revision (0 when no personal environment has ever been saved).
    #[serde(default)]
    pub revision: i64,
    /// Timestamp of the current revision, if saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<Timestamp>,
}

/// Request body for `PUT /v1/user-env` and `PUT /v1/sandbox/user-env`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PutUserEnvRequest {
    /// Personal instructions Markdown.
    #[serde(default)]
    pub claude_md: String,
    /// Personal skills keyed by skill name (`"skill-name" -> markdown body`).
    #[serde(default)]
    pub skills: BTreeMap<String, String>,
}

/// One historical revision of a person's personal environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserEnvRevision {
    /// Monotonic revision number (starting at 1).
    pub revision: i64,
    /// Personal instructions Markdown snapshot at this revision.
    #[serde(default)]
    pub claude_md: String,
    /// Personal skills snapshot at this revision.
    #[serde(default)]
    pub skills: BTreeMap<String, String>,
    /// When this revision was saved.
    pub updated_at: Timestamp,
}

/// Query for `GET /v1/user-env/revisions`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserEnvRevisionsQuery {
    /// Maximum revisions to return (1..=100; default 20).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// Response body for `GET /v1/user-env/revisions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserEnvRevisionsResponse {
    /// Revisions newest first.
    #[serde(default)]
    pub revisions: Vec<UserEnvRevision>,
}

/// Request body for `POST /v1/user-env/revert`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevertUserEnvRequest {
    /// Revision number to restore as a new monotonic revision.
    pub revision: i64,
}
