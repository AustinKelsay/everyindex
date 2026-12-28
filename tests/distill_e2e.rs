//! Query-time sessions use an optional executable. No archive, model or peer is needed.
#![cfg(unix)]

use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, process::Command};
use tempfile::TempDir;

struct Pilot(TempDir);

impl Pilot {
    fn new() -> Self {
        let p = Self(tempfile::tempdir().unwrap());
        let docs = p.0.path().join("docs");
        fs::create_dir(&docs).unwrap();
        fs::write(docs.join("notes.md"), "cobalt storage decision").unwrap();
        p.ok(&["source", "add", docs.to_str().unwrap(), "--name", "docs"]);
        p.ok(&["sync"]);
        p
    }

    fn set_executable(&self, body: &str) {
        let path = self.0.path().join("fake distill");
        fs::write(
            &path,
            format!("#!/bin/sh\nset -eu\nprintf '%s\\n' \"$@\" >> \"$HOME/calls\"\n{body}\n"),
        )
        .unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_eidx"));
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.0.path())
            .env("EIDX_DISTILL_BIN", self.0.path().join("fake distill"))
            .args(["--no-semantic", "--no-visual", "--no-rerank", "--catalog"])
            .arg(self.0.path().join("catalog.db"));
        cmd
    }

    fn ok(&self, args: &[&str]) -> Value {
        let output = self.command().arg("--json").args(args).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

fn page() -> Value {
    json!({"schema_version":1,"total":1,"next":null,"unindexed":0,"withheld":0,"semantic":false,
        "matches":[{"session":"lab:codex/demo","revision":"rev1","harness":"codex",
        "started_at":"2026-11-20T11:00:00Z","opening":"Compare storage","card":null,
        "passage":{"event":4,"kind":"assistant","text":"cobalt fits on disk","cut_before":false,"cut_after":false},
        "scan_coverage":{"pattern_current":true,"model_details_current":false,"model_details_scope":"written_only"}}]})
}

#[test]
fn opt_in_mixes_results_without_a_second_catalog_copy() {
    let p = Pilot::new();
    p.set_executable(&format!("echo '{}'", page()));
    let plain = p.ok(&["search", "cobalt"]);
    assert_eq!(plain.as_array().unwrap().len(), 1);
    assert!(!p.0.path().join("calls").exists());
    let mixed = p.ok(&[
        "--distill-provider",
        "local",
        "search",
        "cobalt",
        "--local-only",
    ]);
    let hits = mixed["matches"].as_array().unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0], plain[0]);
    let session = &hits[1];
    assert_eq!(session["media_kind"], "agent_session");
    assert_eq!(session["source_name"], "distill");
    assert_eq!(session["snippet"], "cobalt fits on disk");
    assert_eq!(session["event"], 4);
    assert!(session.get("item_id").is_none());
    assert!(
        session["locator"]
            .as_str()
            .unwrap()
            .starts_with("distill://")
    );
    let calls = fs::read_to_string(p.0.path().join("calls")).unwrap();
    for arg in [
        "search",
        "--format\nstructured",
        "--placeholders\nall",
        "--normalize-paths",
        "--provider\nlocal",
        "--\ncobalt",
    ] {
        assert!(calls.contains(arg), "{calls}");
    }
    assert_eq!(p.ok(&["search", "cobalt"]), plain);
    assert_eq!(p.ok(&["search", "disk"]), json!([]));
}

