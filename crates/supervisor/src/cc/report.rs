//! Reports to magpie (supervisor 11): turn states, agent-started turns, asks and command acks, task events in
//! 250 ms batches (a turn's state report sends the task events read before it first, so magpie never ends a turn
//! ahead of a task's completion in it). Reports are ordered per lane: one lane per turn (its agent-turn open, its states, the asks opened
//! during it and the acks of the commands about it, so `running` precedes the end and an interrupt's ack follows
//! the outcome) and one lane for everything else; lanes do not wait for each other, so a turn whose end waits for
//! its transcript lines (8.2) holds back nothing but itself. Every report is retried on 5xx, connection errors,
//! 429, `409 transcript_pending` and `409 conversation_migrating` (0.5 s doubling to 10 s, or magpie's
//! `retryAfterMs`) for as long as the lease is valid; a refusal that no retry can cure is logged as an error and
//! counted.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aviary_core::clock::Clock;
use magpie_api::client::ClientError;
use magpie_api::errors::ErrorCode;
use magpie_api::live::{FrameOp, LiveFrame, LiveFramesRequest};
use magpie_api::sandbox::{
    AckRequest, AckResult, AgentTurnRequest, ReportError, ReportedState, TaskReportEvent, TasksReport, TurnStateReport,
};
use tokio::sync::{Notify, watch};
use tokio::time::Instant;
use uuid::Uuid;

use crate::cc::{Stored, Transcript};
use crate::limits::{REPORT_RETRY_FIRST, REPORT_RETRY_MAX};

/// How often task events are sent.
pub const TASKS_BATCH: Duration = Duration::from_millis(250);
/// How often live frames are sent (8.3): often enough to read as typing, seldom enough to be one request per breath.
pub const LIVE_BATCH: Duration = Duration::from_millis(120);
/// Frames waiting for a batch beyond this are dropped (magpie is slow or away): live text is never a backlog.
const LIVE_PENDING_MAX: usize = 4_000;
/// The longest `retryAfterMs` honoured for one wait.
const RETRY_AFTER_MAX: Duration = Duration::from_secs(30);
/// The longest an end report waits for its uuids while the generation lives (a uuid stdout showed that Claude Code
/// never writes to the main transcript would otherwise hold the turn's lane for ever). Well above the stuck rule's
/// 10 min, so a slow magpie is never cut short.
pub const UUID_WAIT_CAP: Duration = Duration::from_mins(30);
/// After the generation exited and the writes in flight are answered: how long to look whether the uuids are
/// stored after all.
pub(crate) const UUID_LAST_LOOK: Duration = Duration::from_secs(2);

/// Called once magpie answered an item (`true`) or it was given up (`false`: the lease was lost).
pub type Done = Box<dyn FnOnce(bool) + Send>;

/// What an end report waits for before it is sent (8.2).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Wait {
    /// Nothing (a turn that never ran, a `running` report).
    #[default]
    Nothing,
    /// magpie has acknowledged main-transcript writes holding these uuids, written by `generation`. When that
    /// generation exits first (a kill, a release, a crash after the result), the writes in flight are answered and
    /// the report goes without `lastUuid` unless the lines are stored by then: lines a dead generation never wrote
    /// cannot be waited for. [`UUID_WAIT_CAP`] bounds the wait as a last resort (logged as an error).
    Uuids { uuids: Vec<String>, generation: u32 },
    /// The generation is gone: the filesystem writes already in flight are answered.
    Settle,
}

/// One report.
// a state report is the big one (it may carry a generation's slash commands); a lane holds a handful of items
#[allow(clippy::large_enum_variant)]
pub enum Item {
    /// `POST /v1/sandbox/turns/{turnId}/state`, after `wait`.
    State {
        turn: Uuid,
        report: TurnStateReport,
        wait: Wait,
        done: Option<Done>,
    },
    AgentTurn(AgentTurnRequest),
    Ack {
        seq: u64,
        result: AckResult,
        /// the process acknowledging, as its heartbeats name it (magpie 8.5 rule 2)
        by: Option<magpie_api::sandbox::SupervisorProcess>,
        done: Option<Done>,
    },
}

impl Item {
    /// A state report that waits for nothing.
    #[must_use]
    pub fn state(turn: Uuid, report: TurnStateReport) -> Self {
        Item::State {
            turn,
            report,
            wait: Wait::Nothing,
            done: None,
        }
    }

