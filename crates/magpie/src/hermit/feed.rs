//! The hermit feed follower (magpie 8.7): the job leader long-polls hermit's sandbox-events feed
//! (`GET /v1/sandbox-events?after=<seq>&limit=500&waitMs=25000`, 35 s timeout) from `hermit_feed.after_seq`
//! (`latest` on the first start), and applies each page in one transaction with the cursor, so a takeover mid-page
//! applies it again (every effect is idempotent) and never skips one.
//!
//! For each event: the conversation's recorded sandbox (`hermit_sandbox`, `hermit_state`, `hermit_version`) when it
//! is newer (unknown conversations are ignored); for `gone`: the lease of that sandbox is cleared, a
//! turn of that sandbox ends (`sandbox.lost`; `sandbox.busy` / `sandbox.failed` for a start that failed) or, when
//! its `start_turn` was never acknowledged, goes back to preparing for a new sandbox, and a held conversation goes
//! idle. A 410 `cursor_expired` re-reads the sandbox of every conversation with an active turn or a lease and
//! continues from `latest` once every re-read was answered (else the next step recovers again).

use std::sync::Arc;

use aviary_pg::{Leader, Tx};
use hermit_api::Timestamp;
use hermit_api::sandbox::{Cursor, SandboxEvent, SandboxEventsQuery, SandboxQuery, SandboxState};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::changes;
use crate::error::{Error, Result};
use crate::limits;
use crate::turns::driver::{Driver, Gone, Seen, frozen_from_event, gone_verdict, lock_id, reacquire, record_sandbox};
use crate::turns::end::{self, Ending};
use crate::turns::{active, start_turn_status};

/// Starts following the feed while this replica leads.
#[must_use]
pub fn spawn(leader: Arc<Leader>, d: Driver) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut leading = leader.is_leader();
        loop {
            if d.draining.is_draining() {
                return;
            }
            if !*leading.borrow() {
                if leading.changed().await.is_err() {
                    return;
                }
                continue;
            }
            if !leader.confirm().await {
                tokio::time::sleep(limits::FEED_RETRY).await;
                continue;
            }
            if let Err(e) = step(&d).await {
                tracing::warn!(error = %e, "hermit feed: pass failed");
                tokio::time::sleep(limits::FEED_RETRY).await;
            }
        }
    })
}

async fn cursor(d: &Driver) -> Result<Option<i64>> {
    let conn = d.pool.get().await?;
    conn.execute("insert into hermit_feed default values on conflict do nothing", &[])
        .await?;
    Ok(conn
        .query_one("select after_seq from hermit_feed where id", &[])
        .await?
        .get(0))
}

async fn store(d: &Driver, seq: u64) -> Result<()> {
    let seq = i64::try_from(seq).unwrap_or(i64::MAX);
    d.pool
        .get()
        .await?
        .execute(
            "update hermit_feed set after_seq = greatest(coalesce(after_seq, 0), $1), updated_at = now() where id",
            &[&seq],
        )
        .await?;
    Ok(())
}

async fn head(d: &Driver) -> Result<u64> {
    let q = SandboxEventsQuery {
        after: Cursor::Latest,
        limit: None,
        wait_ms: None,
    };
    match tokio::time::timeout(limits::FEED_TIMEOUT, d.hermit.sandbox_events(q)).await {
        Ok(Ok(page)) => Ok(page.head_seq),
        Ok(Err(e)) => Err(Error::Internal(format!("hermit feed: {e}"))),
        Err(_) => Err(Error::Internal("hermit feed: timed out".into())),
    }
}

