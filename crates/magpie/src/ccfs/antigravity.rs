//! Antigravity CLI (`agy`) transcript lines in the shape the rest of magpie reads (the one Claude Code writes):
//! a main transcript under `antigravity/` is `agy`'s (`brain/<id>/.system_generated/logs/transcript.jsonl`), and
//! each of its lines is turned into that shape here before it is classified, so one classifier and one projection
//! serve every harness. The stored line is not touched.
//!
//! | Antigravity (`transcript.jsonl`) | here |
//! |---|---|
//! | `type: "USER_INPUT"` | `user`, `message.content[]` `text` block (unwrapping `<USER_REQUEST>…</USER_REQUEST>`) |
//! | `type: "PLANNER_RESPONSE"` | `assistant`, `thinking`, `text` and `tool_use` blocks; `tool_calls[i]` gets id `agy-step-{step_index + 1 + i}`; `message.model` from `model`, `message.usage` from `input_tokens`/`output_tokens`/`cache_read_tokens` |
//! | `type: "GENERIC"` | `user` with one `tool_result` block whose `tool_use_id` is `agy-step-{step_index}` |
//! | `type: "SYSTEM_MESSAGE"` (background task completion `.../task-{N}`) | `user` with one `tool_result` block whose `tool_use_id` is `agy-step-{N}` |
//! | other `SYSTEM_MESSAGE` and anything else | nothing: internal |

use serde_json::{Map, Value, json};

/// Whether a main transcript path is Antigravity's.
#[must_use]
pub fn is_antigravity(main: Option<&str>) -> bool {
    main.is_some_and(|p| p.starts_with("antigravity/"))
}

/// Unwraps `<USER_REQUEST>…</USER_REQUEST>` when `agy` wrapped the prompt, leaving plain prompts as-is.
fn unwrap_user_request(raw: &str) -> String {
    const OPEN: &str = "<USER_REQUEST>";
    const CLOSE: &str = "</USER_REQUEST>";
    if let Some(start) = raw.find(OPEN) {
        let rest = &raw[start + OPEN.len()..];
        if let Some(end) = rest.find(CLOSE) {
            return rest[..end].trim().to_owned();
        }
    }
    raw.trim().to_owned()
}

/// `agy`'s `transcript.jsonl` stores each tool parameter as a JSON-encoded string (e.g. `{"Path": "\"/a\""}`)
/// and uses `PascalCase` keys (`CommandLine`, `Path`, `Content`, `Target`, `Replacement`); decode JSON strings
/// and map those keys to the common names pigeon's tool cards read.
fn decode_args(args: &Value) -> Value {
    let Some(obj) = args.as_object() else {
        return json!({});
    };
    let mut out = Map::with_capacity(obj.len());
    for (k, v) in obj {
        let decoded = v
            .as_str()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .unwrap_or_else(|| v.clone());
        let key = match k.as_str() {
            "CommandLine" => "command",
            "Path" => "file_path",
            "Content" => "content",
            "Target" => "old_string",
            "Replacement" => "new_string",
            "toolSummary" => "description",
            other => other,
        };
        out.insert(key.to_owned(), decoded);
    }
    Value::Object(out)
}

/// Extracts the originating step index `N` from a background task completion `SYSTEM_MESSAGE`
/// (`sender=<conv>/task-<N>` or `Task id "<conv>/task-<N>"`).
fn task_step_from_system(raw: &str) -> Option<u64> {
    for needle in ["/task-", "task-"] {
        let mut rest = raw;
        while let Some(idx) = rest.find(needle) {
            let after = &rest[idx + needle.len()..];
            let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
            if !digits.is_empty()
                && let Ok(n) = digits.parse::<u64>()
            {
                let next = after.as_bytes().get(digits.len()).copied();
                if next.is_none_or(|b| matches!(b, b' ' | b'"' | b'\'' | b'\n' | b'\r' | b',' | b')')) {
                    return Some(n);
                }
            }
            rest = after;
        }
    }
    None
}

fn text_or_blob(v: Option<&Value>) -> Option<Value> {
    match v {
        Some(Value::String(s)) if !s.is_empty() => Some(Value::String(s.clone())),
        Some(t) if t.get("$blob").is_some() => Some(t.clone()),
        _ => None,
    }
}

