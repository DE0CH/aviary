//! Antigravity CLI (`agy acp --stdio --dangerously-skip-permissions`) JSON-RPC 2.0 protocol:
//! request builders, incoming notification/response parser, and background-task extraction.
//!
//! Pure logic only (no I/O); the driver in [`super::run`] owns the generation state and timers.

use base64::Engine as _;
use serde_json::{Value, json};

use crate::cc::prompt::ImageBlock;
use crate::cc::stream::{ResultMsg, TaskKind, TaskMsg};

/// Marker emitted by `agy` in tool output when `run_command`, `schedule`, or `run_workflow` continues asynchronously.
const BG_TASK_MARKER: &str = "Tool is running as a background task with task id:";

/// Built-in slash commands exposed by `agy` (everything else in `available_commands_update` is a workspace skill).
const BUILTIN_COMMANDS: &[&str] = &[
    "boost", "browser", "compact", "goal", "grill-me", "learn", "plan", "schedule", "swarm", "teamwork",
];

/// A JSON-RPC 2.0 error object returned by `agy acp`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcpError {
    pub code: i64,
    pub message: String,
}

/// One parsed line from `agy acp` stdout.
#[derive(Clone, Debug, PartialEq)]
pub enum AcpEvent {
    Response {
        id: u64,
        result: Result<Value, AcpError>,
    },
    MessageChunk {
        text: String,
    },
    ThoughtChunk {
        text: String,
    },
    ToolCall {
        id: String,
        name: String,
        title: String,
        status: String,
        input: Value,
    },
    ToolCallUpdate {
        id: String,
        name: String,
        title: String,
        status: String,
        input: Value,
        output_text: String,
    },
    Commands(Vec<magpie_api::sandbox::SlashCommand>),
    Usage {
        used: u64,
        size: u64,
    },
    Other(String),
}

/// Background-task state change derived from a completed `tool_call_update`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BgAction {
    Task(TaskMsg),
    ClearSubagents,
}

fn line(v: &Value) -> Vec<u8> {
    let mut out = serde_json::to_vec(v).unwrap_or_default();
    out.push(b'\n');
    out
}

/// JSON-RPC `initialize` request.
#[must_use]
pub fn initialize(id: u64) -> Vec<u8> {
    line(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "initialize",
        "params": {
            "protocolVersion": 1,
            "clientInfo": {"name": "aviary", "version": "1"},
        },
    }))
}

/// JSON-RPC `session/new` request.
#[must_use]
pub fn session_new(id: u64, cwd: &str) -> Vec<u8> {
    line(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "session/new",
        "params": {
            "cwd": cwd,
            "mcpServers": [],
        },
    }))
}

/// JSON-RPC `session/load` request.
#[must_use]
pub fn session_load(id: u64, session_id: &str, cwd: &str) -> Vec<u8> {
    line(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "session/load",
        "params": {
            "sessionId": session_id,
            "cwd": cwd,
            "mcpServers": [],
        },
    }))
}

/// JSON-RPC `session/set_model` request (switches model and/or effort in place).
#[must_use]
pub fn session_set_model(id: u64, session_id: &str, model_id: &str) -> Vec<u8> {
    line(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "session/set_model",
        "params": {
            "sessionId": session_id,
            "modelId": model_id,
        },
    }))
}

/// JSON-RPC `session/prompt` request with text and optional base64 images.
#[must_use]
pub fn session_prompt(id: u64, session_id: &str, text: &str, images: &[ImageBlock]) -> Vec<u8> {
    let mut blocks = Vec::with_capacity(images.len() + 1);
    if !text.is_empty() || images.is_empty() {
        blocks.push(json!({"type": "text", "text": text}));
    }
    for img in images {
        blocks.push(json!({
            "type": "image",
            "mimeType": img.media_type,
            "data": base64::engine::general_purpose::STANDARD.encode(&img.bytes),
        }));
    }
    line(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "session/prompt",
        "params": {
            "sessionId": session_id,
            "prompt": blocks,
        },
    }))
}

