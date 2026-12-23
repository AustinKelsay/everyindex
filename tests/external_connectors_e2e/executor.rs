use crate::common;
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
assert sys.argv[1:] == ['mcp']
verified = False
responses = None
for line in sys.stdin:
    req = json.loads(line)
    def send(value):
        print(json.dumps({'jsonrpc':'2.0','id':req['id'],'result':value}),flush=True)
    if req['method']=='initialize':
        send({'protocolVersion':'2025-03-26','capabilities':{'tools':{}}})
        continue
    if req['method']=='notifications/initialized':
        continue
    assert req['method']=='tools/call' and req['params']['name']=='call'
    call = req['params']['arguments']['calls']
    path = call['path']
    if path == 'tools.executor.appManagement.list':
        verified = True
        tag = 'new' if (root/'switched').exists() else 'test'
        dep = 'dpl_new' if (root/'redeployed').exists() else 'dpl_test'
        case = {'input':{}, 'value':[{'slug':s, 'id':'app_'+tag, 'activeDeployment':dep, 'copiedFrom':{'name':p}} for s,p in
            [('board','@executor.sh/board'),('field-notes','@sample/notes'),('google-drive','@palmcode-solutions.executor.community/google-drive'),('gmail','@palmcode-solutions.executor.community/gmail')]]}
    else:
        assert verified, "Executor session changed after preflight"
        if responses is None: responses = json.loads((root/'responses').read_text())
        with (root/'calls').open('a') as log: print(path, file=log)
        case = responses[path]
        if isinstance(case,list): case = case.pop(0)
    assert call['input']==case['input']
    result = {'path':path,'ok':'error' not in case, **case}
    reply = {'status':'completed','execution':{'ok':True,'value':result}}
    send({'content':[{'type':'text','text':json.dumps(reply)}]})
"#,
        )
        .unwrap();
        fs::set_permissions(bin, fs::Permissions::from_mode(0o700)).unwrap();
        owner
    }
    fn command(&self) -> std::process::Command {
        let mut cmd = common::eidx_bin();
        cmd.env("HOME", self.0.path())
            .env_remove("EIDX_CATALOG")
            .env_remove("EIDX_NO_CONFIG")
            .env_remove("XDG_CONFIG_HOME")
            .env("EIDX_EXECUTOR_BIN", self.0.path().join("executor"));
        cmd
    }
    fn run(&self, args: &[&str]) -> Output {
        self.command().arg("--json").args(args).output().unwrap()
    }
    fn ok(&self, args: &[&str]) -> Value {
        let out = self.run(args);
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
}

fn board(description: &str) -> Value {
    let summary = json!({"id":1,"identifier":"TASK-1","title":"Compass","updatedAt":"2026-01-01T10:00:00Z","status":"todo"});
    let mut detail = summary.clone();
    detail["description"] = json!(description);
    detail["commentList"] = json!([{"body":"Bluefin"}]);
    json!({
        "tools.board.list_tasks":{"input":{"status":"all","limit":1000},"value":{"tasks":[summary],"total":1}},
        "tools.board.get_task":{"input":{"task":"TASK-1"},"value":detail}
    })
}

#[test]
fn board_sync_and_offline_retrieval() {
    let owner = Owner::new();
    owner.serve(board("Vermilion"));
    owner.ok(&[
        "source", "add", "--kind", "executor", "board", "--name", "tasks",
    ]);
    assert!(
        owner
            .0
            .path()
            .join(".local/share/everyindex/catalog.sqlite")
            .is_file()
    );
    owner.ok(&["sync"]);
    let first = owner.ok(&["search", "Vermilion"]);
    assert_eq!(first[0]["locator"], "executor://board/app_test/1");
    owner.serve(board("Periwinkle"));
    owner.ok(&["sync"]);
    owner.serve(json!({}));
    assert_eq!(owner.ok(&["search", "Vermilion"]), json!([]));
    assert_eq!(
        owner.ok(&["search", "Periwinkle"])[0]["item_id"],
        first[0]["item_id"]
    );
    let peek = owner.ok(&["peek", "executor://board/app_test/1"]);
    assert!(peek["excerpts"].to_string().contains("Bluefin"), "{peek}");
}

#[test]
fn incomplete_scans_keep_previous_matches_until_a_complete_listing() {
    let owner = Owner::new();
    owner.ok(&["source", "add", "--kind", "executor", "board"]);
    owner.serve(board("Vermilion"));
    assert_eq!(owner.ok(&["sync"])[0]["indexed"], 1);
    assert_eq!(owner.ok(&["sync"])[0]["skipped"], 1);
    let switched = owner.0.path().join("switched");
    fs::write(&switched, "").unwrap();
    owner.serve(board("OtherProfile"));
    assert!(!owner.run(&["sync"]).status.success());
    fs::remove_file(switched).unwrap();
    let mut replies = board("Vermilion");
    let listing = "tools.board.list_tasks";
    let mut failure = replies.clone();
    failure["tools.board.get_task"]["error"] = json!({"message":"private-failure"});
    owner.serve(failure);
    let out = owner.run(&["sync"]);
    assert!(!out.status.success());
    assert!(!String::from_utf8_lossy(&out.stderr).contains("private-failure"));
    replies[listing]["value"]["tasks"] = json!([]);
    owner.serve(replies.clone());
    assert!(!owner.run(&["sync"]).status.success());
    assert_eq!(
        owner.ok(&["search", "Vermilion"])[0]["locator"],
        "executor://board/app_test/1"
    );
    replies[listing]["value"]["total"] = json!(0);
    owner.serve(replies);
    assert_eq!(owner.ok(&["sync"])[0]["marked_stale"], 1);
    assert_eq!(owner.ok(&["search", "Vermilion"]), json!([]));
}