#[test]
fn targeted_search_and_preview_are_scoped_and_recheck_the_revision() {
    let p = Pilot::new();
    p.set_executable(&format!("echo '{}'", page()));
    let args = [
        "--distill-provider",
        "local",
        "search",
        "--source-kind",
        "distill",
        "cobalt",
    ];
    let hit = &p.ok(&args)["matches"][0];
    let locator = hit["locator"].as_str().unwrap();
    assert!(locator.starts_with("distill://"));
    let mut record = json!({"schema_version":1,"revision":"rev1","session":"lab:codex/demo",
        "facts":{"harness":"codex"},"card":null,
        "scan_coverage":{"pattern_current":true,"model_details_current":false,"model_details_scope":"written_only"},
        "events":[{"seq":4,"kind":"assistant","text":"cobalt fits on disk"}]});
    p.set_executable(&format!("echo '{record}'"));
    let peek = p.ok(&[
        "--distill-provider",
        "local",
        "peek",
        "--max-chars",
        "5",
        "--offset",
        "1",
        locator,
    ]);
    assert_eq!(peek["excerpts"][0]["text"], "obalt");
    assert_eq!(peek["excerpts"][0]["truncated"], true);
    assert_eq!(peek["event"], 4);
    assert_eq!(peek["role"], "assistant");
    assert_eq!(peek["harness"], "codex");
    let calls = fs::read_to_string(p.0.path().join("calls")).unwrap();
    assert!(calls.contains("read\n--provider\nlocal"));
    assert!(calls.contains("--from\n4\n--to\n4"));
    assert!(calls.contains("--\nlab:codex/demo"));
    record["revision"] = json!("rev2");
    p.set_executable(&format!("echo '{record}'"));
    for args in [
        vec!["--distill-provider", "local", "peek", locator],
        vec!["peek", locator],
        vec![
            "--distill-provider",
            "local",
            "peek",
            "distill://v1/invalid",
        ],
        vec![
            "--distill-provider",
            "local",
            "search",
            "--source-kind",
            "distill",
            "--peer",
            "anything",
            "cobalt",
        ],
    ] {
        let out = p.command().args(args).output().unwrap();
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("cobalt fits"));
    }
}

#[test]
fn an_event_locator_survives_appends_but_never_falls_back_on_missing_or_changed_evidence() {
    let p = Pilot::new();
    let mut page = page();
    page["matches"][0]["passage"]["revision"] = json!("event-one");
    let search = |reply: &Value| {
        p.set_executable(&format!("echo '{reply}'"));
        p.ok(&[
            "--distill-provider",
            "local",
            "search",
            "--source-kind",
            "distill",
            "cobalt",
        ])["matches"][0]["locator"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let saved = search(&page);
    page["matches"][0]["revision"] = json!("appended");
    assert_eq!(saved, search(&page));
    let mut record = json!({"schema_version":1,"session":"lab:codex/demo","revision":"appended",
        "event_revision":"event-one", "facts":{"harness":"codex"},
        "scan_coverage":{"pattern_current":true,"model_details_current":true},
        "events":[{"seq":4,"kind":"assistant","text":"cobalt fits on disk"}]});
    p.set_executable(&format!("echo '{record}'"));
    let args = ["--distill-provider", "local", "peek", &saved];
    assert_eq!(p.ok(&args)["excerpts"][0]["text"], "cobalt fits on disk");
    record["events"][0]["text"] = json!("replacement");
    record["revision"] = json!("event-one");
    for revision in [Value::Null, json!("different")] {
        record["event_revision"] = revision;
        p.set_executable(&format!("echo '{record}'"));
        let out = p.command().args(args).output().unwrap();
        assert!(!out.status.success() && out.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("replacement"));
    }
    p.set_executable("echo 'error: refused: caller removed' >&2; exit 1");
    let out = p.command().args(args).output().unwrap();
    assert!(!out.status.success() && out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("Distill refused"));
}

#[test]
fn preview_starts_at_the_match_in_long_text_and_nested_tool_input() {
    let p = Pilot::new();
    let prefix = "é ".repeat(900);
    let text = format!("{prefix}cobalt fits on disk");
    let start = prefix.chars().count();
    for (pos, event) in [
        (
            json!({"field":"text","start_char":start}),
            json!({"text":text}),
        ),
        (
            json!({"field":"input","path":[0,1],"start_char":start}),
            json!({"text":"other field","input":{"args":["other",text]}}),
        ),
        (
            json!({"field":"input","path":[0],"key":true,"start_char":start}),
            json!({"input":{(text.clone()):"unrelated"}}),
        ),
    ] {
        let mut reply = page();
        reply["matches"][0]["passage"]["position"] = pos;
        p.set_executable(&format!("echo '{reply}'"));
        let search = p.ok(&["--distill-provider", "local", "search", "cobalt"]);
        let locator = search["matches"][1]["locator"].as_str().unwrap();
        let mut event = event;
        event["seq"] = json!(4);
        event["kind"] = json!("assistant");
        let record = json!({"schema_version":1,"revision":"rev1","session":"lab:codex/demo",
            "facts":{"harness":"codex"},"events":[event],
            "scan_coverage":{"pattern_current":true,"model_details_current":false}});
        p.set_executable(&format!("echo '{record}'"));
        let peek = p.ok(&[
            "--distill-provider",
            "local",
            "peek",
            "--max-chars",
            "6",
            locator,
        ]);
        assert_eq!(peek["excerpts"][0]["text"], "cobalt");
        assert_eq!(peek["excerpts"][0]["truncated"], true);
        let next = p.ok(&[
            "--distill-provider",
            "local",
            "peek",
            "--offset",
            "7",
            locator,
        ]);
        assert_eq!(next["excerpts"][0]["text"], "fits on disk");
    }
}

#[test]
fn a_withheld_first_page_does_not_hide_a_later_authorized_match() {
    let p = Pilot::new();
    let mut withheld = page();
    withheld["matches"] = json!([]);
    withheld["withheld"] = json!(1);
    withheld["total"] = json!(2);
    withheld["next"] = json!(1);
    let mut later = page();
    later["total"] = json!(2);
    p.set_executable(&format!(
        r#"case " $* " in
    *" --offset 0 --limit 1 "*) echo '{withheld}' ;;
    *" --offset 1 --limit 1 "*) echo '{later}' ;;
    *) exit 1 ;;
esac"#
    ));
    let results = p.ok(&[
        "--distill-provider",
        "local",
        "search",
        "--source-kind",
        "distill",
        "--limit",
        "1",
        "cobalt",
    ]);
    assert_eq!(results["distill"]["withheld"], 1);
    assert_eq!(results["matches"][0]["event"], 4);
}

