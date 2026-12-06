use organize_everything::action::{
    ActionKind, ApprovalPolicy, AutoApproveRule, DecisionRequirement,
};
use organize_everything::catalog::Catalog;
use organize_everything::interpreter::{
    DecisionInput, DecisionInterpreter, DecisionQuestion, DecisionQuestionKind, DecisionResult,
    InterpreterError, InterpreterSuite,
};
use organize_everything::mcp::{
    MAX_MCP_PEEK_CHARS, MAX_MCP_SEARCH_LIMIT, MAX_MCP_SNIPPET_CHARS, MCP_PROTOCOL_VERSION,
    McpServer, privacy_boundary_notice,
};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Cursor, Read, Write};
use std::process::{Command, Stdio};
use tempfile::TempDir;

fn send_stdio_requests(server: &mut McpServer, messages: &[Value]) -> Vec<Value> {
    let mut input = String::new();
    for msg in messages {
        input.push_str(&serde_json::to_string(msg).unwrap());
        input.push('\n');
    }
    let mut output = Vec::new();
    server
        .serve_stdio(Cursor::new(input.as_bytes()), &mut output)
        .unwrap();
    let stdout = String::from_utf8(output).unwrap();
    stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect()
}

#[test]
fn mcp_initialize_includes_privacy_boundary_and_tools_list_exposes_seven_annotated_tools() {
    let tmp = TempDir::new().unwrap();
    let catalog = Catalog::open(tmp.path().join("catalog.sqlite")).unwrap();
    let mut server = McpServer::new(catalog, ApprovalPolicy::confirm_all());

    let responses = send_stdio_requests(
        &mut server,
        &[
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": MCP_PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": { "name": "test-agent", "version": "0.1.0" }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "method": "notifications/initialized"
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "ping"
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/list"
            }),
        ],
    );

    // Notification must not emit a response, so exactly 3 responses for 4 messages.
    assert_eq!(responses.len(), 3, "responses: {responses:#?}");

    // 1. initialize
    let init = &responses[0];
    assert_eq!(init["jsonrpc"], "2.0");
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["protocolVersion"], MCP_PROTOCOL_VERSION);
    assert_eq!(init["result"]["serverInfo"]["name"], "organize-everything");
    let instructions = init["result"]["instructions"]
        .as_str()
        .expect("initialize result must include Privacy boundary instructions");
    assert_eq!(instructions, privacy_boundary_notice());
    let lower = instructions.to_lowercase();
    assert!(lower.contains("privacy boundary"), "notice: {instructions}");
    assert!(lower.contains("local"), "notice: {instructions}");
    assert!(lower.contains("cloud"), "notice: {instructions}");

    // 2. ping
    assert_eq!(responses[1]["id"], 2);
    assert!(responses[1]["result"].is_object());

    // 3. tools/list
    assert_eq!(responses[2]["id"], 3);
    let tools = responses[2]["result"]["tools"]
        .as_array()
        .expect("tools/list must return tools array");
    assert_eq!(tools.len(), 7, "expected 7 MCP tools, got: {tools:#?}");

    let expected: [(&str, bool, bool); 7] = [
        ("search", true, false),
        ("peek", true, false),
        ("triage", false, false),
        ("propose_action_plan", true, false),
        ("execute_action_plan", false, false),
        ("action_status", true, false),
        ("undo_action", false, false),
    ];

    for (name, read_only, destructive) in expected {
        let tool = tools
            .iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("missing tool '{name}' in tools/list"));
        assert!(
            tool["inputSchema"].is_object(),
            "tool '{name}' missing inputSchema"
        );
        let ann = &tool["annotations"];
        assert_eq!(
            ann["readOnlyHint"], read_only,
            "unexpected readOnlyHint for '{name}': {ann}"
        );
        assert_eq!(
            ann["destructiveHint"], destructive,
            "unexpected destructiveHint for '{name}': {ann}"
        );
        assert!(
            ann["idempotentHint"].is_boolean(),
            "tool '{name}' missing boolean idempotentHint: {ann}"
        );
        assert_eq!(
            ann["openWorldHint"], false,
            "local Catalog/Action tool '{name}' should have openWorldHint=false: {ann}"
        );
    }

    // Verify peek schema includes both "metadata" and "ocr" views.
    let peek_tool = tools.iter().find(|t| t["name"] == "peek").unwrap();
    let view_enum = peek_tool["inputSchema"]["properties"]["views"]["items"]["enum"]
        .as_array()
        .expect("peek views.items.enum must be an array");
    for required_view in [
        "metadata",
        "excerpts",
        "ocr",
        "keyframe",
        "transcript",
        "decisions",
    ] {
        assert!(
            view_enum.iter().any(|v| v == required_view),
            "peek schema missing view '{required_view}': {view_enum:?}"
        );
    }

    // Verify propose_action_plan schema advertises "export" and "tag" alongside move/rename/archive.
    let propose_tool = tools
        .iter()
        .find(|t| t["name"] == "propose_action_plan")
        .unwrap();
    let kind_prop =
        &propose_tool["inputSchema"]["properties"]["actions"]["items"]["properties"]["kind"];
    let kind_enum = kind_prop["enum"]
        .as_array()
        .expect("propose_action_plan action kind schema must include enum");
    for required_kind in ["move", "rename", "archive", "export", "tag"] {
        assert!(
            kind_enum.iter().any(|v| v == required_kind),
            "propose_action_plan schema missing kind '{required_kind}': {kind_enum:?}"
        );
    }
    assert!(
        propose_tool["inputSchema"]["properties"]["actions"]["items"]["properties"]["tag"]
            .is_object(),
        "propose_action_plan schema should include 'tag' property"
    );
}

fn call_tool(server: &mut McpServer, id: i64, name: &str, arguments: Value) -> (Value, bool) {
    let resp = server
        .handle_message(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {
                "name": name,
                "arguments": arguments
            }
        }))
        .expect("tools/call must return a JSON-RPC response");
    assert!(
        resp.get("error").is_none(),
        "unexpected JSON-RPC error for tool '{name}': {resp}"
    );
    let result = &resp["result"];
    let is_error = result["isError"].as_bool().unwrap_or(false);
    let text = result["content"][0]["text"]
        .as_str()
        .expect("tools/call must return text content");
    let parsed = serde_json::from_str::<Value>(text).unwrap_or_else(|_| Value::String(text.into()));
    (parsed, is_error)
}

