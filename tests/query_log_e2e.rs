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
    assert!(search["filters"].get("source_kinds").is_none());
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
            "search",
            "ledger",
            "--source",
            "notes",
            "--kind",
            "text",
            "--limit",
            "1",
            "--source-kind",
            "local",
            "--source-kind",
            "mail",
            "--source-kind",
            "local_folder",
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let search = &f.events()[0];
    assert_eq!(search["filters"]["source"], "notes");
    assert_eq!(
        search["filters"]["source_kinds"],
        json!(["local_folder", "apple_mail"])
    );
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

// `eidx mark` (ADR 0015 amendment): the Owner says which Match of the last search was right.

/// The exact line `eidx search` prints to stderr after its Matches when the log is on.
const MARK_HINT: &str = "right one? eidx mark <n>  |  nothing right? eidx mark none";

fn mark_keys() -> Vec<&'static str> {
    let mut keys = vec![
        "event",
        "item_id",
        "rank",
        "search_ts_ms",
        "segment_id",
        "surface",
        "ts_ms",
        "v",
    ];
    keys.sort_unstable();
    keys
}

fn sorted_keys(event: &Value) -> Vec<&str> {
    let mut keys: Vec<&str> = event
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    keys
}

#[test]
fn mark_n_records_the_nth_match_of_the_last_search() {
    let f = Fixture::new();
    let matches = f.search(ON, "ledger");
    assert!(matches.len() >= 2);
    let out = f.eidx(ON, &["mark", "2"]);
    assert!(out.status.success(), "{}", stderr(&out));

    let events = f.events();
    assert_eq!(events.len(), 2, "one search line and one mark line");
    let mark = &events[1];
    assert_eq!(sorted_keys(mark), mark_keys());
    assert_eq!(mark["v"], 1);
    assert_eq!(mark["event"], "mark");
    assert_eq!(mark["surface"], "cli");
    assert!(mark["ts_ms"].as_i64().unwrap() >= events[0]["ts_ms"].as_i64().unwrap());
    assert_eq!(mark["search_ts_ms"], events[0]["ts_ms"]);
    assert_eq!(mark["rank"], 2);
    assert_eq!(mark["item_id"], matches[1]["item_id"]);
    assert_eq!(mark["segment_id"], matches[1]["segment_id"]);
}

#[test]
fn mark_none_records_a_miss_with_null_ids() {
    let f = Fixture::new();
    f.search(ON, "ledger");
    let out = f.eidx(ON, &["mark", "none"]);
    assert!(out.status.success(), "{}", stderr(&out));

    let events = f.events();
    let mark = &events[1];
    assert_eq!(sorted_keys(mark), mark_keys());
    assert_eq!(mark["event"], "mark");
    assert_eq!(mark["search_ts_ms"], events[0]["ts_ms"]);
    assert_eq!(mark["rank"], Value::Null);
    assert_eq!(mark["item_id"], Value::Null);
    assert_eq!(mark["segment_id"], Value::Null);
}

#[test]
fn mark_refers_to_the_most_recent_search_and_skips_peeks() {
    let f = Fixture::new();
    let first = f.search(ON, "ledger");
    assert!(first.len() >= 2);
    std::thread::sleep(std::time::Duration::from_millis(5));
    let second = f.eidx(ON, &["--json", "search", "orchard", "--limit", "1"]);
    assert!(second.status.success());
    let second: Vec<Value> = serde_json::from_slice(&second.stdout).unwrap();
    assert_eq!(second.len(), 1);
    let locator = first[0]["locator"].as_str().unwrap();
    assert!(f.eidx(ON, &["peek", locator]).status.success());

    // The last search had one Match, so 2 is out of range even though an earlier one had more.
    assert!(!f.eidx(ON, &["mark", "2"]).status.success());
    assert!(f.eidx(ON, &["mark", "1"]).status.success());
    let events = f.events();
    let mark = events.last().unwrap();
    assert_eq!(mark["event"], "mark");
    assert_eq!(mark["search_ts_ms"], events[1]["ts_ms"]);
    assert_eq!(mark["item_id"], second[0]["item_id"]);
}

