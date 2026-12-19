//! Synthetic data only. The real EventKit smoke test reads authorization status only.
mod common;
use everyindex::{
    catalog::{Catalog, PeekRequest, SearchQuery},
    connector::{
        ConnectorError, SourceKind,
        calendar::LiveCalendar,
        reminders::{Authorization, LIVE_ROOT, LiveReminders},
    },
    interpreter::InterpreterSuite,
};
use std::sync::{Arc, Mutex};

use serde_json::Value;
use std::{fs, path::Path};

fn cli(home: &Path, args: &[&str]) -> std::process::Output {
    common::eidx_bin()
        .env("HOME", home)
        .arg("--catalog")
        .arg(home.join("catalog.sqlite"))
        .arg("--json")
        .args(args)
        .output()
        .unwrap()
}

fn run(home: &Path, args: &[&str]) -> Value {
    let output = cli(home, args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn registration_is_explicit_and_independent_of_calendar() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    for args in [
        &["source", "add", "--kind", "reminders"][..],
        &["source", "add", "--kind", "apple-reminders"],
        &[
            "source",
            "add",
            "--kind",
            "apple_reminders",
            "macos-reminders://default",
        ],
    ] {
        let output = cli(home, args);
        let message = String::from_utf8_lossy(&output.stderr);
        if cfg!(target_os = "macos") {
            assert!(output.status.success(), "{message}");
            let source: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(source["kind"], "reminders");
            assert_eq!(source["root_locator"], "macos-reminders://default");
            assert!(source["last_synced_at_ms"].is_null());
            assert!(message.contains("Tailnet") && message.contains("searchable"));
        } else {
            assert!(
                !output.status.success()
                    && message.contains("macOS")
                    && message.contains(".ics file or directory"),
                "{message}"
            );
        }
    }
    let path = home.join("export.ICS");
    fs::write(&path, "").unwrap();
    let root = path.to_str().unwrap();
    for kind in ["reminders", "apple-reminders", "apple_reminders", "vtodo"] {
        let source = run(home, &["source", "add", "--kind", kind, root]);
        assert_eq!(source["kind"], "reminders");
        assert_eq!(
            source["root_locator"],
            path.canonicalize().unwrap().to_str().unwrap()
        );
    }
    assert!(
        !cli(home, &["source", "add", "--kind", "calendar", root])
            .status
            .success()
    );
    for bad in [" ", home.join("catalog.sqlite").to_str().unwrap()] {
        assert!(
            !cli(home, &["source", "add", "--kind", "reminders", bad])
                .status
                .success()
        );
    }
    assert!(
        run(home, &["source", "list"])
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["kind"] == "reminders")
    );
}