#[test]
fn mcp_search_and_peek_enforce_strict_bounded_payload_clamping_and_decision_filters() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let docs_dir = tmp.path().join("Docs");
    std::fs::create_dir_all(&docs_dir).unwrap();

    // Create 60 docs matching "zephyr" with long bodies (> MAX_MCP_PEEK_CHARS) to test clamping.
    let long_body = format!(
        "zephyr architecture dossier {}",
        "alpha beta gamma delta ".repeat(400)
    );
    assert!(long_body.chars().count() > MAX_MCP_PEEK_CHARS + 500);
    for i in 0..60 {
        std::fs::write(
            docs_dir.join(format!("doc_{i:02}.md")),
            format!("Record {i:02}: {long_body}"),
        )
        .unwrap();
    }

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&docs_dir, Some("docs"))
        .unwrap();
    catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();

    // Attach a stored Decision to doc_00.md to test search decision filtering + peek decisions view.
    let doc0_locator = std::fs::canonicalize(docs_dir.join("doc_00.md"))
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let doc0_match = catalog.match_for_locator(&doc0_locator, 80).unwrap();
    let decision = DecisionResult::noul("clutter", "1", "clef-flash", 0.94).unwrap();
    catalog
        .store_decision(doc0_match.item_id, None, &decision)
        .unwrap();

    let mut server = McpServer::new(catalog, ApprovalPolicy::confirm_all());

    // 1. Search requesting huge limit and snippet size MUST be clamped to hard upper bounds.
    let (search_payload, is_error) = call_tool(
        &mut server,
        10,
        "search",
        json!({
            "query": "zephyr",
            "source": "docs",
            "limit": 10000,
            "max_snippet_chars": 999999
        }),
    );
    assert!(!is_error, "search failed: {search_payload}");
    let matches = search_payload["matches"].as_array().unwrap();
    assert_eq!(
        matches.len(),
        MAX_MCP_SEARCH_LIMIT,
        "search must clamp limit to MAX_MCP_SEARCH_LIMIT"
    );
    assert_eq!(search_payload["applied_limit"], MAX_MCP_SEARCH_LIMIT);
    assert_eq!(
        search_payload["applied_max_snippet_chars"],
        MAX_MCP_SNIPPET_CHARS
    );
    assert_eq!(search_payload["clamped"], true);
    for m in matches {
        let snippet = m["snippet"].as_str().unwrap();
        assert!(
            snippet.chars().count() <= MAX_MCP_SNIPPET_CHARS + 3,
            "snippet exceeded clamped upper bound: len={}",
            snippet.chars().count()
        );
    }

    // 2. Search with structured Decision filter returns only doc_00.md.
    let (filtered_payload, is_error) = call_tool(
        &mut server,
        11,
        "search",
        json!({
            "source": "docs",
            "decisions": [
                {
                    "question_key": "clutter",
                    "expected_outcome": "yes",
                    "min_confidence": 0.90
                }
            ]
        }),
    );
    assert!(!is_error, "decision search failed: {filtered_payload}");
    let filtered_matches = filtered_payload["matches"].as_array().unwrap();
    assert_eq!(filtered_matches.len(), 1);
    assert_eq!(filtered_matches[0]["locator"], doc0_locator);

    // 3. Peek requesting max_chars = 1_000_000 MUST clamp to MAX_MCP_PEEK_CHARS and include decisions view.
    let (peek_payload, is_error) = call_tool(
        &mut server,
        12,
        "peek",
        json!({
            "locator": doc0_locator,
            "views": ["excerpts", "decisions"],
            "max_chars": 1_000_000,
            "offset": 0
        }),
    );
    assert!(!is_error, "peek failed: {peek_payload}");
    assert_eq!(peek_payload["applied_max_chars"], MAX_MCP_PEEK_CHARS);
    let excerpts = peek_payload["excerpts"].as_array().unwrap();
    assert_eq!(excerpts.len(), 1);
    let excerpt_text = excerpts[0]["text"].as_str().unwrap();
    assert_eq!(excerpt_text.chars().count(), MAX_MCP_PEEK_CHARS);
    assert_eq!(excerpts[0]["truncated"], true);

    let decisions = peek_payload["decisions"].as_array().unwrap();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0]["question_key"], "clutter");
    assert_eq!(decisions[0]["outcome"], "yes");
}

struct KeywordDecisionStub;

impl DecisionInterpreter for KeywordDecisionStub {
    fn model_id(&self) -> &str {
        "clef-flash-stub"
    }

    fn evaluate(
        &self,
        input: &DecisionInput,
        questions: &[DecisionQuestion],
    ) -> Result<Vec<DecisionResult>, InterpreterError> {
        let mut out = Vec::with_capacity(questions.len());
        let text = input.text.as_deref().unwrap_or("").to_lowercase();
        for q in questions {
            match &q.kind {
                DecisionQuestionKind::Noul => {
                    let yes_prob = if text.contains("panic") || text.contains("debug") {
                        0.93
                    } else {
                        0.12
                    };
                    out.push(DecisionResult::noul(
                        &q.key,
                        &q.schema_version,
                        self.model_id(),
                        yes_prob,
                    )?);
                }
                _ => {
                    return Err(InterpreterError::DecisionValidation {
                        question_key: q.key.clone(),
                        message: "stub only implements noul".to_string(),
                    });
                }
            }
        }
        Ok(out)
    }
}