#[test]
fn drive_recent_docs_are_account_scoped_and_reject_partial_or_mismatched_data() {
    let owner = Owner::new();
    let account = "owner@example.invalid";
    let search = r#"tools["google-drive"].search"#;
    let read = r#"tools["google-drive"].read"#;
    let file = json!({"account":account,"fileId":"abc-123","type":"doc","name":"Dawn","modified":"2026-01-02T12:00:00.000Z"});
    let mut doc = file.clone();
    doc["text"] = json!("Magenta");
    doc["truncated"] = json!(false);
    let replies = json!({
        (search):{"input":{"account":account,"type":"doc","max":100},"value":{"files":[file],"errors":[]}},
        (read):{"input":{"account":account,"fileId":"abc-123"},"value":doc}
    });
    owner.serve(replies.clone());
    owner.ok(&[
        "source",
        "add",
        "--kind",
        "executor",
        "drive-recent/owner@example.invalid",
    ]);
    assert_eq!(owner.ok(&["sync"])[0]["indexed"], 1);
    let result = owner.ok(&["search", "Magenta"]);
    let locator = result[0]["locator"].as_str().unwrap();
    assert!(locator.ends_with("/abc-123") && !locator.contains(account));
    for (tool, field, bad) in [
        (read, "account", json!("other@example.invalid")),
        (read, "truncated", json!(true)),
        (search, "errors", json!([{"message":"private-failure"}])),
    ] {
        let mut broken = replies.clone();
        broken[tool]["value"][field] = bad;
        owner.serve(broken);
        let out = owner.run(&["sync"]);
        assert!(!out.status.success());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("private-failure"));
    }
    let mut empty = replies;
    empty[search]["value"]["files"] = json!([]);
    owner.serve(empty.clone());
    let sync = owner.ok(&["sync"]);
    assert_eq!(sync[0]["marked_stale"], 0);
    assert_eq!(sync[0]["errors"], json!([]));
    assert_eq!(sync[0]["warnings"][0]["retained_items"], 1);
    assert_eq!(owner.ok(&["search", "Magenta"])[0]["locator"], locator);
    empty[search]["value"]["incompleteSearch"] = json!(true);
    owner.serve(empty.clone());
    assert!(!owner.run(&["sync"]).status.success());
    empty[search]["value"]["incompleteSearch"] = json!(false);
    owner.serve(empty);
    assert_eq!(owner.ok(&["sync"])[0]["marked_stale"], 1);
}

impl Owner {
    fn mapping(&self, value: Value) {
        let dir = self.0.path().join(".config/everyindex/executor");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("notes.json"), value.to_string()).unwrap();
    }
}

const ADD_MAP: &[&str] = &["source", "add", "--kind", "executor", "map/notes"];
const LIST: &str = r#"tools["field-notes"].notes.list"#;
const META: &str = "tools.executor.tools.list";

fn notes() -> Value {
    json!({"app":"field-notes","tool":"notes.list","input":{"project":"private-filter"},
        "items":"/data/entries","id":"/key","fields":["/title","/author/name"],
        "cursor":{"next":"/next","param":"after"},"total":"/count"})
}

fn pages() -> Value {
    json!({
        (META):{"input":{"query":{"app":"app_test"}},"value":{"items":[
            {"app":"app_test","deployment":"dpl_test","name":"notes.list","readOnly":true,"kindConfirmed":true,"inputSchema":{"type":"object"}},
            {"app":"app_test","name":"delete","readOnly":false,"kindConfirmed":true}
        ],"next":null}},
        (LIST):[
            {"input":{"project":"private-filter"},"value":{"data":{"entries":[{"key":"a/b","title":"Orchid","author":{"name":"Lime"},"secret":"Moonbeam"}]},"next":"second","count":2}},
            {"input":{"project":"private-filter","after":"second"},"value":{"data":{"entries":[{"key":2,"title":"Harbor","author":{"name":"Fjord"}}]},"next":null,"count":2}}
        ]
    })
}

#[test]
fn mapped_query_discovers_reads_and_indexes_selected_fields_across_pages() {
    let owner = Owner::new();
    owner.serve(pages());
    let apps = owner.ok(&["executor", "discover"]);
    assert!(apps.to_string().contains("field-notes"));
    let reads = owner.ok(&["executor", "discover", "field-notes"]);
    assert!(reads.to_string().contains("notes.list"));
    assert!(!reads.to_string().contains("delete"));
    assert!(
        !owner
            .0
            .path()
            .join(".local/share/everyindex/catalog.sqlite")
            .exists()
    );
    owner.mapping(notes());
    assert!(!owner.ok(ADD_MAP).to_string().contains("private-filter"));
    assert_eq!(owner.ok(&["sync"])[0]["indexed"], 2);
    assert_eq!(owner.ok(&["sync"])[0]["skipped"], 2);
    let first = owner.ok(&["search", "Orchid"]);
    let loc = first[0]["locator"].as_str().unwrap();
    assert!(!loc.contains("a/b") && !loc.contains("private-filter"));
    assert!(
        owner.ok(&["peek", loc])["excerpts"]
            .to_string()
            .contains("Lime")
    );
    assert_eq!(owner.ok(&["search", "Moonbeam"]), json!([]));
    for broken in ["cursor", "total", "duplicate", "missing", "tool"] {
        let mut bad = pages();
        match broken {
            "cursor" => bad[LIST][1]["value"]["next"] = json!("second"),
            "total" => bad[LIST][1]["value"]["count"] = json!(1),
            "duplicate" => bad[LIST][1]["value"]["data"]["entries"][0]["key"] = json!("a/b"),
            "missing" => bad[LIST][1]["value"]["data"] = json!({}),
            _ => bad[META]["value"]["items"][0]["readOnly"] = json!(false),
        }
        owner.serve(bad);
        assert!(!owner.run(&["sync"]).status.success(), "{broken}");
    }
    owner.serve(json!({}));
    assert_eq!(owner.ok(&["search", "Fjord"]).as_array().unwrap().len(), 1);
}