#[test]
fn a_source_failure_keeps_files_and_never_returns_private_diagnostics() {
    let p = Pilot::new();
    for body in [
        "echo 'error: refused: private reason' >&2; exit 1".to_owned(),
        "echo 'private reason'".into(),
        "echo '{\"schema_version\":33,\"text\":\"private reason\"}'".into(),
        "echo 'private reason'; exit 2".into(),
    ] {
        p.set_executable(&body);
        let mixed = p.ok(&["--distill-provider", "local", "search", "cobalt"]);
        assert_eq!(mixed["matches"][0]["source_name"], "docs");
        assert!(mixed["source_warnings"][0].is_string());
        assert!(!mixed.to_string().contains("private reason"));
        let out = p
            .command()
            .args([
                "--distill-provider",
                "local",
                "search",
                "--source-kind",
                "distill",
                "cobalt",
            ])
            .output()
            .unwrap();
        assert!(!out.status.success() && out.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("private reason"));
    }
}

fn mcp(p: &Pilot, name: &str, args: Value, provider: Option<&str>) -> Value {
    use std::{io::Write, process::Stdio};
    let mut cmd = p.command();
    // A shell configured for the Owner must not authorize or identify a model reader.
    cmd.env("EIDX_DISTILL_PROVIDER", "local")
        .env("EIDX_DISTILL_MODEL", "ambient");
    if let Some(reader) = provider {
        cmd.arg("--distill-provider").arg(reader);
    }
    let mut child = cmd
        .args(["--query-log", "mcp", "serve"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let message = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}});
    writeln!(child.stdin.take().unwrap(), "{message}").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let response: Value = serde_json::from_slice(&out.stdout).unwrap();
    let result = &response["result"];
    if result["isError"] == true {
        return result.clone();
    }
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[test]
fn mcp_session_access_is_bound_to_the_host_and_never_logged_in_the_catalog() {
    let p = Pilot::new();
    p.set_executable(&format!("echo '{}'", page()));
    let args = json!({"query":"cobalt","source_kinds":["distill"],"provider":"local","limit":100});
    assert_eq!(mcp(&p, "search", args.clone(), None)["isError"], true);
    assert!(!p.0.path().join("calls").exists());
    let found = mcp(&p, "search", args, Some("trusted-demo"));
    assert_eq!(found["count"], 1, "{found}");
    assert_eq!(found["clamped"], true);
    let locator = found["matches"][0]["locator"].clone();
    assert!(
        found["archive_notice"]
            .as_str()
            .unwrap()
            .contains("historical")
    );
    let record = json!({"schema_version":1,"revision":"rev1","session":"lab:codex/demo", "facts":{"harness":"codex"},
        "scan_coverage":{"pattern_current":true,"model_details_current":false},
        "events":[{"seq":4,"kind":"assistant","text":"cobalt fits on disk"}]});
    p.set_executable(&format!("echo '{record}'"));
    let args = json!({"locator":locator,"max_chars":6});
    assert_eq!(mcp(&p, "peek", args.clone(), None)["isError"], true);
    let peek = mcp(&p, "peek", args, Some("trusted-demo"));
    assert_eq!(peek["excerpts"][0]["text"], "cobalt");
    assert_eq!(peek["applied_max_chars"], 6);
    let calls = fs::read_to_string(p.0.path().join("calls")).unwrap();
    assert_eq!(calls.matches("--provider\ntrusted-demo").count(), 2);
    assert!(!calls.contains("--provider\nlocal"));
    assert!(!calls.contains("ambient"));
    assert!(!p.0.path().join("query_log.jsonl").exists());
}