    /// The lane an item goes in when none is named: its turn's, or the shared one.
    fn lane(&self) -> Option<Uuid> {
        match self {
            Item::State { turn, .. } => Some(*turn),
            Item::AgentTurn(r) => Some(r.turn_id),
            Item::Ack { .. } => None,
        }
    }
}

impl std::fmt::Debug for Item {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Item::State { turn, report, .. } => write!(f, "state {turn} {:?}", report.state),
            Item::AgentTurn(r) => write!(f, "agent turn {}", r.turn_id),
            Item::Ack { seq, .. } => write!(f, "ack {seq}"),
        }
    }
}

/// What an attempt came to.
enum Attempt {
    Done,
    /// Retried, after at least the given wait when magpie named one.
    Retry(String, Option<Duration>),
    /// The lease is gone (or the call can never succeed): stop with this item.
    GiveUp(String),
}

/// The wait magpie asked for (`retryAfterMs`, or `retry-after`), at most 30 s.
pub(crate) fn retry_after(e: &ClientError) -> Option<Duration> {
    let r = e.api()?;
    r.retry_after_ms
        .map(Duration::from_millis)
        .or(r.retry_after.map(Duration::from_secs))
        .map(|d| d.min(RETRY_AFTER_MAX))
}

/// Whether a failed report is worth another attempt (the reporter's own rule; a lost lease is not).
pub(crate) fn retryable(e: &ClientError) -> bool {
    matches!(classify(e), Attempt::Retry(..))
}

fn classify(e: &ClientError) -> Attempt {
    match e.code() {
        Some(ErrorCode::LeaseLost) => Attempt::GiveUp("lease lost".into()),
        Some(ErrorCode::TranscriptPending | ErrorCode::ConversationMigrating | ErrorCode::RateLimited) => {
            Attempt::Retry(e.to_string(), retry_after(e))
        }
        _ if e.is_retryable() => Attempt::Retry(e.to_string(), retry_after(e)),
        _ => match e.api() {
            Some(r) if r.status >= 500 || r.status == 429 => Attempt::Retry(e.to_string(), retry_after(e)),
            _ => Attempt::GiveUp(e.to_string()),
        },
    }
}

/// One lane's queue.
#[derive(Default)]
struct Lane {
    items: VecDeque<Item>,
    /// A task is draining it.
    active: bool,
}

/// The reporter.
/// A frame with nothing set (`n` and the rest are filled in by who makes it).
#[must_use]
pub fn blank_frame() -> LiveFrame {
    LiveFrame {
        n: 0,
        message_id: None,
        index: None,
        op: FrameOp::Status,
        block: None,
        name: None,
        offset: None,
        text: None,
        parent_tool_use_id: None,
        status: None,
        attempt: None,
        retry_in_ms: None,
        at: None,
    }
}

/// The live frames read since the last batch.
#[derive(Default)]
struct LiveQueue {
    frames: Vec<(Uuid, LiveFrame)>,
    /// Frames were dropped before they were sent.
    gap: bool,
}

pub struct Reporter {
    magpie: magpie_api::client::Client,
    lease: Mutex<Option<Uuid>>,
    transcript: Arc<dyn Transcript>,
    lanes: Mutex<HashMap<Option<Uuid>, Lane>>,
    wake: Notify,
    /// Reports given up for a reason other than the lease (each one logged as an error).
    given_up: AtomicU64,
    /// Items queued and not yet answered (the queue plus the one in flight).
    pending: watch::Sender<usize>,
    tasks: Mutex<Vec<TaskReportEvent>>,
    tasks_pending: watch::Sender<usize>,
    /// Held while a batch of task events is taken and sent: batches reach magpie in the order they were read.
    tasks_sending: tokio::sync::Mutex<()>,
    live: Mutex<LiveQueue>,
    /// The highest generation that has exited.
    gone: watch::Sender<u32>,
    /// Agent-started turns magpie refused (409 `bad_transition`: a person's turn was active, 7.5's race).
    refused: Mutex<HashSet<Uuid>>,
    /// The time the batches, the retries' pauses and the waits for a turn's lines are on.
    clock: Clock,
    /// Tests: how many times the task-event batch has looked for events.
    #[cfg(test)]
    task_passes: AtomicU64,
}

impl std::fmt::Debug for Reporter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reporter")
            .field("pending", &*self.pending.borrow())
            .finish_non_exhaustive()
    }
}

