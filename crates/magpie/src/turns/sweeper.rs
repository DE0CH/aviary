//! The turn sweeper and the availability tick (magpie 8.8, 15), on every replica every 5 s.
//!
//! - The availability tick: `last_tick = now()`, and when the last tick is older than 20 s (no replica could reach
//!   the database, or none ran) `available_since = now()` first. Silence is measured only over time magpie could
//!   accept heartbeats, so after an outage of any length a running turn gets a full 90 s for its supervisor's
//!   retried heartbeat to land.
//! - Lapsed driver claims: a waiting turn whose claim lapsed (its replica died) or that no driver claimed gets one.
//! - Deadlines (magpie 8.8): `admitted`/`preparing` at their deadline (15 min) → `sandbox.timeout`; `starting` with `start_turn`
//!   unacknowledged 120 s after ready → `sandbox.unreachable` and `kill {watchdog}` (acknowledged: 30 s more, while
//!   the heartbeat reconciles it, [`super::reports::heartbeat`], until 5 min of magpie-available time after the
//!   acknowledgement; then `sandbox.unreachable` and `kill {watchdog}`, so no starting turn waits for ever);
//!   `running` silent past its deadline → hermit is asked (`gone`, `releasing`, another sandbox or none →
//!   `sandbox.lost`; alive per hermit → 90 s more, until 5 min of silence → `sandbox.unreachable`; hermit unreachable
//!   → 90 s more, no turn is failed on missing evidence); `stopping` 30 s after the stop → `stop.forced` and
//!   `kill {stop}`.
//!
//! `starting` unacknowledged and `stopping` count their 120 s and 30 s, like the running deadline, from the later of
//! their start and `available_since`.
//!
//! The expired turns are claimed with `for update skip locked` (see [`pass`]); each is handled in its own transaction
//! under its conversation's lock, re-checked there; a sweep on another replica that got there first leaves nothing
//! to do. Migrating conversations and `import` turns are skipped.

use futures_util::StreamExt as _;
use hermit_api::sandbox::{SandboxQuery, SandboxState};
use magpie_api::errors::{DataCode, ErrorInfo};
use magpie_api::sandbox::KillReason;
use magpie_api::turns::TurnOutcome;
use time::OffsetDateTime;
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::driver::{self, Driver, lock_id};
use super::end::{self, Ending};
use super::{State, Turn, load, secs, start_turn_status};
use crate::error::Result;
use crate::limits;

/// Starts the sweeper loop of this replica: a pass every `every` ([`limits::SWEEP_EVERY`] in production), the first
/// one `every` after the start.
#[must_use]
pub fn start(d: Driver, every: std::time::Duration) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            if d.draining.is_draining() {
                continue;
            }
            if let Err(e) = availability_tick(&d.pool).await {
                tracing::warn!(error = %e, "availability tick failed");
                continue;
            }
            match pass(&d).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(turns = n, "turn sweep"),
                Err(e) => tracing::warn!(error = %e, "turn sweep failed"),
            }
        }
    })
}

/// One availability tick (magpie 8.8).
///
/// # Errors
/// When the statement fails (Postgres unreachable: the next tick after the outage starts a new period).
pub async fn availability_tick(pool: &aviary_pg::Pool) -> Result<()> {
    pool.get()
        .await?
        .execute(
            "insert into availability (id, available_since, last_tick) values (true, now(), now())
             on conflict (id) do update set
                available_since = case when availability.last_tick < now() - make_interval(secs => $1) then now()
                                       else availability.available_since end,
                last_tick = now()",
            &[&secs(limits::AVAILABILITY_GAP)],
        )
        .await?;
    Ok(())
}

