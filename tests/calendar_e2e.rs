//! Synthetic calendars only. The macOS smoke test asks only for authorization status.
mod common;
use everyindex::{
    catalog::{Catalog, CatalogError, PeekRequest, SearchQuery},
    connector::{
        CalendarConnector, Connector, ConnectorError, ParticipantRole, SourceKind,
        calendar::{Authorization, LIVE_ROOT, LiveCalendar},
    },
    interpreter::InterpreterSuite,
};
use serde_json::Value;
use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
};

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
fn calendar_registration_is_explicit_and_never_scans() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    for args in [
        &["source", "add", "--kind", "calendar"][..],
        &["source", "add", "--kind", "apple-calendar"],
        &[
            "source",
            "add",
            "--kind",
            "apple_calendar",
            "macos-calendar://default",
        ],
    ] {
        let out = cli(home, args);
        let message = String::from_utf8_lossy(&out.stderr);
        if cfg!(target_os = "macos") {
            assert!(out.status.success(), "{message}");
            let source: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(source["kind"], "calendar");
            assert_eq!(source["root_locator"], "macos-calendar://default");
            assert_eq!(source["last_synced_at_ms"], Value::Null);
            assert!(message.contains("Tailnet") && message.contains("searchable"));
        } else {
            assert!(
                !out.status.success()
                    && message.contains("macOS")
                    && message.contains(".ics file or directory"),
                "{message}"
            );
        }
    }
    let path = home.join("export.ICS");
    fs::write(&path, "").unwrap();
    for alias in ["ics", "calendar", "apple-calendar", "apple_calendar"] {
        let source = run(
            home,
            &["source", "add", "--kind", alias, path.to_str().unwrap()],
        );
        assert_eq!(
            source["root_locator"],
            path.canonicalize().unwrap().to_str().unwrap()
        );
        assert_eq!(source["kind"], "calendar");
    }
    for root in [" ", home.join("catalog.sqlite").to_str().unwrap()] {
        assert!(
            !cli(home, &["source", "add", "--kind", "calendar", root])
                .status
                .success()
        );
    }
}