#[test]
fn mcp_triage_evaluates_messages_and_catalog_matches_defaulting_to_read_only() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let dir = tmp.path().join("Desktop");
    std::fs::create_dir_all(&dir).unwrap();

    let clutter_path = dir.join("panic_trace.log");
    let keeper_path = dir.join("tax_return.md");
    std::fs::write(&clutter_path, "panic: temporary debug stack trace").unwrap();
    std::fs::write(&keeper_path, "2026 annual tax filing receipt").unwrap();

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&dir, Some("desktop"))
        .unwrap();
    catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();

    let clutter_locator = std::fs::canonicalize(&clutter_path)
        .unwrap()
        .to_string_lossy()
        .into_owned();

    let mut server = McpServer::new(catalog, ApprovalPolicy::confirm_all())
        .with_decision_interpreter(Box::new(KeywordDecisionStub));

    // 1. Triage a list of text messages without touching the Catalog.
    let (msg_report, is_error) = call_tool(
        &mut server,
        20,
        "triage",
        json!({
            "messages": [
                { "id": "m1", "text": "debug trace from test run" },
                { "id": "m2", "text": "important contract PDF" }
            ],
            "question": "clutter",
            "instructions": "Is this temporary debug clutter?",
            "kind": "noul",
            "expected_outcome": "yes",
            "min_confidence": 0.8
        }),
    );
    assert!(!is_error, "message triage failed: {msg_report}");
    assert_eq!(msg_report["evaluated"], 2);
    let selected = msg_report["selected"].as_array().unwrap();
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0]["id"], "m1");

    // 2. Triage Catalog Matches with default persist=false (read-only).
    let (ro_report, is_error) = call_tool(
        &mut server,
        21,
        "triage",
        json!({
            "source": "desktop",
            "all": true,
            "question": "clutter",
            "instructions": "Is this temporary debug clutter?",
            "expected_outcome": "yes",
            "min_confidence": 0.85
        }),
    );
    assert!(!is_error, "catalog triage (read-only) failed: {ro_report}");
    assert_eq!(ro_report["evaluated"], 2);
    assert_eq!(ro_report["selected"].as_array().unwrap().len(), 1);
    assert_eq!(
        ro_report["selected"][0]["matched"]["locator"],
        clutter_locator
    );

    // Verify default persist=false did NOT write decisions into SQLite.
    let (peek_before, is_error) = call_tool(
        &mut server,
        22,
        "peek",
        json!({
            "locator": clutter_locator,
            "views": ["decisions"]
        }),
    );
    assert!(!is_error);
    assert_eq!(
        peek_before
            .get("decisions")
            .and_then(Value::as_array)
            .map_or(0, Vec::len),
        0,
        "default triage must not persist decisions when persist is omitted/false"
    );

    // 3. Triage with explicit persist=true stores the Decision in SQLite.
    let (_persist_report, is_error) = call_tool(
        &mut server,
        23,
        "triage",
        json!({
            "locators": [clutter_locator],
            "question": "clutter",
            "instructions": "Is this temporary debug clutter?",
            "persist": true
        }),
    );
    assert!(!is_error);

    let (peek_after, is_error) = call_tool(
        &mut server,
        24,
        "peek",
        json!({
            "locator": clutter_locator,
            "views": ["decisions"]
        }),
    );
    assert!(!is_error);
    assert_eq!(peek_after["decisions"].as_array().unwrap().len(), 1);
    assert_eq!(peek_after["decisions"][0]["outcome"], "yes");
}

#[test]
fn mcp_propose_rejects_permanent_delete_and_auto_approve_policy_executes_and_undoes() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let desktop = tmp.path().join("Desktop");
    let archive = tmp.path().join("Archive");
    std::fs::create_dir_all(&desktop).unwrap();

    let clutter_file = desktop.join("temp_debug.log");
    std::fs::write(&clutter_file, "temporary debug output from failed run").unwrap();

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&desktop, Some("desktop"))
        .unwrap();
    catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();

    let clutter_locator = std::fs::canonicalize(&clutter_file)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let item_id = catalog
        .match_for_locator(&clutter_locator, 80)
        .unwrap()
        .item_id;
    let dec = DecisionResult::noul("clutter", "1", "clef-flash", 0.96).unwrap();
    catalog.store_decision(item_id, None, &dec).unwrap();

    let policy = ApprovalPolicy::with_auto_rules(vec![
        AutoApproveRule::new("archive-desktop-clutter")
            .with_action_kind(ActionKind::Archive)
            .with_source_name("desktop")
            .with_destination_prefix(&archive)
            .with_decision(
                DecisionRequirement::new("clutter")
                    .with_expected_outcome("yes")
                    .with_min_confidence(0.85),
            ),
    ]);

    let mut server = McpServer::new(catalog, policy);

    // 1. Permanent deletion verbs MUST be rejected over MCP propose_action_plan.
    for verb in ["delete", "rm", "purge", "permanent_delete"] {
        let (err_val, is_error) = call_tool(
            &mut server,
            30,
            "propose_action_plan",
            json!({
                "actions": [
                    {
                        "kind": verb,
                        "before_locator": clutter_locator
                    }
                ]
            }),
        );
        assert!(
            is_error,
            "expected permanent delete verb '{verb}' to be rejected, got: {err_val}"
        );
        let msg = err_val.as_str().unwrap_or("").to_lowercase();
        assert!(
            msg.contains("permanent deletion") || msg.contains("forbidden"),
            "unexpected rejection message for '{verb}': {msg}"
        );
    }
    assert!(
        clutter_file.exists(),
        "file must remain untouched after rejected delete"
    );

    // 2. Propose an archive action matching the Approval policy auto-approve rule.
    let (staged, is_error) = call_tool(
        &mut server,
        31,
        "propose_action_plan",
        json!({
            "note": "Archive high-confidence clutter",
            "actions": [
                {
                    "kind": "archive",
                    "before_locator": clutter_locator,
                    "archive_dir": archive.to_string_lossy()
                }
            ]
        }),
    );
    assert!(!is_error, "propose_action_plan failed: {staged}");
    assert_eq!(staged["status"], "staged");
    assert_eq!(staged["all_auto_approved"], true);
    let plan_id = staged["id"].as_str().unwrap().to_string();
    assert!(clutter_file.exists(), "proposing must not mutate disk");

    // 3. Execute WITHOUT approved_by_owner=true succeeds because the Approval policy auto-approved it.
    let (exec_report, is_error) = call_tool(
        &mut server,
        32,
        "execute_action_plan",
        json!({
            "plan_id": plan_id,
            "approved_by_owner": false
        }),
    );
    assert!(!is_error, "auto-approved execute failed: {exec_report}");
    assert_eq!(exec_report["auto_approved"], true);
    assert_eq!(exec_report["executed_count"], 1);
    assert!(!clutter_file.exists());
    let archived_path = archive.join("temp_debug.log");
    assert!(archived_path.exists());

    // 4. Inspect action_status for the plan and journal entry.
    let (status, is_error) = call_tool(
        &mut server,
        33,
        "action_status",
        json!({
            "plan_id": plan_id
        }),
    );
    assert!(!is_error, "action_status failed: {status}");
    assert_eq!(status["plan"]["status"], "executed");
    let entries = status["journal_entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    let action_id = entries[0]["id"].as_i64().unwrap();

    // 5. Undo by specific action_id restores original file.
    let (undo_report, is_error) = call_tool(
        &mut server,
        34,
        "undo_action",
        json!({
            "action_id": action_id
        }),
    );
    assert!(!is_error, "undo_action failed: {undo_report}");
    assert_eq!(undo_report["restored_count"], 1);
    assert!(clutter_file.exists());
    assert!(!archived_path.exists());
}

fn oe_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_oe"))
}