/// JSON-RPC `session/prompt` built from a Claude-shaped `message.content` value (string or `text`/`image` blocks).
#[must_use]
pub fn session_prompt_from_content(id: u64, session_id: &str, content: &Value) -> Vec<u8> {
    let blocks = match content {
        Value::String(s) => vec![json!({"type": "text", "text": s})],
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(t) = item.get("text").and_then(Value::as_str) {
                            out.push(json!({"type": "text", "text": t}));
                        }
                    }
                    Some("image") => {
                        if let Some(src) = item.get("source")
                            && let (Some(mime), Some(data)) = (
                                src.get("media_type").and_then(Value::as_str),
                                src.get("data").and_then(Value::as_str),
                            )
                        {
                            out.push(json!({
                                "type": "image",
                                "mimeType": mime,
                                "data": data,
                            }));
                        }
                    }
                    _ => {}
                }
            }
            if out.is_empty() {
                out.push(json!({"type": "text", "text": ""}));
            }
            out
        }
        other => vec![json!({"type": "text", "text": other.to_string()})],
    };
    line(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "session/prompt",
        "params": {
            "sessionId": session_id,
            "prompt": blocks,
        },
    }))
}

/// JSON-RPC `session/cancel` notification (cancels the running turn without killing `agy`).
#[must_use]
pub fn session_cancel(session_id: &str) -> Vec<u8> {
    line(&json!({
        "jsonrpc": "2.0",
        "method": "session/cancel",
        "params": {
            "sessionId": session_id,
        },
    }))
}

/// Extracts the JSON-RPC `id` from a serialized ACP request line (used for replay recovery).
#[must_use]
pub fn request_id(raw: &[u8]) -> Option<u64> {
    let v: Value = serde_json::from_slice(raw).ok()?;
    (v.get("jsonrpc").and_then(Value::as_str) == Some("2.0"))
        .then(|| v.get("id").and_then(Value::as_u64))
        .flatten()
}

/// Whether a tool call status indicates the tool invocation has finished.
#[must_use]
pub fn is_terminal_status(status: &str) -> bool {
    matches!(
        status.to_ascii_lowercase().as_str(),
        "completed" | "done" | "failed" | "error" | "cancelled" | "canceled"
    )
}

fn collect_text(v: &Value, out: &mut String) {
    match v {
        Value::String(s) => {
            if !s.is_empty() {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(s);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_text(item, out);
            }
        }
        Value::Object(map) => {
            for key in [
                "text",
                "output",
                "stdout",
                "stderr",
                "content",
                "message",
                "conversationId",
            ] {
                if let Some(child) = map.get(key) {
                    collect_text(child, out);
                }
            }
        }
        _ => {}
    }
}

fn slash_commands(list: &[Value]) -> Vec<magpie_api::sandbox::SlashCommand> {
    use magpie_api::sandbox::{COMMAND_DESCRIPTION_MAX, COMMANDS_MAX, SlashCommand};
    let text = |c: &Value, k: &str| c.get(k).and_then(Value::as_str).unwrap_or("").trim().to_owned();
    list.iter()
        .filter_map(|c| {
            let name = text(c, "name");
            if name.is_empty() || name.chars().count() > 200 {
                return None;
            }
            let description = text(c, "description");
            let argument_hint = c
                .get("input")
                .and_then(|i| i.get("hint"))
                .and_then(Value::as_str)
                .or_else(|| c.get("argumentHint").and_then(Value::as_str))
                .unwrap_or("")
                .trim()
                .chars()
                .take(200)
                .collect();
            Some(SlashCommand {
                skill: !BUILTIN_COMMANDS.contains(&name.as_str()),
                name,
                description: description
                    .lines()
                    .next()
                    .unwrap_or("")
                    .chars()
                    .take(COMMAND_DESCRIPTION_MAX)
                    .collect(),
                argument_hint,
            })
        })
        .take(COMMANDS_MAX)
        .collect()
}

