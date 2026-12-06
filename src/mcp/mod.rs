//! Standard Model Context Protocol (MCP) JSON-RPC 2.0 stdio server and explicit
//! Privacy boundary surface (ADRs 0001, 0004, 0005, 0006, 0007).

use crate::action::{
    ActionPlanInput, ApprovalPolicy, execute_plan_with_policy, get_action_plan,
    list_action_journal, list_action_plans, propose_action_plan, undo_action, undo_last_plan,
    undo_plan,
};
use crate::catalog::{
    Catalog, DEFAULT_MAX_SNIPPET_CHARS, DEFAULT_PEEK_KEYFRAME_MAX_DIM, DEFAULT_PEEK_MAX_CHARS,
    DEFAULT_SEARCH_LIMIT, DecisionFilter, PeekRequest, PeekView, SearchQuery, TriageOptions,
    TriageTextInput, triage_texts,
};
use crate::interpreter::{
    DEFAULT_CLEF_MODEL, DEFAULT_DECISION_SCHEMA_VERSION, DEFAULT_OLLAMA_URL, DecisionInterpreter,
    DecisionQuestion, OllamaClefInterpreter,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{BufRead, Write};

/// Standard MCP protocol version supporting tool annotations (`readOnlyHint`, `destructiveHint`,
/// `idempotentHint`, `openWorldHint`).
pub const MCP_PROTOCOL_VERSION: &str = "2025-03-26";

/// Hard upper bounds enforced at the MCP Agent boundary (ADR 0004) so an Agent cannot
/// accidentally request an unbounded dump into its context window.
pub const MAX_MCP_SEARCH_LIMIT: usize = 50;
pub const MAX_MCP_SNIPPET_CHARS: usize = 400;
pub const MAX_MCP_PEEK_CHARS: usize = 4_000;
pub const MIN_MCP_KEYFRAME_DIM: u32 = 64;
pub const MAX_MCP_KEYFRAME_DIM: u32 = 1_024;
pub const MAX_MCP_TRIAGE_LIMIT: usize = 100;
pub const MAX_MCP_STATUS_LIMIT: usize = 100;

/// Canonical Privacy boundary notice (ADR 0006) surfaced during MCP setup, server startup
/// (`stderr`), and MCP `initialize` `instructions`.
pub const PRIVACY_BOUNDARY_NOTICE: &str = "\
Privacy boundary: Your Catalog and all local Interpreters (OCR, speech-to-text, visual embeddings, \
and Clef Decision models) stay 100% local on this Mac — source Items are indexed in place and never \
uploaded during indexing. However, connecting a non-private cloud LLM as an Agent will send the \
data returned by MCP tools (search Matches, peek excerpts/keyframes/transcripts/Decisions, and \
Action plans) off-host to that provider. Prefer local models or a trusted privacy-preserving \
provider when connecting an Agent.";

/// Returns the canonical Privacy boundary warning string (ADR 0006).
pub fn privacy_boundary_notice() -> &'static str {
    PRIVACY_BOUNDARY_NOTICE
}

/// Builds a standard copy-paste MCP client JSON configuration object for `oe mcp serve`.
pub fn build_mcp_client_config(
    command: &str,
    catalog_path: Option<&std::path::Path>,
    policy_path: Option<&std::path::Path>,
) -> Value {
    build_mcp_client_config_with_options(command, catalog_path, policy_path, false)
}

/// Builds a copy-paste MCP Agent JSON configuration object for `oe mcp serve`,
/// optionally enabling `--policy-only-execution`.
pub fn build_mcp_client_config_with_options(
    command: &str,
    catalog_path: Option<&std::path::Path>,
    policy_path: Option<&std::path::Path>,
    policy_only_execution: bool,
) -> Value {
    let mut args: Vec<String> = Vec::new();
    if let Some(catalog) = catalog_path {
        args.push("--catalog".to_string());
        args.push(catalog.to_string_lossy().into_owned());
    }
    args.push("mcp".to_string());
    args.push("serve".to_string());
    if let Some(policy) = policy_path {
        args.push("--policy".to_string());
        args.push(policy.to_string_lossy().into_owned());
    }
    if policy_only_execution {
        args.push("--policy-only-execution".to_string());
    }

    json!({
        "mcpServers": {
            "organize-everything": {
                "command": command,
                "args": args
            }
        }
    })
}

pub struct McpServer {
    catalog: Catalog,
    policy: ApprovalPolicy,
    decision_interpreter: Box<dyn DecisionInterpreter>,
    policy_only_execution: bool,
}

impl McpServer {
    pub fn new(catalog: Catalog, policy: ApprovalPolicy) -> Self {
        Self {
            catalog,
            policy,
            decision_interpreter: Box::new(OllamaClefInterpreter::new(
                DEFAULT_OLLAMA_URL,
                DEFAULT_CLEF_MODEL,
            )),
            policy_only_execution: false,
        }
    }

    pub fn with_decision_interpreter(mut self, interpreter: Box<dyn DecisionInterpreter>) -> Self {
        self.decision_interpreter = interpreter;
        self
    }