/// Strings that must never show up in a mark event or in an error from `eidx mark`.
fn private_strings(f: &Fixture) -> Vec<String> {
    vec![
        "ledger".into(),
        BODY_SENTINEL.into(),
        FILE_STEM.into(),
        "other.txt".into(),
        f.tmp.path().to_str().unwrap().into(),
    ]
}

#[test]
fn mark_errors_exit_non_zero_without_echoing_a_query_or_path() {
    let f = Fixture::new();
    let private = private_strings(&f);
    let check = |out: &Output, needles: &[&str]| {
        assert!(!out.status.success(), "expected a failure");
        let err = stderr(out);
        for needle in needles {
            assert!(err.contains(needle), "`{needle}` missing from: {err}");
        }
        for secret in &private {
            assert!(!err.contains(secret.as_str()), "`{secret}` leaked: {err}");
        }
        assert!(out.stdout.is_empty(), "errors go to stderr only");
    };

    // Log off, even though a search exists in a log from an earlier opt-in.
    f.search(ON, "ledger");
    let before = std::fs::read_to_string(f.log()).unwrap();
    check(
        &f.eidx(&[], &["mark", "1"]),
        &["query log is off", "--query-log", "EIDX_QUERY_LOG=1"],
    );
    check(&f.eidx(&[], &["mark", "none"]), &["--query-log"]);
    // Out of range: say how many Matches the search had.
    let count = f.events()[0]["results"].as_array().unwrap().len();
    check(
        &f.eidx(ON, &["mark", "99"]),
        &["out of range", &format!("{count} Matches")],
    );
    // Numbers below 1 and non-numbers.
    check(&f.eidx(ON, &["mark", "0"]), &["1 or higher"]);
    check(&f.eidx(ON, &["mark", "-3"]), &["1 or higher"]);
    check(&f.eidx(ON, &["mark", "banana"]), &["none"]);
    assert_eq!(
        std::fs::read_to_string(f.log()).unwrap(),
        before,
        "a failed mark appends nothing"
    );
}

