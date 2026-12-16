//! Pluggable harness layer: encapsulates every per-harness difference (Claude Code, Qwen Code, Antigravity, and any
//! future harness) behind [`HarnessAdapter`] so adding a new harness requires implementing one self-contained adapter
//! without scattering `match h` branches or modifying `memguard`/`pigeon`/SQL schemas.

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;

pub use aviary_core::harness::Harness;

use crate::memguard::ProcInfo;

/// Shared context passed to [`HarnessAdapter::prepare_managed`] before launching a harness generation.
/// Adding a new harness only requires implementing `prepare_managed` against this struct (zero `run.rs` branches).
#[derive(Clone)]
pub struct ManagedLaunchContext {
    pub claude_managed_dir: PathBuf,
    pub qwen_managed_dir: PathBuf,
    pub home: PathBuf,
    pub project_dir: PathBuf,
    pub workspace: PathBuf,
    pub uid: u32,
    pub gid: u32,
    pub claude: hermit_api::sandbox_surface::Claude,
    pub models: gateway_api::models::Models,
    /// Composed overridable instructions (Personal + `/project/{AGENTS,MEMORY}.md` + `/workspace/{AGENTS,CLAUDE}.md`)
    /// plus shell helper notes (`send-file`, `ask`, turn release).
    pub extra_instructions: String,
    pub oauth_token: Option<String>,
    pub use_gemini_api: bool,
}

impl std::fmt::Debug for ManagedLaunchContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ManagedLaunchContext")
            .field("home", &self.home)
            .field("project_dir", &self.project_dir)
            .field("workspace", &self.workspace)
            .field("use_gemini_api", &self.use_gemini_api)
            .finish_non_exhaustive()
    }
}

/// Pluggable contract for a coding-agent harness running inside a sandbox.
pub trait HarnessAdapter: Send + Sync {
    /// Wire slug (`claude`, `qwen`, `antigravity`, ...).
    fn slug(&self) -> &'static str;
    /// Main transcript path relative to the FUSE home mount (`<slug>/...`).
    fn main_transcript(&self, session: &str) -> String;
    /// Slash command that triggers conversation compaction.
    fn compact_command(&self) -> &'static str;
    /// Tool name used to ask the person a question.
    fn ask_tool(&self) -> &'static str;
    /// Whether transcript JSONL lines carry the same UUIDs as stdout messages.
    fn lines_carry_stdout_uuids(&self) -> bool;
    /// Shell tool names + input fields that may invoke `send-file`.
    fn runs_send_file(&self, tu: &crate::cc::stream::ToolUse) -> bool;
    /// Process `comm` names belonging to this harness's core daemon/wrapper tree (Tier-2 OOM protection).
    /// Subprocesses spawned by tool calls (e.g. `bash`, `cargo`, `rustc`, `python3`) are NOT listed here so
    /// Tier-1 OOM always kills tool calls before touching the agent loop.
    fn core_process_comms(&self) -> &'static [&'static str];
    /// Materializes this harness's managed settings, instructions, and merged org+personal skills before launch.
    ///
    /// # Errors
    /// Any filesystem error while writing managed files.
    fn prepare_managed(&self, _ctx: &ManagedLaunchContext) -> std::io::Result<()> {
        Ok(())
    }

    /// Walks the process tree rooted at `root_pid` and returns all Tier-2 protected core PIDs for this harness:
    /// `root_pid` itself plus any direct/transitive child whose `comm` matches [`Self::core_process_comms`] and
    /// lives in the same process group (or is a daemon child directly spawned by a protected core process).
    fn collect_core_pids(&self, root_pid: i32, procs: &[ProcInfo]) -> Vec<i32> {
        let comms = self.core_process_comms();
        let mut protected = Vec::new();
        let mut seen = HashSet::new();
        let mut queue = VecDeque::new();
        if procs.iter().any(|p| p.pid == root_pid) {
            seen.insert(root_pid);
            protected.push(root_pid);
            queue.push_back(root_pid);
        }
        while let Some(parent) = queue.pop_front() {
            for p in procs {
                if p.ppid == parent
                    && !seen.contains(&p.pid)
                    && comms.iter().any(|c| p.comm == *c || p.comm.starts_with(c))
                {
                    seen.insert(p.pid);
                    protected.push(p.pid);
                    queue.push_back(p.pid);
                }
            }
        }
        protected
    }
}

/// Adapter for Claude Code.
#[derive(Debug)]
pub struct ClaudeAdapter;