impl Reporter {
    #[must_use]
    pub fn new(magpie: magpie_api::client::Client, transcript: Arc<dyn Transcript>, clock: Clock) -> Arc<Self> {
        Arc::new(Self {
            magpie,
            lease: Mutex::new(None),
            transcript,
            lanes: Mutex::new(HashMap::new()),
            wake: Notify::new(),
            given_up: AtomicU64::new(0),
            pending: watch::channel(0).0,
            tasks: Mutex::new(Vec::new()),
            tasks_pending: watch::channel(0).0,
            tasks_sending: tokio::sync::Mutex::new(()),
            live: Mutex::new(LiveQueue::default()),
            gone: watch::channel(0).0,
            refused: Mutex::new(HashSet::new()),
            clock,
            #[cfg(test)]
            task_passes: AtomicU64::new(0),
        })
    }

    /// Generation `n` exited (every earlier one is gone too): end reports waiting for its lines stop waiting.
    pub fn generation_ended(&self, n: u32) {
        self.gone.send_if_modified(|g| {
            let later = n > *g;
            if later {
                *g = n;
            }
            later
        });
    }

    /// Waits for `uuids` (8.2); `(stuck, keep lastUuid)`.
    async fn wait_uuids(&self, turn: Uuid, uuids: Vec<String>, generation: u32) -> (bool, bool) {
        if uuids.is_empty() {
            return (false, false);
        }
        let mut gone = self.gone.subscribe();
        let waited = tokio::select! {
            biased;
            s = self.transcript.wait_stored(uuids.clone()) => Some(s),
            _ = gone.wait_for(|g| *g >= generation) => None,
            () = self.clock.sleep(UUID_WAIT_CAP) => {
                tracing::error!(turn = %turn, generation, uuids = uuids.len(), "a turn's lines were not stored in 30 min: its end is sent without lastUuid");
                return (false, false);
            }
        };
        match waited {
            Some(Stored::All) => (false, true),
            Some(Stored::Stuck) => (true, false),
            None => {
                // the generation is gone: what it wrote is answered first, then one last look
                self.transcript.settle().await;
                let last = self
                    .clock
                    .timeout(UUID_LAST_LOOK, self.transcript.wait_stored(uuids))
                    .await;
                let stored = matches!(last, Ok(Stored::All));
                tracing::info!(turn = %turn, generation, stored, "the generation exited while the turn's end waited for its lines");
                (false, stored)
            }
        }
    }

    /// The clock the reports' rules are on.
    #[must_use]
    pub fn clock(&self) -> &Clock {
        &self.clock
    }

    /// The lease the reports carry.
    pub fn set_lease(&self, lease: Uuid) {
        *self.lease.lock().unwrap_or_else(PoisonError::into_inner) = Some(lease);
    }