#[test]
fn mark_with_no_logged_search_says_so() {
    let f = Fixture::new();
    let private = private_strings(&f);
    let out = f.eidx(ON, &["mark", "1"]);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(err.contains("no logged search"), "{err}");
    for secret in &private {
        assert!(!err.contains(secret.as_str()), "`{secret}` leaked: {err}");
    }
    assert!(!f.log().exists(), "a failed mark creates no log");

    // A log holding only a peek has no search to mark either.
    let matches = f.search(&[("EIDX_QUERY_LOG", "0")], "ledger");
    let locator = matches[0]["locator"].as_str().unwrap();
    assert!(f.eidx(ON, &["peek", locator]).status.success());
    let out = f.eidx(ON, &["mark", "none"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("no logged search"));
}

#[test]
fn mark_after_an_mcp_search_targets_that_search() {
    let f = Fixture::new();
    let mut server = mcp_server(&f, false, false);
    let found = call(&mut server, 1, "search", json!({"query": "ledger"}));
    assert!(found["matches"].as_array().unwrap().len() >= 2);
    let out = f.eidx(ON, &["mark", "2"]);
    assert!(out.status.success(), "{}", stderr(&out));

    let events = f.events();
    assert_eq!(events[0]["surface"], "mcp");
    let mark = &events[1];
    assert_eq!(mark["event"], "mark");
    assert_eq!(mark["surface"], "cli", "the mark itself came from the CLI");
    assert_eq!(mark["search_ts_ms"], events[0]["ts_ms"]);
    assert_eq!(mark["rank"], 2);
    assert_eq!(mark["item_id"], found["matches"][1]["item_id"]);
}

#[test]
fn a_mark_line_holds_ids_only() {
    let f = Fixture::new();
    f.search(ON, "ledger");
    assert!(f.eidx(ON, &["mark", "1"]).status.success());
    assert!(f.eidx(ON, &["mark", "none"]).status.success());
    let log = std::fs::read_to_string(f.log()).unwrap();
    let marks: Vec<&str> = log.lines().filter(|l| l.contains("\"mark\"")).collect();
    assert_eq!(marks.len(), 2);
    for line in marks {
        for secret in private_strings(&f).iter().map(String::as_str).chain([
            "query",
            "snippet",
            "locator",
            "relative_path",
        ]) {
            assert!(!line.contains(secret), "`{secret}` in a mark line: {line}");
        }
    }
}

#[test]
fn mark_prints_a_confirmation_and_supports_json() {
    let f = Fixture::new();
    f.search(ON, "ledger");
    let out = f.eidx(ON, &["mark", "1"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("Marked Match 1"));
    let out = f.eidx(ON, &["mark", "none"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("no Match was right"));
    let out = f.eidx(ON, &["--json", "mark", "2"]);
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["rank"], 2);
}

#[test]
fn search_output_is_unchanged_when_the_log_is_off() {
    let f = Fixture::new();
    let matches = f.search(&[], "ledger");
    assert!(matches.len() >= 2);
    // The plain output as it was before the query log existed: one line per Match, no numbers.
    let mut expected = String::new();
    for m in &matches {
        let ts = match (m["start_ms"].as_i64(), m["end_ms"].as_i64()) {
            (Some(s), Some(e)) => format!(" [{s}ms..{e}ms]"),
            _ => String::new(),
        };
        expected.push_str(&format!(
            "[{:.4}] ({}:{}) {}{} — {}\n",
            m["score"].as_f64().unwrap(),
            m["source_name"].as_str().unwrap(),
            m["interpretation_kind"].as_str().unwrap(),
            m["locator"].as_str().unwrap(),
            ts,
            m["snippet"].as_str().unwrap(),
        ));
    }
    for env in [&[][..], &[("EIDX_QUERY_LOG", "0")][..]] {
        let out = f.eidx(env, &["search", "ledger"]);
        assert!(out.status.success(), "{}", stderr(&out));
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
        assert!(out.stderr.is_empty(), "no hint when off: {}", stderr(&out));
    }
    assert!(!f.log().exists());
}

#[test]
fn search_numbers_its_lines_and_hints_at_mark_when_the_log_is_on() {
    let f = Fixture::new();
    let off = f.eidx(&[], &["search", "ledger"]);
    let on = f.eidx(ON, &["search", "ledger"]);
    assert!(on.status.success(), "{}", stderr(&on));
    let off_lines: Vec<String> = String::from_utf8_lossy(&off.stdout)
        .lines()
        .map(str::to_owned)
        .collect();
    let on_lines: Vec<String> = String::from_utf8_lossy(&on.stdout)
        .lines()
        .map(str::to_owned)
        .collect();
    assert!(off_lines.len() >= 2);
    assert_eq!(on_lines.len(), off_lines.len());
    for (i, (numbered, plain)) in on_lines.iter().zip(&off_lines).enumerate() {
        assert_eq!(numbered, &format!("{}. {plain}", i + 1));
    }
    let err = stderr(&on);
    assert_eq!(err.matches(MARK_HINT).count(), 1, "{err}");
    assert!(
        err.trim_end().ends_with(MARK_HINT),
        "the hint comes after the results: {err}"
    );
}

#[test]
fn json_search_output_is_the_same_with_the_log_on_or_off() {
    let f = Fixture::new();
    let off = f.eidx(&[], &["--json", "search", "ledger"]);
    let on = f.eidx(ON, &["--json", "search", "ledger"]);
    assert_eq!(off.stdout, on.stdout);
    assert!(!stderr(&on).contains("eidx mark"), "{}", stderr(&on));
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
        json!({"query": "ledger", "limit": 5, "source_kinds": ["local", "local_folder"]}),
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
    assert_eq!(search["filters"]["source_kinds"], json!(["local_folder"]));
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

// ---- the MCP `mark` tool ----

/// A full JSON-RPC response to a `tools/call`, errors included.
fn call_raw(server: &mut McpServer, id: i64, name: &str, arguments: Value) -> Value {
    server
        .handle_message(&json!({
            "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}
        }))
        .unwrap()
}

/// The tools a server lists, by name.
fn listed_tools(server: &mut McpServer) -> Vec<Value> {
    let resp = server
        .handle_message(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))
        .unwrap();
    resp["result"]["tools"].as_array().unwrap().clone()
}

fn tool<'a>(tools: &'a [Value], name: &str) -> Option<&'a Value> {
    tools.iter().find(|t| t["name"] == name)
}