#[test]
fn catalog_filters_and_explicit_opt_out_never_invoke_distill() {
    let p = Pilot::new();
    p.set_executable("exit 12");
    for extra in [
        vec!["--source-kind", "local"],
        vec!["--source", "docs"],
        vec!["--kind", "text"],
        vec!["--no-distill"],
    ] {
        let mut args = vec!["--distill-provider", "local", "search", "cobalt"];
        args.extend(extra);
        assert_eq!(p.ok(&args)[0]["source_name"], "docs");
    }
    let res = mcp(
        &p,
        "search",
        json!({"query":"cobalt","exclude_sessions":true}),
        Some("demo"),
    );
    assert_eq!(res["matches"][0]["source_name"], "docs");
    assert!(!p.0.path().join("calls").exists());
}

#[test]
fn mcp_config_binds_only_the_provider_explicitly_chosen_for_the_server() {
    let p = Pilot::new();
    let configured = p.ok(&[
        "--distill-provider",
        "trusted-demo",
        "--distill-model",
        "example-model",
        "mcp",
        "config",
    ]);
    let args = configured["mcpServers"]["everyindex"]["args"]
        .as_array()
        .unwrap();
    for flag in [
        "--distill-provider",
        "trusted-demo",
        "--distill-model",
        "example-model",
        "--distill-bin",
    ] {
        assert!(args.iter().any(|arg| arg == flag), "{args:?}");
    }
    let default = p
        .command()
        .env("EIDX_DISTILL_PROVIDER", "local")
        .args(["--json", "mcp", "config"])
        .output()
        .unwrap();
    assert!(default.status.success());
    assert!(!String::from_utf8_lossy(&default.stdout).contains("--distill-"));
}

