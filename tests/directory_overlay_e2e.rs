mod common;

use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, process::Output};
use tempfile::TempDir;

struct Owner(TempDir);

impl Owner {
    fn new() -> Self {
        let owner = Self(tempfile::tempdir().unwrap());
        let bin = owner.0.path().join("executor");
        fs::write(
            &bin,
            r#"#!/usr/bin/env python3
import json, pathlib, sys
root = pathlib.Path(__file__).parent
for line in sys.stdin:
    req = json.loads(line)
    def send(value):
        print(json.dumps({'jsonrpc':'2.0','id':req['id'],'result':value}), flush=True)
    if req['method'] == 'initialize':
        send({'protocolVersion':'2025-03-26','capabilities':{'tools':{}}})
        continue
    if req['method'] == 'notifications/initialized':
        continue
    call = req['params']['arguments']['calls']
    path = call['path']
    if path == 'tools.executor.appManagement.list':
        case = {'input':{}, 'value':[{'slug':'ledger','id':'app_test','activeDeployment':'dpl_test','copiedFrom':{'name':'@sample/ledger'}}]}
    else:
        responses = json.loads((root/'responses').read_text())
        case = responses[path]
    assert call['input'] == case['input'], f"{call['input']} != {case['input']}"
    result = {'path':path,'ok':'error' not in case, **case}
    reply = {'status':'completed','execution':{'ok':True,'value':result}}
    send({'content':[{'type':'text','text':json.dumps(reply)}]})
"#,
        )
        .unwrap();
        fs::set_permissions(bin, fs::Permissions::from_mode(0o700)).unwrap();
        owner
    }

    fn run(&self, args: &[&str], executor_bin: Option<&str>) -> Output {
        let mut cmd = common::eidx_bin();
        cmd.env("HOME", self.0.path())
            .env_remove("EIDX_CATALOG")
            .env_remove("EIDX_NO_CONFIG")
            .env_remove("XDG_CONFIG_HOME")
            .env("EIDX_SEMANTIC", "0")
            .env("EIDX_RERANK", "0")
            .arg("--json")
            .args(args);
        if let Some(bin) = executor_bin {
            cmd.env("EIDX_EXECUTOR_BIN", bin);
        } else {
            cmd.env("EIDX_EXECUTOR_BIN", self.0.path().join("executor"));
        }
        cmd.output().unwrap()
    }

    fn ok(&self, args: &[&str], executor_bin: Option<&str>) -> Value {
        let out = self.run(args, executor_bin);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn serve(&self, replies: Value) {
        fs::write(self.0.path().join("responses"), replies.to_string()).unwrap();
    }

    fn write_mapping(&self, name: &str, value: Value) {
        let dir = self.0.path().join(".config/everyindex/executor");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("{name}.json")), value.to_string()).unwrap();
    }
}