/// One long-poll of the feed and its page, or the first start, or a recovery after `cursor_expired`.
///
/// # Errors
/// When hermit cannot be reached or a statement fails (the caller retries).
pub async fn step(d: &Driver) -> Result<()> {
    let Some(after) = cursor(d).await? else {
        let h = head(d).await?;
        store(d, h).await?;
        tracing::info!(head = h, "hermit feed: following from latest");
        return Ok(());
    };
    let after_u64 = u64::try_from(after).unwrap_or(0);
    let q = SandboxEventsQuery {
        after: Cursor::Seq(after_u64),
        limit: Some(limits::FEED_LIMIT),
        wait_ms: Some(limits::FEED_WAIT_MS),
    };
    let page = match tokio::time::timeout(limits::FEED_TIMEOUT, d.hermit.sandbox_events(q)).await {
        Ok(Ok(page)) => page,
        Ok(Err(e)) if e.status() == Some(410) => return recover(d).await,
        Ok(Err(e)) => return Err(Error::Internal(format!("hermit feed: {e}"))),
        Err(_) => return Ok(()),
    };
    // If hermit's event log was reset or cut over to a fresh database, our stored cursor is ahead of hermit's
    // head_seq: hermit returns 200 with empty events forever unless we recover and re-sync every stale conversation.
    if after_u64 > page.head_seq {
        tracing::warn!(
            after = after_u64,
            head = page.head_seq,
            "hermit feed: cursor ahead of hermit head (database reset or cutover), recovering"
        );
        return recover(d).await;
    }
    let Some(last) = page.events.iter().map(|e| e.seq).max() else {
        return Ok(());
    };
    let last = i64::try_from(last).unwrap_or(i64::MAX);
    let page = &page; // borrowed: the transaction may run more than once (aviary_pg::tx!)
    let spawn_turns = aviary_pg::tx!(&d.pool, |t| -> Result<Vec<Uuid>> {
        let mut to_spawn = Vec::new();
        for ev in &page.events {
            if let Some(turn_id) = apply(t, ev).await? {
                to_spawn.push(turn_id);
            }
        }
        t.execute(
            "update hermit_feed set after_seq = greatest(coalesce(after_seq, 0), $1), updated_at = now() where id",
            &[&last],
        )
        .await?;
        Ok(to_spawn)
    })
    .await?;
    for turn_id in spawn_turns {
        crate::turns::driver::spawn(d.clone(), turn_id);
    }
    Ok(())
}

/// Applies one feed event (or one re-read sandbox) in `tx`. Returns a newly admitted rollback recovery
/// turn id when the caller should spawn its driver after commit.
///
/// # Errors
/// When a statement fails.
pub async fn apply(tx: &Tx<'_>, ev: &SandboxEvent) -> Result<Option<Uuid>> {
    let Some(c) = lock_id(tx, ev.conversation_id).await? else {
        return Ok(None);
    };
    let frozen = frozen_from_event(ev);
    record_sandbox(
        tx,
        ev.conversation_id,
        ev.sandbox_id,
        ev.state,
        ev.phase,
        frozen.as_ref(),
        ev.version,
        Seen::Feed,
    )
    .await?;
    if ev.state == SandboxState::Frozen && ev.phase == Some(hermit_api::sandbox::SandboxPhase::Rollback) {
        return reconcile_rollback(tx, &c, ev.conversation_id, ev).await;
    }
    if ev.state != SandboxState::Gone {
        return Ok(None);
    }
    gone(tx, &c, ev.conversation_id, ev.sandbox_id, ev).await?;
    Ok(None)
}

/// Reconciles a Tier-4 generational rollback event from hermit: ends any interrupted active turn with
/// `sandbox.rollback` (carrying the checkpoint timestamp so the UI renders `RollbackDivider`), and — only
/// when an active turn was actually interrupted — admits a hidden verify-first `<rollback-recovery>` turn
/// (idempotent per seq) that runs on a clean restart of the rolled-back `/workspace` checkpoint.
async fn reconcile_rollback(
    tx: &Tx<'_>,
    c: &crate::turns::driver::Conv,
    conversation: Uuid,
    ev: &SandboxEvent,
) -> Result<Option<Uuid>> {
    let taken_ts = ev.frozen_since.unwrap_or(ev.at);
    let taken_dt = taken_ts.datetime();
    let taken_rfc = taken_dt
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| taken_ts.to_string());
    let hhmm = format!("{:02}:{:02}", taken_dt.hour(), taken_dt.minute());

    let Some(turn) = active(tx, conversation).await?.filter(|t| !t.state.is_ended()) else {
        // Conversation was idle when the host vanished; do not spuriously replay an already-finished turn.
        return Ok(None);
    };

    let replay_text = tx
        .query_opt(
            "select data->>'text' from events
             where conversation_id = $1 and kind = 'user.sent' and (turn_id = $2 or at >= $3)
             order by seq desc limit 1",
            &[&conversation, &turn.id, &taken_dt],
        )
        .await
        .ok()
        .flatten()
        .and_then(|r| r.get::<_, Option<String>>(0))
        .filter(|s| !s.trim().is_empty());

    let err = magpie_api::errors::ErrorInfo {
        code: magpie_api::errors::DataCode::SandboxRollback,
        message: format!("Host interrupted — rolled back to checkpoint {taken_rfc}"),
        status: None,
        detail: Some(taken_rfc.clone()),
        retry_after_s: None,
    };
    end::end(tx, &c.person, &turn, Ending::failed(err)).await?;

    let person = crate::conversations::Person {
        email: c.person.clone(),
        viewer: None,
    };
    let req = magpie_api::turns::SendRequest {
        client_message_id: format!("rollback-replay-{}", ev.seq),
        text: crate::turns::rollback_recovery_message(&taken_rfc, &hhmm, replay_text.as_deref()),
        images: Vec::new(),
        files: Vec::new(),
    };
    match crate::turns::admit_first(tx, conversation, &person, &req).await {
        Ok(started) => Ok(Some(started.id)),
        Err(e) => {
            tracing::warn!(
                conversation = %conversation,
                error = %e,
                "rollback recovery turn skipped"
            );
            Ok(None)
        }
    }
}