    /// The lease now: the filesystem's when it re-took one, else the start's.
    #[must_use]
    pub fn lease(&self) -> Option<Uuid> {
        self.transcript
            .lease()
            .or(*self.lease.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// The calls with the current lease.
    #[must_use]
    pub fn calls(&self) -> magpie_api::client::SandboxCalls<'_> {
        self.magpie.sandbox(self.lease())
    }

    /// Queues a report in its own lane (its turn's, or the shared one).
    pub fn push(&self, item: Item) {
        let lane = item.lane();
        self.push_in(lane, item);
    }

    /// Queues a report in `lane` (sent after every earlier report of that lane).
    pub fn push_in(&self, lane: Option<Uuid>, item: Item) {
        self.pending.send_modify(|n| *n += 1);
        let idle = {
            let mut lanes = self.lanes.lock().unwrap_or_else(PoisonError::into_inner);
            let l = lanes.entry(lane).or_default();
            l.items.push_back(item);
            !l.active
        };
        if idle {
            self.wake.notify_one();
        }
    }

    /// How many reports were given up for a reason other than a lost lease.
    #[must_use]
    pub fn given_up(&self) -> u64 {
        self.given_up.load(Ordering::SeqCst)
    }

    /// Queues a live frame of `turn` for the next batch (its `n` is given when it is sent).
    pub fn live_frame(&self, turn: Uuid, frame: LiveFrame) {
        let mut q = self.live.lock().unwrap_or_else(PoisonError::into_inner);
        if q.frames.len() >= LIVE_PENDING_MAX {
            q.frames.clear();
            q.gap = true;
        }
        q.frames.push((turn, frame));
    }

    /// The live frames' task (8.3): every [`LIVE_BATCH`], the frames read since go to magpie in one request per turn,
    /// numbered per turn from 1. Live text is best effort: a batch magpie does not take (the turn ended, magpie is
    /// away) is dropped, never retried, and the next batch of that turn starts with a `gap` frame, so magpie sends
    /// the open blocks whole again.
    pub async fn run_live(self: Arc<Self>) {
        let mut turn: Option<Uuid> = None;
        let mut n = 0u64;
        let mut gap = false;
        loop {
            self.clock.sleep(LIVE_BATCH).await;
            let (frames, dropped) = {
                let mut q = self.live.lock().unwrap_or_else(PoisonError::into_inner);
                (std::mem::take(&mut q.frames), std::mem::take(&mut q.gap))
            };
            gap |= dropped;
            let mut rest = frames.into_iter().peekable();
            while let Some((t, first)) = rest.next() {
                if turn != Some(t) {
                    (turn, n, gap) = (Some(t), 0, false);
                }
                let mut batch = Vec::new();
                if gap {
                    n += 1;
                    batch.push(LiveFrame {
                        n,
                        op: FrameOp::Gap,
                        ..blank_frame()
                    });
                }
                let mut next = Some(first);
                while let Some(mut f) = next {
                    n += 1;
                    f.n = n;
                    batch.push(f);
                    next = rest.next_if(|(u, _)| *u == t).map(|(_, f)| f);
                }
                gap = match self.calls().live_frames(t, &LiveFramesRequest { frames: batch }).await {
                    Ok(()) => false,
                    Err(e) => {
                        tracing::debug!(turn = %t, error = %e, "live frames not taken: dropped");
                        true
                    }
                };
            }
        }
    }

    /// Queues a task event for the next batch.
    pub fn task_event(&self, ev: TaskReportEvent) {
        self.tasks.lock().unwrap_or_else(PoisonError::into_inner).push(ev);
        self.tasks_pending.send_modify(|n| *n += 1);
    }

    /// Waits until every report queued so far is answered (or given up), by `deadline`; `false` at the deadline.
    pub async fn drain(&self, deadline: Instant) -> bool {
        let mut a = self.pending.subscribe();
        let mut b = self.tasks_pending.subscribe();
        self.clock
            .timeout_at(deadline, async {
                let _ = a.wait_for(|n| *n == 0).await;
                let _ = b.wait_for(|n| *n == 0).await;
            })
            .await
            .is_ok()
    }

    async fn retry<F, Fut>(&self, what: &str, mut f: F) -> bool
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = Attempt>,
    {
        let mut delay = REPORT_RETRY_FIRST;
        let mut logged = false;
        loop {
            match f().await {
                Attempt::Done => return true,
                Attempt::GiveUp(why) => {
                    if why == "lease lost" {
                        tracing::warn!(report = what, why = %why, "report given up");
                    } else {
                        let n = self.given_up.fetch_add(1, Ordering::SeqCst) + 1;
                        tracing::error!(event = "report_given_up", report = what, why = %why, given_up = n, "a report magpie refused for good was dropped");
                    }
                    return false;
                }
                Attempt::Retry(why, after) => {
                    if !logged {
                        tracing::info!(report = what, why = %why, "magpie unavailable: report retried");
                        logged = true;
                    }
                    self.clock.sleep(after.map_or(delay, |a| a.max(delay))).await;
                    delay = (delay * 2).min(REPORT_RETRY_MAX);
                }
            }
        }
    }

    /// Whether magpie refused `turn` as an agent turn.
    fn refused(&self, turn: Uuid) -> bool {
        self.refused
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&turn)
    }

    fn refuse(&self, turn: Uuid) {
        self.refused.lock().unwrap_or_else(PoisonError::into_inner).insert(turn);
    }

    /// What a state report waits for before it is sent (8.2); a write that stayed stuck makes it a failure.
    async fn wait_for(&self, turn: Uuid, wait: Wait, report: &mut TurnStateReport) {
        let stuck = match wait {
            Wait::Nothing => false,
            Wait::Uuids { uuids, generation } => {
                let (stuck, keep) = self.wait_uuids(turn, uuids, generation).await;
                if !keep {
                    report.last_uuid = None;
                }
                stuck
            }
            Wait::Settle => {
                self.transcript.settle().await;
                false
            }
        };
        if stuck {
            report.state = ReportedState::Failed;
            report.error = Some(ReportError {
                code: magpie_api::errors::DataCode::CcWriteStuck,
                message: "a transcript write kept failing for 10 min while magpie answered".into(),
            });
            report.last_uuid = None;
        }
    }