#[test]
fn directory_overlay_exports_structured_facts_offline_and_honors_staleness_and_removal() {
    let owner = Owner::new();

    // 1. Missing default card map fails soft with an empty valid overlay (no Catalog created).
    let empty = owner.ok(&["directory", "overlay"], Some("/nonexistent/executor"));
    assert!(empty["observedAt"].as_str().unwrap().ends_with('Z'));
    assert_eq!(empty["cards"], json!({}));
    assert!(
        !owner
            .0
            .path()
            .join(".local/share/everyindex/catalog.sqlite")
            .exists()
    );

    // 2. Sync a synthetic Executor source carrying structured `facts`.
    owner.write_mapping(
        "ledger",
        json!({
            "app": "ledger",
            "tool": "accounts",
            "items": "/accounts",
            "id": "/id",
            "fields": ["/name", "/institution"],
            "facts": {
                "Balance": "/balance",
                "Available": "/available",
                "Institution": "/institution"
            },
            "total": "/total"
        }),
    );
    let meta = json!({
        "input": {"query": {"app": "app_test"}},
        "value": {
            "items": [{
                "app": "app_test",
                "deployment": "dpl_test",
                "name": "accounts",
                "readOnly": true,
                "kindConfirmed": true
            }],
            "next": null
        }
    });
    owner.serve(json!({
        "tools.executor.tools.list": meta,
        "tools.ledger.accounts": {
            "input": {},
            "value": {
                "accounts": [{
                    "id": "acct_1",
                    "name": "Checking",
                    "institution": "Sample Bank",
                    "balance": "$1,250.00",
                    "available": "$1,200.00"
                }],
                "total": 1
            }
        }
    }));
    owner.ok(&["source", "add", "--kind", "executor", "map/ledger"], None);
    assert_eq!(owner.ok(&["sync"], None)[0]["indexed"], 1);

    // 3. Bind Directory cards in a private local map and export overlay completely offline.
    let map_path = owner
        .0
        .path()
        .join(".config/everyindex/directory-cards.json");
    fs::write(
        &map_path,
        json!({
            "cards": {
                "software:Everyindex": { "kind": "catalog_summary" },
                "projects:Ledger": { "kind": "source_summary", "source": "ledger" },
                "financials:Checking": {
                    "kind": "executor_item",
                    "source": "ledger",
                    "external_id": "acct_1",
                    "fields": ["Balance", "Available"]
                },
                "financials:Missing": {
                    "kind": "executor_item",
                    "source": "ledger",
                    "external_id": "acct_missing",
                    "fields": ["Balance"]
                }
            }
        })
        .to_string(),
    )
    .unwrap();

    let overlay = owner.ok(&["directory", "overlay"], Some("/nonexistent/executor"));
    assert!(overlay["observedAt"].as_str().unwrap().ends_with('Z'));

    // Catalog summary card
    let eidx_card = &overlay["cards"]["software:Everyindex"];
    assert_eq!(eidx_card["status"], "Synced");
    assert_eq!(eidx_card["tone"], "live");
    assert_eq!(eidx_card["fields"][0], json!(["Items", "1"]));
    assert_eq!(eidx_card["fields"][1], json!(["Sources", "1"]));

    // Source summary card
    let src_card = &overlay["cards"]["projects:Ledger"];
    assert_eq!(src_card["status"], "Synced");
    assert_eq!(src_card["tone"], "live");
    assert_eq!(src_card["fields"][0], json!(["Items", "1"]));

    // Individual executor item card with ordered observed facts + read-only executorRef
    let acct_card = &overlay["cards"]["financials:Checking"];
    assert_eq!(acct_card["status"], "Synced");
    assert_eq!(acct_card["tone"], "live");
    assert_eq!(acct_card["fields"][0], json!(["Balance", "$1,250.00"]));
    assert_eq!(acct_card["fields"][1], json!(["Available", "$1,200.00"]));
    assert_eq!(acct_card["fields"][2][0], "Updated");
    assert_eq!(acct_card["executorRef"], "ledger:acct_1");
    // Hard boundary: card only emits the documented observed-fact keys.
    let mut keys: Vec<&str> = acct_card
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, vec!["executorRef", "fields", "status", "tone"]);

    // Missing item fails soft per card
    let missing_card = &overlay["cards"]["financials:Missing"];
    assert_eq!(missing_card["status"], "Offline");
    assert_eq!(missing_card["tone"], "offline");
    assert!(missing_card.get("executorRef").is_none());

    // 4. Stale threshold honesty: `--stale-after-secs 0` marks active synced cards as Stale/warn.
    let stale_overlay = owner.ok(
        &["directory", "overlay", "--stale-after-secs", "0"],
        Some("/nonexistent/executor"),
    );
    assert_eq!(
        stale_overlay["cards"]["financials:Checking"]["status"],
        "Stale"
    );
    assert_eq!(
        stale_overlay["cards"]["financials:Checking"]["tone"],
        "warn"
    );

    // 5. Removed item becomes stale: facts & ref cleared, card flips Offline with no stale balance.
    owner.serve(json!({
        "tools.executor.tools.list": meta,
        "tools.ledger.accounts": {
            "input": {},
            "value": { "accounts": [], "total": 0 }
        }
    }));
    assert_eq!(owner.ok(&["sync"], None)[0]["marked_stale"], 1);
    let after_removal = owner.ok(&["directory", "overlay"], Some("/nonexistent/executor"));
    let gone = &after_removal["cards"]["financials:Checking"];
    assert_eq!(gone["status"], "Offline");
    assert_eq!(gone["tone"], "offline");
    assert!(gone.get("executorRef").is_none());
    assert!(
        !gone.to_string().contains("$1,250.00"),
        "stale balance leaked: {gone}"
    );
}

#[test]
fn directory_overlay_reports_offline_cards_when_catalog_does_not_exist() {
    let owner = Owner::new();
    let cfg_dir = owner.0.path().join(".config/everyindex");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::write(
        cfg_dir.join("directory-cards.json"),
        json!({
            "cards": {
                "software:Everyindex": { "kind": "catalog_summary" },
                "financials:Checking": {
                    "kind": "executor_item",
                    "source": "ledger",
                    "external_id": "acct_1"
                }
            }
        })
        .to_string(),
    )
    .unwrap();

    let overlay = owner.ok(&["directory", "overlay"], Some("/nonexistent/executor"));
    assert_eq!(overlay["cards"]["software:Everyindex"]["status"], "Offline");
    assert_eq!(overlay["cards"]["software:Everyindex"]["tone"], "offline");
    assert_eq!(overlay["cards"]["financials:Checking"]["status"], "Offline");
    assert_eq!(overlay["cards"]["financials:Checking"]["tone"], "offline");
    assert!(
        !owner
            .0
            .path()
            .join(".local/share/everyindex/catalog.sqlite")
            .exists(),
        "read-only overlay must not create the Catalog"
    );
}

