//! The run state machine and the driver (supervisor 4.5, 7, 8.2, 10, 11): one Claude Code generation lives across
//! turns; magpie's commands start, interrupt and kill turns, answer asks, stop tasks and make titles; Claude Code's
//! stdout moves the run state and produces the reports.
//!
//! ```text
//!             start_turn delivered (user message written)
//!   idle ─────────────────────────────────────────────────────> running(person)
//!    ^  ^                                                          │  │
//!    │  │ last result, no tasks                                    │  │ interrupt cmd
//!    │  └──────────────────────────────────────────────────────────┘  v
//!    │                 last result, tasks outstanding           stopping ──(result, or 15 s → kill gen)──> idle/held
//!    │                         │
//!    │                         v
//!    │  tasks all ended      held ───(start_turn: stop_task each, then message)──> running(person)
//!    └────────────────────── held ───(Claude Code output without a pending input)──> running(agent)
//!    idle ───(Claude Code output without a pending input, e.g. a wake-up)──> running(agent)
//!    running(agent) ──(result)──> idle | held
//!    any ──(generation exits)──> idle (turn failed run.exited / run.oom)
//! ```
//!
//! The state lives behind one lock that is never held across an `await`: stdout lines, exits, commands and the
//! one-second tick change it and hand back what to do (stdin lines, reports, signals), which runs after the lock is
//! released. Everything a restarted supervisor needs is put into `run.json` together with the stdout offset of the
//! line that caused it, so the next supervisor resumes the stdout file exactly there.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::Duration;

use aviary_core::clock::Clock;
use gateway_api::models::Models;
use hermit_api::sandbox_surface::{ActivityEvent, ActivityEventKind, ActivityState};
use magpie_api::errors::DataCode;
use magpie_api::events::{TaskEvent, TaskState as WireTaskState};
use magpie_api::sandbox::{
    AckResult, AgentTurnRequest, Command, CommandBody, CommandsQuery, Heartbeat, HeartbeatLastTurn, HeartbeatState,
    KillReason, ReportError, ReportedState, ReportedTask, StartTurn, SupervisorFacts, TaskReportEvent, TurnStateReport,
};
use magpie_api::turns::TurnOutcome;
use serde_json::{Value, json};
use sha2::Digest as _;
use supervisor_api::control::{Generation, TurnOrigin};
use time::OffsetDateTime;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;
use uuid::Uuid;

use crate::boot::BootEnv;
use crate::cc::acp;
use crate::cc::control;
use crate::cc::launch::{self, Launch, Session, Start};
use crate::cc::report::{Item, Reporter, Wait};
use crate::cc::stream::{Line, Out, Partial, ResultMsg, Step, Tail, TaskKind, TaskMsg, ToolUse};
use crate::cc::tasks::{Change as TaskChange, Tracker};
use crate::cc::{Transcript, managed, prompt};
use crate::harness::{self, Harness};
use crate::hermit::Hermit;
use crate::hermit::activity::Activity;
use crate::keeper::{self, ExitRecord, StdinOutcome};
use crate::lifecycle::{Agent, AttachContext, BoxFuture, Lifecycle, RunStatus};
use crate::limits::{
    ACP_INIT_WAIT, CANCEL_HOLD_WAIT, COMMAND_REQUEST_TIMEOUT, COMMAND_WAIT_MS, CRASH_LOOP_EXITS, CRASH_LOOP_PAUSE,
    CRASH_LOOP_WINDOW, HEARTBEAT_EVERY, HOLD_SILENCE, INIT_WAIT, INTERRUPT_GRACE, KILL_AFTER_TERM, STDERR_TAIL,
    STDIN_CLOSE_GRACE, STDOUT_ROTATE, SUPERSEDE_WAIT,
};
use crate::model::Model;
use crate::state::{Change, Delivered, EndingState, GenState, LastTurn, Persisted, RunPart, RunState};
use crate::uploads::{self, Uploads};

/// The namespace of the supervisor's derived ids: the stdin `msg_id` = `UUIDv5`(namespace, `boot_id` ‖ "stdin" ‖
/// `cmdSeq`) (10.2 step 5), so a restarted supervisor derives the same id for the same command.
pub const SUPERVISOR_OP_NS: Uuid = Uuid::from_u128(0x6a1f_3c2e_9b4d_4e7a_8c55_0d2b_71e4_a903);
/// The driver's tick (interrupt grace, asks, the hold).
const TICK: Duration = Duration::from_secs(1);
/// How long a spawn waits for the models route before the turn fails (magpie's `starting` watchdog is 120 s).
const MODELS_WAIT: Duration = Duration::from_secs(110);
/// Acked commands kept in `run.json` beyond the unacked ones.
const DELIVERED_KEPT: usize = 64;
/// The poll's pause after a failed long-poll.
const POLL_RETRY: Duration = Duration::from_secs(1);
/// How long removing a kept message waits for `run.json` to be on disk before it keeps the file and goes on.
const MESSAGE_DROP_FLUSH_MAX: Duration = Duration::from_secs(30);
/// How long an Antigravity ACP turn must stay quiet after a `usage_update`, message chunk, or terminal tool update
/// with no open foreground tools and at least one tracked background task before transitioning to `Held`.
const ACP_HOLD_SETTLE: Duration = Duration::from_secs(2);
/// Maximum silence after sending an Antigravity ACP `session/prompt` before assuming `agy acp` dropped/blocked the
/// prompt and failing the turn cleanly instead of spinning `Running` forever.
const ACP_PROMPT_STARTUP_GUARD: Duration = Duration::from_secs(90);

/// Where the driver's files are and who Claude Code runs as (the sandbox's in production; a test directory in tests).
#[derive(Clone, Debug)]
pub struct DriverConfig {
    pub launch: Launch,
    pub managed_dir: PathBuf,
    pub gen_dir: PathBuf,
    pub uploads: Uploads,
    /// Claude Code's `~/.claude` (the main transcript is `projects/-workspace/<session>.jsonl` under it).
    pub claude_dir: PathBuf,
    /// Qwen Code's managed directory (`/etc/qwen-code`).
    pub qwen_managed_dir: PathBuf,
    /// Project shared directory (`/project`), when the conversation belongs to a project.
    pub project_dir: PathBuf,
    /// The time every rule reads (the interrupt's grace, the hold's silence, the ends of a generation, the
    /// heartbeat); real in production, a test's manual clock in tests.
    pub clock: Clock,
}

impl DriverConfig {
    #[must_use]
    pub fn sandbox() -> Self {
        Self {
            launch: Launch::sandbox(),
            managed_dir: managed::MANAGED_DIR.into(),
            gen_dir: crate::state::GEN_DIR.into(),
            uploads: Uploads::sandbox(),
            claude_dir: PathBuf::from(crate::boot::AGENT_HOME).join(".claude"),
            qwen_managed_dir: PathBuf::from(managed::QWEN_MANAGED_DIR),
            project_dir: PathBuf::from(managed::PROJECT_DIR),
            clock: Clock::real(),
        }
    }
}

/// The run's state (7.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunKind {
    Idle,
    Starting,
    Running,
    Stopping,
    Held,
}

impl RunKind {
    fn activity(self) -> ActivityState {
        match self {
            RunKind::Idle => ActivityState::Idle,
            RunKind::Starting => ActivityState::Starting,
            RunKind::Running => ActivityState::Running,
            RunKind::Stopping => ActivityState::Stopping,
            RunKind::Held => ActivityState::Held,
        }
    }
    fn as_str(self) -> &'static str {
        self.activity().as_str()
    }
    fn parse(s: &str) -> Self {
        match s {
            "starting" => RunKind::Starting,
            "running" => RunKind::Running,
            "stopping" => RunKind::Stopping,
            "held" => RunKind::Held,
            _ => RunKind::Idle,
        }
    }
}

/// Why the supervisor ended a generation (its exit is then not a crash).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Why {
    /// The interrupt did not end the turn in 15 s.
    Interrupt,
    /// magpie's `kill`.
    Kill { watchdog: bool },
    /// The memory guard.
    Oom,
    /// A release.
    Release,
    /// An idle-point end (configuration change, stdout rotation, another session).
    Graceful,
    /// Initialisation did not complete.
    Init,
    /// The lease was lost (9.5 item 7).
    LeaseLost,
    /// One transcript write kept failing (9.5 item 4).
    Stuck(String),
    /// The cache disagrees with magpie's bytes.
    Forked(String),
    /// A restarted supervisor found it still initialising: nothing ran on it, and a new one is started (its
    /// initialisation answer may have been read by the previous supervisor).
    Stale,
}

/// An open turn.
#[derive(Clone, Debug)]
struct Turn {
    id: Uuid,
    origin: TurnOrigin,
    started: Instant,
    /// When the interrupt was sent: the wall clock for `run.json`, the monotonic clock for the 15 s grace (a clock
    /// step must neither fire nor stretch it).
    interrupt_sent: Option<OffsetDateTime>,
    interrupt_mono: Option<Instant>,
    /// uuids of the main-thread messages stdout showed during the turn (8.2).
    uuids: Vec<String>,
    usage: Option<magpie_api::sandbox::Usage>,
    /// The person's message is with the writer (a turn is installed before its message is handed over, so stdout
    /// can never open an agent turn for its answer; an interrupt meanwhile is written right after the message).
    handed: bool,
    /// Latest assistant reply text streamed over ACP (`MessageChunk`) for Antigravity turns, used as a durable
    /// fallback if `transcript_full.jsonl` never writes a `PLANNER_RESPONSE` for the turn.
    acp_reply_text: String,
    /// Set when a tool call opens after streamed text so the next `MessageChunk` starts a fresh final-reply buffer.
    acp_reply_reset_on_next: bool,
}

impl Turn {
    fn new(id: Uuid, origin: TurnOrigin, clock: &Clock) -> Self {
        Self {
            id,
            origin,
            started: clock.now(),
            interrupt_sent: None,
            interrupt_mono: None,
            uuids: Vec::new(),
            usage: None,
            handed: true,
            acp_reply_text: String::new(),
            acp_reply_reset_on_next: false,
        }
    }

    /// Marks the interrupt sent; whether it was not yet.
    fn mark_interrupt(&mut self, clock: &Clock) -> bool {
        if self.interrupt_sent.is_some() {
            return false;
        }
        self.interrupt_sent = Some(wall(clock));
        self.interrupt_mono = Some(clock.now());
        true
    }
}

/// Antigravity ACP per-generation state.
#[derive(Default)]
struct AcpState {
    /// Suppressing replayed `session/update` lines while `session/load` is in flight.
    loading: bool,
    /// Next JSON-RPC request id.
    next_id: u64,
    /// JSON-RPC id of the currently active `session/prompt` (older superseded prompts are ignored).
    active_prompt: Option<u64>,
    /// All `session/prompt` request ids sent to `agy acp` whose JSON-RPC responses have not yet arrived.
    in_flight_prompts: VecDeque<u64>,
    /// Foreground `toolCallId`s currently executing.
    open_tools: HashSet<String>,
    /// Monotonically bumped on turn activity so the hold settle check cancels on any new output.
    activity_seq: u64,
    /// Live-frame message sequence counter.
    live_seq: u32,
    /// Whether a live text block is currently open.
    in_text: bool,
    /// Live-frame thinking sequence counter.
    thought_seq: u32,
    /// Whether a live thinking block is currently open.
    in_thought: bool,
    /// Context window size reported by `usage_update`.
    context_window: Option<u64>,
    /// Context tokens used reported by `usage_update`.
    context_used: Option<u64>,
}

/// A live generation.
struct Gen {
    n: u32,
    pid: i32,
    since: u64,
    stdout: PathBuf,
    stderr: PathBuf,
    offset: u64,
    /// The harness it is (Claude Code, Qwen Code or Antigravity) and its session there.
    harness: Harness,
    session_id: String,
    /// The session id the generation was originally asked to open (for Antigravity `session/new`, `agy` returns a
    /// fresh UUID that replaces `session_id`, so pre-spawn reuse matches either).
    requested_session_id: String,
    initialized: bool,
    started_at: OffsetDateTime,
    why: Option<Why>,
    writer: mpsc::UnboundedSender<Write>,
    /// The descriptor `etag` its managed files came from.
    etag: String,
    /// The model it runs (`ANTHROPIC_MODEL`): the conversation's picked model, else the models route's default.
    model: String,
    /// Credential source active for this generation (`org` or `personal`).
    auth_source: magpie_api::AuthSource,
    /// Whether that is a picked model (`start_turn.model`) rather than the route's default.
    picked: bool,
    /// The thinking level it was last switched to ([`Driver::apply_thinking`]).
    thinking: Thinking,
    /// The slash commands its `initialize` answer named, until a turn's `running` report has carried them to magpie
    /// (the app's `/` completion). A re-attached generation has none: magpie keeps the list it was told.
    commands: Option<Vec<magpie_api::sandbox::SlashCommand>>,
    /// Fingerprint of `/project/{AGENTS,MEMORY}.md` when this generation started (restarts if staff edit them).
    project_sig: Option<u64>,
    /// Antigravity ACP protocol state.
    acp: AcpState,
}

/// Whether a generation of `harness` on `current` can be switched to the model a turn wants (`picked`, else the
/// route's default) without a new process: Claude Code takes `set_model`, but reads its context window at its start
/// (`CLAUDE_CODE_MAX_CONTEXT_TOKENS`), so a model with another window needs a new generation; native Antigravity
/// models (Google OAuth) take `session/set_model` in place, while Antigravity gateway models (`maker/model`) carry
/// their target model and effort in `GOOGLE_GEMINI_BASE_URL` and restart `agy` (resuming via `session/load` on the
/// same local trajectory); Qwen Code's model is in its argv and settings.
fn in_place(models: &Models, harness: Harness, current: &str, picked: Option<&str>) -> bool {
    let wanted = picked.unwrap_or(&models.default);
    match harness {
        Harness::Claude => {
            models.harness_of(wanted) == Harness::Claude && models.context_of(current) == models.context_of(wanted)
        }
        Harness::Antigravity => {
            models.harness_of(wanted) == Harness::Antigravity
                && !launch::antigravity_uses_gateway(current)
                && !launch::antigravity_uses_gateway(wanted)
        }
        Harness::Qwen => false,
    }
}

impl Gen {
    /// Whether it runs the model a turn wants: the picked one, or with none picked the route's default.
    fn runs(&self, wanted: Option<&str>) -> bool {
        match wanted {
            Some(m) => self.model == m,
            None => !self.picked,
        }
    }

    fn next_acp_id(&mut self) -> u64 {
        let id = self.acp.next_id.max(1);
        self.acp.next_id = id + 1;
        id
    }
}

/// The messages being streamed (`stream_event`), one per thread (the main one, and each subagent's by its `Agent`
/// call): what a live frame needs beside the event itself (8.3).
#[derive(Default)]
struct PartialOut {
    threads: HashMap<Option<String>, PartialMessage>,
}

#[derive(Default)]
struct PartialMessage {
    id: String,
    /// The bytes of text so far in each block.
    lens: HashMap<u32, u64>,
}

impl PartialOut {
    /// The live frame of a `stream_event`, if it makes one (a block's start, its text, its end).
    fn frame(&mut self, p: Partial) -> Option<magpie_api::live::LiveFrame> {
        use magpie_api::live::FrameOp;
        let Partial {
            parent_tool_use_id,
            step,
        } = p;
        if let Step::Message { id } = step {
            self.threads.insert(
                parent_tool_use_id,
                PartialMessage {
                    id,
                    lens: HashMap::new(),
                },
            );
            return None;
        }
        let m = self.threads.get_mut(&parent_tool_use_id)?;
        let mut f = crate::cc::report::blank_frame();
        f.message_id = Some(m.id.clone());
        f.at = Some(magpie_api::Timestamp::now());
        match step {
            Step::Start { index, block, name } => {
                m.lens.insert(index, 0);
                (f.op, f.index, f.block, f.name) = (FrameOp::Start, Some(index), Some(block), name);
                f.parent_tool_use_id = parent_tool_use_id;
            }
            Step::Text { index, text } => {
                let len = m.lens.entry(index).or_insert(0);
                (f.op, f.index, f.offset) = (FrameOp::Delta, Some(index), Some(*len));
                *len += text.len() as u64;
                f.text = Some(text);
            }
            Step::Stop { index } => {
                m.lens.remove(&index);
                (f.op, f.index) = (FrameOp::Stop, Some(index));
            }
            Step::Message { .. } | Step::Other => return None,
        }
        Some(f)
    }

    /// Live frames for one Antigravity `step_update` (`agent_response`), auto-starting the message/block on first chunk.
    fn agy_text(&mut self, step_index: u32, text: String, done: bool) -> Vec<magpie_api::live::LiveFrame> {
        self.agy_block(
            format!("agy-live-{step_index}"),
            magpie_api::live::BlockType::Text,
            text,
            done,
        )
    }

    /// Live frames for one Antigravity `ThoughtChunk`, auto-starting the thinking block on first chunk so thinking
    /// renders in canonical order before the assistant's final reply.
    fn agy_thought(&mut self, step_index: u32, text: String, done: bool) -> Vec<magpie_api::live::LiveFrame> {
        self.agy_block(
            format!("agy-live-thought-{step_index}"),
            magpie_api::live::BlockType::Thinking,
            text,
            done,
        )
    }

    fn agy_block(
        &mut self,
        msg_id: String,
        block: magpie_api::live::BlockType,
        text: String,
        done: bool,
    ) -> Vec<magpie_api::live::LiveFrame> {
        let mut out = Vec::new();
        let needs_start = self
            .threads
            .get(&None)
            .is_none_or(|m| m.id != msg_id || !m.lens.contains_key(&0));
        if needs_start {
            let _ = self.frame(Partial {
                parent_tool_use_id: None,
                step: Step::Message { id: msg_id },
            });
            if let Some(f) = self.frame(Partial {
                parent_tool_use_id: None,
                step: Step::Start {
                    index: 0,
                    block,
                    name: None,
                },
            }) {
                out.push(f);
            }
        }
        if !text.is_empty()
            && let Some(f) = self.frame(Partial {
                parent_tool_use_id: None,
                step: Step::Text { index: 0, text },
            })
        {
            out.push(f);
        }
        if done
            && let Some(f) = self.frame(Partial {
                parent_tool_use_id: None,
                step: Step::Stop { index: 0 },
            })
        {
            out.push(f);
        }
        out
    }

    /// Live frame for an Antigravity tool step starting.
    fn agy_tool_start(&mut self, step_index: u32, name: String) -> Option<magpie_api::live::LiveFrame> {
        use magpie_api::live::BlockType;
        let msg_id = format!("agy-live-{step_index}");
        let _ = self.frame(Partial {
            parent_tool_use_id: None,
            step: Step::Message { id: msg_id },
        });
        self.frame(Partial {
            parent_tool_use_id: None,
            step: Step::Start {
                index: 0,
                block: BlockType::ToolUse,
                name: Some(name),
            },
        })
    }
}

/// A turn that ended and whose end report magpie has not answered yet: the heartbeat goes on naming it (magpie
/// would otherwise take an idle heartbeat without it as a turn the sandbox forgot, magpie 8.5 rule 2).
/// The thinking level a generation is on.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Thinking {
    /// Not known (a new generation, or one a restarted supervisor found): the next turn's is applied.
    Unknown,
    /// Switched to this level; `None`: none named, Claude Code's own.
    Level(Option<String>),
}

#[derive(Clone, Debug)]
struct Ending {
    id: Uuid,
    report: TurnStateReport,
    /// The uuids its end waits for (8.2), written by `generation`; `None`: the writes in flight only.
    uuids: Option<Vec<String>>,
    generation: u32,
    stopping: bool,
    last: LastTurn,
}

/// Why no generation was had for a turn.
enum GenError {
    /// The turn was interrupted or killed, or a release or pause began, while it waited.
    Canceled,
    Failed(String),
}

/// One stdin message for the generation's writer.
struct Write {
    msg_id: [u8; keeper::proto::MSG_ID],
    bytes: Vec<u8>,
    done: Option<oneshot::Sender<Result<StdinOutcome, String>>>,
}

/// The state behind the lock.
struct St {
    /// The driver's clock (every rule's time).
    clock: Clock,
    run: RunKind,
    turn: Option<Turn>,
    /// A person's turn written while an agent turn ran (7.5): it becomes the turn at the agent turn's result.
    queued: Option<Turn>,
    /// The turn a `start_turn` is preparing (state `starting`).
    starting: Option<Uuid>,
    /// An interrupt or kill arrived for the turn being prepared.
    cancel_starting: Option<Uuid>,
    pending_inputs: u32,
    /// The images Claude Code's context holds since its last compaction: each main-thread image block read from
    /// stdout or written in a prompt (`None`: not counted yet, the next generation counts the transcript's).
    images: Option<u32>,
    /// The session `images` was counted for (another session's generation counts its own transcript).
    images_session: Option<String>,
    /// The descriptor's `claude.compactAtImages`.
    compact_at: Option<u32>,
    /// The image count a compaction was last asked for at: asked again only once more images have come (a
    /// compaction that fails is not repeated at every idle point).
    compact_tried: Option<u32>,
    live: Option<Gen>,
    last_gen: u32,
    tracker: Tracker,
    /// The main thread's open shell calls that run `send-file`, oldest first: the next `send-file` without a tool
    /// call of its own (Qwen Code) puts its files on the first one.
    open_sends: Vec<String>,
    delivered: BTreeMap<u64, Delivered>,
    cmd_after: u64,
    last_turn: Option<LastTurn>,
    last_output: OffsetDateTime,
    /// The same on the monotonic clock (the hold's silence ceiling).
    last_output_mono: Instant,
    /// The commands waiting on the person (an `ask` by its question, a person wait by its key) and until when each
    /// counts without another call: the heartbeat's `waiting` (Deyao, 2026-11-18: the list's needs-you mark).
    person_waits: HashMap<String, Instant>,
    idle_since: Option<OffsetDateTime>,
    crashes: VecDeque<Instant>,
    failing_until: Option<Instant>,
    control_waiters: HashMap<String, oneshot::Sender<Result<(), String>>>,
    acp_waiters: HashMap<u64, oneshot::Sender<Result<Value, acp::AcpError>>>,
    /// The messages being streamed, for the live frames.
    partial: PartialOut,
    /// The descriptor `etag` the managed files were written from.
    etag: String,
    /// The model the conversation's person picked, as the last `start_turn` said (`None`: the route's default): a
    /// generation is started on it, and one that runs another model is switched to it before the next turn.
    model: Option<String>,
    /// The thinking level the conversation's person picked, as the last `start_turn` said (`None`: model default).
    thinking: Option<String>,
    /// Credential source for the current turn (`org` or `personal` BYOA OAuth).
    auth_source: magpie_api::AuthSource,
    /// The release reason, once a forced release ends the turn.
    release: Option<String>,
    logged_types: HashSet<String>,
    msg_seq: u64,
    /// The command loop is stopped (a pause or a release).
    quiesced: bool,
    /// Turns whose end report is not answered yet.
    ending: Vec<Ending>,
    /// How the last generation's initialisation went.
    init_verdict: Option<(u32, Result<(), String>)>,
}