/// The message of a tool error, asserting it is one and that it leaks nothing private.
fn tool_error(f: &Fixture, resp: &Value) -> String {
    assert_eq!(resp["result"]["isError"], json!(true), "{resp}");
    let text = resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned();
    for secret in private_strings(f) {
        assert!(!text.contains(&secret), "`{secret}` leaked: {text}");
    }
    text
}

#[test]
fn mcp_mark_records_a_rank_and_a_miss_on_the_latest_search() {
    let f = Fixture::new();
    let mut server = mcp_server(&f, false, false);
    let found = call(&mut server, 1, "search", json!({"query": "ledger"}));
    assert!(found["matches"].as_array().unwrap().len() >= 2);

    let marked = call(&mut server, 2, "mark", json!({"rank": 2}));
    assert_eq!(marked["rank"], 2);
    assert_eq!(marked["item_id"], found["matches"][1]["item_id"]);
    assert!(marked["search_ts_ms"].is_i64());

    // `none: false` alongside a rank is the same as leaving `none` out.
    call(&mut server, 3, "mark", json!({"rank": 1, "none": false}));
    let miss = call(&mut server, 4, "mark", json!({"none": true}));
    assert_eq!(miss["rank"], Value::Null);
    assert_eq!(miss["item_id"], Value::Null);

    let events = f.events();
    assert_eq!(events.len(), 4, "one search and three marks");
    for mark in &events[1..] {
        assert_eq!(mark["event"], "mark");
        assert_eq!(mark["surface"], "mcp");
        assert_eq!(mark["search_ts_ms"], events[0]["ts_ms"]);
    }
    assert_eq!(events[1]["rank"], 2);
    assert_eq!(events[1]["item_id"], found["matches"][1]["item_id"]);
    assert_eq!(events[2]["item_id"], found["matches"][0]["item_id"]);
    assert_eq!(events[3]["rank"], Value::Null);
    assert_eq!(events[3]["item_id"], Value::Null);
}

#[test]
fn mcp_mark_matches_the_cli_json_shape() {
    let f = Fixture::new();
    f.search(ON, "ledger");
    let cli: Value = serde_json::from_slice(&f.eidx(ON, &["--json", "mark", "1"]).stdout).unwrap();
    let mut server = mcp_server(&f, false, false);
    let mcp = call(&mut server, 1, "mark", json!({"rank": 1}));
    let keys = |v: &Value| -> Vec<String> { v.as_object().unwrap().keys().cloned().collect() };
    assert_eq!(keys(&mcp), keys(&cli));
    assert_eq!(mcp, cli, "both marked the same search and Match");
}

#[test]
fn mcp_mark_needs_exactly_one_of_rank_or_none() {
    let f = Fixture::new();
    let mut server = mcp_server(&f, false, false);
    call(&mut server, 1, "search", json!({"query": "ledger"}));
    let before = std::fs::read_to_string(f.log()).unwrap();
    for (n, args) in [
        json!({}),
        json!({"none": false}),
        json!({"rank": 1, "none": true}),
        json!({"rank": 0}),
        json!({"rank": -2}),
        json!({"rank": 1.5}),
        json!({"rank": "1"}),
        json!({"none": "yes"}),
    ]
    .into_iter()
    .enumerate()
    {
        let resp = call_raw(&mut server, 10 + n as i64, "mark", args.clone());
        let text = tool_error(&f, &resp);
        assert!(
            text.contains("rank") || text.contains("none"),
            "{args}: {text}"
        );
    }
    assert_eq!(std::fs::read_to_string(f.log()).unwrap(), before);
}

