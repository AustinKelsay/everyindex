//! The opt-in query log (ADR 0015): off by default, ids only when on, mode 0600, never fails a
//! search, clearable, written by both the CLI and the MCP server. Everything is synthetic.

mod common;

use everyindex::catalog::Catalog;
use everyindex::mcp::McpServer;
use everyindex::query_log::{QUERY_LOG_FILE_NAME, QueryLog};
use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

/// Text that is in an indexed file but is never a query: it must never reach the log.
const BODY_SENTINEL: &str = "sentinelbodyquokka";
const FILE_STEM: &str = "harbour-ledger-secret-name";

struct Fixture {
    tmp: TempDir,
}

impl Fixture {
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let notes = tmp.path().join("notes");
        std::fs::create_dir_all(&notes).unwrap();
        std::fs::write(
            notes.join(format!("{FILE_STEM}.txt")),
            format!(
                "ledger reconciliation for the harbour project {BODY_SENTINEL} with enough text"
            ),
        )
        .unwrap();
        std::fs::write(
            notes.join("other.txt"),
            "ledger of unrelated orchard purchases and more text to index",
        )
        .unwrap();
        let fixture = Self { tmp };
        for args in [
            vec!["source", "add", notes.to_str().unwrap(), "--name", "notes"],
            vec!["sync"],
        ] {
            let out = fixture.eidx(&[], &args);
            assert!(out.status.success(), "{}", stderr(&out));
        }
        fixture
    }

    fn catalog(&self) -> PathBuf {
        self.tmp.path().join("catalog.sqlite")
    }

    fn log(&self) -> PathBuf {
        self.tmp.path().join(QUERY_LOG_FILE_NAME)
    }

    fn eidx(&self, env: &[(&str, &str)], args: &[&str]) -> Output {
        let mut cmd = common::eidx_bin();
        for (k, v) in env {
            cmd.env(k, v);
        }
        cmd.arg("--catalog")
            .arg(self.catalog())
            .args(args)
            .output()
            .unwrap()
    }

    /// `eidx --json search <query>`, returning the Matches.
    fn search(&self, env: &[(&str, &str)], query: &str) -> Vec<Value> {
        let out = self.eidx(env, &["--json", "search", query]);
        assert!(out.status.success(), "{}", stderr(&out));
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn events(&self) -> Vec<Value> {
        std::fs::read_to_string(self.log())
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

const ON: &[(&str, &str)] = &[("EIDX_QUERY_LOG", "1")];

#[test]
fn nothing_is_logged_unless_the_owner_opts_in() {
    let f = Fixture::new();
    let matches = f.search(&[], "ledger");
    let locator = matches[0]["locator"].as_str().unwrap();
    assert!(f.eidx(&[], &["peek", locator, "--json"]).status.success());
    // An explicit "off" is off too.
    f.search(&[("EIDX_QUERY_LOG", "0")], "ledger");
    f.search(&[("EIDX_QUERY_LOG", "false")], "ledger");
    assert!(!f.log().exists(), "the query log must be off by default");
}

#[cfg(unix)]
#[test]
fn a_symlink_at_the_log_path_is_never_followed() {
    let f = Fixture::new();
    let elsewhere = f.catalog().with_file_name("elsewhere.txt");
    std::fs::write(&elsewhere, "").unwrap();
    std::os::unix::fs::symlink(&elsewhere, f.log()).unwrap();
    let out = f.eidx(ON, &["search", "ledger"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stderr(&out).matches("query log not written").count(), 1);
    assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "");
    assert!(
        std::fs::symlink_metadata(f.log())
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

#[test]
fn cli_search_and_peek_log_ids_only() {
    let f = Fixture::new();
    let matches = f.search(ON, "ledger");
    assert!(matches.len() >= 2);
    let first = &matches[0];
    let locator = first["locator"].as_str().unwrap();
    let out = f.eidx(ON, &["peek", locator, "--json"]);
    assert!(out.status.success(), "{}", stderr(&out));

    let events = f.events();
    assert_eq!(events.len(), 2, "one search line and one peek line");

    let search = &events[0];
    assert_eq!(search["event"], "search");
    assert_eq!(search["surface"], "cli");
    assert_eq!(search["query"], "ledger");
    assert_eq!(search["image_query"], false);
    assert!(search["ts_ms"].as_i64().unwrap() > 1_600_000_000_000);
    assert_eq!(search["semantic"], false, "EIDX_SEMANTIC=0 in tests");
    assert_eq!(search["rerank"], false, "EIDX_RERANK=0 in tests");
    assert_eq!(search["confident"], true);
    assert_eq!(search["filters"]["source"], Value::Null);
    assert_eq!(search["filters"]["limit"], 10);
    assert!(
        search["filters"]["decisions"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let results = search["results"].as_array().unwrap();
    assert_eq!(results.len(), matches.len());
    for (i, (triple, m)) in results.iter().zip(&matches).enumerate() {
        assert_eq!(triple, &json!([m["item_id"], m["segment_id"], i + 1]));
    }

    let peek = &events[1];
    assert_eq!(peek["event"], "peek");
    assert_eq!(peek["surface"], "cli");
    assert_eq!(peek["item_id"], first["item_id"]);
    assert_eq!(peek["segment_id"], Value::Null);
}

#[test]
fn filters_and_flags_in_effect_are_recorded() {
    let f = Fixture::new();
    let out = f.eidx(
        ON,
        &[
            "search", "ledger", "--source", "notes", "--kind", "text", "--limit", "1",
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let search = &f.events()[0];
    assert_eq!(search["filters"]["source"], "notes");
    assert_eq!(search["filters"]["media"]["kinds"], json!(["text"]));
    assert_eq!(search["filters"]["limit"], 1);
    assert_eq!(search["results"].as_array().unwrap().len(), 1);
}

#[test]
fn the_log_holds_no_snippets_paths_or_file_contents() {
    let f = Fixture::new();
    let matches = f.search(ON, "ledger");
    // The Matches the Owner sees do carry the file's text, name and path...
    let shown = serde_json::to_string(&matches).unwrap();
    assert!(shown.contains(BODY_SENTINEL) && shown.contains(FILE_STEM));
    let locator = matches[0]["locator"].as_str().unwrap();
    f.eidx(ON, &["peek", locator, "--transcript"]);
    f.eidx(ON, &["peek", locator]);

    // ...and none of it reaches the log.
    let log = std::fs::read_to_string(f.log()).unwrap();
    assert!(!log.is_empty());
    for forbidden in [
        BODY_SENTINEL,
        FILE_STEM,
        "other.txt",
        "reconciliation",
        f.tmp.path().to_str().unwrap(),
        "/notes",
        "snippet",
        "locator",
        "relative_path",
    ] {
        assert!(
            !log.contains(forbidden),
            "the query log must not contain `{forbidden}`"
        );
    }
}

#[cfg(unix)]
#[test]
fn the_log_is_private_to_the_owner() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    f.search(ON, "ledger");
    let mode = |p: &PathBuf| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&f.log()), 0o600);

    // A log that something else left world-readable is tightened on the next write.
    std::fs::set_permissions(f.log(), std::fs::Permissions::from_mode(0o644)).unwrap();
    f.search(ON, "ledger");
    assert_eq!(mode(&f.log()), 0o600);
    assert_eq!(f.events().len(), 2, "lines append; they never replace");
}

#[test]
fn the_query_log_flag_turns_it_on_like_the_environment_variable() {
    let f = Fixture::new();
    let out = f.eidx(&[], &["--query-log", "search", "ledger"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(f.events().len(), 1);
}

#[test]
fn an_unwritable_log_never_fails_the_search_and_notes_once() {
    let f = Fixture::new();
    // A directory where the file should be makes every append fail.
    std::fs::create_dir(f.log()).unwrap();
    let out = f.eidx(ON, &["search", "ledger"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(String::from_utf8_lossy(&out.stdout).contains("ledger"));
    let err = stderr(&out);
    assert_eq!(err.matches("query log not written").count(), 1, "{err}");
    assert!(!err.contains("ledger"), "the note must not echo the query");

    // A peek fails to log just as quietly.
    let matches = f.search(ON, "ledger");
    let locator = matches[0]["locator"].as_str().unwrap();
    let out = f.eidx(ON, &["peek", locator]);
    assert!(out.status.success(), "{}", stderr(&out));
}

#[test]
fn clear_deletes_the_log_and_leaves_the_catalog() {
    let f = Fixture::new();
    f.search(ON, "ledger");
    assert!(f.log().exists());

    // Clearing works with logging off, and needs no Catalog connection.
    let out = f.eidx(&[], &["query-log", "clear"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(String::from_utf8_lossy(&out.stdout).contains("Deleted"));
    assert!(!f.log().exists());
    assert!(f.catalog().exists());

    let out = f.eidx(&[], &["--json", "query-log", "clear"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["deleted"], false);

    // Logging starts fresh afterwards.
    f.search(ON, "ledger");
    assert_eq!(f.events().len(), 1);
}

fn doctor_check(f: &Fixture, env: &[(&str, &str)]) -> Value {
    let out = f.eidx(env, &["--json", "doctor"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "query_log")
        .expect("doctor reports the query log")
        .clone()
}

#[test]
fn doctor_reports_whether_the_log_is_on_and_its_size() {
    let f = Fixture::new();
    let off = doctor_check(&f, &[]);
    assert!(off["detail"].as_str().unwrap().starts_with("off ("));

    f.search(ON, "ledger");
    let size = std::fs::metadata(f.log()).unwrap().len();
    let on = doctor_check(&f, ON);
    let detail = on["detail"].as_str().unwrap();
    assert!(detail.starts_with(&format!("on, {size} bytes")), "{detail}");

    // Off again, with the old log still on disk: doctor says so and points at `clear`.
    let off = doctor_check(&f, &[]);
    let detail = off["detail"].as_str().unwrap();
    assert!(
        detail.contains(&format!("{size}-byte log remains")),
        "{detail}"
    );
    assert!(off["hint"].as_str().unwrap().contains("query-log clear"));
}

fn mcp_server(f: &Fixture, semantic: bool, rerank: bool) -> McpServer {
    let catalog = Catalog::open(f.catalog()).unwrap();
    McpServer::new(catalog).with_query_log(QueryLog::beside_catalog(&f.catalog(), semantic, rerank))
}

fn call(server: &mut McpServer, id: i64, name: &str, arguments: Value) -> Value {
    let resp = server
        .handle_message(&json!({
            "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}
        }))
        .unwrap();
    assert_ne!(resp["result"]["isError"], json!(true), "{resp}");
    serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[test]
fn mcp_search_and_peek_are_logged_when_the_server_has_a_log() {
    let f = Fixture::new();
    let mut server = mcp_server(&f, true, false);

    let found = call(
        &mut server,
        1,
        "search",
        json!({"query": "ledger", "limit": 5}),
    );
    let top = found["matches"][0]["item_id"].clone();
    call(&mut server, 2, "peek", json!({"item_id": top}));
    // A per-request override is what the log records for `rerank`.
    call(
        &mut server,
        3,
        "search",
        json!({"query": "ledger", "rerank": true}),
    );

    let events = f.events();
    assert_eq!(events.len(), 3);
    let search = &events[0];
    assert_eq!(search["event"], "search");
    assert_eq!(search["surface"], "mcp");
    assert_eq!(search["query"], "ledger");
    assert_eq!(search["semantic"], true);
    assert_eq!(search["rerank"], false);
    assert_eq!(search["filters"]["limit"], 5);
    let ids: Vec<&Value> = search["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| &t[0])
        .collect();
    let want: Vec<&Value> = found["matches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| &m["item_id"])
        .collect();
    assert_eq!(ids, want);
    assert_eq!(search["results"][0][2], 1);

    assert_eq!(events[1]["event"], "peek");
    assert_eq!(events[1]["surface"], "mcp");
    assert_eq!(events[1]["item_id"], top);
    assert_eq!(events[2]["rerank"], true);

    let log = std::fs::read_to_string(f.log()).unwrap();
    for forbidden in [BODY_SENTINEL, FILE_STEM, f.tmp.path().to_str().unwrap()] {
        assert!(
            !log.contains(forbidden),
            "`{forbidden}` leaked into the log"
        );
    }
}

#[test]
fn an_mcp_server_without_a_log_writes_nothing() {
    let f = Fixture::new();
    let mut server = McpServer::new(Catalog::open(f.catalog()).unwrap());
    call(&mut server, 1, "search", json!({"query": "ledger"}));
    assert!(!f.log().exists());
}

#[test]
fn mcp_server_with_a_broken_log_still_answers() {
    let f = Fixture::new();
    std::fs::create_dir(f.log()).unwrap();
    let mut server = mcp_server(&f, false, false);
    let found = call(&mut server, 1, "search", json!({"query": "ledger"}));
    assert!(found["count"].as_u64().unwrap() >= 2);
}

#[test]
fn eidx_mcp_serve_logs_with_the_flag_and_setup_forwards_it() {
    let f = Fixture::new();
    let mut child = common::eidx_bin()
        .arg("--catalog")
        .arg(f.catalog())
        .args(["--query-log", "mcp", "serve"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "search", "arguments": {"query": "ledger"}}});
    writeln!(stdin, "{request}").unwrap();
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let events = f.events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["surface"], "mcp");

    let setup = |env: &[(&str, &str)]| {
        let mut cmd = Command::new(common::eidx_bin_path());
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = cmd
            .env_remove("EIDX_QUERY_LOG")
            .args(["--json", "mcp", "setup"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    assert!(!setup(&[]).contains("--query-log"));
    assert!(
        {
            let mut cmd = Command::new(common::eidx_bin_path());
            let out = cmd
                .args(["--query-log", "--json", "mcp", "setup"])
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).contains("--query-log")
        },
        "`mcp setup --query-log` must forward the opt-in to the server config"
    );
}