/// Parses one JSON-RPC 2.0 line from `agy acp` stdout. Returns `None` for non-JSON-RPC lines.
#[must_use]
pub fn parse(raw: &[u8]) -> Option<AcpEvent> {
    let v: Value = serde_json::from_slice(raw).ok()?;
    if v.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return None;
    }
    if let Some(id) = v.get("id").and_then(Value::as_u64) {
        let result = if let Some(err) = v.get("error") {
            Err(AcpError {
                code: err.get("code").and_then(Value::as_i64).unwrap_or(-32000),
                message: err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("ACP error")
                    .to_owned(),
            })
        } else {
            Ok(v.get("result").cloned().unwrap_or(Value::Null))
        };
        return Some(AcpEvent::Response { id, result });
    }
    let method = v.get("method").and_then(Value::as_str)?;
    if method != "session/update" {
        return Some(AcpEvent::Other(method.to_owned()));
    }
    parse_session_update(v.get("params")?.get("update")?)
}

fn parse_session_update(update: &Value) -> Option<AcpEvent> {
    let kind = update.get("sessionUpdate").and_then(Value::as_str)?;
    let s = |k: &str| update.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
    let chunk_text = || {
        update
            .get("content")
            .and_then(|c| c.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    let tool_meta = || {
        let id = s("toolCallId");
        let title = s("title");
        let name = {
            let n = s("name");
            if n.is_empty() { title.clone() } else { n }
        };
        let status = s("status");
        let input = update
            .get("args")
            .or_else(|| update.get("rawInput"))
            .cloned()
            .unwrap_or(Value::Null);
        (id, name, title, status, input)
    };
    match kind {
        "agent_message_chunk" => Some(AcpEvent::MessageChunk { text: chunk_text() }),
        "agent_thought_chunk" => Some(AcpEvent::ThoughtChunk { text: chunk_text() }),
        "tool_call" => {
            let (id, name, title, status, input) = tool_meta();
            Some(AcpEvent::ToolCall {
                id,
                name,
                title,
                status,
                input,
            })
        }
        "tool_call_update" => {
            let (id, name, title, status, input) = tool_meta();
            let mut output_text = String::new();
            if let Some(raw_out) = update.get("rawOutput") {
                collect_text(raw_out, &mut output_text);
            }
            if output_text.is_empty()
                && let Some(content) = update.get("content")
            {
                collect_text(content, &mut output_text);
            }
            Some(AcpEvent::ToolCallUpdate {
                id,
                name,
                title,
                status,
                input,
                output_text,
            })
        }
        "available_commands_update" => {
            let cmds = update
                .get("availableCommands")
                .and_then(Value::as_array)
                .map_or_else(Vec::new, |a| slash_commands(a));
            Some(AcpEvent::Commands(cmds))
        }
        "usage_update" => Some(AcpEvent::Usage {
            used: update.get("used").and_then(Value::as_u64).unwrap_or(0),
            size: update.get("size").and_then(Value::as_u64).unwrap_or(0),
        }),
        other => Some(AcpEvent::Other(other.to_owned())),
    }
}

/// Converts a `session/prompt` JSON-RPC response into the driver's [`ResultMsg`].
#[must_use]
pub fn result_msg(res: &Result<Value, AcpError>, context_window: Option<u64>, context_used: Option<u64>) -> ResultMsg {
    match res {
        Ok(v) => {
            let stop_reason = v.get("stopReason").and_then(Value::as_str).map(str::to_owned);
            let usage = v
                .get("usage")
                .map(|u| {
                    let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
                    let input_tokens = n("inputTokens");
                    magpie_api::sandbox::Usage {
                        input_tokens: if input_tokens > 0 {
                            input_tokens
                        } else {
                            context_used.unwrap_or(0)
                        },
                        output_tokens: n("outputTokens"),
                        cache_read_input_tokens: n("cachedReadTokens"),
                        cache_creation_input_tokens: n("cachedWriteTokens"),
                        context_window,
                    }
                })
                .or_else(|| {
                    context_window.map(|cw| magpie_api::sandbox::Usage {
                        input_tokens: context_used.unwrap_or(0),
                        output_tokens: 0,
                        cache_read_input_tokens: 0,
                        cache_creation_input_tokens: 0,
                        context_window: Some(cw),
                    })
                });
            ResultMsg {
                subtype: "success".into(),
                is_error: false,
                result: None,
                stop_reason,
                usage,
                duration_ms: None,
            }
        }
        Err(e) => ResultMsg {
            subtype: format!("acp_error_{}", e.code),
            is_error: true,
            result: Some(e.message.clone()),
            stop_reason: None,
            usage: context_window.map(|cw| magpie_api::sandbox::Usage {
                input_tokens: context_used.unwrap_or(0),
                output_tokens: 0,
                cache_read_input_tokens: 0,
                cache_creation_input_tokens: 0,
                context_window: Some(cw),
            }),
            duration_ms: None,
        },
    }
}

fn token_after(haystack: &str, marker: &str) -> Option<String> {
    let idx = haystack.find(marker)?;
    let rest = haystack[idx + marker.len()..].trim_start();
    let tok = rest
        .split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | ')' | '}'))
        .next()
        .unwrap_or("")
        .trim_end_matches('.');
    (!tok.is_empty()).then(|| tok.to_owned())
}