#[test]
fn oe_mcp_setup_prints_privacy_boundary_warning_and_valid_mcp_config_snippet() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");

    // 1. Human-readable `oe mcp setup`
    let human_out = oe_bin()
        .args(["--catalog", catalog_path.to_str().unwrap(), "mcp", "setup"])
        .output()
        .unwrap();
    assert!(
        human_out.status.success(),
        "oe mcp setup failed: {}",
        String::from_utf8_lossy(&human_out.stderr)
    );
    let human_stdout = String::from_utf8(human_out.stdout).unwrap();
    assert!(
        human_stdout.contains(privacy_boundary_notice()),
        "human setup output must include canonical Privacy boundary notice:\n{human_stdout}"
    );
    // Extract the JSON snippet starting at the first '{' and verify it parses as valid MCP config.
    let json_start = human_stdout
        .find('{')
        .expect("human setup output must include a copy-paste JSON config snippet");
    let snippet: Value = serde_json::from_str(&human_stdout[json_start..])
        .expect("copy-paste MCP config snippet must be valid JSON");
    let entry = &snippet["mcpServers"]["organize-everything"];
    assert!(entry["command"].is_string(), "snippet: {snippet}");
    let args = entry["args"].as_array().unwrap();
    assert!(args.iter().any(|v| v == "mcp"));
    assert!(args.iter().any(|v| v == "serve"));

    // 2. Machine-readable `oe mcp setup --json`
    let json_out = oe_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "mcp",
            "setup",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        json_out.status.success(),
        "oe mcp setup --json failed: {}",
        String::from_utf8_lossy(&json_out.stderr)
    );
    let setup_json: Value = serde_json::from_slice(&json_out.stdout).unwrap();
    assert_eq!(
        setup_json["privacy_boundary_notice"],
        privacy_boundary_notice()
    );
    assert!(
        setup_json["mcpServers"]["organize-everything"]["command"].is_string(),
        "setup_json: {setup_json}"
    );
}

#[test]
fn oe_mcp_serve_stdio_end_to_end_search_peek_propose_approve_status_and_undo() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let source_dir = tmp.path().join("Inbox");
    let organized_dir = source_dir.join("Organized");
    std::fs::create_dir_all(&source_dir).unwrap();

    let report_path = source_dir.join("q4_budget_memo.md");
    std::fs::write(
        &report_path,
        "Confidential Q4 budget allocation memo for Project Borealis launch.",
    )
    .unwrap();

    // Index the fixture Source using the CLI before connecting over MCP stdio.
    let add_status = oe_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "source",
            "add",
            source_dir.to_str().unwrap(),
            "--name",
            "inbox",
        ])
        .output()
        .unwrap();
    assert!(add_status.status.success());

    let sync_status = oe_bin()
        .args(["--catalog", catalog_path.to_str().unwrap(), "sync"])
        .output()
        .unwrap();
    assert!(sync_status.status.success());

    let canonical_report = std::fs::canonicalize(&report_path)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let moved_target = std::fs::canonicalize(&source_dir)
        .unwrap()
        .join("Organized")
        .join("q4_budget_memo.md");

    // Spawn real `oe mcp serve` subprocess with piped stdin/stdout/stderr.
    let mut child = oe_bin()
        .args(["--catalog", catalog_path.to_str().unwrap(), "mcp", "serve"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let mut reader = BufReader::new(stdout);

    let send_and_recv = |stdin: &mut std::process::ChildStdin,
                         reader: &mut BufReader<std::process::ChildStdout>,
                         req: Value|
     -> Value {
        let line = serde_json::to_string(&req).unwrap();
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();

        let mut resp_line = String::new();
        let n = reader.read_line(&mut resp_line).unwrap();
        assert!(n > 0, "unexpected EOF on oe mcp serve stdout");
        serde_json::from_str::<Value>(&resp_line).unwrap_or_else(|err| {
            panic!("stdout line was not valid JSON-RPC ({err}): {resp_line:?}")
        })
    };

    let parse_tool_payload = |resp: &Value| -> (Value, bool) {
        assert!(
            resp.get("error").is_none(),
            "unexpected JSON-RPC error: {resp}"
        );
        let is_err = resp["result"]["isError"].as_bool().unwrap_or(false);
        let text = resp["result"]["content"][0]["text"].as_str().unwrap();
        let val =
            serde_json::from_str::<Value>(text).unwrap_or_else(|_| Value::String(text.into()));
        (val, is_err)
    };

    // 1. initialize
    let init_resp = send_and_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": { "name": "e2e-harness", "version": "1.0" }
            }
        }),
    );
    assert_eq!(init_resp["id"], 1);
    assert_eq!(
        init_resp["result"]["instructions"],
        privacy_boundary_notice()
    );

    // 2. notifications/initialized (must produce NO output)
    writeln!(
        stdin,
        "{}",
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })
    )
    .unwrap();
    stdin.flush().unwrap();

    // 3. tools/list (ensures notification did not emit an off-by-one response)
    let list_resp = send_and_recv(
        &mut stdin,
        &mut reader,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
    );
    assert_eq!(list_resp["id"], 2);
    assert_eq!(list_resp["result"]["tools"].as_array().unwrap().len(), 7);

    // 4. search -> finds fixture doc
    let search_resp = send_and_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "search",
                "arguments": { "query": "Project Borealis" }
            }
        }),
    );
    let (search_val, is_err) = parse_tool_payload(&search_resp);
    assert!(!is_err, "search failed: {search_val}");
    let matches = search_val["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 1);
    let matched_locator = matches[0]["locator"].as_str().unwrap().to_string();
    assert_eq!(matched_locator, canonical_report);

    // 5. peek -> inspects bounded excerpt
    let peek_resp = send_and_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "peek",
                "arguments": {
                    "locator": matched_locator,
                    "views": ["excerpts"],
                    "max_chars": 64
                }
            }
        }),
    );
    let (peek_val, is_err) = parse_tool_payload(&peek_resp);
    assert!(!is_err, "peek failed: {peek_val}");
    let excerpt = peek_val["excerpts"][0]["text"].as_str().unwrap();
    assert!(excerpt.contains("Q4 budget"));
    assert!(excerpt.chars().count() <= 64);

    // 6. propose_action_plan with permanent delete MUST be rejected over MCP stdio.
    let del_resp = send_and_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "propose_action_plan",
                "arguments": {
                    "actions": [
                        { "kind": "delete", "before_locator": matched_locator }
                    ]
                }
            }
        }),
    );
    let (del_val, is_err) = parse_tool_payload(&del_resp);
    assert!(is_err, "delete must be rejected over MCP: {del_val}");
    assert!(report_path.exists());

    // 7. propose_action_plan with reversible move -> stages without mutating disk.
    let propose_resp = send_and_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "propose_action_plan",
                "arguments": {
                    "note": "File Q4 memo into Organized",
                    "actions": [
                        {
                            "kind": "move",
                            "before_locator": matched_locator,
                            "after_locator": moved_target.to_string_lossy()
                        }
                    ]
                }
            }
        }),
    );
    let (plan_val, is_err) = parse_tool_payload(&propose_resp);
    assert!(!is_err, "propose_action_plan failed: {plan_val}");
    assert_eq!(plan_val["status"], "staged");
    assert_eq!(plan_val["requires_confirmation"], true);
    let plan_id = plan_val["id"].as_str().unwrap().to_string();
    assert!(report_path.exists(), "propose must never mutate disk");
    assert!(!moved_target.exists());

    // 8. execute_action_plan WITHOUT approval fails safely under confirm-all policy!
    let unapproved_resp = send_and_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "execute_action_plan",
                "arguments": {
                    "plan_id": plan_id,
                    "approved_by_owner": false
                }
            }
        }),
    );
    let (unapproved_val, is_err) = parse_tool_payload(&unapproved_resp);
    assert!(
        is_err,
        "unapproved execute must fail safely: {unapproved_val}"
    );
    assert!(
        report_path.exists(),
        "unapproved execute must leave file untouched"
    );
    assert!(!moved_target.exists());

    // Confirm plan is still staged via action_status.
    let staged_status_resp = send_and_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": {
                "name": "action_status",
                "arguments": { "plan_id": plan_id }
            }
        }),
    );
    let (staged_status, is_err) = parse_tool_payload(&staged_status_resp);
    assert!(!is_err);
    assert_eq!(staged_status["plan"]["status"], "staged");

    // 9. execute_action_plan WITH approved_by_owner: true succeeds and moves the file.
    let approved_resp = send_and_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": {
                "name": "execute_action_plan",
                "arguments": {
                    "plan_id": plan_id,
                    "approved_by_owner": true
                }
            }
        }),
    );
    let (exec_val, is_err) = parse_tool_payload(&approved_resp);
    assert!(!is_err, "approved execute failed: {exec_val}");
    assert_eq!(exec_val["executed_count"], 1);
    assert_eq!(exec_val["approved_by_owner"], true);
    assert!(!report_path.exists());
    assert!(moved_target.exists());
    assert!(organized_dir.exists());

    // 10. action_status reports executed plan and journal entry.
    let exec_status_resp = send_and_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "action_status",
                "arguments": { "plan_id": plan_id }
            }
        }),
    );
    let (exec_status, is_err) = parse_tool_payload(&exec_status_resp);
    assert!(!is_err);
    assert_eq!(exec_status["plan"]["status"], "executed");
    let journal = exec_status["journal_entries"].as_array().unwrap();
    assert_eq!(journal.len(), 1);
    assert_eq!(journal[0]["before_locator"], canonical_report);
    assert_eq!(
        journal[0]["after_locator"],
        moved_target.to_string_lossy().as_ref()
    );

    // 11. undo_action (no args -> most recent plan) restores file on disk and in Catalog search.
    let undo_resp = send_and_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "undo_action",
                "arguments": {}
            }
        }),
    );
    let (undo_val, is_err) = parse_tool_payload(&undo_resp);
    assert!(!is_err, "undo_action failed: {undo_val}");
    assert_eq!(undo_val["restored_count"], 1);
    assert!(
        report_path.exists(),
        "file must be restored at original path"
    );
    assert!(!moved_target.exists(), "moved file must no longer exist");

    // 12. search confirms the Catalog points back to the original locator.
    let post_undo_search = send_and_recv(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": {
                "name": "search",
                "arguments": { "query": "Project Borealis" }
            }
        }),
    );
    let (post_val, is_err) = parse_tool_payload(&post_undo_search);
    assert!(!is_err);
    assert_eq!(post_val["matches"][0]["locator"], canonical_report);

    // Close stdin cleanly and verify exit status + Privacy boundary notice on stderr.
    drop(stdin);
    let exit = child.wait().unwrap();
    assert!(exit.success(), "oe mcp serve exited with {exit}");

    let mut stderr_text = String::new();
    stderr.read_to_string(&mut stderr_text).unwrap();
    assert!(
        stderr_text.contains(privacy_boundary_notice()),
        "oe mcp serve must print Privacy boundary notice to stderr, got:\n{stderr_text}"
    );
}

