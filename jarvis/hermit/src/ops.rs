//! Unified Aviary operator page (`GET /ops/` and `GET /ops/snapshot`) for `hermit-jarvis`.
//!
//! Serves the shared Aviary flight-deck `ops_page.html` and merges:
//! 1. The fabric hermit's `/ops/snapshot` (when `FABRIC_ADMIN_TOKEN` + `FABRIC_OPS_URL` or
//!    `FABRIC_HERMIT_URL` are configured; degrades gracefully when unset or unreachable).
//! 2. Live Gemini API monthly spend directly from Postgres `gemini_spend` vs `HERMIT_GEMINI_BUDGET_USD`.
//! 3. Jarvis 4 router read-only infra/state summary (`GET /api/state` / `GET /api/ops`, gracefully
//!    omitted when unreachable or unavailable).

use std::time::Duration;

use axum::http::{HeaderValue, header};
use hermit_api::ops::{OpsExtraRow, OpsExtraSection};
use hermit_api::time::Timestamp;
use serde_json::{Map, Value, json};
use time::OffsetDateTime;

use crate::app::App;
use crate::db::{self, SandboxRow};
use crate::gemini_budget;

/// The shared Aviary operator page template.
const PAGE: &str = include_str!("../../../crates/hermit/src/ops_page.html");

/// The page's strict CSP (hermit 18.2).
pub const CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; \
                       img-src 'self' data:; frame-ancestors 'none'";

/// Default display time zone for the Jarvis 4 Ops page.
pub const DEFAULT_TZ: &str = "Asia/Hong_Kong";

/// Per-upstream timeout for fabric hermit ops fetches.
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(5);

/// Optional upstream settings for the unified Ops page.
#[derive(Clone, Default)]
pub struct OpsConfig {
    /// Base URL of the fabric hermit (`FABRIC_OPS_URL`, falling back to `FABRIC_HERMIT_URL`).
    pub fabric_ops_url: Option<String>,
    /// Admin or monitor bearer token for the fabric hermit's `GET /ops/snapshot` (`FABRIC_ADMIN_TOKEN`).
    pub fabric_admin_token: Option<String>,
    /// Optional base URL override for the Jarvis router ops endpoint (`ROUTER_URL`).
    pub router_url: Option<String>,
}

impl std::fmt::Debug for OpsConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpsConfig")
            .field("fabric_ops_url", &self.fabric_ops_url)
            .field("has_fabric_admin_token", &self.fabric_admin_token.is_some())
            .field("router_url", &self.router_url)
            .finish()
    }
}

impl OpsConfig {
    /// Reads optional ops upstream environment variables.
    #[must_use]
    pub fn from_env() -> Self {
        let non_empty = |k: &str| {
            aviary_core::env::try_required(k)
                .ok()
                .map(|v| v.trim().trim_end_matches('/').to_owned())
                .filter(|v| !v.is_empty())
        };
        let fabric_ops_url = non_empty("FABRIC_OPS_URL").or_else(|| non_empty("FABRIC_HERMIT_URL"));
        let fabric_admin_token =
            non_empty("FABRIC_ADMIN_TOKEN").or_else(|| non_empty("FABRIC_HERMIT_ADMIN_TOKEN"));
        let router_url = non_empty("ROUTER_URL");
        Self {
            fabric_ops_url,
            fabric_admin_token,
            router_url,
        }
    }
}

/// Renders the shared Aviary operator page HTML for Jarvis 4.
#[must_use]
pub fn render_page(product_name: &str, time_zone: &str) -> String {
    let js = |s: &str| {
        serde_json::to_string(s)
            .unwrap_or_else(|_| "\"\"".into())
            .replace('<', "\\u003c")
    };
    PAGE.replace("{{TITLE}}", &html_escape(&format!("{product_name} Ops")))
        .replace("{{TZ_JSON}}", &js(time_zone))
        .replace("{{PRODUCT_JSON}}", &js(product_name))
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// Sets the operator page's strict CSP and `no-referrer` headers on `GET|HEAD /ops/`.
pub async fn page_headers(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let is_page = req.uri().path() == hermit_api::routes::OPS_PAGE;
    let mut res = next.run(req).await;
    if is_page && res.status().is_success() {
        let h = res.headers_mut();
        h.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(CSP),
        );
        h.insert(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        );
    }
    res
}

