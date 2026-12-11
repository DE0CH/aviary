//! One-time idempotent importer for legacy Jarvis 1–4 `.jsonl` archive transcripts into `magpie` Postgres
//! (Priority 1F §7).
//!
//! Imported transcripts are stored as read-only (`closed_reason` set) conversations with standard `events`,
//! `rows`, and `row_seqs` rows so `magpie`'s hybrid keyword + `pgvector` semantic search indexes and returns
//! them automatically without changing live conversations or retiring `services/search` prematurely.

use std::path::{Path, PathBuf};

use aviary_pg::Pool;
use magpie_api::rows::{AssistantItem, RowItem, UserItem};
use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use crate::conversations::ensure_person;
use crate::error::{Error, Result};

/// Maximum UTF-8 byte length stored in `events.text` (matching `magpie` search's 64 KiB cap).
pub const MAX_EVENT_TEXT_BYTES: usize = 65_536;

/// `closed_reason` stored on imported legacy transcripts so they remain archived and read-only.
pub const ARCHIVE_CLOSED_REASON: &str = "Archived Jarvis 1-4 transcript (read-only)";

/// Role of an extracted legacy transcript message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegacyRole {
    User,
    Assistant,
}

impl LegacyRole {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
        }
    }
}

/// One user or assistant message parsed from a legacy Claude/Jarvis `.jsonl` transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyMessage {
    pub role: LegacyRole,
    pub message_id: String,
    pub text: String,
    pub at: Option<OffsetDateTime>,
}

/// Summary returned by [`import_archive_dir`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportSummary {
    pub files_scanned: usize,
    pub conversations_imported: usize,
    pub conversations_skipped: usize,
    pub messages_imported: usize,
}

/// Truncates `s` to at most `max_bytes` UTF-8 bytes on a character boundary.
#[must_use]
pub fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn extract_text_content(content: &Value) -> Option<String> {
    match content {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        Value::Array(items) => {
            let mut parts = Vec::new();
            for item in items {
                if item.get("type").and_then(Value::as_str) == Some("text")
                    && let Some(t) = item.get("text").and_then(Value::as_str)
                {
                    let trimmed = t.trim();
                    if !trimmed.is_empty() {
                        parts.push(trimmed);
                    }
                }
            }
            (!parts.is_empty()).then(|| parts.join("\n\n"))
        }
        _ => None,
    }
}

fn parse_timestamp(v: &Value) -> Option<OffsetDateTime> {
    v.get("timestamp")
        .or_else(|| v.get("at"))
        .and_then(Value::as_str)
        .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok())
}

/// Parses a legacy Claude/Jarvis `.jsonl` transcript into user/assistant text messages, skipping
/// meta/tool-only lines and malformed JSON lines cleanly.
#[must_use]
pub fn parse_legacy_jsonl(raw: &str) -> Vec<LegacyMessage> {
    let mut out = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if v.get("isMeta").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let kind = v
            .get("type")
            .and_then(Value::as_str)
            .or_else(|| v.get("message").and_then(|m| m.get("role")).and_then(Value::as_str));
        let role = match kind {
            Some("user") => LegacyRole::User,
            Some("assistant") => LegacyRole::Assistant,
            _ => continue,
        };
        let content = v
            .get("message")
            .and_then(|m| m.get("content"))
            .or_else(|| v.get("content"));
        let Some(text) = content.and_then(extract_text_content) else {
            continue;
        };
        let message_id = v
            .get("message")
            .and_then(|m| m.get("id"))
            .and_then(Value::as_str)
            .or_else(|| v.get("uuid").and_then(Value::as_str))
            .map_or_else(|| format!("legacy-line-{}", idx + 1), str::to_owned);
        out.push(LegacyMessage {
            role,
            message_id,
            text: truncate_utf8(&text, MAX_EVENT_TEXT_BYTES).to_owned(),
            at: parse_timestamp(&v),
        });
    }
    out
}