#[test]
fn failed_second_page_keeps_previous_matches_and_does_not_block_later_sources() {
    let owner = Owner::new();
    owner.mapping(notes());
    owner.serve(pages());
    owner.ok(ADD_MAP);
    owner.ok(&["sync"]);
    let folder = owner.0.path().join("later");
    fs::create_dir(&folder).unwrap();
    owner.ok(&["source", "add", folder.to_str().unwrap(), "--name", "later"]);
    fs::write(folder.join("azalea.txt"), "Azalea").unwrap();

    let mut failed = pages();
    failed[LIST][0]["value"]["data"]["entries"][0]["title"] = json!("PartialChange");
    failed[LIST][1]["error"] = json!({"message":"private-failure"});
    owner.serve(failed);
    let out = owner.run(&["sync"]);
    assert!(!out.status.success());
    assert!(!String::from_utf8_lossy(&out.stderr).contains("private-failure"));
    let reports: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(reports[0]["source_name"], "later");
    assert_eq!(reports[0]["indexed"], 1);
    for term in ["Orchid", "Harbor", "Azalea"] {
        assert_eq!(
            owner.ok(&["search", term]).as_array().unwrap().len(),
            1,
            "{term}"
        );
    }
    assert_eq!(owner.ok(&["search", "PartialChange"]), json!([]));
}

#[test]
fn mapped_queries_require_confirmed_metadata_before_calling_any_app_tool() {
    let owner = Owner::new();
    owner.mapping(notes());
    for (key, value) in [
        ("kindConfirmed", json!(false)),
        ("readOnly", json!(false)),
        ("annotations", json!({"destructiveHint":true})),
        ("app", json!("app_other")),
        ("deployment", json!("dpl_other")),
    ] {
        let mut bad = pages();
        bad[META]["value"]["items"][0][key] = value;
        owner.serve(bad);
        assert!(!owner.run(ADD_MAP).status.success());
    }
    owner.serve(pages());
    owner.ok(ADD_MAP);
    let mut changed = notes();
    changed["input"]["project"] = json!("other");
    owner.mapping(changed);
    assert!(!owner.run(&["sync"]).status.success());
    owner.mapping(notes());
    fs::write(owner.0.path().join("switched"), "").unwrap();
    assert!(!owner.run(&["sync"]).status.success());
    fs::remove_file(owner.0.path().join("switched")).unwrap();
    // Redeploying the same app installation (unchanged app.id, new deployment ID) must fail Sync.
    let mut redeployed_pages = pages();
    redeployed_pages[META]["value"]["items"][0]["deployment"] = json!("dpl_new");
    owner.serve(redeployed_pages);
    fs::write(owner.0.path().join("redeployed"), "").unwrap();
    assert!(!owner.run(&["sync"]).status.success());
    fs::remove_file(owner.0.path().join("redeployed")).unwrap();
    assert!(
        fs::read_to_string(owner.0.path().join("calls"))
            .unwrap()
            .lines()
            .all(|s| s == META)
    );
}

#[test]
fn mapped_details_validate_both_tools_and_identity_and_keep_windowed_results() {
    let owner = Owner::new();
    let get = r#"tools["field-notes"].get"#;
    owner.mapping(
        json!({"app":"field-notes","tool":"notes.list","id":"/id","fields":["/title"],
        "detail":{"tool":"get","param":"key","id":"/key","fields":["/body"]}}),
    );
    let mut replies = pages();
    replies[LIST] = json!({"input":{},"value":[{"id":42,"title":"Stillwater"}]});
    replies[get] = json!({"input":{"key":42},"value":{"key":42,"body":"Sapphire"}});
    owner.serve(replies.clone());
    assert!(!owner.run(ADD_MAP).status.success());
    replies[META]["value"]["next"] = json!("more");
    replies[META] = json!([replies[META],{"input":{"query":{"app":"app_test","cursor":"more"}},
        "value":{"items":[{"name":"get","app":"app_test","deployment":"dpl_test","readOnly":true,"kindConfirmed":true}]}}]);
    owner.serve(replies.clone());
    owner.ok(ADD_MAP);
    assert_eq!(owner.ok(&["sync"])[0]["indexed"], 1);
    replies[get]["value"]["key"] = json!(43);
    owner.serve(replies.clone());
    assert!(!owner.run(&["sync"]).status.success());
    replies[LIST]["value"] = json!([]);
    owner.serve(replies);
    let scan = owner.ok(&["sync"]);
    assert_eq!(scan[0]["marked_stale"], 0);
    assert_eq!(scan[0]["errors"], json!([]));
    assert_eq!(scan[0]["warnings"][0]["retained_items"], 1);
    assert!(
        scan[0]["warnings"][0]["message"]
            .as_str()
            .unwrap()
            .contains("single page")
    );
    assert_eq!(
        owner.ok(&["search", "Sapphire"]).as_array().unwrap().len(),
        1
    );
}

#[test]
fn missing_from_cursor_scan_warns_once_and_preserves_all_unverified_items() {
    let owner = Owner::new();
    let mut mapping = notes();
    mapping.as_object_mut().unwrap().remove("total");
    owner.mapping(mapping);
    owner.serve(pages());
    owner.ok(ADD_MAP);
    assert_eq!(owner.ok(&["sync"])[0]["indexed"], 2);
    let mut empty = pages();
    empty[LIST] =
        json!({"input":{"project":"private-filter"},"value":{"data":{"entries":[]},"next":null}});
    owner.serve(empty);
    for args in [vec!["sync"], vec!["watch", "--poll", "--max-runs", "1"]] {
        let out = owner.command().args(args).output().unwrap();
        assert!(out.status.success());
        assert!(String::from_utf8_lossy(&out.stdout).contains("errors=0"));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(stderr.matches("warning").count(), 1, "{stderr}");
        assert!(
            stderr.contains("2") && stderr.contains("end of pagination"),
            "{stderr}"
        );
    }
    let report = owner.ok(&["sync"]);
    assert_eq!(report[0]["warnings"][0]["retained_items"], 2);
    assert_eq!(report[0]["marked_stale"], 0);
    assert_eq!(owner.ok(&["search", "Orchid"]).as_array().unwrap().len(), 1);
    assert_eq!(owner.ok(&["search", "Harbor"]).as_array().unwrap().len(), 1);
}