    async fn send(&self, item: Item) {
        let what = format!("{item:?}");
        match item {
            Item::State {
                turn,
                mut report,
                wait,
                done,
            } => {
                self.wait_for(turn, wait, &mut report).await;
                // what Claude Code said of its tasks before this state: magpie ends a turn's tasks that it was not
                // told the end of, so a completion sent after the turn's end would find its task already `stopped`
                self.flush_tasks().await;
                let refused = self.refused(turn);
                let pending_waits = std::sync::atomic::AtomicU32::new(0);
                let ok = self
                    .retry(&what, || async {
                        // After 3 TranscriptPending retries (~3s) on an Antigravity turn with a streamed
                        // fallback reply, drop wait_for_assistant so magpie commits the fallback reply
                        // instead of looping forever when agy did not write PLANNER_RESPONSE.
                        let mut attempt_report = report.clone();
                        if attempt_report.wait_for_assistant == Some(true)
                            && pending_waits.load(Ordering::Relaxed) >= 3
                        {
                            attempt_report.wait_for_assistant = None;
                        }
                        match self.calls().turn_state(turn, &attempt_report).await {
                            Ok(()) => Attempt::Done,
                            Err(e) if e.code() == Some(&ErrorCode::BadTransition) => {
                                // a replay of what magpie has, or magpie ended the turn first: final either way
                                tracing::info!(turn = %turn, error = %e, "turn state already settled");
                                Attempt::Done
                            }
                            Err(e) if refused && e.code() == Some(&ErrorCode::NotFound) => {
                                // an agent turn magpie refused and never opened: its lines went to magpie's active
                                // turn (magpie 6.3), and there is nothing to end
                                tracing::info!(turn = %turn, "a refused agent turn's report: nothing to settle");
                                Attempt::Done
                            }
                            Err(e)
                                if attempt_report.wait_for_assistant == Some(true)
                                    && e.code() == Some(&ErrorCode::TranscriptPending) =>
                            {
                                pending_waits.fetch_add(1, Ordering::Relaxed);
                                Attempt::Retry(e.to_string(), Some(Duration::from_secs(1)))
                            }
                            Err(e) => classify(&e),
                        }
                    })
                    .await;
                if let Some(d) = done {
                    d(ok);
                }
            }
            Item::AgentTurn(r) => {
                self.retry(&what, || async {
                    match self.calls().agent_turn(&r).await {
                        Ok(_) => Attempt::Done,
                        Err(e) if e.code() == Some(&ErrorCode::BadTransition) => {
                            // a person's turn is active in magpie (7.5's race): magpie credits this turn's lines to
                            // that one; the refusal is final, and this turn's own reports have nothing to settle
                            tracing::info!(turn = %r.turn_id, error = %e, "agent turn refused: another turn is active");
                            self.refuse(r.turn_id);
                            Attempt::Done
                        }
                        Err(e) => classify(&e),
                    }
                })
                .await;
            }
            Item::Ack { seq, result, by, done } => {
                let req = AckRequest { result, by };
                let ok = self
                    .retry(&what, || async {
                        match self.calls().ack_command(seq, &req).await {
                            Ok(()) => Attempt::Done,
                            Err(e) => classify(&e),
                        }
                    })
                    .await;
                if let Some(d) = done {
                    d(ok);
                }
            }
        }
    }

    /// The reporter's task: one task per lane with reports, each sending its lane's reports in order (ending the
    /// reporter ends them all).
    pub async fn run(self: Arc<Self>) {
        let mut set = tokio::task::JoinSet::new();
        loop {
            let start: Vec<Option<Uuid>> = {
                let mut lanes = self.lanes.lock().unwrap_or_else(PoisonError::into_inner);
                lanes
                    .iter_mut()
                    .filter(|(_, l)| !l.active && !l.items.is_empty())
                    .map(|(k, l)| {
                        l.active = true;
                        *k
                    })
                    .collect()
            };
            for k in start {
                set.spawn(self.clone().lane(k));
            }
            tokio::select! {
                () = self.wake.notified() => {}
                Some(_) = set.join_next(), if !set.is_empty() => {}
            }
        }
    }

    async fn lane(self: Arc<Self>, key: Option<Uuid>) {
        loop {
            let next = {
                let mut lanes = self.lanes.lock().unwrap_or_else(PoisonError::into_inner);
                let Some(i) = lanes.get_mut(&key).and_then(|l| l.items.pop_front()) else {
                    lanes.remove(&key);
                    return;
                };
                i
            };
            self.send(next).await;
            self.pending.send_modify(|n| *n = n.saturating_sub(1));
        }
    }