fn fill_planner_response(line: &Value, step: u64, out: &mut Map<String, Value>) -> Option<()> {
    let mut content = Vec::new();
    if let Some(t) = text_or_blob(line.get("thinking")) {
        content.push(json!({"type": "thinking", "thinking": t}));
    }
    if let Some(t) = text_or_blob(line.get("content")) {
        content.push(json!({"type": "text", "text": t}));
    }
    if let Some(calls) = line.get("tool_calls").and_then(Value::as_array) {
        for (i, tc) in calls.iter().enumerate() {
            let Some(name) = tc.get("name").and_then(Value::as_str) else {
                continue;
            };
            let id = format!("agy-step-{}", step + 1 + i as u64);
            let input = tc.get("args").map_or_else(|| json!({}), decode_args);
            content.push(json!({
                "type": "tool_use",
                "id": id,
                "name": name,
                "input": input,
            }));
        }
    }
    if content.is_empty() {
        return None;
    }
    let uuid = format!("agy-step-{step}");
    let mut message = Map::new();
    message.insert("id".into(), uuid.clone().into());
    message.insert("role".into(), "assistant".into());
    if let Some(model) = line.get("model") {
        message.insert("model".into(), model.clone());
    }
    message.insert("content".into(), content.into());
    let input_tokens = line.get("input_tokens").and_then(Value::as_u64);
    let output_tokens = line.get("output_tokens").and_then(Value::as_u64);
    let cache_read = line.get("cache_read_tokens").and_then(Value::as_u64).unwrap_or(0);
    if input_tokens.is_some() || output_tokens.is_some() {
        message.insert(
            "usage".into(),
            json!({
                "input_tokens": input_tokens.unwrap_or(0),
                "output_tokens": output_tokens.unwrap_or(0),
                "cache_read_input_tokens": cache_read,
            }),
        );
    }
    out.insert("type".into(), "assistant".into());
    out.insert("uuid".into(), uuid.into());
    out.insert("message".into(), message.into());
    Some(())
}