#[test]
fn mixed_exports_project_only_valid_tasks_with_opaque_stable_locators() {
    use everyindex::connector::{CalendarConnector, Connector, RemindersConnector};
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("mixed.ICS");
    let data = concat!(
        "BEGIN:VCALENDAR\r\nX-WR-CALNAME:Équipe\r\n",
        "BEGIN:VEVENT\nUID:private\nSUMMARY:Secret event\nDTSTART:20250602T080000Z\nEND:VEVENT\n",
        "BEGIN:VTODO\r\nUID:private\r\nSUMMARY:Pay ta\r\n xes\\, José\r\n",
        "DUE;TZID=America/New_York:20250702T103000\nCOMPLETED:20250703T090000Z\n",
        "CATEGORIES:Finance\nPRIORITY:4\nDESCRIPTION:First\\;second\\nThird\\\\part\nURL:https://example.test/taxes\n",
        "BEGIN:VALARM\nDESCRIPTION:Secret alarm\nSTATUS:CANCELLED\nEND:VALARM\nEND:VTODO\n",
        "BEGIN:VTODO\nUID:day\nSUMMARY:Dentist\nDUE;VALUE=DATE:20250701\nPRIORITY:5\nEND:VTODO\n",
        "BEGIN:VTODO\nUID:skip\nSTATUS:cancelled\nEND:VTODO\n",
        "BEGIN:VTODO\nUID:bad\nDUE:20250231T090000Z\nEND:VTODO\n",
        "BEGIN:VTODO\nUID:bad2\nCOMPLETED:invalid\nEND:VTODO\n",
        "BEGIN:VTODO\nUID:broken\nBEGIN:VALARM\nSUMMARY:secret\nEND:VTODO\n",
        "BEGIN:VTODO\nUID:bad3\nPRIORITY:10\nEND:VTODO\n",
        "BEGIN:VTODO\nSUMMARY:Missing UID\nEND:VTODO\nEND:VCALENDAR\n",
        "BEGIN:VCALENDAR\nBEGIN:VTODO\nUID:done\nCATEGORIES:Garden\\, home\n",
        "COMPLETED:20250701T013000Z\nSTATUS:COMPLETED\nPRIORITY:6\nEND:VTODO\n",
        "BEGIN:VTODO\nUID:undated\nSUMMARY:Someday\nSTATUS:COMPLETED\nEND:VTODO\n",
        "BEGIN:VTODO\nUID:partial\nSUMMARY:Secret unfinished\n"
    );
    fs::write(&path, data).unwrap();
    fs::write(
        temp.path().join("skip.txt"),
        data.replace("private", "alternate"),
    )
    .unwrap();
    fs::write(
        temp.path().join("duplicate.ics"),
        "BEGIN:VTODO\nUID:day\nSUMMARY:Dentist\nDUE;VALUE=DATE:20250701\nPRIORITY:5\nEND:VTODO",
    )
    .unwrap();
    let events = CalendarConnector::new(&path);
    let event = events.scan().unwrap();
    assert_eq!(event.len(), 1);
    let event_text =
        fs::read_to_string(events.materialize(&event[0].locator).unwrap().path()).unwrap();
    assert!(event_text.contains("Secret event") && !event_text.contains("taxes"));
    let tasks = RemindersConnector::new(temp.path());
    let rows = tasks.scan().unwrap();
    assert_eq!(rows.len(), 4);
    assert!(tasks.participants().unwrap().is_empty());
    let facts = tasks.media_hints().unwrap();
    let mut stable = String::new();
    for item in rows {
        let key = &item.locator;
        assert!(key.starts_with("reminders://") && !key.contains("private"));
        let text = fs::read_to_string(tasks.materialize(key).unwrap().path()).unwrap();
        assert!(!text.contains("Secret") && !text.contains("private"));
        let date = if text.contains("taxes") {
            stable = key.clone();
            for expected in [
                "Pay taxes, José",
                "Équipe",
                "Finance",
                "First;second\nThird\\part",
                "https://example.test/taxes",
                "Priority: high",
                "Status: completed",
                "Due: 2025-07-02T14:30:00Z",
                "Completed: 2025-07-03T09:00:00Z",
            ] {
                assert!(text.contains(expected), "{text}");
            }
            "2025-07-02T14:30:00Z"
        } else if text.contains("Dentist") {
            assert!(text.contains("Priority: medium") && text.contains("Status: open"));
            "2025-07-01T00:00:00Z"
        } else if text.contains("Someday") {
            assert!(text.contains("Status: completed") && !text.contains("Priority:"));
            assert_eq!(facts[key].captured_at_ns, None);
            continue;
        } else {
            assert!(
                text.contains("Garden, home")
                    && text.contains("Priority: low")
                    && !text.contains("Équipe")
            );
            "2025-07-01T01:30:00Z"
        };
        assert_eq!(
            facts[key].captured_at_ns,
            everyindex::interpreter::parse_iso8601_to_unix_ns(date)
        );
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    fs::write(path, data.replace("103000", "113000")).unwrap();
    assert!(tasks.scan().unwrap().iter().any(|i| i.locator == stable));
}

struct Synthetic {
    access: Mutex<Authorization>,
    snapshot: Mutex<Option<String>>,
}

impl LiveReminders for Synthetic {
    fn authorization(&self) -> Authorization {
        *self.access.lock().unwrap()
    }
    fn fetch_json(&self) -> Result<Vec<u8>, ConnectorError> {
        assert_eq!(
            LiveReminders::authorization(self),
            Authorization::FullAccess
        );
        self.snapshot
            .lock()
            .unwrap()
            .as_ref()
            .map(|s| s.as_bytes().to_vec())
            .ok_or_else(|| ConnectorError::Database("synthetic timeout".into()))
    }
}

impl LiveCalendar for Synthetic {
    fn authorization(&self) -> everyindex::connector::calendar::Authorization {
        panic!("Calendar was probed")
    }
    fn fetch_json(&self, _: i64, _: i64) -> Result<Vec<u8>, ConnectorError> {
        panic!("Calendar was read")
    }
}

#[test]
fn only_complete_authorized_live_snapshots_reconcile() {
    use Authorization::*;
    let snapshot = r#"[{"identifier":"private-id","list":"Work","title":"Renew","completed":false,"due_secs":1710000000,"completion_secs":null,"priority":1,"notes":"Glacier","url":"https://example.test/"}]"#;
    let fake = Arc::new(Synthetic {
        access: Mutex::new(FullAccess),
        snapshot: Mutex::new(Some(snapshot.into())),
    });
    let mut catalog = Catalog::open(":memory:")
        .unwrap()
        .with_live_calendar(fake.clone())
        .with_live_reminders(fake.clone());
    catalog
        .register_source(SourceKind::Reminders, LIVE_ROOT, Some("tasks"))
        .unwrap();
    let suite = InterpreterSuite::new(Box::new(common::NoopOcr), Box::new(common::NoopPdf));
    assert_eq!(catalog.sync_source("tasks", &suite).unwrap().indexed, 1);
    let query = SearchQuery::new("Glacier").with_source_kinds([SourceKind::Reminders]);
    let hit = catalog.search(&query).unwrap().remove(0);
    assert!(hit.locator.starts_with("reminders://macos/") && !hit.locator.contains("private-id"));
    let peek = PeekRequest::new(&hit.locator);
    let original = catalog.peek(&peek).unwrap();
    assert_eq!(
        original.media.as_ref().unwrap().captured_at_ns,
        Some(1710000000000000000)
    );
    assert_eq!(catalog.sync_source("tasks", &suite).unwrap().skipped, 1);
    for status in [WriteOnly, Denied, NotDetermined, Restricted, Unknown] {
        *fake.access.lock().unwrap() = status;
        let err = catalog
            .sync_source("tasks", &suite)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(status.as_str())
                && err.contains("System Settings -> Privacy & Security -> Reminders"),
            "{err}"
        );
        assert_eq!(catalog.search(&query).unwrap().len(), 1);
    }
    *fake.access.lock().unwrap() = FullAccess;
    for bad in [
        None,
        Some("null".into()),
        Some("garbage".into()),
        Some(snapshot.replace("private-id", "")),
        Some(snapshot.replace("1710000000", "9223372036854775807")),
        Some(snapshot.replace("priority\":1", "priority\":10")),
    ] {
        *fake.snapshot.lock().unwrap() = bad;
        assert!(catalog.sync_source("tasks", &suite).is_err());
        assert_eq!(catalog.peek(&peek).unwrap(), original);
        assert_eq!(catalog.search(&query).unwrap().len(), 1);
    }
    *fake.snapshot.lock().unwrap() = Some(
        snapshot
            .replace("Glacier", "Summit")
            .replace("false", "true")
            .replace("1710000000", "null")
            .replace("completion_secs\":null", "completion_secs\":1710000001"),
    );
    assert_eq!(catalog.sync_source("tasks", &suite).unwrap().updated, 1);
    assert!(catalog.search(&query).unwrap().is_empty());
    assert_eq!(
        catalog.search(&SearchQuery::new("Summit")).unwrap()[0].locator,
        hit.locator
    );
    assert_eq!(
        catalog.peek(&peek).unwrap().media.unwrap().captured_at_ns,
        Some(1710000001000000000)
    );
    *fake.snapshot.lock().unwrap() = Some("[]".into());
    assert_eq!(
        catalog.sync_source("tasks", &suite).unwrap().marked_stale,
        1
    );
    let stale = catalog.peek(&peek).unwrap();
    assert!(stale.excerpts.is_empty() && stale.media.is_none());
    assert!(
        catalog
            .search(&SearchQuery::new("Summit"))
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        catalog.stats().unwrap().schema_version,
        everyindex::catalog::CURRENT_SCHEMA_VERSION
    );
}