    /// When enabled, rejects MCP `execute_action_plan` requests with `approved_by_owner: true`
    /// so only Actions matched by the server-side Approval policy can execute over MCP.
    pub fn with_policy_only_execution(mut self, enabled: bool) -> Self {
        self.policy_only_execution = enabled;
        self
    }

    pub fn policy_only_execution(&self) -> bool {
        self.policy_only_execution
    }

    /// Runs the newline-delimited JSON-RPC 2.0 MCP stdio loop until EOF.
    ///
    /// Never writes non-protocol text to `writer` (`stdout`); all JSON-RPC responses are emitted
    /// as single-line UTF-8 JSON frames terminated by `\n`.
    pub fn serve_stdio<R: BufRead, W: Write>(
        &mut self,
        mut reader: R,
        mut writer: W,
    ) -> std::io::Result<()> {
        let mut line = String::new();
        loop {
            line.clear();
            let bytes_read = reader.read_line(&mut line)?;
            if bytes_read == 0 {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            let response = match serde_json::from_str::<Value>(trimmed) {
                Ok(msg) => self.handle_message(&msg),
                Err(err) => Some(jsonrpc_error(
                    Value::Null,
                    -32700,
                    format!("Parse error: {err}"),
                )),
            };

            if let Some(resp) = response {
                serde_json::to_writer(&mut writer, &resp).map_err(std::io::Error::other)?;
                writer.write_all(b"\n")?;
                writer.flush()?;
            }
        }
        Ok(())
    }

    /// Handles a single JSON-RPC 2.0 message, returning `None` for notifications.
    pub fn handle_message(&mut self, msg: &Value) -> Option<Value> {
        let Some(obj) = msg.as_object() else {
            return Some(jsonrpc_error(
                Value::Null,
                -32600,
                "Invalid Request: expected JSON object",
            ));
        };

        let id = obj.get("id").cloned();
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            return id.map(|req_id| {
                jsonrpc_error(req_id, -32600, "Invalid Request: missing string 'method'")
            });
        };

        // Notifications (no `id` or `notifications/*`) never produce a response.
        let req_id = id?;

        if method.starts_with("notifications/") {
            return None;
        }

        let params = obj.get("params").cloned().unwrap_or(Value::Null);

        match method {
            "initialize" => Some(self.handle_initialize(req_id, &params)),
            "ping" => Some(jsonrpc_ok(req_id, json!({}))),
            "tools/list" => Some(jsonrpc_ok(
                req_id,
                json!({ "tools": tool_definitions_for_config(self.policy_only_execution) }),
            )),
            "tools/call" => Some(self.handle_tool_call(req_id, &params)),
            other => Some(jsonrpc_error(
                req_id,
                -32601,
                format!("Method not found: '{other}'"),
            )),
        }
    }