#[test]
fn mcp_mark_errors_are_tool_errors_that_leak_nothing() {
    let f = Fixture::new();

    // Log off: the server says so and how to turn it on, whatever an earlier opt-in left behind.
    f.search(ON, "ledger");
    let mut off = McpServer::new(Catalog::open(f.catalog()).unwrap());
    let before = std::fs::read_to_string(f.log()).unwrap();
    for args in [json!({"rank": 1}), json!({"none": true})] {
        let text = tool_error(&f, &call_raw(&mut off, 1, "mark", args));
        assert!(text.contains("query log is off"), "{text}");
        assert!(text.contains("eidx --query-log mcp serve"), "{text}");
        assert!(text.contains("EIDX_QUERY_LOG=1"), "{text}");
    }
    assert_eq!(std::fs::read_to_string(f.log()).unwrap(), before);

    // No logged search yet (a log holding only a peek has none either).
    std::fs::remove_file(f.log()).unwrap();
    let mut server = mcp_server(&f, false, false);
    let text = tool_error(&f, &call_raw(&mut server, 2, "mark", json!({"rank": 1})));
    assert!(text.contains("no logged search"), "{text}");
    assert!(!f.log().exists(), "a failed mark creates no log");
    call(&mut server, 3, "peek", json!({"item_id": 1}));
    let text = tool_error(&f, &call_raw(&mut server, 4, "mark", json!({"none": true})));
    assert!(text.contains("no logged search"), "{text}");

    // Out of range: the count is the latest search's, not an earlier one's.
    call(&mut server, 5, "search", json!({"query": "ledger"}));
    let text = tool_error(&f, &call_raw(&mut server, 6, "mark", json!({"rank": 99})));
    let count = f.events().last().unwrap()["results"]
        .as_array()
        .unwrap()
        .len();
    assert!(text.contains("out of range"), "{text}");
    assert!(
        text.contains(&format!("returned {count} results")),
        "{text}"
    );
    call(
        &mut server,
        7,
        "search",
        json!({"query": "ledger", "limit": 1}),
    );
    let text = tool_error(&f, &call_raw(&mut server, 8, "mark", json!({"rank": 2})));
    assert!(text.contains("returned 1 result"), "{text}");
    assert!(!text.contains("1 results"), "{text}");
}

#[cfg(unix)]
#[test]
fn mcp_mark_reports_a_write_failure() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let mut server = mcp_server(&f, false, false);
    call(&mut server, 1, "search", json!({"query": "ledger"}));
    std::fs::set_permissions(f.log(), std::fs::Permissions::from_mode(0o400)).unwrap();
    if std::fs::OpenOptions::new()
        .append(true)
        .open(f.log())
        .is_ok()
    {
        return; // running as a user the mode does not bind (root): cannot fail the write
    }
    let before = std::fs::read_to_string(f.log()).unwrap();
    let text = tool_error(&f, &call_raw(&mut server, 2, "mark", json!({"rank": 1})));
    assert!(text.contains("query log not written"), "{text}");
    assert_eq!(std::fs::read_to_string(f.log()).unwrap(), before);
}

#[test]
fn mark_is_listed_only_when_the_server_has_a_query_log() {
    let f = Fixture::new();
    let mut off = McpServer::new(Catalog::open(f.catalog()).unwrap());
    let tools = listed_tools(&mut off);
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["search", "peek", "triage"]);
    let search_off = tool(&tools, "search").unwrap()["description"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(!search_off.contains("mark"), "{search_off}");
    assert_eq!(
        search_off,
        everyindex::mcp::tool_definitions()[0]["description"]
            .as_str()
            .unwrap(),
        "the search description is unchanged when no log is configured"
    );

    let mut on = mcp_server(&f, false, false);
    let tools = listed_tools(&mut on);
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["search", "peek", "triage", "mark"]);
    let search_on = tool(&tools, "search").unwrap()["description"]
        .as_str()
        .unwrap();
    assert!(search_on.starts_with(&search_off), "{search_on}");
    assert!(search_on.contains("`mark`"), "{search_on}");
    assert!(
        search_on.len() - search_off.len() < 100,
        "one short sentence"
    );

    let mark = tool(&tools, "mark").unwrap();
    let description = mark["description"].as_str().unwrap();
    for needle in ["after", "`search`", "right or wrong", "1-based", "none"] {
        assert!(description.contains(needle), "`{needle}`: {description}");
    }
    assert_eq!(mark["inputSchema"]["properties"]["rank"]["minimum"], 1);
    assert_eq!(mark["annotations"]["destructiveHint"], false);
    assert_eq!(mark["annotations"]["readOnlyHint"], false);
}