#[test]
fn ics_projects_explicit_occurrences_and_ignores_alarms_and_invalid_events() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("book.ICS");
    let data = concat!(
        "BEGIN:VCALENDAR\r\nX-WR-CALNAME:Équipe\r\n",
        "BEGIN:VEVENT\r\nUID:opaque\r\nDTSTART:20250702T130000Z\r\nDTEND:20250702T140000Z\r\n",
        "RRULE:FREQ=WEEKLY\r\nSUMMARY:Road\r\n map\\, José\r\n",
        "LOCATION:Portland\\, OR\r\nDESCRIPTION:North\\;South\\nWest\\\\East\r\n",
        "URL:https://example.test/cabin\r\n",
        "ORGANIZER;CN=\"Alex: Smith; Jr.\":MAILTO:Alex@Example.Test\r\n",
        "ATTENDEE;CN=Zoë:mailto:zoe@\r\n\texample.test\r\nATTENDEE:tel:+1 (555) 010-1234\r\n",
        "BEGIN:VALARM\r\nSUMMARY:secret\r\nDESCRIPTION:private\r\nSTATUS:CANCELLED\r\n",
        "BEGIN:X-OTHER\r\nATTENDEE:mailto:ignore@example.test\r\nEND:X-OTHER\r\nEND:VALARM\r\nEND:VEVENT\r\n",
        "BEGIN:VEVENT\nUID:opaque\nRECURRENCE-ID:20250709T130000Z\n",
        "DTSTART;TZID=America/New_York:20250709T103000\nSUMMARY:Moved\nEND:VEVENT\n",
        "BEGIN:VEVENT\nUID:allday\nDTSTART;VALUE=DATE:20250708\nSUMMARY:Birthday\nEND:VEVENT\n",
        "BEGIN:VEVENT\nUID:interrupted\nDTSTART:20250701T120000Z\n",
        "BEGIN:VEVENT\nUID:cancel\nDTSTART:20250701T120000Z\nSTATUS:cancelled\nEND:VEVENT\n",
        "BEGIN:VEVENT\nUID:malformed\nDTSTART:20250231T111111Z\nEND:VEVENT\n",
        "BEGIN:VEVENT\nSUMMARY:No UID\nDTSTART:20250709T130000Z\nEND:VEVENT\n",
        "BEGIN:VEVENT\nUID:no-date\nEND:VEVENT\nEND:VCALENDAR\n",
        "BEGIN:VEVENT\nUID:unfinished\nDTSTART:20250701T120000Z\n"
    );
    fs::write(&path, data).unwrap();
    fs::write(
        temp.path().join("ignored.txt"),
        data.replace("opaque", "different"),
    )
    .unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        temp.path().join("ignored.txt"),
        temp.path().join("link.ics"),
    )
    .unwrap();
    let connector = CalendarConnector::new(temp.path());
    let items = connector.scan().unwrap();
    assert_eq!(items.len(), 3);
    let hints = connector.media_hints().unwrap();
    let people = connector.participants().unwrap();
    let mut moved = String::new();
    for item in items {
        let locator = &item.locator;
        assert!(locator.starts_with("calendar://") && !locator.contains("opaque"));
        let text = fs::read_to_string(connector.materialize(locator).unwrap().path()).unwrap();
        assert!(text.contains("Équipe") && !text.contains("opaque"));
        let date = if text.contains("Moved") {
            moved = locator.clone();
            "2025-07-09T14:30:00Z"
        } else if text.contains("Birthday") {
            assert!(text.contains("All day"));
            "2025-07-08T00:00:00Z"
        } else {
            for field in [
                "Roadmap, José",
                "North;South\nWest\\East",
                "https://example.test/cabin",
                "14:00:00",
            ] {
                assert!(text.contains(field), "{text}");
            }
            assert!(!text.contains("private") && !text.contains("secret"));
            assert_eq!(hints[locator].place_name.as_deref(), Some("Portland, OR"));
            let rows = &people[locator];
            assert_eq!(rows.len(), 3);
            assert!(rows.iter().any(|p| p.role == ParticipantRole::Sender
                && p.handle == "alex@example.test"
                && p.display_name.as_deref() == Some("Alex: Smith; Jr.")));
            assert!(rows.iter().any(|p| p.role == ParticipantRole::Member
                && p.handle == "zoe@example.test"
                && p.display_name.as_deref() == Some("Zoë")));
            assert!(
                rows.iter()
                    .any(|p| p.role == ParticipantRole::Member && p.handle == "+15550101234")
            );
            "2025-07-02T13:00:00Z"
        };
        assert_eq!(
            hints[locator].captured_at_ns,
            everyindex::interpreter::parse_iso8601_to_unix_ns(date)
        );
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    fs::write(&path, data.replace("103000", "113000")).unwrap();
    assert!(connector.scan().unwrap().iter().any(|i| i.locator == moved));
}

struct FakeCalendar {
    auth: Mutex<Authorization>,
    data: Mutex<Option<String>>,
}

impl LiveCalendar for FakeCalendar {
    fn authorization(&self) -> Authorization {
        *self.auth.lock().unwrap()
    }
    fn fetch_json(&self, start: i64, end: i64) -> Result<Vec<u8>, ConnectorError> {
        assert_eq!(self.authorization(), Authorization::FullAccess);
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        assert!(start < now - 4 * 365 * 86400 && end > now + 365 * 86400);
        self.data
            .lock()
            .unwrap()
            .as_ref()
            .map(|s| s.as_bytes().to_owned())
            .ok_or_else(|| ConnectorError::Database("synthetic failure".into()))
    }
}