impl HarnessAdapter for ClaudeAdapter {
    fn slug(&self) -> &'static str {
        "claude"
    }
    fn main_transcript(&self, session: &str) -> String {
        format!("claude/projects/-workspace/{session}.jsonl")
    }
    fn compact_command(&self) -> &'static str {
        "/compact"
    }
    fn ask_tool(&self) -> &'static str {
        "AskUserQuestion"
    }
    fn lines_carry_stdout_uuids(&self) -> bool {
        true
    }
    fn runs_send_file(&self, _tu: &crate::cc::stream::ToolUse) -> bool {
        false
    }
    fn core_process_comms(&self) -> &'static [&'static str] {
        &["claude", "node"]
    }
    fn prepare_managed(&self, ctx: &ManagedLaunchContext) -> std::io::Result<()> {
        let mut claude = ctx.claude.clone();
        claude.personal_skills = crate::cc::managed::all_harness_skills(&ctx.claude, &ctx.project_dir, &ctx.workspace);
        crate::cc::managed::write(&ctx.claude_managed_dir, &claude)
    }
}

/// Adapter for Qwen Code.
#[derive(Debug)]
pub struct QwenAdapter;

impl HarnessAdapter for QwenAdapter {
    fn slug(&self) -> &'static str {
        "qwen"
    }
    fn main_transcript(&self, session: &str) -> String {
        format!("qwen/projects/-workspace/chats/{session}.jsonl")
    }
    fn compact_command(&self) -> &'static str {
        "/compress"
    }
    fn ask_tool(&self) -> &'static str {
        "ask_user_question"
    }
    fn lines_carry_stdout_uuids(&self) -> bool {
        false
    }
    fn runs_send_file(&self, tu: &crate::cc::stream::ToolUse) -> bool {
        tu.name == "run_shell_command"
            && tu
                .input
                .get("command")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|c| c.contains(SEND_FILE))
    }
    fn core_process_comms(&self) -> &'static [&'static str] {
        &["qwen", "node"]
    }
    fn prepare_managed(&self, ctx: &ManagedLaunchContext) -> std::io::Result<()> {
        let mut claude = ctx.claude.clone();
        claude.personal_skills = crate::cc::managed::all_harness_skills(&ctx.claude, &ctx.project_dir, &ctx.workspace);
        crate::cc::managed::write_qwen(&ctx.qwen_managed_dir, &claude, &ctx.models, &ctx.models.default)
    }
}

/// Adapter for Google Antigravity CLI (`agy`).
#[derive(Debug)]
pub struct AntigravityAdapter;

impl HarnessAdapter for AntigravityAdapter {
    fn slug(&self) -> &'static str {
        "antigravity"
    }
    fn main_transcript(&self, session: &str) -> String {
        format!("antigravity/brain/{session}/.system_generated/logs/transcript_full.jsonl")
    }
    fn compact_command(&self) -> &'static str {
        "/compact"
    }
    fn ask_tool(&self) -> &'static str {
        "ask_question"
    }
    fn lines_carry_stdout_uuids(&self) -> bool {
        false
    }
    fn runs_send_file(&self, tu: &crate::cc::stream::ToolUse) -> bool {
        tu.name == "run_command"
            && tu
                .input
                .get("CommandLine")
                .or_else(|| tu.input.get("command"))
                .and_then(serde_json::Value::as_str)
                .is_some_and(|c| c.contains(SEND_FILE))
    }
    fn core_process_comms(&self) -> &'static [&'static str] {
        &["agy", "antigravity", "language_server", "node"]
    }
    fn prepare_managed(&self, ctx: &ManagedLaunchContext) -> std::io::Result<()> {
        let mut claude = ctx.claude.clone();
        claude.personal_skills = crate::cc::managed::all_harness_skills(&ctx.claude, &ctx.project_dir, &ctx.workspace);
        crate::cc::managed::write_antigravity_with_provider(
            &ctx.home,
            &ctx.workspace,
            ctx.uid,
            ctx.gid,
            &claude,
            &ctx.extra_instructions,
            ctx.use_gemini_api,
        )?;
        crate::cc::managed::write_antigravity_oauth_token(&ctx.home, ctx.uid, ctx.gid, ctx.oauth_token.as_deref())
    }
}

static CLAUDE: ClaudeAdapter = ClaudeAdapter;
static QWEN: QwenAdapter = QwenAdapter;
static ANTIGRAVITY: AntigravityAdapter = AntigravityAdapter;

/// Returns the [`HarnessAdapter`] for `h`.
#[must_use]
pub fn adapter(h: Harness) -> &'static dyn HarnessAdapter {
    match h {
        Harness::Claude => &CLAUDE,
        Harness::Qwen => &QWEN,
        Harness::Antigravity => &ANTIGRAVITY,
    }
}

/// The main transcript of `session`, as a path of the mount (the harness's home first).
#[must_use]
pub fn main_transcript(h: Harness, session: &str) -> String {
    adapter(h).main_transcript(session)
}

/// The keeper's name for the harness's process (what the start sequence finds of a previous supervisor).
#[must_use]
pub const fn process_name(h: Harness) -> &'static str {
    h.as_str()
}

