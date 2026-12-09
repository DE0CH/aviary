//! Real-time monthly USD spend metering and hard budget stop for Google AI Studio Gemini API calls proxied
//! through `hermit-jarvis` (`POST /gemini/v1/messages`).
//!
//! Keeping `HERMIT_GEMINI_KEY` exclusively on `hermit-jarvis` (never on session sandboxes) and gating every
//! upstream call against Postgres `gemini_spend` gives immediate enforcement alongside Google AI Studio's
//! upstream cap/prepay (which has ~10-minute telemetry lag).

use aviary_pg::Pool;
use time::OffsetDateTime;
use uuid::Uuid;

/// Default hard monthly budget cap in USD (Deyao, 2026-12-08).
pub const DEFAULT_MONTHLY_BUDGET_USD: f64 = 100.0;

/// Fraction of monthly budget at which a warning is logged.
pub const WARN_FRACTION: f64 = 0.80;

/// Result of a pre-request monthly budget check.
#[derive(Debug, Clone, PartialEq)]
pub enum BudgetDecision {
    Allowed {
        month: String,
        spent_usd: f64,
        limit_usd: f64,
    },
    Exceeded {
        month: String,
        spent_usd: f64,
        limit_usd: f64,
    },
}

/// Current UTC calendar month formatted as `YYYY-MM`.
#[must_use]
pub fn current_month_utc() -> String {
    month_utc(OffsetDateTime::now_utc())
}

#[must_use]
pub fn month_utc(now: OffsetDateTime) -> String {
    format!("{:04}-{:02}", now.year(), u8::from(now.month()))
}

/// Conservative paid-tier Gemini API USD pricing estimator (per 1M tokens).
///
/// Uses Gemini Pro/4 upper-bound standard paid rates (`<=200k` prompt: `$2.00` uncached input, `$0.20` cached
/// input, `$12.00` output+thinking; `>200k` prompt: `$4.00` uncached input, `$0.40` cached input, `$18.00`
/// output+thinking) so real-time budget enforcement errs on the side of safety rather than under-counting.
#[must_use]
pub fn estimate_cost_usd(
    model: &str,
    uncached_input_tokens: u64,
    cached_input_tokens: u64,
    output_tokens: u64,
) -> f64 {
    let total_prompt = uncached_input_tokens.saturating_add(cached_input_tokens);
    let long_ctx = total_prompt > 200_000;
    let is_flash = model.contains("flash") || model.contains("hydrogen");
    let (in_per_m, cached_per_m, out_per_m) = if is_flash {
        if long_ctx {
            (0.60, 0.06, 3.50)
        } else {
            (0.30, 0.03, 2.50)
        }
    } else if long_ctx {
        (4.00, 0.40, 18.00)
    } else {
        (2.00, 0.20, 12.00)
    };
    let m = 1_000_000.0;
    (uncached_input_tokens as f64 / m) * in_per_m
        + (cached_input_tokens as f64 / m) * cached_per_m
        + (output_tokens as f64 / m) * out_per_m
}

/// Sum of recorded USD spend for `month` (`YYYY-MM`).
///
/// # Errors
/// A Postgres query error.
pub async fn month_spend_usd(pool: &Pool, month: &str) -> Result<f64, aviary_pg::Error> {
    let row = pool
        .get()
        .await?
        .query_one(
            "select coalesce(sum(cost_usd), 0.0)::double precision from gemini_spend where month = $1",
            &[&month],
        )
        .await?;
    Ok(row.get::<_, f64>(0))
}

/// Sum of recorded USD spend for the current UTC calendar month (`YYYY-MM`).
///
/// # Errors
/// A Postgres query error.
pub async fn current_month_spend_usd(pool: &Pool) -> Result<f64, aviary_pg::Error> {
    month_spend_usd(pool, &current_month_utc()).await
}

/// Checks whether the current UTC month is still under `limit_usd`.
///
/// # Errors
/// A Postgres query error.
pub async fn check_budget(pool: &Pool, limit_usd: f64) -> Result<BudgetDecision, aviary_pg::Error> {
    let month = current_month_utc();
    let spent_usd = month_spend_usd(pool, &month).await?;
    if spent_usd >= limit_usd {
        Ok(BudgetDecision::Exceeded {
            month,
            spent_usd,
            limit_usd,
        })
    } else {
        Ok(BudgetDecision::Allowed {
            month,
            spent_usd,
            limit_usd,
        })
    }
}

/// Records one completed Gemini API call's token counts and estimated USD spend in Postgres.
pub async fn record_spend(
    pool: &Pool,
    conversation_id: Uuid,
    sandbox_id: Uuid,
    model: &str,
    usage: crate::anthropic_gemini::GeminiUsage,
    limit_usd: f64,
) {
    if usage.uncached_input_tokens == 0
        && usage.cached_input_tokens == 0
        && usage.output_tokens == 0
    {
        return;
    }
    let month = current_month_utc();
    let cost_usd = estimate_cost_usd(
        model,
        usage.uncached_input_tokens,
        usage.cached_input_tokens,
        usage.output_tokens,
    );
    let in_i = i64::try_from(usage.uncached_input_tokens).unwrap_or(i64::MAX);
    let cached_i = i64::try_from(usage.cached_input_tokens).unwrap_or(i64::MAX);
    let out_i = i64::try_from(usage.output_tokens).unwrap_or(i64::MAX);
    match pool.get().await {
        Ok(c) => {
            if let Err(e) = c
                .execute(
                    "insert into gemini_spend (month, conversation_id, sandbox_id, model, input_tokens, cached_input_tokens, output_tokens, cost_usd)
                     values ($1, $2, $3, $4, $5, $6, $7, $8)",
                    &[
                        &month,
                        &conversation_id,
                        &sandbox_id,
                        &model,
                        &in_i,
                        &cached_i,
                        &out_i,
                        &cost_usd,
                    ],
                )
                .await
            {
                tracing::warn!(error = %e, model, "failed to record gemini_spend row");
                return;
            }
            if let Ok(total) = month_spend_usd(pool, &month).await
                && limit_usd > 0.0
                && total >= limit_usd * WARN_FRACTION
            {
                tracing::warn!(
                    month,
                    spent_usd = total,
                    limit_usd,
                    "Gemini API monthly spend reached warning/cap threshold"
                );
            }
        }
        Err(e) => tracing::warn!(error = %e, "pool error recording gemini_spend"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_gemini_4_neon_cost_conservatively() {
        // 100k uncached input ($0.20) + 50k cached ($0.01) + 10k output ($0.12) = $0.33
        let cost = estimate_cost_usd("gemini-4-neon", 100_000, 50_000, 10_000);
        assert!((cost - 0.33).abs() < 1e-9, "got {cost}");

        // >200k prompt triggers long-context tier: 250k uncached ($1.00) + 100k cached ($0.04) + 50k output ($0.90) = $1.94
        let long = estimate_cost_usd("gemini-4-neon", 250_000, 100_000, 50_000);
        assert!((long - 1.94).abs() < 1e-9, "got {long}");
    }

    #[test]
    fn formats_month_utc() {
        let dt = OffsetDateTime::from_unix_timestamp(1_796_731_200).expect("valid timestamp");
        assert_eq!(month_utc(dt), "2026-12");
    }
}