impl St {
    fn new(clock: Clock) -> Self {
        Self {
            last_output_mono: clock.now(),
            clock,
            run: RunKind::Idle,
            turn: None,
            queued: None,
            starting: None,
            cancel_starting: None,
            pending_inputs: 0,
            images: None,
            images_session: None,
            compact_at: None,
            compact_tried: None,
            live: None,
            last_gen: 0,
            tracker: Tracker::default(),
            open_sends: Vec::new(),
            delivered: BTreeMap::new(),
            cmd_after: 0,
            last_turn: None,
            last_output: OffsetDateTime::now_utc(),
            person_waits: HashMap::new(),
            idle_since: Some(OffsetDateTime::now_utc()),
            crashes: VecDeque::new(),
            failing_until: None,
            control_waiters: HashMap::new(),
            acp_waiters: HashMap::new(),
            partial: PartialOut::default(),
            etag: String::new(),
            model: None,
            thinking: None,
            auth_source: magpie_api::AuthSource::Org,
            release: None,
            logged_types: HashSet::new(),
            msg_seq: 0,
            quiesced: false,
            ending: Vec::new(),
            init_verdict: None,
        }
    }

    /// Whether the preparation of `turn` (or a spawn for no turn) must stop: it was interrupted or killed, or a
    /// release or pause began.
    fn cancelled(&self, turn: Option<Uuid>) -> bool {
        self.release.is_some() || self.quiesced || turn.is_some_and(|t| self.cancel_starting == Some(t))
    }

    fn status(&self) -> RunStatus {
        let state = if self.starting.is_some() && self.run == RunKind::Idle {
            ActivityState::Starting
        } else {
            self.run.activity()
        };
        RunStatus {
            state,
            turn_id: self.turn.as_ref().map(|t| t.id).or(self.starting),
            origin: self.turn.as_ref().map(|t| t.origin),
            tasks: u32::try_from(self.tracker.len()).unwrap_or(u32::MAX),
            last_output_at: Some(self.last_output.into()),
            idle_since: self.idle_since.map(Into::into),
        }
    }

    fn set_run(&mut self, k: RunKind) {
        if k == RunKind::Idle && self.run != RunKind::Idle {
            self.idle_since = Some(OffsetDateTime::now_utc());
        } else if k != RunKind::Idle {
            self.idle_since = None;
        }
        self.run = k;
    }
}

/// What to do once the lock is released.
enum Fx {
    Report(Item),
    Task(TaskReportEvent),
    /// A live frame of the turn (8.3).
    Live(Uuid, magpie_api::live::LiveFrame),
    Stdin(Vec<u8>),
    SetTurn(Option<Uuid>),
    /// SIGTERM the group, 3 s, SIGKILL.
    Terminate(i32),
    /// Check whether an Antigravity ACP turn has settled into `Held` while waiting on background tasks.
    AcpHoldCheck {
        gen_n: u32,
        seq: u64,
    },
    /// Fail an Antigravity ACP turn cleanly if `agy acp` produces zero activity after `session/prompt`.
    AcpPromptStartupGuard {
        gen_n: u32,
        turn_id: Uuid,
        seq: u64,
    },
    Activity(ActivityEvent),
    IdlePoint,
    MainTranscript(String),
}

/// Sends a turn interrupt to the live generation: ACP `session/cancel` for Antigravity, `control_request` otherwise.
fn push_interrupt(st: &St, fx: &mut Vec<Fx>) {
    if let Some(sid) = st
        .live
        .as_ref()
        .filter(|g| g.harness == Harness::Antigravity)
        .map(|g| g.session_id.clone())
    {
        fx.push(Fx::Stdin(acp::session_cancel(&sid)));
    } else {
        fx.push(Fx::Stdin(control::interrupt(&format!("intr-{}", Uuid::new_v4()))));
    }
}

/// What the start sequence handed over at attach.
struct Ctx {
    persisted: Arc<Persisted>,
    keeper: keeper::Client,
    exits: Arc<keeper::watch::Exits>,
    boot: BootEnv,
    cgroup: Option<String>,
    lifecycle: Weak<Lifecycle>,
    activity: Option<Arc<Activity>>,
    boot_id: String,
    restarts: u32,
    conversation: Uuid,
    /// The runtime, for the filesystem's hooks (called from its threads).
    rt: tokio::runtime::Handle,
}

/// The Claude Code driver.
pub struct Driver {
    cfg: DriverConfig,
    model: Model,
    /// The conversation search's vectors of this conversation (Deyao, 2026-11-17), made after each turn's end.
    embedder: Arc<crate::embed::Embedder>,
    hermit: Hermit,
    transcript: Arc<dyn Transcript>,
    reporter: Arc<Reporter>,
    status: watch::Sender<RunStatus>,
    st: Mutex<St>,
    changed: watch::Sender<u64>,
    ctx: OnceLock<Ctx>,
    /// One `start_turn` at a time (another command runs beside it).
    turn_lane: tokio::sync::Mutex<()>,
    /// One spawn at a time.
    gen_lane: tokio::sync::Mutex<()>,
    poll: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// Commands in execution in this process.
    inflight: Mutex<HashSet<u64>>,
    /// A heartbeat now rather than at the next period (a wait on the person began or ended).
    heartbeat_now: tokio::sync::Notify,
    /// Every task the driver started (tests end a driver for good with [`Driver::abort_all`]).
    tasks: Mutex<Vec<tokio::task::AbortHandle>>,
    me: Weak<Driver>,
    /// Tests: a kill lands while a prompt is with the writer, and its exit is handled after the failed write.
    #[cfg(test)]
    race_kill_with_prompt: std::sync::atomic::AtomicBool,
    /// Tests: the idle points done, each with the turns ended by then.
    #[cfg(test)]
    idle_points: Mutex<Vec<Vec<String>>>,
    /// Tests: how many times the tick has run.
    #[cfg(test)]
    ticks: std::sync::atomic::AtomicU64,
    /// Tests: the writer holds back the keeper's answer to a prompt until Claude Code's answer has ended the turn.
    #[cfg(test)]
    pub(crate) hold_stdin_ack: std::sync::atomic::AtomicBool,
    /// Tests ([`Driver::race_kill_with_prompt`]): a failed prompt write has been handled.
    #[cfg(test)]
    race_prompt_handled: tokio::sync::Notify,
}

impl std::fmt::Debug for Driver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Driver").finish_non_exhaustive()
    }
}

fn origin_str(o: TurnOrigin) -> &'static str {
    match o {
        TurnOrigin::Person => "person",
        TurnOrigin::Agent => "agent",
        TurnOrigin::Import => "import",
    }
}

/// Wall-clock time on `clock` (the rules on timestamps: pseudo-tasks' ends, the hold's silence).
fn wall(clock: &Clock) -> OffsetDateTime {
    OffsetDateTime::from(clock.system_now())
}

fn wire(t: OffsetDateTime) -> magpie_api::Timestamp {
    t.into()
}