#[test]
fn mcp_handles_jsonrpc_errors_cleanly_and_oe_mcp_serve_loads_policy_file() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let desktop = tmp.path().join("Desktop");
    let archive = tmp.path().join("Archive");
    std::fs::create_dir_all(&desktop).unwrap();

    let note_path = desktop.join("scratch.txt");
    std::fs::write(&note_path, "ephemeral scratch note for policy check").unwrap();

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&desktop, Some("desktop"))
        .unwrap();
    catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();
    let canonical_note = std::fs::canonicalize(&note_path)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    drop(catalog);

    // Write a TOML ApprovalPolicy file that auto-approves archiving from "desktop" into Archive.
    let policy_path = tmp.path().join("policy.toml");
    std::fs::write(
        &policy_path,
        format!(
            "mode = \"auto_rules\"\n\n[[auto_approve_rules]]\nname = \"auto-archive-desktop\"\naction_kind = \"archive\"\nsource_name = \"desktop\"\ndestination_prefix = \"{}\"\n",
            archive.to_string_lossy()
        ),
    )
    .unwrap();

    let mut child = oe_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "mcp",
            "serve",
            "--policy",
            policy_path.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());

    // 1. Malformed JSON -> -32700 Parse error
    writeln!(stdin, "{{not valid json").unwrap();
    // 2. Unknown JSON-RPC method -> -32601 Method not found
    writeln!(
        stdin,
        "{}",
        json!({ "jsonrpc": "2.0", "id": 100, "method": "resources/nonexistent" })
    )
    .unwrap();
    // 3. Unknown tool name -> -32602 Invalid params
    writeln!(
        stdin,
        "{}",
        json!({
            "jsonrpc": "2.0",
            "id": 101,
            "method": "tools/call",
            "params": { "name": "permanent_destroy", "arguments": {} }
        })
    )
    .unwrap();
    // 4. Propose an archive action matching the loaded TOML policy.
    writeln!(
        stdin,
        "{}",
        json!({
            "jsonrpc": "2.0",
            "id": 102,
            "method": "tools/call",
            "params": {
                "name": "propose_action_plan",
                "arguments": {
                    "actions": [
                        {
                            "kind": "archive",
                            "before_locator": canonical_note,
                            "archive_dir": archive.to_string_lossy()
                        }
                    ]
                }
            }
        })
    )
    .unwrap();
    stdin.flush().unwrap();

    let read_next = |reader: &mut BufReader<std::process::ChildStdout>| -> Value {
        let mut line = String::new();
        let n = reader.read_line(&mut line).unwrap();
        assert!(n > 0, "unexpected EOF");
        serde_json::from_str(&line).unwrap()
    };

    let parse_err = read_next(&mut reader);
    assert_eq!(parse_err["error"]["code"], -32700);

    let method_err = read_next(&mut reader);
    assert_eq!(method_err["id"], 100);
    assert_eq!(method_err["error"]["code"], -32601);

    let tool_err = read_next(&mut reader);
    assert_eq!(tool_err["id"], 101);
    assert_eq!(tool_err["error"]["code"], -32602);

    let staged_resp = read_next(&mut reader);
    assert_eq!(staged_resp["id"], 102);
    let staged_text = staged_resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    let staged: Value = serde_json::from_str(staged_text).unwrap();
    assert_eq!(staged["all_auto_approved"], true);
    let plan_id = staged["id"].as_str().unwrap().to_string();

    // 5. Execute without approved_by_owner=true succeeds via the loaded --policy file.
    writeln!(
        stdin,
        "{}",
        json!({
            "jsonrpc": "2.0",
            "id": 103,
            "method": "tools/call",
            "params": {
                "name": "execute_action_plan",
                "arguments": { "plan_id": plan_id }
            }
        })
    )
    .unwrap();
    stdin.flush().unwrap();

    let exec_resp = read_next(&mut reader);
    assert_eq!(exec_resp["id"], 103);
    assert_eq!(exec_resp["result"]["isError"], false);
    assert!(!note_path.exists());
    assert!(archive.join("scratch.txt").exists());

    drop(stdin);
    assert!(child.wait().unwrap().success());
}

