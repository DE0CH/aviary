//! Anthropic Messages API (`/v1/messages`, `/v1/messages/count_tokens`) ↔ Google AI Studio Gemini v1beta
//! (`generativelanguage.googleapis.com/v1beta/models/{model}:streamGenerateContent?alt=sse`) translation for
//! running Gemini models under the Claude Code harness using `GEMINI_API_KEY`.
//!
//! Pure request/response and SSE stream translation live here (no I/O) so every edge case is unit-tested directly;
//! [`crate::machine`] handles HTTP transport and key checks.

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use crate::gemini::SKIP_THOUGHT_SIGNATURE_B64;

/// Google AI Studio base URL.
pub const GEMINI_API_BASE: &str = "https://generativelanguage.googleapis.com";

/// Result of translating an Anthropic `/v1/messages` body into a Gemini `generateContent` body.
#[derive(Debug, Clone)]
pub struct TranslatedRequest {
    /// Upstream Gemini model id (e.g. `"gemini-4-neon"` with any `@claude` suffix stripped).
    pub upstream_model: String,
    /// The original model id from the Anthropic request (echoed back in `message_start`).
    pub request_model: String,
    /// Whether the caller requested SSE streaming (`stream: true`).
    pub stream: bool,
    /// JSON body for Gemini v1beta `generateContent` / `streamGenerateContent`.
    pub body: Value,
}

/// Cleans a JSON Schema object recursively for Gemini `functionDeclarations.parameters`.
fn clean_schema(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut out = Map::new();
            let mut nullable = false;
            for (k, val) in map {
                match k.as_str() {
                    "$schema"
                    | "additionalProperties"
                    | "$id"
                    | "$defs"
                    | "definitions"
                    | "default"
                    | "examples"
                    | "title"
                    | "exclusiveMinimum"
                    | "exclusiveMaximum"
                    | "const"
                    | "propertyNames" => continue,
                    "type" => {
                        if let Some(arr) = val.as_array() {
                            let mut picked = None;
                            for item in arr {
                                if item.as_str() == Some("null") {
                                    nullable = true;
                                } else if picked.is_none() {
                                    picked = item.as_str().map(str::to_owned);
                                }
                            }
                            if let Some(t) = picked {
                                out.insert("type".to_owned(), Value::String(t));
                            }
                        } else {
                            out.insert("type".to_owned(), val.clone());
                        }
                    }
                    "properties" => {
                        if let Some(props) = val.as_object() {
                            let mut cleaned_props = Map::new();
                            for (pk, pv) in props {
                                cleaned_props.insert(pk.clone(), clean_schema(pv));
                            }
                            out.insert("properties".to_owned(), Value::Object(cleaned_props));
                        }
                    }
                    "items" => {
                        out.insert("items".to_owned(), clean_schema(val));
                    }
                    "anyOf" | "oneOf" => {
                        if let Some(variants) = val.as_array() {
                            let non_null: Vec<&Value> = variants
                                .iter()
                                .filter(|x| x.get("type").and_then(Value::as_str) != Some("null"))
                                .collect();
                            if non_null.len() < variants.len() {
                                nullable = true;
                            }
                            if non_null.len() == 1 {
                                if let Value::Object(inner) = clean_schema(non_null[0]) {
                                    for (ik, iv) in inner {
                                        out.entry(ik).or_insert(iv);
                                    }
                                }
                            } else if !non_null.is_empty() {
                                out.insert(
                                    "anyOf".to_owned(),
                                    Value::Array(non_null.into_iter().map(clean_schema).collect()),
                                );
                            }
                        }
                    }
                    _ => {
                        out.insert(k.clone(), clean_schema(val));
                    }
                }
            }
            if nullable {
                out.insert("nullable".to_owned(), Value::Bool(true));
            }
            if !out.contains_key("type") && out.contains_key("properties") {
                out.insert("type".to_owned(), Value::String("object".to_owned()));
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(clean_schema).collect()),
        other => other.clone(),
    }
}