/// Sanitizes the requested IANA time zone (keeping ASCII zone names, falling back to [`DEFAULT_TZ`]).
#[must_use]
pub fn safe_tz(tz: Option<&str>) -> String {
    match tz.map(str::trim) {
        Some(z)
            if !z.is_empty()
                && z.len() < 64
                && z.bytes().all(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+')
                }) =>
        {
            z.to_owned()
        }
        _ => DEFAULT_TZ.to_owned(),
    }
}

/// Builds the **Gemini API Budget** card and an optional flight-deck health finding.
#[must_use]
pub fn gemini_budget_section(
    month: &str,
    spent_usd: f64,
    limit_usd: f64,
    key_configured: bool,
) -> (OpsExtraSection, Option<(&'static str, String)>) {
    let pct = if limit_usd > 0.0 {
        (spent_usd / limit_usd) * 100.0
    } else {
        100.0
    };
    let remaining = (limit_usd - spent_usd).max(0.0);
    let (status, spend_tone, finding) = if spent_usd >= limit_usd {
        (
            "exceeded",
            "problem",
            Some((
                "problem",
                format!(
                    "Gemini API monthly budget cap reached (USD {spent_usd:.2} / USD {limit_usd:.2} for {month})"
                ),
            )),
        )
    } else if limit_usd > 0.0 && spent_usd >= limit_usd * gemini_budget::WARN_FRACTION {
        (
            "watch",
            "watch",
            Some((
                "watch",
                format!(
                    "Gemini API monthly budget {pct:.0}% used (USD {spent_usd:.2} / USD {limit_usd:.2} for {month})"
                ),
            )),
        )
    } else {
        ("ok", "ok", None)
    };
    let section = OpsExtraSection {
        title: "Gemini API Budget".into(),
        status: Some(status.into()),
        rows: vec![
            OpsExtraRow {
                label: "Month (UTC)".into(),
                value: month.to_owned(),
                tone: None,
            },
            OpsExtraRow {
                label: "Month-to-date spend".into(),
                value: format!("USD {spent_usd:.2} / USD {limit_usd:.2} ({pct:.0}%)"),
                tone: Some(spend_tone.into()),
            },
            OpsExtraRow {
                label: "Remaining".into(),
                value: format!("USD {remaining:.2}"),
                tone: Some(if remaining <= 0.0 { "problem" } else { "ok" }.into()),
            },
            OpsExtraRow {
                label: "Proxy API key".into(),
                value: if key_configured {
                    "configured".into()
                } else {
                    "not configured".into()
                },
                tone: Some(if key_configured { "ok" } else { "watch" }.into()),
            },
        ],
    };
    (section, finding)
}

/// Builds the **Jarvis Router / Infra** card from a router `/api/state` or `/api/ops` JSON payload.
/// Returns `None` when the payload contains no recognized summary fields.
#[must_use]
pub fn router_infra_section(state: &Value, live_chat_sandboxes: usize) -> Option<OpsExtraSection> {
    let mut rows = Vec::new();
    let mut worst_tone: Option<&str> = None;
    let mut bump_tone = |t: &'static str| {
        worst_tone = Some(match (worst_tone, t) {
            (Some("problem"), _) | (_, "problem") => "problem",
            (Some("watch"), _) | (_, "watch") => "watch",
            (Some("warming"), _) | (_, "warming") => "warming",
            _ => "ok",
        });
    };

    // AWS instances
    if let Some(arr) = state
        .pointer("/aws/instances")
        .or_else(|| state.pointer("/instances"))
        .and_then(Value::as_array)
    {
        let running = arr
            .iter()
            .filter(|i| {
                i.get("state")
                    .and_then(Value::as_str)
                    .is_none_or(|s| s == "running" || s == "pending")
            })
            .count();
        rows.push(OpsExtraRow {
            label: "AWS instances".into(),
            value: format!("{running} running ({} total)", arr.len()),
            tone: Some("ok".into()),
        });
        bump_tone("ok");
    } else if let Some(n) = state
        .pointer("/aws/count")
        .or_else(|| state.pointer("/awsInstances"))
        .and_then(Value::as_u64)
    {
        rows.push(OpsExtraRow {
            label: "AWS instances".into(),
            value: n.to_string(),
            tone: Some("ok".into()),
        });
        bump_tone("ok");
    }

    // Hetzner runners
    if let Some(arr) = state
        .pointer("/runners")
        .or_else(|| state.pointer("/hetzner/runners"))
        .and_then(Value::as_array)
    {
        rows.push(OpsExtraRow {
            label: "Hetzner runners".into(),
            value: format!("{} active", arr.len()),
            tone: Some("ok".into()),
        });
        bump_tone("ok");
    } else if let Some(n) = state
        .pointer("/hetznerRunners")
        .or_else(|| state.pointer("/runnersCount"))
        .and_then(Value::as_u64)
    {
        rows.push(OpsExtraRow {
            label: "Hetzner runners".into(),
            value: format!("{n} active"),
            tone: Some("ok".into()),
        });
        bump_tone("ok");
    }

    // AWS spend vs cap (router /api/ops returns /aws/budget/{spentUsd,limitUsd}; also accept legacy /budget/*)
    let spent = state
        .pointer("/aws/budget/spentUsd")
        .or_else(|| state.pointer("/aws/budget/monthUsd"))
        .or_else(|| state.pointer("/budget/spentUsd"))
        .or_else(|| state.pointer("/budget/monthUsd"))
        .or_else(|| state.pointer("/awsSpendUsd"))
        .and_then(Value::as_f64);
    let cap = state
        .pointer("/aws/budget/limitUsd")
        .or_else(|| state.pointer("/aws/budget/capUsd"))
        .or_else(|| state.pointer("/budget/limitUsd"))
        .or_else(|| state.pointer("/budget/capUsd"))
        .or_else(|| state.pointer("/awsBudgetUsd"))
        .and_then(Value::as_f64);
    if let Some(spent_usd) = spent {
        let (val, tone) = match cap.filter(|&c| c > 0.0) {
            Some(limit_usd) => {
                let pct = (spent_usd / limit_usd) * 100.0;
                let t = if spent_usd >= limit_usd {
                    "problem"
                } else if spent_usd >= limit_usd * 0.8 {
                    "watch"
                } else {
                    "ok"
                };
                (
                    format!("USD {spent_usd:.2} / USD {limit_usd:.2} ({pct:.0}%)"),
                    t,
                )
            }
            None => (format!("USD {spent_usd:.2}"), "ok"),
        };
        rows.push(OpsExtraRow {
            label: "AWS monthly spend".into(),
            value: val,
            tone: Some(tone.into()),
        });
        bump_tone(tone);
    }

    // Gemini Ultra quota
    if let Some(q) = state
        .pointer("/gemini/quota")
        .or_else(|| state.pointer("/geminiUltra"))
        .or_else(|| state.pointer("/geminiQuota"))
    {
        let (val, tone) = if let Some(s) = q.as_str() {
            (s.to_owned(), "ok")
        } else if let Some(obj) = q.as_object() {
            let rem = obj
                .get("remaining")
                .or_else(|| obj.get("remainingPct"))
                .and_then(Value::as_f64);
            let status = obj.get("status").and_then(Value::as_str);
            match (rem, status) {
                (Some(r), Some(s)) => (
                    format!("{r:.0}% ({s})"),
                    if r <= 10.0 { "watch" } else { "ok" },
                ),
                (Some(r), None) => (
                    format!("{r:.0}% remaining"),
                    if r <= 10.0 { "watch" } else { "ok" },
                ),
                (None, Some(s)) => (s.to_owned(), if s == "ok" { "ok" } else { "watch" }),
                (None, None) => (q.to_string(), "ok"),
            }
        } else {
            (q.to_string(), "ok")
        };
        rows.push(OpsExtraRow {
            label: "Gemini Ultra quota".into(),
            value: val,
            tone: Some(tone.into()),
        });
        bump_tone(tone);
    }

    // Kernel health (router /api/ops returns /kernel/{ok,serving,...})
    if let Some(k) = state.pointer("/kernel") {
        let healthy = k
            .get("healthy")
            .or_else(|| k.get("ok"))
            .and_then(Value::as_bool);
        let copy = k
            .get("serving")
            .or_else(|| k.get("activeCopy"))
            .or_else(|| k.get("copy"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let status = k
            .get("status")
            .or_else(|| k.get("state"))
            .and_then(Value::as_str);
        let (val, tone) = match (healthy, status, copy) {
            (Some(true), _, Some(c)) => (format!("healthy ({c})"), "ok"),
            (Some(true), _, None) => ("healthy".into(), "ok"),
            (Some(false), Some(s), _) => (format!("unhealthy: {s}"), "problem"),
            (Some(false), None, _) => ("unhealthy".into(), "problem"),
            (None, Some(s), Some(c)) => (
                format!("{s} ({c})"),
                if s.eq_ignore_ascii_case("ok") || s.eq_ignore_ascii_case("healthy") {
                    "ok"
                } else {
                    "watch"
                },
            ),
            (None, Some(s), None) => (
                s.to_owned(),
                if s.eq_ignore_ascii_case("ok") || s.eq_ignore_ascii_case("healthy") {
                    "ok"
                } else {
                    "watch"
                },
            ),
            (None, None, Some(c)) => (format!("active copy {c}"), "ok"),
            (None, None, None) => ("reported".into(), "ok"),
        };
        rows.push(OpsExtraRow {
            label: "Kernel health".into(),
            value: val,
            tone: Some(tone.into()),
        });
        bump_tone(tone);
    }

    // Sessions summary from router if present
    if let Some(sessions) = state.pointer("/sessions").and_then(Value::as_array) {
        rows.push(OpsExtraRow {
            label: "Router sessions".into(),
            value: format!(
                "{} total · {} live in chat",
                sessions.len(),
                live_chat_sandboxes
            ),
            tone: Some("ok".into()),
        });
        bump_tone("ok");
    }

    if rows.is_empty() {
        return None;
    }
    Some(OpsExtraSection {
        title: "Jarvis Router / Infra".into(),
        status: worst_tone.map(str::to_owned),
        rows,
    })
}

fn level_rank(level: &str) -> u8 {
    match level {
        "ok" => 0,
        "warming" => 1,
        "watch" => 2,
        "blind" => 3,
        "problem" => 4,
        _ => 0,
    }
}

fn push_finding(snapshot: &mut Value, level: &str, about: &str, text: String) {
    let cur = snapshot
        .pointer("/health/state")
        .and_then(Value::as_str)
        .unwrap_or("ok");
    let next_state = if level_rank(level) > level_rank(cur) {
        level
    } else {
        cur
    };
    let mut findings = snapshot
        .pointer("/health/findings")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    findings.push(json!({"level": level, "about": about, "text": text}));
    findings.sort_by(|a, b| {
        let la = a.get("level").and_then(Value::as_str).unwrap_or("ok");
        let lb = b.get("level").and_then(Value::as_str).unwrap_or("ok");
        level_rank(lb).cmp(&level_rank(la))
    });
    snapshot["health"] = json!({"state": next_state, "findings": findings});
}

fn sandboxes_json(rows: &[SandboxRow], now: OffsetDateTime) -> Value {
    let list: Vec<Value> = rows
        .iter()
        .map(|r| {
            let age_s = (now - r.created_at).whole_seconds().max(0);
            let idle_s = (now - r.last_active_at).whole_seconds().max(0);
            json!({
                "id": r.id,
                "conversationId": r.conversation_id,
                "owner": r.person,
                "host": r.machine,
                "status": r.state.as_str(),
                "phase": r.phase.map(|p| p.as_str()),
                "busy": r.busy,
                "createdAt": Timestamp::from_datetime(r.created_at),
                "lastActiveAt": Timestamp::from_datetime(r.last_active_at),
                "expiresAt": Timestamp::from_datetime(r.expires_at),
                "ageS": age_s,
                "idleS": idle_s,
                "migrations": 0,
                "releasePending": r.pending.as_ref().map(|p| json!({
                    "reason": p.reason,
                    "force": p.force,
                    "refusals": 0,
                    "askedAt": p.deadline_at,
                })),
                "reporting": true,
            })
        })
        .collect();
    json!({
        "maxActive": rows.len().max(10),
        "idleMinutes": 30 * 24 * 60,
        "maxLifetimeHours": 30 * 24,
        "list": list,
    })
}

/// Merges an optional fabric hermit snapshot with `hermit-jarvis`'s local sandboxes and `extraSections`.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn merge_snapshot(
    fabric_snapshot: Option<Value>,
    fabric_error: Option<String>,
    product: &str,
    tz: &str,
    live: &[SandboxRow],
    extra_sections: Vec<OpsExtraSection>,
    gemini_finding: Option<(&'static str, String)>,
    now: OffsetDateTime,
) -> Value {
    let mut doc = match fabric_snapshot {
        Some(mut v) if v.is_object() => {
            v["product"] = json!(product);
            v["chat"] = json!(true);
            if v.get("at").is_none_or(Value::is_null) {
                v["at"] = json!(Timestamp::from_datetime(now));
            }
            if v.get("tz").is_none_or(Value::is_null) {
                v["tz"] = json!(tz);
            }
            v
        }
        _ => {
            let mut errors = Map::new();
            if let Some(ref e) = fabric_error {
                errors.insert("hosts".into(), Value::String(e.clone()));
            }
            json!({
                "at": Timestamp::from_datetime(now),
                "tz": tz,
                "product": product,
                "fabric": "jarvis4",
                "sandboxImage": "",
                "recentMinutes": 15,
                "chat": true,
                "service": {"available": false, "deployments": []},
                "hosts": {"maxHosts": null, "list": []},
                "gatewayMissing": false,
                "sandboxes": sandboxes_json(live, now),
                "scaler": null,
                "recent": {"failedStarts": 0, "hostErrors": 0, "modelErrors": null, "blocked": null, "list": []},
                "controls": {"sandboxesEnabled": true, "disabledReason": null, "freshHostUntil": null},
                "replicas": [],
                "hostsGone": {"count24h": 0, "list": []},
                "events": [],
                "starts": {
                    "summary": {"n": 0, "ok": 0, "failed": 0, "p50Ms": null, "p95Ms": null, "quiet": 0},
                    "releases": [],
                    "list": [],
                },
                "errors": errors,
                "health": {"state": "ok", "findings": []},
            })
        }
    };

    if let Some(err) = fabric_error {
        push_finding(
            &mut doc,
            "blind",
            "page",
            format!("Could not read fabric: {err}"),
        );
    }
    if let Some((level, text)) = gemini_finding {
        push_finding(&mut doc, level, "budget", text);
    }

    if !extra_sections.is_empty() {
        let mut combined = doc
            .get("extraSections")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for sec in extra_sections {
            if let Ok(v) = serde_json::to_value(sec) {
                combined.push(v);
            }
        }
        doc["extraSections"] = Value::Array(combined);
    }

    doc
}

/// Fetches the fabric hermit's `/ops/snapshot?tz=...` when both URL and admin token are configured.
async fn fetch_fabric_snapshot(app: &App, tz: &str) -> Option<Result<Value, String>> {
    let (Some(url), Some(token)) = (
        app.ops.fabric_ops_url.as_deref(),
        app.ops.fabric_admin_token.as_deref(),
    ) else {
        return None;
    };
    let endpoint = format!(
        "{}/ops/snapshot?tz={}",
        url,
        hermit_api::routes::encode_component(tz)
    );
    let res = match app
        .http
        .get(endpoint)
        .bearer_auth(token)
        .header("aviary-protocol", "hermit-core=1")
        .timeout(UPSTREAM_TIMEOUT)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => return Some(Err(format!("fabric hermit unreachable: {e}"))),
    };
    let status = res.status();
    if !status.is_success() {
        return Some(Err(format!("fabric hermit: HTTP {status}")));
    }
    match res.json::<Value>().await {
        Ok(v) => Some(Ok(v)),
        Err(e) => Some(Err(format!("fabric hermit: bad snapshot JSON: {e}"))),
    }
}

/// Builds the unified `/ops/snapshot` JSON for `hermit-jarvis`.
///
/// # Errors
/// A database error reading live sandboxes.
pub async fn snapshot(app: &App, tz: Option<&str>) -> Result<Value, aviary_pg::Error> {
    let tz = safe_tz(tz);
    let (live_res, gemini_res, fabric_res, router_res) = tokio::join!(
        db::live(&app.pool),
        gemini_budget::current_month_spend_usd(&app.pool),
        fetch_fabric_snapshot(app, &tz),
        app.jarvis
            .ops_state(app.ops.router_url.as_deref(), Some(&tz)),
    );
    let live = live_res?;
    let month = gemini_budget::current_month_utc();
    let mut extra_sections = Vec::new();
    let mut gemini_finding = None;

    match gemini_res {
        Ok(spent_usd) => {
            let (sec, finding) = gemini_budget_section(
                &month,
                spent_usd,
                app.gemini_budget_usd,
                app.gemini_api_key.is_some(),
            );
            extra_sections.push(sec);
            gemini_finding = finding;
        }
        Err(e) => {
            tracing::warn!(error = %e, "could not read gemini_spend for ops snapshot");
            extra_sections.push(OpsExtraSection {
                title: "Gemini API Budget".into(),
                status: Some("blind".into()),
                rows: vec![OpsExtraRow {
                    label: "Ledger".into(),
                    value: format!("unavailable: {e}"),
                    tone: Some("blind".into()),
                }],
            });
        }
    }

    let mut router_fabric_snapshot: Option<Value> = None;
    let mut router_fabric_error: Option<String> = None;
    match router_res {
        Ok(state) => {
            if let Some(snap) = state.get("fabricSnapshot").filter(|v| v.is_object()) {
                router_fabric_snapshot = Some(snap.clone());
            } else if let Some(err) = state.get("fabricError").and_then(Value::as_str) {
                router_fabric_error = Some(err.to_owned());
            }
            if let Some(sec) = router_infra_section(&state, live.len()) {
                extra_sections.push(sec);
            }
        }
        Err(e) => {
            tracing::debug!(error = %e, "router ops state unavailable (omitted)");
        }
    }

    let (fabric_snapshot, fabric_error) = match fabric_res {
        Some(Ok(v)) => (Some(v), None),
        Some(Err(e)) => (router_fabric_snapshot, Some(e)),
        None => (router_fabric_snapshot, router_fabric_error),
    };

    Ok(merge_snapshot(
        fabric_snapshot,
        fabric_error,
        &app.settings.product.name,
        &tz,
        &live,
        extra_sections,
        gemini_finding,
        OffsetDateTime::now_utc(),
    ))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn renders_shared_aviary_ops_page_with_jarvis_branding() {
        let html = render_page("Jarvis 4", DEFAULT_TZ);
        assert!(html.contains("<title>Jarvis 4 Ops</title>"));
        assert!(html.contains("<h1>Jarvis 4 Ops</h1>"));
        assert!(html.contains("\"Asia/Hong_Kong\""));
        assert!(html.contains("d.extraSections"));
        assert!(!html.contains("{{"), "every placeholder must be filled");
    }

    #[test]
    fn gemini_budget_section_reflects_ok_watch_and_exceeded_states() {
        let (ok, f_ok) = gemini_budget_section("2026-12", 12.50, 100.0, true);
        assert_eq!(ok.title, "Gemini API Budget");
        assert_eq!(ok.status.as_deref(), Some("ok"));
        assert!(f_ok.is_none());
        assert_eq!(ok.rows[1].value, "USD 12.50 / USD 100.00 (12%)");
        assert_eq!(ok.rows[2].value, "USD 87.50");

        let (watch, f_watch) = gemini_budget_section("2026-12", 85.0, 100.0, true);
        assert_eq!(watch.status.as_deref(), Some("watch"));
        assert_eq!(f_watch.unwrap().0, "watch");

        let (over, f_over) = gemini_budget_section("2026-12", 102.30, 100.0, false);
        assert_eq!(over.status.as_deref(), Some("exceeded"));
        assert_eq!(f_over.unwrap().0, "problem");
        assert_eq!(over.rows[2].value, "USD 0.00");
        assert_eq!(over.rows[3].value, "not configured");
    }

    #[test]
    fn router_infra_section_parses_instances_runners_budget_quota_and_kernel() {
        let state = json!({
            "aws": {"instances": [{"id": "i-1", "state": "running"}, {"id": "i-2", "state": "stopped"}]},
            "runners": [{"id": "r-1"}, {"id": "r-2"}],
            "budget": {"spentUsd": 42.50, "limitUsd": 150.0},
            "gemini": {"quota": {"remaining": 75.0, "status": "ok"}},
            "kernel": {"healthy": true, "activeCopy": "blue"},
            "sessions": [{"id": "s1"}, {"id": "s2"}, {"id": "s3"}],
        });
        let sec = router_infra_section(&state, 2).unwrap();
        assert_eq!(sec.title, "Jarvis Router / Infra");
        assert_eq!(sec.status.as_deref(), Some("ok"));
        assert_eq!(sec.rows.len(), 6);
        assert_eq!(sec.rows[0].value, "1 running (2 total)");
        assert_eq!(sec.rows[1].value, "2 active");
        assert_eq!(sec.rows[2].value, "USD 42.50 / USD 150.00 (28%)");
        assert_eq!(sec.rows[3].value, "75% (ok)");
        assert_eq!(sec.rows[4].value, "healthy (blue)");
        assert_eq!(sec.rows[5].value, "3 total · 2 live in chat");

        // Empty router response is gracefully omitted
        assert!(router_infra_section(&json!({}), 0).is_none());
    }

    #[test]
    fn merge_snapshot_preserves_fabric_and_appends_extra_sections() {
        let fabric = json!({
            "at": "2026-12-09T06:00:00.000Z",
            "tz": "UTC",
            "product": "Fabric",
            "fabric": "gvisor-aws",
            "hosts": {"maxHosts": 5, "list": []},
            "health": {"state": "ok", "findings": []},
        });
        let (gemini, finding) = gemini_budget_section("2026-12", 90.0, 100.0, true);
        let merged = merge_snapshot(
            Some(fabric),
            None,
            "Jarvis 4",
            "UTC",
            &[],
            vec![gemini],
            finding,
            OffsetDateTime::now_utc(),
        );
        assert_eq!(merged["product"], "Jarvis 4");
        assert_eq!(merged["chat"], true);
        assert_eq!(merged["fabric"], "gvisor-aws");
        assert_eq!(merged["extraSections"][0]["title"], "Gemini API Budget");
        assert_eq!(merged["health"]["state"], "watch");
        assert_eq!(merged["health"]["findings"][0]["about"], "budget");
    }

    #[test]
    fn merge_snapshot_degrades_gracefully_without_fabric() {
        let (gemini, finding) = gemini_budget_section("2026-12", 5.0, 100.0, true);
        let doc = merge_snapshot(
            None,
            None,
            "Jarvis 4",
            DEFAULT_TZ,
            &[],
            vec![gemini],
            finding,
            OffsetDateTime::now_utc(),
        );
        assert_eq!(doc["product"], "Jarvis 4");
        assert_eq!(doc["chat"], true);
        assert_eq!(doc["health"]["state"], "ok");
        assert_eq!(doc["extraSections"][0]["title"], "Gemini API Budget");
        assert!(doc["sandboxes"]["list"].is_array());
    }
}