fn rfc3339(t: OffsetDateTime) -> String {
    t.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

/// How long ago `m` was on `clock`, in milliseconds (what `run.json` keeps of a monotonic instant).
fn elapsed_ms(clock: &Clock, m: Instant) -> u64 {
    u64::try_from(clock.elapsed(m).as_millis()).unwrap_or(u64::MAX)
}

/// The instant on `clock` `ms` milliseconds ago (a restored timer goes on from where it was).
fn ago(clock: &Clock, ms: u64) -> Instant {
    let now = clock.now();
    now.checked_sub(Duration::from_millis(ms)).unwrap_or(now)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The stdin `msg_id` of command `seq` (10.2 step 5): `UUIDv5`(`SUPERVISOR_OP_NS`, `boot_id` ‖ "stdin" ‖ `seq` as
/// 8 big-endian bytes).
#[must_use]
pub fn msg_id(boot_id: &str, seq: u64) -> [u8; 16] {
    let mut name = Vec::with_capacity(boot_id.len() + 13);
    name.extend_from_slice(boot_id.as_bytes());
    name.extend_from_slice(b"stdin");
    name.extend_from_slice(&seq.to_be_bytes());
    *Uuid::new_v5(&SUPERVISOR_OP_NS, &name).as_bytes()
}

fn derived(boot_id: &str, what: &[u8], gen_n: u32, offset: u64) -> [u8; 32] {
    let mut h = sha2::Sha256::new();
    h.update(SUPERVISOR_OP_NS.as_bytes());
    h.update(boot_id.as_bytes());
    h.update(what);
    h.update(gen_n.to_be_bytes());
    h.update(offset.to_be_bytes());
    h.finalize().into()
}

/// The id of the agent turn opened by generation `gen_n`'s stdout line ending at `offset`: a `UUIDv7` with the
/// generation's start as its time and the rest derived from (`boot_id`, generation, offset), so the line read again
/// after a restart opens the same turn (4.5).
#[must_use]
pub fn agent_turn_id(boot_id: &str, gen_n: u32, offset: u64, gen_started: OffsetDateTime) -> Uuid {
    let d = derived(boot_id, b"agent-turn", gen_n, offset);
    let mut r = [0u8; 10];
    r.copy_from_slice(&d[..10]);
    let ms = u64::try_from(gen_started.unix_timestamp_nanos() / 1_000_000).unwrap_or(0);
    uuid::Builder::from_unix_timestamp_millis(ms, &r).into_uuid()
}

/// The image blocks in the transcript at `path` after its last `compact_boundary` line: each main-thread message's
/// own and its tool results', read as the stdout lines are ([`crate::cc::stream::parse`]).
///
/// # Errors
/// The file cannot be read.
pub fn count_images(path: &std::path::Path) -> std::io::Result<u32> {
    use std::io::BufRead as _;
    let mut r = std::io::BufReader::with_capacity(1 << 20, std::fs::File::open(path)?);
    let mut line = Vec::new();
    let mut n: u32 = 0;
    loop {
        line.clear();
        if r.read_until(b'\n', &mut line)? == 0 {
            return Ok(n);
        }
        match crate::cc::stream::parse(line.strip_suffix(b"\n").unwrap_or(&line)) {
            Out::Compacted => n = 0,
            Out::Message { main: true, images, .. } => n = n.saturating_add(images),
            _ => {}
        }
    }
}

/// The `askId` of the `can_use_tool` request on generation `gen_n`'s stdout line ending at `offset` (as
/// [`agent_turn_id`]: the same line gives the same ask).
#[must_use]
pub fn ask_id(boot_id: &str, gen_n: u32, offset: u64) -> Uuid {
    let d = derived(boot_id, b"ask", gen_n, offset);
    let mut r = [0u8; 16];
    r.copy_from_slice(&d[..16]);
    uuid::Builder::from_random_bytes(r).into_uuid()
}

fn hex(b: &[u8]) -> String {
    crate::sent_files::hex(b)
}

fn unhex(s: &str) -> Option<[u8; 16]> {
    if s.len() != 32 {
        return None;
    }
    let mut out = [0u8; 16];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(out)
}

fn error(code: DataCode, message: impl Into<String>) -> ReportError {
    ReportError {
        code,
        message: message.into(),
    }
}

/// How a turn ended.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Outcome {
    Completed,
    Failed(ReportError),
    Canceled,
}

fn outcome_of_result(r: &ResultMsg, turn: &Turn, release: Option<&String>) -> Outcome {
    if let Some(reason) = release {
        return Outcome::Failed(error(DataCode::SandboxLost, format!("released: {reason}")));
    }
    if turn.interrupt_sent.is_some() {
        return Outcome::Canceled;
    }
    if r.subtype == "success" && !r.is_error {
        return Outcome::Completed;
    }
    Outcome::Failed(result_error(r))
}

/// The error of a failed `result`: the model's (`model.*`, Claude Code's words) when the turn ended on a model
/// error such as a usage limit or a refusal by the safeguards, else `run.error`.
fn result_error(r: &ResultMsg) -> ReportError {
    let text = r.result.as_deref().unwrap_or("");
    if let Some(e) = magpie_api::model_errors::of_result(text, r.stop_reason.as_deref()) {
        return error(e.code, e.message.chars().take(1000).collect::<String>());
    }
    let text: String = text.chars().take(1000).collect();
    error(DataCode::RunError, format!("{}: {text}", r.subtype))
}

fn signal_name(sig: i32) -> String {
    match sig {
        libc::SIGKILL => "SIGKILL".into(),
        libc::SIGTERM => "SIGTERM".into(),
        libc::SIGSEGV => "SIGSEGV".into(),
        libc::SIGABRT => "SIGABRT".into(),
        libc::SIGINT => "SIGINT".into(),
        libc::SIGBUS => "SIGBUS".into(),
        other => format!("signal {other}"),
    }
}

fn exit_text(exit: Option<&ExitRecord>) -> String {
    match exit {
        Some(ExitRecord { code: Some(c), .. }) => format!("exit {c}"),
        Some(ExitRecord { signal: Some(s), .. }) => format!("signal {}", signal_name(*s)),
        _ => "exited".into(),
    }
}

fn outcome_of_exit(
    why: Option<&Why>,
    turn: &Turn,
    release: Option<&String>,
    exit: Option<&ExitRecord>,
    tail: &str,
) -> Outcome {
    if let Some(reason) = release {
        return Outcome::Failed(error(DataCode::SandboxLost, format!("released: {reason}")));
    }
    match why {
        Some(Why::Oom) => return Outcome::Failed(error(DataCode::RunOom, "the memory guard killed Claude Code")),
        Some(Why::Kill { watchdog: true }) => {
            return Outcome::Failed(error(DataCode::RunError, "killed by magpie's watchdog"));
        }
        Some(Why::Interrupt | Why::Kill { watchdog: false }) => return Outcome::Canceled,
        Some(Why::LeaseLost) => return Outcome::Failed(error(DataCode::SandboxLost, "the lease was lost")),
        Some(Why::Stuck(m)) => return Outcome::Failed(error(DataCode::CcWriteStuck, m.clone())),
        Some(Why::Forked(m)) => return Outcome::Failed(error(DataCode::RunError, format!("history forked: {m}"))),
        _ => {}
    }
    if turn.interrupt_sent.is_some() {
        return Outcome::Canceled;
    }
    let mut msg = exit_text(exit);
    if !tail.is_empty() {
        msg.push_str(": ");
        msg.push_str(tail);
    }
    Outcome::Failed(error(DataCode::RunExited, msg))
}

fn task_state(m: &TaskMsg) -> WireTaskState {
    match m.status.as_deref() {
        Some("completed") => WireTaskState::Completed,
        Some("failed") => WireTaskState::Failed,
        Some("killed" | "stopped" | "cancelled") => WireTaskState::Stopped,
        None if m.kind == TaskKind::Notification => WireTaskState::Completed,
        _ => WireTaskState::Running,
    }
}

fn reported_tasks(t: &Tracker) -> Vec<ReportedTask> {
    t.tasks()
        .iter()
        .map(|t| ReportedTask {
            task_id: t.task_id.clone(),
            tool_use_id: t.tool_use_id.clone(),
            kind: t.kind.clone(),
            description: Some(t.description.clone()),
            started_at: Some(wire(t.started_at)),
        })
        .collect()
}

/// The last 4 KiB of a generation's stderr.
fn stderr_tail(path: &std::path::Path) -> String {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else {
        return String::new();
    };
    let len = f.metadata().map_or(0, |m| m.len());
    let from = len.saturating_sub(STDERR_TAIL as u64);
    let _ = f.seek(SeekFrom::Start(from));
    let mut b = Vec::new();
    let _ = f.take(STDERR_TAIL as u64).read_to_end(&mut b);
    String::from_utf8_lossy(&b).trim().to_owned()
}

impl Driver {
    #[must_use]
    pub fn new(
        cfg: DriverConfig,
        magpie: magpie_api::client::Client,
        model: Model,
        hermit: Hermit,
        transcript: Arc<dyn Transcript>,
    ) -> Arc<Self> {
        let reporter = Reporter::new(magpie, transcript.clone(), cfg.clock.clone());
        let clock = cfg.clock.clone();
        Arc::new_cyclic(|me| Self {
            cfg,
            model,
            embedder: crate::embed::Embedder::new(),
            hermit,
            transcript,
            reporter,
            status: watch::channel(RunStatus::idle()).0,
            st: Mutex::new(St::new(clock)),
            changed: watch::channel(0).0,
            ctx: OnceLock::new(),
            turn_lane: tokio::sync::Mutex::new(()),
            gen_lane: tokio::sync::Mutex::new(()),
            poll: Mutex::new(None),
            inflight: Mutex::new(HashSet::new()),
            heartbeat_now: tokio::sync::Notify::new(),
            tasks: Mutex::new(Vec::new()),
            me: me.clone(),
            #[cfg(test)]
            race_kill_with_prompt: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            idle_points: Mutex::new(Vec::new()),
            #[cfg(test)]
            ticks: std::sync::atomic::AtomicU64::new(0),
            #[cfg(test)]
            hold_stdin_ack: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            race_prompt_handled: tokio::sync::Notify::new(),
        })
    }

    fn arc(&self) -> Arc<Self> {
        self.me
            .upgrade()
            .unwrap_or_else(|| unreachable!("the driver is alive while its method runs"))
    }

    fn track(&self, h: tokio::task::AbortHandle) {
        let mut t = lock(&self.tasks);
        t.retain(|a| !a.is_finished());
        t.push(h);
    }

    /// Spawns a task of the driver's.
    fn go(&self, f: impl std::future::Future<Output = ()> + Send + 'static) {
        let h = tokio::spawn(f);
        self.track(h.abort_handle());
    }

    /// Ends every task the driver started (a test's stand-in for a supervisor that died).
    #[cfg(test)]
    pub(crate) fn abort_all(&self) {
        self.stop_poll();
        for a in lock(&self.tasks).drain(..) {
            a.abort();
        }
    }

    fn ctx(&self) -> Option<&Ctx> {
        self.ctx.get()
    }

    /// The reporter (tests inspect it).
    #[must_use]
    pub fn reporter(&self) -> &Arc<Reporter> {
        &self.reporter
    }

    // ---- state, persistence, effects ----

    /// Runs `f` under the lock, persists, publishes the status, then runs the effects.
    fn with<R>(&self, change: Change, f: impl FnOnce(&mut St, &mut Vec<Fx>) -> R) -> R {
        self.with_change(|st, fx| (f(st, fx), change))
    }

    /// As [`Driver::with`], with `f` saying how urgently the change is persisted.
    fn with_change<R>(&self, f: impl FnOnce(&mut St, &mut Vec<Fx>) -> (R, Change)) -> R {
        let mut fx = Vec::new();
        let r = {
            let mut st = lock(&self.st);
            let (r, change) = f(&mut st, &mut fx);
            self.save(&st, change);
            let s = st.status();
            self.status.send_if_modified(|old| {
                let differs = *old != s;
                if differs {
                    *old = s;
                }
                differs
            });
            r
        };
        self.changed.send_modify(|n| *n += 1);
        self.run_fx(fx);
        r
    }

    fn save(&self, st: &St, change: Change) {
        let Some(ctx) = self.ctx() else { return };
        ctx.persisted.update(change, |s: &mut RunState| {
            s.cmd_after = st.cmd_after;
            s.msg_seq = st.msg_seq;
            s.generation = st.live.as_ref().map(|g| GenState {
                n: g.n,
                pid: g.pid,
                started_at: rfc3339(g.started_at),
                harness: g.harness,
                session_id: Some(g.session_id.clone()),
                stdout: g.stdout.to_string_lossy().into_owned(),
                stdout_offset: g.offset,
                initialized: g.initialized,
                etag: g.etag.clone(),
                model: g.model.clone(),
                picked: g.picked,
            });
            s.managed_etag.clone_from(&st.etag);
            let t = st.turn.as_ref();
            s.run = RunPart {
                state: st.run.as_str().to_owned(),
                turn_id: t.map(|t| t.id.to_string()),
                origin: t.map(|t| origin_str(t.origin).to_owned()),
                pending_inputs: st.pending_inputs,
                interrupt_sent_at: t.and_then(|t| t.interrupt_sent).map(rfc3339),
                interrupt_elapsed_ms: t.and_then(|t| t.interrupt_mono).map(|m| elapsed_ms(&st.clock, m)),
                pending_uuids: t.map(|t| t.uuids.clone()).unwrap_or_default(),
                last_uuid: t.and_then(|t| t.uuids.last().cloned()),
                queued_turn_id: st.queued.as_ref().map(|q| q.id.to_string()),
                handed: t.map(|t| t.handed),
                queued_interrupt_elapsed_ms: st
                    .queued
                    .as_ref()
                    .and_then(|q| q.interrupt_mono)
                    .map(|m| elapsed_ms(&st.clock, m)),
                queued_handed: st.queued.as_ref().map(|q| q.handed),
                images: st.images,
            };
            s.last_turn.clone_from(&st.last_turn);
            s.tasks = st.tracker.saved();
            s.ending = st
                .ending
                .iter()
                .map(|e| EndingState {
                    turn_id: e.id.to_string(),
                    report: serde_json::to_value(&e.report).unwrap_or_default(),
                    uuids: e.uuids.clone(),
                    generation: e.generation,
                    stopping: e.stopping,
                    last: e.last.clone(),
                })
                .collect();
            s.delivered = st.delivered.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
        });
    }

    fn run_fx(&self, fx: Vec<Fx>) {
        for f in fx {
            match f {
                Fx::Report(item) => self.reporter.push(item),
                Fx::Task(ev) => self.reporter.task_event(ev),
                Fx::Live(turn, frame) => self.reporter.live_frame(turn, frame),
                Fx::Stdin(bytes) => {
                    let w = lock(&self.st).live.as_ref().map(|g| g.writer.clone());
                    if let Some(w) = w {
                        let _ = w.send(Write {
                            msg_id: keeper::new_msg_id(),
                            bytes,
                            done: None,
                        });
                    }
                }
                Fx::SetTurn(t) => self.transcript.set_turn(t),
                Fx::MainTranscript(p) => self.transcript.set_main_transcript(Some(p)),
                Fx::Terminate(pid) => {
                    if let Some(ctx) = self.ctx() {
                        let (k, clock) = (ctx.keeper.clone(), self.cfg.clock.clone());
                        self.go(async move {
                            let k2 = k.clone();
                            let _ = tokio::task::spawn_blocking(move || k2.signal(-pid, libc::SIGTERM)).await;
                            clock.sleep(KILL_AFTER_TERM).await;
                            let _ = tokio::task::spawn_blocking(move || {
                                let _ = k.signal(-pid, libc::SIGKILL);
                                k.signal(pid, libc::SIGKILL)
                            })
                            .await;
                        });
                    }
                }
                Fx::AcpHoldCheck { gen_n, seq } => {
                    let me = self.arc();
                    let clock = self.cfg.clock.clone();
                    self.go(async move {
                        clock.sleep(ACP_HOLD_SETTLE).await;
                        me.acp_hold_check(gen_n, seq);
                    });
                }
                Fx::AcpPromptStartupGuard { gen_n, turn_id, seq } => {
                    let me = self.arc();
                    let clock = self.cfg.clock.clone();
                    self.go(async move {
                        clock.sleep(ACP_PROMPT_STARTUP_GUARD).await;
                        me.acp_prompt_startup_guard(gen_n, turn_id, seq);
                    });
                }
                Fx::Activity(e) => {
                    if let Some(a) = self.ctx().and_then(|c| c.activity.clone()) {
                        a.event(e);
                    }
                }
                Fx::IdlePoint => {
                    let me = self.arc();
                    self.go(async move { me.idle_point().await });
                }
            }
        }
    }

    /// Waits until `f` holds, or `deadline`; whether it holds.
    async fn wait_until(&self, deadline: Option<Instant>, f: impl Fn(&St) -> bool) -> bool {
        let mut rx = self.changed.subscribe();
        loop {
            if f(&lock(&self.st)) {
                return true;
            }
            match deadline {
                Some(d) => {
                    if self.cfg.clock.timeout_at(d, rx.changed()).await.is_err() {
                        return f(&lock(&self.st));
                    }
                }
                None => {
                    let _ = rx.changed().await;
                }
            }
        }
    }

    // ---- turn ends ----

    /// Ends the open turn with `outcome` (the run goes `held` or `idle`), and queues its end report. `wait`: the
    /// turn's uuids must be stored first (8.2); otherwise (a generation that exited writes nothing more) the
    /// filesystem writes already in flight are answered first.
    #[allow(clippy::needless_pass_by_value)] // an outcome is consumed by the turn's end
    fn end_turn_now(&self, st: &mut St, fx: &mut Vec<Fx>, outcome: Outcome, wait: bool, exit_code: Option<i32>) {
        let Some(mut turn) = st.turn.take() else { return };
        if turn.usage.is_none()
            && let Some(g) = st.live.as_ref()
            && let Some(cw) = g.acp.context_window
        {
            turn.usage = Some(magpie_api::sandbox::Usage {
                input_tokens: g.acp.context_used.unwrap_or(0),
                output_tokens: 0,
                cache_read_input_tokens: 0,
                cache_creation_input_tokens: 0,
                context_window: Some(cw),
            });
        }
        // only a harness whose transcript lines carry its stdout's uuids can be waited for by them
        let wait = wait
            && st
                .live
                .as_ref()
                .is_none_or(|g| harness::lines_carry_stdout_uuids(g.harness));
        let held = !st.tracker.is_empty() && st.live.is_some();
        let (state, err, out) = match &outcome {
            Outcome::Completed => (ReportedState::Completed, None, TurnOutcome::Completed),
            Outcome::Failed(e) => (ReportedState::Failed, Some(e.clone()), TurnOutcome::Failed),
            Outcome::Canceled => (ReportedState::Canceled, None, TurnOutcome::Canceled),
        };
        st.open_sends.clear();
        let ms = u64::try_from(turn.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        tracing::info!(turn = %turn.id, origin = origin_str(turn.origin), outcome = ?out, ms, held, "turn ended");
        let is_antigravity = st.live.as_ref().is_some_and(|g| g.harness == Harness::Antigravity);
        let fallback_reply =
            (is_antigravity && matches!(outcome, Outcome::Completed) && !turn.acp_reply_text.trim().is_empty())
                .then(|| turn.acp_reply_text.clone());
        let report = TurnStateReport {
            state,
            at: wire(wall(&self.cfg.clock)),
            harness: magpie_api::Harness::default(),
            provider_session_id: None,
            transcript_path: None,
            exit_code,
            error: err.clone(),
            held: Some(held),
            tasks: held.then(|| reported_tasks(&st.tracker)),
            last_uuid: if wait { turn.uuids.last().cloned() } else { None },
            usage: turn.usage,
            duration_ms: Some(ms),
            commands: None,
            wait_for_assistant: fallback_reply.is_some().then_some(true),
            fallback_reply,
        };
        let ending = Ending {
            id: turn.id,
            report,
            uuids: wait.then_some(turn.uuids),
            generation: st.live.as_ref().map_or(st.last_gen, |g| g.n),
            stopping: turn.interrupt_sent.is_some(),
            last: LastTurn {
                id: turn.id.to_string(),
                outcome: match out {
                    TurnOutcome::Completed => "completed".into(),
                    TurnOutcome::Failed => "failed".into(),
                    TurnOutcome::Canceled => "canceled".into(),
                },
                error: err.and_then(|e| serde_json::to_value(e).ok()),
            },
        };
        fx.push(Fx::Report(self.end_item(&ending)));
        st.ending.push(ending);
        if let Some(q) = st.queued.take() {
            // the person's turn written during an agent turn is now the turn; one stopped while it waited is
            // interrupted again now that Claude Code works on it (the 15 s grace runs from the first interrupt)
            if q.interrupt_sent.is_some() && q.handed {
                push_interrupt(st, fx);
            }
            let stopping = q.interrupt_sent.is_some();
            st.turn = Some(q);
            fx.push(Fx::SetTurn(st.turn.as_ref().map(|t| t.id)));
            st.set_run(if stopping { RunKind::Stopping } else { RunKind::Running });
            return;
        }
        st.pending_inputs = 0;
        fx.push(Fx::SetTurn(None));
        if held {
            tracing::info!(tasks = st.tracker.len(), "hold started");
            st.set_run(RunKind::Held);
        } else {
            st.set_run(RunKind::Idle);
            fx.push(Fx::IdlePoint);
        }
    }

    /// The end report of `e`: once magpie answered it, the heartbeat stops naming the turn and names it as
    /// `lastTurn` instead.
    fn end_item(&self, e: &Ending) -> Item {
        let me = self.me.clone();
        let (id, last) = (e.id, e.last.clone());
        Item::State {
            turn: id,
            report: e.report.clone(),
            wait: match &e.uuids {
                Some(u) => Wait::Uuids {
                    uuids: u.clone(),
                    generation: e.generation,
                },
                None => Wait::Settle,
            },
            done: Some(Box::new(move |ok| {
                if let Some(d) = me.upgrade() {
                    d.with(Change::State, |st, _| {
                        st.ending.retain(|x| x.id != id);
                        if ok {
                            st.last_turn = Some(last);
                        }
                    });
                    if ok {
                        // the turn's messages are in magpie now: their vectors for the conversation search
                        d.embedder.poke(d.reporter.clone(), d.model.clone(), Duration::ZERO);
                    }
                }
            })),
        }
    }

    /// Opens an agent-started turn (7.5, 11.2) under `id` (derived from the line that opened it, so a restarted
    /// supervisor that re-reads the line opens the same turn).
    fn open_agent_turn(st: &mut St, fx: &mut Vec<Fx>, id: Uuid) {
        tracing::info!(turn = %id, origin = "agent", "turn started");
        st.turn = Some(Turn::new(id, TurnOrigin::Agent, &st.clock));
        st.set_run(RunKind::Running);
        fx.push(Fx::SetTurn(Some(id)));
        fx.push(Fx::Report(Item::AgentTurn(AgentTurnRequest {
            turn_id: id,
            origin: magpie_api::turns::TurnOrigin::Agent,
            at: wire(wall(&st.clock)),
        })));
    }

    fn hold_check(st: &mut St, fx: &mut Vec<Fx>, reason: &str) {
        if st.run == RunKind::Held && st.tracker.is_empty() && st.pending_inputs == 0 && st.turn.is_none() {
            tracing::info!(reason, "hold ended");
            st.set_run(RunKind::Idle);
            fx.push(Fx::IdlePoint);
        }
    }

    // ---- stdout ----

    fn on_line(&self, gen_n: u32, line: Line) {
        let boot = self.ctx().map(|c| c.boot_id.clone()).unwrap_or_default();
        self.with_change(|st, fx| ((), self.line_in(st, fx, gen_n, line, &boot)));
    }

    /// One stdout line under the lock; how urgently it is persisted: a line that changes the run, its tasks or its
    /// asks at once (4.4: a restart must not re-read it as new), any other with the throttled offset.
    #[allow(clippy::too_many_lines)] // one arm per stdout message of 7.4
    fn line_in(&self, st: &mut St, fx: &mut Vec<Fx>, gen_n: u32, line: Line, boot: &str) -> Change {
        let Some(g) = st.live.as_mut() else {
            return Change::Progress;
        };
        if g.n != gen_n {
            return Change::Progress;
        }
        g.offset = line.end;
        let gen_started = g.started_at;
        let acp_loading = g.acp.loading;
        let gen_key = format!("{gen_n}:{}", line.end);
        // While ACP `session/load` replays history, ignore replayed turn notifications so they never open agent
        // turns, emit duplicate live frames, or track historical tasks.
        if acp_loading
            && matches!(
                &line.out,
                Out::Acp(
                    acp::AcpEvent::MessageChunk { .. }
                        | acp::AcpEvent::ThoughtChunk { .. }
                        | acp::AcpEvent::ToolCall { .. }
                        | acp::AcpEvent::ToolCallUpdate { .. }
                        | acp::AcpEvent::Other(_)
                )
            )
        {
            return Change::Progress;
        }
        if !matches!(line.out, Out::KeepAlive | Out::Unparsed) {
            st.last_output = wall(&self.cfg.clock);
            st.last_output_mono = self.cfg.clock.now();
        }
        let mut change = match &line.out {
            Out::Init { .. }
            | Out::Task(_)
            | Out::Result(_)
            | Out::Compacted
            | Out::ControlRequest { .. }
            | Out::Acp(acp::AcpEvent::Response { .. } | acp::AcpEvent::ToolCallUpdate { .. }) => Change::State,
            Out::Message {
                tool_uses,
                task_notification,
                images,
                ..
            } if !tool_uses.is_empty() || task_notification.is_some() || *images > 0 => Change::State,
            _ => Change::Progress,
        };
        // an assistant message, a stream event, or a task-notification wake-up opens an agent turn; a bare
        // `user` line (a tool result, the interrupt marker) does not
        let opens = match &line.out {
            Out::Message {
                assistant,
                task_notification,
                ..
            } => *assistant || task_notification.is_some(),
            other => other.is_turn_output(),
        };
        if opens && st.pending_inputs == 0 && st.turn.is_none() && matches!(st.run, RunKind::Idle | RunKind::Held) {
            Self::open_agent_turn(st, fx, agent_turn_id(boot, gen_n, line.end, gen_started));
            change = Change::State;
        }
        match line.out {
            Out::Init { session_id, model } => {
                tracing::info!(gen = gen_n, model = ?model, "claude initialised");
                if let Some(g) = st.live.as_mut()
                    && let Some(sid) = session_id
                    && sid != g.session_id
                {
                    tracing::warn!(expected = %g.session_id, reported = %sid, "claude reports another session id");
                    g.session_id.clone_from(&sid);
                    let h = g.harness;
                    fx.push(Fx::MainTranscript(crate::harness::main_transcript(h, &sid)));
                    if let Some(t) = st.turn.as_ref() {
                        fx.push(Fx::Report(Item::state(t.id, running_report(h, &sid))));
                    }
                }
            }
            Out::Message {
                uuid,
                main,
                tool_uses,
                tool_results,
                task_notification,
                images,
                ..
            } => {
                if let Some(text) = task_notification {
                    st.tracker.on_notification(&text);
                }
                if main && images > 0 {
                    // a tool result's images stay in Claude Code's context, sent with every model call from now on
                    st.images = Some(st.images.unwrap_or(0).saturating_add(images));
                }
                if main {
                    let t = wall(&self.cfg.clock);
                    for tu in &tool_uses {
                        st.tracker.on_tool_use(tu, t);
                        if harness::runs_send_file(tu) {
                            st.open_sends.push(tu.id.clone());
                        }
                    }
                    for id in &tool_results {
                        st.open_sends.retain(|s| s != id);
                    }
                    if let (Some(u), Some(turn)) = (uuid, st.turn.as_mut())
                        && !turn.uuids.contains(&u)
                    {
                        turn.uuids.push(u);
                    }
                }
            }
            Out::StreamEvent(p) => {
                if let Some(turn) = st.turn.as_ref().map(|t| t.id)
                    && let Some(frame) = st.partial.frame(p)
                {
                    fx.push(Fx::Live(turn, frame));
                }
            }
            Out::Acp(ev) => {
                if self.on_acp_event(st, fx, gen_n, &gen_key, ev) {
                    change = Change::State;
                }
            }
            Out::KeepAlive => {}
            Out::Compacted => {
                tracing::info!(images = st.images.unwrap_or(0), "claude compacted the conversation");
                st.images = Some(0);
                st.compact_tried = None;
            }
            Out::Task(m) => {
                let change = st.tracker.on_task(&m, wall(&self.cfg.clock));
                fx.push(Fx::Task(TaskReportEvent {
                    id: gen_key,
                    task_id: m.task_id.clone(),
                    tool_use_id: m.tool_use_id.clone(),
                    event: match m.kind {
                        TaskKind::Started => TaskEvent::Started,
                        TaskKind::Updated => TaskEvent::Updated,
                        TaskKind::Notification => TaskEvent::Notification,
                        TaskKind::Progress => TaskEvent::Progress,
                    },
                    status: task_state(&m),
                    description: m.description.clone(),
                    summary: m.summary.clone(),
                    output_file: m.output_file.clone(),
                    at: wire(wall(&self.cfg.clock)),
                }));
                if change == TaskChange::Removed {
                    Self::hold_check(st, fx, "tasks done");
                }
            }
            Out::Result(r) => self.on_result(st, fx, &r),
            Out::ControlRequest {
                request_id,
                subtype,
                request,
            } => fx.push(Fx::Stdin(control::answer(&request_id, &subtype, &request))),
            Out::ControlResponse {
                request_id,
                ok,
                error,
                commands,
                accepted,
            } => {
                if let (Some(c), Some(g)) = (commands, st.live.as_mut()) {
                    g.commands = Some(c);
                }
                if request_id.starts_with(control::CONTINUE_PREFIX) && (!ok || accepted == Some(false)) {
                    // the harness has nothing to go on from: no line and no `result` of its own follow, so the
                    // continuation ends here, failed with why
                    let why = error
                        .clone()
                        .filter(|e| !e.is_empty())
                        .unwrap_or_else(|| "the harness found no turn that was cut off".to_owned());
                    self.on_result(
                        st,
                        fx,
                        &ResultMsg {
                            subtype: "nothing_to_continue".into(),
                            is_error: true,
                            result: Some(why),
                            stop_reason: None,
                            usage: None,
                            duration_ms: None,
                        },
                    );
                    change = Change::State;
                }
                if let Some(w) = st.control_waiters.remove(&request_id) {
                    let _ = w.send(if ok { Ok(()) } else { Err(error.unwrap_or_default()) });
                }
            }
            Out::Logged(kind) => tracing::debug!(kind = %kind, "claude system message"),
            Out::Other(kind) => {
                if st.logged_types.insert(kind.clone()) {
                    tracing::info!(kind = %kind, "unknown stdout message type: ignored");
                }
            }
            Out::Unparsed => {
                if st.logged_types.insert("<unparsed>".into()) {
                    tracing::info!("a stdout line that does not parse (or is over the parse limit): ignored");
                }
            }
        }
        change
    }

    /// Handles one parsed Antigravity ACP JSON-RPC response or `session/update` notification under the state lock.
    /// Returns `true` when durable state changed.
    #[allow(clippy::too_many_lines)]
    fn on_acp_event(&self, st: &mut St, fx: &mut Vec<Fx>, gen_n: u32, gen_key: &str, ev: acp::AcpEvent) -> bool {
        use acp::{AcpEvent, BgAction};
        match ev {
            AcpEvent::Response { id, result } => {
                if let Some(w) = st.acp_waiters.remove(&id) {
                    let _ = w.send(result);
                    return false;
                }
                let (is_active, context_window, context_used, close_thought, close_seq) = {
                    let Some(g) = st.live.as_mut().filter(|g| g.n == gen_n) else {
                        return false;
                    };
                    g.acp.in_flight_prompts.retain(|p| *p != id);
                    let active =
                        g.acp.active_prompt == Some(id) || (g.acp.active_prompt.is_none() && st.turn.is_some());
                    if !active {
                        tracing::debug!(
                            gen = gen_n,
                            id,
                            active = ?g.acp.active_prompt,
                            remaining = g.acp.in_flight_prompts.len(),
                            "ignoring superseded ACP prompt response"
                        );
                        return false;
                    }
                    g.acp.active_prompt = None;
                    g.acp.open_tools.clear();
                    g.acp.activity_seq = g.acp.activity_seq.wrapping_add(1);
                    let close_thought = g.acp.in_thought.then_some(g.acp.thought_seq);
                    g.acp.in_thought = false;
                    let close = g.acp.in_text.then_some(g.acp.live_seq);
                    g.acp.in_text = false;
                    (true, g.acp.context_window, g.acp.context_used, close_thought, close)
                };
                if !is_active {
                    return false;
                }
                if let Some(turn) = st.turn.as_ref().map(|t| t.id) {
                    if let Some(tseq) = close_thought {
                        for frame in st.partial.agy_thought(tseq, String::new(), true) {
                            fx.push(Fx::Live(turn, frame));
                        }
                    }
                    if let Some(seq) = close_seq {
                        for frame in st.partial.agy_text(seq, String::new(), true) {
                            fx.push(Fx::Live(turn, frame));
                        }
                    }
                }
                // `agy acp` returns `session/prompt` only once every non-daemon background task has finished.
                let now = wire(wall(&self.cfg.clock));
                let remaining: Vec<(String, Option<String>)> = st
                    .tracker
                    .tasks()
                    .iter()
                    .map(|t| (t.task_id.clone(), t.tool_use_id.clone()))
                    .collect();
                for (i, (tid, tuid)) in remaining.into_iter().enumerate() {
                    fx.push(Fx::Task(TaskReportEvent {
                        id: format!("{gen_key}:done:{i}"),
                        task_id: tid,
                        tool_use_id: tuid,
                        event: TaskEvent::Notification,
                        status: WireTaskState::Completed,
                        description: None,
                        summary: None,
                        output_file: None,
                        at: now,
                    }));
                }
                st.tracker.clear();
                let r = acp::result_msg(&result, context_window, context_used);
                if st.turn.is_some() {
                    self.on_result(st, fx, &r);
                } else {
                    Self::hold_check(st, fx, "acp prompt finished");
                }
                true
            }
            AcpEvent::MessageChunk { text } => {
                let (close_thought, seq, arm_hold) = {
                    let Some(g) = st.live.as_mut().filter(|g| g.n == gen_n) else {
                        return false;
                    };
                    g.acp.activity_seq = g.acp.activity_seq.wrapping_add(1);
                    if text.is_empty() {
                        return false;
                    }
                    let close_thought = g.acp.in_thought.then_some(g.acp.thought_seq);
                    g.acp.in_thought = false;
                    if !g.acp.in_text {
                        g.acp.live_seq = g.acp.live_seq.wrapping_add(1);
                        g.acp.in_text = true;
                    }
                    let arm = (st.turn.is_some()
                        && st.turn.as_ref().is_some_and(|t| t.interrupt_sent.is_none())
                        && g.acp.open_tools.is_empty()
                        && !st.tracker.is_empty())
                    .then_some(g.acp.activity_seq);
                    (close_thought, g.acp.live_seq, arm)
                };
                if let Some(t) = st.turn.as_mut() {
                    let turn = t.id;
                    if let Some(tseq) = close_thought {
                        for frame in st.partial.agy_thought(tseq, String::new(), true) {
                            fx.push(Fx::Live(turn, frame));
                        }
                    }
                    if t.acp_reply_reset_on_next {
                        t.acp_reply_text.clear();
                        t.acp_reply_reset_on_next = false;
                    }
                    t.acp_reply_text.push_str(&text);
                    for frame in st.partial.agy_text(seq, text, false) {
                        fx.push(Fx::Live(turn, frame));
                    }
                }
                if let Some(act_seq) = arm_hold {
                    fx.push(Fx::AcpHoldCheck { gen_n, seq: act_seq });
                }
                false
            }
            AcpEvent::ThoughtChunk { text } => {
                let (close_text, tseq) = {
                    let Some(g) = st.live.as_mut().filter(|g| g.n == gen_n) else {
                        return false;
                    };
                    g.acp.activity_seq = g.acp.activity_seq.wrapping_add(1);
                    if text.is_empty() {
                        return false;
                    }
                    let close_text = g.acp.in_text.then_some(g.acp.live_seq);
                    g.acp.in_text = false;
                    if !g.acp.in_thought {
                        g.acp.thought_seq = g.acp.thought_seq.wrapping_add(1);
                        g.acp.in_thought = true;
                    }
                    (close_text, g.acp.thought_seq)
                };
                if let Some(turn) = st.turn.as_ref().map(|t| t.id) {
                    if let Some(lseq) = close_text {
                        for frame in st.partial.agy_text(lseq, String::new(), true) {
                            fx.push(Fx::Live(turn, frame));
                        }
                    }
                    for frame in st.partial.agy_thought(tseq, text, false) {
                        fx.push(Fx::Live(turn, frame));
                    }
                }
                false
            }
            AcpEvent::ToolCall {
                id,
                name,
                status,
                input,
                ..
            } => {
                let (close_thought, close_seq, tool_seq) = {
                    let Some(g) = st.live.as_mut().filter(|g| g.n == gen_n) else {
                        return false;
                    };
                    g.acp.activity_seq = g.acp.activity_seq.wrapping_add(1);
                    if !acp::is_terminal_status(&status) && !id.is_empty() {
                        g.acp.open_tools.insert(id.clone());
                    }
                    let close_thought = g.acp.in_thought.then_some(g.acp.thought_seq);
                    g.acp.in_thought = false;
                    let close = g.acp.in_text.then_some(g.acp.live_seq);
                    g.acp.in_text = false;
                    g.acp.live_seq = g.acp.live_seq.wrapping_add(1);
                    (close_thought, close, g.acp.live_seq)
                };
                if !id.is_empty() {
                    st.tracker.record_main_id(id.clone());
                    let tu = ToolUse {
                        id: id.clone(),
                        name: name.clone(),
                        input,
                    };
                    if harness::runs_send_file(&tu) && !st.open_sends.contains(&id) {
                        st.open_sends.push(id);
                    }
                }
                if let Some(t) = st.turn.as_mut() {
                    if !t.acp_reply_text.is_empty() {
                        t.acp_reply_reset_on_next = true;
                    }
                    let turn = t.id;
                    if let Some(tseq) = close_thought {
                        for frame in st.partial.agy_thought(tseq, String::new(), true) {
                            fx.push(Fx::Live(turn, frame));
                        }
                    }
                    if let Some(seq) = close_seq {
                        for frame in st.partial.agy_text(seq, String::new(), true) {
                            fx.push(Fx::Live(turn, frame));
                        }
                    }
                    if !name.is_empty()
                        && let Some(frame) = st.partial.agy_tool_start(tool_seq, name)
                    {
                        fx.push(Fx::Live(turn, frame));
                    }
                }
                false
            }
            AcpEvent::ToolCallUpdate {
                id,
                name,
                title,
                status,
                input,
                output_text,
            } => {
                let Some(g) = st.live.as_mut().filter(|g| g.n == gen_n) else {
                    return false;
                };
                g.acp.activity_seq = g.acp.activity_seq.wrapping_add(1);
                if !acp::is_terminal_status(&status) {
                    return false;
                }
                g.acp.open_tools.remove(&id);
                let act_seq = g.acp.activity_seq;
                let open_tools_empty = g.acp.open_tools.is_empty();
                st.open_sends.retain(|s| s != &id);
                let actions = acp::bg_task_events(&name, &id, &title, &status, &input, &output_text);
                let mut changed = false;
                if !actions.is_empty() {
                    let now = wall(&self.cfg.clock);
                    for (idx, act) in actions.into_iter().enumerate() {
                        match act {
                            BgAction::Task(m) => {
                                if let Some(tuid) = &m.tool_use_id {
                                    st.tracker.record_main_id(tuid.clone());
                                }
                                let c = st.tracker.on_task(&m, now);
                                if c != TaskChange::None {
                                    changed = true;
                                }
                                fx.push(Fx::Task(TaskReportEvent {
                                    id: format!("{gen_key}:bg:{idx}"),
                                    task_id: m.task_id.clone(),
                                    tool_use_id: m.tool_use_id.clone(),
                                    event: match m.kind {
                                        TaskKind::Started => TaskEvent::Started,
                                        TaskKind::Updated => TaskEvent::Updated,
                                        TaskKind::Notification => TaskEvent::Notification,
                                        TaskKind::Progress => TaskEvent::Progress,
                                    },
                                    status: task_state(&m),
                                    description: m.description.clone(),
                                    summary: m.summary.clone(),
                                    output_file: m.output_file.clone(),
                                    at: wire(now),
                                }));
                                if c == TaskChange::Removed {
                                    Self::hold_check(st, fx, "tasks done");
                                }
                            }
                            BgAction::ClearSubagents => {
                                let removed = st.tracker.remove_kind("subagent");
                                if !removed.is_empty() {
                                    changed = true;
                                    for (si, (tid, tuid)) in removed.into_iter().enumerate() {
                                        fx.push(Fx::Task(TaskReportEvent {
                                            id: format!("{gen_key}:sub:{si}"),
                                            task_id: tid,
                                            tool_use_id: tuid,
                                            event: TaskEvent::Updated,
                                            status: WireTaskState::Stopped,
                                            description: None,
                                            summary: None,
                                            output_file: None,
                                            at: wire(now),
                                        }));
                                    }
                                    Self::hold_check(st, fx, "subagents killed");
                                }
                            }
                        }
                    }
                }
                if st.turn.is_some()
                    && st.turn.as_ref().is_some_and(|t| t.interrupt_sent.is_none())
                    && open_tools_empty
                    && !st.tracker.is_empty()
                {
                    fx.push(Fx::AcpHoldCheck { gen_n, seq: act_seq });
                }
                changed
            }
            AcpEvent::Commands(cmds) => {
                if cmds.is_empty() {
                    return false;
                }
                if let Some(g) = st.live.as_mut().filter(|g| g.n == gen_n) {
                    if let Some(turn_id) = st.turn.as_ref().map(|t| t.id) {
                        // ACP emits available_commands_update asynchronously after session/load or session/new;
                        // if start_turn already sent its initial running report, push the commands immediately.
                        fx.push(Fx::Report(Item::state(
                            turn_id,
                            TurnStateReport {
                                commands: Some(cmds),
                                ..running_report(g.harness, &g.session_id)
                            },
                        )));
                    } else {
                        g.commands = Some(cmds);
                    }
                }
                false
            }
            AcpEvent::Usage { used, size } => {
                let arm = {
                    let Some(g) = st.live.as_mut().filter(|g| g.n == gen_n) else {
                        return false;
                    };
                    if size > 0 {
                        g.acp.context_window = Some(size);
                    }
                    if used > 0 {
                        g.acp.context_used = Some(used);
                    }
                    (st.turn.is_some()
                        && st.turn.as_ref().is_some_and(|t| t.interrupt_sent.is_none())
                        && g.acp.open_tools.is_empty()
                        && !st.tracker.is_empty())
                    .then_some(g.acp.activity_seq)
                };
                if let Some(seq) = arm {
                    fx.push(Fx::AcpHoldCheck { gen_n, seq });
                }
                false
            }
            AcpEvent::Other(kind) => {
                tracing::debug!(kind = %kind, "acp notification");
                false
            }
        }
    }

    /// Transitions an Antigravity ACP turn to `Held` if nothing arrived during [`ACP_HOLD_SETTLE`] while background
    /// tasks are running and no foreground tool is open.
    fn acp_hold_check(&self, gen_n: u32, seq: u64) {
        self.with(Change::State, |st, fx| {
            let (close_thought, close_seq) = {
                let Some(g) = st
                    .live
                    .as_mut()
                    .filter(|g| g.n == gen_n && g.harness == Harness::Antigravity)
                else {
                    return;
                };
                if g.acp.activity_seq != seq
                    || !g.acp.open_tools.is_empty()
                    || st.tracker.is_empty()
                    || st.turn.as_ref().is_none_or(|t| t.interrupt_sent.is_some())
                {
                    return;
                }
                let close_thought = g.acp.in_thought.then_some(g.acp.thought_seq);
                g.acp.in_thought = false;
                let close = g.acp.in_text.then_some(g.acp.live_seq);
                g.acp.in_text = false;
                (close_thought, close)
            };
            if let Some(turn) = st.turn.as_ref().map(|t| t.id) {
                if let Some(tseq) = close_thought {
                    for frame in st.partial.agy_thought(tseq, String::new(), true) {
                        fx.push(Fx::Live(turn, frame));
                    }
                }
                if let Some(live_seq) = close_seq {
                    for frame in st.partial.agy_text(live_seq, String::new(), true) {
                        fx.push(Fx::Live(turn, frame));
                    }
                }
            }
            self.end_turn_now(st, fx, Outcome::Completed, false, None);
        });
    }

    /// Fails an Antigravity ACP turn cleanly if zero activity arrived within [`ACP_PROMPT_STARTUP_GUARD`] of sending
    /// `session/prompt` (e.g. if `agy acp` blocked the prompt behind an uncancelled held prompt).
    fn acp_prompt_startup_guard(&self, gen_n: u32, turn_id: Uuid, seq: u64) {
        self.with(Change::State, |st, fx| {
            let sid = {
                let Some(g) = st
                    .live
                    .as_mut()
                    .filter(|g| g.n == gen_n && g.harness == Harness::Antigravity)
                else {
                    return;
                };
                if g.acp.activity_seq != seq
                    || !g.acp.open_tools.is_empty()
                    || !st
                        .turn
                        .as_ref()
                        .is_some_and(|t| t.id == turn_id && t.interrupt_sent.is_none())
                {
                    return;
                }
                g.acp.active_prompt = None;
                g.session_id.clone()
            };
            tracing::error!(
                gen = gen_n,
                turn = %turn_id,
                "Antigravity ACP prompt received no activity within startup guard; failing turn"
            );
            fx.push(Fx::Stdin(acp::session_cancel(&sid)));
            self.end_turn_now(
                st,
                fx,
                Outcome::Failed(error(
                    DataCode::RunExited,
                    "Antigravity did not respond to prompt (stalled before first event)",
                )),
                false,
                None,
            );
        });
    }

    fn on_result(&self, st: &mut St, fx: &mut Vec<Fx>, r: &ResultMsg) {
        let Some(turn) = st.turn.as_mut() else {
            st.pending_inputs = st.pending_inputs.saturating_sub(1);
            return;
        };
        if let Some(u) = r.usage {
            turn.usage = Some(u);
        }
        if turn.origin == TurnOrigin::Agent && st.queued.is_some() {
            // the agent turn's own result; the person's message is answered by the next one (7.5)
            let outcome = outcome_of_result(r, turn, st.release.as_ref());
            self.end_turn_now(st, fx, outcome, true, None);
            return;
        }
        st.pending_inputs = st.pending_inputs.saturating_sub(1);
        if st.pending_inputs == 0 {
            let outcome = outcome_of_result(r, turn, st.release.as_ref());
            self.end_turn_now(st, fx, outcome, true, None);
        }
    }

    fn on_exit(&self, gen_n: u32, exit: Option<&ExitRecord>) {
        self.with(Change::State, |st, fx| {
            let Some(g) = st.live.take_if(|g| g.n == gen_n) else {
                return;
            };
            let tail = stderr_tail(&g.stderr);
            tracing::info!(gen = gen_n, code = ?exit.and_then(|e| e.code), signal = ?exit.and_then(|e| e.signal), why = ?g.why, "claude exited");
            fx.push(Fx::Activity(ActivityEvent {
                kind: ActivityEventKind::GenerationExit,
                at: wall(&self.cfg.clock).into(),
                pid: u32::try_from(g.pid).ok(),
                comm: Some("claude".into()),
                rss: None,
                exit_code: exit.and_then(|e| e.code),
                signal: exit.and_then(|e| e.signal),
            }));
            for (_, w) in st.control_waiters.drain() {
                let _ = w.send(Err("Claude Code exited".into()));
            }
            for (_, w) in st.acp_waiters.drain() {
                let _ = w.send(Err(acp::AcpError {
                    code: -32000,
                    message: "Antigravity exited".into(),
                }));
            }
            // an exit nobody asked for, or one after a failed initialisation, counts towards the crash loop (7.9;
            // the limits table's "3 exits in 60 s")
            if matches!(g.why, None | Some(Why::Init)) {
                let t = self.cfg.clock.now();
                st.crashes.push_back(t);
                while st.crashes.front().is_some_and(|c| t.duration_since(*c) > CRASH_LOOP_WINDOW) {
                    st.crashes.pop_front();
                }
                if st.crashes.len() >= CRASH_LOOP_EXITS {
                    tracing::warn!("Claude Code exits in a loop: new turns refused for 5 min");
                    st.failing_until = Some(t + CRASH_LOOP_PAUSE);
                }
            }
            let code = exit.and_then(|e| e.code);
            while let Some(turn) = st.turn.clone() {
                let o = outcome_of_exit(g.why.as_ref(), &turn, st.release.as_ref(), exit, &tail);
                self.end_turn_now(st, fx, o, false, code);
            }
            st.tracker.clear();
            st.open_sends.clear();
            st.pending_inputs = 0;
            if st.run != RunKind::Idle {
                st.set_run(RunKind::Idle);
            }
        });
        // end reports still waiting for this generation's lines stop waiting: it writes nothing more
        self.reporter.generation_ended(gen_n);
    }

    // ---- the tick ----

    fn tick(&self) {
        self.with(Change::State, |st, fx| {
            let t = wall(&self.cfg.clock);
            let mono = self.cfg.clock.now();
            // interrupt grace
            if let (Some(turn), Some(g)) = (st.turn.as_ref(), st.live.as_mut())
                && let Some(sent) = turn.interrupt_mono
                && mono.duration_since(sent) > INTERRUPT_GRACE
                && g.why.is_none()
            {
                tracing::warn!(turn = %turn.id, "interrupt forced kill");
                g.why = Some(Why::Interrupt);
                fx.push(Fx::Terminate(g.pid));
            }
            // pseudo-tasks and the silence ceiling
            if st.tracker.expire(t) > 0 {
                Self::hold_check(st, fx, "tasks done");
            }
            if st.run == RunKind::Held
                && mono.duration_since(st.last_output_mono) > HOLD_SILENCE
                && !st.tracker.until_ahead(t)
            {
                // only the pseudo-tasks end on silence; Claude Code's background commands end by Claude Code
                let ended = st.tracker.on_silence();
                if !ended.is_empty() {
                    tracing::warn!(tasks = ?ended, reason = "silence ceiling", "pseudo-tasks ended");
                }
                if st.tracker.is_empty() {
                    tracing::warn!(reason = "silence ceiling", "hold ended");
                    st.set_run(RunKind::Idle);
                    fx.push(Fx::IdlePoint);
                }
            }
        });
    }

    // ---- generations ----

    async fn keeper_call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&keeper::Client) -> Result<T, keeper::KeeperError> + Send + 'static,
    ) -> Result<T, String> {
        let Some(ctx) = self.ctx() else {
            return Err("not attached".into());
        };
        let k = ctx.keeper.clone();
        tokio::task::spawn_blocking(move || f(&k))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())
    }

    /// The models, waiting for the route (a spawn is part of starting a turn).
    async fn models(&self) -> Result<Models, String> {
        let clock = &self.cfg.clock;
        let deadline = clock.now() + MODELS_WAIT;
        let mut delay = Duration::from_millis(500);
        loop {
            match self.model.models().await {
                Ok(m) => return Ok(m),
                Err(e) => {
                    if clock.now() + delay > deadline {
                        return Err(format!("the models route is unavailable: {e}"));
                    }
                    tracing::info!(error = %e, "models route unavailable: retried");
                    clock.sleep(delay).await;
                    delay = (delay * 2).min(Duration::from_secs(5));
                }
            }
        }
    }

    /// Waits until the preparation of `turn` must stop ([`St::cancelled`]).
    async fn until_cancelled(&self, turn: Option<Uuid>) {
        self.wait_until(None, |s| s.cancelled(turn)).await;
    }

    /// The live generation for `session`, spawned (and initialised) if there is none or it runs another session.
    /// Every wait in it (another spawn, the models route, the initialisation) ends as soon as `turn` is interrupted
    /// or killed or a release begins; a generation already started then goes on initialising by itself.
    async fn ensure_gen(&self, session: &Session, turn: Option<Uuid>) -> Result<u32, GenError> {
        let _lane = tokio::select! {
            biased;
            () = self.until_cancelled(turn) => return Err(GenError::Canceled),
            l = self.gen_lane.lock() => l,
        };
        let live = {
            let st = lock(&self.st);
            st.live.as_ref().map(|g| {
                (
                    g.n,
                    g.harness,
                    g.session_id.clone(),
                    g.requested_session_id.clone(),
                    g.initialized,
                )
            })
        };
        if let Some((n, h, sid, req_sid, init)) = live {
            // the same session id in another harness is another session (a conversation's first session in each
            // harness is named after the conversation); for a fresh Antigravity session, `session/new` returns its
            // own UUID so pre-spawn reuse matches `requested_session_id` too
            let same_session =
                sid == session.id() || (!session.resume && h == Harness::Antigravity && req_sid == session.id());
            if h == session.harness && same_session {
                if init {
                    let project_current = lock(&self.st).live.as_ref().is_some_and(|g| {
                        g.n == n && g.project_sig == managed::project_fingerprint(&self.cfg.project_dir)
                    });
                    if project_current && self.runs_the_turns_model(n, turn).await {
                        return Ok(n);
                    }
                    self.end_for_the_turns_model(n).await;
                } else {
                    // initialising (a spawn whose turn was stopped meanwhile, or the pre-spawn): wait for it
                    self.wait_until(Some(self.cfg.clock.now() + INIT_WAIT), |s| {
                        s.live.as_ref().is_none_or(|g| g.n != n || g.initialized) || s.cancelled(turn)
                    })
                    .await;
                    if lock(&self.st).cancelled(turn) {
                        return Err(GenError::Canceled);
                    }
                    if lock(&self.st).live.as_ref().is_some_and(|g| g.n == n && g.initialized) {
                        let project_current = lock(&self.st).live.as_ref().is_some_and(|g| {
                            g.n == n && g.project_sig == managed::project_fingerprint(&self.cfg.project_dir)
                        });
                        if project_current && self.runs_the_turns_model(n, turn).await {
                            return Ok(n);
                        }
                        self.end_for_the_turns_model(n).await;
                    } else {
                        // it never initialised: it ends before another starts on the same session
                        tracing::warn!(gen = n, "a generation that did not initialise is killed");
                        self.kill_gen(n, Why::Init).await;
                    }
                }
            } else {
                tracing::info!(live = %sid, harness = %h, wanted = %session.id(), wanted_harness = %session.harness, "another session: generation ended");
                self.end_generation(
                    Why::Graceful,
                    self.cfg.clock.now() + STDIN_CLOSE_GRACE + KILL_AFTER_TERM + Duration::from_secs(2),
                )
                .await;
            }
        }
        let counted = {
            let st = lock(&self.st);
            st.images.is_some() && st.images_session.as_deref() == Some(session.id())
        };
        if !counted {
            // the first generation on this session here (a conversation resumed on a new sandbox, or another
            // session): what its transcript already holds counts
            let n = if session.resume {
                self.transcript_images(session).await
            } else {
                0
            };
            self.with(Change::State, |st, _| {
                st.images = Some(n);
                st.images_session = Some(session.id().to_owned());
                st.compact_tried = None;
            });
        }
        if let Some(g) = lock(&self.st).live.as_ref() {
            // never two Claude Codes: one that would not end blocks the next
            return Err(GenError::Failed(format!(
                "the previous Claude Code (generation {}) would not end",
                g.n
            )));
        }
        if let Some(until) = lock(&self.st).failing_until
            && self.cfg.clock.now() < until
        {
            return Err(GenError::Failed("Claude Code would not start".into()));
        }
        self.spawn(session, turn).await
    }

    /// Whether generation `n` may take `turn`: a generation started before the turn's model was known (the pre-spawn
    /// at attach, 4.3 step 8, races the first `start_turn`, and [`Driver::prepare`] only ends a generation it finds
    /// already running) is on the models route's default. It runs the turn's model, or [`apply_model`] can switch it
    /// in place, or it is busy (a turn or background tasks: the change waits, as in `prepare`). A pre-spawn (`turn`
    /// `None`) takes any.
    async fn runs_the_turns_model(&self, n: u32, turn: Option<Uuid>) -> bool {
        if turn.is_none() {
            return true;
        }
        let (harness, current, picked) = {
            let st = lock(&self.st);
            let Some(g) = st.live.as_ref().filter(|g| g.n == n) else {
                return true;
            };
            if g.runs(st.model.as_deref()) || st.turn.is_some() || !st.tracker.is_empty() {
                return true;
            }
            (g.harness, g.model.clone(), st.model.clone())
        };
        match self.models().await {
            Ok(models) => in_place(&models, harness, &current, picked.as_deref()),
            // the models route is down: the spawn that would replace it needs it too
            Err(_) => true,
        }
    }

    /// Ends generation `n`, which runs another model than the turn's and cannot be switched in place.
    async fn end_for_the_turns_model(&self, n: u32) {
        tracing::info!(gen = n, "a generation on another model than the turn's: ended before the turn");
        self.end_generation(
            Why::Graceful,
            self.cfg.clock.now() + STDIN_CLOSE_GRACE + KILL_AFTER_TERM + Duration::from_secs(2),
        )
        .await;
    }

    /// Switches generation `n` to the conversation's model (`start_turn.model`; absent: the models route's default)
    /// when it runs another one: `set_model`, as `/model` in Claude Code's terminal, so the process, its session and
    /// its background tasks go on. Only where [`in_place`] says so; a generation it leaves alone was ended before
    /// the turn ([`Driver::prepare`]) or waits for a turn that finds it free.
    async fn apply_model(&self, n: u32, picked: Option<&str>) -> Result<(), String> {
        let (harness, current, sid, thinking) = {
            let st = lock(&self.st);
            match st.live.as_ref().filter(|g| g.n == n) {
                Some(g) if g.runs(picked) => return Ok(()),
                Some(g) => (g.harness, g.model.clone(), g.session_id.clone(), g.thinking.clone()),
                None => return Err("Claude Code exited before the prompt was written".into()),
            }
        };
        let models = self.models().await?;
        if !in_place(&models, harness, &current, picked) {
            return Ok(());
        }
        let wanted = picked.map_or_else(|| models.default.clone(), str::to_owned);
        if wanted != current {
            if harness == Harness::Antigravity {
                let effort = match thinking {
                    Thinking::Level(l) => l,
                    Thinking::Unknown => models
                        .models
                        .iter()
                        .find(|m| m.id == wanted)
                        .and_then(|m| m.reasoning.clone()),
                };
                let slug = launch::antigravity_model(&wanted, effort.as_deref());
                self.acp_call(n, |id| acp::session_set_model(id, &sid, &slug))
                    .await
                    .map_err(|e| e.message)?;
            } else {
                self.control_call(n, |id| control::set_model(id, &wanted)).await?;
            }
        }
        tracing::info!(gen = n, from = %current, model = %wanted, "generation switched to the conversation's model");
        self.with(Change::State, |st, _| {
            if let Some(g) = st.live.as_mut().filter(|g| g.n == n) {
                g.model = wanted;
                g.picked = picked.is_some();
            }
        });
        Ok(())
    }

    /// Switches generation `n` to the conversation's thinking level (`start_turn.thinking`; absent: the level the
    /// models route names for the generation's model, else Claude Code's own for it) when it is not on it already:
    /// thinking off for `none` (`set_max_thinking_tokens` 0), else on at Claude Code's effort level of that name
    /// (`apply_flag_settings` `effortLevel`). Claude Code sends both with every model call (`thinking` present or
    /// not, `output_config.effort`), and the gateway applies the level. Qwen Code gets every level, `none` included,
    /// as its effort (`set_effort`) and sends it with every model call (`reasoning.effort`). Antigravity switches
    /// effort in place via ACP `session/set_model`.
    async fn apply_thinking(&self, n: u32, thinking: Option<&str>) -> Result<(), String> {
        let (model, applied, gen_harness, sid) = {
            let st = lock(&self.st);
            match st.live.as_ref().filter(|g| g.n == n) {
                Some(g) => (g.model.clone(), g.thinking.clone(), g.harness, g.session_id.clone()),
                None => return Err("Claude Code exited before the prompt was written".into()),
            }
        };
        let level: Option<String> = if let Some(l) = thinking {
            Some(l.to_owned())
        } else {
            let models = self.models().await?;
            models
                .models
                .iter()
                .find(|m| m.id == model)
                .and_then(|m| m.reasoning.clone())
        };
        if applied == Thinking::Level(level.clone()) {
            return Ok(());
        }
        tracing::info!(gen = n, thinking = ?level, "generation switched to the conversation's thinking level");
        if gen_harness == Harness::Antigravity {
            if !launch::antigravity_uses_gateway(&model) {
                let slug = launch::antigravity_acp_model(&model, level.as_deref());
                self.acp_call(n, |id| acp::session_set_model(id, &sid, &slug))
                    .await
                    .map_err(|e| e.message)?;
            }
            self.with(Change::Progress, |st, _| {
                if let Some(g) = st.live.as_mut().filter(|g| g.n == n) {
                    g.thinking = Thinking::Level(level);
                }
            });
            return Ok(());
        }
        if gen_harness == Harness::Qwen {
            // Qwen Code has one control for it, its effort, and `none` is a level of it (thinking off); no level
            // leaves it where it is
            if let Some(l) = level.as_deref() {
                self.control_call(n, |id| control::qwen_set_effort(id, l)).await?;
            }
            self.with(Change::Progress, |st, _| {
                if let Some(g) = st.live.as_mut().filter(|g| g.n == n) {
                    g.thinking = Thinking::Level(level);
                }
            });
            return Ok(());
        }
        match level.as_deref() {
            Some("none") => {
                self.control_call(n, |id| control::set_max_thinking_tokens(id, Some(0)))
                    .await?;
            }
            Some(l) => {
                self.control_call(n, |id| control::set_max_thinking_tokens(id, None))
                    .await?;
                self.control_call(n, |id| control::set_effort(id, l)).await?;
            }
            // back from thinking off to no level named: on again (the effort stays the last one set)
            None if applied == Thinking::Level(Some("none".to_owned())) => {
                self.control_call(n, |id| control::set_max_thinking_tokens(id, None))
                    .await?;
            }
            None => {}
        }
        self.with(Change::Progress, |st, _| {
            if let Some(g) = st.live.as_mut().filter(|g| g.n == n) {
                g.thinking = Thinking::Level(level);
            }
        });
        Ok(())
    }

    /// One ACP JSON-RPC request to generation `n` and its response (at most [`ACP_INIT_WAIT`]).
    async fn acp_call(&self, n: u32, request: impl FnOnce(u64) -> Vec<u8>) -> Result<Value, acp::AcpError> {
        let (tx, rx) = oneshot::channel();
        let (id, writer) = {
            let mut st = lock(&self.st);
            let Some(g) = st.live.as_mut().filter(|g| g.n == n) else {
                return Err(acp::AcpError {
                    code: -32000,
                    message: "Antigravity exited".into(),
                });
            };
            let id = g.next_acp_id();
            let w = g.writer.clone();
            st.acp_waiters.insert(id, tx);
            (id, w)
        };
        let _ = writer.send(Write {
            msg_id: keeper::new_msg_id(),
            bytes: request(id),
            done: None,
        });
        match self.cfg.clock.timeout(ACP_INIT_WAIT, rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err(acp::AcpError {
                code: -32000,
                message: "Antigravity exited".into(),
            }),
            Err(_) => {
                lock(&self.st).acp_waiters.remove(&id);
                Err(acp::AcpError {
                    code: -32000,
                    message: format!(
                        "Antigravity did not answer an ACP request within {} s",
                        ACP_INIT_WAIT.as_secs()
                    ),
                })
            }
        }
    }

    /// One control request to generation `n` and its answer (at most [`INIT_WAIT`]).
    async fn control_call(&self, n: u32, request: impl FnOnce(&str) -> Vec<u8>) -> Result<(), String> {
        let id = format!("ctl-{}", Uuid::new_v4());
        let (tx, rx) = oneshot::channel();
        let writer = {
            let mut st = lock(&self.st);
            let Some(w) = st.live.as_ref().filter(|g| g.n == n).map(|g| g.writer.clone()) else {
                return Err("Claude Code exited".into());
            };
            st.control_waiters.insert(id.clone(), tx);
            w
        };
        let _ = writer.send(Write {
            msg_id: keeper::new_msg_id(),
            bytes: request(&id),
            done: None,
        });
        match self.cfg.clock.timeout(INIT_WAIT, rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err("Claude Code exited".into()),
            Err(_) => {
                lock(&self.st).control_waiters.remove(&id);
                Err("Claude Code did not answer a control request within 30 s".into())
            }
        }
    }

    /// The models a generation starts with: the route's, with the conversation's picked model (`start_turn.model`)
    /// as the default when there is one; and whether there is.
    fn on_picked_model(&self, mut models: Models) -> (Models, bool) {
        let picked = lock(&self.st).model.clone();
        if let Some(m) = &picked {
            models.default.clone_from(m);
        }
        (models, picked.is_some())
    }

    #[allow(clippy::too_many_lines)] // one generation's start, step by step
    async fn spawn(&self, session: &Session, turn: Option<Uuid>) -> Result<u32, GenError> {
        let Some(ctx) = self.ctx() else {
            return Err(GenError::Failed("not attached".into()));
        };
        let (models, picked) = tokio::select! {
            biased;
            () = self.until_cancelled(turn) => return Err(GenError::Canceled),
            m = self.models() => self.on_picked_model(m.map_err(GenError::Failed)?),
        };
        let descriptor = self
            .hermit
            .descriptor()
            .ok_or_else(|| GenError::Failed("no descriptor".into()))?;
        let mut models = models;
        if session.harness != Harness::Claude && models.harness_of(&models.default) != session.harness {
            // no model picked yet (a generation started ahead of the first turn): a model of this harness
            if let Some(m) = models.models.iter().find(|m| m.harness == session.harness) {
                models.default.clone_from(&m.id);
            }
        }
        let effort = if session.harness == Harness::Antigravity {
            lock(&self.st).thinking.clone().or_else(|| {
                models
                    .models
                    .iter()
                    .find(|m| m.id == models.default)
                    .and_then(|m| m.reasoning.clone())
            })
        } else {
            None
        };
        let requested_auth = lock(&self.st).auth_source;
        let mut env = launch::env_with_effort(session.harness, &ctx.boot, &descriptor.env, &models, effort.as_deref());
        let mut active_auth = magpie_api::AuthSource::Org;
        let mut personal_google_token: Option<String> = None;
        if requested_auth == magpie_api::AuthSource::Personal
            && let Some(provider) = magpie_api::accounts::OAuthProvider::for_harness(session.harness)
        {
            match self.reporter.calls().sandbox_oauth_token(provider.as_str()).await {
                Ok(tok) => {
                    env.push("AVIARY_AUTH_SOURCE=personal".to_owned());
                    env.push(format!("AVIARY_PERSONAL_OAUTH_TOKEN={}", tok.token));
                    env.push(format!("AVIARY_PERSONAL_OAUTH_EMAIL={}", tok.email));
                    if provider == magpie_api::accounts::OAuthProvider::Google {
                        personal_google_token = Some(tok.token);
                    }
                    active_auth = magpie_api::AuthSource::Personal;
                }
                Err(e) => {
                    tracing::warn!(
                        provider = provider.as_str(),
                        error = %e,
                        "personal oauth token unavailable; falling back to org auth"
                    );
                }
            }
        }
        let project_ctx = managed::project_context(&self.cfg.project_dir);
        let project_sig = managed::project_fingerprint(&self.cfg.project_dir);
        let workspace_ctx = managed::workspace_context(Path::new(&self.cfg.launch.cwd));
        if !descriptor.claude.personal_skills.is_empty() {
            let pskills = descriptor.claude.personal_skills.clone();
            let pdir = self.cfg.claude_dir.parent().map_or_else(
                || PathBuf::from(managed::PERSONAL_SKILLS_DIR),
                |h| h.join(".personal-skills"),
            );
            if let Err(e) = tokio::task::spawn_blocking(move || managed::write_personal_skills(&pdir, &pskills))
                .await
                .unwrap_or_else(|e| Err(std::io::Error::other(e)))
            {
                tracing::warn!(error = %e, "failed to write personal skills");
            }
        }
        let extra_context = managed::overridable_context(
            descriptor.claude.personal_claude_md.as_deref(),
            &descriptor.claude.personal_skills,
            project_ctx.as_deref(),
            workspace_ctx.as_deref(),
        );
        let instructions = if extra_context.is_empty() {
            descriptor.claude.managed_claude_md.clone()
        } else {
            format!("{}\n\n{extra_context}", descriptor.claude.managed_claude_md)
        };
        let start = Start {
            project_settings: descriptor.claude.project_settings,
            instructions,
            model: models.default.clone(),
            effort: effort.clone(),
            extra_context: extra_context.clone(),
        };
        if session.harness == Harness::Qwen {
            // its settings name the model it runs, so they are written at each start
            let (dir, claude, m) = (
                self.cfg.qwen_managed_dir.clone(),
                descriptor.claude.clone(),
                models.clone(),
            );
            tokio::task::spawn_blocking(move || managed::write_qwen(&dir, &claude, &m, &m.default))
                .await
                .map_err(|e| GenError::Failed(format!("Qwen Code's managed files: {e}")))?
                .map_err(|e| GenError::Failed(format!("Qwen Code's managed files: {e}")))?;
        } else if session.harness == Harness::Antigravity {
            let home = self
                .cfg
                .claude_dir
                .parent()
                .map_or_else(|| PathBuf::from(crate::boot::AGENT_HOME), std::path::Path::to_path_buf);
            let workspace = PathBuf::from(&self.cfg.launch.cwd);
            let (uid, gid) = (self.cfg.launch.uid, self.cfg.launch.gid);
            let claude = descriptor.claude.clone();
            let extra = if extra_context.is_empty() {
                format!(
                    "{}\n\n{}\n\n{}",
                    launch::QWEN_SEND_FILE,
                    launch::ASK_COMMAND,
                    launch::TURN_RELEASE_NOTE
                )
            } else {
                format!(
                    "{}\n\n{}\n\n{}\n\n{extra_context}",
                    launch::QWEN_SEND_FILE,
                    launch::ASK_COMMAND,
                    launch::TURN_RELEASE_NOTE
                )
            };
            let antigravity_token = personal_google_token.or_else(|| {
                aviary_core::env::try_required("ANTIGRAVITY_OAUTH_TOKEN")
                    .ok()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
            });
            let use_gemini_api =
                active_auth == magpie_api::AuthSource::Org && launch::antigravity_uses_gateway(&models.default);
            tokio::task::spawn_blocking(move || {
                managed::write_antigravity_with_provider(&home, &workspace, uid, gid, &claude, &extra, use_gemini_api)?;
                managed::write_antigravity_oauth_token(&home, uid, gid, antigravity_token.as_deref())
            })
            .await
            .map_err(|e| GenError::Failed(format!("Antigravity's managed files: {e}")))?
            .map_err(|e| GenError::Failed(format!("Antigravity's managed files: {e}")))?;
        }
        let n = {
            let mut st = lock(&self.st);
            if st.cancelled(turn) {
                // stopped, or a release or pause has begun: nothing new is started on this sandbox
                return Err(GenError::Canceled);
            }
            st.last_gen += 1;
            st.last_gen
        };
        let dir = self.cfg.gen_dir.join(n.to_string());
        std::fs::create_dir_all(&dir).map_err(|e| GenError::Failed(format!("generation directory: {e}")))?;
        let stdout = dir.join("stdout.ndjson");
        let stderr = dir.join("stderr.log");
        let spec = self.cfg.launch.spec(
            session,
            &start,
            env,
            stdout.to_string_lossy().into_owned(),
            stderr.to_string_lossy().into_owned(),
            ctx.cgroup.clone(),
        );
        let spawned = self
            .keeper_call(move |k| k.spawn_tracked(&spec))
            .await
            .map_err(GenError::Failed)?;
        tracing::info!(gen = n, pid = spawned.pid, harness = %session.harness, session = %session.id(), resume = session.resume, model = %models.default, "generation started");
        let (tx, rx) = mpsc::unbounded_channel();
        let (init_tx, init_rx) = oneshot::channel();
        let init_id = format!("init-{n}");
        self.with(Change::State, |st, _| {
            st.live = Some(Gen {
                n,
                pid: spawned.pid,
                since: spawned.since,
                stdout: stdout.clone(),
                stderr: stderr.clone(),
                offset: 0,
                harness: session.harness,
                session_id: session.id().to_owned(),
                requested_session_id: session.id().to_owned(),
                initialized: false,
                started_at: wall(&self.cfg.clock),
                why: None,
                writer: tx.clone(),
                // what the managed files hold now (written at attach and at each start's step 1)
                etag: st.etag.clone(),
                model: models.default.clone(),
                auth_source: active_auth,
                picked,
                thinking: Thinking::Unknown,
                commands: None,
                project_sig,
                acp: AcpState {
                    next_id: 1,
                    ..AcpState::default()
                },
            });
            if session.harness != Harness::Antigravity {
                st.control_waiters.insert(init_id.clone(), init_tx);
            }
        });
        ctx.persisted.flush().await;
        self.start_gen_tasks(n, spawned.pid, spawned.since, stdout, stderr, 0, rx);
        if session.harness == Harness::Antigravity {
            let me = self.arc();
            let sess = session.clone();
            let cwd = self.cfg.launch.cwd.clone();
            let model_id = models.default.clone();
            self.go(async move {
                let verdict = me.acp_init(n, &sess, &cwd, &model_id, effort).await;
                if let Err(why) = &verdict {
                    tracing::warn!(gen = n, why = %why, "antigravity ACP not initialised");
                    me.kill_gen(n, Why::Init).await;
                }
                me.with(Change::State, |st, _| {
                    if verdict.is_ok()
                        && let Some(g) = st.live.as_mut().filter(|g| g.n == n)
                    {
                        g.initialized = true;
                    }
                    st.init_verdict = Some((n, verdict));
                });
            });
            self.wait_until(None, |s| {
                s.init_verdict.as_ref().is_some_and(|(v, _)| *v == n) || s.cancelled(turn)
            })
            .await;
            let st = lock(&self.st);
            return match &st.init_verdict {
                Some((v, Ok(()))) if *v == n => Ok(n),
                Some((v, Err(e))) if *v == n => Err(GenError::Failed(e.clone())),
                _ => Err(GenError::Canceled),
            };
        }
        let _ = tx.send(Write {
            msg_id: keeper::new_msg_id(),
            bytes: control::initialize(&init_id),
            done: None,
        });
        // the initialisation is seen through by its own task, so a turn stopped meanwhile does not wait for it
        let me = self.arc();
        self.go(async move {
            let verdict = match me.cfg.clock.timeout(INIT_WAIT, init_rx).await {
                Ok(Ok(Ok(()))) => Ok(()),
                Ok(Ok(Err(e))) => Err(format!("Claude Code refused to initialise: {e}")),
                Ok(Err(_)) => Err("Claude Code exited before it initialised".into()),
                Err(_) => Err("Claude Code did not initialise within 30 s".into()),
            };
            if let Err(why) = &verdict {
                tracing::warn!(gen = n, why = %why, "claude not initialised");
                me.kill_gen(n, Why::Init).await;
            }
            me.with(Change::State, |st, _| {
                if verdict.is_ok()
                    && let Some(g) = st.live.as_mut().filter(|g| g.n == n)
                {
                    g.initialized = true;
                }
                st.init_verdict = Some((n, verdict));
            });
        });
        self.wait_until(None, |s| {
            s.init_verdict.as_ref().is_some_and(|(v, _)| *v == n) || s.cancelled(turn)
        })
        .await;
        let st = lock(&self.st);
        match &st.init_verdict {
            Some((v, Ok(()))) if *v == n => Ok(n),
            Some((v, Err(e))) if *v == n => Err(GenError::Failed(e.clone())),
            _ => Err(GenError::Canceled),
        }
    }

    /// Runs the Antigravity ACP handshake (`initialize` → `session/load` or `session/new` → `session/set_model`).
    async fn acp_init(
        &self,
        n: u32,
        session: &Session,
        cwd: &str,
        model_id: &str,
        effort: Option<String>,
    ) -> Result<(), String> {
        self.acp_call(n, acp::initialize)
            .await
            .map_err(|e| format!("Antigravity initialize failed: {}", e.message))?;
        let sid = if session.resume && !session.id().is_empty() {
            self.with(Change::Progress, |st, _| {
                if let Some(g) = st.live.as_mut().filter(|g| g.n == n) {
                    g.acp.loading = true;
                }
            });
            let loaded = self.acp_call(n, |id| acp::session_load(id, session.id(), cwd)).await;
            self.with(Change::Progress, |st, _| {
                if let Some(g) = st.live.as_mut().filter(|g| g.n == n) {
                    g.acp.loading = false;
                }
            });
            match loaded {
                Ok(_) => session.id().to_owned(),
                Err(e) => {
                    tracing::warn!(
                        gen = n,
                        session = %session.id(),
                        code = e.code,
                        error = %e.message,
                        "Antigravity session/load failed: creating a new session"
                    );
                    let created = self
                        .acp_call(n, |id| acp::session_new(id, cwd))
                        .await
                        .map_err(|e| format!("Antigravity session/new failed: {}", e.message))?;
                    created
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| "Antigravity session/new returned no sessionId".to_owned())?
                        .to_owned()
                }
            }
        } else {
            let created = self
                .acp_call(n, |id| acp::session_new(id, cwd))
                .await
                .map_err(|e| format!("Antigravity session/new failed: {}", e.message))?;
            created
                .get("sessionId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Antigravity session/new returned no sessionId".to_owned())?
                .to_owned()
        };
        self.with(Change::State, |st, fx| {
            if let Some(g) = st.live.as_mut().filter(|g| g.n == n) {
                g.session_id.clone_from(&sid);
                fx.push(Fx::MainTranscript(harness::main_transcript(Harness::Antigravity, &sid)));
            }
        });
        if !model_id.is_empty() {
            let slug = launch::antigravity_acp_model(model_id, effort.as_deref());
            self.acp_call(n, |id| acp::session_set_model(id, &sid, &slug))
                .await
                .map_err(|e| format!("Antigravity session/set_model({slug}) failed: {}", e.message))?;
            self.with(Change::Progress, |st, _| {
                if let Some(g) = st.live.as_mut().filter(|g| g.n == n) {
                    g.thinking = Thinking::Level(effort);
                }
            });
        }
        Ok(())
    }

    fn stopped_message(st: &St) -> String {
        st.release
            .as_ref()
            .map_or_else(|| "the sandbox is pausing".into(), |r| format!("released: {r}"))
    }

    /// The generation's tail, exit watch, stderr copy and stdin writer.
    #[allow(clippy::too_many_arguments)]
    fn start_gen_tasks(
        &self,
        n: u32,
        pid: i32,
        since: u64,
        stdout: PathBuf,
        stderr: PathBuf,
        offset: u64,
        mut rx: mpsc::UnboundedReceiver<Write>,
    ) {
        let Some(ctx) = self.ctx() else { return };
        // the writer: one message at a time, in order
        let k = ctx.keeper.clone();
        #[cfg(test)]
        let (me, exits) = (self.arc(), ctx.exits.clone());
        self.go(async move {
            while let Some(w) = rx.recv().await {
                #[cfg(test)]
                if w.done.is_some() && me.race_kill_with_prompt.load(std::sync::atomic::Ordering::SeqCst) {
                    me.hold_prompt_until_killed(n, exits.wait(pid, since)).await;
                }
                let k = k.clone();
                let r =
                    tokio::task::spawn_blocking(move || k.stdin(pid, w.msg_id, &w.bytes).map_err(|e| e.to_string()))
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r);
                if let Err(e) = &r {
                    tracing::debug!(gen = n, error = %e, "stdin write failed");
                }
                #[cfg(test)]
                if w.done.is_some() && me.hold_stdin_ack.load(std::sync::atomic::Ordering::SeqCst) {
                    let answered =
                        tokio::time::timeout(Duration::from_secs(30), me.wait_until(None, |s| s.turn.is_none())).await;
                    assert!(answered.is_ok(), "Claude Code's answer did not end the turn");
                }
                if let Some(d) = w.done {
                    let _ = d.send(r);
                }
            }
        });
        let me = self.arc();
        let exits = ctx.exits.clone();
        self.go(async move {
            let mut tail = Tail::new(stdout.clone(), offset);
            let mut err_tail = StderrCopy::new(stderr, n);
            let mut notify = crate::cc::stream::Watch::new(&stdout);
            let exit = exits.wait(pid, since);
            tokio::pin!(exit);
            loop {
                let exited = tokio::select! {
                    e = &mut exit => Some(e),
                    () = notify.wait() => None,
                };
                match tail.read().await {
                    Ok(lines) => {
                        for l in lines {
                            me.on_line(n, l);
                        }
                    }
                    Err(e) => tracing::warn!(gen = n, error = %e, "stdout read failed"),
                }
                err_tail.copy().await;
                if let Some(e) = exited {
                    #[cfg(test)]
                    if me.race_kill_with_prompt.load(std::sync::atomic::Ordering::SeqCst) {
                        // the failed prompt write is handled first
                        let handled =
                            tokio::time::timeout(Duration::from_secs(30), me.race_prompt_handled.notified()).await;
                        assert!(handled.is_ok(), "the failed prompt write was never handled");
                    }
                    let rec = (e.name != keeper::watch::LOST).then_some(e);
                    me.on_exit(n, rec.as_ref());
                    return;
                }
            }
        });
    }

    /// Tests ([`Driver::race_kill_with_prompt`]): the prompt for generation `n` waits until a kill of `n` is
    /// recorded and the keeper has the process's exit (`exited`), so the write fails before the exit is handled.
    #[cfg(test)]
    async fn hold_prompt_until_killed(&self, n: u32, exited: impl std::future::Future<Output = keeper::ExitRecord>) {
        let guard = Instant::now() + Duration::from_secs(30);
        let killed = tokio::time::timeout_at(
            guard,
            self.wait_until(None, |s| s.live.as_ref().is_some_and(|g| g.n == n && g.why.is_some())),
        )
        .await;
        assert!(killed.is_ok(), "no kill of generation {n}");
        assert!(
            tokio::time::timeout_at(guard, exited).await.is_ok(),
            "generation {n} never exited"
        );
    }

    /// SIGKILLs generation `n`'s group at once and waits (at most 5 s) for its exit to be handled.
    async fn kill_gen(&self, n: u32, why: Why) {
        let pid = self.with(Change::State, |st, _| {
            st.live.as_mut().filter(|g| g.n == n).map(|g| {
                g.why.get_or_insert(why);
                g.pid
            })
        });
        let Some(pid) = pid else { return };
        let _ = self
            .keeper_call(move |k| {
                let _ = k.signal(-pid, libc::SIGKILL);
                k.signal(pid, libc::SIGKILL)
            })
            .await;
        self.wait_until(Some(self.cfg.clock.now() + Duration::from_secs(5)), |s| {
            s.live.as_ref().is_none_or(|g| g.n != n)
        })
        .await;
    }

    /// Ends the generation gracefully: close stdin, 5 s, SIGTERM its group, 3 s, SIGKILL; by `deadline`.
    async fn end_generation(&self, why: Why, deadline: Instant) {
        let g = self.with(Change::State, |st, _| {
            st.live.as_mut().map(|g| {
                g.why.get_or_insert(why);
                (g.n, g.pid)
            })
        });
        let Some((n, pid)) = g else { return };
        let gone = move |s: &St| s.live.as_ref().is_none_or(|g| g.n != n);
        let _ = self.keeper_call(move |k| k.close_stdin(pid)).await;
        let first =
            (self.cfg.clock.now() + STDIN_CLOSE_GRACE).min(deadline.checked_sub(KILL_AFTER_TERM).unwrap_or(deadline));
        if self.wait_until(Some(first), gone).await {
            return;
        }
        let _ = self.keeper_call(move |k| k.signal(-pid, libc::SIGTERM)).await;
        let second = (self.cfg.clock.now() + KILL_AFTER_TERM).min(deadline);
        if self.wait_until(Some(second), gone).await {
            return;
        }
        let _ = self
            .keeper_call(move |k| {
                let _ = k.signal(-pid, libc::SIGKILL);
                k.signal(pid, libc::SIGKILL)
            })
            .await;
        self.wait_until(Some(self.cfg.clock.now() + Duration::from_secs(2)), gone)
            .await;
    }

    /// At an idle point: old generation files go; a changed configuration or an oversized stdout ends the
    /// generation so the next turn resumes with the new instructions (6.4, 4.5).
    async fn idle_point(&self) {
        self.idle_point_work().await;
        #[cfg(test)]
        {
            // the turns ended by then: those whose end is on its way and the last one magpie has
            let after = {
                let st = lock(&self.st);
                let mut ended: Vec<String> = st.ending.iter().map(|e| e.id.to_string()).collect();
                ended.extend(st.last_turn.as_ref().map(|l| l.id.clone()));
                ended
            };
            lock(&self.idle_points).push(after);
        }
    }

    async fn idle_point_work(&self) {
        // a start_turn in progress owns the generation (its step 1 applies a configuration change itself)
        let Ok(_lane) = self.turn_lane.try_lock() else {
            // the start_turn is still finishing its delivery while its turn has already ended (a quick answer): the
            // compaction check waits for it, the rest is that start_turn's
            let _lane = self.turn_lane.lock().await;
            self.compact_if_due();
            return;
        };
        let (cur, end) = {
            let st = lock(&self.st);
            let idle = st.run == RunKind::Idle && st.turn.is_none() && st.tracker.is_empty() && st.starting.is_none();
            let cur = st.live.as_ref().map_or(st.last_gen, |g| g.n);
            let end = st
                .live
                .as_ref()
                .filter(|g| {
                    idle && (g.etag != st.etag || std::fs::metadata(&g.stdout).map_or(0, |m| m.len()) > STDOUT_ROTATE)
                })
                .map(|g| g.n);
            (cur, end)
        };
        if let Ok(rd) = std::fs::read_dir(&self.cfg.gen_dir) {
            for e in rd.flatten() {
                if let Some(n) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok())
                    && n < cur
                {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
        if let Some(n) = end {
            tracing::info!("configuration changed or stdout rotated: generation ended at an idle point");
            let _gen = self.gen_lane.lock().await;
            if lock(&self.st).live.as_ref().is_some_and(|g| g.n == n) {
                self.end_generation(
                    Why::Graceful,
                    self.cfg.clock.now() + STDIN_CLOSE_GRACE + KILL_AFTER_TERM + Duration::from_secs(2),
                )
                .await;
            }
            return;
        }
        self.compact_if_due();
    }

    /// At an idle point, with the descriptor's `claude.compactAtImages` reached: Claude Code is told to compact
    /// (`/compact`), as a turn of origin agent that ends at the compaction's own `result`. Every model call sends all
    /// the conversation's images again, and model hosts slow down or refuse past a few dozen; the compaction replaces
    /// the conversation so far, its images included, by a summary. A person's `start_turn` meanwhile is written
    /// behind it and answered after it, as during any agent turn (7.5).
    fn compact_if_due(&self) {
        let boot = self.ctx().map(|c| c.boot_id.clone()).unwrap_or_default();
        self.with(Change::State, |st, fx| {
            let (Some(at), Some(images)) = (st.compact_at, st.images) else {
                return;
            };
            let idle = st.run == RunKind::Idle
                && st.turn.is_none()
                && st.queued.is_none()
                && st.starting.is_none()
                && st.tracker.is_empty()
                && st.pending_inputs == 0
                && !st.quiesced
                && st.release.is_none();
            if !idle || images < at || st.compact_tried.is_some_and(|t| images <= t) {
                return;
            }
            let Some(g) = st.live.as_mut().filter(|g| g.initialized) else {
                return;
            };
            tracing::info!(images, at, "the conversation holds too many images: compacting");
            let id = agent_turn_id(&boot, g.n, g.offset, g.started_at);
            let command = harness::compact_command(g.harness);
            let line = if g.harness == Harness::Antigravity {
                let pid = g.next_acp_id();
                g.acp.active_prompt = Some(pid);
                g.acp.activity_seq = g.acp.activity_seq.wrapping_add(1);
                acp::session_prompt(pid, &g.session_id, command, &[])
            } else {
                prompt::user_line(&Value::String(command.to_owned()), &rfc3339(wall(&self.cfg.clock)))
            };
            st.compact_tried = Some(images);
            // as a wake-up's turn, it is no pending input: it ends at its own `result`, and a person's message written
            // meanwhile is answered by the next one
            Self::open_agent_turn(st, fx, id);
            fx.push(Fx::Stdin(line));
        });
    }

    /// The image blocks of the main transcript since its last compaction: what a resumed Claude Code sends with
    /// every model call. A transcript that cannot be read counts as none.
    async fn transcript_images(&self, session: &Session) -> u32 {
        if session.harness != Harness::Claude {
            // Qwen Code's transcript keeps media in its own record shape; nothing is counted for it yet, so a Qwen
            // Code conversation is compacted only by Qwen Code itself (at its token limit)
            return 0;
        }
        let path = self
            .cfg
            .claude_dir
            .join(format!("projects/-workspace/{}.jsonl", session.id()));
        let counted = tokio::time::timeout(
            Duration::from_secs(30),
            tokio::task::spawn_blocking(move || count_images(&path)),
        )
        .await;
        match counted {
            Ok(Ok(Ok(n))) => n,
            Ok(Ok(Err(e))) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(error = %e, "the transcript's images were not counted");
                }
                0
            }
            _ => {
                tracing::warn!("the transcript's images were not counted in 30 s");
                0
            }
        }
    }

    /// Writes the managed files from the descriptor if its `etag` differs from what they hold.
    fn apply_descriptor(&self, d: &hermit_api::sandbox_surface::SandboxSelf) {
        lock(&self.st).compact_at = d.claude.compact_at_images;
        let differs = lock(&self.st).etag != d.etag;
        if differs {
            match managed::write(&self.cfg.managed_dir, &d.claude) {
                Ok(()) => {
                    self.with(Change::State, |st, _| st.etag.clone_from(&d.etag));
                }
                Err(e) => tracing::error!(error = %e, "managed files not written"),
            }
        }
    }

    // ---- commands ----

    async fn poll_loop(self: Arc<Self>) {
        let mut after = {
            let st = lock(&self.st);
            let low = st
                .delivered
                .iter()
                .find(|(_, d)| d.state != "acked")
                .map(|(k, _)| k.saturating_sub(1));
            low.map_or(st.cmd_after, |l| l.min(st.cmd_after))
        };
        loop {
            let q = CommandsQuery {
                after,
                wait_ms: Some(u64::from(COMMAND_WAIT_MS)),
            };
            let r = tokio::time::timeout(COMMAND_REQUEST_TIMEOUT, self.reporter.calls().commands(&q)).await;
            match r {
                Ok(Ok(resp)) => {
                    for c in resp.commands {
                        after = after.max(c.cmd_seq);
                        self.dispatch(c);
                    }
                }
                Ok(Err(e)) => {
                    tracing::debug!(error = %e, "command poll failed");
                    self.cfg.clock.sleep(POLL_RETRY).await;
                }
                Err(_) => {}
            }
        }
    }

    fn start_poll(&self) {
        let mut p = lock(&self.poll);
        if p.as_ref().is_some_and(|h| !h.is_finished()) {
            return;
        }
        let h = tokio::spawn(self.arc().poll_loop());
        self.track(h.abort_handle());
        *p = Some(h);
    }

    fn stop_poll(&self) {
        if let Some(h) = lock(&self.poll).take() {
            h.abort();
        }
    }

    fn ack(&self, seq: u64, result: AckResult) {
        self.ack_in(None, seq, result);
    }

    /// Acks `seq` in `lane` (a command about a turn: after that turn's reports).
    fn ack_in(&self, lane: Option<Uuid>, seq: u64, result: AckResult) {
        let me = self.me.clone();
        self.reporter.push_in(
            lane,
            Item::Ack {
                seq,
                result,
                by: Some(self.process()),
                done: Some(Box::new(move |ok| {
                    if let Some(d) = me.upgrade() {
                        lock(&d.inflight).remove(&seq);
                        if ok {
                            d.with(Change::State, |st, _| {
                                st.delivered.insert(
                                    seq,
                                    Delivered {
                                        state: "acked".into(),
                                        ..Delivered::default()
                                    },
                                );
                                prune(&mut st.delivered);
                            });
                        }
                    }
                })),
            },
        );
    }

    fn dispatch(&self, c: Command) {
        let seq = c.cmd_seq;
        let state = lock(&self.st).delivered.get(&seq).map(|d| d.state.clone());
        if state.as_deref() == Some("acked") {
            if lock(&self.inflight).insert(seq) {
                self.ack(seq, AckResult::default());
            }
            return;
        }
        if !lock(&self.inflight).insert(seq) {
            return;
        }
        self.with(Change::State, |st, _| {
            st.cmd_after = st.cmd_after.max(seq);
            st.delivered.entry(seq).or_insert_with(|| Delivered {
                state: "received".into(),
                ..Delivered::default()
            });
        });
        let me = self.arc();
        self.go(async move {
            if let Some(ctx) = me.ctx() {
                ctx.persisted.flush().await;
            }
            me.execute(c).await;
        });
    }

    async fn execute(&self, c: Command) {
        let seq = c.cmd_seq;
        match c.body {
            CommandBody::StartTurn(s) => {
                let Some(turn) = c.turn_id else {
                    self.ack(seq, err_ack("start_turn without a turnId"));
                    return;
                };
                self.start_turn(seq, turn, s).await;
            }
            CommandBody::Interrupt(_) => self.interrupt(seq, c.turn_id).await,
            CommandBody::Kill(k) => self.kill(seq, c.turn_id, k.reason).await,
            // a question is the `ask` command's, answered through magpie: no sandbox holds one (magpie sends this only
            // to a sandbox of the previous protocol)
            CommandBody::AnswerAsk(_) => self.ack(seq, err_ack("no_such_ask")),
            CommandBody::Title(t) => {
                let system = self
                    .hermit
                    .descriptor()
                    .map(|d| d.title.system.clone())
                    .unwrap_or_default();
                let r = self.model.title(&system, &t).await;
                self.ack(seq, r);
            }
            CommandBody::StopTasks(_) => {
                let n = self
                    .stop_tasks(self.cfg.clock.now() + CANCEL_HOLD_WAIT, "stopped")
                    .await;
                self.ack(
                    seq,
                    AckResult {
                        stopped: Some(n),
                        ..AckResult::default()
                    },
                );
            }
            CommandBody::StopTask(t) => {
                // one task (the app's activity panel): Claude Code is told to stop it; its end comes as the task's
                // own events. Nothing to tell when no Claude Code/Qwen Code runs (Antigravity ACP has no stop_task RPC).
                let told = self.with(Change::State, |st, fx| {
                    let can_stop = st.live.as_ref().is_some_and(|g| g.harness != Harness::Antigravity);
                    if can_stop {
                        fx.push(Fx::Stdin(control::stop_task(
                            &format!("stop-{}", Uuid::new_v4()),
                            &t.task_id,
                        )));
                    }
                    can_stop
                });
                tracing::info!(task = %t.task_id, told, "stop_task");
                self.ack(
                    seq,
                    AckResult {
                        stopped: Some(u32::from(told)),
                        ..AckResult::default()
                    },
                );
            }
            CommandBody::SendMessage(m) => {
                self.send_message(seq, c.turn_id, Value::String(m.text)).await;
            }
            CommandBody::SendAttached(m) => self.send_attached(seq, c.turn_id, &m).await,
            CommandBody::Unknown => self.ack(seq, err_ack("unsupported")),
        }
    }

    /// Stops every task (7.7): `stop_task` for each event task, waits for their notifications by `deadline`, drops
    /// the pseudo-tasks; the run leaves the hold. How many were stopped.
    async fn stop_tasks(&self, deadline: Instant, reason: &str) -> u32 {
        let (ids, n) = {
            let st = lock(&self.st);
            (
                st.tracker.event_ids(),
                u32::try_from(st.tracker.len()).unwrap_or(u32::MAX),
            )
        };
        self.with(Change::State, |_, fx| {
            for id in &ids {
                fx.push(Fx::Stdin(control::stop_task(&format!("stop-{}", Uuid::new_v4()), id)));
            }
        });
        self.wait_until(Some(deadline), |s| !s.tracker.has_event_tasks()).await;
        self.with(Change::State, |st, fx| {
            st.tracker.clear();
            if st.run == RunKind::Held && st.turn.is_none() {
                tracing::info!(reason, "hold ended");
                st.set_run(RunKind::Idle);
                fx.push(Fx::IdlePoint);
            }
        });
        n
    }

    /// Where a `start_turn`'s message is kept between its `written` record and its delivery: a replay after a
    /// restart sends these bytes again (10.2) rather than building them anew.
    fn message_path(&self, n: u32, seq: u64) -> PathBuf {
        self.cfg.gen_dir.join(n.to_string()).join(format!("stdin-{seq}.ndjson"))
    }

    /// Keeps the message before its `written` record exists: a turn whose message cannot be kept is not started,
    /// so a replay always finds the bytes it must send again.
    async fn save_message(&self, n: u32, seq: u64, line: &[u8]) -> Result<(), String> {
        let path = self.message_path(n, seq);
        let bytes = line.to_vec();
        tokio::task::spawn_blocking(move || {
            let tmp = path.with_extension("tmp");
            let r = std::fs::write(&tmp, &bytes).and_then(|()| std::fs::rename(&tmp, &path));
            if r.is_err() {
                // a part-written file is not left until its generation directory is pruned
                let _ = std::fs::remove_file(&tmp);
            }
            r
        })
        .await
        .map_err(std::io::Error::other)
        .and_then(|r| r)
        .map_err(|e| format!("the message could not be kept for a replay: {e}"))
    }

    /// Removes the kept message once `run.json` no longer needs it: the state that makes a replay unnecessary
    /// (`running`, `failed`, or the turn's end) is on disk first, so a restart in between still finds the bytes.
    /// The wait is bounded: a `run.json` that cannot be written keeps the file (its generation directory is pruned
    /// at a later idle point) and the command is still acked, so the turn lane is never held for ever.
    async fn drop_message(&self, n: u32, seq: u64) {
        if let Some(ctx) = self.ctx()
            && tokio::time::timeout(MESSAGE_DROP_FLUSH_MAX, ctx.persisted.flush())
                .await
                .is_err()
        {
            tracing::warn!(seq, "run.json not written in time: the kept message stays");
            return;
        }
        let _ = tokio::fs::remove_file(self.message_path(n, seq)).await;
    }

    /// Records that `seq`'s message was never handed over (its end is reported): a replay before magpie answers
    /// the ack sends the same negative ack again rather than taking the message as answered.
    fn mark_failed(&self, seq: u64, err: Option<&str>) {
        self.with(Change::State, |st, _| {
            st.delivered.insert(
                seq,
                Delivered {
                    state: "failed".into(),
                    error: err.map(str::to_owned),
                    ..st.delivered.get(&seq).cloned().unwrap_or_default()
                },
            );
        });
    }

    /// Ends the preparation of `turn_id` that was interrupted, killed, or overtaken by a release or pause: nothing
    /// was written, and its end is reported (`canceled`, or `failed` `sandbox.lost`).
    fn stop_preparing(st: &mut St, fx: &mut Vec<Fx>, turn_id: Uuid) {
        st.starting = None;
        if st.cancel_starting == Some(turn_id) {
            st.cancel_starting = None;
        }
        let report = if st.release.is_some() || st.quiesced {
            end_report(
                ReportedState::Failed,
                Some(error(DataCode::SandboxLost, Self::stopped_message(st))),
            )
        } else {
            end_report(ReportedState::Canceled, None)
        };
        tracing::info!(turn = %turn_id, "turn stopped before its message was written");
        fx.push(Fx::Report(Item::state(turn_id, report)));
    }

    /// Whether the live Antigravity gateway generation's thinking level differs from what this turn wants.
    async fn antigravity_gateway_thinking_changed(
        &self,
        model: &str,
        current: &Thinking,
        picked_thinking: Option<&str>,
    ) -> Result<bool, String> {
        let models = self.models().await?;
        let wanted = picked_thinking.map(str::to_owned).or_else(|| {
            models
                .models
                .iter()
                .find(|m| m.id == model)
                .and_then(|m| m.reasoning.clone())
        });
        Ok(*current != Thinking::Level(wanted))
    }

    /// Steps 1 to 3 of 10.2 for a new turn: the descriptor, the hold, the uploads; the message.
    #[allow(clippy::too_many_lines)]
    async fn prepare(&self, s: &StartTurn, replay: bool) -> Result<PreparedPrompt, String> {
        // 1: the descriptor (a change is applied at the next idle point) and the conversation's picked model; 2: a
        // hold is superseded (an agent turn just takes the message, 7.5). A replay's turn already runs: none applies.
        if !replay {
            match self.hermit.refresh().await {
                Ok(d) => self.apply_descriptor(&d),
                Err(e) => tracing::info!(error = %e, "descriptor not re-read"),
            }
            // Only stop background tasks on Held StartTurn when the live generation must be replaced (stale managed
            // files or an incompatible model/harness switch). Ordinary follow-up turns preserve background jobs.
            let supersede = {
                let st = lock(&self.st);
                st.run == RunKind::Held
                    && st.live.as_ref().is_some_and(|g| {
                        g.harness == Harness::Qwen
                            || (g.harness == Harness::Claude && (g.etag != st.etag || !g.runs(s.model.as_deref())))
                    })
            };
            if supersede {
                self.stop_tasks(self.cfg.clock.now() + SUPERSEDE_WAIT, "supersede")
                    .await;
            }
            // the model this turn runs on. A generation on other managed files ends here and the turn resumes the
            // conversation on a new one; so does one on another model that it cannot be switched to in place
            // ([`Driver::apply_model`] switches the others once the generation is there). While a turn or
            // background tasks run, the generation stays: the change waits for the next turn that finds it free.
            let (free, stale, auth_changed, other, live_antigravity_gw) = self.with(Change::State, |st, _| {
                st.model.clone_from(&s.model);
                st.thinking.clone_from(&s.thinking);
                st.auth_source = s.auth_source;
                let free = st.turn.is_none() && st.tracker.is_empty();
                let stale = st.live.as_ref().is_some_and(|g| g.etag != st.etag);
                let auth_changed = st.live.as_ref().is_some_and(|g| g.auth_source != st.auth_source);
                let other = st
                    .live
                    .as_ref()
                    .filter(|g| !g.runs(st.model.as_deref()))
                    .map(|g| (g.harness, g.model.clone()));
                let live_antigravity_gw = st
                    .live
                    .as_ref()
                    .filter(|g| g.harness == Harness::Antigravity && launch::antigravity_uses_gateway(&g.model))
                    .map(|g| (g.model.clone(), g.thinking.clone()));
                (free, stale, auth_changed, other, live_antigravity_gw)
            });
            let mut end = free && (stale || auth_changed);
            if free
                && !end
                && let Some((harness, current)) = other
            {
                let models = self.models().await?;
                end = !in_place(&models, harness, &current, s.model.as_deref());
            }
            if free
                && !end
                && let Some((current_model, current_thinking)) = live_antigravity_gw
            {
                end = self
                    .antigravity_gateway_thinking_changed(&current_model, &current_thinking, s.thinking.as_deref())
                    .await?;
            }
            if end {
                tracing::info!("configuration or model changed: generation ended before the turn");
                self.end_generation(
                    Why::Graceful,
                    self.cfg.clock.now() + STDIN_CLOSE_GRACE + KILL_AFTER_TERM + Duration::from_secs(2),
                )
                .await;
            }
        }
        if s.continue_last {
            // a continuation has no message: the harness is asked to go on from where its last turn was cut off
            return match s.harness {
                magpie_api::Harness::Qwen => Ok(PreparedPrompt::Raw(control::continue_last_turn(&format!(
                    "{}{}",
                    control::CONTINUE_PREFIX,
                    Uuid::new_v4()
                )))),
                magpie_api::Harness::Claude => Err("Claude Code cannot go on from a turn that was cut off".to_owned()),
                magpie_api::Harness::Antigravity => {
                    Err("Antigravity cannot go on from a turn that was cut off".to_owned())
                }
            };
        }
        // 3: uploads
        let (text, images) = self
            .attachments(s.harness, s.model.as_deref(), &s.text, &s.files, &s.images)
            .await?;
        // a parked turn's resumption: its answers are the message (a resumed Claude Code no longer takes an answer to
        // its predecessor's question, supervisor 7.6)
        let text = if s.answers.is_empty() {
            text
        } else {
            prompt::answers(&s.answers)
        };
        // a turn in a harness that did not run the earlier turns: they are written into the workspace for it
        let text = match &s.carry_over {
            Some(c) => {
                let q = magpie_api::sandbox::EarlierQuery {
                    after: c.after,
                    before: c.before,
                };
                let deadline = uploads::Until::blob_retries(&self.cfg.clock);
                let earlier = uploads::earlier(&self.reporter.calls(), &q, &deadline).await?;
                let path = self.cfg.uploads.write(&c.name, earlier).await?;
                tracing::info!(from = %c.from, file = %path, "the conversation carried over from another harness");
                prompt::carried(&text, &path)
            }
            None => text,
        };
        if s.harness == Harness::Antigravity {
            Ok(PreparedPrompt::Acp { text, images })
        } else {
            Ok(PreparedPrompt::Raw(prompt::user_line(
                &prompt::content(text, &images),
                &s.sent_at.to_wire(),
            )))
        }
    }

    /// A message's attachments: its files and its images' originals written into `/workspace/uploads`, and what the
    /// harness gets: the text with their paths, and the images as image blocks (Claude Code / Antigravity) or named by
    /// `@path` in the text (Qwen Code, whose stream-json input takes no image block), when the target model supports
    /// image input. For text-only models, images stay on disk and the prompt carries a notice that this model cannot
    /// view them.
    async fn attachments(
        &self,
        harness: Harness,
        picked_model: Option<&str>,
        text: &str,
        files: &[magpie_api::sandbox::StartFile],
        images: &[magpie_api::sandbox::StartImage],
    ) -> Result<(String, Vec<prompt::ImageBlock>), String> {
        let can_see_images = if images.is_empty() {
            true
        } else {
            self.models().await.map_or(true, |m| {
                let target = picked_model.unwrap_or(&m.default);
                m.supports_modality(target, "image")
            })
        };
        let mut items = Vec::new();
        for f in files {
            items.push(uploads::Item {
                workspace_path: f.workspace_path.clone(),
                sha: f.blob.clone(),
            });
        }
        for i in images {
            items.push(uploads::Item {
                workspace_path: i.workspace_path.clone(),
                sha: i.blob.clone(),
            });
        }
        let blob_deadline = uploads::Until::blob_retries(&self.cfg.clock);
        let paths = self
            .cfg
            .uploads
            .materialise(&self.reporter.calls(), &items, &blob_deadline)
            .await?;
        let mut blocks = Vec::new();
        for i in images
            .iter()
            .filter(|_| can_see_images && matches!(harness, Harness::Claude | Harness::Antigravity))
        {
            blocks.push(prompt::ImageBlock {
                media_type: i.model_mime.clone(),
                bytes: uploads::blob(&self.reporter.calls(), &i.model_blob, &blob_deadline).await?,
            });
        }
        let listed: Vec<prompt::Attached> = files
            .iter()
            .zip(&paths)
            .map(|(f, p)| prompt::Attached {
                path: p.clone(),
                name: Some(f.name.clone()),
            })
            .collect();
        let shown: Vec<prompt::Attached> = images
            .iter()
            .zip(&paths[files.len()..])
            .map(|(i, p)| prompt::Attached {
                path: p.clone(),
                name: i.workspace_path.rsplit('/').next().map(str::to_owned),
            })
            .collect();
        let text = prompt::text_with_image_support(text, &listed, &shown, can_see_images);
        let text = match harness {
            Harness::Qwen if can_see_images => prompt::with_at_paths(text, &shown),
            Harness::Claude | Harness::Antigravity | Harness::Qwen => text,
        };
        Ok((text, blocks))
    }

    #[allow(clippy::too_many_lines)] // the steps of 10.2 in order
    async fn start_turn(&self, seq: u64, turn_id: Uuid, s: StartTurn) {
        let _lane = self.turn_lane.lock().await;
        let Some(ctx) = self.ctx() else { return };
        let conversation = ctx.conversation;
        let delivered = lock(&self.st).delivered.get(&seq).cloned().unwrap_or_default();
        let delivered_ack = |me: &Self, yes: bool| {
            me.ack_in(
                Some(turn_id),
                seq,
                AckResult {
                    delivered: Some(yes),
                    ..AckResult::default()
                },
            );
        };
        if delivered.state == "running" {
            return delivered_ack(self, true);
        }
        if delivered.state == "failed" {
            // the message was never handed over: the same negative ack again
            return match delivered.error.as_deref() {
                Some(e) => self.ack_in(Some(turn_id), seq, err_ack(e)),
                None => delivered_ack(self, false),
            };
        }
        // a restart between the record and the report (10.2): the restored turn runs on that generation already
        let replay = delivered.state == "written";
        if replay {
            let (alive, current) = {
                let st = lock(&self.st);
                (
                    st.live.as_ref().map(|g| g.n),
                    st.turn.as_ref().is_some_and(|t| t.id == turn_id)
                        || st.queued.as_ref().is_some_and(|t| t.id == turn_id),
                )
            };
            if alive.is_none() || alive != delivered.generation {
                self.with(Change::State, |_, fx| {
                    fx.push(Fx::Report(Item::state(
                        turn_id,
                        end_report(
                            ReportedState::Failed,
                            Some(error(
                                DataCode::RunExited,
                                "Claude Code exited before the prompt was answered",
                            )),
                        ),
                    )));
                });
                return self.ack_in(Some(turn_id), seq, err_ack("Claude Code exited"));
            }
            if !current {
                // the restored turn already ended: Claude Code had the message and answered it
                return delivered_ack(self, true);
            }
        }
        // the one door: busy at once, or refused because a release or pause has begun (a replay's turn is installed
        // already: an interrupt or kill finds it there)
        let admitted = ctx.lifecycle.upgrade().is_some_and(|l| {
            l.admit(|| {
                if !replay {
                    self.with(Change::State, |st, _| st.starting = Some(turn_id));
                }
            })
        });
        if !admitted {
            tracing::info!(turn = %turn_id, "start_turn not admitted: a release or pause has begun");
            lock(&self.inflight).remove(&seq);
            return;
        }
        let fail = |me: &Self, msg: String| {
            tracing::warn!(turn = %turn_id, error = %msg, "turn failed before it started");
            me.with(Change::State, |st, fx| {
                st.starting = None;
                if st.cancel_starting == Some(turn_id) {
                    st.cancel_starting = None;
                }
                let err = if st.release.is_some() {
                    error(DataCode::SandboxLost, Self::stopped_message(st))
                } else {
                    error(DataCode::RunError, msg.clone())
                };
                fx.push(Fx::Report(Item::state(
                    turn_id,
                    end_report(ReportedState::Failed, Some(err)),
                )));
            });
            me.ack_in(Some(turn_id), seq, err_ack(&msg));
        };
        // stopped while it was prepared: nothing is written (a replay's turn ends as any running turn does)
        let stopped = |me: &Self| {
            me.with(Change::State, |st, fx| {
                if replay {
                    st.starting = None;
                } else {
                    Self::stop_preparing(st, fx, turn_id);
                }
            });
            delivered_ack(me, false);
        };
        let session = match &s.resume.provider_session_id {
            Some(id) if self.transcript.has(&harness::main_transcript(s.harness, id)).await => {
                Session::resume(s.harness, id.clone())
            }
            // magpie holds no transcript of it (its sandbox was lost before the harness's first write): resumed, the
            // harness would refuse it ("No conversation found") at this and every later turn
            Some(id) => {
                tracing::warn!(turn = %turn_id, session = %id, "no transcript to resume: the session starts anew");
                Session::new(s.harness, id.clone())
            }
            None => Session::new(s.harness, conversation.to_string()),
        };
        // a replay sends the bytes it recorded: nothing is downloaded or renamed onto the workspace again (the
        // agent may have changed those files since)
        let kept = match (replay, delivered.generation) {
            (true, Some(g)) => tokio::fs::read(self.message_path(g, seq)).await.ok().map(|b| (g, b)),
            _ => None,
        };
        if replay && kept.is_none() {
            // unreachable unless the file was removed by hand: save_message comes before the record
            tracing::warn!(seq, "the replayed message was not kept: built again");
        }
        let (n, line) = if let Some(k) = kept {
            k
        } else {
            // 1-3, then 4: a generation; an interrupt, kill, release or pause ends the wait at once (7.8)
            let prepared_prompt = tokio::select! {
                biased;
                () = self.until_cancelled(Some(turn_id)) => {
                    self.cfg.uploads.sweep().await;
                    return stopped(self);
                }
                r = self.prepare(&s, replay) => match r {
                    Ok(l) => l,
                    Err(e) => return fail(self, e),
                },
            };
            match self.ensure_gen(&session, Some(turn_id)).await {
                Ok(n) => {
                    // the conversation's model, then its thinking level, before its message is written
                    if let Err(e) = self.apply_model(n, s.model.as_deref()).await {
                        return fail(self, e);
                    }
                    if let Err(e) = self.apply_thinking(n, s.thinking.as_deref()).await {
                        return fail(self, e);
                    }
                    let line = match prepared_prompt {
                        PreparedPrompt::Raw(bytes) => bytes,
                        PreparedPrompt::Acp { text, images } => {
                            let built = self.with(Change::Progress, |st, _| {
                                let g = st.live.as_mut().filter(|g| g.n == n)?;
                                let pid = g.next_acp_id();
                                Some(acp::session_prompt(pid, &g.session_id, &text, &images))
                            });
                            let Some(bytes) = built else {
                                return fail(self, "Antigravity exited before the prompt was written".into());
                            };
                            bytes
                        }
                    };
                    if !replay && let Err(e) = self.save_message(n, seq, &line).await {
                        return fail(self, e);
                    }
                    (n, line)
                }
                Err(GenError::Canceled) => return stopped(self),
                Err(GenError::Failed(e)) => return fail(self, e),
            }
        };
        // 5: the record, the pending input and the person's turn together, before the keeper has the message:
        // Claude Code's answer can never be read without the turn it belongs to (7.5), and a restart finds both
        let id = if replay {
            delivered
                .msg_id
                .as_deref()
                .and_then(unhex)
                .unwrap_or_else(|| msg_id(&ctx.boot_id, seq))
        } else {
            msg_id(&ctx.boot_id, seq)
        };
        let prompt_images = match crate::cc::stream::parse(line.strip_suffix(b"\n").unwrap_or(&line)) {
            Out::Message { images, .. } => images,
            _ => 0,
        };
        let prepared = self.with(Change::State, |st, fx| {
            if st.cancelled(Some(turn_id)) {
                // stopped (or released) while it was prepared: the message is never written
                if replay {
                    st.starting = None;
                } else {
                    Self::stop_preparing(st, fx, turn_id);
                }
                return Prepared::Stopped;
            }
            let Some(sid) = st.live.as_ref().filter(|g| g.n == n).map(|g| g.session_id.clone()) else {
                st.starting = None;
                fx.push(Fx::Report(Item::state(
                    turn_id,
                    end_report(
                        ReportedState::Failed,
                        Some(error(
                            DataCode::RunExited,
                            "Claude Code exited before the prompt was written",
                        )),
                    ),
                )));
                return Prepared::Gone;
            };
            st.starting = None;
            let current = st.turn.as_ref().is_some_and(|t| t.id == turn_id)
                || st.queued.as_ref().is_some_and(|t| t.id == turn_id);
            if replay && !current {
                // the restored turn ended meanwhile: Claude Code had the message and answered it
                return Prepared::Answered;
            }
            let after = if replay {
                delivered.pending_inputs_after.unwrap_or(st.pending_inputs + 1)
            } else {
                st.pending_inputs + 1
            };
            st.msg_seq += 1;
            st.delivered.insert(
                seq,
                Delivered {
                    state: "written".into(),
                    msg_id: Some(hex(&id)),
                    generation: Some(n),
                    pending_inputs_after: Some(after),
                    turn_id: Some(turn_id.to_string()),
                    error: None,
                },
            );
            if !replay {
                // the message's own image blocks join the context with it
                st.images = Some(st.images.unwrap_or(0).saturating_add(prompt_images));
            }
            if !current {
                st.pending_inputs = after;
                if let Some(g) = st
                    .live
                    .as_mut()
                    .filter(|g| g.n == n && g.harness == Harness::Antigravity)
                    && let Some(pid) = acp::request_id(&line)
                {
                    if !g.acp.in_flight_prompts.is_empty() {
                        // Cancel any still-open Held prompt before sending the new prompt so `agy acp` does not
                        // queue/block the new prompt indefinitely behind a held background task.
                        fx.push(Fx::Stdin(acp::session_cancel(&g.session_id)));
                    }
                    g.acp.in_flight_prompts.push_back(pid);
                    g.acp.active_prompt = Some(pid);
                    g.acp.activity_seq = g.acp.activity_seq.wrapping_add(1);
                    fx.push(Fx::AcpPromptStartupGuard {
                        gen_n: n,
                        turn_id,
                        seq: g.acp.activity_seq,
                    });
                }
                let mut t = Turn::new(turn_id, TurnOrigin::Person, &self.cfg.clock);
                t.handed = false;
                if st.turn.as_ref().is_some_and(|t| t.origin == TurnOrigin::Agent) {
                    st.queued = Some(t);
                } else {
                    st.turn = Some(t);
                    st.set_run(RunKind::Running);
                    fx.push(Fx::SetTurn(Some(turn_id)));
                }
                tracing::info!(turn = %turn_id, origin = "person", "turn started");
                fx.push(Fx::MainTranscript(harness::main_transcript(session.harness, &sid)));
                // the generation's slash commands ride its first turn's report
                let commands = st.live.as_mut().and_then(|g| g.commands.take());
                fx.push(Fx::Report(Item::state(
                    turn_id,
                    TurnStateReport {
                        commands,
                        ..running_report(session.harness, &sid)
                    },
                )));
            }
            Prepared::Write
        });
        match prepared {
            Prepared::Write => {}
            Prepared::Stopped => {
                self.drop_message(n, seq).await;
                return delivered_ack(self, false);
            }
            Prepared::Gone => {
                self.drop_message(n, seq).await;
                return self.ack_in(Some(turn_id), seq, err_ack("Claude Code exited"));
            }
            Prepared::Answered => {
                self.drop_message(n, seq).await;
                return delivered_ack(self, true);
            }
        }
        ctx.persisted.flush().await;
        // the message to the writer, under the lock: an interrupt that came meanwhile goes right after it
        let rx = self.with(Change::State, |st, fx| {
            if st.release.is_some() {
                // released before the hand-over: the message is never written
                let o = Outcome::Failed(error(DataCode::SandboxLost, Self::stopped_message(st)));
                if st.turn.as_ref().is_some_and(|t| t.id == turn_id) {
                    self.end_turn_now(st, fx, o, false, None);
                } else if st.queued.take_if(|q| q.id == turn_id).is_some() {
                    st.pending_inputs = st.pending_inputs.saturating_sub(1);
                    if let Outcome::Failed(e) = o {
                        fx.push(Fx::Report(Item::state(
                            turn_id,
                            end_report(ReportedState::Failed, Some(e)),
                        )));
                    }
                }
                return None;
            }
            let w = st.live.as_ref().filter(|g| g.n == n).map(|g| g.writer.clone())?;
            let queued = st.queued.as_ref().is_some_and(|q| q.id == turn_id);
            let t = [st.turn.as_mut(), st.queued.as_mut()]
                .into_iter()
                .flatten()
                .find(|t| t.id == turn_id)?;
            // a restored turn whose message was with the writer had its interrupt written then: not again. A
            // queued turn is interrupted once it is the turn (the agent turn had its own interrupt), not here.
            let was_handed = std::mem::replace(&mut t.handed, true) || queued;
            let (tx, rx) = oneshot::channel();
            w.send(Write {
                msg_id: id,
                bytes: line,
                done: Some(tx),
            })
            .ok()?;
            if t.interrupt_sent.is_some() && !was_handed {
                tracing::info!(turn = %turn_id, "interrupt sent");
                let cancel = if let Some(sid) = st
                    .live
                    .as_ref()
                    .filter(|g| g.harness == Harness::Antigravity)
                    .map(|g| g.session_id.clone())
                {
                    acp::session_cancel(&sid)
                } else {
                    control::interrupt(&format!("intr-{}", Uuid::new_v4()))
                };
                let _ = w.send(Write {
                    msg_id: keeper::new_msg_id(),
                    bytes: cancel,
                    done: None,
                });
            }
            Some(rx)
        });
        let Some(rx) = rx else {
            // killed or exited before the message was handed over: its end is reported already
            self.mark_failed(seq, None);
            self.drop_message(n, seq).await;
            return delivered_ack(self, false);
        };
        if let Err(e) = rx.await.unwrap_or_else(|_| Err("writer gone".into())) {
            tracing::warn!(turn = %turn_id, error = %e, "prompt not delivered");
            self.with(Change::State, |st, fx| {
                if st.live.as_ref().is_some_and(|g| g.n == n && g.why.is_some()) {
                    // the generation is being ended on purpose (a kill, an interrupt's forced end, the memory
                    // guard...) and that is why the write failed: its exit ends the turn with that reason (7.9),
                    // never as an exit nobody asked for
                } else if st.turn.as_ref().is_some_and(|t| t.id == turn_id) {
                    self.end_turn_now(
                        st,
                        fx,
                        Outcome::Failed(error(DataCode::RunExited, e.clone())),
                        false,
                        None,
                    );
                } else if st.queued.as_ref().is_some_and(|t| t.id == turn_id) {
                    st.queued = None;
                    st.pending_inputs = st.pending_inputs.saturating_sub(1);
                    fx.push(Fx::Report(Item::state(
                        turn_id,
                        end_report(ReportedState::Failed, Some(error(DataCode::RunExited, e.clone()))),
                    )));
                }
            });
            #[cfg(test)]
            if self.race_kill_with_prompt.load(std::sync::atomic::Ordering::SeqCst) {
                self.race_prompt_handled.notify_one();
            }
            self.mark_failed(seq, Some(&e));
            self.drop_message(n, seq).await;
            return self.ack_in(Some(turn_id), seq, err_ack(&e));
        }
        // 6: delivered (the `running` report went with step 5), then the ack
        self.with(Change::State, |st, _| {
            st.delivered.insert(
                seq,
                Delivered {
                    state: "running".into(),
                    ..st.delivered.get(&seq).cloned().unwrap_or_default()
                },
            );
        });
        self.drop_message(n, seq).await;
        delivered_ack(self, true);
    }

    /// The turn an interrupt or kill for `turn_id` means: the current one (any, without an id), or the person's
    /// turn queued behind an agent turn (magpie already has it `running`).
    fn targets(st: &St, turn_id: Option<Uuid>) -> Option<Uuid> {
        if let Some(q) = st.queued.as_ref()
            && turn_id == Some(q.id)
        {
            return Some(q.id);
        }
        st.turn
            .as_ref()
            .filter(|t| turn_id.is_none_or(|id| id == t.id))
            .map(|t| t.id)
    }

    async fn interrupt(&self, seq: u64, turn_id: Option<Uuid>) {
        let target = self.with(Change::State, |st, fx| {
            if turn_id.is_some() && st.starting == turn_id {
                // being prepared: step 5 sees this and writes nothing
                st.cancel_starting = turn_id;
                return turn_id;
            }
            let id = Self::targets(st, turn_id)?;
            let queued = st.queued.as_ref().is_some_and(|q| q.id == id);
            // a queued turn: Claude Code works on the agent turn and takes the person's message next, so the
            // interrupt stops both (the queued one is interrupted again once it is the turn)
            let mut send = false;
            for t in [st.turn.as_mut(), if queued { st.queued.as_mut() } else { None }]
                .into_iter()
                .flatten()
            {
                if t.mark_interrupt(&self.cfg.clock) && t.handed {
                    send = true;
                }
            }
            if send {
                tracing::info!(turn = %id, queued, "interrupt sent");
                push_interrupt(st, fx);
            }
            st.set_run(RunKind::Stopping);
            Some(id)
        });
        if let Some(id) = target {
            // the outcome first: the grace kill bounds the wait
            self.wait_until(None, |s| {
                s.turn.as_ref().is_none_or(|t| t.id != id)
                    && s.queued.as_ref().is_none_or(|t| t.id != id)
                    && s.starting != Some(id)
            })
            .await;
        }
        self.ack_in(target, seq, AckResult::default());
    }

    async fn kill(&self, seq: u64, turn_id: Option<Uuid>, reason: KillReason) {
        let watchdog = reason == KillReason::Watchdog;
        let starting = self.with(Change::State, |st, _| {
            let s = turn_id.is_some() && st.starting == turn_id;
            if s {
                st.cancel_starting = turn_id;
            }
            s
        });
        if starting {
            // step 5 either sees the cancel (nothing written) or installs the turn, which is then killed below
            self.wait_until(None, |s| s.starting != turn_id).await;
        }
        let target = {
            let st = lock(&self.st);
            Self::targets(&st, turn_id).and_then(|id| st.live.as_ref().map(|g| (id, g.n)))
        };
        if let Some((id, n)) = target {
            tracing::info!(turn = %id, watchdog, "kill");
            self.kill_gen(n, Why::Kill { watchdog }).await;
        }
        self.ack_in(target.map(|(id, _)| id).or(turn_id), seq, AckResult::default());
    }

    /// `send_message` (a schedule's fire, or a person's message, while a turn runs, the person's or an agent turn):
    /// the message is written to
    /// the turn's generation at once, and Claude Code takes it in at its next tool result or when the model stops, as
    /// a message typed mid-turn.
    /// It never counts as a pending input: taken in mid-turn it is answered by the turn's own `result`; left for after
    /// that `result`, Claude Code answers it in a run of its own, which opens an agent turn as any output with no
    /// pending input does. Acked `delivered: false` when `turn_id` is not the running turn (magpie then
    /// sends it as a new turn); a repeat of a written one (a restarted supervisor) is acked again, never rewritten.
    async fn send_message(&self, seq: u64, turn_id: Option<Uuid>, content: Value) {
        // after the turn's own start_turn, which holds the lane while it writes the person's message
        let _lane = self.turn_lane.lock().await;
        if self.injected(seq) {
            return;
        }
        self.inject(seq, turn_id, &content);
    }

    /// `send_attached` (a person's message with attachments while a turn runs): its files are written into the
    /// workspace, then the message goes to the turn's generation as [`Self::send_message`]'s does, its images as
    /// image blocks. Acked `delivered: false` without writing a file when `turn_id` is not the running turn, and
    /// with the error when a file cannot be written (magpie then holds the message until the turn has ended).
    async fn send_attached(&self, seq: u64, turn_id: Option<Uuid>, m: &magpie_api::sandbox::SendAttached) {
        let _lane = self.turn_lane.lock().await;
        if self.injected(seq) {
            return;
        }
        let running = {
            let st = lock(&self.st);
            st.turn.as_ref().is_some_and(|t| Some(t.id) == turn_id && t.handed)
        };
        if !running {
            return self.ack(
                seq,
                AckResult {
                    delivered: Some(false),
                    ..AckResult::default()
                },
            );
        }
        let (harness, model) = {
            let st = lock(&self.st);
            let h = st.live.as_ref().map_or(Harness::Claude, |g| g.harness);
            let m = st.live.as_ref().map(|g| g.model.clone()).or_else(|| st.model.clone());
            (h, m)
        };
        match self
            .attachments(harness, model.as_deref(), &m.text, &m.files, &m.images)
            .await
        {
            Ok((text, images)) => self.inject(seq, turn_id, &prompt::content(text, &images)),
            Err(e) => {
                tracing::warn!(error = %e, "a message's attachments were not written");
                self.ack(seq, err_ack(&e));
            }
        }
    }

    /// Whether `seq`'s message was written already (a restarted supervisor's repeat): acked again, never rewritten.
    fn injected(&self, seq: u64) -> bool {
        let already = lock(&self.st)
            .delivered
            .get(&seq)
            .is_some_and(|d| d.state == "injected");
        if already {
            self.ack(
                seq,
                AckResult {
                    delivered: Some(true),
                    ..AckResult::default()
                },
            );
        }
        already
    }

    /// Writes a message into the running turn `turn_id` and acks `seq` (`delivered: false` when that turn no longer
    /// runs).
    fn inject(&self, seq: u64, turn_id: Option<Uuid>, content: &Value) {
        let sent_at = rfc3339(wall(&self.cfg.clock));
        let lane = self.with(Change::State, |st, fx| {
            let t_id = st
                .turn
                .as_ref()
                .filter(|t| turn_id == Some(t.id) && t.handed && t.interrupt_sent.is_none() && st.release.is_none())?
                .id;
            let live = st.live.as_mut()?;
            let message = if live.harness == Harness::Antigravity {
                let pid = live.next_acp_id();
                live.acp.in_flight_prompts.push_back(pid);
                live.acp.active_prompt = Some(pid);
                live.acp.activity_seq = live.acp.activity_seq.wrapping_add(1);
                acp::session_prompt_from_content(pid, &live.session_id, content)
            } else {
                prompt::user_line(content, &sent_at)
            };
            st.delivered.insert(
                seq,
                Delivered {
                    state: "injected".into(),
                    turn_id: Some(t_id.to_string()),
                    ..Delivered::default()
                },
            );
            fx.push(Fx::Stdin(message));
            Some(t_id)
        });
        match lane {
            Some(l) => {
                tracing::info!(turn = %l, "a message was written into the running turn");
                self.ack_in(
                    Some(l),
                    seq,
                    AckResult {
                        delivered: Some(true),
                        ..AckResult::default()
                    },
                );
            }
            None => self.ack(
                seq,
                AckResult {
                    delivered: Some(false),
                    ..AckResult::default()
                },
            ),
        }
    }

    // ---- the filesystem's hooks (9.5) ----

    fn kill_from_hook(&self, why: Why) {
        let Some(rt) = self.ctx().map(|c| c.rt.clone()) else {
            return;
        };
        let n = lock(&self.st).live.as_ref().map(|g| g.n);
        if let Some(n) = n {
            let me = self.arc();
            rt.spawn(async move { me.kill_gen(n, why).await });
        }
    }

    /// `lease_lost` (9.5 item 7): the generation is killed; its turn's reports are given up with the lease.
    pub fn lease_lost(&self) {
        tracing::warn!("lease lost: the generation is killed");
        self.kill_from_hook(Why::LeaseLost);
    }

    /// One transcript write kept failing for 10 min (9.5 item 4): the turn fails `cc.write_stuck`, the generation
    /// ends.
    pub fn write_stuck(&self, what: &str, message: &str) {
        tracing::error!(what, message, "cc write stuck: the generation is killed");
        self.kill_from_hook(Why::Stuck(format!("{what}: {message}")));
    }

    /// The cache disagrees with magpie's bytes: a forked history must not continue.
    pub fn forked(&self, message: &str) {
        tracing::error!(message, "history forked: the generation is killed");
        self.kill_from_hook(Why::Forked(message.to_owned()));
    }

    // ---- loops ----

    async fn tick_loop(self: Arc<Self>) {
        loop {
            self.cfg.clock.sleep(TICK).await;
            self.tick();
            #[cfg(test)]
            self.ticks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    fn heartbeat(&self) -> Heartbeat {
        let st = lock(&self.st);
        let ctx = self.ctx();
        // a turn whose end report is still on its way (waiting for its lines, 8.2, or for magpie) is still the turn:
        // magpie must neither take it for one the sandbox forgot nor end it before its last row (magpie 8.5)
        let ending = st.ending.first().filter(|_| st.turn.is_none());
        Heartbeat {
            turn_id: st.turn.as_ref().map(|t| t.id).or(ending.map(|e| e.id)),
            state: match (ending, st.run) {
                (Some(e), _) if e.stopping => HeartbeatState::Stopping,
                (Some(_), _) | (None, RunKind::Running | RunKind::Starting) => HeartbeatState::Running,
                (None, RunKind::Stopping) => HeartbeatState::Stopping,
                (None, RunKind::Held) => HeartbeatState::Held,
                (None, RunKind::Idle) => HeartbeatState::Idle,
            },
            tasks: u32::try_from(st.tracker.len()).unwrap_or(u32::MAX),
            waiting: waiting_on_person(&st.person_waits, self.cfg.clock.now()),
            last_turn: st.last_turn.as_ref().and_then(|l| {
                Some(HeartbeatLastTurn {
                    id: Uuid::parse_str(&l.id).ok()?,
                    outcome: match l.outcome.as_str() {
                        "completed" => TurnOutcome::Completed,
                        "failed" => TurnOutcome::Failed,
                        _ => TurnOutcome::Canceled,
                    },
                    error: l.error.clone().and_then(|e| serde_json::from_value(e).ok()),
                })
            }),
            generation: u64::from(st.live.as_ref().map_or(st.last_gen, |g| g.n)),
            supervisor: {
                let p = Self::process_of(ctx);
                SupervisorFacts {
                    version: crate::hermit::version(),
                    boot_id: p.boot_id,
                    restarts: p.restarts,
                }
            },
            cc: self.transcript.facts(),
        }
    }

    /// This supervisor process, as its heartbeats and its acks name it: both must compare as the same process
    fn process(&self) -> magpie_api::sandbox::SupervisorProcess {
        Self::process_of(self.ctx())
    }

    fn process_of(ctx: Option<&Ctx>) -> magpie_api::sandbox::SupervisorProcess {
        magpie_api::sandbox::SupervisorProcess {
            boot_id: ctx.map(|c| c.boot_id.clone()).unwrap_or_default(),
            restarts: ctx.map_or(0, |c| c.restarts),
        }
    }

    async fn heartbeat_loop(self: Arc<Self>) {
        loop {
            let hb = self.heartbeat();
            match self.reporter.calls().heartbeat(&hb).await {
                Ok(()) => self.transcript.heartbeat_ok(),
                Err(e) => tracing::debug!(error = %e, "heartbeat failed"),
            }
            tokio::select! {
                () = self.cfg.clock.sleep(HEARTBEAT_EVERY) => {}
                () = self.heartbeat_now.notified() => {}
            }
        }
    }

    /// Restores the state of a previous supervisor of this boot (4.3 step 8), before the stdout tail restarts: the
    /// turns `run.json` holds (a person's turn is saved together with its message's `written` record) are the
    /// turns again, so lines read again or answered meanwhile are credited to them; their `running` (or agent-turn)
    /// report is sent again, idempotent, in case the previous supervisor's queue still held it.
    #[allow(clippy::too_many_lines)] // one field of run.json after another
    fn restore(&self, prior: &RunState, alive: Option<(u32, i32)>, exit: Option<&ExitRecord>) {
        self.with(Change::State, |st, fx| {
            st.cmd_after = prior.cmd_after;
            st.msg_seq = prior.msg_seq;
            st.last_turn.clone_from(&prior.last_turn);
            st.delivered = prior
                .delivered
                .iter()
                .filter_map(|(k, v)| Some((k.parse::<u64>().ok()?, v.clone())))
                .collect();
            st.last_gen = prior.generation.as_ref().map_or(0, |g| g.n);
            let turn = prior
                .run
                .turn_id
                .as_deref()
                .and_then(|t| Uuid::parse_str(t).ok())
                .map(|id| {
                    let mut t = Turn::new(
                        id,
                        match prior.run.origin.as_deref() {
                            Some("agent") => TurnOrigin::Agent,
                            _ => TurnOrigin::Person,
                        },
                        &self.cfg.clock,
                    );
                    t.uuids.clone_from(&prior.run.pending_uuids);
                    if prior.run.interrupt_sent_at.is_some() {
                        // the grace goes on from where it was (the monotonic clock does not survive the process)
                        t.interrupt_sent = Some(wall(&self.cfg.clock));
                        t.interrupt_mono = Some(ago(&self.cfg.clock, prior.run.interrupt_elapsed_ms.unwrap_or(0)));
                    }
                    t.handed = prior.run.handed.unwrap_or(true);
                    t
                });
            let queued = prior
                .run
                .queued_turn_id
                .as_deref()
                .and_then(|t| Uuid::parse_str(t).ok())
                .map(|id| {
                    let mut t = Turn::new(id, TurnOrigin::Person, &self.cfg.clock);
                    if let Some(ms) = prior.run.queued_interrupt_elapsed_ms {
                        t.interrupt_sent = Some(wall(&self.cfg.clock));
                        t.interrupt_mono = Some(ago(&self.cfg.clock, ms));
                    }
                    t.handed = prior.run.queued_handed.unwrap_or(true);
                    t
                });
            // ended turns whose end report the previous supervisor had not got answered: sent again (idempotent)
            for e in &prior.ending {
                let (Ok(id), Ok(report)) = (
                    Uuid::parse_str(&e.turn_id),
                    serde_json::from_value::<TurnStateReport>(e.report.clone()),
                ) else {
                    continue;
                };
                let ending = Ending {
                    id,
                    report,
                    uuids: e.uuids.clone(),
                    generation: e.generation,
                    stopping: e.stopping,
                    last: e.last.clone(),
                };
                fx.push(Fx::Report(self.end_item(&ending)));
                st.ending.push(ending);
            }
            if let (Some((n, pid)), Some(g)) = (alive, prior.generation.as_ref()) {
                let sid = g.session_id.clone().unwrap_or_default();
                st.live = Some(Gen {
                    n,
                    pid,
                    since: self.ctx().map_or(0, |c| c.exits.origin()),
                    stdout: PathBuf::from(&g.stdout),
                    stderr: PathBuf::from(&g.stdout).with_file_name("stderr.log"),
                    offset: g.stdout_offset,
                    harness: g.harness,
                    session_id: sid.clone(),
                    requested_session_id: sid.clone(),
                    initialized: g.initialized,
                    started_at: OffsetDateTime::parse(&g.started_at, &time::format_description::well_known::Rfc3339)
                        .unwrap_or_else(|_| wall(&self.cfg.clock)),
                    why: None,
                    // replaced when the writer starts
                    writer: mpsc::unbounded_channel().0,
                    // the managed files it started with (a run.json without it: those on disk)
                    etag: if g.etag.is_empty() {
                        st.etag.clone()
                    } else {
                        g.etag.clone()
                    },
                    model: g.model.clone(),
                    auth_source: magpie_api::AuthSource::Org,
                    picked: g.picked,
                    thinking: Thinking::Unknown,
                    commands: None,
                    project_sig: managed::project_fingerprint(&self.cfg.project_dir),
                    acp: AcpState {
                        next_id: 1000,
                        ..AcpState::default()
                    },
                });
                // the model the conversation was on (the next start_turn says it again)
                st.model = g.picked.then(|| g.model.clone());
                self.reporter.generation_ended(n.saturating_sub(1));
                for t in [turn.as_ref(), queued.as_ref()].into_iter().flatten() {
                    fx.push(Fx::Report(match t.origin {
                        TurnOrigin::Agent => Item::AgentTurn(AgentTurnRequest {
                            turn_id: t.id,
                            origin: magpie_api::turns::TurnOrigin::Agent,
                            at: wire(wall(&self.cfg.clock)),
                        }),
                        _ => Item::state(t.id, running_report(g.harness, &sid)),
                    }));
                }
                st.turn = turn;
                st.queued = queued;
                st.pending_inputs = prior.run.pending_inputs;
                st.images = prior.run.images;
                st.images_session = prior.generation.as_ref().and_then(|g| g.session_id.clone());
                st.tracker = Tracker::from_saved(&prior.tasks);
                st.run = RunKind::parse(&prior.run.state);
                if st.run == RunKind::Starting {
                    st.run = RunKind::Idle;
                }
                st.idle_since = (st.run == RunKind::Idle).then(|| wall(&self.cfg.clock));
            } else {
                // the generation died while no supervisor watched: its turn failed (7.9), and nothing it wrote is
                // waited for any more
                if let Some(g) = prior.generation.as_ref() {
                    self.reporter.generation_ended(g.n);
                }
                let tail = prior
                    .generation
                    .as_ref()
                    .map(|g| stderr_tail(&PathBuf::from(&g.stdout).with_file_name("stderr.log")))
                    .unwrap_or_default();
                for t in [turn, queued].into_iter().flatten() {
                    st.turn = Some(t.clone());
                    let o = outcome_of_exit(None, &t, None, exit, &tail);
                    self.end_turn_now(st, fx, o, false, exit.and_then(|e| e.code));
                }
                st.set_run(RunKind::Idle);
            }
        });
    }
}

fn prune(d: &mut BTreeMap<u64, Delivered>) {
    let acked: Vec<u64> = d.iter().filter(|(_, v)| v.state == "acked").map(|(k, _)| *k).collect();
    if acked.len() > DELIVERED_KEPT {
        for k in &acked[..acked.len() - DELIVERED_KEPT] {
            d.remove(k);
        }
    }
}

/// A prepared turn prompt: raw NDJSON bytes (Claude/Qwen) or ACP prompt parts (Antigravity, framed once the
/// generation's `sessionId` and next JSON-RPC `id` are known).
enum PreparedPrompt {
    Raw(Vec<u8>),
    Acp {
        text: String,
        images: Vec<prompt::ImageBlock>,
    },
}

/// What step 5 of `start_turn` found.
enum Prepared {
    /// The turn is installed: write the message.
    Write,
    /// Interrupted, killed or released while it was prepared.
    Stopped,
    /// The generation exited.
    Gone,
    /// A replayed turn that already ended.
    Answered,
}

fn running_report(harness: Harness, sid: &str) -> TurnStateReport {
    TurnStateReport {
        harness,
        provider_session_id: Some(sid.to_owned()),
        transcript_path: Some(harness::main_transcript(harness, sid)),
        ..end_report(ReportedState::Running, None)
    }
}

fn err_ack(e: &str) -> AckResult {
    AckResult {
        error: Some(e.to_owned()),
        ..AckResult::default()
    }
}

fn end_report(state: ReportedState, err: Option<ReportError>) -> TurnStateReport {
    TurnStateReport {
        state,
        at: wire(wall(&Clock::real())),
        harness: magpie_api::Harness::default(),
        provider_session_id: None,
        transcript_path: None,
        exit_code: None,
        error: err,
        held: None,
        tasks: None,
        last_uuid: None,
        usage: None,
        duration_ms: None,
        commands: None,
        wait_for_assistant: None,
        fallback_reply: None,
    }
}

/// Copies a generation's stderr into the log as `claude[g]:` lines, at most 100 lines a second.
struct StderrCopy {
    path: PathBuf,
    offset: u64,
    n: u32,
    window: Instant,
    lines: u32,
}

impl StderrCopy {
    fn new(path: PathBuf, n: u32) -> Self {
        Self {
            path,
            offset: 0,
            n,
            window: Instant::now(),
            lines: 0,
        }
    }

    async fn copy(&mut self) {
        use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _};
        let Ok(mut f) = tokio::fs::File::open(&self.path).await else {
            return;
        };
        if f.seek(std::io::SeekFrom::Start(self.offset)).await.is_err() {
            return;
        }
        let mut buf = Vec::new();
        if f.take(256 * 1024).read_to_end(&mut buf).await.is_err() {
            return;
        }
        let Some(last) = buf.iter().rposition(|b| *b == b'\n') else {
            return;
        };
        self.offset += last as u64 + 1;
        for l in buf[..last].split(|b| *b == b'\n') {
            if self.window.elapsed() >= Duration::from_secs(1) {
                self.window = Instant::now();
                self.lines = 0;
            }
            self.lines += 1;
            if self.lines <= crate::limits::STDERR_LINES_PER_SECOND {
                tracing::info!(gen = self.n, "claude[{}]: {}", self.n, String::from_utf8_lossy(l));
            }
        }
    }
}