#[test]
fn directory_overlay_clears_null_facts_flags_unseen_items_and_reads_private_catalogs() {
    let owner = Owner::new();
    let meta = json!({
        "input": {"query": {"app": "app_test"}},
        "value": {
            "items": [{
                "app": "app_test",
                "deployment": "dpl_test",
                "name": "accounts",
                "readOnly": true,
                "kindConfirmed": true
            }],
            "next": null
        }
    });

    // Mapping without `total` (uncertain absence) plus structured `facts`.
    owner.write_mapping(
        "ledger_open",
        json!({
            "app": "ledger",
            "tool": "accounts",
            "items": "/accounts",
            "id": "/id",
            "fields": ["/name"],
            "facts": {
                "Balance": "/balance",
                "Available": "/available"
            }
        }),
    );
    owner.serve(json!({
        "tools.executor.tools.list": meta,
        "tools.ledger.accounts": {
            "input": {},
            "value": {
                "accounts": [
                    { "id": "acct_1", "name": "Checking", "balance": "$900.00", "available": "$850.00" },
                    { "id": "acct_2", "name": "Savings", "balance": "$5,000.00", "available": "$5,000.00" }
                ]
            }
        }
    }));

    // Register & sync into a dedicated private financials Catalog (not the default Catalog!).
    let fin_catalog = owner
        .0
        .path()
        .join(".local/share/everyindex/financials.sqlite");
    let fin_str = fin_catalog.to_str().unwrap();
    owner.ok(
        &[
            "--catalog",
            fin_str,
            "source",
            "add",
            "--kind",
            "executor",
            "map/ledger_open",
            "--name",
            "ledger_open",
        ],
        None,
    );
    assert_eq!(
        owner.ok(&["--catalog", fin_str, "sync"], None)[0]["indexed"],
        2
    );
    // Default MCP catalog does NOT exist and contains zero financial items.
    assert!(
        !owner
            .0
            .path()
            .join(".local/share/everyindex/catalog.sqlite")
            .exists()
    );

    // 1. Bind cards pointing to the dedicated private financial Catalog.
    let cfg_dir = owner.0.path().join(".config/everyindex");
    fs::write(
        cfg_dir.join("directory-cards.json"),
        json!({
            "cards": {
                "financials:Checking": {
                    "kind": "executor_item",
                    "catalog": "~/.local/share/everyindex/financials.sqlite",
                    "source": "ledger_open",
                    "external_id": "acct_1",
                    "fields": ["Balance", "Available"]
                },
                "financials:Savings": {
                    "kind": "executor_item",
                    "catalog": "~/.local/share/everyindex/financials.sqlite",
                    "source": "ledger_open",
                    "external_id": "acct_2",
                    "fields": ["Balance", "Available"]
                }
            }
        })
        .to_string(),
    )
    .unwrap();

    let first = owner.ok(&["directory", "overlay"], Some("/nonexistent/executor"));
    assert_eq!(first["cards"]["financials:Checking"]["status"], "Synced");
    assert_eq!(
        first["cards"]["financials:Checking"]["fields"][0],
        json!(["Balance", "$900.00"])
    );
    assert_eq!(first["cards"]["financials:Savings"]["status"], "Synced");
    assert_eq!(
        first["cards"]["financials:Savings"]["fields"][0],
        json!(["Balance", "$5,000.00"])
    );

    // 2. Next sync:
    //    - acct_1's facts all become null -> stored facts MUST be cleared (never serve $900.00!).
    //    - acct_2 is omitted from the non-total listing -> stays active under uncertain absence,
    //      but MUST flip to Stale/warn once a newer Sync runs without observing it!
    std::thread::sleep(std::time::Duration::from_millis(20));
    owner.serve(json!({
        "tools.executor.tools.list": meta,
        "tools.ledger.accounts": {
            "input": {},
            "value": {
                "accounts": [
                    { "id": "acct_1", "name": "Checking", "balance": null, "available": "" }
                ]
            }
        }
    }));
    owner.ok(&["--catalog", fin_str, "sync"], None);

    let second = owner.ok(&["directory", "overlay"], Some("/nonexistent/executor"));
    let checking = &second["cards"]["financials:Checking"];
    assert_eq!(checking["status"], "Synced");
    assert!(
        !checking.to_string().contains("$900.00"),
        "null/blank facts must clear old balance: {checking}"
    );
    assert!(
        !checking.to_string().contains("$850.00"),
        "null/blank facts must clear old available: {checking}"
    );

    let savings = &second["cards"]["financials:Savings"];
    assert_eq!(
        savings["status"], "Stale",
        "unseen item on a newer sync must not claim Synced: {savings}"
    );
    assert_eq!(savings["tone"], "warn");

    // 3. Manual mapping facts must reject non-scalar objects/arrays even when scalar_only is false.
    owner.serve(json!({
        "tools.executor.tools.list": meta,
        "tools.ledger.accounts": {
            "input": {},
            "value": {
                "accounts": [
                    { "id": "acct_1", "name": "Checking", "balance": {"nested": 1}, "available": "$10" }
                ]
            }
        }
    }));
    let out = owner.run(&["--catalog", fin_str, "sync"], None);
    assert!(
        !out.status.success(),
        "non-scalar object fact should fail sync"
    );
}