/// One sweep: lapsed claims get a driver, expired deadlines are handled; how many turns it acted on.
///
/// The expired turns are claimed first (`for update skip locked`, their deadline moved [`limits::SWEEP_CLAIM`]
/// ahead), so the replicas' sweeps split them; each is then handled only while its deadline is still the claimed one
/// (a report, a cancel or another sweep that moved it wins). The deadlines that need no hermit call (admitted,
/// preparing, starting, stopping) go first, then the running ones, [`limits::SWEEP_HERMIT_CALLS`] hermit calls at a
/// time, so a hanging hermit never holds a forced stop back.
///
/// # Errors
/// When a statement fails.
pub async fn pass(d: &Driver) -> Result<usize> {
    let conn = d.pool.get().await?;
    let unclaimed = conn
        .query(
            "select t.id from turns t
             where t.state in ('admitted', 'preparing') and (t.driver_until is null or t.driver_until < now())
               and t.origin <> 'import'
             order by t.created_at limit $1",
            &[&limits::SWEEP_BATCH],
        )
        .await?;
    let expired = conn
        .query(
            "update turns t set deadline = now() + make_interval(secs => $2)
             from (select t.id from turns t
                   where t.state not in ('completed', 'failed', 'canceled') and t.deadline < now()
                     and t.origin <> 'import'
                   order by t.deadline limit $1
                   for update of t skip locked) due
             where t.id = due.id
             returning t.id, t.conversation_id, t.state, t.deadline",
            &[&limits::SWEEP_BATCH, &secs(limits::SWEEP_CLAIM)],
        )
        .await?;
    drop(conn);
    let mut n = 0;
    for r in unclaimed {
        driver::spawn(d.clone(), r.get(0));
        n += 1;
    }
    let claimed: Vec<(Uuid, Uuid, State, OffsetDateTime)> = expired
        .iter()
        .map(|r| (r.get(0), r.get(1), State::of(r.get(2)), r.get(3)))
        .collect();
    let (running, rest): (Vec<_>, Vec<_>) = claimed.into_iter().partition(|c| c.2 == State::Running);
    for (turn, conversation, _, at) in rest {
        if handled(turn, expire(d, conversation, turn, at).await) {
            n += 1;
        }
    }
    let results: Vec<(Uuid, Result<bool>)> = futures_util::stream::iter(running)
        .map(|(turn, conversation, _, at)| async move { (turn, expire(d, conversation, turn, at).await) })
        .buffer_unordered(limits::SWEEP_HERMIT_CALLS)
        .collect()
        .await;
    for (turn, r) in results {
        if handled(turn, r) {
            n += 1;
        }
    }
    Ok(n)
}

fn handled(turn: Uuid, r: Result<bool>) -> bool {
    match r {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!(turn = %turn, error = %e, "turn deadline not handled");
            false
        }
    }
}

fn err(code: DataCode, message: &str) -> ErrorInfo {
    ErrorInfo::new(code, message)
}

/// The turn's moment of last sign of life for the running deadline: the later of its start, its conversation's last
/// heartbeat and magpie's availability.
async fn last_life(tx: &aviary_pg::Tx<'_>, turn: Uuid) -> Result<OffsetDateTime> {
    let row = tx
        .query_one(
            "select greatest(coalesce(t.started_at, t.created_at), t.resumed_at, c.heartbeat_at,
                             (select available_since from availability where id))
             from turns t join conversations c on c.id = t.conversation_id where t.id = $1",
            &[&turn],
        )
        .await?;
    Ok(row.get(0))
}

/// What hermit said about a running turn's sandbox.
enum Hermit {
    /// Gone, releasing, another sandbox, or none.
    Lost,
    /// Suspended/frozen while waiting (silent by design; never failed by watchdog).
    Frozen,
    /// Live, last active at.
    Alive(OffsetDateTime),
    /// No answer.
    Unreachable,
}