impl Agent for Driver {
    fn clock(&self) -> Clock {
        self.cfg.clock.clone()
    }

    fn attach(&self, ctx: AttachContext) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let k = ctx.keeper.clone();
            let restarts = tokio::task::spawn_blocking(move || k.status().map_or(0, |s| s.supervisor_restarts))
                .await
                .unwrap_or(0);
            self.reporter.set_lease(ctx.lease.lease_id);
            // what earlier turns (an older supervisor, a sandbox that ended) left without vectors
            self.embedder.poke(
                self.reporter.clone(),
                self.model.clone(),
                crate::limits::EMBED_START_DELAY,
            );
            let conversation = ctx.lease.conversation_id;
            let first = ctx.prior.is_none();
            let _ = self.ctx.set(Ctx {
                persisted: ctx.persisted.clone(),
                keeper: ctx.keeper.clone(),
                exits: ctx.exits.clone(),
                boot: ctx.boot.clone(),
                cgroup: ctx.cgroup.as_ref().map(|p| p.to_string_lossy().into_owned()),
                lifecycle: ctx.lifecycle.clone(),
                activity: ctx.activity.clone(),
                boot_id: ctx.persisted.read(|s| s.boot_id.clone()),
                restarts,
                conversation,
                rt: tokio::runtime::Handle::current(),
            });
            // 4: the managed files (at every start: idempotent, and the descriptor may have changed); what they held
            // before is known from run.json, so a write that fails now leaves the old etag standing
            if let Some(p) = &ctx.prior {
                lock(&self.st).etag.clone_from(&p.managed_etag);
            }
            self.apply_descriptor(&ctx.descriptor);
            let alive = match &ctx.generation {
                crate::start::Reattach::Alive { n, pid } => Some((*n, *pid)),
                _ => None,
            };
            let exit = match &ctx.generation {
                crate::start::Reattach::Exited { exit, .. } => exit.clone(),
                _ => None,
            };
            if let Some(prior) = &ctx.prior {
                self.restore(prior, alive, exit.as_ref());
            }
            // the live generation's loops, from the saved offset
            let resumed = {
                let mut st = lock(&self.st);
                st.live.as_mut().map(|g| {
                    let (tx, rx) = mpsc::unbounded_channel();
                    g.writer = tx;
                    (
                        g.n,
                        g.pid,
                        g.since,
                        g.stdout.clone(),
                        g.stderr.clone(),
                        g.offset,
                        g.initialized,
                        rx,
                    )
                })
            };
            let mut stale = None;
            if let Some((n, pid, since, out, err, offset, initialized, rx)) = resumed {
                tracing::info!(gen = n, pid, offset, initialized, "claude re-attached");
                let turn = lock(&self.st).turn.as_ref().map(|t| t.id);
                self.transcript.set_turn(turn);
                self.start_gen_tasks(n, pid, since, out, err, offset, rx);
                // one still initialising when the previous supervisor went (its answer may be read already): ended
                // and started again, never left beside a new one
                stale = (!initialized).then_some(n);
            }
            let me = self.arc();
            me.go(me.reporter.clone().run());
            me.go(me.reporter.clone().run_tasks());
            me.go(me.reporter.clone().run_live());
            me.go(me.clone().tick_loop());
            me.go(me.clone().heartbeat_loop());
            self.start_poll();
            // pre-spawn (4.3 step 8) so the first turn does not pay for start-up and resume
            if alive.is_none() || stale.is_some() {
                let session = match &ctx.lease.provider_session_id {
                    Some(s) => Session::resume(ctx.lease.harness, s.clone()),
                    None => Session::new(ctx.lease.harness, conversation.to_string()),
                };
                let me = self.arc();
                self.go(async move {
                    if let Some(n) = stale {
                        tracing::warn!(gen = n, "a generation found initialising after a restart: ended");
                        let _gen = me.gen_lane.lock().await;
                        me.kill_gen(n, Why::Stale).await;
                    }
                    if let Err(GenError::Failed(e)) = me.ensure_gen(&session, None).await {
                        tracing::warn!(error = %e, first, "pre-spawn failed");
                    }
                });
            } else if lock(&self.st).run == RunKind::Idle {
                // idle at the restart: an idle point (a configuration changed meanwhile is applied now, 6.4)
                let me = self.arc();
                self.go(async move { me.idle_point().await });
            }
        })
    }

    fn status(&self) -> watch::Receiver<RunStatus> {
        self.status.subscribe()
    }

    fn generation(&self) -> Option<Generation> {
        lock(&self.st).live.as_ref().map(|g| Generation {
            n: g.n,
            pid: u32::try_from(g.pid).unwrap_or(0),
            started_at: g.started_at.into(),
        })
    }

    fn claude_pid(&self) -> Option<i32> {
        lock(&self.st).live.as_ref().map(|g| g.pid)
    }

    fn active_harness(&self) -> Option<Harness> {
        lock(&self.st).live.as_ref().map(|g| g.harness)
    }

    fn restored(&self) -> bool {
        // set in `attach` right before `restore` runs, with no await between them
        self.ctx.get().is_some()
    }

    fn end_turn(&self, reason: String, deadline: Instant) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let open = self.with(Change::State, |st, fx| {
                st.release = Some(reason.clone());
                // a turn still being prepared is ended by step 5 (failed sandbox.lost) and spawns nothing more
                if let Some(s) = st.starting {
                    st.cancel_starting = Some(s);
                }
                let mut send = false;
                for t in [st.turn.as_mut(), st.queued.as_mut()].into_iter().flatten() {
                    if t.mark_interrupt(&self.cfg.clock) && t.handed {
                        send = true;
                    }
                }
                if send {
                    push_interrupt(st, fx);
                }
                let open = st.turn.is_some() || st.starting.is_some();
                if st.turn.is_some() {
                    st.set_run(RunKind::Stopping);
                }
                if st.live.as_ref().is_some_and(|g| g.harness != Harness::Antigravity) {
                    for id in st.tracker.event_ids() {
                        fx.push(Fx::Stdin(control::stop_task(&format!("stop-{}", Uuid::new_v4()), &id)));
                    }
                }
                open
            });
            if open {
                let ended = self
                    .wait_until(Some(deadline), |s| {
                        s.turn.is_none() && s.queued.is_none() && s.starting.is_none()
                    })
                    .await;
                if !ended {
                    let n = lock(&self.st).live.as_ref().map(|g| g.n);
                    if let Some(n) = n {
                        tracing::warn!("the interrupt did not end the turn in time: killed");
                        self.kill_gen(n, Why::Release).await;
                    }
                    // no generation (or it would not die), or a start still preparing: reported lost all the same
                    self.with(Change::State, |st, fx| {
                        while st.turn.is_some() {
                            let o = Outcome::Failed(error(DataCode::SandboxLost, format!("released: {reason}")));
                            self.end_turn_now(st, fx, o, false, None);
                        }
                        if let Some(s) = st.starting {
                            fx.push(Fx::Report(Item::state(
                                s,
                                end_report(
                                    ReportedState::Failed,
                                    Some(error(DataCode::SandboxLost, format!("released: {reason}"))),
                                ),
                            )));
                        }
                    });
                }
            }
        })
    }

    fn stop(&self, deadline: Instant) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.stop_poll();
            self.with(Change::State, |st, _| st.quiesced = true);
            // a start_turn or spawn in progress finishes (it refuses to start anything now) before the generation
            // is ended, so nothing it spawned outlives the release
            let _turn = self.cfg.clock.timeout_at(deadline, self.turn_lane.lock()).await;
            let _gen = self.cfg.clock.timeout_at(deadline, self.gen_lane.lock()).await;
            self.end_generation(Why::Release, deadline).await;
            if !self.reporter.drain(deadline).await {
                tracing::warn!("release: reports still unanswered at the deadline");
            }
            let hb = self.heartbeat();
            let _ = self
                .cfg
                .clock
                .timeout_at(deadline, self.reporter.calls().heartbeat(&hb))
                .await;
        })
    }

    fn quiesce(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.stop_poll();
            self.with(Change::State, |st, _| st.quiesced = true);
        })
    }

    fn resume(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.with(Change::State, |st, _| st.quiesced = false);
            if self.ctx().is_some() {
                self.start_poll();
            }
        })
    }

    fn oom_killed(&self) {
        self.with(Change::State, |st, _| {
            if let Some(g) = st.live.as_mut() {
                g.why = Some(Why::Oom);
            }
        });
    }

    fn tasks(&self) -> Vec<Value> {
        lock(&self.st)
            .tracker
            .tasks()
            .iter()
            .map(|t| {
                json!({"taskId": t.task_id, "toolUseId": t.tool_use_id, "type": t.kind,
                       "description": t.description, "nested": t.nested})
            })
            .collect()
    }

    fn send_user_file(
        &self,
        req: supervisor_api::local::SendUserFileRequest,
        fds: Vec<std::os::fd::OwnedFd>,
    ) -> BoxFuture<'_, Result<supervisor_api::local::SendUserFileReply, String>> {
        Box::pin(async move {
            let mut req = req;
            if req.tool_use_id.is_empty() {
                // the `send-file` command: its files go on the shell call that runs it. The harness writes the call
                // to its output before it runs the command, so the call is known here within moments.
                let deadline = self.cfg.clock.now() + SEND_FILE_CALL_WAIT;
                req.tool_use_id = loop {
                    let found = {
                        let mut st = lock(&self.st);
                        (!st.open_sends.is_empty()).then(|| st.open_sends.remove(0))
                    };
                    match found {
                        Some(id) => break id,
                        None if !self.wait_until(Some(deadline), |s| !s.open_sends.is_empty()).await => {
                            return Err(
                                "send-file sends once per shell command: run it as a command of its own, \
                                        with every file to send"
                                    .to_owned(),
                            );
                        }
                        None => {}
                    }
                };
            }
            crate::sent_files::send(&self.reporter, req, fds).await
        })
    }

    fn magpie_calls(&self) -> Option<magpie_api::client::SandboxCalls<'_>> {
        Some(self.reporter.calls())
    }

    fn waiting_on_the_person(&self, key: &str, waiting: bool) {
        // a command that waits on the person is the run's output: a held run is not silent while it waits; magpie
        // learns at once when the first wait begins or the last one ends (the list's needs-you mark)
        let flipped = self.with(Change::Progress, |st, _| {
            let now = self.cfg.clock.now();
            st.last_output_mono = now;
            let before = waiting_on_person(&st.person_waits, now);
            st.person_waits.retain(|_, until| *until > now);
            if waiting {
                st.person_waits
                    .insert(key.to_owned(), now + magpie_api::sandbox::PERSON_WAIT_WINDOW);
            } else {
                st.person_waits.remove(key);
            }
            before != waiting_on_person(&st.person_waits, now)
        });
        if flipped {
            self.heartbeat_now.notify_one();
        }
    }
}

/// Whether a command waits on the person: one of `waits` still counts at `now`.
fn waiting_on_person(waits: &HashMap<String, Instant>, now: Instant) -> bool {
    waits.values().any(|until| *until > now)
}

#[cfg(test)]
mod tests;

/// How long a `send-file` waits for the shell call that runs it to show in the harness's output.
const SEND_FILE_CALL_WAIT: Duration = Duration::from_secs(3);