/// The harness of a process name the keeper lists.
#[must_use]
pub fn of_process(name: &str) -> Option<Harness> {
    Harness::parse(name)
}

/// The slash command that compacts the conversation.
#[must_use]
pub fn compact_command(h: Harness) -> &'static str {
    adapter(h).compact_command()
}

/// The tool that asks the person a question.
#[must_use]
pub fn ask_tool(h: Harness) -> &'static str {
    adapter(h).ask_tool()
}

/// Whether the harness's transcript lines carry the uuids its stdout messages show.
#[must_use]
pub fn lines_carry_stdout_uuids(h: Harness) -> bool {
    adapter(h).lines_carry_stdout_uuids()
}

/// The command that sends files to the person from a shell (Qwen Code and Antigravity, which have no `SendUserFile` tool).
pub const SEND_FILE: &str = "send-file";

/// Whether a tool call is a shell command that runs [`SEND_FILE`].
#[must_use]
pub fn runs_send_file(tu: &crate::cc::stream::ToolUse) -> bool {
    Harness::ALL.into_iter().any(|h| adapter(h).runs_send_file(tu))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_harness_has_its_transcript_and_its_names() {
        assert_eq!(
            main_transcript(Harness::Claude, "s"),
            "claude/projects/-workspace/s.jsonl"
        );
        assert_eq!(
            main_transcript(Harness::Qwen, "s"),
            "qwen/projects/-workspace/chats/s.jsonl"
        );
        assert_eq!(
            main_transcript(Harness::Antigravity, "s"),
            "antigravity/brain/s/.system_generated/logs/transcript_full.jsonl"
        );
        for h in Harness::ALL {
            assert_eq!(of_process(process_name(h)), Some(h));
            // a transcript is a file of the harness's own home
            assert!(main_transcript(h, "s").starts_with(&format!("{h}/")));
            assert_eq!(adapter(h).slug(), h.as_str());
        }
        assert_eq!(of_process("dockerd"), None);
        assert_eq!(compact_command(Harness::Qwen), "/compress");
        assert_eq!(compact_command(Harness::Antigravity), "/compact");
        assert_eq!(ask_tool(Harness::Qwen), "ask_user_question");
        assert_eq!(ask_tool(Harness::Antigravity), "ask_question");
        assert!(
            lines_carry_stdout_uuids(Harness::Claude)
                && !lines_carry_stdout_uuids(Harness::Qwen)
                && !lines_carry_stdout_uuids(Harness::Antigravity)
        );
        let call = |name: &str, command: &str| crate::cc::stream::ToolUse {
            id: "c1".into(),
            name: name.into(),
            input: serde_json::json!({"command": command}),
        };
        assert!(runs_send_file(&call("run_shell_command", "cd out && send-file a.mp4")));
        assert!(runs_send_file(&crate::cc::stream::ToolUse {
            id: "c2".into(),
            name: "run_command".into(),
            input: serde_json::json!({"CommandLine": "send-file out.png"}),
        }));
        assert!(!runs_send_file(&call("run_shell_command", "ls out")));
        assert!(!runs_send_file(&call("Bash", "send-file a.mp4")));
    }

    #[test]
    fn pluggable_stub_adapter_works_with_memguard_without_core_edits() {
        struct DeepSeekStubAdapter;
        impl HarnessAdapter for DeepSeekStubAdapter {
            fn slug(&self) -> &'static str {
                "deepseek"
            }
            fn main_transcript(&self, session: &str) -> String {
                format!("deepseek/sessions/{session}.jsonl")
            }
            fn compact_command(&self) -> &'static str {
                "/compact"
            }
            fn ask_tool(&self) -> &'static str {
                "ask_user"
            }
            fn lines_carry_stdout_uuids(&self) -> bool {
                false
            }
            fn runs_send_file(&self, _tu: &crate::cc::stream::ToolUse) -> bool {
                false
            }
            fn core_process_comms(&self) -> &'static [&'static str] {
                &["deepseek-cli", "deepseek-daemon"]
            }
        }
        let stub = DeepSeekStubAdapter;
        let procs = vec![
            ProcInfo {
                pid: 100,
                ppid: 40,
                pgid: 100,
                comm: "deepseek-cli".into(),
                rss: 80 * 1024 * 1024,
            },
            ProcInfo {
                pid: 101,
                ppid: 100,
                pgid: 100,
                comm: "deepseek-daemon".into(),
                rss: 450 * 1024 * 1024,
            },
            ProcInfo {
                pid: 200,
                ppid: 101,
                pgid: 200,
                comm: "cargo".into(),
                rss: 40 * 1024 * 1024,
            },
        ];
        let core = stub.collect_core_pids(100, &procs);
        assert_eq!(core, vec![100, 101]);
        assert_eq!(stub.main_transcript("abc"), "deepseek/sessions/abc.jsonl");
    }
}
