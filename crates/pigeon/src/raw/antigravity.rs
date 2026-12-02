//! An Antigravity CLI (`agy`) transcript line as typed cells (the raw view of a conversation whose main transcript is
//! Antigravity's, `antigravity/brain/<id>/.system_generated/logs/transcript.jsonl`).
//!
//! | Antigravity | cells |
//! |---|---|
//! | `type: "USER_INPUT"` | `user` (unwrapping `<USER_REQUEST>…</USER_REQUEST>`) |
//! | `type: "PLANNER_RESPONSE"` | `thinking`, `assistant`, `tool call` (`agy-step-{step_index + 1 + i}`); model & token counts in `meta` |
//! | `type: "GENERIC"` | `tool result` (`agy-step-{step_index}`), `error` when `status == "ERROR"` |
//! | `type: "SYSTEM_MESSAGE"` or other | quiet `system` / `meta` |
//!
//! Tool calls (including `update_steps`) carry their JSON input directly on the `tool call` cell.

use serde_json::{Map, Value};

use super::cells::{Cell, fields};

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

fn decode_args(args: &Value) -> String {
    let Some(obj) = args.as_object() else {
        return String::new();
    };
    let mut out = Map::with_capacity(obj.len());
    for (k, v) in obj {
        let decoded = v
            .as_str()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .unwrap_or_else(|| v.clone());
        out.insert(k.clone(), decoded);
    }
    fields(&out, &[])
}

fn usage(o: &Map<String, Value>) -> Option<String> {
    let mut out = Vec::new();
    if let Some(m) = o.get("model").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        out.push(m.to_owned());
    }
    let input = o.get("input_tokens").and_then(Value::as_u64);
    let output = o.get("output_tokens").and_then(Value::as_u64);
    let cache = o.get("cache_read_tokens").and_then(Value::as_u64);
    if let Some(n) = input {
        out.push(format!("in {n}"));
    }
    if let Some(n) = output {
        out.push(format!("out {n}"));
    }
    if let Some(n) = cache.filter(|&n| n > 0) {
        out.push(format!("cache read {n}"));
    }
    (!out.is_empty()).then(|| out.join(" · "))
}

fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Object(m) => fields(m, &[]),
        other => other.to_string(),
    }
}

/// The cells of one Antigravity transcript line.
#[must_use]
pub fn of_line(ord: i64, raw: &str) -> Vec<Cell> {
    let Ok(Value::Object(o)) = serde_json::from_str::<Value>(raw) else {
        return vec![Cell::new(ord, None, "raw", raw.to_owned())];
    };
    let at = o.get("created_at").and_then(Value::as_str);
    let step = o.get("step_index").and_then(Value::as_u64).unwrap_or(0);
    let kind = o.get("type").and_then(Value::as_str).unwrap_or("unknown");

    match kind {
        "USER_INPUT" => {
            let text = o
                .get("content")
                .and_then(Value::as_str)
                .map(unwrap_user_request)
                .unwrap_or_default();
            if text.is_empty() {
                return vec![];
            }
            vec![Cell::new(ord, at, "user", text)]
        }
        "PLANNER_RESPONSE" => {
            let mut cells = Vec::new();
            if let Some(t) = o.get("thinking").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                cells.push(Cell::new(ord, at, "thinking", t.to_owned()));
            }
            if let Some(t) = o.get("content").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                cells.push(Cell::new(ord, at, "assistant", t.to_owned()));
            }
            if let Some(calls) = o.get("tool_calls").and_then(Value::as_array) {
                for (i, tc) in calls.iter().enumerate() {
                    let Some(name) = tc.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    let mut c = Cell::new(
                        ord,
                        at,
                        "tool call",
                        tc.get("args").map_or_else(String::new, decode_args),
                    );
                    c.title = Some(name.to_owned());
                    c.tool_id = Some(format!("agy-step-{}", step + 1 + i as u64));
                    cells.push(c);
                }
            }
            if let Some(last) = cells.last_mut() {
                last.meta = usage(&o);
            }
            cells
        }
        "GENERIC" => {
            let text = o.get("content").map_or_else(String::new, text_of);
            let mut c = Cell::new(ord, at, "tool result", text);
            c.tool_id = Some(format!("agy-step-{step}"));
            c.error = o.get("status").and_then(Value::as_str) == Some("ERROR");
            vec![c]
        }
        "SYSTEM_MESSAGE" => {
            let text = o.get("content").map_or_else(String::new, text_of);
            let mut c = Cell::new(ord, at, "system", text);
            c.title = Some("system_message".to_owned());
            c.quiet = true;
            vec![c]
        }
        other => {
            let text = o
                .get("content")
                .map_or_else(|| fields(&o, &["type", "created_at", "step_index"]), text_of);
            let mut c = Cell::new(ord, at, "meta", text);
            c.title = Some(other.to_owned());
            c.quiet = true;
            vec![c]
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn renders_user_planner_and_tool_result_cells() {
        let user_line = json!({
            "step_index": 0,
            "type": "USER_INPUT",
            "created_at": "2026-12-01T10:00:00Z",
            "content": "<USER_REQUEST>\nhello world\n</USER_REQUEST>"
        });
        let u = of_line(1, &user_line.to_string());
        assert_eq!(u.len(), 1);
        assert_eq!(u[0].kind, "user");
        assert_eq!(u[0].text, "hello world");

        let plan_line = json!({
            "step_index": 1,
            "type": "PLANNER_RESPONSE",
            "created_at": "2026-12-01T10:00:02Z",
            "model": "gemini-4-neon-high",
            "input_tokens": 1200,
            "output_tokens": 80,
            "cache_read_tokens": 400,
            "thinking": "let me check",
            "content": "Checking now.",
            "tool_calls": [
                {"name": "run_command", "args": {"CommandLine": "\"ls -la\""}}
            ]
        });
        let p = of_line(2, &plan_line.to_string());
        assert_eq!(p.len(), 3);
        assert_eq!(p[0].kind, "thinking");
        assert_eq!(p[1].kind, "assistant");
        assert_eq!(p[2].kind, "tool call");
        assert_eq!(p[2].title.as_deref(), Some("run_command"));
        assert_eq!(p[2].tool_id.as_deref(), Some("agy-step-2"));
        assert_eq!(
            p[2].meta.as_deref(),
            Some("gemini-4-neon-high · in 1200 · out 80 · cache read 400")
        );

        let res_line = json!({
            "step_index": 2,
            "type": "GENERIC",
            "status": "ERROR",
            "created_at": "2026-12-01T10:00:03Z",
            "content": "command failed"
        });
        let r = of_line(3, &res_line.to_string());
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].kind, "tool result");
        assert_eq!(r[0].tool_id.as_deref(), Some("agy-step-2"));
        assert!(r[0].error);
    }
}