#[test]
fn mcp_peek_supports_metadata_only_and_ocr_views() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let docs_dir = tmp.path().join("Docs");
    std::fs::create_dir_all(&docs_dir).unwrap();

    let note_path = docs_dir.join("summary.md");
    std::fs::write(
        &note_path,
        "Full markdown body that must be omitted in metadata-only peek.",
    )
    .unwrap();

    let receipt_src =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/receipt_sample.png");
    let receipt_path = docs_dir.join("receipt.png");
    std::fs::copy(&receipt_src, &receipt_path).unwrap();

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&docs_dir, Some("docs"))
        .unwrap();
    catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();

    let note_locator = std::fs::canonicalize(&note_path)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let receipt_locator = std::fs::canonicalize(&receipt_path)
        .unwrap()
        .to_string_lossy()
        .into_owned();

    // Attach a stored Decision to summary.md to verify metadata-only view omits decisions too.
    let note_match = catalog.match_for_locator(&note_locator, 80).unwrap();
    let dec = DecisionResult::noul("clutter", "1", "clef-flash", 0.91).unwrap();
    catalog
        .store_decision(note_match.item_id, None, &dec)
        .unwrap();

    let mut server = McpServer::new(catalog, ApprovalPolicy::confirm_all());

    // 1. Metadata-only peek returns item metadata WITHOUT excerpts, keyframe, transcript, or decisions.
    let (meta_payload, is_err) = call_tool(
        &mut server,
        50,
        "peek",
        json!({
            "locator": note_locator,
            "views": ["metadata"]
        }),
    );
    assert!(!is_err, "metadata peek failed: {meta_payload}");
    assert_eq!(meta_payload["locator"], note_locator);
    assert_eq!(meta_payload["relative_path"], "summary.md");
    assert_eq!(meta_payload["source_name"], "docs");
    assert_eq!(meta_payload["media_kind"], "text");
    assert_eq!(meta_payload["status"], "active");
    assert!(meta_payload["size_bytes"].as_u64().unwrap() > 0);
    assert!(
        meta_payload["excerpts"].as_array().unwrap().is_empty(),
        "metadata-only peek must return empty excerpts: {meta_payload}"
    );
    assert!(meta_payload.get("keyframe").is_none() || meta_payload["keyframe"].is_null());
    assert!(meta_payload.get("transcript").is_none() || meta_payload["transcript"].is_null());
    assert!(
        meta_payload
            .get("decisions")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty),
        "metadata-only peek must omit decisions: {meta_payload}"
    );

    // 2. OCR view returns OCR excerpts on images and does not leak non-OCR text excerpts.
    let (ocr_img_payload, is_err) = call_tool(
        &mut server,
        51,
        "peek",
        json!({
            "locator": receipt_locator,
            "views": ["ocr"]
        }),
    );
    assert!(!is_err, "ocr peek on image failed: {ocr_img_payload}");
    let img_excerpts = ocr_img_payload["excerpts"].as_array().unwrap();
    assert_eq!(img_excerpts.len(), 1);
    assert_eq!(img_excerpts[0]["kind"], "ocr");
    assert!(
        img_excerpts[0]["text"]
            .as_str()
            .unwrap()
            .to_ascii_uppercase()
            .contains("INVOICE")
    );

    let (ocr_note_payload, is_err) = call_tool(
        &mut server,
        52,
        "peek",
        json!({
            "locator": note_locator,
            "views": ["ocr"]
        }),
    );
    assert!(!is_err, "ocr peek on text doc failed: {ocr_note_payload}");
    assert!(
        ocr_note_payload["excerpts"].as_array().unwrap().is_empty(),
        "ocr view should return only OCR interpretations, not plain text: {ocr_note_payload}"
    );
}

#[test]
fn mcp_propose_execute_peek_and_undo_reversible_tag_action() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let docs_dir = tmp.path().join("Docs");
    std::fs::create_dir_all(&docs_dir).unwrap();

    let note_path = docs_dir.join("tax_doc.md");
    std::fs::write(&note_path, "2026 deductible software expense").unwrap();

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&docs_dir, Some("docs"))
        .unwrap();
    catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();

    let locator = std::fs::canonicalize(&note_path)
        .unwrap()
        .to_string_lossy()
        .into_owned();

    let mut server = McpServer::new(catalog, ApprovalPolicy::confirm_all());

    let (staged, is_err) = call_tool(
        &mut server,
        60,
        "propose_action_plan",
        json!({
            "note": "Tag tax doc via MCP",
            "actions": [
                {
                    "kind": "tag",
                    "before_locator": locator,
                    "tag": "taxes-2026"
                }
            ]
        }),
    );
    assert!(!is_err, "propose tag failed: {staged}");
    assert_eq!(staged["actions"][0]["kind"], "tag");
    let plan_id = staged["id"].as_str().unwrap().to_string();

    let (exec, is_err) = call_tool(
        &mut server,
        61,
        "execute_action_plan",
        json!({
            "plan_id": plan_id,
            "approved_by_owner": true
        }),
    );
    assert!(!is_err, "execute tag failed: {exec}");
    assert_eq!(exec["executed_count"], 1);

    let (peeked, is_err) = call_tool(
        &mut server,
        62,
        "peek",
        json!({
            "locator": locator,
            "views": ["metadata"]
        }),
    );
    assert!(!is_err, "peek metadata failed: {peeked}");
    assert_eq!(peeked["tags"], json!(["taxes-2026"]));

    let (undone, is_err) = call_tool(
        &mut server,
        63,
        "undo_action",
        json!({ "plan_id": plan_id }),
    );
    assert!(!is_err, "undo tag failed: {undone}");
    assert_eq!(undone["restored_count"], 1);

    let (peeked_after, is_err) = call_tool(
        &mut server,
        64,
        "peek",
        json!({
            "locator": locator,
            "views": ["metadata"]
        }),
    );
    assert!(!is_err);
    assert!(
        peeked_after
            .get("tags")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty),
        "tag should be removed after undo: {peeked_after}"
    );
}