/// Derives a stable, human-readable title and idempotent `create_key` from a relative archive path.
#[must_use]
pub fn archive_metadata(rel: &str) -> (String, String) {
    let normalized = rel.replace('\\', "/");
    let create_key = format!("legacy-archive:{normalized}");
    let title = Path::new(&normalized)
        .parent()
        .and_then(Path::file_name)
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty() && *s != ".")
        .or_else(|| Path::new(&normalized).file_stem().and_then(|s| s.to_str()))
        .unwrap_or("Legacy archive")
        .to_owned();
    (create_key, title)
}

fn collect_jsonl_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> std::io::Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let file_name = entry.file_name();
        if file_name.to_str().is_some_and(|n| n.starts_with('.')) {
            continue;
        }
        let ft = entry.file_type()?;
        if ft.is_dir() {
            collect_jsonl_files(root, &path, out)?;
        } else if ft.is_file() && path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, path));
        }
    }
    Ok(())
}

async fn insert_legacy_message(
    t: &aviary_pg::Tx<'_>,
    conv_id: Uuid,
    seq: i64,
    fallback_at: OffsetDateTime,
    msg: &LegacyMessage,
) -> Result<()> {
    let at = msg.at.unwrap_or(fallback_at);
    let is_prompt = msg.role == LegacyRole::User;
    let role_str = msg.role.as_str();
    let event_data = json!({"legacyImport": true, "role": role_str, "messageId": msg.message_id});
    t.execute(
        "insert into events (conversation_id, seq, kind, at, data, text, is_prompt)
         values ($1, $2, $3, $4, $5, $6, $7)",
        &[&conv_id, &seq, &role_str, &at, &event_data, &msg.text, &is_prompt],
    )
    .await?;

    let item = match msg.role {
        LegacyRole::User => RowItem::User(UserItem {
            message_id: msg.message_id.clone(),
            client_message_id: None,
            text: msg.text.clone(),
            images: Vec::new(),
            files: Vec::new(),
            viewer: None,
        }),
        LegacyRole::Assistant => RowItem::Assistant(AssistantItem {
            message_id: msg.message_id.clone(),
            block_index: 0,
            text: msg.text.clone(),
            error: None,
        }),
    };
    let item_json = serde_json::to_value(&item)?;
    let source_seqs = vec![seq];
    t.execute(
        "insert into rows (conversation_id, row_id, seq_end, kind, at, item, source_seqs, message_id, block_index, is_prompt)
         values ($1, $2, $2, $3, $4, $5, $6, $7, 0, $8)",
        &[
            &conv_id,
            &seq,
            &role_str,
            &at,
            &item_json,
            &source_seqs,
            &msg.message_id,
            &is_prompt,
        ],
    )
    .await?;
    t.execute(
        "insert into row_seqs (conversation_id, seq, row_id) values ($1, $2, $2)",
        &[&conv_id, &seq],
    )
    .await?;
    Ok(())
}

async fn import_one_archive(pool: &Pool, person: &str, rel: &str, messages: &[LegacyMessage]) -> Result<bool> {
    let (create_key, title) = archive_metadata(rel);
    let now = OffsetDateTime::now_utc();
    let first_at = messages.iter().find_map(|m| m.at).unwrap_or(now);
    let last_at = messages.iter().rev().find_map(|m| m.at).unwrap_or(first_at);
    let last_user_at = messages
        .iter()
        .rev()
        .find(|m| m.role == LegacyRole::User)
        .and_then(|m| m.at)
        .or(Some(last_at));
    let cid = Uuid::now_v7();
    let origin = json!({"kind": "legacy_archive", "source": rel});
    let msg_count = i64::try_from(messages.len()).unwrap_or(i64::MAX);
    let key_ref = create_key.as_str();
    let title_ref = title.as_str();
    let origin_ref = &origin;

    aviary_pg::tx!(pool, |t| -> Result<bool> {
        ensure_person(t, person).await?;
        let row = t
            .query_opt(
                "insert into conversations
                    (id, person, create_key, title, name_source, created_at, activity_at, last_user_message_at,
                     head_seq, row_head, closed_reason, origin)
                 values ($1, $2, $3, $4, 'title', $5, $6, $7, $8, $8, $9, $10)
                 on conflict (person, create_key) do nothing
                 returning id",
                &[
                    &cid,
                    &person,
                    &key_ref,
                    &title_ref,
                    &first_at,
                    &last_at,
                    &last_user_at,
                    &msg_count,
                    &ARCHIVE_CLOSED_REASON,
                    origin_ref,
                ],
            )
            .await?;

        let Some(conv_row) = row else {
            return Ok(false);
        };
        let conv_id: Uuid = conv_row.get(0);

        for (i, msg) in messages.iter().enumerate() {
            let seq = i64::try_from(i + 1).unwrap_or(i64::MAX);
            insert_legacy_message(t, conv_id, seq, first_at, msg).await?;
        }
        Ok(true)
    })
    .await
}

