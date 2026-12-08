//! The `media_facts` stage and media filters: Sync records width, height, duration, sound and
//! format per Item; search narrows by them or lists Items by them alone (CLI and MCP); Peek
//! shows them; an idle Sync re-probes nothing and a changed file is probed again.

mod common;

use everyindex::catalog::{Catalog, MediaFilter, PeekRequest, SearchQuery};
use everyindex::connector::ItemMediaKind;
use everyindex::interpreter::InterpreterSuite;
use everyindex::mcp::McpServer;
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn ffmpeg(args: &[&str], out: &Path) {
    let status = Command::new("ffmpeg")
        .args(["-y", "-loglevel", "error"])
        .args(args)
        .arg(out)
        .status()
        .expect("ffmpeg must be installed");
    assert!(status.success(), "ffmpeg failed for {}", out.display());
}

fn video(out: &Path, size: &str, with_audio: bool) {
    let color = format!("color=c=navy:s={size}:d=2:r=5");
    let mut args = vec!["-f", "lavfi", "-i", &color];
    if with_audio {
        args.extend([
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=2",
            "-shortest",
        ]);
    }
    args.extend(["-c:v", "libx264", "-pix_fmt", "yuv420p"]);
    ffmpeg(&args, out);
}

fn still(out: &Path, size: &str) {
    let color = format!("color=c=red:s={size}");
    ffmpeg(&["-f", "lavfi", "-i", &color, "-frames:v", "1"], out);
}

fn names(matches: &[everyindex::catalog::Match]) -> Vec<String> {
    let mut names: Vec<String> = matches
        .iter()
        .map(|m| m.relative_path.rsplit('/').next().unwrap().to_string())
        .collect();
    names.sort();
    names
}

fn listing(catalog: &Catalog, filter: MediaFilter) -> Vec<String> {
    names(
        &catalog
            .search(&SearchQuery::from_media_filter(filter).with_limit(100))
            .unwrap(),
    )
}

#[test]
fn sync_records_media_facts_and_search_filters_by_them() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join("media");
    std::fs::create_dir_all(&dir).unwrap();
    video(&dir.join("talk.mp4"), "320x240", true);
    video(&dir.join("silent.mp4"), "160x120", false);
    still(&dir.join("banner.png"), "640x480");
    still(&dir.join("icon.jpg"), "200x200");
    std::fs::write(dir.join("notes.txt"), "talk outline").unwrap();

    let catalog_path = tmp.path().join("catalog.sqlite");
    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog.register_local_source(&dir, Some("media")).unwrap();
    let suite = InterpreterSuite::native();
    let report = catalog.sync_all_sources(&suite).unwrap();
    assert!(report[0].errors.is_empty(), "{:?}", report[0].errors);

    let videos = |has_audio| MediaFilter {
        kinds: vec![ItemMediaKind::Video],
        has_audio: Some(has_audio),
        ..MediaFilter::default()
    };
    assert_eq!(listing(&catalog, videos(true)), ["talk.mp4"]);
    assert_eq!(listing(&catalog, videos(false)), ["silent.mp4"]);
    assert_eq!(
        listing(
            &catalog,
            MediaFilter {
                kinds: vec![ItemMediaKind::Image],
                min_width: Some(400),
                ..MediaFilter::default()
            }
        ),
        ["banner.png"]
    );
    // `jpg` folds into `jpeg`; size filters apply to videos too.
    assert_eq!(
        listing(
            &catalog,
            MediaFilter {
                formats: vec!["JPG".into()],
                ..MediaFilter::default()
            }
        ),
        ["icon.jpg"]
    );
    assert_eq!(
        listing(
            &catalog,
            MediaFilter {
                min_height: Some(200),
                ..MediaFilter::default()
            }
        ),
        ["banner.png", "icon.jpg", "talk.mp4"]
    );

    // A filter narrows a text query.
    let talk = |filter| {
        names(
            &catalog
                .search(&SearchQuery::new("talk").with_media_filter(filter))
                .unwrap(),
        )
    };
    let kind = |k| MediaFilter {
        kinds: vec![k],
        ..MediaFilter::default()
    };
    assert_eq!(talk(MediaFilter::default()), ["notes.txt"]);
    assert_eq!(talk(kind(ItemMediaKind::Text)), ["notes.txt"]);
    assert!(talk(kind(ItemMediaKind::Video)).is_empty());
    assert_eq!(
        talk(MediaFilter {
            formats: vec!["txt".into()],
            ..MediaFilter::default()
        }),
        ["notes.txt"]
    );

    // Peek shows the stored facts.
    let talk_locator = std::fs::canonicalize(dir.join("talk.mp4"))
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let media = catalog
        .peek(&PeekRequest::new(&talk_locator))
        .unwrap()
        .media
        .expect("media facts");
    assert_eq!((media.width, media.height), (Some(320), Some(240)));
    assert_eq!(media.has_audio, Some(true));
    assert_eq!(media.format.as_deref(), Some("mp4"));
    assert!(media.duration_ms.unwrap() >= 1_900);

    // An idle Sync re-probes nothing; a changed file is probed again.
    let stamps = || -> Vec<i64> {
        let conn = rusqlite::Connection::open(&catalog_path).unwrap();
        let mut stmt = conn
            .prepare("SELECT updated_at_ms FROM media_facts ORDER BY item_id")
            .unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    let before = stamps();
    assert_eq!(before.len(), 5, "one row per Item, text included");
    std::thread::sleep(std::time::Duration::from_millis(5));
    catalog.sync_all_sources(&suite).unwrap();
    assert_eq!(stamps(), before);

    video(&dir.join("silent.mp4"), "160x120", true);
    let report = catalog.sync_all_sources(&suite).unwrap();
    assert!(report[0].errors.is_empty(), "{:?}", report[0].errors);
    assert_eq!(listing(&catalog, videos(true)), ["silent.mp4", "talk.mp4"]);
    assert!(listing(&catalog, videos(false)).is_empty());
    drop(catalog);

    // CLI: media flags alone list matching Items.
    let out = common::eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--json",
            "search",
            "--kind",
            "image",
            "--min-width=400",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let matches: Vec<Value> = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0]["interpretation_kind"], "media_facts");
    assert!(
        matches[0]["snippet"]
            .as_str()
            .unwrap()
            .starts_with("image · 640×480 · png")
    );

    // MCP: the same filters, documented in the tool schema.
    let mut server = McpServer::new(Catalog::open(&catalog_path).unwrap());
    let list = server
        .handle_message(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))
        .unwrap();
    let search_tool = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "search")
        .unwrap()
        .clone();
    for key in ["kinds", "has_audio", "formats", "min_width", "min_height"] {
        assert!(
            search_tool["inputSchema"]["properties"][key].is_object(),
            "{key}"
        );
    }
    let resp = server
        .handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {"name": "search", "arguments": {"kinds": ["video"], "has_audio": true}}
        }))
        .unwrap();
    let payload: Value =
        serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(payload["count"], 2, "{payload}");
}