async fn ask_hermit(d: &Driver, conversation: Uuid, sandbox: Option<Uuid>) -> Hermit {
    let call = d.hermit.get_sandbox(conversation, SandboxQuery::default());
    match tokio::time::timeout(limits::HERMIT_READ_TIMEOUT, call).await {
        Ok(Ok(s)) if matches!(s.state, SandboxState::Gone | SandboxState::Releasing) => Hermit::Lost,
        Ok(Ok(s)) if sandbox.is_some_and(|id| id != s.id) => Hermit::Lost,
        Ok(Ok(s)) if s.state == SandboxState::Frozen => Hermit::Frozen,
        Ok(Ok(s)) => Hermit::Alive(s.last_active_at.datetime()),
        Ok(Err(e)) if e.status() == Some(404) => Hermit::Lost,
        Ok(Err(e)) => {
            tracing::warn!(conversation = %conversation, error = %e, "watchdog: hermit did not answer");
            Hermit::Unreachable
        }
        Err(_) => {
            tracing::warn!(conversation = %conversation, "watchdog: hermit timed out");
            Hermit::Unreachable
        }
    }
}

/// Handles one expired deadline the sweep claimed (`claimed`: the deadline it set); whether it changed the turn.
#[allow(clippy::too_many_lines)] // one match over the states of magpie 8.8, then the running check
async fn expire(d: &Driver, conversation: Uuid, turn_id: Uuid, claimed: OffsetDateTime) -> Result<bool> {
    // the running check asks hermit, outside any transaction: first see whether it is needed
    let first = aviary_pg::tx!(&d.pool, |t| -> Result<(Option<Turn>, bool)> {
        let Some(c) = lock_id(t, conversation).await? else {
            return Ok((None, false));
        };
        let Some(turn) = load(t, conversation, turn_id).await? else {
            return Ok((None, false));
        };
        // a transition since the claim set its own deadline
        if turn.state.is_ended() || turn.deadline != Some(claimed) {
            return Ok((None, false));
        }
        match turn.state {
            State::Admitted | State::Preparing => {
                let e = err(DataCode::SandboxTimeout, "the sandbox was not ready in time");
                end::end(t, &c.person, &turn, Ending::failed(e)).await?;
                Ok((None, true))
            }
            State::Starting => {
                let (_, acked) = start_turn_status(t, &turn).await?;
                // an acknowledged start whose running report and heartbeats never showed it: 5 min, then the watchdog
                let gave_up = acked && {
                    let row = t
                        .query_one(
                            "select greatest((select acked_at from commands where conversation_id = $1 and cmd_seq = $2),
                                             (select available_since from availability where id))
                                    + make_interval(secs => $3) <= now()",
                            &[&turn.conversation, &turn.start_cmd_seq, &secs(limits::SILENCE_MAX)],
                        )
                        .await?;
                    row.get::<_, Option<bool>>(0).unwrap_or(false)
                };
                if acked && !gave_up {
                    t.execute(
                        "update turns set deadline = now() + make_interval(secs => $2) where id = $1",
                        &[&turn.id, &secs(limits::START_ACK_GRACE)],
                    )
                    .await?;
                } else if acked {
                    let e = err(
                        DataCode::SandboxUnreachable,
                        "the supervisor took the turn but never reported it running",
                    );
                    end::end(t, &c.person, &turn, Ending::failed(e).kill(KillReason::Watchdog)).await?;
                } else {
                    // 120 s of magpie-available time after ready: an outage since ready moves the deadline
                    let row = t
                        .query_one(
                            "select greatest(coalesce(ready_at, now()),
                                             (select available_since from availability where id))
                                    + make_interval(secs => $2)
                             from turns where id = $1",
                            &[&turn.id, &secs(limits::START_ACK_TIMEOUT)],
                        )
                        .await?;
                    let due: OffsetDateTime = row.get(0);
                    if due > OffsetDateTime::now_utc() {
                        t.execute("update turns set deadline = $2 where id = $1", &[&turn.id, &due])
                            .await?;
                    } else {
                        let e = err(DataCode::SandboxUnreachable, "the supervisor never took the turn");
                        end::end(t, &c.person, &turn, Ending::failed(e).kill(KillReason::Watchdog)).await?;
                    }
                }
                Ok((None, true))
            }
            State::Stopping => {
                let row = t
                    .query_one(
                        "select greatest(coalesce(stop_requested_at, now()),
                                         (select available_since from availability where id))
                                + make_interval(secs => $2)
                         from turns where id = $1",
                        &[&turn.id, &secs(limits::STOP_TIMEOUT)],
                    )
                    .await?;
                let due: OffsetDateTime = row.get(0);
                if due > OffsetDateTime::now_utc() {
                    t.execute("update turns set deadline = $2 where id = $1", &[&turn.id, &due])
                        .await?;
                } else {
                    let ending = Ending {
                        outcome: TurnOutcome::Canceled,
                        error: Some(err(DataCode::StopForced, "the stop was not confirmed in 30 s")),
                        ..Ending::canceled()
                    };
                    end::end(t, &c.person, &turn, ending.kill(KillReason::Stop)).await?;
                }
                Ok((None, true))
            }
            State::Running => {
                let due = last_life(t, turn.id).await? + limits::HEARTBEAT_DEADLINE;
                if due > OffsetDateTime::now_utc() {
                    t.execute("update turns set deadline = $2 where id = $1", &[&turn.id, &due])
                        .await?;
                    return Ok((None, true));
                }
                Ok((Some(turn), true))
            }
            // a parked turn has no deadline (DECISIONS 17): only one set before it parked can be found here
            State::Parked | State::Completed | State::Failed | State::Canceled => Ok((None, false)),
        }
    })
    .await?;
    let (turn, acted) = first;
    let Some(turn) = turn else {
        return Ok(acted);
    };
    let verdict = ask_hermit(d, conversation, turn.sandbox).await;
    let verdict = &verdict; // borrowed: the transaction may run more than once (aviary_pg::tx!)
    aviary_pg::tx!(&d.pool, |t| -> Result<bool> {
        let Some(c) = lock_id(t, conversation).await? else {
            return Ok(false);
        };
        let Some(turn) = load(t, conversation, turn_id).await? else {
            return Ok(false);
        };
        let now = OffsetDateTime::now_utc();
        if turn.state != State::Running || turn.deadline != Some(claimed) {
            return Ok(false);
        }
        let silent_since = last_life(t, turn.id).await?;
        let more = || async {
            t.execute(
                "update turns set deadline = now() + make_interval(secs => $2) where id = $1",
                &[&turn.id, &secs(limits::HEARTBEAT_DEADLINE)],
            )
            .await
        };
        match verdict {
            Hermit::Lost => {
                let e = err(DataCode::SandboxLost, "the sandbox is gone");
                end::end(t, &c.person, &turn, Ending::failed(e)).await?;
            }
            Hermit::Frozen => {
                t.execute(
                    "update conversations set heartbeat_at = greatest(coalesce(heartbeat_at, '-infinity'::timestamptz), now())
                     where id = $1",
                    &[&conversation],
                )
                .await?;
                more().await?;
            }
            Hermit::Alive(active) if now - *active <= limits::HERMIT_ALIVE_WITHIN => {
                if now - silent_since > limits::SILENCE_MAX {
                    let e = err(
                        DataCode::SandboxUnreachable,
                        "the supervisor went silent while hermit sees it",
                    );
                    end::end(t, &c.person, &turn, Ending::failed(e).kill(KillReason::Watchdog)).await?;
                } else {
                    more().await?;
                }
            }
            Hermit::Alive(_) => {
                let e = err(
                    DataCode::SandboxUnreachable,
                    "the supervisor went silent and hermit sees no activity",
                );
                end::end(t, &c.person, &turn, Ending::failed(e).kill(KillReason::Watchdog)).await?;
            }
            Hermit::Unreachable => {
                more().await?;
            }
        }
        Ok(true)
    })
    .await
}