fn task_description(name: &str, title: &str, input: &Value) -> String {
    for k in [
        "toolSummary",
        "Role",
        "Description",
        "Prompt",
        "CommandLine",
        "TypeName",
    ] {
        if let Some(s) = input.get(k).and_then(Value::as_str).map(str::trim)
            && !s.is_empty()
        {
            return s.lines().next().unwrap_or(s).chars().take(120).collect();
        }
    }
    if !title.trim().is_empty() {
        return title.trim().chars().take(120).collect();
    }
    name.to_owned()
}

fn manage_task_event(tool_call_id: &str, input: &Value, output_text: &str) -> Vec<BgAction> {
    let action = input.get("Action").and_then(Value::as_str).unwrap_or("");
    let Some(tid) = input.get("TaskId").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    let end_status = match action {
        "kill" => Some("killed"),
        "status" => {
            if output_text.contains("Status: DONE") {
                Some("completed")
            } else if output_text.contains("Status: KILLED") {
                Some("killed")
            } else if output_text.contains("Status: CANCELLED") || output_text.contains("Status: CANCELED") {
                Some("cancelled")
            } else if output_text.contains("Status: FAILED") || output_text.contains("Status: ERROR") {
                Some("failed")
            } else {
                None
            }
        }
        _ => None,
    };
    end_status
        .map(|st| {
            vec![BgAction::Task(TaskMsg {
                kind: TaskKind::Updated,
                task_id: tid.to_owned(),
                tool_use_id: Some(tool_call_id.to_owned()),
                task_type: None,
                description: None,
                workflow_name: None,
                status: Some(st.to_owned()),
                summary: None,
                output_file: None,
            })]
        })
        .unwrap_or_default()
}