#[test]
fn mcp_mark_event_holds_ids_only() {
    let f = Fixture::new();
    let mut server = mcp_server(&f, false, false);
    call(&mut server, 1, "search", json!({"query": "ledger"}));
    call(&mut server, 2, "mark", json!({"rank": 1}));
    call(&mut server, 3, "mark", json!({"none": true}));
    let log = std::fs::read_to_string(f.log()).unwrap();
    let marks: Vec<&str> = log.lines().filter(|l| l.contains("\"mark\"")).collect();
    assert_eq!(marks.len(), 2);
    for line in marks {
        let event: Value = serde_json::from_str(line).unwrap();
        let mut keys: Vec<&str> = event
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "event",
                "item_id",
                "rank",
                "search_ts_ms",
                "segment_id",
                "surface",
                "ts_ms",
                "v"
            ]
        );
        for secret in private_strings(&f).iter().map(String::as_str).chain([
            "query",
            "snippet",
            "locator",
            "relative_path",
        ]) {
            assert!(!line.contains(secret), "`{secret}` in a mark line: {line}");
        }
    }
}

#[test]
fn an_mcp_mark_after_a_cli_search_targets_that_search() {
    let f = Fixture::new();
    let matches = f.search(ON, "ledger");
    assert!(matches.len() >= 2);
    let mut server = mcp_server(&f, false, false);
    let marked = call(&mut server, 1, "mark", json!({"rank": 2}));
    assert_eq!(marked["item_id"], matches[1]["item_id"]);

    let events = f.events();
    assert_eq!(events[0]["event"], "search");
    assert_eq!(events[0]["surface"], "cli");
    let mark = &events[1];
    assert_eq!(mark["surface"], "mcp");
    assert_eq!(mark["search_ts_ms"], events[0]["ts_ms"]);
    assert_eq!(mark["rank"], 2);
    assert_eq!(mark["item_id"], matches[1]["item_id"]);

    // The latest search wins, whichever surface wrote it.
    std::thread::sleep(std::time::Duration::from_millis(5));
    let again = f.search(ON, "orchard");
    let marked = call(&mut server, 2, "mark", json!({"rank": 1}));
    assert_eq!(marked["item_id"], again[0]["item_id"]);
}

#[test]
fn people_filters_list_mail_and_log_only_the_owner_supplied_values() {
    let f = Fixture::new();
    let mail = f.tmp.path().join("mail");
    std::fs::create_dir(&mail).unwrap();
    std::fs::write(
        mail.join("a.eml"),
        "From: Alex Rivera <private@example.test>\nTo: Jo Lee <recipient@example.test>\n\nledger",
    )
    .unwrap();
    let mut catalog = Catalog::open(f.catalog()).unwrap();
    catalog
        .register_source(
            everyindex::connector::SourceKind::AppleMail,
            mail.to_str().unwrap(),
            Some("mail"),
        )
        .unwrap();
    catalog
        .sync_source("mail", &common::fast_stub_interpreters())
        .unwrap();
    let out = f.eidx(
        &[("EIDX_QUERY_LOG", "1")],
        &["--json", "search", "--from", "ALEX", "--with", "Jo"],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let hits: Vec<Value> = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(hits.len(), 1);
    let mut server = mcp_server(&f, false, false);
    let defs = listed_tools(&mut server);
    let props = &tool(&defs, "search").unwrap()["inputSchema"]["properties"];
    for field in ["from", "with"] {
        assert_eq!(props[field]["type"], "string");
    }
    assert_eq!(
        call(
            &mut server,
            1,
            "search",
            json!({"from":"Alex","with":"Lee"})
        )["count"],
        1
    );
    assert_eq!(
        call(
            &mut server,
            2,
            "search",
            json!({"from":"Lee","query":"ledger"})
        )["count"],
        0
    );
    assert_eq!(
        call(
            &mut server,
            3,
            "search",
            json!({"query":"emails from Alex about ledger"})
        )["count"],
        1
    );
    let events = f.events();
    assert_eq!(events[0]["filters"]["from"], "ALEX");
    assert_eq!(events[0]["filters"]["with"], "Jo");
    assert_eq!(events[1]["filters"]["from"], "Alex");
    assert_eq!(events[1]["filters"]["with"], "Lee");
    assert!(events[3]["filters"].get("from").is_none());
    assert!(
        !std::fs::read_to_string(f.log())
            .unwrap()
            .contains("example.test")
    );
}