async fn gone(
    tx: &Tx<'_>,
    c: &crate::turns::driver::Conv,
    conversation: Uuid,
    sandbox: Uuid,
    ev: &SandboxEvent,
) -> Result<()> {
    tx.execute(
        "update conversations set lease_id = null, lease_sandbox = null where id = $1 and lease_sandbox = $2",
        &[&conversation, &sandbox],
    )
    .await?;
    // nothing waits on the person in a sandbox that is gone (its commands went with it)
    if tx
        .execute(
            "update conversations set waiting_on_person = false where id = $1 and waiting_on_person",
            &[&conversation],
        )
        .await?
        > 0
    {
        changes::upserted(tx, &c.person, conversation).await?;
    }
    // Close any open person-wait cards durably when the sandbox dies so sidebar dot and inline chat card stay in sync.
    let open_waits = tx
        .query(
            "select p.data->>'waitId' from events p
             where p.conversation_id = $1 and p.kind = 'wait.pending'
               and not exists (
                 select 1 from events e
                 where e.conversation_id = $1 and e.kind = 'wait.ended'
                   and e.data->>'waitId' = p.data->>'waitId'
               )",
            &[&conversation],
        )
        .await?;
    let mut closed_waits = false;
    for r in open_waits {
        if let Some(wait_id) = r.get::<_, Option<String>>(0) {
            let body = magpie_api::events::EventBody::WaitEnded(magpie_api::events::WaitEnded {
                wait_id,
                outcome: "gone".to_owned(),
            });
            crate::events::append(tx, conversation, crate::events::NewEvent::of(&body)?).await?;
            closed_waits = true;
        }
    }
    let cleared_wait = tx
        .execute(
            "update conversations set waiting_on_person = false where id = $1 and waiting_on_person = true",
            &[&conversation],
        )
        .await?;
    if closed_waits || cleared_wait > 0 {
        changes::upserted(tx, &c.person, conversation).await?;
    }
    if let Some(turn) = active(tx, conversation).await?.filter(|t| !t.state.is_ended()) {
        // a parked turn has no sandbox: the one that went is the one it let go (DECISIONS 17)
        if turn.state == crate::turns::State::Parked || turn.sandbox != Some(sandbox) {
            return Ok(());
        }
        let (_, acked) = start_turn_status(tx, &turn).await?;
        match gone_verdict(&turn, acked, c.deleted, ev.release.as_ref()) {
            Gone::Fail(e) => end::end(tx, &c.person, &turn, Ending::failed(e)).await?,
            Gone::Reacquire => reacquire(tx, &c.person, c, &turn, None).await?,
        }
        return Ok(());
    }
    let held = tx
        .query_opt(
            "select background from conversations where id = $1 and run_state = 'held' and active_turn is null",
            &[&conversation],
        )
        .await?;
    if let Some(r) = &held {
        // the sandbox's tasks went with it: their launch rows end (rule 7)
        crate::turns::untracked(tx, conversation, None, &r.get(0), &[]).await?;
    }
    let n = tx
        .execute(
            "update conversations set run_state = 'idle', background = '[]'::jsonb
             where id = $1 and run_state = 'held' and active_turn is null",
            &[&conversation],
        )
        .await?;
    if n > 0 {
        changes::upserted(tx, &c.person, conversation).await?;
    }
    Ok(())
}