#[cfg(target_os = "macos")]
#[test]
fn eventkit_reminders_status_only_smoke() {
    assert_ne!(
        everyindex::connector::reminders::apple_reminders_status(),
        Authorization::Unknown
    );
}

#[cfg(target_os = "macos")]
#[test]
fn synthetic_eventkit_fetch_never_uses_calendar_or_prompts() {
    use std::process::Command;
    let temp = tempfile::tempdir().unwrap();
    let exe = temp.path().join("bridge");
    assert!(
        Command::new("xcrun")
            .args([
                "clang",
                "-fobjc-arc",
                "-Wall",
                "-Werror",
                "-framework",
                "Foundation",
                "-framework",
                "EventKit",
                "tests/reminders_eventkit.m",
                "-o"
            ])
            .arg(&exe)
            .status()
            .unwrap()
            .success()
    );
    assert!(Command::new(exe).status().unwrap().success());
}

#[test]
fn reminders_scope_topics_and_list_by_due_then_completion_fallback() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let yesterday = time::OffsetDateTime::now_utc()
        .date()
        .previous_day()
        .unwrap();
    let export = home.join("tasks.ics");
    let tasks = format!(
        concat!(
            "BEGIN:VCALENDAR\nBEGIN:VTODO\nUID:one\nSUMMARY:Pay taxes\nDUE;VALUE=DATE:{}\nEND:VTODO\n",
            "BEGIN:VTODO\nUID:two\nSUMMARY:Dentist\nCOMPLETED:20200102T130000Z\nEND:VTODO\nEND:VCALENDAR\n"
        ),
        yesterday.to_string().replace('-', "")
    );
    fs::write(&export, tasks).unwrap();
    let docs = home.join("docs");
    fs::create_dir(&docs).unwrap();
    fs::write(
        docs.join("guide.txt"),
        "taxes dentist reminder email gentle reminder how to set a reminder reminders",
    )
    .unwrap();
    for (kind, path) in [("vtodo", export), ("local", docs)] {
        run(
            home,
            &["source", "add", "--kind", kind, path.to_str().unwrap()],
        );
    }
    run(home, &["sync"]);
    let search = |args: &[&str]| {
        run(home, &[&["search"][..], args].concat())
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["locator"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let all = search(&["recent reminders"]);
    assert_eq!(all.len(), 2);
    assert!(all.iter().all(|l| l.starts_with("reminders://")));
    assert_eq!(search(&["latest reminders"]), all);
    assert_eq!(search(&["in my reminders about taxes"]), all[..1]);
    assert_eq!(search(&["my reminders from yesterday"]), all[..1]);
    assert_eq!(search(&["reminders about dentist"]), all[1..]);
    for alias in ["reminders", "apple-reminders", "apple_reminders", "vtodo"] {
        assert_eq!(
            search(&[
                "--source-kind",
                alias,
                "--after",
                "2020-01-02",
                "--before",
                "2020-01-03"
            ]),
            all[1..]
        );
        assert_eq!(
            serde_json::from_value::<SourceKind>(Value::from(alias)).unwrap(),
            SourceKind::Reminders
        );
    }
    for text in [
        "reminder email",
        "gentle reminder",
        "how to set a reminder",
        "reminder",
        "reminders",
    ] {
        assert!(
            search(&[text]).iter().any(|l| l.ends_with("guide.txt")),
            "{text}"
        );
    }
}

#[test]
fn setup_and_doctor_agree_offline_without_creating_a_catalog() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let setup = run(home, &["setup", "--dry-run"]);
    let doctor = run(home, &["--ollama-url", "http://127.0.0.1:1", "doctor"]);
    let choices = setup["choices"].as_array().unwrap();
    let export = choices
        .iter()
        .find(|c| c["label"] == "Reminders (.ics file or directory)")
        .unwrap();
    assert_eq!(export["readiness"], "explicit");
    assert_eq!(export["selected"], false);
    let live = choices
        .iter()
        .find(|c| c["label"] == "Apple Reminders (live macOS)");
    let check = doctor["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "apple_reminders");
    if cfg!(target_os = "macos") {
        assert_eq!(live.unwrap()["readiness"], check.unwrap()["detail"]);
        assert_eq!(live.unwrap()["selected"], false);
    } else {
        assert!(live.is_none() && check.is_none());
    }
    assert!(
        !setup.to_string().contains(LIVE_ROOT)
            && !setup.to_string().contains(home.to_str().unwrap())
    );
    assert!(!home.join("catalog.sqlite").exists());
}