#[test]
fn mapped_table_projects_columns_pages_and_rejects_unverified_removals() {
    let owner = Owner::new();
    let db = "tools.executor.appRecords.database";
    let schema = json!({"input":{"path":{"app":"app_test"},"body":{"sql":"SELECT m.name, p.name FROM sqlite_schema AS m JOIN pragma_table_info(m.name) AS p WHERE m.type = 'table' AND m.name NOT GLOB 'sqlite_*' ORDER BY m.name, p.cid LIMIT 500 OFFSET ?","params":[0]}},
        "value":{"columns":["name","name"],"rows":[["notes","id"],["notes","title"],["notes","hidden"]],"truncated":false}});
    let page = |offset: usize, rows: Value, truncated: bool| {
        json!({"input":{"path":{"app":"app_test"},"body":{"sql":r#"SELECT t."id", t."title", count(*) OVER () FROM "notes" AS t ORDER BY 1 LIMIT 500 OFFSET ?"#,"params":[offset]}},
        "value":{"columns":["id","title","count(*) OVER ()"],"rows":rows,"truncated":truncated}})
    };
    let mapping = json!({"app":"field-notes","table":"notes","id":"id","fields":["title"]});
    owner.serve(json!({(db):schema}));
    assert_eq!(
        owner.ok(&["executor", "discover", "field-notes", "--tables"])["notes"],
        json!(["id", "title", "hidden"])
    );
    let mut invalid = mapping.clone();
    invalid["fields"] = json!(["nonexistent"]);
    owner.mapping(invalid);
    assert!(!owner.run(ADD_MAP).status.success());
    owner.mapping(mapping);
    owner.ok(ADD_MAP);
    let initial = page(0, json!([[1, "Parchment", 2]]), true);
    owner.serve(json!({(db):[schema,initial,page(1,json!([[2,"Tangelo",2]]),false)]}));
    assert_eq!(owner.ok(&["sync"])[0]["indexed"], 2);
    owner.serve(json!({(db):[schema,initial,page(1,json!([]),true)]}));
    assert!(!owner.run(&["sync"]).status.success());
    assert_eq!(
        owner.ok(&["search", "Tangelo"]).as_array().unwrap().len(),
        1
    );
    owner.serve(json!({(db):[schema,page(0,json!([]),false)]}));
    assert_eq!(owner.ok(&["sync"])[0]["marked_stale"], 2);
}

#[test]
fn table_scope_uses_bound_parameters_without_indexing_the_filter() {
    let owner = Owner::new();
    let db = "tools.executor.appRecords.database";
    let schema = json!({"input":{"path":{"app":"app_test"},"body":{"sql":"SELECT m.name, p.name FROM sqlite_schema AS m JOIN pragma_table_info(m.name) AS p WHERE m.type = 'table' AND m.name NOT GLOB 'sqlite_*' ORDER BY m.name, p.cid LIMIT 500 OFFSET ?","params":[0]}},
        "value":{"columns":["name","name"],"rows":[["notes","id"],["notes","title"],["notes","owner"]],"truncated":false}});
    let scope = "private-owner's account";
    let query = json!({"input":{"path":{"app":"app_test"},"body":{"sql":r#"SELECT t."id", t."title", count(*) OVER () FROM "notes" AS t WHERE t."owner" IS ? ORDER BY 1 LIMIT 500 OFFSET ?"#,"params":[scope,0]}},
        "value":{"columns":["id","title","count(*) OVER ()"],"rows":[[2,"Peridot",1]],"truncated":false}});
    owner.mapping(json!({"app":"field-notes","table":"notes","id":"id","fields":["title"],"filter":{"owner":scope}}));
    owner.serve(json!({(db):[schema,query]}));
    assert!(!owner.ok(ADD_MAP).to_string().contains(scope));
    assert_eq!(owner.ok(&["sync"])[0]["indexed"], 1);
    assert_eq!(
        owner.ok(&["search", "Peridot"]).as_array().unwrap().len(),
        1
    );
    assert_eq!(owner.ok(&["search", "private"]), json!([]));
}

const DATABASE: &str = "tools.executor.appRecords.database";

fn setup_tables() -> Value {
    let schema = json!({"input":{"path":{"app":"app_test"},"body":{"sql":"SELECT m.name, p.name FROM sqlite_schema AS m JOIN pragma_table_info(m.name) AS p WHERE m.type = 'table' AND m.name NOT GLOB 'sqlite_*' ORDER BY m.name, p.cid LIMIT 500 OFFSET ?","params":[0]}},
        "value":{"columns":["name","name"],"rows":[["notes","id"],["notes","user_id"],["notes","api_token"],["notes","body"],["notes","title"],["apps_runs","id"],["apps_runs","title"],["notes_fts","id"],["notes_fts","title"],["labels","title"]],"truncated":false}});
    let page = json!({"input":{"path":{"app":"app_test"},"body":{"sql":r#"SELECT t."id", t."title", t."body", count(*) OVER () FROM "notes" AS t WHERE t."user_id" IS ? ORDER BY 1 LIMIT 500 OFFSET ?"#,"params":["mine",0]}},
        "value":{"columns":["id","title","body","count(*) OVER ()"],"rows":[[1,"Alpine","Chanterelle",1]],"truncated":false}});
    json!({(DATABASE):[schema,page]})
}

#[test]
fn automatic_table_preview_needs_approval_and_indexes_only_the_selected_scope() {
    let owner = Owner::new();
    owner.serve(setup_tables());
    let args = [
        "executor",
        "setup",
        "field-notes",
        "--tables",
        "--filter",
        "user_id=mine",
    ];
    let preview = owner.ok(&args);
    let plans = preview["choices"].as_array().unwrap();
    assert_eq!(plans.len(), 1, "{preview}");
    let plan = &plans[0];
    assert_eq!(
        plan["mapping"],
        json!({"app":"field-notes","table":"notes","id":"id","fields":["title","body"],"filter":{"user_id":"mine"}})
    );
    let file = owner
        .0
        .path()
        .join(".config/everyindex/executor/field-notes.json");
    let catalog = owner
        .0
        .path()
        .join(".local/share/everyindex/catalog.sqlite");
    assert!(!file.exists() && !catalog.exists());
    assert_eq!(
        fs::read_to_string(owner.0.path().join("calls"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    let mut accept = args.to_vec();
    accept.extend(["--approve", plan["approval"].as_str().unwrap()]);
    let mut changed = accept.clone();
    changed[5] = "user_id=other";
    assert!(!owner.run(&changed).status.success());
    assert!(!file.exists() && !catalog.exists());
    assert_eq!(owner.ok(&accept)[0]["indexed"], 1);
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(owner.ok(&["sync"])[0]["skipped"], 1);
    owner.serve(json!({}));
    assert_eq!(
        owner
            .ok(&["search", "Chanterelle"])
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

fn typed_notes() -> Value {
    let mut replies = pages();
    let tool = &mut replies[META]["value"]["items"][0];
    tool["inputSchema"] = json!({"type":"object","properties":{"project":{"type":"string"},"after":{"type":"string"}},"required":["project"]});
    tool["outputSchema"] = json!({
        "type":"object","properties":{
            "data":{"type":"object","properties":{"entries":{"type":"array","items":{"$ref":"#/$defs/Note"}}}},
            "count":{"type":"integer"},"next":{"type":["string","null"]}
        },"$defs":{"Note":{"type":"object","properties":{"key":{"type":"string"},"title":{"type":"string"},"author":{"type":"object","properties":{"name":{"type":"string"}}},"secret":{"type":"string"}}}}
    });
    replies
}

#[test]
fn automatic_query_derives_pagination_and_checks_the_reviewed_installation() {
    let owner = Owner::new();
    owner.serve(typed_notes());
    let missing = owner.run(&["executor", "setup", "field-notes"]);
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("project"));
    let args = [
        "executor",
        "setup",
        "field-notes",
        "--input",
        "project=private-filter",
    ];
    let preview = owner.ok(&args);
    assert_eq!(preview["choices"].as_array().unwrap().len(), 1);
    let plan = &preview["choices"][0];
    let mut expected = notes();
    expected.as_object_mut().unwrap().remove("total");
    expected["scalar_only"] = json!(true);
    assert_eq!(plan["mapping"], expected);
    let mut approve = args.to_vec();
    approve.extend(["--approve", plan["approval"].as_str().unwrap()]);
    let mut changed = typed_notes();
    changed[META]["value"]["items"][0]["outputSchema"]["$defs"]["Note"]["properties"]["body"] =
        json!({"type":"string"});
    owner.serve(changed);
    assert!(!owner.run(&approve).status.success());
    let switched = owner.0.path().join("switched");
    fs::write(&switched, "").unwrap();
    let mut other = typed_notes();
    for t in other[META]["value"]["items"].as_array_mut().unwrap() {
        t["app"] = json!("app_new");
    }
    other[META]["input"]["query"]["app"] = json!("app_new");
    owner.serve(other);
    assert!(!owner.run(&approve).status.success());
    fs::remove_file(switched).unwrap();
    assert!(
        fs::read_to_string(owner.0.path().join("calls"))
            .unwrap()
            .lines()
            .all(|s| s == META)
    );
    owner.serve(typed_notes());
    assert_eq!(owner.ok(&approve)[0]["indexed"], 2);
    assert_eq!(owner.ok(&["search", "Fjord"]).as_array().unwrap().len(), 1);
    assert_eq!(owner.ok(&["search", "Moonbeam"]), json!([]));
}

#[test]
fn automatic_sample_uses_the_collection_id_for_same_named_files() {
    let owner = Owner::new();
    let mut sample = pages();
    sample[META]["value"]["items"][0]["name"] = json!("search");
    sample[r#"tools["google-drive"].search"#] = json!({"input":{},"value":{
        "files":[
            {"fileId":"one","name":"Fennel","ownerId":"shared"},
            {"fileId":"two","name":"Fennel","ownerId":"shared"}
        ],
        "folders":[{"ownerId":"shared","name":"Unrelated"}],
        "errors":[]
    }});
    owner.serve(sample);
    let args = [
        "executor",
        "setup",
        "google-drive",
        "--tool",
        "search",
        "--sample",
    ];
    let preview = owner.ok(&args);
    let plans = preview["choices"].as_array().unwrap();
    assert_eq!(plans.len(), 1);
    let plan = &plans[0];
    assert_eq!(plan["mapping"]["items"], "/files");
    assert_eq!(plan["mapping"]["id"], "/fileId");
    assert_eq!(plan["mapping"]["fields"], json!(["/name"]));
    let mut approve = args.to_vec();
    approve.extend(["--approve", plan["approval"].as_str().unwrap()]);
    assert_eq!(owner.ok(&approve)[0]["indexed"], 2);
    assert_eq!(owner.ok(&["sync"])[0]["skipped"], 2);
}

#[test]
fn automatic_sample_is_explicit_and_never_persists_examples_or_nested_credentials() {
    let owner = Owner::new();
    let mut sample = pages();
    sample[LIST] = json!({"input":{},"value":{"results":[
        {"id":1,"title":"Larkspur","body":"Fern","token":"Redwood","author":{"name":"Clover","private":"Lilac"}},
        {"id":2,"title":"Reeds","body":"Rye","token":"Oak","author":{"name":"Ash","private":"May"}}],
        "total":2}});
    owner.serve(sample.clone());
    let missing = owner.run(&["executor", "setup", "field-notes"]);
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("--sample"));
    assert!(
        !owner
            .run(&[
                "executor",
                "setup",
                "field-notes",
                "--tool",
                "delete",
                "--sample"
            ])
            .status
            .success()
    );
    let calls = owner.0.path().join("calls");
    assert!(
        fs::read_to_string(&calls)
            .unwrap()
            .lines()
            .all(|s| s == META)
    );
    let args = [
        "executor",
        "setup",
        "field-notes",
        "--tool",
        "notes.list",
        "--sample",
    ];
    let result = owner.ok(&args);
    let plan = &result["choices"][0];
    assert_eq!(
        plan["mapping"]["fields"],
        json!(["/title", "/body", "/author/name"])
    );
    assert_eq!(plan["mapping"]["items"], "/results");
    assert!(!result.to_string().contains("Larkspur") && !result.to_string().contains("Clover"));
    assert_eq!(
        fs::read_to_string(&calls)
            .unwrap()
            .lines()
            .filter(|s| *s == LIST)
            .count(),
        1
    );
    let mut accept = args.to_vec();
    accept.extend(["--approve", plan["approval"].as_str().unwrap()]);
    assert_eq!(owner.ok(&accept)[0]["indexed"], 2);
    let saved = fs::read_to_string(
        owner
            .0
            .path()
            .join(".config/everyindex/executor/field-notes.json"),
    )
    .unwrap();
    assert!(!saved.contains("Larkspur") && !saved.contains("Clover"));
    assert_eq!(owner.ok(&["search", "Clover"]).as_array().unwrap().len(), 1);
    assert_eq!(owner.ok(&["search", "Redwood"]), json!([]));
    // A later tool revision must never expand an approved scalar to a whole object.
    sample[LIST]["value"]["results"][0]["body"] = json!({"token":"Magnolia"});
    owner.serve(sample);
    assert!(!owner.run(&["sync"]).status.success());
    assert_eq!(owner.ok(&["search", "Magnolia"]), json!([]));
    assert_eq!(owner.ok(&["search", "Fern"]).as_array().unwrap().len(), 1);
}

#[test]
fn automatic_setup_keeps_manual_files_and_does_not_treat_page_counts_as_totals() {
    let owner = Owner::new();
    let mut replies = typed_notes();
    replies[META]["value"]["items"][0]["inputSchema"]["properties"]
        .as_object_mut()
        .unwrap()
        .remove("after");
    owner.serve(replies);
    let args = [
        "executor",
        "setup",
        "field-notes",
        "--name",
        "notes",
        "--input",
        "project=private-filter",
    ];
    let preview = owner.ok(&args);
    let choice = &preview["choices"][0];
    assert!(
        choice["mapping"].get("total").is_none(),
        "a page count cannot prove a full inventory"
    );
    owner.mapping(json!({"manual":"existing"}));
    let mut approve = args.to_vec();
    approve.extend(["--approve", choice["approval"].as_str().unwrap()]);
    let out = owner.run(&approve);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--name"));
    assert_eq!(
        fs::read_to_string(
            owner
                .0
                .path()
                .join(".config/everyindex/executor/notes.json")
        )
        .unwrap(),
        r#"{"manual":"existing"}"#
    );
    assert_eq!(owner.ok(&["source", "list"]), json!([]));
}

#[test]
fn paged_documents_are_scoped_read_once_and_searchable_offline() {
    let owner = Owner::new();
    let mut replies = pages();
    let meta = &mut replies[META]["value"]["items"];
    meta[0]["name"] = json!("inventory");
    meta[0]["inputSchema"]["properties"] = json!({"pageToken":{"type":"string"}});
    meta[1] = json!({"app":"app_test","deployment":"dpl_test","name":"document","readOnly":true,"kindConfirmed":true});
    let input = json!({"account":"test@example.com"});
    let list = r#"tools["google-drive"].inventory"#;
    let read = r#"tools["google-drive"].document"#;
    replies[list] = json!([
        {"input":input,"value":{"files":[{"id":"a","name":"Alpine","document":"txt","version":"7","size":"6","modifiedTime":"2026-01-02T00:00:00Z"}],"nextPageToken":"second"}},
        {"input":{"account":"test@example.com","pageToken":"second"},"value":{"files":[{"id":"b","name":"Glacier","document":null}],"nextPageToken":null}}
    ]);
    replies[read] = json!([
        {"input":{"account":"test@example.com","id":"a","version":"7","offset":0},"value":{"id":"a","version":"7","offset":0,"total":6,"data":"b3Jj"}},
        {"input":{"account":"test@example.com","id":"a","version":"7","offset":3},"value":{"id":"a","version":"7","offset":3,"total":6,"data":"aGlk"}}
    ]);
    let args = [
        "executor",
        "setup",
        "google-drive",
        "--tool",
        "inventory",
        "--document-tool",
        "document",
        "--input",
        "account=test@example.com",
        "--sample",
    ];
    let mut rejected = replies.clone();
    rejected[META]["value"]["items"][1]["readOnly"] = json!(false);
    owner.serve(rejected);
    assert!(!owner.run(&args).status.success());
    assert!(
        !fs::read_to_string(owner.0.path().join("calls"))
            .unwrap()
            .contains(list)
    );
    owner.serve(replies.clone());
    let preview = owner.ok(&args);
    let plan = &preview["choices"][0];
    assert_eq!(plan["mapping"]["document_tool"], "document");
    let mut approve = args.to_vec();
    approve.extend(["--approve", plan["approval"].as_str().unwrap()]);
    assert_eq!(owner.ok(&approve)[0]["indexed"], 2);
    assert_eq!(owner.ok(&["search", "orchid"]).as_array().unwrap().len(), 1);
    assert_eq!(
        owner.ok(&["search", "Glacier"]).as_array().unwrap().len(),
        1
    );
    let mut changed = replies.clone();
    changed[list][0]["value"]["files"][0]["modifiedTime"] = json!("2026-01-03T00:00:00Z");
    changed[read][1]["value"]["version"] = json!("8");
    owner.serve(changed);
    assert_eq!(
        owner.ok(&["sync"])[0]["errors"].as_array().unwrap().len(),
        1
    );
    assert_eq!(owner.ok(&["search", "orchid"]).as_array().unwrap().len(), 1);

    replies[read] = json!([]);
    owner.serve(replies.clone());
    assert_eq!(owner.ok(&["sync"])[0]["skipped"], 2);
    replies[list][0]["value"]["files"][0]["name"] = json!("Dahlia");
    owner.serve(replies.clone());
    assert_eq!(owner.ok(&["sync"])[0]["updated"], 1);
    assert_eq!(owner.ok(&["search", "Dahlia"]).as_array().unwrap().len(), 1);
    assert_eq!(owner.ok(&["search", "Alpine"]), json!([]));
    replies[list][1]["value"]["incompleteSearch"] = json!(true);
    owner.serve(replies);
    assert!(!owner.run(&["sync"]).status.success());
    assert_eq!(owner.ok(&["search", "orchid"]).as_array().unwrap().len(), 1);
}

#[test]
fn automatic_sample_indexes_email_subject_snippet_sender_and_recipient() {
    let owner = Owner::new();
    let mut sample = pages();
    sample[META]["value"]["items"][0]["name"] = json!("search");
    sample[META]["value"]["items"][0]["inputSchema"] = json!({
        "type":"object",
        "properties":{"query":{"type":"string"},"account":{"type":"string"}},
        "required":["query"]
    });
    sample[r#"tools.gmail.search"#] = json!({"input":{"query":"in:inbox"},"value":{
        "threads":[{
            "account":"owner@example.invalid",
            "messageId":"msg_1",
            "threadId":"thr_1",
            "from":"Maren <maren@example.invalid>",
            "to":"Owner <owner@example.invalid>",
            "subject":"Q4 Harbor Plan",
            "date":"2026-01-02T12:00:00.000Z",
            "snippet":"Bringing the cedar sketches tomorrow",
            "unread":false,
            "labels":["INBOX"]
        }],
        "errors":[]
    }});
    owner.serve(sample);
    let args = [
        "executor",
        "setup",
        "gmail",
        "--tool",
        "search",
        "--input",
        "query=in:inbox",
        "--sample",
    ];
    let preview = owner.ok(&args);
    let plan = &preview["choices"][0];
    assert_eq!(plan["mapping"]["items"], "/threads");
    assert_eq!(plan["mapping"]["id"], "/threadId");
    assert_eq!(
        plan["mapping"]["fields"],
        json!(["/subject", "/snippet", "/from", "/to"])
    );
    let mut approve = args.to_vec();
    approve.extend(["--approve", plan["approval"].as_str().unwrap()]);
    assert_eq!(owner.ok(&approve)[0]["indexed"], 1);
    assert_eq!(owner.ok(&["search", "cedar"]).as_array().unwrap().len(), 1);
    assert_eq!(owner.ok(&["search", "Maren"]).as_array().unwrap().len(), 1);
}

#[test]
fn automatic_setup_surfaces_required_input_tools_alongside_sample_candidates() {
    let owner = Owner::new();
    let mut replies = pages();
    replies[META]["value"]["items"] = json!([
        {"app":"app_test","deployment":"dpl_test","name":"labels","readOnly":true,"kindConfirmed":true,"inputSchema":{"type":"object"}},
        {"app":"app_test","deployment":"dpl_test","name":"search","readOnly":true,"kindConfirmed":true,"inputSchema":{"type":"object","properties":{"query":{"type":"string"}},"required":["query"]}}
    ]);
    owner.serve(replies);
    let out = owner.run(&["executor", "setup", "gmail"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("labels"), "{stderr}");
    assert!(stderr.contains("search needs --input"), "{stderr}");
    assert!(stderr.contains("query"), "{stderr}");
}

#[test]
fn paged_gmail_inventory_auto_maps_and_searches_full_bodies_offline() {
    let owner = Owner::new();
    let mut replies = pages();
    replies[META]["value"]["items"] = json!([
        {
            "app":"app_test",
            "deployment":"dpl_test",
            "name":"inventory",
            "readOnly":true,
            "kindConfirmed":true,
            "inputSchema":{
                "type":"object",
                "properties":{
                    "account":{"type":"string"},
                    "query":{"type":"string"},
                    "pageToken":{"type":"string"},
                    "pageSize":{"type":"number"}
                },
                "required":["account"]
            }
        },
        {
            "app":"app_test",
            "deployment":"dpl_test",
            "name":"send",
            "readOnly":false,
            "kindConfirmed":true
        }
    ]);
    let list = "tools.gmail.inventory";
    let account = "owner@example.invalid";
    replies[list] = json!([
        {
            "input":{"account":account},
            "value":{
                "messages":[{
                    "id":"msg_1",
                    "threadId":"thr_1",
                    "account":account,
                    "subject":"Harbor Plan",
                    "from":"Maren <maren@example.invalid>",
                    "to":"Owner <owner@example.invalid>",
                    "cc":"",
                    "date":"2026-01-02T12:00:00.000Z",
                    "snippet":"Cedar sketches",
                    "body":"Meet by the north pier with the lantern."
                }],
                "nextPageToken":"page_2"
            }
        },
        {
            "input":{"account":account,"pageToken":"page_2"},
            "value":{
                "messages":[{
                    "id":"msg_2",
                    "threadId":"thr_2",
                    "account":account,
                    "subject":"Bakery Receipt",
                    "from":"Soren <soren@example.invalid>",
                    "to":"Owner <owner@example.invalid>",
                    "cc":"",
                    "date":"2026-01-03T09:00:00.000Z",
                    "snippet":"Cardamom buns",
                    "body":"Paid in full for Saturday morning."
                }],
                "nextPageToken":null
            }
        }
    ]);
    owner.serve(replies);
    let args = [
        "executor",
        "setup",
        "gmail",
        "--tool",
        "inventory",
        "--input",
        "account=owner@example.invalid",
        "--sample",
    ];
    let preview = owner.ok(&args);
    let plan = &preview["choices"][0];
    assert_eq!(plan["mapping"]["items"], "/messages");
    assert_eq!(plan["mapping"]["id"], "/id");
    assert_eq!(
        plan["mapping"]["fields"],
        json!(["/subject", "/snippet", "/body", "/from", "/to"])
    );
    assert_eq!(
        plan["mapping"]["cursor"],
        json!({"next":"/nextPageToken","param":"pageToken"})
    );
    let mut approve = args.to_vec();
    approve.extend(["--approve", plan["approval"].as_str().unwrap()]);
    assert_eq!(owner.ok(&approve)[0]["indexed"], 2);
    assert_eq!(owner.ok(&["sync"])[0]["skipped"], 2);
    // Offline search works with Executor disabled and finds body text from both pages.
    owner.serve(json!({}));
    assert_eq!(
        owner.ok(&["search", "lantern"]).as_array().unwrap().len(),
        1
    );
    assert_eq!(
        owner.ok(&["search", "Cardamom"]).as_array().unwrap().len(),
        1
    );
    assert_eq!(owner.ok(&["search", "Soren"]).as_array().unwrap().len(), 1);
}

#[test]
fn deferred_detail_skips_unchanged_items_and_fetches_only_new_ones() {
    let owner = Owner::new();
    let account = "owner@example.invalid";
    let list = "tools.gmail.messages_list";
    let get = "tools.gmail.message";
    owner.mapping(json!({
        "app": "gmail",
        "tool": "messages_list",
        "input": {"account": account},
        "items": "/messages",
        "id": "/id",
        "fields": [],
        "cursor": {"next": "/nextPageToken", "param": "pageToken"},
        "detail": {
            "tool": "message",
            "input": {"account": account},
            "param": "id",
            "id": "/id",
            "fields": ["/subject", "/snippet", "/body", "/from", "/to"],
            "defer": true
        }
    }));
    let meta = json!({
        "input": {"query": {"app": "app_test"}},
        "value": {
            "items": [
                {"app":"app_test","deployment":"dpl_test","name":"messages_list","readOnly":true,"kindConfirmed":true},
                {"app":"app_test","deployment":"dpl_test","name":"message","readOnly":true,"kindConfirmed":true}
            ],
            "next": null
        }
    });
    let page1 = json!({"input":{"account":account},"value":{"messages":[{"id":"m1"}],"nextPageToken":"p2"}});
    let page2 = json!({"input":{"account":account,"pageToken":"p2"},"value":{"messages":[{"id":"m2"}],"nextPageToken":null}});
    let m1 = json!({"input":{"account":account,"id":"m1"},"value":{"id":"m1","subject":"Harbor Plan","snippet":"Cedar","body":"North pier lantern","from":"Maren","to":"Owner"}});
    let m2 = json!({"input":{"account":account,"id":"m2"},"value":{"id":"m2","subject":"Bakery Receipt","snippet":"Cardamom","body":"Paid Saturday","from":"Soren","to":"Owner"}});
    owner.serve(json!({
        (META): meta,
        (list): [page1, page2],
        (get): [m1, m2]
    }));
    owner.ok(ADD_MAP);
    assert_eq!(owner.ok(&["sync"])[0]["indexed"], 2);
    let hit1 = owner.ok(&["search", "lantern"]);
    assert_eq!(hit1.as_array().unwrap().len(), 1);
    assert!(
        hit1[0]["relative_path"]
            .as_str()
            .unwrap()
            .contains("Harbor Plan"),
        "{hit1}"
    );

    // Repeat sync with zero detail responses: must skip both without calling detail!
    owner.serve(json!({
        (META): meta,
        (list): [page1, page2],
        (get): []
    }));
    let rep2 = owner.ok(&["sync"]);
    assert_eq!(rep2[0]["indexed"], 0);
    assert_eq!(rep2[0]["updated"], 0);
    assert_eq!(rep2[0]["skipped"], 2);
    assert_eq!(owner.ok(&["search", "Harbor"]).as_array().unwrap().len(), 1);

    // Third sync with 1 new message: must fetch ONLY m3!
    let page2_new = json!({"input":{"account":account,"pageToken":"p2"},"value":{"messages":[{"id":"m2"},{"id":"m3"}],"nextPageToken":null}});
    let m3 = json!({"input":{"account":account,"id":"m3"},"value":{"id":"m3","subject":"Sailing Log","snippet":"Spinnaker","body":"Steady breeze off the cape","from":"Linnea","to":"Owner"}});
    owner.serve(json!({
        (META): meta,
        (list): [page1, page2_new],
        (get): [m3]
    }));
    let rep3 = owner.ok(&["sync"]);
    assert_eq!(rep3[0]["indexed"], 1);
    assert_eq!(rep3[0]["skipped"], 2);

    // Offline search finds all 3 emails with Executor disabled.
    owner.serve(json!({}));
    assert_eq!(
        owner.ok(&["search", "lantern"]).as_array().unwrap().len(),
        1
    );
    assert_eq!(
        owner.ok(&["search", "Cardamom"]).as_array().unwrap().len(),
        1
    );
    assert_eq!(
        owner.ok(&["search", "Spinnaker"]).as_array().unwrap().len(),
        1
    );
    // Peek returns the Executor app + raw external ID so an agent can act on the item.
    let loc = owner.ok(&["search", "lantern"])[0]["locator"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(!loc.contains("m1"));
    let peek = owner.ok(&["peek", &loc]);
    assert_eq!(
        peek["executor_ref"],
        json!({"app": "gmail", "id": "m1"}),
        "{peek}"
    );
}

#[test]
fn duplicate_string_and_numeric_ids_are_rejected() {
    let owner = Owner::new();
    owner.mapping(notes());
    let mut dup = pages();
    dup[LIST][0]["value"]["data"]["entries"][0]["key"] = json!("2");
    owner.serve(dup);
    owner.ok(ADD_MAP);
    assert!(!owner.run(&["sync"]).status.success());
}
