//! hermit-jarvis's calls to Jarvis 4's router, with its own Access service token (admitted by client id on the "Jarvis 4 devices"
//! app, router/devices.go): whose machine signed a boot, which aviary sessions exist and in what state, resuming a
//! paused one when its conversation gets a message, and proposing a new one for a conversation begun in the chat (Deyao,
//! 2026-11-18), which starts only once Deyao approves it in the Inbox as any New session.

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// The harness name of these sessions in Jarvis 4.
pub const HARNESS: &str = "aviary";

/// The router's base URL and the device's Access service token.
#[derive(Clone)]
pub struct Jarvis {
    base: String,
    id: String,
    secret: String,
    http: reqwest::Client,
}

impl std::fmt::Debug for Jarvis {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Jarvis")
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

/// `POST /api/machine-signatures/verify` body: a request a session machine signed, as the router's `/m` checks it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyRequest {
    pub machine: String,
    pub method: String,
    pub path: String,
    /// Unix seconds, as signed.
    pub time: String,
    /// The sha256 hex of the body, as signed.
    pub body_sha256: String,
    pub sig: String,
}

/// Its answer: the machine's session as the router knows it (403 for a signature that does not verify).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Verified {
    pub session: String,
    pub harness: String,
    pub state: String,
}

/// Optional GitHub CI condition on a frozen session (`GET /api/remotes?harness=aviary`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GithubWait {
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub run_id: Option<u64>,
    #[serde(default)]
    pub sha: String,
}

/// Time machine metadata reported for a frozen session (`GET /api/remotes?harness=aviary`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeMachine {
    #[serde(default)]
    pub since: Option<String>,
    #[serde(default)]
    pub until: Option<String>,
    #[serde(default)]
    pub github: Option<GithubWait>,
    /// Thaw progress phase reported by the router (`"frozen"`, `"waking"`, `"host"`, `"restoring"`, `"ready"`).
    #[serde(default)]
    pub phase: Option<String>,
    /// RFC3339 timestamp when the current thaw began.
    #[serde(default)]
    pub waking_since: Option<String>,
}

/// Deserializes `Remote.busy` from a boolean, a non-empty string (e.g. `"thawing"` -> `true`),
/// an empty/whitespace string (`false`), or `null` (`false`).
fn deserialize_busy<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct BusyVisitor;

    impl serde::de::Visitor<'_> for BusyVisitor {
        type Value = bool;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a boolean, string, or null")
        }

        fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E> {
            Ok(v)
        }

        fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
            Ok(!v.trim().is_empty())
        }

        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(false)
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(false)
        }
    }

    deserializer.deserialize_any(BusyVisitor)
}

/// One session of `GET /api/remotes?harness=aviary`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Remote {
    pub id: String,
    pub state: String,
    #[serde(default)]
    pub model: String,
    #[serde(default, deserialize_with = "deserialize_busy")]
    pub busy: bool,
    #[serde(default)]
    pub waiting: Option<String>,
    #[serde(default)]
    pub time_machine: Option<TimeMachine>,
}

/// Parsed frozen/thaw metadata for a remote session.
pub type FrozenRemoteMeta = (
    Option<hermit_api::Timestamp>,
    Option<hermit_api::Timestamp>,
    Option<String>,
    Option<String>,
    Option<hermit_api::Timestamp>,
);

impl Remote {
    /// Parses frozen wait metadata (`since`, `until`, human-readable detail, thaw `phase`, `waking_since`)
    /// when `state == FROZEN`.
    #[must_use]
    pub fn frozen_meta(&self) -> FrozenRemoteMeta {
        let parse_ts = |s: &Option<String>| {
            s.as_deref()
                .filter(|x| !x.is_empty())
                .and_then(|x| {
                    time::OffsetDateTime::parse(x, &time::format_description::well_known::Rfc3339)
                        .ok()
                })
                .map(hermit_api::Timestamp::from_datetime)
        };
        let tm = self.time_machine.as_ref();
        let since = tm.and_then(|t| parse_ts(&t.since));
        let until = tm.and_then(|t| parse_ts(&t.until));
        let detail = tm.and_then(|t| t.github.as_ref()).and_then(|g| {
            if g.repo.is_empty() {
                return None;
            }
            if let Some(id) = g.run_id {
                Some(format!("{} run #{id}", g.repo))
            } else if !g.sha.is_empty() {
                let short = &g.sha[..g.sha.len().min(7)];
                Some(format!("{} @{short}", g.repo))
            } else {
                Some(g.repo.clone())
            }
        });
        let phase = tm
            .and_then(|t| t.phase.as_deref())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                if !self.busy {
                    return None;
                }
                let w = self.waiting.as_deref().unwrap_or("").to_ascii_lowercase();
                if w.contains("host") || w.contains("instance") || w.contains("placing") {
                    Some("host".to_owned())
                } else if w.contains("restor")
                    || w.contains("thaw")
                    || w.contains("snapshot")
                    || w.contains("image")
                {
                    Some("restoring".to_owned())
                } else if w.contains("ready") || w.contains("supervisor") {
                    Some("ready".to_owned())
                } else {
                    Some("waking".to_owned())
                }
            });
        let waking_since = tm.and_then(|t| parse_ts(&t.waking_since));
        (since, until, detail, phase, waking_since)
    }
}