#[test]
fn live_calendar_reconciles_only_complete_authorized_snapshots() {
    use Authorization::*;
    let snapshot = r#"[
    {"identifier":"private-id","occurrence":1710000000,"start_secs":1710000000,"end_secs":1710003600,
    "calendar":"Work","title":"Review","location":"Portland","notes":"Glacier","url":"https://example.test",
    "organizer":{"name":"Alex","email":"A@example.test"},"attendees":[{"name":"Sarah","email":"S@example.test"}]},
    {"identifier":"private-id","occurrence":1710000000,"start_secs":1710000000},
    {"identifier":"private-id","occurrence":1710604800,"start_secs":1710604800,"title":"Second"}
    ]"#;
    let fake = Arc::new(FakeCalendar {
        auth: Mutex::new(FullAccess),
        data: Mutex::new(Some(snapshot.into())),
    });
    let mut catalog = Catalog::open(":memory:")
        .unwrap()
        .with_live_calendar(fake.clone());
    catalog
        .register_source(SourceKind::Calendar, LIVE_ROOT, Some("work"))
        .unwrap();
    let suite = InterpreterSuite::new(Box::new(common::NoopOcr), Box::new(common::NoopPdf));
    let query = SearchQuery::new("")
        .with_source_kinds([SourceKind::Calendar])
        .with_participant("Sarah")
        .with_from("Alex");
    assert!(matches!(
        catalog.search(&query),
        Err(CatalogError::PeopleSyncRequired)
    ));
    let first = catalog.sync_source("work", &suite).unwrap();
    assert_eq!(first.indexed, 2);
    let hit = catalog.search(&query).unwrap().remove(0);
    assert!(hit.locator.starts_with("calendar://macos/") && !hit.locator.contains("private-id"));
    let peek = PeekRequest::new(&hit.locator);
    let original = catalog.peek(&peek).unwrap();
    assert_eq!(
        original.media.as_ref().unwrap().place_name.as_deref(),
        Some("Portland")
    );
    assert_eq!(catalog.sync_source("work", &suite).unwrap().skipped, 2);
    for status in [WriteOnly, Denied, Restricted, NotDetermined, Unknown] {
        *fake.auth.lock().unwrap() = status;
        let error = catalog.sync_source("work", &suite).unwrap_err().to_string();
        assert!(
            error.contains(status.as_str())
                && error.contains("System Settings -> Privacy & Security -> Calendars"),
            "{error}"
        );
        assert_eq!(catalog.search(&query).unwrap().len(), 1);
    }
    *fake.auth.lock().unwrap() = FullAccess;
    for bad in [
        None,
        Some("bad"),
        Some(r#"[{"identifier":"","start_secs":1}]"#),
        Some(r#"[{"identifier":"secret"}]"#),
    ] {
        *fake.data.lock().unwrap() = bad.map(str::to_owned);
        assert!(catalog.sync_source("work", &suite).is_err());
        assert_eq!(catalog.peek(&peek).unwrap(), original);
        assert_eq!(catalog.search(&query).unwrap().len(), 1);
    }
    *fake.data.lock().unwrap() = Some(
        snapshot
            .replace("Portland", "Brooklyn")
            .replace("Sarah", "Clara")
            .replace("Glacier", "Summits")
            .replace("1710000000,\"end", "1710000100,\"end"),
    );
    assert_eq!(catalog.sync_source("work", &suite).unwrap().updated, 1);
    assert!(catalog.search(&query).unwrap().is_empty());
    assert_eq!(
        catalog
            .search(&SearchQuery::new("Summits").with_participant("Clara"))
            .unwrap()[0]
            .locator,
        hit.locator
    );
    let facts = catalog.peek(&peek).unwrap().media.unwrap();
    assert_eq!(facts.place_name.as_deref(), Some("Brooklyn"));
    assert_eq!(facts.captured_at_ns, Some(1710000100000000000));
    *fake.data.lock().unwrap() = Some("[]".into());
    assert_eq!(catalog.sync_source("work", &suite).unwrap().marked_stale, 2);
    let stale = catalog.peek(&peek).unwrap();
    assert!(stale.excerpts.is_empty() && stale.media.is_none());
    assert!(
        catalog
            .search(&SearchQuery::new("Summits"))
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
fn eventkit_status_only_smoke() {
    assert_ne!(
        everyindex::connector::calendar::apple_calendar_status(),
        Authorization::Unknown
    );
}

#[test]
fn calendar_people_topics_dates_places_and_chronological_listings() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let today = time::OffsetDateTime::now_utc().date();
    let last_week =
        today - time::Duration::days(i64::from(today.weekday().number_days_from_monday()) + 5);
    let date = |d: time::Date| format!("{:04}{:02}{:02}", d.year(), u8::from(d.month()), d.day());
    let export = home.join("events.ics");
    let events = format!(
        concat!(
            "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:one\nDTSTART:{}T120000Z\n",
            "SUMMARY:Cabin roadmap\nLOCATION:Portland\\, Oregon\nORGANIZER:mailto:boss@example.test\n",
            "ATTENDEE:mailto:guest@example.test\nEND:VEVENT\n",
            "BEGIN:VEVENT\nUID:two\nDTSTART:{}T130000Z\nSUMMARY:Dentist\nEND:VEVENT\n",
            "BEGIN:VEVENT\nUID:three\nDTSTART:20010203T101010\nSUMMARY:Old\n",
            "ATTENDEE:tel:+1-555-010-0123\nEND:VEVENT\nEND:VCALENDAR\n"
        ),
        date(last_week),
        date(today - time::Duration::days(1))
    );
    fs::write(&export, events).unwrap();
    let directory = home.join("directory.vcf");
    fs::write(
        &directory,
        concat!(
            "BEGIN:VCARD\nFN:Sarah Lee\nEMAIL:guest@example.test\nTEL:+15550100123\nEND:VCARD\n",
            "BEGIN:VCARD\nFN:Alex Smith\nEMAIL:boss@example.test\nEND:VCARD\n"
        ),
    )
    .unwrap();
    let docs = home.join("docs");
    fs::create_dir(&docs).unwrap();
    fs::write(
        docs.join("guide.txt"),
        "meeting notes calendar app how to schedule a meeting cabin roadmap",
    )
    .unwrap();
    for (kind, path) in [("ics", &export), ("contacts", &directory), ("local", &docs)] {
        run(
            home,
            &["source", "add", "--kind", kind, path.to_str().unwrap()],
        );
    }
    run(home, &["sync"]);
    let search = |args: &[&str]| {
        let hits = run(home, &[&["search"][..], args].concat());
        hits.as_array()
            .unwrap()
            .iter()
            .map(|h| h["locator"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let all = search(&["recent meetings"]);
    assert_eq!(all.len(), 3, "{all:?}");
    assert!(all.iter().all(|l| l.starts_with("calendar://")));
    assert_eq!(search(&["latest calendar events"]), all);
    assert_eq!(search(&["calendar events from yesterday"]), all[..1]);
    assert_eq!(search(&["meetings with Sarah"]), all[1..]);
    assert_eq!(
        search(&["--source-kind", "calendar", "--with", "Sarah"]),
        all[1..]
    );
    for args in [
        &["meetings with Sarah last week"][..],
        &["meetings about roadmap"],
        &["in my calendar about cabin"],
        &["--source-kind", "calendar", "--from", "Alex"],
        &["--source-kind", "apple-calendar", "--place", "Portland"],
        &[
            "--source-kind",
            "ics",
            "--after",
            &last_week.to_string(),
            "--before",
            &last_week.next_day().unwrap().to_string(),
        ],
    ] {
        assert_eq!(search(args), all[1..2], "{args:?}");
    }
    assert!(search(&["--source-kind", "calendar", "--from", "Sarah"]).is_empty());
    for topic in [
        "meeting notes",
        "calendar app",
        "how to schedule a meeting",
        "meeting",
        "calendar",
    ] {
        assert!(
            search(&[topic]).iter().any(|p| p.ends_with("guide.txt")),
            "{topic}"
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
        .find(|c| c["label"] == "Calendar (.ics file or directory)")
        .unwrap();
    assert_eq!(export["readiness"], "explicit");
    assert_eq!(export["selected"], false);
    let live = choices
        .iter()
        .find(|c| c["label"] == "Apple Calendar (live macOS)");
    let check = doctor["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "apple_calendar");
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

#[test]
fn floating_times_follow_the_host_zone_and_uri_handles_resolve() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let path = home.join("local.ics");
    fs::write(
        &path,
        concat!(
            "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:float\nDTSTART:20250102T234500\n",
            "SUMMARY:Evening\nATTENDEE:mailto:alice%2Bwork@example.test\nEND:VEVENT\n",
            "BEGIN:VEVENT\nUID:bad\nDTSTART:20250102T234500Z\nDTEND:20250101T234500Z\nEND:VEVENT\n",
            "END:VCALENDAR\n"
        ),
    )
    .unwrap();
    run(
        home,
        &[
            "source",
            "add",
            "--kind",
            "calendar",
            path.to_str().unwrap(),
        ],
    );
    let output = common::eidx_bin()
        .env("HOME", home)
        .env("TZ", "America/New_York")
        .arg("--catalog")
        .arg(home.join("catalog.sqlite"))
        .arg("sync")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        run(home, &["search", "--source-kind", "calendar"])
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        run(
            home,
            &[
                "search",
                "--source-kind",
                "calendar",
                "--after",
                "2025-01-03",
                "--before",
                "2025-01-04",
                "--with",
                "alice+work@example.test"
            ]
        )
        .as_array()
        .unwrap()
        .len(),
        1
    );
}
