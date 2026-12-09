//! Per-person Personal Environment store (`user_env` + `user_env_revisions`):
//! stores a person's personal `CLAUDE.md` and named skill Markdown files in Postgres with monotonically
//! increasing revision numbers so edits have an atomic audit trail and one-click revert.

use std::collections::BTreeMap;

use aviary_pg::Pool;
use magpie_api::Timestamp;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::conversations::{Person, ensure_person};
use crate::error::{Error, Result};

/// Maximum size of personal `CLAUDE.md` (128 KiB).
pub const CLAUDE_MD_MAX_BYTES: usize = 128 * 1024;
/// Maximum number of personal skills per person.
pub const SKILLS_MAX_COUNT: usize = 64;
/// Maximum size of a single skill's Markdown body (64 KiB).
pub const SKILL_BODY_MAX_BYTES: usize = 64 * 1024;
/// Maximum length of a skill name.
pub const SKILL_NAME_MAX_CHARS: usize = 64;

/// A person's current personal environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserEnv {
    /// Personal `CLAUDE.md` instructions (empty when unset).
    pub claude_md: String,
    /// Personal skills keyed by skill name (`"skill-name" -> markdown body`).
    pub skills: BTreeMap<String, String>,
    /// Current revision (0 when no personal environment has ever been saved).
    pub revision: i64,
    /// Timestamp of the current revision, if saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<Timestamp>,
}

/// One historical revision of a person's personal environment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserEnvRevision {
    /// Monotonic revision number (starting at 1).
    pub revision: i64,
    /// Personal `CLAUDE.md` snapshot at this revision.
    pub claude_md: String,
    /// Personal skills snapshot at this revision.
    pub skills: BTreeMap<String, String>,
    /// When this revision was saved.
    pub updated_at: Timestamp,
}

/// Validates a personal environment payload before persistence.
///
/// # Errors
/// 400 `bad_request` when `claude_md` or any skill exceeds size/name rules.
pub fn validate(claude_md: &str, skills: &BTreeMap<String, String>) -> Result<()> {
    if claude_md.len() > CLAUDE_MD_MAX_BYTES {
        return Err(Error::bad_request(format!(
            "claude_md exceeds {CLAUDE_MD_MAX_BYTES} bytes"
        )));
    }
    if skills.len() > SKILLS_MAX_COUNT {
        return Err(Error::bad_request(format!("at most {SKILLS_MAX_COUNT} skills allowed")));
    }
    for (name, body) in skills {
        if !is_valid_skill_name(name) {
            return Err(Error::bad_request(format!("invalid skill name: {name}")));
        }
        if body.len() > SKILL_BODY_MAX_BYTES {
            return Err(Error::bad_request(format!(
                "skill '{name}' exceeds {SKILL_BODY_MAX_BYTES} bytes"
            )));
        }
    }
    Ok(())
}

/// Whether `name` is a safe skill identifier: 1..=64 ASCII alphanumerics, `-`, or `_`, starting with an alphanumeric.
#[must_use]
pub fn is_valid_skill_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= SKILL_NAME_MAX_CHARS
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn parse_skills(v: serde_json::Value) -> BTreeMap<String, String> {
    serde_json::from_value::<BTreeMap<String, String>>(v).unwrap_or_default()
}

/// Loads `person`'s current personal environment (empty default with `revision == 0` when never saved).
///
/// # Errors
/// A statement error.
pub async fn get(pool: &Pool, person: &str) -> Result<UserEnv> {
    let conn = pool.get().await?;
    let row = conn
        .query_opt(
            "select claude_md, skills_json, revision, updated_at from user_env where person = $1",
            &[&person],
        )
        .await?;
    Ok(match row {
        Some(r) => UserEnv {
            claude_md: r.get(0),
            skills: parse_skills(r.get(1)),
            revision: r.get(2),
            updated_at: Some(Timestamp(r.get::<_, OffsetDateTime>(3))),
        },
        None => UserEnv {
            claude_md: String::new(),
            skills: BTreeMap::new(),
            revision: 0,
            updated_at: None,
        },
    })
}

