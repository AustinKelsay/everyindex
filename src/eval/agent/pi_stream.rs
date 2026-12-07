//! Parser for Pi `--print --mode json` event streams.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

/// One deduplicated tool invocation observed in a Pi `--mode json` event stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PiToolCall {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    pub raw_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_mcp_tool: Option<String>,
    pub is_mcp: bool,
    /// True for ANY non-`everyindex` tool call (bash, shell, read, edit, write, grep,
    /// find, ls, codemode, or any other MCP server).
    pub is_non_everyindex_tool: bool,
    pub is_error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments_json: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_text: Option<String>,
    #[serde(default)]
    pub has_image_block: bool,
}

/// Parsed summary of a Pi `--print --mode json` event stream.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PiStreamSummary {
    pub tool_calls: Vec<PiToolCall>,
    pub total_mcp_tool_calls: usize,
    pub failed_mcp_tool_calls: usize,
    pub bash_fallback_count: usize,
    pub mcp_tools_called: Vec<String>,
    pub final_assistant_text: String,
    pub all_assistant_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detected_model: Option<String>,
    pub parsed_events: usize,
    pub ignored_lines: usize,
}

fn classify_tool_name(raw_name: &str) -> (bool, Option<String>, bool) {
    let trimmed = raw_name.trim();
    if trimmed.is_empty() {
        return (false, None, false);
    }

    // Only recognize tools belonging to the `everyindex` MCP server.
    // All other tools (bash, shell, read, edit, write, grep, find, ls, codemode,
    // or other `mcp__<other>__*` servers) count as non-EIDX-MCP fallbacks.
    if let Some(rest) = trimmed
        .strip_prefix("mcp__everyindex__")
        .or_else(|| trimmed.strip_prefix("everyindex:"))
        .or_else(|| trimmed.strip_prefix("everyindex/"))
    {
        let canonical = rest.trim().to_string();
        if !canonical.is_empty() {
            return (true, Some(canonical), false);
        }
    }

    (false, None, true)
}

#[derive(Default)]
struct PiStreamAccumulator {
    calls: Vec<PiToolCall>,
    id_to_index: BTreeMap<String, usize>,
    assistant_turns: Vec<String>,
    delta_text: String,
    detected_model: Option<String>,
    parsed_events: usize,
    ignored_lines: usize,
}

impl PiStreamAccumulator {
    #[allow(clippy::too_many_arguments)]
    fn record_tool_call(
        &mut self,
        tool_call_id: Option<&str>,
        raw_name: Option<&str>,
        is_error: bool,
        error_message: Option<String>,
        arguments_text: Option<String>,
        arguments_json: Option<Value>,
        result_text: Option<String>,
        has_image_block: bool,
    ) {
        let clean_id = tool_call_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let clean_name = raw_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        if let Some(ref id) = clean_id
            && let Some(&idx) = self.id_to_index.get(id)
        {
            let existing = &mut self.calls[idx];
            if existing.raw_name.is_empty()
                && let Some(name) = clean_name
            {
                let (is_mcp, canonical_mcp_tool, is_non_everyindex_tool) =
                    classify_tool_name(&name);
                existing.raw_name = name;
                existing.is_mcp = is_mcp;
                existing.canonical_mcp_tool = canonical_mcp_tool;
                existing.is_non_everyindex_tool = is_non_everyindex_tool;
            }
            if is_error {
                existing.is_error = true;
                if existing.error_message.is_none() {
                    existing.error_message = error_message;
                }
            }
            if existing.arguments_text.is_none() && arguments_text.is_some() {
                existing.arguments_text = arguments_text;
            }
            if existing.arguments_json.is_none() && arguments_json.is_some() {
                existing.arguments_json = arguments_json;
            }
            if existing.result_text.is_none() && result_text.is_some() {
                existing.result_text = result_text;
            }
            if has_image_block {
                existing.has_image_block = true;
            }
            return;
        }

        let Some(name) = clean_name else {
            return;
        };
        let (is_mcp, canonical_mcp_tool, is_non_everyindex_tool) = classify_tool_name(&name);
        let idx = self.calls.len();
        if let Some(ref id) = clean_id {
            self.id_to_index.insert(id.clone(), idx);
        }
        self.calls.push(PiToolCall {
            tool_call_id: clean_id,
            raw_name: name,
            canonical_mcp_tool,
            is_mcp,
            is_non_everyindex_tool,
            is_error,
            error_message: if is_error { error_message } else { None },
            arguments_text,
            arguments_json,
            result_text,
            has_image_block,
        });
    }