#[test]
fn mcp_peek_and_action_resolve_item_id_and_macos_narrow_nbsp_filenames() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let screens_dir = tmp.path().join("Screens");
    std::fs::create_dir_all(&screens_dir).unwrap();

    // Simulate macOS screenshot filename with invisible U+202F narrow no-break space before "PM".
    let real_name = "Screenshot 2026-11-25 at 1.07.51\u{202F}PM.png";
    let real_path = screens_dir.join(real_name);
    let fixture_png =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/receipt_sample.png");
    std::fs::copy(&fixture_png, &real_path).unwrap();

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&screens_dir, Some("screens"))
        .unwrap();
    catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();

    let mut server = McpServer::new(catalog, ApprovalPolicy::confirm_all());

    let (searched, is_err) = call_tool(
        &mut server,
        70,
        "search",
        json!({ "query": "INVOICE", "limit": 5 }),
    );
    assert!(!is_err, "search failed: {searched}");
    let item_id = searched["matches"][0]["item_id"].as_i64().unwrap();

    // 1. Peek directly by `item_id` (no locator needed at all).
    let (peek_by_id, is_err) = call_tool(
        &mut server,
        71,
        "peek",
        json!({ "item_id": item_id, "views": ["metadata", "ocr"] }),
    );
    assert!(!is_err, "peek by item_id failed: {peek_by_id}");
    assert_eq!(peek_by_id["item_id"], item_id);

    // 2. Peek using an ASCII space instead of U+202F (what LLMs routinely emit).
    let ascii_path = std::fs::canonicalize(&screens_dir)
        .unwrap()
        .join("Screenshot 2026-11-25 at 1.07.51 PM.png")
        .to_string_lossy()
        .into_owned();
    let (peek_ascii, is_err) = call_tool(
        &mut server,
        72,
        "peek",
        json!({ "locator": ascii_path, "views": ["metadata"] }),
    );
    assert!(
        !is_err,
        "peek with ASCII space fallback failed: {peek_ascii}"
    );
    assert_eq!(peek_ascii["item_id"], item_id);

    // 3. Propose a reversible tag action using `item:<id>` and ASCII-space path.
    let (staged, is_err) = call_tool(
        &mut server,
        73,
        "propose_action_plan",
        json!({
            "actions": [
                {
                    "kind": "tag",
                    "before_locator": format!("item:{item_id}"),
                    "tag": "unicode-safe"
                }
            ]
        }),
    );
    assert!(
        !is_err,
        "propose_action_plan with item:<id> failed: {staged}"
    );
    assert_eq!(staged["actions"][0]["item_id"], item_id);
}

#[test]
fn mcp_peek_keyframe_returns_native_mcp_image_block_without_base64_in_text_json() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let screens_dir = tmp.path().join("Screens");
    std::fs::create_dir_all(&screens_dir).unwrap();

    let video_path = screens_dir.join("demo_clip.mp4");
    let status = std::process::Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=320x180:d=2:r=10",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(&video_path)
        .status()
        .unwrap();
    assert!(status.success(), "ffmpeg failed to generate demo_clip.mp4");

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&screens_dir, Some("screens"))
        .unwrap();
    catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();

    let mut server = McpServer::new(catalog, ApprovalPolicy::confirm_all());
    let video_locator = std::fs::canonicalize(&video_path)
        .unwrap()
        .to_string_lossy()
        .into_owned();

    let resp = server
        .handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 80,
            "method": "tools/call",
            "params": {
                "name": "peek",
                "arguments": {
                    "locator": video_locator,
                    "views": ["metadata", "keyframe"],
                    "keyframe_max_dim": 256
                }
            }
        }))
        .unwrap();

    let result = &resp["result"];
    assert_eq!(result["isError"], false, "unexpected error: {result}");
    let content = result["content"].as_array().unwrap();
    assert_eq!(
        content.len(),
        2,
        "expected text JSON block + native MCP image block: {content:?}"
    );
    assert_eq!(content[0]["type"], "text");
    let meta_json: Value = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(meta_json["keyframe"]["delivered_as_image_block"], true);
    assert!(
        meta_json["keyframe"].get("data_base64").is_none(),
        "base64 must not bloat the JSON text block: {meta_json}"
    );

    assert_eq!(content[1]["type"], "image");
    assert_eq!(content[1]["mimeType"], "image/jpeg");
    let b64 = content[1]["data"].as_str().unwrap();
    assert!(
        b64.len() > 100,
        "expected non-empty JPEG base64 image block"
    );
}