/// `GET /api/remotes?harness=aviary`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
struct Listing {
    sessions: Vec<Remote>,
}

/// The router's state of a new session waiting for Deyao's approval.
pub const APPROVAL: &str = "approval";

/// The router's state of a fabric session waiting in the time machine (jarvis4 router/timemachine.go): its machine,
/// supervisor and all, is frozen as it was, and anything that would resume a paused session thaws it.
pub const FROZEN: &str = "frozen";

/// A session state in which its machine is (or is about to be) up.
#[must_use]
pub fn is_up(state: &str) -> bool {
    matches!(state, "started" | "starting" | "resuming")
}

impl Jarvis {
    /// # Errors
    /// When the HTTP client cannot be built.
    pub fn new(base: &str, id: &str, secret: &str) -> anyhow::Result<Self> {
        Ok(Self {
            base: base.trim_end_matches('/').to_owned(),
            id: id.to_owned(),
            secret: secret.to_owned(),
            http: reqwest::Client::builder()
                .tls_backend_preconfigured(aviary_core::http::tls_config())
                .timeout(Duration::from_secs(20))
                .user_agent(concat!("hermit-jarvis/", env!("CARGO_PKG_VERSION")))
                .build()?,
        })
    }

    fn req(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.http
            .request(method, format!("{}{path}", self.base))
            .header("CF-Access-Client-Id", &self.id)
            .header("CF-Access-Client-Secret", &self.secret)
    }

    /// Whose machine signed this. `Ok(None)` when the router says it does not verify.
    ///
    /// # Errors
    /// The router unreachable or answering anything else.
    pub async fn verify(&self, v: &VerifyRequest) -> anyhow::Result<Option<Verified>> {
        let r = self
            .req(reqwest::Method::POST, "/api/machine-signatures/verify")
            .json(v)
            .send()
            .await?;
        match r.status().as_u16() {
            200 => Ok(Some(r.json().await?)),
            403 | 404 => Ok(None),
            s => anyhow::bail!("router answered {s} to a signature check"),
        }
    }

    /// Every aviary session the router lists.
    ///
    /// # Errors
    /// The router unreachable or answering anything but 200.
    pub async fn sessions(&self) -> anyhow::Result<Vec<Remote>> {
        let r = self
            .req(
                reqwest::Method::GET,
                &format!("/api/remotes?harness={HARNESS}"),
            )
            .send()
            .await?;
        if !r.status().is_success() {
            anyhow::bail!("router answered {} to the session list", r.status());
        }
        Ok(r.json::<Listing>().await?.sessions)
    }

    /// Tells the router when the soonest of a session's chat schedules fires next (`None`: none armed). An aviary
    /// session's wakeups are magpie's schedules (Deyao, 2026-11-17); the router counts one as armed (a paused session
    /// keeps its runners) and never fires it: magpie does, and [`Self::resume`] wakes the session for the turn.
    ///
    /// # Errors
    /// The router unreachable or refusing.
    pub async fn set_chat_schedule(
        &self,
        session: &str,
        next_at: Option<time::OffsetDateTime>,
    ) -> anyhow::Result<()> {
        let next = next_at
            .map(|t| t.format(&time::format_description::well_known::Rfc3339))
            .transpose()?;
        let r = self
            .req(
                reqwest::Method::PUT,
                &format!("/api/sessions/{session}/chat-schedule"),
            )
            .json(&serde_json::json!({ "nextAt": next }))
            .send()
            .await?;
        if !r.status().is_success() {
            anyhow::bail!("router answered {} to a chat schedule", r.status());
        }
        Ok(())
    }