    fn record_assistant_text(&mut self, text: String) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.assistant_turns.last().map(String::as_str) != Some(trimmed) {
            self.assistant_turns.push(trimmed.to_string());
        }
    }

    fn record_model(&mut self, model: Option<&str>) {
        if self.detected_model.is_none()
            && let Some(m) = model.map(str::trim).filter(|s| !s.is_empty())
        {
            self.detected_model = Some(m.to_string());
        }
    }

    fn ingest_message(&mut self, msg: &Value) {
        let Some(obj) = msg.as_object() else {
            return;
        };
        self.record_model(obj.get("model").and_then(Value::as_str));
        let role = obj.get("role").and_then(Value::as_str).unwrap_or("");

        match role {
            "assistant" => {
                let mut text_parts = Vec::new();
                if let Some(content) = obj.get("content") {
                    match content {
                        Value::String(s) => {
                            if !s.trim().is_empty() {
                                text_parts.push(s.clone());
                            }
                        }
                        Value::Array(blocks) => {
                            for block in blocks {
                                let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
                                match btype {
                                    "text" | "output_text" => {
                                        if let Some(t) = block.get("text").and_then(Value::as_str)
                                            && !t.is_empty()
                                        {
                                            text_parts.push(t.to_string());
                                        }
                                    }
                                    "toolCall" | "tool_call" | "tool_use" => {
                                        let id = block
                                            .get("id")
                                            .or_else(|| block.get("toolCallId"))
                                            .and_then(Value::as_str);
                                        let name = block
                                            .get("name")
                                            .or_else(|| block.get("toolName"))
                                            .and_then(Value::as_str);
                                        let raw_args = block
                                            .get("arguments")
                                            .or_else(|| block.get("args"))
                                            .or_else(|| block.get("input"));
                                        let args_text = extract_arguments_text(raw_args);
                                        let args_json = extract_arguments_json(raw_args);
                                        self.record_tool_call(
                                            id, name, false, None, args_text, args_json, None,
                                            false,
                                        );
                                    }
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if !text_parts.is_empty() {
                    self.record_assistant_text(text_parts.join("\n"));
                }
            }
            "toolResult" | "tool_result" | "tool" => {
                let id = obj
                    .get("toolCallId")
                    .or_else(|| obj.get("tool_call_id"))
                    .or_else(|| obj.get("id"))
                    .and_then(Value::as_str);
                let name = obj
                    .get("toolName")
                    .or_else(|| obj.get("tool_name"))
                    .or_else(|| obj.get("name"))
                    .and_then(Value::as_str);
                let is_err = extract_is_error(msg);
                let raw_result = obj.get("content").or_else(|| obj.get("result"));
                let result_text = extract_result_evidence(raw_result);
                let has_image = detect_image_block(raw_result);
                let err_msg = if is_err {
                    extract_text_from_value(obj.get("content"))
                } else {
                    None
                };
                self.record_tool_call(
                    id,
                    name,
                    is_err,
                    err_msg,
                    None,
                    None,
                    result_text,
                    has_image,
                );
            }
            _ => {}
        }
    }

    fn ingest_event(&mut self, value: &Value) {
        let Some(obj) = value.as_object() else {
            return;
        };
        self.parsed_events += 1;
        self.record_model(obj.get("model").and_then(Value::as_str));

        let ev_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
        match ev_type {
            "tool_execution_start" | "tool_call" | "toolcall_start" => {
                let id = obj
                    .get("toolCallId")
                    .or_else(|| obj.get("tool_call_id"))
                    .or_else(|| obj.get("id"))
                    .and_then(Value::as_str);
                let name = obj
                    .get("toolName")
                    .or_else(|| obj.get("tool_name"))
                    .or_else(|| obj.get("name"))
                    .and_then(Value::as_str);
                let raw_args = obj
                    .get("args")
                    .or_else(|| obj.get("arguments"))
                    .or_else(|| obj.get("input"));
                let args_text = extract_arguments_text(raw_args);
                let args_json = extract_arguments_json(raw_args);
                self.record_tool_call(id, name, false, None, args_text, args_json, None, false);
            }
            "tool_execution_end" | "tool_result" => {
                let id = obj
                    .get("toolCallId")
                    .or_else(|| obj.get("tool_call_id"))
                    .or_else(|| obj.get("id"))
                    .and_then(Value::as_str);
                let name = obj
                    .get("toolName")
                    .or_else(|| obj.get("tool_name"))
                    .or_else(|| obj.get("name"))
                    .and_then(Value::as_str);
                let is_err = extract_is_error(value);
                let raw_result = obj.get("result").or_else(|| obj.get("content"));
                let result_text = extract_result_evidence(raw_result);
                let has_image = detect_image_block(raw_result);
                let err_msg = if is_err {
                    extract_text_from_value(obj.get("result"))
                        .or_else(|| extract_text_from_value(obj.get("content")))
                        .or_else(|| {
                            obj.get("error")
                                .and_then(Value::as_str)
                                .map(ToString::to_string)
                        })
                } else {
                    None
                };
                self.record_tool_call(
                    id,
                    name,
                    is_err,
                    err_msg,
                    None,
                    None,
                    result_text,
                    has_image,
                );
            }
            "message_update" => {
                if let Some(ame) = obj.get("assistantMessageEvent") {
                    let sub_type = ame.get("type").and_then(Value::as_str).unwrap_or("");
                    match sub_type {
                        "text_delta" => {
                            if let Some(delta) = ame.get("delta").and_then(Value::as_str) {
                                self.delta_text.push_str(delta);
                            }
                        }
                        "toolcall_start" => {
                            let id = ame.get("id").and_then(Value::as_str);
                            let name = ame.get("toolName").and_then(Value::as_str);
                            self.record_tool_call(id, name, false, None, None, None, None, false);
                        }
                        _ => {}
                    }
                }
            }
            "message_start" | "message_end" => {
                if let Some(msg) = obj.get("message") {
                    self.ingest_message(msg);
                }
            }
            "turn_end" => {
                if let Some(msg) = obj.get("message") {
                    self.ingest_message(msg);
                }
                if let Some(results) = obj.get("toolResults").and_then(Value::as_array) {
                    for res in results {
                        self.ingest_message(res);
                    }
                }
            }
            "agent_end" => {
                if let Some(messages) = obj.get("messages").and_then(Value::as_array) {
                    for msg in messages {
                        self.ingest_message(msg);
                    }
                }
            }
            "assistant" | "assistant_message" => {
                if let Some(text) = obj.get("text").and_then(Value::as_str) {
                    self.record_assistant_text(text.to_string());
                } else if let Some(msg) = obj.get("message") {
                    self.ingest_message(msg);
                }
            }
            _ => {
                if obj.contains_key("role") {
                    self.ingest_message(value);
                }
            }
        }
    }

    fn finish(self) -> PiStreamSummary {
        let mut total_mcp_tool_calls = 0usize;
        let mut failed_mcp_tool_calls = 0usize;
        let mut bash_fallback_count = 0usize;
        let mut mcp_tools_called = Vec::new();
        let mut seen_mcp = HashSet::new();

        for call in &self.calls {
            if call.is_mcp {
                total_mcp_tool_calls += 1;
                if call.is_error {
                    failed_mcp_tool_calls += 1;
                }
                if let Some(ref canonical) = call.canonical_mcp_tool
                    && seen_mcp.insert(canonical.clone())
                {
                    mcp_tools_called.push(canonical.clone());
                }
            }
            if call.is_non_everyindex_tool {
                bash_fallback_count += 1;
            }
        }

        let final_assistant_text = self
            .assistant_turns
            .last()
            .cloned()
            .unwrap_or_else(|| self.delta_text.trim().to_string());
        let all_assistant_text = if !self.assistant_turns.is_empty() {
            self.assistant_turns.join("\n")
        } else {
            self.delta_text.trim().to_string()
        };

        PiStreamSummary {
            tool_calls: self.calls,
            total_mcp_tool_calls,
            failed_mcp_tool_calls,
            bash_fallback_count,
            mcp_tools_called,
            final_assistant_text,
            all_assistant_text,
            detected_model: self.detected_model,
            parsed_events: self.parsed_events,
            ignored_lines: self.ignored_lines,
        }
    }
}

fn extract_is_error(value: &Value) -> bool {
    if value
        .get("isError")
        .or_else(|| value.get("is_error"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return true;
    }
    if let Some(res) = value.get("result")
        && res
            .get("isError")
            .or_else(|| res.get("is_error"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    {
        return true;
    }
    false
}

fn extract_arguments_text(value: Option<&Value>) -> Option<String> {
    let val = value?;
    match val {
        Value::Null => None,
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Value::Object(map) if map.is_empty() => None,
        other => serde_json::to_string(other).ok(),
    }
}

fn extract_arguments_json(value: Option<&Value>) -> Option<Value> {
    let val = value?;
    match val {
        Value::Null => None,
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                serde_json::from_str::<Value>(trimmed).ok()
            }
        }
        Value::Object(map) if map.is_empty() => None,
        other => Some(other.clone()),
    }
}

fn detect_image_block(value: Option<&Value>) -> bool {
    let Some(val) = value else {
        return false;
    };
    match val {
        Value::Array(items) => items.iter().any(|item| detect_image_block(Some(item))),
        Value::Object(map) => {
            let is_native_image = map
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|t| t == "image");
            let has_non_empty_data = map
                .get("data")
                .and_then(Value::as_str)
                .is_some_and(|d| !d.trim().is_empty());
            if is_native_image && has_non_empty_data {
                return true;
            }
            detect_image_block(map.get("content"))
        }
        _ => false,
    }
}

fn extract_result_evidence(value: Option<&Value>) -> Option<String> {
    let val = value?;
    extract_text_from_value(Some(val)).or_else(|| match val {
        Value::Null => None,
        other => serde_json::to_string(other).ok(),
    })
}

fn extract_text_from_value(value: Option<&Value>) -> Option<String> {
    let val = value?;
    match val {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Value::Array(items) => {
            let parts: Vec<String> = items
                .iter()
                .filter_map(|item| {
                    item.get("text")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                })
                .collect();
            (!parts.is_empty()).then(|| parts.join(" "))
        }
        Value::Object(map) => extract_text_from_value(map.get("content"))
            .or_else(|| {
                map.get("message")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
            })
            .or_else(|| {
                map.get("error")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
            }),
        _ => None,
    }
}

/// Parses a Pi `--print --mode json` NDJSON (or single JSON array/object) output stream.
pub fn parse_pi_json_stream(raw: &str) -> PiStreamSummary {
    let mut acc = PiStreamAccumulator::default();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return acc.finish();
    }

    // Handle a single top-level JSON array of events if provided.
    if trimmed.starts_with('[')
        && let Ok(Value::Array(events)) = serde_json::from_str::<Value>(trimmed)
    {
        for ev in &events {
            acc.ingest_event(ev);
        }
        return acc.finish();
    }

    for line in raw.lines() {
        let l = line.trim();
        if l.is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(l) {
            Ok(Value::Array(events)) => {
                for ev in &events {
                    acc.ingest_event(ev);
                }
            }
            Ok(val @ Value::Object(_)) => acc.ingest_event(&val),
            _ => {
                acc.ignored_lines += 1;
            }
        }
    }

    acc.finish()
}
