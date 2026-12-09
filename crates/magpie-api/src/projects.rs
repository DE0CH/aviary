//! Personal projects/folders with shared `/project` storage (`AGENTS.md`, `MEMORY.md`, uploaded/AI files) and
//! project-scoped past-conversation search for sandboxes.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::Timestamp;
use crate::conversations::ListState;
use crate::search::QueryEmbedding;

/// Project name limit, characters after trimming.
pub const PROJECT_NAME_MAX_CHARS: usize = 120;
/// Maximum messages returned in one page of `GET /v1/sandbox/project/conversations/{otherId}/messages`.
pub const SANDBOX_MESSAGES_MAX: u32 = 100;
/// Default messages returned when `limit` is absent.
pub const SANDBOX_MESSAGES_DEFAULT: u32 = 50;

/// One project belonging to a person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    /// A `UUIDv4` / `UUIDv7`.
    pub id: Uuid,
    /// Display name shown in the sidebar and project header.
    pub name: String,
    /// When the project was created.
    pub created_at: Timestamp,
    /// Last rename or activity.
    pub updated_at: Timestamp,
    /// Non-null while soft-deleted (in Recently deleted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<Timestamp>,
    /// When a soft-deleted project will be permanently purged (30 days after `deleted_at`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purge_at: Option<Timestamp>,
    /// Number of active conversations (when active) or conversations deleted with this project (when in Trash).
    #[serde(default)]
    pub conversation_count: u64,
    /// Whether this project is isolated into its own search space (two-way isolation from normal chats and other isolated projects).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub isolated: bool,
    /// Search space id when `isolated` is true (`None` for the person's shared default search space).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_space_id: Option<Uuid>,
}

/// `GET /v1/projects` query.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectListQuery {
    /// `active` when absent; `deleted` for Recently deleted projects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<ListState>,
}

/// `GET /v1/projects`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectList {
    /// Active (by `updatedAt` desc) or Recently deleted (by `deletedAt` desc) projects.
    pub projects: Vec<Project>,
}

/// `POST /v1/projects`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateProjectRequest {
    /// Display name (trimmed, 1..=120 chars).
    pub name: String,
    /// When true, isolates conversations in this project into their own search space.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub isolated: bool,
}

/// `PATCH /v1/projects/{projectId}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchProjectRequest {
    /// New display name (trimmed, 1..=120 chars).
    pub name: String,
}

/// `GET /v1/projects/{projectId}/files` query.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectFilesQuery {
    /// Relative folder inside `/project`; default `""` (root).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Pagination cursor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// One entry in `/project`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectFileEntry {
    /// Entry name within the listed directory.
    pub name: String,
    /// `"file"`, `"dir"`, `"symlink"`, or `"other"`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Size in bytes (0 for directories).
    pub size: u64,
    /// Last modification time.
    pub mtime: Timestamp,
}

/// `GET /v1/projects/{projectId}/files` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectFilesResponse {
    /// Listed relative path (`""` for root).
    pub path: String,
    /// Entries sorted by name.
    pub entries: Vec<ProjectFileEntry>,
    /// Cursor for the next page, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// `GET` / `PUT` / `DELETE /v1/projects/{projectId}/files/raw` query.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRawFileQuery {
    /// Relative path inside `/project` (no `..` or NUL).
    pub path: String,
    /// Serve inline (GET only) for safe images/PDF/text.
    #[serde(default, with = "crate::flag01", skip_serializing_if = "crate::flag01::is_false")]
    pub inline: bool,
}

/// One conversation listed by `GET /v1/sandbox/project/conversations`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxProjectConversation {
    /// Conversation id.
    pub id: Uuid,
    /// Conversation title, if set.
    pub title: Option<String>,
    /// When the conversation was created.
    pub created_at: Timestamp,
    /// Last activity time.
    pub updated_at: Timestamp,
}

/// `GET /v1/sandbox/project/conversations` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxProjectConversations {
    /// The project's id.
    pub project_id: Uuid,
    /// The project's name.
    pub project_name: String,
    /// Other active conversations in this project (excluding the caller's own), newest first.
    pub conversations: Vec<SandboxProjectConversation>,
}

/// `POST /v1/sandbox/project/search` request body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxProjectSearchRequest {
    /// Search query text.
    pub q: String,
    /// Maximum hits (1..=50, default 20).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Optional query vector (same format as `POST /v1/search`) for semantic + keyword hybrid search.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedding: Option<QueryEmbedding>,
}

/// `GET /v1/sandbox/project/conversations/{otherId}/messages` query.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxProjectMessagesQuery {
    /// Return messages with `seq > after`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<u64>,
    /// Page size (1..=100, default 50).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// One user or assistant message from another conversation in the same project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxProjectMessage {
    /// Event sequence number.
    pub seq: u64,
    /// `"user"` or `"assistant"`.
    pub role: String,
    /// Message timestamp.
    pub at: Timestamp,
    /// Message text.
    pub text: String,
}

/// `GET /v1/sandbox/project/conversations/{otherId}/messages` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxProjectMessages {
    /// The conversation read.
    pub conversation_id: Uuid,
    /// Its title, if any.
    pub title: Option<String>,
    /// Messages in ascending `seq` order.
    pub messages: Vec<SandboxProjectMessage>,
    /// Whether more messages exist after `next_after`.
    pub has_more: bool,
    /// Pass as `after` for the next page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_after: Option<u64>,
}

/// `POST /v1/projects/{projectId}/uploads` request body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateProjectUploadRequest {
    /// Relative path inside `/project`.
    pub path: String,
    /// Declared total byte length.
    pub length: u64,
}

/// Resumable project file upload state (`POST|GET|PATCH /v1/projects/{projectId}/uploads[/{uploadId}]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectUpload {
    /// Upload session id.
    pub id: Uuid,
    /// Relative path inside `/project`.
    pub path: String,
    /// Declared total byte length.
    pub length: u64,
    /// Bytes persisted on disk so far.
    pub offset: u64,
    /// Whether the final byte has been committed atomically into `/project`.
    #[serde(default)]
    pub completed: bool,
}

/// `PATCH /v1/projects/{projectId}/uploads/{uploadId}?offset=` query.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchProjectUploadQuery {
    /// Expected current offset on the server.
    pub offset: u64,
}

/// One live share link for a project (`GET|POST /v1/projects/{projectId}/shares`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectShareRef {
    /// Base64url share id (22 chars).
    pub id: String,
    /// When the snapshot link was created.
    pub created_at: Timestamp,
}

/// `GET /v1/projects/{projectId}/shares` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSharesList {
    /// Live (non-revoked) share links, newest first.
    pub shares: Vec<ProjectShareRef>,
}

/// `GET /v1/project-shares/{shareId}` response: read-only snapshot of a shared project's context & files
/// (never includes private conversations).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectShareView {
    /// Share id.
    pub id: String,
    /// Project display name at the time of sharing.
    pub name: String,
    /// Owner's local-part display name.
    pub owner_name: String,
    /// Whether the caller owns this share link.
    pub is_owner: bool,
    /// When the snapshot was created.
    pub created_at: Timestamp,
    /// Snapshot `AGENTS.md` content, if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// Snapshot `MEMORY.md` content, if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<String>,
    /// Snapshot root file entries.
    pub files: Vec<ProjectFileEntry>,
}