    /// Proposes a new aviary session with the defaults (`POST /api/remotes`), idempotent by `request_id` while the
    /// session exists: `Ok(Ok(session))` with its id and state (`approval` until Deyao approves it), `Ok(Err(why))`
    /// when the router refuses it.
    ///
    /// # Errors
    /// The router unreachable or failing (5xx).
    pub async fn propose(&self, request_id: &str) -> anyhow::Result<Result<Remote, String>> {
        let r = self
            .req(reqwest::Method::POST, "/api/remotes")
            .json(&serde_json::json!({ "harness": HARNESS, "requestId": request_id }))
            .send()
            .await?;
        let s = r.status();
        if s.is_success() {
            return Ok(Ok(r.json().await?));
        }
        let body = r.text().await.unwrap_or_default();
        let why = format!("{s}: {}", body.chars().take(300).collect::<String>());
        if s.is_client_error() {
            Ok(Err(why))
        } else {
            anyhow::bail!("router answered {why} to a new session")
        }
    }

    /// Resumes a paused or failed session with no prompt, which needs no approval (the router sends one to Deyao's
    /// Inbox only for a session whose harness never came up on its image: it goes onto the newest).
    ///
    /// # Errors
    /// The router unreachable or refusing.
    pub async fn resume(&self, session: &str) -> anyhow::Result<()> {
        let r = self
            .req(
                reqwest::Method::POST,
                &format!("/api/sessions/{session}/start"),
            )
            .json(&serde_json::json!({}))
            .send()
            .await?;
        if !r.status().is_success() {
            let s = r.status();
            let body = r.text().await.unwrap_or_default();
            anyhow::bail!(
                "router answered {s} to a resume: {}",
                body.chars().take(300).collect::<String>()
            );
        }
        Ok(())
    }

    /// Destroys an aviary session when its conversation is deleted from chat (`DELETE /api/remotes?id=<session>`).
    /// Treats 404 as already destroyed.
    ///
    /// # Errors
    /// The router unreachable or refusing.
    pub async fn destroy(&self, session: &str) -> anyhow::Result<()> {
        let r = self
            .req(
                reqwest::Method::DELETE,
                &format!(
                    "/api/remotes?id={}",
                    hermit_api::routes::encode_component(session)
                ),
            )
            .send()
            .await?;
        let s = r.status();
        if s.is_success() || s == reqwest::StatusCode::NOT_FOUND {
            return Ok(());
        }
        let body = r.text().await.unwrap_or_default();
        anyhow::bail!(
            "router answered {s} to destroy {session}: {}",
            body.chars().take(300).collect::<String>()
        );
    }

    /// Read-only router ops summary (`GET /api/ops?fabric=1&tz=...`), which also carries the embedded
    /// fabric hermit snapshot when the router holds `FABRIC_HERMIT_ADMIN_TOKEN`.
    ///
    /// # Errors
    /// The router unreachable or answering non-2xx.
    pub async fn ops_state(
        &self,
        override_base: Option<&str>,
        tz: Option<&str>,
    ) -> anyhow::Result<serde_json::Value> {
        let base = override_base
            .map(|b| b.trim_end_matches('/'))
            .filter(|b| !b.is_empty())
            .unwrap_or(&self.base);
        let path = match tz.filter(|s| !s.is_empty()) {
            Some(t) => format!(
                "/api/ops?fabric=1&tz={}",
                hermit_api::routes::encode_component(t)
            ),
            None => "/api/ops?fabric=1".to_owned(),
        };
        let r = self
            .http
            .get(format!("{base}{path}"))
            .header("CF-Access-Client-Id", &self.id)
            .header("CF-Access-Client-Secret", &self.secret)
            .timeout(Duration::from_secs(10))
            .send()
            .await?;
        if !r.status().is_success() {
            anyhow::bail!("router {path} answered {}", r.status());
        }
        Ok(r.json().await?)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn remote_busy_deserializes_bool_string_null_and_omitted() {
        let parse = |extra: &str| -> Remote {
            let json = if extra.is_empty() {
                r#"{"id":"s1","state":"frozen"}"#.to_owned()
            } else {
                format!(r#"{{"id":"s1","state":"frozen",{extra}}}"#)
            };
            serde_json::from_str(&json).unwrap()
        };
        assert!(parse(r#""busy":true"#).busy);
        assert!(!parse(r#""busy":false"#).busy);
        assert!(parse(r#""busy":"thawing""#).busy);
        assert!(!parse(r#""busy":"""#).busy);
        assert!(!parse(r#""busy":"   ""#).busy);
        assert!(!parse(r#""busy":null"#).busy);
        assert!(!parse("").busy);
    }
}