/// Extracts background-task lifecycle events from a finished ACP `tool_call_update`.
#[must_use]
pub fn bg_task_events(
    name: &str,
    tool_call_id: &str,
    title: &str,
    status: &str,
    input: &Value,
    output_text: &str,
) -> Vec<BgAction> {
    if !is_terminal_status(status) {
        return Vec::new();
    }
    let is_daemon = input.get("IsDaemon").and_then(Value::as_bool) == Some(true);
    if !is_daemon && let Some(task_id) = token_after(output_text, BG_TASK_MARKER) {
        return vec![BgAction::Task(TaskMsg {
            kind: TaskKind::Started,
            task_id,
            tool_use_id: Some(tool_call_id.to_owned()),
            task_type: Some(name.to_owned()),
            description: Some(task_description(name, title, input)),
            workflow_name: None,
            status: Some("running".into()),
            summary: None,
            output_file: None,
        })];
    }
    match name {
        "invoke_subagent" => {
            let task_id = token_after(output_text, "conversationId")
                .or_else(|| token_after(output_text, "Conversation ID:"))
                .map(|s| s.trim_start_matches([':', '"', ' ']).to_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| tool_call_id.to_owned());
            vec![BgAction::Task(TaskMsg {
                kind: TaskKind::Started,
                task_id,
                tool_use_id: Some(tool_call_id.to_owned()),
                task_type: Some("subagent".into()),
                description: Some(task_description(name, title, input)),
                workflow_name: None,
                status: Some("running".into()),
                summary: None,
                output_file: None,
            })]
        }
        "manage_task" => manage_task_event(tool_call_id, input, output_text),
        "manage_subagents" => match input.get("Action").and_then(Value::as_str) {
            Some("kill") => input
                .get("ConversationIds")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(|cid| {
                    BgAction::Task(TaskMsg {
                        kind: TaskKind::Updated,
                        task_id: cid.to_owned(),
                        tool_use_id: Some(tool_call_id.to_owned()),
                        task_type: Some("subagent".into()),
                        description: None,
                        workflow_name: None,
                        status: Some("killed".into()),
                        summary: None,
                        output_file: None,
                    })
                })
                .collect(),
            Some("kill_all") => vec![BgAction::ClearSubagents],
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_valid_jsonrpc_requests() {
        let init: Value = serde_json::from_slice(&initialize(1)).unwrap();
        assert_eq!(init["jsonrpc"], "2.0");
        assert_eq!(init["id"], 1);
        assert_eq!(init["method"], "initialize");
        assert_eq!(init["params"]["protocolVersion"], 1);

        let sn: Value = serde_json::from_slice(&session_new(2, "/workspace")).unwrap();
        assert_eq!(sn["method"], "session/new");
        assert_eq!(sn["params"]["cwd"], "/workspace");

        let sl: Value = serde_json::from_slice(&session_load(3, "sid-1", "/workspace")).unwrap();
        assert_eq!(sl["method"], "session/load");
        assert_eq!(sl["params"]["sessionId"], "sid-1");

        let sm: Value = serde_json::from_slice(&session_set_model(4, "sid-1", "gemini-4-neon-xhigh")).unwrap();
        assert_eq!(sm["method"], "session/set_model");
        assert_eq!(sm["params"]["modelId"], "gemini-4-neon-xhigh");

        let sp_bytes = session_prompt(
            5,
            "sid-1",
            "look at this",
            &[ImageBlock {
                media_type: "image/png".into(),
                bytes: vec![1, 2, 3],
            }],
        );
        assert_eq!(request_id(&sp_bytes), Some(5));
        let sp: Value = serde_json::from_slice(&sp_bytes).unwrap();
        assert_eq!(
            sp["params"]["prompt"][0],
            json!({"type": "text", "text": "look at this"})
        );
        assert_eq!(
            sp["params"]["prompt"][1],
            json!({"type": "image", "mimeType": "image/png", "data": "AQID"})
        );

        let from_claude = session_prompt_from_content(
            6,
            "sid-1",
            &json!([
                {"type": "text", "text": "hi"},
                {"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": "AA=="}}
            ]),
        );
        let fc: Value = serde_json::from_slice(&from_claude).unwrap();
        assert_eq!(fc["params"]["prompt"][1]["mimeType"], "image/jpeg");
        assert_eq!(fc["params"]["prompt"][1]["data"], "AA==");

        let cancel: Value = serde_json::from_slice(&session_cancel("sid-1")).unwrap();
        assert_eq!(cancel["method"], "session/cancel");
        assert!(cancel.get("id").is_none());
    }

    #[test]
    fn parses_acp_responses_and_updates() {
        assert_eq!(parse(br#"{"type":"keep_alive"}"#), None);

        let resp = parse(
            br#"{"jsonrpc":"2.0","id":4,"result":{"stopReason":"end_turn","usage":{"inputTokens":100,"outputTokens":20,"cachedReadTokens":50,"cachedWriteTokens":5}}}"#,
        )
        .unwrap();
        let AcpEvent::Response { id: 4, result: Ok(v) } = resp else {
            panic!("expected ok response")
        };
        let r = result_msg(&Ok(v), Some(1_048_576), Some(500));
        assert_eq!(r.usage.unwrap().context_window, Some(1_048_576));

        // When session/prompt omits "usage", context_window and context_used from usage_update still flow through.
        let r2 = result_msg(&Ok(json!({"stopReason": "end_turn"})), Some(1_048_576), Some(12_345));
        let u2 = r2.usage.unwrap();
        assert_eq!(u2.context_window, Some(1_048_576));
        assert_eq!(u2.input_tokens, 12_345);
        assert!(!r.is_error);
        assert_eq!(r.stop_reason.as_deref(), Some("end_turn"));
        let u = r.usage.unwrap();
        assert_eq!(
            (
                u.input_tokens,
                u.output_tokens,
                u.cache_read_input_tokens,
                u.cache_creation_input_tokens,
                u.context_window
            ),
            (100, 20, 50, 5, Some(1_048_576))
        );

        let err = parse(br#"{"jsonrpc":"2.0","id":2,"error":{"code":-32002,"message":"not found"}}"#).unwrap();
        assert!(matches!(
            err,
            AcpEvent::Response {
                id: 2,
                result: Err(AcpError { code: -32002, .. })
            }
        ));

        assert_eq!(
            parse(
                br#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hello"}}}}"#
            ),
            Some(AcpEvent::MessageChunk { text: "hello".into() })
        );
        assert_eq!(
            parse(
                br#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"usage_update","used":12000,"size":1048576}}}"#
            ),
            Some(AcpEvent::Usage {
                used: 12000,
                size: 1_048_576
            })
        );
        let cmds = parse(
            br#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"goal","description":"Run goal"},{"name":"jarvis4","description":"Jarvis 4 skill\nLine 2"}]}}}"#,
        )
        .unwrap();
        let AcpEvent::Commands(cmds) = cmds else {
            panic!("expected commands")
        };
        assert_eq!(cmds.len(), 2);
        assert!(!cmds[0].skill);
        assert!(cmds[1].skill);
        assert_eq!(cmds[1].description, "Jarvis 4 skill");
    }

    #[test]
    fn tracks_background_tasks_and_ignores_daemons() {
        let started = bg_task_events(
            "run_command",
            "call_1",
            "sleep 10",
            "completed",
            &json!({"CommandLine": "sleep 10", "toolSummary": "Sleep task"}),
            "Tool is running as a background task with task id: conv-1/task-9\nTask Description: sleep 10",
        );
        assert_eq!(started.len(), 1);
        let BgAction::Task(t) = &started[0] else {
            panic!("expected task")
        };
        assert_eq!(t.kind, TaskKind::Started);
        assert_eq!(t.task_id, "conv-1/task-9");
        assert_eq!(t.description.as_deref(), Some("Sleep task"));

        // Daemon commands do not hold the turn in agy acp
        let daemon = bg_task_events(
            "run_command",
            "call_2",
            "dev server",
            "completed",
            &json!({"CommandLine": "npm run dev", "IsDaemon": true}),
            "Tool is running as a background task with task id: conv-1/task-10",
        );
        assert_eq!(daemon, Vec::new());

        let killed = bg_task_events(
            "manage_task",
            "call_3",
            "manage_task",
            "completed",
            &json!({"Action": "kill", "TaskId": "conv-1/task-9"}),
            "Killed",
        );
        assert!(matches!(
            killed.as_slice(),
            [BgAction::Task(TaskMsg {
                kind: TaskKind::Updated,
                task_id,
                status: Some(st),
                ..
            })] if task_id == "conv-1/task-9" && st == "killed"
        ));

        let done = bg_task_events(
            "manage_task",
            "call_4",
            "manage_task",
            "completed",
            &json!({"Action": "status", "TaskId": "conv-1/task-9"}),
            "Task: conv-1/task-9\nStatus: DONE\n",
        );
        assert!(matches!(
            done.as_slice(),
            [BgAction::Task(TaskMsg {
                kind: TaskKind::Updated,
                status: Some(st),
                ..
            })] if st == "completed"
        ));
    }
}