    /// The task-event batches' task.
    pub async fn run_tasks(self: Arc<Self>) {
        loop {
            self.clock.sleep(TASKS_BATCH).await;
            self.flush_tasks().await;
            #[cfg(test)]
            self.task_passes.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Sends the task events queued so far as one batch, after any batch already on its way.
    async fn flush_tasks(&self) {
        let _sending = self.tasks_sending.lock().await;
        let batch = std::mem::take(&mut *self.tasks.lock().unwrap_or_else(PoisonError::into_inner));
        if batch.is_empty() {
            return;
        }
        let n = batch.len();
        let req = TasksReport { events: batch };
        self.retry("tasks", || async {
            match self.calls().tasks(&req).await {
                Ok(()) => Attempt::Done,
                Err(e) => classify(&e),
            }
        })
        .await;
        self.tasks_pending.send_modify(|p| *p = p.saturating_sub(n));
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    fn refusal(status: u16, code: ErrorCode) -> ClientError {
        ClientError::Api(magpie_api::errors::Refusal {
            status,
            retry_after: None,
            code,
            message: String::new(),
            retry_after_ms: None,
            extra: serde_json::Map::new(),
        })
    }

    #[test]
    fn what_is_retried() {
        assert!(matches!(
            classify(&refusal(503, ErrorCode::Unavailable)),
            Attempt::Retry(..)
        ));
        assert!(matches!(
            classify(&refusal(409, ErrorCode::TranscriptPending)),
            Attempt::Retry(..)
        ));
        assert!(matches!(
            classify(&refusal(500, ErrorCode::Internal)),
            Attempt::Retry(..)
        ));
        assert!(matches!(
            classify(&refusal(429, ErrorCode::RateLimited)),
            Attempt::Retry(..)
        ));
        let mut m = refusal(409, ErrorCode::ConversationMigrating);
        if let ClientError::Api(r) = &mut m {
            r.retry_after_ms = Some(1500);
        }
        assert!(matches!(classify(&m), Attempt::Retry(_, Some(d)) if d == Duration::from_millis(1500)));
        assert!(matches!(
            classify(&refusal(409, ErrorCode::LeaseLost)),
            Attempt::GiveUp(_)
        ));
        assert!(matches!(
            classify(&refusal(400, ErrorCode::BadRequest)),
            Attempt::GiveUp(_)
        ));
    }

    /// Drains `r` on a manual `clock`: every retry's pause is at most [`REPORT_RETRY_MAX`], so the clock moves on by
    /// that while reports are left (at a real-time pace, for the requests to be answered in between).
    async fn drained(r: &Reporter, clock: &Clock) -> bool {
        let far = clock.now() + Duration::from_hours(24);
        let moving = async {
            loop {
                tokio::time::sleep(Duration::from_millis(10)).await;
                clock.advance(REPORT_RETRY_MAX);
            }
        };
        tokio::time::timeout(Duration::from_secs(30), async {
            tokio::select! {
                ok = r.drain(far) => ok,
                () = moving => unreachable!(),
            }
        })
        .await
        .unwrap_or(false)
    }

    /// Real reports (an agent turn, its states, an ask, an ack) through fake magpie answering 503 to everything for
    /// 20 min (on a manual clock): none is dropped, each arrives exactly once, in its lane's order.
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // the outage, then every report checked
    async fn real_reports_survive_a_20_minute_fake_magpie_outage() {
        use magpie_api::sandbox::{AgentTurnRequest, CommandBody};
        let _ = rustls::crypto::ring::default_provider().install_default();
        let magpie = aviary_fakes::magpie::FakeMagpie::unguarded();
        let served = magpie.serve().await.unwrap();
        let cid = Uuid::now_v7();
        let mut h = reqwest::header::HeaderMap::new();
        for (k, v) in [
            ("aviary-sandbox-id", "sbx-outage".to_owned()),
            ("aviary-sandbox-conversation", cid.to_string()),
            ("aviary-sandbox-person", "staff@example.org".to_owned()),
        ] {
            h.insert(k, v.parse().unwrap());
        }
        let http = reqwest::Client::builder().default_headers(h).build().unwrap();
        let client = magpie_api::client::Client::new(http, served.url(), "t");
        let lease = client.sandbox(None).lease().await.unwrap();
        let clock = Clock::manual();
        let r = Reporter::new(client, Arc::new(crate::cc::Stored0), clock.clone());
        r.set_lease(lease.lease_id);
        let seq = magpie.push_command(cid, None, CommandBody::StopTasks(magpie_api::Empty {}));
        let fault = magpie
            .faults()
            .everywhere(aviary_fakes::fault::FaultKind::Unavailable { retry_after_secs: 1 });
        let runner = tokio::spawn(r.clone().run());
        let turn = Uuid::now_v7();
        let at = magpie_api::Timestamp::now();
        let state = |state| TurnStateReport {
            harness: magpie_api::Harness::default(),
            state,
            at,
            provider_session_id: None,
            transcript_path: None,
            exit_code: None,
            error: None,
            held: None,
            tasks: None,
            last_uuid: None,
            usage: None,
            duration_ms: None,
            commands: None,
            wait_for_assistant: None,
            fallback_reply: None,
        };
        r.push(Item::AgentTurn(AgentTurnRequest {
            turn_id: turn,
            origin: magpie_api::turns::TurnOrigin::Agent,
            at,
        }));
        r.push(Item::state(turn, state(ReportedState::Running)));
        r.push(Item::state(turn, state(ReportedState::Completed)));
        r.push(Item::Ack {
            seq,
            result: AckResult::default(),
            by: None,
            done: None,
        });
        // 20 min in steps of the retry's longest pause: every step wakes the paused retries, and the next step waits
        // until one of them has tried again
        let start = clock.now();
        for _ in 0..120 {
            let before = magpie.faults().hits();
            clock.advance(REPORT_RETRY_MAX);
            let tried = tokio::time::timeout(Duration::from_secs(30), async {
                while magpie.faults().hits() == before {
                    tokio::task::yield_now().await;
                }
            });
            assert!(tried.await.is_ok(), "no retry after {:?}", clock.elapsed(start));
        }
        assert_eq!(
            magpie.script().calls().len(),
            1,
            "nothing but the lease got through the outage"
        );
        assert!(
            magpie.faults().hits() >= 120,
            "retried throughout: {}",
            magpie.faults().hits()
        );
        magpie.faults().remove(fault);
        assert!(drained(&r, &clock).await);
        let routes: Vec<&str> = magpie
            .script()
            .calls()
            .iter()
            .map(|c| c.route)
            .filter(|r| *r != "lease")
            .collect();
        let count = |n: &str| routes.iter().filter(|x| **x == n).count();
        assert_eq!(count("agent_turn"), 1, "{routes:?}");
        assert_eq!(count("turn_state"), 2, "{routes:?}");
        assert_eq!(count("ack_command"), 1, "{routes:?}");
        let states: Vec<String> = magpie
            .script()
            .calls_to("turn_state")
            .iter()
            .map(|c| c.body.as_ref().unwrap()["state"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(states, ["running", "completed"]);
        let lane: Vec<&str> = routes.iter().copied().filter(|x| *x != "ack_command").collect();
        assert_eq!(
            lane,
            ["agent_turn", "turn_state", "turn_state"],
            "the turn's lane in order"
        );
        assert!(magpie.acks(cid).contains_key(&seq));
        assert_eq!(r.given_up(), 0);
        runner.abort();
    }

    /// 7.5's race: magpie refuses an agent turn while a person's turn is active (409 `bad_transition`). The
    /// refusal and that turn's end report (404, magpie never opened it) are settled, not given up; another turn's
    /// 404 still is.
    #[tokio::test]
    async fn a_refused_agent_turn_is_settled_not_given_up() {
        use aviary_fakes::script::Reply;
        use magpie_api::sandbox::TurnStateReport;
        let _ = rustls::crypto::ring::default_provider().install_default();
        let fake = aviary_fakes::magpie::FakeMagpie::unguarded();
        let served = fake.serve().await.unwrap();
        fake.script().always(
            "agent_turn",
            Reply::error(409, "bad_transition", "a person turn is active"),
        );
        fake.script()
            .always("turn_state", Reply::error(404, "not_found", "no such turn"));
        let client = magpie_api::client::Client::new(reqwest::Client::new(), served.url(), "t");
        let clock = Clock::manual();
        let r = Reporter::new(client, Arc::new(crate::cc::Stored0), clock.clone());
        r.set_lease(Uuid::new_v4());
        tokio::spawn(r.clone().run());
        let end = || TurnStateReport {
            harness: magpie_api::Harness::default(),
            state: ReportedState::Completed,
            at: magpie_api::Timestamp::now(),
            provider_session_id: None,
            transcript_path: None,
            exit_code: None,
            error: None,
            held: None,
            tasks: None,
            last_uuid: None,
            usage: None,
            duration_ms: None,
            commands: None,
            wait_for_assistant: None,
            fallback_reply: None,
        };
        let agent = Uuid::now_v7();
        r.push(Item::AgentTurn(AgentTurnRequest {
            turn_id: agent,
            origin: magpie_api::turns::TurnOrigin::Agent,
            at: magpie_api::Timestamp::now(),
        }));
        r.push(Item::state(agent, end()));
        assert!(drained(&r, &clock).await);
        assert_eq!(r.given_up(), 0, "the refusal and its turn's 404 are settled");
        assert_eq!(fake.script().calls_to("agent_turn").len(), 1, "never retried");
        assert_eq!(fake.script().calls_to("turn_state").len(), 1);
        // a turn magpie did not refuse: its 404 is a report given up
        r.push(Item::state(Uuid::now_v7(), end()));
        assert!(drained(&r, &clock).await);
        assert_eq!(r.given_up(), 1);
    }

    /// A task's events read before a turn's end reach magpie before the end does. They go in batches, the end at
    /// once: sent after it, magpie's end of the turn finds the task it was told had started and nothing of its
    /// completion, and writes a `stopped` of its own for a task that completed.
    #[tokio::test]
    async fn a_turns_end_follows_the_task_events_read_before_it() {
        use magpie_api::events::{TaskEvent, TaskState};
        let _ = rustls::crypto::ring::default_provider().install_default();
        let fake = aviary_fakes::magpie::FakeMagpie::unguarded();
        let served = fake.serve().await.unwrap();
        let client = magpie_api::client::Client::new(reqwest::Client::new(), served.url(), "t");
        let clock = Clock::manual();
        let r = Reporter::new(client, Arc::new(crate::cc::Stored0), clock.clone());
        r.set_lease(Uuid::new_v4());
        tokio::spawn(r.clone().run());
        tokio::spawn(r.clone().run_tasks());
        let at = magpie_api::Timestamp::now();
        let event = |id: &str, event, status| TaskReportEvent {
            id: id.to_owned(),
            task_id: "a1".into(),
            tool_use_id: Some("toolu_1".into()),
            event,
            status,
            description: None,
            summary: None,
            output_file: None,
            at,
        };
        let turn = Uuid::now_v7();
        r.task_event(event("1:10", TaskEvent::Updated, TaskState::Completed));
        r.task_event(event("1:20", TaskEvent::Notification, TaskState::Completed));
        r.push(Item::state(
            turn,
            TurnStateReport {
                harness: magpie_api::Harness::default(),
                state: ReportedState::Completed,
                at,
                provider_session_id: None,
                transcript_path: None,
                exit_code: None,
                error: None,
                held: None,
                tasks: None,
                last_uuid: None,
                usage: None,
                duration_ms: None,
                commands: None,
                wait_for_assistant: None,
                fallback_reply: None,
            },
        ));
        assert!(drained(&r, &clock).await);
        let routes: Vec<&str> = fake.script().calls().iter().map(|c| c.route).collect();
        assert_eq!(routes, ["tasks", "turn_state"], "the task events, then the end");
        let sent = fake.script().calls_to("tasks");
        let ids: Vec<&str> = sent[0].body.as_ref().unwrap()["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["1:10", "1:20"], "in the order read");
        // the batch task finds nothing left to send
        let passes = || r.task_passes.load(Ordering::SeqCst);
        let n = passes();
        clock.advance(TASKS_BATCH);
        let looked = tokio::time::timeout(Duration::from_secs(30), async {
            while passes() == n {
                tokio::task::yield_now().await;
            }
        });
        assert!(looked.await.is_ok(), "the batch task never looked");
        assert_eq!(fake.script().calls_to("tasks").len(), 1);
    }

    /// No report is dropped across a 20 min outage: the retry keeps going at the 10 s cap (paused time).
    #[tokio::test(start_paused = true)]
    async fn a_report_survives_a_20_minute_outage() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = magpie_api::client::Client::new(reqwest::Client::new(), "http://127.0.0.1:9", "t");
        let r = Reporter::new(client, Arc::new(crate::cc::Stored0), Clock::real());
        let start = Instant::now();
        let attempts = AtomicU32::new(0);
        let ok = r
            .retry("test", || async {
                attempts.fetch_add(1, Ordering::SeqCst);
                if start.elapsed() < Duration::from_mins(20) {
                    Attempt::Retry("magpie down".into(), None)
                } else {
                    Attempt::Done
                }
            })
            .await;
        assert!(ok);
        let n = attempts.load(Ordering::SeqCst);
        // 0.5, 1, 2, 4, 8, then every 10 s: about 120 attempts in 20 min
        assert!((110..=130).contains(&n), "{n}");
        assert!(start.elapsed() < Duration::from_mins(20) + REPORT_RETRY_MAX + Duration::from_secs(1));
    }
}