    fn handle_initialize(&self, id: Value, _params: &Value) -> Value {
        jsonrpc_ok(
            id,
            json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {
                    "tools": {
                        "listChanged": false
                    }
                },
                "serverInfo": {
                    "name": "organize-everything",
                    "version": env!("CARGO_PKG_VERSION")
                },
                "instructions": privacy_boundary_notice()
            }),
        )
    }

    fn handle_tool_call(&mut self, id: Value, params: &Value) -> Value {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return jsonrpc_error(id, -32602, "tools/call requires string 'name'");
        };
        let args = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));

        let outcome: Result<ToolCallOutcome, String> = match name {
            "search" => self.tool_search(&args).map(ToolCallOutcome::json),
            "peek" => self.tool_peek(&args),
            "triage" => self.tool_triage(&args).map(ToolCallOutcome::json),
            "propose_action_plan" => self
                .tool_propose_action_plan(&args)
                .map(ToolCallOutcome::json),
            "execute_action_plan" => self
                .tool_execute_action_plan(&args)
                .map(ToolCallOutcome::json),
            "action_status" => self.tool_action_status(&args).map(ToolCallOutcome::json),
            "undo_action" => self.tool_undo_action(&args).map(ToolCallOutcome::json),
            unknown => {
                return jsonrpc_error(id, -32602, format!("Unknown tool: '{unknown}'"));
            }
        };

        match outcome {
            Ok(out) => jsonrpc_ok(id, tool_result_ok(out.payload, out.images)),
            Err(message) => jsonrpc_ok(id, tool_result_err(message)),
        }
    }

    fn tool_search(&self, args: &Value) -> Result<Value, String> {
        let input: SearchToolArgs = serde_json::from_value(args.clone())
            .map_err(|e| format!("invalid search args: {e}"))?;

        let raw_limit = input.limit.unwrap_or(DEFAULT_SEARCH_LIMIT);
        let applied_limit = raw_limit.clamp(1, MAX_MCP_SEARCH_LIMIT);
        let raw_snippet = input.max_snippet_chars.unwrap_or(DEFAULT_MAX_SNIPPET_CHARS);
        let applied_max_snippet_chars = raw_snippet.clamp(1, MAX_MCP_SNIPPET_CHARS);
        let clamped = applied_limit != raw_limit || applied_max_snippet_chars != raw_snippet;

        let mut decision_filters = Vec::with_capacity(input.decisions.len());
        for raw in input.decisions {
            decision_filters.push(parse_decision_filter_input(raw)?);
        }

        let query_text = input.query.filter(|s| !s.trim().is_empty());
        let image_path = input
            .image_path
            .filter(|s| !s.trim().is_empty())
            .or_else(|| input.image_item_id.map(|id| format!("item:{id}")));

        if query_text.is_some() && image_path.is_some() {
            return Err(
                "provide either 'query' or 'image_path'/'image_item_id', not both".to_string(),
            );
        }

        let mut sq = match (query_text.as_deref(), image_path.as_deref()) {
            (Some(text), None) => SearchQuery::new(text),
            (None, Some(img)) => {
                SearchQuery::from_image(img).with_exclude_self(!input.include_self.unwrap_or(false))
            }
            (None, None) if !decision_filters.is_empty() => {
                SearchQuery::from_decisions(decision_filters.clone())
            }
            _ => {
                return Err(
                    "search requires at least one of 'query', 'image_path', or 'decisions'"
                        .to_string(),
                );
            }
        }
        .with_limit(applied_limit)
        .with_max_snippet_chars(applied_max_snippet_chars);

        if let Some(floor) = input.min_visual_similarity {
            if !floor.is_finite() || !(-1.0..=1.0).contains(&floor) {
                return Err(format!(
                    "min_visual_similarity must be finite in -1.0..=1.0, got {floor}"
                ));
            }
            sq = sq.with_min_visual_similarity(floor);
        }

        if query_text.is_some() || image_path.is_some() {
            for f in decision_filters {
                sq = sq.with_decision_filter(f);
            }
        }
        if let Some(src) = input.source.filter(|s| !s.trim().is_empty()) {
            sq = sq.with_source(src);
        }

        let matches = self.catalog.search(&sq).map_err(|e| e.to_string())?;
        let count = matches.len();
        Ok(json!({
            "matches": matches,
            "count": count,
            "applied_limit": applied_limit,
            "applied_max_snippet_chars": applied_max_snippet_chars,
            "clamped": clamped,
        }))
    }

    fn tool_peek(&self, args: &Value) -> Result<ToolCallOutcome, String> {
        let input: PeekToolArgs =
            serde_json::from_value(args.clone()).map_err(|e| format!("invalid peek args: {e}"))?;
        let locator_str = input.locator.as_deref().map(str::trim).unwrap_or("");
        if locator_str.is_empty() && input.item_id.is_none() {
            return Err("peek requires non-empty 'locator' or 'item_id'".to_string());
        }

        let raw_max_chars = input.max_chars.unwrap_or(DEFAULT_PEEK_MAX_CHARS);
        let applied_max_chars = raw_max_chars.clamp(1, MAX_MCP_PEEK_CHARS);
        let raw_dim = input
            .keyframe_max_dim
            .unwrap_or(DEFAULT_PEEK_KEYFRAME_MAX_DIM);
        let applied_keyframe_max_dim = raw_dim.clamp(MIN_MCP_KEYFRAME_DIM, MAX_MCP_KEYFRAME_DIM);
        let clamped = applied_max_chars != raw_max_chars || applied_keyframe_max_dim != raw_dim;

        let mut req = if let Some(item_id) = input.item_id {
            if locator_str.is_empty() {
                PeekRequest::from_item_id(item_id)
            } else {
                PeekRequest::new(locator_str).with_item_id(item_id)
            }
        } else {
            PeekRequest::new(locator_str)
        }
        .with_max_chars(applied_max_chars)
        .with_offset(input.offset.unwrap_or(0))
        .with_keyframe_max_dim(applied_keyframe_max_dim);

        if let Some(seg_id) = input.segment_id {
            req = req.with_segment_id(seg_id);
        }

        if let Some(views) = input.views {
            if views.is_empty() {
                return Err("'views' must not be empty when specified".to_string());
            }
            let mut parsed_views = Vec::with_capacity(views.len());
            for v in views {
                let pv = match v.trim().to_ascii_lowercase().as_str() {
                    "metadata" => PeekView::Metadata,
                    "excerpts" | "text" => PeekView::Excerpts,
                    "ocr" => PeekView::Ocr,
                    "keyframe" => PeekView::Keyframe,
                    "transcript" => PeekView::Transcript,
                    "decisions" => PeekView::Decisions,
                    other => {
                        return Err(format!(
                            "unknown peek view '{other}' (allowed: metadata, excerpts, ocr, keyframe, transcript, decisions)"
                        ));
                    }
                };
                if !parsed_views.contains(&pv) {
                    parsed_views.push(pv);
                }
            }
            req.views = parsed_views;
        }

        let result = self.catalog.peek(&req).map_err(|e| e.to_string())?;
        let mut images = Vec::new();
        let mut payload = serde_json::to_value(&result).map_err(|e| e.to_string())?;
        if let Some(kf) = &result.keyframe {
            images.push(McpImageBlock {
                mime_type: kf.mime_type.clone(),
                data_base64: kf.data_base64.clone(),
            });
            if let Some(kf_obj) = payload.get_mut("keyframe").and_then(Value::as_object_mut) {
                kf_obj.remove("data_base64");
                kf_obj.insert("delivered_as_image_block".to_string(), json!(true));
            }
        }
        if let Some(map) = payload.as_object_mut() {
            map.insert("applied_max_chars".to_string(), json!(applied_max_chars));
            map.insert(
                "applied_keyframe_max_dim".to_string(),
                json!(applied_keyframe_max_dim),
            );
            map.insert("clamped".to_string(), json!(clamped));
        }
        Ok(ToolCallOutcome { payload, images })
    }

    fn tool_triage(&self, args: &Value) -> Result<Value, String> {
        let input: TriageToolArgs = serde_json::from_value(args.clone())
            .map_err(|e| format!("invalid triage args: {e}"))?;

        let kind = input
            .kind
            .as_deref()
            .unwrap_or("noul")
            .trim()
            .to_ascii_lowercase();
        let schema_version = input
            .schema_version
            .as_deref()
            .unwrap_or(DEFAULT_DECISION_SCHEMA_VERSION);
        let q = match kind.as_str() {
            "noul" | "yes_no" | "yes/no" => {
                DecisionQuestion::noul(&input.question, &input.instructions)
            }
            "choice" => DecisionQuestion::choice(
                &input.question,
                &input.instructions,
                input.options.unwrap_or_default(),
            ),
            "score" => DecisionQuestion::score(
                &input.question,
                &input.instructions,
                input.min.unwrap_or(0.0),
                input.max.unwrap_or(10.0),
            ),
            other => {
                return Err(format!(
                    "unknown triage question kind '{other}' (allowed: noul, choice, score)"
                ));
            }
        }
        .with_schema_version(schema_version);
        q.validate().map_err(|e| e.to_string())?;

        // Default to non-persisting (`persist = false`); callers may set `persist: true` to store Decisions.
        let persist = input.persist.unwrap_or(false);
        let mut opts = TriageOptions::default().with_persist(persist);
        if let Some(exp) = input.expected_outcome.or(input.expect) {
            opts = opts.with_expected_outcome(exp);
        }
        if let Some(mc) = input.min_confidence {
            opts = opts.with_min_confidence(mc);
        }
        if let Some(ms) = input.min_score {
            opts = opts.with_min_score(ms);
        }
        if let Some(k) = input.top_k.or(input.top) {
            opts = opts.with_top_k(k.clamp(1, MAX_MCP_TRIAGE_LIMIT));
        }

        if let Some(raw_messages) = input.messages {
            let mut texts = Vec::with_capacity(raw_messages.len());
            for (idx, item) in raw_messages
                .into_iter()
                .take(MAX_MCP_TRIAGE_LIMIT)
                .enumerate()
            {
                match item {
                    TriageMessageInput::Plain(text) => {
                        texts.push(TriageTextInput::new(format!("msg-{}", idx + 1), text));
                    }
                    TriageMessageInput::Structured { id, text } => {
                        texts.push(TriageTextInput::new(
                            id.unwrap_or_else(|| format!("msg-{}", idx + 1)),
                            text,
                        ));
                    }
                }
            }
            let report = triage_texts(
                &texts,
                std::slice::from_ref(&q),
                self.decision_interpreter.as_ref(),
                &opts.with_persist(false),
            )
            .map_err(|e| e.to_string())?;
            return serde_json::to_value(&report).map_err(|e| e.to_string());
        }

        let limit = input.limit.unwrap_or(50).clamp(1, MAX_MCP_TRIAGE_LIMIT);
        let candidates = if let Some(locators) = input.locators.filter(|v| !v.is_empty()) {
            let mut out = Vec::with_capacity(locators.len().min(limit));
            for loc in locators.into_iter().take(limit) {
                out.push(
                    self.catalog
                        .match_for_locator(&loc, DEFAULT_MAX_SNIPPET_CHARS)
                        .map_err(|e| e.to_string())?,
                );
            }
            out
        } else if let Some(query_text) = input.query.filter(|s| !s.trim().is_empty()) {
            let mut sq = SearchQuery::new(query_text)
                .with_limit(limit)
                .with_max_snippet_chars(DEFAULT_MAX_SNIPPET_CHARS);
            if let Some(src) = input.source.filter(|s| !s.trim().is_empty()) {
                sq = sq.with_source(src);
            }
            self.catalog.search(&sq).map_err(|e| e.to_string())?
        } else if input.all.unwrap_or(false) || input.source.is_some() {
            self.catalog
                .list_active_matches(input.source.as_deref(), limit, DEFAULT_MAX_SNIPPET_CHARS)
                .map_err(|e| e.to_string())?
        } else {
            return Err(
                "triage requires 'messages', 'locators', 'query', 'source', or 'all: true'"
                    .to_string(),
            );
        };

        let report = self
            .catalog
            .triage_matches(
                &candidates,
                std::slice::from_ref(&q),
                self.decision_interpreter.as_ref(),
                &opts,
            )
            .map_err(|e| e.to_string())?;
        serde_json::to_value(&report).map_err(|e| e.to_string())
    }

    fn tool_propose_action_plan(&self, args: &Value) -> Result<Value, String> {
        let obj = args
            .as_object()
            .ok_or_else(|| "propose_action_plan arguments must be a JSON object".to_string())?;
        if !obj.contains_key("actions") {
            return Err("propose_action_plan requires an 'actions' array".to_string());
        }
        let raw_json = serde_json::to_string(args).map_err(|e| e.to_string())?;
        let input = ActionPlanInput::from_json_str(&raw_json).map_err(|e| e.to_string())?;
        let plan = propose_action_plan(
            &self.catalog,
            &input.actions,
            &self.policy,
            input.note.as_deref(),
        )
        .map_err(|e| e.to_string())?;
        serde_json::to_value(&plan).map_err(|e| e.to_string())
    }

    fn tool_execute_action_plan(&mut self, args: &Value) -> Result<Value, String> {
        let input: ExecuteActionPlanArgs = serde_json::from_value(args.clone())
            .map_err(|e| format!("invalid execute_action_plan args: {e}"))?;
        if input.plan_id.trim().is_empty() {
            return Err("execute_action_plan requires non-empty 'plan_id'".to_string());
        }
        let approved_by_owner = input.approved_by_owner.unwrap_or(false);
        if self.policy_only_execution && approved_by_owner {
            return Err(
                "execute_action_plan rejected: server is running with --policy-only-execution; \
                 MCP Agents cannot set approved_by_owner=true (Actions must satisfy the Owner's \
                 Approval policy or be executed out of band via 'oe plan execute --yes')"
                    .to_string(),
            );
        }
        let policy_override = self.policy_only_execution.then_some(&self.policy);
        let report = execute_plan_with_policy(
            &mut self.catalog,
            &input.plan_id,
            approved_by_owner,
            policy_override,
        )
        .map_err(|e| e.to_string())?;
        serde_json::to_value(&report).map_err(|e| e.to_string())
    }

    fn tool_action_status(&self, args: &Value) -> Result<Value, String> {
        let input: ActionStatusArgs = serde_json::from_value(args.clone())
            .map_err(|e| format!("invalid action_status args: {e}"))?;
        let limit = input.limit.unwrap_or(25).clamp(1, MAX_MCP_STATUS_LIMIT);
        let include_journal = input.include_journal.unwrap_or(true);

        if let Some(plan_id) = input.plan_id.filter(|s| !s.trim().is_empty()) {
            let plan = get_action_plan(&self.catalog, &plan_id).map_err(|e| e.to_string())?;
            let journal_entries = if include_journal {
                list_action_journal(&self.catalog, Some(&plan_id))
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .take(limit)
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            return Ok(json!({
                "plan": plan,
                "journal_entries": journal_entries,
            }));
        }

        let plans: Vec<_> = list_action_plans(&self.catalog)
            .map_err(|e| e.to_string())?
            .into_iter()
            .take(limit)
            .collect();
        let journal_entries = if include_journal {
            list_action_journal(&self.catalog, None)
                .map_err(|e| e.to_string())?
                .into_iter()
                .take(limit)
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        Ok(json!({
            "plans": plans,
            "journal_entries": journal_entries,
            "applied_limit": limit,
        }))
    }

    fn tool_undo_action(&mut self, args: &Value) -> Result<Value, String> {
        let input: UndoActionArgs = serde_json::from_value(args.clone())
            .map_err(|e| format!("invalid undo_action args: {e}"))?;
        let plan_id = input.plan_id.filter(|s| !s.trim().is_empty());
        if plan_id.is_some() && input.action_id.is_some() {
            return Err("undo_action accepts at most one of 'plan_id' or 'action_id'".to_string());
        }

        let report = if let Some(pid) = plan_id {
            undo_plan(&mut self.catalog, &pid)
        } else if let Some(aid) = input.action_id {
            undo_action(&mut self.catalog, aid)
        } else {
            undo_last_plan(&mut self.catalog)
        }
        .map_err(|e| e.to_string())?;

        serde_json::to_value(&report).map_err(|e| e.to_string())
    }
}

#[derive(Debug, Deserialize)]
struct ExecuteActionPlanArgs {
    plan_id: String,
    #[serde(default)]
    approved_by_owner: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct ActionStatusArgs {
    #[serde(default)]
    plan_id: Option<String>,
    #[serde(default)]
    include_journal: Option<bool>,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct UndoActionArgs {
    #[serde(default)]
    plan_id: Option<String>,
    #[serde(default)]
    action_id: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum TriageMessageInput {
    Plain(String),
    Structured {
        #[serde(default)]
        id: Option<String>,
        text: String,
    },
}

#[derive(Debug, Deserialize)]
struct TriageToolArgs {
    question: String,
    instructions: String,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    options: Option<Vec<String>>,
    #[serde(default)]
    min: Option<f64>,
    #[serde(default)]
    max: Option<f64>,
    #[serde(default)]
    schema_version: Option<String>,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    locators: Option<Vec<String>>,
    #[serde(default)]
    all: Option<bool>,
    #[serde(default)]
    messages: Option<Vec<TriageMessageInput>>,
    #[serde(default)]
    expected_outcome: Option<String>,
    #[serde(default)]
    expect: Option<String>,
    #[serde(default)]
    min_confidence: Option<f64>,
    #[serde(default)]
    min_score: Option<f64>,
    #[serde(default)]
    top_k: Option<usize>,
    #[serde(default)]
    top: Option<usize>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    persist: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum DecisionFilterInput {
    Shorthand(String),
    Structured(DecisionFilter),
}

fn parse_decision_filter_input(input: DecisionFilterInput) -> Result<DecisionFilter, String> {
    match input {
        DecisionFilterInput::Structured(filter) => {
            if filter.question_key.trim().is_empty() {
                return Err("decision filter 'question_key' must not be empty".to_string());
            }
            Ok(filter)
        }
        DecisionFilterInput::Shorthand(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err("decision filter string must not be empty".to_string());
            }
            if let Some((key, outcome)) = trimmed.split_once('=') {
                let key = key.trim();
                let outcome = outcome.trim();
                if key.is_empty() || outcome.is_empty() {
                    return Err(format!(
                        "invalid decision filter '{raw}'; expected 'key' or 'key=outcome'"
                    ));
                }
                Ok(DecisionFilter::new(key).with_outcome(outcome))
            } else {
                Ok(DecisionFilter::new(trimmed))
            }
        }
    }
}

struct McpImageBlock {
    mime_type: String,
    data_base64: String,
}

struct ToolCallOutcome {
    payload: Value,
    images: Vec<McpImageBlock>,
}

impl ToolCallOutcome {
    fn json(payload: Value) -> Self {
        Self {
            payload,
            images: Vec::new(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct SearchToolArgs {
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    image_path: Option<String>,
    #[serde(default)]
    image_item_id: Option<i64>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    decisions: Vec<DecisionFilterInput>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    max_snippet_chars: Option<usize>,
    #[serde(default)]
    min_visual_similarity: Option<f32>,
    #[serde(default)]
    include_self: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct PeekToolArgs {
    #[serde(default)]
    locator: Option<String>,
    #[serde(default)]
    item_id: Option<i64>,
    #[serde(default)]
    segment_id: Option<i64>,
    #[serde(default)]
    views: Option<Vec<String>>,
    #[serde(default)]
    max_chars: Option<usize>,
    #[serde(default)]
    offset: Option<usize>,
    #[serde(default)]
    keyframe_max_dim: Option<u32>,
}

fn tool_result_ok(payload: Value, images: Vec<McpImageBlock>) -> Value {
    let text = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string());
    let mut content = vec![json!({
        "type": "text",
        "text": text
    })];
    for img in images {
        content.push(json!({
            "type": "image",
            "data": img.data_base64,
            "mimeType": img.mime_type
        }));
    }
    json!({
        "content": content,
        "isError": false
    })
}

fn tool_result_err(message: String) -> Value {
    json!({
        "content": [
            {
                "type": "text",
                "text": message
            }
        ],
        "isError": true
    })
}

fn jsonrpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn jsonrpc_error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into()
        }
    })
}

/// Returns the 7 standard MCP tool definitions with explicit ADR 0004 & ADR 0005 annotations.
pub fn tool_definitions() -> Vec<Value> {
    tool_definitions_for_config(false)
}

fn tool_definitions_for_config(policy_only_execution: bool) -> Vec<Value> {
    let execute_description = if policy_only_execution {
        "Execute a staged, reversible Action plan after pre-flight verification and append every \
         change to the Action journal for undo. Server is in --policy-only-execution mode: \
         `approved_by_owner: true` is rejected over MCP; only plans whose Actions all satisfy the \
         Owner's server-side Approval policy auto-approve rules may execute here."
    } else {
        "Execute a staged, reversible Action plan after pre-flight verification and append every \
         change to the Action journal for undo. Unapproved plans remain staged unless \
         `approved_by_owner: true` or all Actions satisfy the Owner's Approval policy auto-approve rules."
    };
    let approved_by_owner_description = if policy_only_execution {
        "Disabled in --policy-only-execution mode (passing true is rejected by the server)."
    } else {
        "Set to true only after explicit Owner approval for plans requiring confirmation."
    };
    vec![
        json!({
            "name": "search",
            "description": "Search the local Catalog and return strictly bounded, compact Matches (item_id, locator, Source, Segment timestamp, relevance score, and short snippet). Provide EITHER 'query' (text/hybrid visual) OR 'image_path'/'image_item_id' (image-to-image similarity) — never both — optionally combined with Source and Decision filters.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Natural-language lexical or hybrid visual search query (mutually exclusive with image_path / image_item_id)."
                    },
                    "image_path": {
                        "type": "string",
                        "description": "Path to a reference image (or 'item:<id>') for visual similarity search across Images and video Segments (mutually exclusive with query)."
                    },
                    "image_item_id": {
                        "type": "integer",
                        "description": "Catalog item_id of a reference image for visual similarity search (avoids Unicode filename issues; mutually exclusive with query)."
                    },
                    "source": {
                        "type": "string",
                        "description": "Restrict Matches to a registered Source name."
                    },
                    "decisions": {
                        "type": "array",
                        "description": "Filter Matches by stored Decisions. Each entry may be a shorthand string (`key` or `key=outcome`) or an object `{ question_key, expected_outcome?, min_confidence?, min_score?, schema_version?, model_id? }`.",
                        "items": {
                            "oneOf": [
                                { "type": "string" },
                                {
                                    "type": "object",
                                    "properties": {
                                        "question_key": { "type": "string" },
                                        "expected_outcome": { "type": "string" },
                                        "min_confidence": { "type": "number" },
                                        "min_score": { "type": "number" },
                                        "schema_version": { "type": "string" },
                                        "model_id": { "type": "string" }
                                    },
                                    "required": ["question_key"]
                                }
                            ]
                        }
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_MCP_SEARCH_LIMIT,
                        "default": DEFAULT_SEARCH_LIMIT,
                        "description": "Maximum number of Matches to return (hard-clamped at server)."
                    },
                    "max_snippet_chars": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_MCP_SNIPPET_CHARS,
                        "default": DEFAULT_MAX_SNIPPET_CHARS,
                        "description": "Maximum characters per Match snippet (hard-clamped at server)."
                    },
                    "min_visual_similarity": {
                        "type": "number",
                        "minimum": -1.0,
                        "maximum": 1.0,
                        "description": "Optional minimum cosine similarity floor for visual matches (defaults to 0.18 for text queries, 0.0 for image similarity)."
                    },
                    "include_self": {
                        "type": "boolean",
                        "default": false,
                        "description": "When true, include the reference Item itself in image_path/image_item_id similarity results."
                    }
                }
            },
            "annotations": {
                "title": "Search Catalog",
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
        json!({
            "name": "peek",
            "description": "Perform a bounded, targeted Peek on a specific Match by `item_id` or `locator` (`path`, `item:<id>`, or `path#start_ms-end_ms`) to inspect short OCR/text excerpts, a single resized keyframe (returned as a native MCP image block), a paginated transcript window, or stored Decisions without flooding context.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "item_id": {
                        "type": "integer",
                        "description": "Catalog item_id from search Matches (recommended; avoids Unicode filename quirks like macOS U+202F spaces)."
                    },
                    "locator": {
                        "type": "string",
                        "description": "Native Item locator, `item:<id>`, or Segment timestamp locator (`path#start_ms-end_ms`). Optional when `item_id` is supplied."
                    },
                    "segment_id": {
                        "type": "integer",
                        "description": "Optional explicit Segment ID to inspect on an audio/video Item."
                    },
                    "views": {
                        "type": "array",
                        "items": {
                            "type": "string",
                            "enum": ["metadata", "excerpts", "ocr", "keyframe", "transcript", "decisions"]
                        },
                        "default": ["excerpts"],
                        "description": "Which bounded views to include (`metadata` alone returns only Item/Segment metadata without excerpts, keyframe, transcript, or decisions)."
                    },
                    "max_chars": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_MCP_PEEK_CHARS,
                        "default": DEFAULT_PEEK_MAX_CHARS,
                        "description": "Maximum characters per excerpt/transcript window (hard-clamped at server)."
                    },
                    "offset": {
                        "type": "integer",
                        "minimum": 0,
                        "default": 0,
                        "description": "Character pagination offset."
                    },
                    "keyframe_max_dim": {
                        "type": "integer",
                        "minimum": MIN_MCP_KEYFRAME_DIM,
                        "maximum": MAX_MCP_KEYFRAME_DIM,
                        "default": DEFAULT_PEEK_KEYFRAME_MAX_DIM,
                        "description": "Maximum width/height in pixels for extracted JPEG keyframes (hard-clamped at server)."
                    }
                }
            },
            "annotations": {
                "title": "Peek Match",
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
        json!({
            "name": "triage",
            "description": "Evaluate a typed local Clef Decision question (`noul`, `choice`, or `score`) over Catalog Matches or a list of text messages. Defaults to read-only (`persist: false`).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "question": {
                        "type": "string",
                        "description": "Decision question key (e.g. `clutter`, `bucket`, `urgency`)."
                    },
                    "instructions": {
                        "type": "string",
                        "description": "Instructions defining the typed Decision question."
                    },
                    "kind": {
                        "type": "string",
                        "enum": ["noul", "choice", "score"],
                        "default": "noul",
                        "description": "Typed Decision kind."
                    },
                    "options": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Allowed options when `kind` is `choice` (at least 2)."
                    },
                    "min": {
                        "type": "number",
                        "default": 0.0,
                        "description": "Minimum bound when `kind` is `score`."
                    },
                    "max": {
                        "type": "number",
                        "default": 10.0,
                        "description": "Maximum bound when `kind` is `score`."
                    },
                    "schema_version": {
                        "type": "string",
                        "default": "1",
                        "description": "Schema version tag for the Decision question."
                    },
                    "query": {
                        "type": "string",
                        "description": "Optional search query selecting Catalog Matches to triage."
                    },
                    "source": {
                        "type": "string",
                        "description": "Optional Source filter for Catalog triage."
                    },
                    "locators": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Explicit Item or Segment locators to triage."
                    },
                    "all": {
                        "type": "boolean",
                        "default": false,
                        "description": "Evaluate all active Items in the Catalog (or `source`)."
                    },
                    "messages": {
                        "type": "array",
                        "description": "List of text messages (`string` or `{ id, text }`) to triage without touching the Catalog.",
                        "items": {
                            "oneOf": [
                                { "type": "string" },
                                {
                                    "type": "object",
                                    "properties": {
                                        "id": { "type": "string" },
                                        "text": { "type": "string" }
                                    },
                                    "required": ["text"]
                                }
                            ]
                        }
                    },
                    "expected_outcome": {
                        "type": "string",
                        "description": "Filter selected triage candidates to this Decision outcome (e.g. `yes`)."
                    },
                    "min_confidence": {
                        "type": "number",
                        "description": "Minimum calibrated confidence threshold (0.0..=1.0)."
                    },
                    "min_score": {
                        "type": "number",
                        "description": "Minimum numeric score threshold for `score` questions."
                    },
                    "top_k": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Maximum number of top-ranked candidates to return."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_MCP_TRIAGE_LIMIT,
                        "default": 50,
                        "description": "Maximum number of Catalog candidates to evaluate (hard-clamped at server)."
                    },
                    "persist": {
                        "type": "boolean",
                        "default": false,
                        "description": "Whether to persist evaluated Decisions into the SQLite Catalog (defaults to false / read-only)."
                    }
                },
                "required": ["question", "instructions"]
            },
            "annotations": {
                "title": "Triage with Decision Model",
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
        json!({
            "name": "propose_action_plan",
            "description": "Stage a previewable, reversible Action plan (`move`, `rename`, `archive`, `export`, or `tag` — permanent deletion is forbidden) in SQLite without mutating disk, evaluated against the Owner's Approval policy.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "actions": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "type": "object",
                            "properties": {
                                "kind": {
                                    "type": "string",
                                    "enum": ["move", "rename", "archive", "export", "tag"],
                                    "description": "Reversible Action kind: `move`, `rename`, `archive`, `export`, or `tag`. Permanent deletion verbs are rejected."
                                },
                                "before_locator": {
                                    "type": "string",
                                    "description": "Current locator of the indexed Item."
                                },
                                "after_locator": {
                                    "type": "string",
                                    "description": "Target locator (for `move`/`export`, or explicit path for `rename`/`archive`)."
                                },
                                "new_name": {
                                    "type": "string",
                                    "description": "New filename in the same folder (for `rename`)."
                                },
                                "archive_dir": {
                                    "type": "string",
                                    "description": "Destination archive directory (for `archive`)."
                                },
                                "tag": {
                                    "type": "string",
                                    "description": "Tag name to attach reversibly to the Item (for `tag`)."
                                },
                                "reason": {
                                    "type": "string",
                                    "description": "Optional human-readable justification."
                                }
                            },
                            "required": ["kind", "before_locator"]
                        }
                    },
                    "note": {
                        "type": "string",
                        "description": "Optional summary note stored with the Action plan."
                    }
                },
                "required": ["actions"]
            },
            "annotations": {
                "title": "Propose Reversible Action Plan",
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": false
            }
        }),
        json!({
            "name": "execute_action_plan",
            "description": execute_description,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "plan_id": {
                        "type": "string",
                        "description": "ID of the staged Action plan returned by `propose_action_plan`."
                    },
                    "approved_by_owner": {
                        "type": "boolean",
                        "default": false,
                        "description": approved_by_owner_description
                    }
                },
                "required": ["plan_id"]
            },
            "annotations": {
                "title": "Execute Reversible Action Plan",
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": false
            }
        }),
        json!({
            "name": "action_status",
            "description": "Inspect a specific Action plan, list Action plans, or inspect the append-only Action journal.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "plan_id": {
                        "type": "string",
                        "description": "Optional Action plan ID to inspect along with its Action journal entries."
                    },
                    "include_journal": {
                        "type": "boolean",
                        "default": true,
                        "description": "Include Action journal entries in the response."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_MCP_STATUS_LIMIT,
                        "default": 25,
                        "description": "Maximum number of plans/journal entries to return (hard-clamped at server)."
                    }
                }
            },
            "annotations": {
                "title": "Inspect Action Plans and Journal",
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        }),
        json!({
            "name": "undo_action",
            "description": "Reverse the most recently executed Action plan, a specific `plan_id`, or a specific `action_id` from the Action journal, restoring original locators safely without clobbering newer files.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "plan_id": {
                        "type": "string",
                        "description": "Specific Action plan ID to undo."
                    },
                    "action_id": {
                        "type": "integer",
                        "description": "Specific Action journal entry ID to undo."
                    }
                }
            },
            "annotations": {
                "title": "Undo Action or Action Plan",
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": false
            }
        }),
    ]
}