#[test]
fn generated_summaries_and_coverage_are_distinct_from_event_matches() {
    let p = Pilot::new();
    let mut reply = page();
    let card =
        json!({"title":"A generated title","summary":"An inferred choice","outcome":"unknown"});
    reply["matches"][0]["card"] = card.clone();
    reply["matches"][0]["passage"] = Value::Null;
    reply["matches"][0]["opening"] = Value::Null;
    reply["withheld"] = json!(1);
    reply["total"] = json!(2);
    reply["unindexed"] = json!(3);
    p.set_executable(&format!("echo '{reply}'"));
    let out = p.ok(&[
        "--distill-provider",
        "local",
        "search",
        "--source-kind",
        "distill",
        "choice",
    ]);
    assert_eq!(out["distill"]["withheld"], 1);
    assert_eq!(out["distill"]["unindexed"], 3);
    let hit = &out["matches"][0];
    assert_eq!(hit["interpretation_kind"], "generated_summary");
    assert_eq!(hit["snippet"], "An inferred choice");
    assert!(hit["event"].is_null());
    let record = json!({"schema_version":1,"revision":"rev1","session":"lab:codex/demo",
        "facts":{"harness":"codex"},"card":card,
        "scan_coverage":{"pattern_current":true,"model_details_current":false},
        "events":[{"seq":0,"kind":"user","text":"An unrelated event"}]});
    p.set_executable(&format!("echo '{record}'"));
    let peek = p.ok(&[
        "--distill-provider",
        "local",
        "peek",
        hit["locator"].as_str().unwrap(),
    ]);
    assert_eq!(peek["role"], "generated_summary");
    assert_eq!(peek["excerpts"][0]["text"], "An inferred choice");
    assert!(!peek.to_string().contains("unrelated"));
    let args = [
        "--distill-provider",
        "local",
        "peek",
        hit["locator"].as_str().unwrap(),
    ];
    let mut later = record;
    later["revision"] = json!("new-turn");
    p.set_executable(&format!("echo '{later}'"));
    assert_eq!(p.ok(&args)["excerpts"][0]["text"], "An inferred choice");
    later["card"]["summary"] = json!("Different conclusion");
    p.set_executable(&format!("echo '{later}'"));
    let out = p.command().args(args).output().unwrap();
    assert!(!out.status.success() && out.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&out.stderr).contains("Different conclusion"));
}

#[test]
fn a_repeated_session_is_not_shown_twice_and_unscanned_text_is_never_served() {
    let p = Pilot::new();
    let mut reply = page();
    let duplicate = reply["matches"][0].clone();
    reply["matches"].as_array_mut().unwrap().push(duplicate);
    reply["total"] = json!(2);
    let search = ["--distill-provider", "local", "search", "cobalt"];
    p.set_executable(&format!("echo '{reply}'"));
    assert_eq!(p.ok(&search)["matches"].as_array().unwrap().len(), 2);
    reply["matches"][1]["scan_coverage"]["pattern_current"] = json!(false);
    p.set_executable(&format!("echo '{reply}'"));
    let mixed = p.ok(&search);
    assert_eq!(mixed["matches"].as_array().unwrap().len(), 1);
    assert!(mixed["source_warnings"][0].is_string());
    assert!(!mixed.to_string().contains("cobalt fits"));
}

#[test]
fn text_results_label_archived_evidence_and_incomplete_coverage() {
    let p = Pilot::new();
    let mut data = page();
    data["withheld"] = json!(1);
    data["total"] = json!(2);
    data["unindexed"] = json!(2);
    p.set_executable(&format!("echo '{data}'"));
    let output = p
        .command()
        .args(["--distill-provider", "local", "search", "cobalt"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8_lossy(&output.stdout);
    let notices = String::from_utf8_lossy(&output.stderr);
    assert!(
        text.contains("Agent session")
            && text.contains("codex")
            && text.contains("assistant event 4")
    );
    assert!(text.contains("Compare storage") && text.contains("cobalt fits on disk"));
    assert!(notices.contains("withheld") && notices.contains("not yet indexed"));
}

#[test]
fn a_timed_out_session_source_preserves_file_matches() {
    let p = Pilot::new();
    p.set_executable("exec sleep 30");
    let merged = p.ok(&["--distill-provider", "local", "search", "cobalt"]);
    assert_eq!(merged["matches"][0]["source_name"], "docs");
    assert!(
        merged["source_warnings"][0]
            .as_str()
            .unwrap()
            .contains("timed out")
    );
}