/// After `cursor_expired`: re-reads the sandbox of every conversation with an active turn or a lease, applies what
/// hermit says, and continues from `latest` (taken first, so nothing between is missed), but only once every re-read
/// was answered.
///
/// # Errors
/// When hermit's head cannot be read, a re-read was not answered (the cursor stays, the next step recovers again),
/// or a statement fails.
#[allow(clippy::too_many_lines)]
pub async fn recover(d: &Driver) -> Result<()> {
    let h = head(d).await?;
    let rows = d
        .pool
        .get()
        .await?
        .query(
            "select c.id, c.person, array_remove(array[t.sandbox_id, c.lease_sandbox, c.hermit_sandbox], null)
             from conversations c left join turns t on t.id = c.active_turn
             where c.active_turn is not null
                or c.lease_id is not null
                or c.hermit_state in ('starting', 'ready', 'paused', 'releasing', 'frozen')
                or c.frozen_info is not null
                or c.sandbox_phase is not null",
            &[],
        )
        .await?;
    tracing::warn!(
        conversations = rows.len(),
        "hermit feed: cursor expired, re-reading live sandboxes"
    );
    let mut unread = 0usize;
    for r in rows {
        let (conversation, person, known): (Uuid, String, Vec<Uuid>) = (r.get(0), r.get(1), r.get(2));
        let read = tokio::time::timeout(
            limits::HERMIT_READ_TIMEOUT,
            d.hermit.get_sandbox(conversation, SandboxQuery::default()),
        )
        .await;
        let (not_found, events): (bool, Vec<SandboxEvent>) = match read {
            Ok(Ok(s)) => {
                let mut evs: Vec<SandboxEvent> = known
                    .iter()
                    .filter(|id| **id != s.id)
                    .map(|id| synthetic_gone(conversation, &person, *id))
                    .collect();
                evs.push(SandboxEvent {
                    seq: 0,
                    at: Timestamp::now(),
                    sandbox_id: s.id,
                    conversation_id: conversation,
                    person: s.person.clone(),
                    state: s.state,
                    phase: s.phase,
                    version: s.version,
                    busy: s.busy,
                    release: s.release.clone(),
                    frozen_until: s.frozen_until,
                    frozen_since: s.frozen_since,
                    frozen_detail: s.frozen_detail.clone(),
                    frozen_phase: s.frozen_phase.clone(),
                    frozen_waking_since: s.frozen_waking_since,
                });
                (false, evs)
            }
            Ok(Err(e)) if e.status() == Some(404) => (
                true,
                known
                    .iter()
                    .map(|id| synthetic_gone(conversation, &person, *id))
                    .collect(),
            ),
            Ok(Err(e)) => {
                tracing::warn!(conversation = %conversation, error = %e, "hermit feed recovery: no answer");
                unread += 1;
                continue;
            }
            Err(_) => {
                tracing::warn!(conversation = %conversation, "hermit feed recovery: timed out");
                unread += 1;
                continue;
            }
        };
        let events = &events; // borrowed: the transaction may run more than once (aviary_pg::tx!)
        let person = person.as_str();
        let spawn_turns = aviary_pg::tx!(&d.pool, |t| -> Result<Vec<Uuid>> {
            let mut to_spawn = Vec::new();
            for ev in events {
                // a sandbox hermit no longer names is gone, whatever the record says
                if ev.seq == 0 && ev.state == SandboxState::Gone {
                    if let Some(c) = lock_id(t, ev.conversation_id).await? {
                        gone(t, &c, ev.conversation_id, ev.sandbox_id, ev).await?;
                    }
                } else if let Some(turn_id) = apply(t, ev).await? {
                    to_spawn.push(turn_id);
                }
            }
            if not_found {
                let updated = t
                    .execute(
                        "update conversations
                         set hermit_state = 'gone', hermit_phase = null, frozen_info = null, sandbox_phase = null
                         where id = $1
                           and (hermit_state is distinct from 'gone' or hermit_phase is not null or frozen_info is not null or sandbox_phase is not null)",
                        &[&conversation],
                    )
                    .await?;
                if updated > 0 {
                    changes::upserted(t, person, conversation).await?;
                }
            }
            Ok(to_spawn)
        })
        .await?;
        for turn_id in spawn_turns {
            crate::turns::driver::spawn(d.clone(), turn_id);
        }
    }
    // a conversation hermit did not answer for may have a `gone` in the expired range: the cursor stays, so the next
    // step gets 410 again and re-reads (what was applied is idempotent)
    if unread > 0 {
        return Err(Error::Internal(format!(
            "hermit feed recovery: {unread} conversations not re-read, retrying"
        )));
    }
    d.pool
        .get()
        .await?
        .execute(
            "update hermit_feed set after_seq = $1, updated_at = now() where id",
            &[&i64::try_from(h).unwrap_or(i64::MAX)],
        )
        .await?;
    Ok(())
}

fn synthetic_gone(conversation: Uuid, person: &str, sandbox: Uuid) -> SandboxEvent {
    SandboxEvent {
        seq: 0,
        at: Timestamp::now(),
        sandbox_id: sandbox,
        conversation_id: conversation,
        person: person.to_owned(),
        state: SandboxState::Gone,
        phase: None,
        version: 0,
        busy: false,
        release: None,
        frozen_until: None,
        frozen_since: None,
        frozen_detail: None,
        frozen_phase: None,
        frozen_waking_since: None,
    }
}