#[test]
fn mcp_policy_only_execution_blocks_owner_override_but_allows_policy_auto_approved_plans() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let inbox = tmp.path().join("Inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    let note = inbox.join("note.txt");
    std::fs::write(&note, "Important contract draft").unwrap();

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&inbox, Some("inbox"))
        .unwrap();
    catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();

    // Policy allows auto-approving `tag` only; `move` still requires Owner confirmation.
    let policy = ApprovalPolicy::with_auto_rules(vec![
        AutoApproveRule::new("auto_tag_inbox")
            .with_action_kind(ActionKind::Tag)
            .with_source_name("inbox"),
    ]);
    let mut server = McpServer::new(catalog, policy).with_policy_only_execution(true);
    assert!(server.policy_only_execution());

    // 1. tools/list advertises the policy-only restriction on execute_action_plan.
    let list_resp = server
        .handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 90,
            "method": "tools/list",
            "params": {}
        }))
        .unwrap();
    let tools = list_resp["result"]["tools"].as_array().unwrap();
    let exec_tool = tools
        .iter()
        .find(|t| t["name"] == "execute_action_plan")
        .expect("execute_action_plan tool");
    assert!(
        exec_tool["description"]
            .as_str()
            .unwrap()
            .contains("--policy-only-execution"),
        "expected policy-only notice in tools/list: {exec_tool}"
    );

    let locator = std::fs::canonicalize(&note)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let moved_dst = inbox.join("Moved").join("note.txt");

    // 2. Propose a move (NOT covered by policy) and attempt `approved_by_owner: true` -> rejected!
    let (move_plan, is_error) = call_tool(
        &mut server,
        91,
        "propose_action_plan",
        json!({
            "actions": [{
                "kind": "move",
                "locator": locator,
                "destination": moved_dst.to_string_lossy(),
                "reason": "test move blocked in policy-only mode"
            }]
        }),
    );
    assert!(!is_error, "propose move failed: {move_plan}");
    let move_plan_id = move_plan["id"].as_str().unwrap().to_string();

    let (rejected, is_error) = call_tool(
        &mut server,
        92,
        "execute_action_plan",
        json!({
            "plan_id": move_plan_id,
            "approved_by_owner": true
        }),
    );
    assert!(
        is_error,
        "approved_by_owner=true must be rejected: {rejected}"
    );
    assert!(
        rejected
            .as_str()
            .unwrap_or("")
            .contains("--policy-only-execution"),
        "expected clear policy-only rejection message, got: {rejected}"
    );
    assert!(note.exists(), "file must remain untouched on disk");
    assert!(!moved_dst.exists(), "destination must not be created");

    // Verify plan stays staged and Action journal remains empty.
    let (status_after, is_error) = call_tool(
        &mut server,
        93,
        "action_status",
        json!({ "plan_id": move_plan_id }),
    );
    assert!(!is_error);
    assert_eq!(status_after["plan"]["status"], "staged");
    assert!(
        status_after["journal_entries"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // 3. Propose a `tag` (covered by Approval policy) and execute WITHOUT approved_by_owner -> succeeds!
    let (tag_plan, is_error) = call_tool(
        &mut server,
        94,
        "propose_action_plan",
        json!({
            "actions": [{
                "kind": "tag",
                "locator": locator,
                "tag": "reviewed",
                "reason": "covered by policy"
            }]
        }),
    );
    assert!(!is_error, "propose tag failed: {tag_plan}");
    let tag_plan_id = tag_plan["id"].as_str().unwrap().to_string();

    let (exec_ok, is_error) = call_tool(
        &mut server,
        95,
        "execute_action_plan",
        json!({
            "plan_id": tag_plan_id
        }),
    );
    assert!(
        !is_error,
        "policy-approved plan must execute without approved_by_owner: {exec_ok}"
    );
    assert_eq!(exec_ok["auto_approved"], true);
    assert_eq!(exec_ok["approved_by_owner"], false);

    // 4. `oe mcp setup --policy-only-execution --json` includes the flag in generated args.
    let setup_out = oe_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "mcp",
            "setup",
            "--policy-only-execution",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(setup_out.status.success());
    let setup_json: Value = serde_json::from_slice(&setup_out.stdout).unwrap();
    let args = setup_json["mcpServers"]["organize-everything"]["args"]
        .as_array()
        .unwrap();
    assert!(
        args.iter().any(|v| v == "--policy-only-execution"),
        "expected --policy-only-execution in setup args: {args:?}"
    );

    // 5. Real CLI `oe mcp serve --policy-only-execution` enforces the flag over stdio.
    let mut child = oe_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "mcp",
            "serve",
            "--policy-only-execution",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);

    let req = json!({
        "jsonrpc": "2.0",
        "id": 96,
        "method": "tools/call",
        "params": {
            "name": "execute_action_plan",
            "arguments": {
                "plan_id": move_plan_id,
                "approved_by_owner": true
            }
        }
    });
    writeln!(stdin, "{req}").unwrap();
    stdin.flush().unwrap();
    drop(stdin);

    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let resp: Value = serde_json::from_str(line.trim()).unwrap();
    assert_eq!(
        resp["result"]["isError"], true,
        "CLI stdio must reject: {resp}"
    );
    let text = resp["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        text.contains("--policy-only-execution"),
        "expected policy-only error over CLI stdio: {text}"
    );
    let exit_status = child.wait().unwrap();
    assert!(exit_status.success());

    // 6. Stale permissive proposal-time policy MUST NOT bypass the current server policy under --policy-only-execution.
    let (stale_tag_plan, is_error) = call_tool(
        &mut server,
        97,
        "propose_action_plan",
        json!({
            "actions": [{
                "kind": "tag",
                "locator": locator,
                "tag": "should-be-blocked-by-stricter-server",
                "reason": "proposed under permissive auto_tag_inbox policy"
            }]
        }),
    );
    assert!(!is_error, "propose stale tag failed: {stale_tag_plan}");
    assert_eq!(stale_tag_plan["all_auto_approved"], true);
    let stale_tag_plan_id = stale_tag_plan["id"].as_str().unwrap().to_string();

    // Open a stricter server (confirm-all) with --policy-only-execution on the same Catalog.
    let strict_catalog = Catalog::open(&catalog_path).unwrap();
    let mut strict_server = McpServer::new(strict_catalog, ApprovalPolicy::confirm_all())
        .with_policy_only_execution(true);
    let (strict_err, is_error) = call_tool(
        &mut strict_server,
        98,
        "execute_action_plan",
        json!({ "plan_id": stale_tag_plan_id }),
    );
    assert!(
        is_error,
        "plan proposed under permissive policy must be rejected by stricter current server policy: {strict_err}"
    );
    assert!(
        strict_err
            .as_str()
            .unwrap_or("")
            .to_lowercase()
            .contains("approval"),
        "expected approval-required error, got: {strict_err}"
    );

    // 7. Conversely, a plan proposed under confirm-all (`all_auto_approved == false`) and
    // executed under a matching current server policy must report `auto_approved: true`.
    let (confirm_plan, is_error) = call_tool(
        &mut strict_server,
        99,
        "propose_action_plan",
        json!({
            "actions": [{
                "kind": "tag",
                "locator": locator,
                "tag": "approved-by-updated-policy",
                "reason": "proposed while confirm-all was active"
            }]
        }),
    );
    assert!(!is_error, "propose confirm-all tag failed: {confirm_plan}");
    assert_eq!(confirm_plan["all_auto_approved"], false);
    let confirm_plan_id = confirm_plan["id"].as_str().unwrap().to_string();

    let (exec_updated, is_error) = call_tool(
        &mut server,
        100,
        "execute_action_plan",
        json!({ "plan_id": confirm_plan_id }),
    );
    assert!(
        !is_error,
        "matching current server policy must authorize execution: {exec_updated}"
    );
    assert_eq!(exec_updated["status"], "executed");
    assert_eq!(exec_updated["approved_by_owner"], false);
    assert_eq!(exec_updated["auto_approved"], true);

    let (status_updated, is_error) = call_tool(
        &mut server,
        101,
        "action_status",
        json!({ "plan_id": confirm_plan_id }),
    );
    assert!(!is_error);
    assert_eq!(status_updated["plan"]["all_auto_approved"], true);
    assert_eq!(status_updated["plan"]["requires_confirmation"], false);
    assert_eq!(
        status_updated["plan"]["actions"][0]["approval_status"],
        "auto_approved"
    );
    assert_eq!(
        status_updated["plan"]["actions"][0]["matched_rule"],
        "auto_tag_inbox"
    );
}