/// Imports every non-hidden `.jsonl` transcript under `dir` into `person`'s `magpie` archive as
/// read-only conversations (`ON CONFLICT (person, create_key) DO NOTHING` for idempotency).
///
/// # Errors
/// Returns an error if `dir` cannot be read or a Postgres transaction fails.
pub async fn import_archive_dir(pool: &Pool, person: &str, dir: &Path) -> Result<ImportSummary> {
    let normalized_person = person.trim().to_ascii_lowercase();
    let mut files = Vec::new();
    collect_jsonl_files(dir, dir, &mut files)
        .map_err(|e| Error::Internal(format!("scan legacy archive {}: {e}", dir.display())))?;

    let mut summary = ImportSummary {
        files_scanned: files.len(),
        ..ImportSummary::default()
    };

    for (rel, path) in files {
        let raw =
            std::fs::read_to_string(&path).map_err(|e| Error::Internal(format!("read {}: {e}", path.display())))?;
        let messages = parse_legacy_jsonl(&raw);
        if messages.is_empty() {
            summary.conversations_skipped += 1;
            continue;
        }
        if import_one_archive(pool, &normalized_person, &rel, &messages).await? {
            summary.conversations_imported += 1;
            summary.messages_imported += messages.len();
        } else {
            summary.conversations_skipped += 1;
        }
    }

    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_legacy_jsonl_extracts_user_and_assistant_text_and_skips_meta_and_tools() {
        let sample = concat!(
            r#"{"type":"user","uuid":"u1","timestamp":"2026-10-01T12:00:00Z","message":{"role":"user","content":"Hello Jarvis"}}"#,
            "\n",
            r#"{"type":"user","isMeta":true,"uuid":"u2","message":{"role":"user","content":"internal caveat"}}"#,
            "\n",
            r#"{"type":"user","uuid":"u3","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}}"#,
            "\n",
            r#"{"type":"assistant","timestamp":"2026-10-01T12:00:05Z","message":{"id":"m1","role":"assistant","content":[{"type":"thinking","thinking":"..."},{"type":"text","text":"Hi Deyao!"}]}}"#,
            "\n",
            "not valid json\n"
        );
        let msgs = parse_legacy_jsonl(sample);
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].role, LegacyRole::User);
        assert_eq!(msgs[0].message_id, "u1");
        assert_eq!(msgs[0].text, "Hello Jarvis");
        assert!(msgs[0].at.is_some());
        assert_eq!(msgs[1].role, LegacyRole::Assistant);
        assert_eq!(msgs[1].message_id, "m1");
        assert_eq!(msgs[1].text, "Hi Deyao!");
    }

    #[test]
    fn truncate_utf8_respects_multibyte_char_boundaries() {
        let s = "香港你好世界";
        assert_eq!(truncate_utf8(s, 7), "香港");
        assert_eq!(truncate_utf8(s, 100), s);
    }

    #[test]
    fn archive_metadata_derives_idempotent_key_and_title() {
        let (k, t) = archive_metadata("2026-10-12-uk-esim/transcript.jsonl");
        assert_eq!(k, "legacy-archive:2026-10-12-uk-esim/transcript.jsonl");
        assert_eq!(t, "2026-10-12-uk-esim");
    }
}