/// The line in the common shape, or `None` when it is internal.
#[must_use]
pub fn normalise(line: &Value) -> Option<Value> {
    let kind = line.get("type")?.as_str()?;
    let step = line.get("step_index")?.as_u64()?;
    let mut out = Map::new();
    if let Some(ts) = line.get("created_at") {
        out.insert("timestamp".into(), ts.clone());
    }
    match kind {
        "USER_INPUT" => {
            let block_text = match line.get("content") {
                Some(Value::String(s)) => {
                    let text = unwrap_user_request(s);
                    if text.is_empty() {
                        return None;
                    }
                    Value::String(text)
                }
                Some(t) if t.get("$blob").is_some() => t.clone(),
                _ => return None,
            };
            out.insert("type".into(), "user".into());
            out.insert("uuid".into(), format!("agy-step-{step}").into());
            out.insert(
                "message".into(),
                json!({"role": "user", "content": [{"type": "text", "text": block_text}]}),
            );
        }
        "PLANNER_RESPONSE" => fill_planner_response(line, step, &mut out)?,
        "GENERIC" => {
            let is_error = line.get("status").and_then(Value::as_str).is_some_and(|s| s == "ERROR");
            let mut content = Vec::new();
            match line.get("content") {
                Some(Value::String(s)) if s.is_empty() => {}
                Some(t @ Value::String(_)) => content.push(json!({"type": "text", "text": t})),
                Some(t) if t.get("$blob").is_some() => content.push(json!({"type": "text", "text": t})),
                Some(Value::Null) | None => {}
                Some(other) => content.push(json!({"type": "text", "text": other.to_string()})),
            }
            out.insert("type".into(), "user".into());
            out.insert("uuid".into(), format!("agy-res-{step}").into());
            out.insert(
                "message".into(),
                json!({
                    "role": "user",
                    "content": [{
                        "type": "tool_result",
                        "tool_use_id": format!("agy-step-{step}"),
                        "content": content,
                        "is_error": is_error,
                    }],
                }),
            );
        }
        "SYSTEM_MESSAGE" => {
            let raw = line.get("content").and_then(Value::as_str)?;
            let task_step = task_step_from_system(raw)?;
            let text = raw
                .split_once("content=")
                .map_or(raw, |(_, after)| after)
                .trim_end_matches("</SYSTEM_MESSAGE>")
                .trim();
            if text.is_empty() {
                return None;
            }
            let is_error = text.contains("Command exited with code ") && !text.contains("Command exited with code 0");
            out.insert("type".into(), "user".into());
            out.insert("uuid".into(), format!("agy-task-res-{step}").into());
            out.insert(
                "message".into(),
                json!({
                    "role": "user",
                    "content": [{
                        "type": "tool_result",
                        "tool_use_id": format!("agy-step-{task_step}"),
                        "content": [{"type": "text", "text": text}],
                        "is_error": is_error,
                    }],
                }),
            );
        }
        _ => return None,
    }
    Some(out.into())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn user_input_unwraps_user_request_tags() {
        let line = json!({
            "step_index": 0,
            "type": "USER_INPUT",
            "status": "DONE",
            "created_at": "2026-11-30T02:11:53Z",
            "content": "<USER_REQUEST>\nhi there\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nnow\n</ADDITIONAL_METADATA>"
        });
        let n = normalise(&line).unwrap();
        assert_eq!(n["type"], "user");
        assert_eq!(n["uuid"], "agy-step-0");
        assert_eq!(n["message"]["content"][0]["text"], "hi there");
    }

    #[test]
    fn planner_response_and_generic_pair_by_step_index() {
        let plan = json!({
            "step_index": 7,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "created_at": "2026-11-30T02:14:05Z",
            "model": "gemini-4-neon-high",
            "input_tokens": 2715,
            "cache_read_tokens": 9338,
            "output_tokens": 163,
            "thinking": "check workspace",
            "tool_calls": [
                {"name": "read_file", "args": {"Path": "\"/workspace/AGENTS.md\""}},
                {"name": "run_command", "args": {"CommandLine": "\"ls -la\"", "WaitMsBeforeAsync": "5000"}}
            ]
        });
        let a = normalise(&plan).unwrap();
        assert_eq!(a["type"], "assistant");
        assert_eq!(a["message"]["model"], "gemini-4-neon-high");
        assert_eq!(a["message"]["usage"]["cache_read_input_tokens"], 9338);
        let c = a["message"]["content"].as_array().unwrap();
        assert_eq!(c[0]["type"], "thinking");
        assert_eq!(c[1]["id"], "agy-step-8");
        assert_eq!(c[1]["input"]["file_path"], "/workspace/AGENTS.md");
        assert_eq!(c[2]["id"], "agy-step-9");
        assert_eq!(c[2]["input"]["command"], "ls -la");
        assert_eq!(c[2]["input"]["WaitMsBeforeAsync"], 5000);

        let res = json!({
            "step_index": 9,
            "type": "GENERIC",
            "status": "DONE",
            "content": "total 0\n"
        });
        let r = normalise(&res).unwrap();
        assert_eq!(r["type"], "user");
        assert_eq!(r["message"]["content"][0]["tool_use_id"], "agy-step-9");
        assert_eq!(r["message"]["content"][0]["is_error"], false);
    }

    #[test]
    fn system_messages_are_internal() {
        let line = json!({"step_index": 12, "type": "SYSTEM_MESSAGE", "content": "task done"});
        assert!(normalise(&line).is_none());
    }

    #[test]
    fn system_message_background_task_completion_maps_to_tool_result() {
        let line = json!({
            "step_index": 224,
            "type": "SYSTEM_MESSAGE",
            "created_at": "2026-12-02T14:16:42Z",
            "content": "<SYSTEM_MESSAGE>\n[Message] timestamp=2026-12-02T14:16:39Z sender=conv-1/task-218 priority=MESSAGE_PRIORITY_HIGH content=Task id \"conv-1/task-218\" finished with result:\nCommand exited with code 0.\n\nCommand output:\n→ Yes (answer to q-1)\n</SYSTEM_MESSAGE>"
        });
        let n = normalise(&line).unwrap();
        assert_eq!(n["type"], "user");
        assert_eq!(n["uuid"], "agy-task-res-224");
        assert_eq!(n["message"]["content"][0]["type"], "tool_result");
        assert_eq!(n["message"]["content"][0]["tool_use_id"], "agy-step-218");
        assert_eq!(n["message"]["content"][0]["is_error"], false);
        assert!(
            n["message"]["content"][0]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("(answer to q-1)")
        );
    }

    #[test]
    fn identifies_antigravity_transcripts() {
        assert!(is_antigravity(Some(
            "antigravity/brain/abc/.system_generated/logs/transcript.jsonl"
        )));
        assert!(!is_antigravity(Some("projects/-workspace/abc.jsonl")));
        assert!(!is_antigravity(None));
    }
}