/// Atomically saves a new revision of `person`'s personal environment and appends a snapshot to `user_env_revisions`.
///
/// # Errors
/// 400 `bad_request`, 403 `view_as_read_only`; a statement error.
pub async fn put(pool: &Pool, person: &Person, claude_md: String, skills: BTreeMap<String, String>) -> Result<UserEnv> {
    person.refuse_view_as()?;
    validate(&claude_md, &skills)?;
    let skills_json = serde_json::to_value(&skills)?;
    let now = OffsetDateTime::now_utc();
    let (claude_ref, skills_ref) = (&claude_md, &skills_json);
    let rev = aviary_pg::tx!(pool, |t| -> Result<i64> {
        ensure_person(t, &person.email).await?;
        let row = t
            .query_one(
                "insert into user_env (person, claude_md, skills_json, revision, updated_at)
                 values ($1, $2, $3, 1, $4)
                 on conflict (person) do update
                   set claude_md = excluded.claude_md,
                       skills_json = excluded.skills_json,
                       revision = user_env.revision + 1,
                       updated_at = excluded.updated_at
                 returning revision",
                &[&person.email, claude_ref, skills_ref, &now],
            )
            .await?;
        let rev: i64 = row.get(0);
        t.execute(
            "insert into user_env_revisions (person, revision, claude_md, skills_json, updated_at)
             values ($1, $2, $3, $4, $5)",
            &[&person.email, &rev, claude_ref, skills_ref, &now],
        )
        .await?;
        Ok(rev)
    })
    .await?;
    Ok(UserEnv {
        claude_md,
        skills,
        revision: rev,
        updated_at: Some(Timestamp(now)),
    })
}

/// Lists up to `limit` most-recent revisions of `person`'s personal environment, newest first.
///
/// # Errors
/// A statement error.
pub async fn history(pool: &Pool, person: &str, limit: u32) -> Result<Vec<UserEnvRevision>> {
    let lim = i64::from(limit.clamp(1, 100));
    let conn = pool.get().await?;
    let rows = conn
        .query(
            "select revision, claude_md, skills_json, updated_at
             from user_env_revisions
             where person = $1
             order by revision desc
             limit $2",
            &[&person, &lim],
        )
        .await?;
    Ok(rows
        .into_iter()
        .map(|r| UserEnvRevision {
            revision: r.get(0),
            claude_md: r.get(1),
            skills: parse_skills(r.get(2)),
            updated_at: Timestamp(r.get::<_, OffsetDateTime>(3)),
        })
        .collect())
}

/// Reverts `person`'s personal environment to `target_revision` by writing its snapshot as a new monotonic revision.
///
/// # Errors
/// 403 `view_as_read_only`, 404 when `target_revision` does not exist; a statement error.
pub async fn revert(pool: &Pool, person: &Person, target_revision: i64) -> Result<UserEnv> {
    person.refuse_view_as()?;
    let conn = pool.get().await?;
    let row = conn
        .query_opt(
            "select claude_md, skills_json from user_env_revisions where person = $1 and revision = $2",
            &[&person.email, &target_revision],
        )
        .await?
        .ok_or_else(Error::not_found)?;
    let claude_md: String = row.get(0);
    let skills = parse_skills(row.get(1));
    put(pool, person, claude_md, skills).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_name_validation_accepts_identifiers_and_rejects_paths() {
        assert!(is_valid_skill_name("deploy-guide"));
        assert!(is_valid_skill_name("v2_notes"));
        assert!(!is_valid_skill_name(""));
        assert!(!is_valid_skill_name("-leading-dash"));
        assert!(!is_valid_skill_name("../escape"));
        assert!(!is_valid_skill_name("a/b"));
        assert!(!is_valid_skill_name(&"a".repeat(SKILL_NAME_MAX_CHARS + 1)));
    }

    #[test]
    fn validate_checks_sizes_and_skill_names() {
        let mut skills = BTreeMap::new();
        skills.insert("notes".into(), "# Notes".into());
        assert!(validate("hello", &skills).is_ok());

        let oversized = "x".repeat(CLAUDE_MD_MAX_BYTES + 1);
        assert!(validate(&oversized, &skills).is_err());

        skills.insert("../bad".into(), "x".into());
        assert!(validate("hello", &skills).is_err());
    }
}