fn extract_system_parts(sys: &Value) -> Vec<Value> {
    match sys {
        Value::String(s) if !s.is_empty() => vec![json!({"text": s})],
        Value::Array(items) => items
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .filter(|s| !s.is_empty())
            .map(|s| json!({"text": s}))
            .collect(),
        _ => Vec::new(),
    }
}

fn tool_result_payload(content: Option<&Value>, is_error: bool) -> Value {
    let text = match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        Some(other) => other.to_string(),
        None => String::new(),
    };
    if is_error {
        json!({"error": text})
    } else {
        json!({"output": text})
    }
}

/// Converts an Anthropic Messages API request body into a Google AI Studio Gemini v1beta request.
///
/// # Errors
/// Returns an error message when the input is not valid JSON or lacks a model id.
pub fn anthropic_to_gemini(body: &[u8]) -> Result<TranslatedRequest, String> {
    let v: Value = serde_json::from_slice(body).map_err(|e| format!("invalid JSON: {e}"))?;
    let obj = v.as_object().ok_or("request body must be a JSON object")?;
    let request_model = obj
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("missing model")?
        .to_owned();
    let upstream_model = crate::settings::upstream_model_id(&request_model).to_owned();
    let stream = obj.get("stream").and_then(Value::as_bool).unwrap_or(false);

    // Map tool_use id -> tool name so subsequent tool_result blocks carry the matching functionResponse.name.
    let mut tool_names: HashMap<String, String> = HashMap::new();
    if let Some(msgs) = obj.get("messages").and_then(Value::as_array) {
        for msg in msgs {
            if let Some(blocks) = msg.get("content").and_then(Value::as_array) {
                for b in blocks {
                    if b.get("type").and_then(Value::as_str) == Some("tool_use")
                        && let (Some(id), Some(name)) = (
                            b.get("id").and_then(Value::as_str),
                            b.get("name").and_then(Value::as_str),
                        )
                    {
                        tool_names.insert(id.to_owned(), name.to_owned());
                    }
                }
            }
        }
    }

    let mut contents: Vec<Value> = Vec::new();
    if let Some(msgs) = obj.get("messages").and_then(Value::as_array) {
        for msg in msgs {
            let role = match msg.get("role").and_then(Value::as_str) {
                Some("assistant") => "model",
                _ => "user",
            };
            let mut parts: Vec<Value> = Vec::new();
            match msg.get("content") {
                Some(Value::String(s)) => {
                    if !s.is_empty() {
                        parts.push(json!({"text": s}));
                    }
                }
                Some(Value::Array(blocks)) => {
                    for b in blocks {
                        match b.get("type").and_then(Value::as_str) {
                            Some("text") => {
                                if let Some(t) = b.get("text").and_then(Value::as_str)
                                    && !t.is_empty()
                                {
                                    parts.push(json!({"text": t}));
                                }
                            }
                            Some("thinking") => {
                                if let Some(t) = b.get("thinking").and_then(Value::as_str)
                                    && !t.is_empty()
                                {
                                    let mut p = json!({"text": t, "thought": true});
                                    if let Some(sig) = b.get("signature").and_then(Value::as_str)
                                        && !sig.is_empty()
                                    {
                                        p["thoughtSignature"] = Value::String(sig.to_owned());
                                    }
                                    parts.push(p);
                                }
                            }
                            Some("image" | "document") => {
                                if let Some(src) = b.get("source")
                                    && src.get("type").and_then(Value::as_str) == Some("base64")
                                    && let (Some(mime), Some(data)) = (
                                        src.get("media_type").and_then(Value::as_str),
                                        src.get("data").and_then(Value::as_str),
                                    )
                                {
                                    parts.push(json!({
                                        "inlineData": {
                                            "mimeType": mime,
                                            "data": data,
                                        }
                                    }));
                                }
                            }
                            Some("tool_use") => {
                                if let Some(name) = b.get("name").and_then(Value::as_str) {
                                    let args = b
                                        .get("input")
                                        .cloned()
                                        .unwrap_or_else(|| Value::Object(Map::new()));
                                    let mut p = json!({
                                        "functionCall": {
                                            "name": name,
                                            "args": args,
                                        },
                                        "thoughtSignature": SKIP_THOUGHT_SIGNATURE_B64,
                                    });
                                    if let Some(id) = b.get("id").and_then(Value::as_str) {
                                        p["functionCall"]["id"] = Value::String(id.to_owned());
                                    }
                                    parts.push(p);
                                }
                            }
                            Some("tool_result") => {
                                let id = b.get("tool_use_id").and_then(Value::as_str).unwrap_or("");
                                let name = tool_names
                                    .get(id)
                                    .cloned()
                                    .unwrap_or_else(|| "tool".to_owned());
                                let is_error =
                                    b.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                                let mut fr = json!({
                                    "name": name,
                                    "response": tool_result_payload(b.get("content"), is_error),
                                });
                                if !id.is_empty() {
                                    fr["id"] = Value::String(id.to_owned());
                                }
                                parts.push(json!({"functionResponse": fr}));
                                // Also forward any inline images inside tool_result content arrays.
                                if let Some(blocks) = b.get("content").and_then(Value::as_array) {
                                    for sub in blocks {
                                        if sub.get("type").and_then(Value::as_str) == Some("image")
                                            && let Some(src) = sub.get("source")
                                            && src.get("type").and_then(Value::as_str)
                                                == Some("base64")
                                            && let (Some(mime), Some(data)) = (
                                                src.get("media_type").and_then(Value::as_str),
                                                src.get("data").and_then(Value::as_str),
                                            )
                                        {
                                            parts.push(json!({
                                                "inlineData": { "mimeType": mime, "data": data }
                                            }));
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
            if parts.is_empty() {
                continue;
            }
            // Merge adjacent messages with the same Gemini role so contents strictly alternate user/model.
            if let Some(last) = contents.last_mut()
                && last.get("role").and_then(Value::as_str) == Some(role)
                && let Some(existing) = last.get_mut("parts").and_then(Value::as_array_mut)
            {
                existing.extend(parts);
            } else {
                contents.push(json!({"role": role, "parts": parts}));
            }
        }
    }

    let mut out = Map::new();
    out.insert("contents".to_owned(), Value::Array(contents));

    if let Some(sys) = obj.get("system") {
        let sys_parts = extract_system_parts(sys);
        if !sys_parts.is_empty() {
            out.insert("systemInstruction".to_owned(), json!({"parts": sys_parts}));
        }
    }

    if let Some(tools) = obj.get("tools").and_then(Value::as_array) {
        let mut decls = Vec::new();
        for t in tools {
            let Some(name) = t.get("name").and_then(Value::as_str) else {
                continue;
            };
            let mut decl = Map::new();
            decl.insert("name".to_owned(), Value::String(name.to_owned()));
            if let Some(desc) = t.get("description").and_then(Value::as_str) {
                decl.insert("description".to_owned(), Value::String(desc.to_owned()));
            }
            if let Some(schema) = t.get("input_schema") {
                decl.insert("parameters".to_owned(), clean_schema(schema));
            }
            decls.push(Value::Object(decl));
        }
        if !decls.is_empty() {
            out.insert("tools".to_owned(), json!([{"functionDeclarations": decls}]));
        }
    }

    if let Some(tc) = obj.get("tool_choice") {
        match tc.get("type").and_then(Value::as_str) {
            Some("auto") => {
                out.insert(
                    "toolConfig".to_owned(),
                    json!({"functionCallingConfig": {"mode": "AUTO"}}),
                );
            }
            Some("any") => {
                out.insert(
                    "toolConfig".to_owned(),
                    json!({"functionCallingConfig": {"mode": "ANY"}}),
                );
            }
            Some("none") => {
                out.insert(
                    "toolConfig".to_owned(),
                    json!({"functionCallingConfig": {"mode": "NONE"}}),
                );
            }
            Some("tool") => {
                if let Some(name) = tc.get("name").and_then(Value::as_str) {
                    out.insert(
                        "toolConfig".to_owned(),
                        json!({"functionCallingConfig": {"mode": "ANY", "allowedFunctionNames": [name]}}),
                    );
                }
            }
            _ => {}
        }
    }

    let mut gen_cfg = Map::new();
    if let Some(max) = obj.get("max_tokens").and_then(Value::as_u64) {
        gen_cfg.insert("maxOutputTokens".to_owned(), json!(max));
    }
    if let Some(temp) = obj.get("temperature").and_then(Value::as_f64) {
        gen_cfg.insert("temperature".to_owned(), json!(temp));
    }
    if let Some(top_p) = obj.get("top_p").and_then(Value::as_f64) {
        gen_cfg.insert("topP".to_owned(), json!(top_p));
    }
    if let Some(stops) = obj.get("stop_sequences").and_then(Value::as_array)
        && !stops.is_empty()
    {
        gen_cfg.insert("stopSequences".to_owned(), Value::Array(stops.clone()));
    }

    let thinking_disabled = obj
        .get("thinking")
        .and_then(|t| t.get("type"))
        .and_then(Value::as_str)
        == Some("disabled");
    let effort = obj
        .get("output_config")
        .and_then(|c| c.get("effort"))
        .and_then(Value::as_str);
    if thinking_disabled {
        if upstream_model.starts_with("gemini-4") {
            // Gemini 4 rejects thinkingBudget: 0 with HTTP 400; use LOW with thoughts hidden.
            gen_cfg.insert(
                "thinkingConfig".to_owned(),
                json!({"includeThoughts": false, "thinkingLevel": "LOW"}),
            );
        } else {
            gen_cfg.insert("thinkingConfig".to_owned(), json!({"thinkingBudget": 0}));
        }
    } else if let Some(eff) = effort {
        let level = match eff {
            "low" => "LOW",
            "medium" => "MEDIUM",
            "xhigh" | "max" => "MAX",
            _ => "HIGH",
        };
        gen_cfg.insert(
            "thinkingConfig".to_owned(),
            json!({"includeThoughts": true, "thinkingLevel": level}),
        );
    } else if obj
        .get("thinking")
        .and_then(|t| t.get("type"))
        .and_then(Value::as_str)
        .is_some_and(|t| t == "enabled" || t == "adaptive")
    {
        gen_cfg.insert(
            "thinkingConfig".to_owned(),
            json!({"includeThoughts": true}),
        );
    }

    if !gen_cfg.is_empty() {
        out.insert("generationConfig".to_owned(), Value::Object(gen_cfg));
    }

    Ok(TranslatedRequest {
        upstream_model,
        request_model,
        stream,
        body: Value::Object(out),
    })
}

/// Builds a Gemini `countTokens` body from an Anthropic `/v1/messages/count_tokens` body.
///
/// # Errors
/// When the request body is invalid.
pub fn anthropic_count_tokens_to_gemini(body: &[u8]) -> Result<(String, Value), String> {
    let mut tr = anthropic_to_gemini(body)?;
    // Gemini countTokens expects `contents` (and optional `systemInstruction`, `tools`), not `generationConfig`.
    if let Some(o) = tr.body.as_object_mut() {
        o.remove("generationConfig");
        o.remove("toolConfig");
    }
    Ok((tr.upstream_model, tr.body))
}

/// Formats an Anthropic-compatible error JSON body so Claude Code surfaces a clear message.
#[must_use]
pub fn anthropic_error_json(code: &str, message: &str) -> Value {
    json!({
        "type": "error",
        "code": code,
        "message": message,
        "error": {
            "type": code,
            "message": message,
        }
    })
}

/// Extracts a human-readable error message from a Google Gemini API error body.
#[must_use]
pub fn extract_gemini_error(status: u16, body: &[u8]) -> Value {
    let msg = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| {
            let root = v.as_array().and_then(|a| a.first()).unwrap_or(&v);
            root.get("error")
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| {
            let raw = String::from_utf8_lossy(body).trim().to_owned();
            if raw.is_empty() {
                format!("Gemini API returned HTTP {status}")
            } else {
                raw.chars().take(300).collect()
            }
        });
    let err_type = match status {
        400 => "invalid_request_error",
        401 | 403 => "authentication_error",
        404 => "not_found_error",
        429 => "rate_limit_error",
        _ => "api_error",
    };
    anthropic_error_json(err_type, &msg)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    Thinking,
    Text,
}

/// Normalized token counts extracted from a Gemini `usageMetadata` object.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GeminiUsage {
    pub uncached_input_tokens: u64,
    pub cached_input_tokens: u64,
    pub output_tokens: u64,
}

/// Extracts `(uncached_input_tokens, cached_input_tokens, output_tokens)` from a Gemini response's `usageMetadata`.
#[must_use]
pub fn extract_usage(resp: &Value) -> GeminiUsage {
    let Some(u) = resp.get("usageMetadata") else {
        return GeminiUsage::default();
    };
    let prompt = u
        .get("promptTokenCount")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cached = u
        .get("cachedContentTokenCount")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cand = u
        .get("candidatesTokenCount")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let thought = u
        .get("thoughtsTokenCount")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    GeminiUsage {
        uncached_input_tokens: prompt.saturating_sub(cached),
        cached_input_tokens: cached,
        output_tokens: cand.saturating_add(thought),
    }
}

/// Stateful translator turning Google AI Studio Gemini SSE chunks into Anthropic Messages API SSE events.
#[derive(Debug)]
pub struct GeminiToAnthropicStream {
    model: String,
    msg_id: String,
    buf: String,
    started: bool,
    finished: bool,
    next_index: usize,
    open_block: Option<(usize, BlockKind)>,
    saw_tool_use: bool,
    tool_seq: u64,
    input_tokens: u64,
    cached_input_tokens: u64,
    output_tokens: u64,
    finish_reason: Option<String>,
}

impl GeminiToAnthropicStream {
    #[must_use]
    pub fn new(model: String, msg_id: String) -> Self {
        Self {
            model,
            msg_id,
            buf: String::new(),
            started: false,
            finished: false,
            next_index: 0,
            open_block: None,
            saw_tool_use: false,
            tool_seq: 0,
            input_tokens: 0,
            cached_input_tokens: 0,
            output_tokens: 0,
            finish_reason: None,
        }
    }

    /// Returns the cumulative normalized token counts observed so far in this stream.
    #[must_use]
    pub fn usage(&self) -> GeminiUsage {
        GeminiUsage {
            uncached_input_tokens: self.input_tokens,
            cached_input_tokens: self.cached_input_tokens,
            output_tokens: self.output_tokens,
        }
    }

    fn emit(out: &mut Vec<u8>, event: &str, data: &Value) {
        out.extend_from_slice(format!("event: {event}\ndata: {data}\n\n").as_bytes());
    }

    fn ensure_started(&mut self, out: &mut Vec<u8>) {
        if self.started {
            return;
        }
        self.started = true;
        Self::emit(
            out,
            "message_start",
            &json!({
                "type": "message_start",
                "message": {
                    "id": self.msg_id,
                    "type": "message",
                    "role": "assistant",
                    "content": [],
                    "model": self.model,
                    "stop_reason": Value::Null,
                    "stop_sequence": Value::Null,
                    "usage": {
                        "input_tokens": self.input_tokens,
                        "output_tokens": 0,
                    }
                }
            }),
        );
    }

    fn close_open_block(&mut self, out: &mut Vec<u8>) {
        if let Some((idx, _)) = self.open_block.take() {
            Self::emit(
                out,
                "content_block_stop",
                &json!({"type": "content_block_stop", "index": idx}),
            );
        }
    }

    fn process_chunk(&mut self, chunk: &Value, out: &mut Vec<u8>) {
        if let Some(u) = chunk.get("usageMetadata") {
            let cached = u
                .get("cachedContentTokenCount")
                .and_then(Value::as_u64)
                .unwrap_or(self.cached_input_tokens);
            self.cached_input_tokens = cached;
            if let Some(p) = u.get("promptTokenCount").and_then(Value::as_u64) {
                self.input_tokens = p.saturating_sub(cached);
            }
            if let Some(c) = u.get("candidatesTokenCount").and_then(Value::as_u64) {
                let thought = u
                    .get("thoughtsTokenCount")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                self.output_tokens = c.saturating_add(thought);
            }
        }
        self.ensure_started(out);
        let Some(cand) = chunk
            .get("candidates")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
        else {
            return;
        };
        if let Some(parts) = cand
            .get("content")
            .and_then(|c| c.get("parts"))
            .and_then(Value::as_array)
        {
            for part in parts {
                if let Some(fc) = part.get("functionCall") {
                    self.close_open_block(out);
                    self.saw_tool_use = true;
                    self.tool_seq += 1;
                    let idx = self.next_index;
                    self.next_index += 1;
                    let id = fc
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("toolu_{}_{}", self.msg_id, self.tool_seq));
                    let name = fc.get("name").and_then(Value::as_str).unwrap_or("tool");
                    let args = fc
                        .get("args")
                        .cloned()
                        .unwrap_or_else(|| Value::Object(Map::new()));
                    Self::emit(
                        out,
                        "content_block_start",
                        &json!({
                            "type": "content_block_start",
                            "index": idx,
                            "content_block": {
                                "type": "tool_use",
                                "id": id,
                                "name": name,
                                "input": {},
                            }
                        }),
                    );
                    Self::emit(
                        out,
                        "content_block_delta",
                        &json!({
                            "type": "content_block_delta",
                            "index": idx,
                            "delta": {
                                "type": "input_json_delta",
                                "partial_json": args.to_string(),
                            }
                        }),
                    );
                    Self::emit(
                        out,
                        "content_block_stop",
                        &json!({"type": "content_block_stop", "index": idx}),
                    );
                    continue;
                }
                if let Some(text) = part.get("text").and_then(Value::as_str) {
                    if text.is_empty() {
                        continue;
                    }
                    let is_thought = part
                        .get("thought")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let want = if is_thought {
                        BlockKind::Thinking
                    } else {
                        BlockKind::Text
                    };
                    let idx = match self.open_block {
                        Some((i, k)) if k == want => i,
                        _ => {
                            self.close_open_block(out);
                            let i = self.next_index;
                            self.next_index += 1;
                            let block = if is_thought {
                                json!({"type": "thinking", "thinking": ""})
                            } else {
                                json!({"type": "text", "text": ""})
                            };
                            Self::emit(
                                out,
                                "content_block_start",
                                &json!({
                                    "type": "content_block_start",
                                    "index": i,
                                    "content_block": block,
                                }),
                            );
                            self.open_block = Some((i, want));
                            i
                        }
                    };
                    let delta = if is_thought {
                        json!({"type": "thinking_delta", "thinking": text})
                    } else {
                        json!({"type": "text_delta", "text": text})
                    };
                    Self::emit(
                        out,
                        "content_block_delta",
                        &json!({
                            "type": "content_block_delta",
                            "index": idx,
                            "delta": delta,
                        }),
                    );
                }
            }
        }
        if let Some(fr) = cand.get("finishReason").and_then(Value::as_str) {
            self.finish_reason = Some(fr.to_owned());
        }
    }

    /// Feeds raw bytes from Gemini's SSE response and returns translated Anthropic SSE bytes.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        self.buf.push_str(&String::from_utf8_lossy(bytes));
        while let Some(pos) = self.buf.find('\n') {
            let line = self.buf[..pos].trim_end_matches('\r').to_owned();
            self.buf.drain(..=pos);
            let Some(rest) = line.strip_prefix("data:") else {
                continue;
            };
            let payload = rest.trim();
            if payload.is_empty() || payload == "[DONE]" {
                continue;
            }
            if let Ok(chunk) = serde_json::from_str::<Value>(payload) {
                self.process_chunk(&chunk, &mut out);
            }
        }
        out
    }

    /// Flushes remaining buffered data and emits closing `content_block_stop`, `message_delta`, `message_stop`.
    pub fn finish(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        if !self.buf.trim().is_empty() {
            let tail = std::mem::take(&mut self.buf);
            if let Some(rest) = tail.trim().strip_prefix("data:")
                && let Ok(chunk) = serde_json::from_str::<Value>(rest.trim())
            {
                self.process_chunk(&chunk, &mut out);
            }
        }
        if self.finished {
            return out;
        }
        self.finished = true;
        self.ensure_started(&mut out);
        self.close_open_block(&mut out);
        let stop_reason = if self.saw_tool_use {
            "tool_use"
        } else {
            match self.finish_reason.as_deref() {
                Some("MAX_TOKENS") => "max_tokens",
                _ => "end_turn",
            }
        };
        let mut delta_usage = json!({
            "input_tokens": self.input_tokens,
            "output_tokens": self.output_tokens,
        });
        if self.cached_input_tokens > 0 {
            delta_usage["cache_read_input_tokens"] = json!(self.cached_input_tokens);
        }
        Self::emit(
            &mut out,
            "message_delta",
            &json!({
                "type": "message_delta",
                "delta": {
                    "stop_reason": stop_reason,
                    "stop_sequence": Value::Null,
                },
                "usage": delta_usage,
            }),
        );
        Self::emit(&mut out, "message_stop", &json!({"type": "message_stop"}));
        out
    }
}

/// Translates a non-streaming Gemini `generateContent` JSON response into an Anthropic Message JSON object.
#[must_use]
pub fn gemini_response_to_anthropic(model: &str, msg_id: &str, resp: &Value) -> Value {
    let mut content = Vec::new();
    let mut saw_tool_use = false;
    let mut tool_seq = 0u64;
    let cand = resp
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|a| a.first());
    if let Some(parts) = cand
        .and_then(|c| c.get("content"))
        .and_then(|c| c.get("parts"))
        .and_then(Value::as_array)
    {
        for part in parts {
            if let Some(fc) = part.get("functionCall") {
                saw_tool_use = true;
                tool_seq += 1;
                let id = fc
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("toolu_{msg_id}_{tool_seq}"));
                content.push(json!({
                    "type": "tool_use",
                    "id": id,
                    "name": fc.get("name").and_then(Value::as_str).unwrap_or("tool"),
                    "input": fc.get("args").cloned().unwrap_or_else(|| Value::Object(Map::new())),
                }));
            } else if let Some(text) = part.get("text").and_then(Value::as_str)
                && !text.is_empty()
            {
                if part
                    .get("thought")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    content.push(json!({"type": "thinking", "thinking": text}));
                } else {
                    content.push(json!({"type": "text", "text": text}));
                }
            }
        }
    }
    let stop_reason = if saw_tool_use {
        "tool_use"
    } else if cand
        .and_then(|c| c.get("finishReason"))
        .and_then(Value::as_str)
        == Some("MAX_TOKENS")
    {
        "max_tokens"
    } else {
        "end_turn"
    };
    let usage = extract_usage(resp);
    let mut usage_json = json!({
        "input_tokens": usage.uncached_input_tokens,
        "output_tokens": usage.output_tokens,
    });
    if usage.cached_input_tokens > 0 {
        usage_json["cache_read_input_tokens"] = json!(usage.cached_input_tokens);
    }
    json!({
        "id": msg_id,
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": content,
        "stop_reason": stop_reason,
        "stop_sequence": Value::Null,
        "usage": usage_json,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn translates_messages_tools_and_effort_to_gemini() {
        let req = json!({
            "model": "gemini-4-neon@claude",
            "max_tokens": 4096,
            "stream": true,
            "system": [{"type": "text", "text": "Be concise."}],
            "output_config": {"effort": "high"},
            "tools": [{
                "name": "read_file",
                "description": "Reads a file",
                "input_schema": {
                    "$schema": "http://json-schema.org/draft-07/schema#",
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "path": {"type": ["string", "null"]}
                    },
                    "required": ["path"]
                }
            }],
            "messages": [
                {"role": "user", "content": "Read /tmp/a"},
                {"role": "assistant", "content": [
                    {"type": "tool_use", "id": "tu_1", "name": "read_file", "input": {"path": "/tmp/a"}}
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "tu_1", "content": "hello"}
                ]}
            ]
        });
        let tr = anthropic_to_gemini(&serde_json::to_vec(&req).unwrap()).unwrap();
        assert_eq!(tr.upstream_model, "gemini-4-neon");
        assert_eq!(tr.request_model, "gemini-4-neon@claude");
        assert!(tr.stream);
        assert_eq!(
            tr.body["systemInstruction"]["parts"][0]["text"],
            "Be concise."
        );
        assert_eq!(
            tr.body["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "HIGH"
        );
        let params = &tr.body["tools"][0]["functionDeclarations"][0]["parameters"];
        assert!(params.get("$schema").is_none());
        assert!(params.get("additionalProperties").is_none());
        assert_eq!(params["properties"]["path"]["type"], "string");
        assert_eq!(params["properties"]["path"]["nullable"], true);
        assert_eq!(
            tr.body["contents"][2]["parts"][0]["functionResponse"]["name"],
            "read_file"
        );
        assert_eq!(
            tr.body["contents"][2]["parts"][0]["functionResponse"]["response"]["output"],
            "hello"
        );
    }

    #[test]
    fn streams_thinking_text_and_tool_use_to_anthropic_sse() {
        let mut s = GeminiToAnthropicStream::new("gemini-4-neon@claude".into(), "msg_1".into());
        let c1 = format!(
            "data: {}\n\n",
            json!({
                "candidates": [{"content": {"parts": [
                    {"text": "plan...", "thought": true},
                    {"text": "Checking now."}
                ]}}],
                "usageMetadata": {"promptTokenCount": 42, "candidatesTokenCount": 10}
            })
        );
        let c2 = format!(
            "data: {}\n\n",
            json!({
                "candidates": [{
                    "content": {"parts": [
                        {"functionCall": {"name": "bash", "args": {"cmd": "ls"}}}
                    ]},
                    "finishReason": "STOP"
                }],
                "usageMetadata": {"promptTokenCount": 42, "candidatesTokenCount": 25}
            })
        );
        let mut out = s.push(c1.as_bytes());
        out.extend(s.push(c2.as_bytes()));
        out.extend(s.finish());
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("event: message_start"));
        assert!(text.contains("\"type\":\"thinking_delta\""));
        assert!(text.contains("\"type\":\"text_delta\""));
        assert!(text.contains("\"type\":\"tool_use\""));
        assert!(text.contains("\"stop_reason\":\"tool_use\""));
        assert!(text.contains("event: message_stop"));
    }

    #[test]
    fn extracts_gemini_auth_error_cleanly() {
        let raw = br#"{"error":{"code":400,"message":"API key not valid. Please pass a valid API key.","status":"INVALID_ARGUMENT"}}"#;
        let err = extract_gemini_error(401, raw);
        assert_eq!(err["type"], "error");
        assert_eq!(err["error"]["type"], "authentication_error");
        assert!(
            err["error"]["message"]
                .as_str()
                .unwrap()
                .contains("API key not valid")
        );
    }
}
