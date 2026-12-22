mod common;
#[path = "external_connectors_e2e/executor.rs"]
mod executor;

use common::{create_fixture_photos_library, eidx_bin};
use everyindex::catalog::{Catalog, PeekRequest, SearchQuery};
use everyindex::connector::{
    ApplePhotosConnector, Connector, ConnectorError, IcloudDriveConnector, ItemMediaKind,
    RcloneConnector, SourceKind,
};
use everyindex::interpreter::InterpreterSuite;
use rusqlite::Connection;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

/// Byte-level snapshot of every regular file (and symlink target) under `root`, keyed by
/// relative path, used to assert the read-only invariant: Everyindex never mutates a Source.
fn snapshot_tree(root: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    let mut out = std::collections::BTreeMap::new();
    for entry in walkdir::WalkDir::new(root).follow_links(false) {
        let entry = entry.unwrap();
        let rel = entry
            .path()
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        if entry.file_type().is_file() {
            out.insert(rel, std::fs::read(entry.path()).unwrap());
        } else if entry.file_type().is_symlink() {
            let target = std::fs::read_link(entry.path()).unwrap();
            out.insert(rel, target.to_string_lossy().as_bytes().to_vec());
        } else if entry.file_type().is_dir() {
            out.insert(format!("{rel}/"), Vec::new());
        }
    }
    out
}

#[test]
fn icloud_drive_indexes_materialized_files_catalogs_evicted_placeholders_without_download_and_never_mutates_source()
 {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let icloud_root = tmp.path().join("CloudDocs");
    std::fs::create_dir_all(icloud_root.join("notes")).unwrap();
    std::fs::create_dir_all(icloud_root.join("reports")).unwrap();

    // 1. Materialized local file inside iCloud Drive.
    let budget_path = icloud_root.join("notes").join("budget.md");
    std::fs::write(
        &budget_path,
        "Q4 iCloud budget forecast: orbital telemetry allocation approved.",
    )
    .unwrap();

    // 2. Simulated macOS evicted/cloud-only `.name.icloud` placeholder file.
    // Contents are deliberately NOT a valid PDF (just a binary plist stub) to prove
    // syncing never opens/reads it as a PDF or triggers an accidental download.
    let evicted_placeholder = icloud_root
        .join("reports")
        .join(".quarterly_report.pdf.icloud");
    std::fs::write(
        &evicted_placeholder,
        b"bplist00evicted-icloud-placeholder-stub",
    )
    .unwrap();

    // 3. Regular hidden file that must still be ignored.
    std::fs::write(icloud_root.join(".DS_Store"), b"finder-metadata").unwrap();
    let before = snapshot_tree(&icloud_root);

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    let source = catalog
        .register_source(
            SourceKind::IcloudDrive,
            icloud_root.to_str().unwrap(),
            Some("icloud-docs"),
        )
        .unwrap();
    assert_eq!(source.kind, SourceKind::IcloudDrive);
    assert_eq!(source.name, "icloud-docs");

    let report = catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();
    assert_eq!(report.len(), 1);
    assert_eq!(
        report[0].indexed, 2,
        "expected budget.md + evicted placeholder, got {:?}",
        report[0]
    );
    assert!(
        report[0].errors.is_empty(),
        "evicted placeholder must not cause sync errors: {:?}",
        report[0].errors
    );

    // Materialized file is indexed and searchable by content.
    let budget_hits = catalog
        .search(&SearchQuery::new("orbital telemetry").with_source("icloud-docs"))
        .unwrap();
    assert_eq!(budget_hits.len(), 1);
    assert_eq!(budget_hits[0].relative_path, "notes/budget.md");

    // Evicted `.quarterly_report.pdf.icloud` placeholder is cataloged under its logical name
    // and searchable without downloading.
    let evicted_hits = catalog
        .search(&SearchQuery::new("quarterly_report").with_source("icloud-docs"))
        .unwrap();
    assert_eq!(evicted_hits.len(), 1);
    assert_eq!(
        evicted_hits[0].relative_path,
        "reports/quarterly_report.pdf"
    );

    // Peek on the evicted placeholder returns lightweight cloud_only metadata without downloading.
    let peeked = catalog
        .peek(&PeekRequest::new(&evicted_hits[0].locator))
        .unwrap();
    assert_eq!(peeked.relative_path, "reports/quarterly_report.pdf");
    assert!(
        peeked
            .excerpts
            .iter()
            .any(|e| e.text.contains("cloud_only") && e.text.contains("quarterly_report.pdf")),
        "expected cloud_only metadata excerpt in peek: {:?}",
        peeked.excerpts
    );

    // Direct materialization of an evicted placeholder is refused without touching/downloading it.
    let icloud_conn = IcloudDriveConnector::new(&icloud_root);
    let mat_err = icloud_conn
        .materialize(&evicted_hits[0].locator)
        .expect_err("materializing an evicted iCloud placeholder must fail safely");
    assert!(
        matches!(mat_err, ConnectorError::CloudOnlyItem(_)),
        "expected CloudOnlyItem error, got: {mat_err:?}"
    );

    // Materialized iCloud files are borrowed in place, never copied.
    let budget_mat = icloud_conn
        .materialize(budget_path.to_str().unwrap())
        .unwrap();
    assert!(!budget_mat.is_temporary());
    drop(budget_mat);

    // Read-only invariant: sync + search + peek + materialize left the iCloud tree byte-identical.
    assert_eq!(
        snapshot_tree(&icloud_root),
        before,
        "Everyindex must never modify an iCloud Drive Source"
    );
}

#[test]
fn apple_photos_reads_photos_sqlite_indexes_with_ocr_and_never_mutates_library() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let library_dir = tmp.path().join("TestPhotos.photoslibrary");
    create_fixture_photos_library(&library_dir);
    let before = snapshot_tree(&library_dir);

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    let source = catalog
        .register_source(
            SourceKind::ApplePhotos,
            library_dir.to_str().unwrap(),
            Some("my-photos"),
        )
        .unwrap();
    assert_eq!(source.kind, SourceKind::ApplePhotos);
    assert_eq!(source.name, "my-photos");

    let reports = catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(
        reports[0].indexed, 3,
        "expected 3 non-trashed Photos assets (original, derivative, cloud-only), got {:?}",
        reports[0]
    );
    assert!(
        reports[0].errors.is_empty(),
        "unexpected sync errors: {:?}",
        reports[0].errors
    );

    let expected_locator = "photos://TestPhotos/A1B2C3D4-E5F6-4789-ABCD-0123456789AB";

    // OCR ran on the materialized PNG original and indexed under photos:// locator.
    let ocr_hits = catalog
        .search(&SearchQuery::new("INVOICE 4821").with_source("my-photos"))
        .unwrap();
    assert!(
        ocr_hits
            .iter()
            .any(|m| m.locator == expected_locator && m.relative_path == "cafe_receipt.png"),
        "expected OCR hit for {expected_locator}, got: {ocr_hits:?}"
    );

    // Derivative-only asset also indexed with OCR without copying or modifying the bundle.
    let deriv_locator = "photos://TestPhotos/B2C3D4E5-F6A7-4890-BCDE-112233445566";
    assert!(
        ocr_hits
            .iter()
            .any(|m| m.locator == deriv_locator && m.relative_path == "whiteboard_preview.heic"),
        "expected derivative asset hit {deriv_locator}, got: {ocr_hits:?}"
    );

    // Cloud-only video asset is searchable by original filename without downloading.
    let cloud_hits = catalog
        .search(&SearchQuery::new("kyoto_sunset_clip").with_source("my-photos"))
        .unwrap();
    assert_eq!(cloud_hits.len(), 1);
    assert_eq!(
        cloud_hits[0].locator,
        "photos://TestPhotos/C3D4E5F6-A7B8-4901-CDEF-223344556677"
    );

    // Peek works on photos:// locator (excerpts + keyframe via borrowed local original).
    let peeked = catalog
        .peek(&PeekRequest::new(expected_locator).with_keyframe())
        .unwrap();
    assert_eq!(peeked.locator, expected_locator);
    assert_eq!(peeked.relative_path, "cafe_receipt.png");
    assert!(
        peeked.keyframe.is_some(),
        "expected keyframe on Apple Photos image peek"
    );
    assert!(
        peeked
            .excerpts
            .iter()
            .any(|e| e.text.to_ascii_uppercase().contains("ACME")),
        "expected OCR excerpt in peek: {:?}",
        peeked.excerpts
    );

    // Connector materialization borrows the native original without duplicating it.
    let photos_conn = ApplePhotosConnector::new(&library_dir);
    let mat = photos_conn.materialize(expected_locator).unwrap();
    assert!(
        !mat.is_temporary(),
        "local original should be borrowed, not copied"
    );

    drop(mat);

    // Read-only invariant: the .photoslibrary bundle (Photos.sqlite, originals, derivatives)
    // is byte-identical after sync, search, peek, and materialization.
    assert_eq!(
        snapshot_tree(&library_dir),
        before,
        "Everyindex must never modify an Apple Photos library"
    );
}

fn generate_tiny_video(path: &Path) {
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=navy:s=160x120:d=2:r=5",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(path)
        .status()
        .expect("ffmpeg must be installed");
    assert!(
        status.success(),
        "failed generating fixture video at {}",
        path.display()
    );
}

#[test]
fn apple_photos_ignores_non_media_sidecars_and_image_thumbnails_for_videos() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let library_dir = tmp.path().join("RealLayout.photoslibrary");
    let db_dir = library_dir.join("database");
    // Place all 5 Items in bucket '0' so per-bucket preview cache reuse is exercised end-to-end.
    let orig_0 = library_dir.join("originals").join("0");
    let deriv_0 = library_dir.join("resources").join("derivatives").join("0");
    let renders_0 = library_dir.join("resources").join("renders").join("0");
    for d in [&db_dir, &orig_0, &deriv_0, &renders_0] {
        std::fs::create_dir_all(d).unwrap();
    }

    let png_fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/receipt_sample.png");

    // 1. Evicted video Item with .THM and JPEG poster frames (must stay cloud_only, never feed to ffprobe).
    let vid_uuid = "010F8577-B31F-4111-B66C-B385B39F2718";
    std::fs::write(deriv_0.join(format!("{vid_uuid}.THM")), b"fake-32x32-jpeg").unwrap();
    std::fs::copy(
        &png_fixture,
        deriv_0.join(format!("{vid_uuid}_1_102_o.jpeg")),
    )
    .unwrap();

    // 2. Evicted image Item with only a .plist render adjustment and .ithmb pack (must stay cloud_only, never OCR).
    let plist_img_uuid = "05A35AB6-9371-458D-8292-8AA41B46A791";
    std::fs::write(
        renders_0.join(format!("{plist_img_uuid}.plist")),
        b"<?xml version=\"1.0\"?><plist/>",
    )
    .unwrap();
    std::fs::write(
        deriv_0.join(format!("{plist_img_uuid}.ithmb")),
        b"binary-pack",
    )
    .unwrap();

    // 3. Image Item with .plist render + .THM + real PNG derivative (must skip .plist/.THM and pick PNG).
    let mixed_img_uuid = "02B45CD7-9371-458D-8292-8AA41B46A792";
    std::fs::write(
        renders_0.join(format!("{mixed_img_uuid}.plist")),
        b"<?xml version=\"1.0\"?><plist/>",
    )
    .unwrap();
    std::fs::write(deriv_0.join(format!("{mixed_img_uuid}.THM")), b"tiny-thumb").unwrap();
    let expected_png = deriv_0.join(format!("{mixed_img_uuid}_1_105_c.png"));
    std::fs::copy(&png_fixture, &expected_png).unwrap();

    // 4. Video Item with .THM + JPEG poster + real .mp4 derivative (must resolve .mp4 and sync cleanly).
    let deriv_vid_uuid = "03C56DE8-9371-458D-8292-8AA41B46A793";
    std::fs::write(deriv_0.join(format!("{deriv_vid_uuid}.THM")), b"tiny-thumb").unwrap();
    std::fs::copy(
        &png_fixture,
        deriv_0.join(format!("{deriv_vid_uuid}_1_102_o.jpeg")),
    )
    .unwrap();
    let expected_mp4 = deriv_0.join(format!("{deriv_vid_uuid}_preview.mp4"));
    generate_tiny_video(&expected_mp4);

    // 5. Original-backed video Item with competing .THM, JPEG poster, and .mp4 derivative (original must win).
    let orig_vid_uuid = "04D67EF9-9371-458D-8292-8AA41B46A794";
    let expected_orig_mov = orig_0.join(format!("{orig_vid_uuid}.mov"));
    generate_tiny_video(&expected_orig_mov);
    std::fs::write(deriv_0.join(format!("{orig_vid_uuid}.THM")), b"tiny-thumb").unwrap();
    std::fs::copy(
        &png_fixture,
        deriv_0.join(format!("{orig_vid_uuid}_1_102_o.jpeg")),
    )
    .unwrap();
    generate_tiny_video(&deriv_0.join(format!("{orig_vid_uuid}_preview.mp4")));

    let db_path = db_dir.join("Photos.sqlite");
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(&format!(
        r#"
        CREATE TABLE ZADDITIONALASSETATTRIBUTES (
            Z_PK INTEGER PRIMARY KEY,
            ZASSET INTEGER,
            ZORIGINALFILENAME TEXT,
            ZORIGINALFILESIZE INTEGER
        );
        CREATE TABLE ZASSET (
            Z_PK INTEGER PRIMARY KEY,
            ZUUID TEXT NOT NULL,
            ZDIRECTORY TEXT,
            ZFILENAME TEXT,
            ZKIND INTEGER NOT NULL,
            ZDATECREATED REAL,
            ZTRASHEDSTATE INTEGER DEFAULT 0,
            ZADDITIONALATTRIBUTES INTEGER
        );

        INSERT INTO ZADDITIONALASSETATTRIBUTES (Z_PK, ZASSET, ZORIGINALFILENAME, ZORIGINALFILESIZE)
        VALUES
            (1, 1, 'beach_clip.mov', 8192000),
            (2, 2, 'edited_only_plist.heic', 409600),
            (3, 3, 'mixed_receipt.heic', 512000),
            (4, 4, 'derivative_clip.mp4', 900000),
            (5, 5, 'original_family_clip.mov', 1500000);

        INSERT INTO ZASSET (Z_PK, ZUUID, ZDIRECTORY, ZFILENAME, ZKIND, ZDATECREATED, ZTRASHEDSTATE, ZADDITIONALATTRIBUTES)
        VALUES
            (1, '{vid_uuid}', '0', '{vid_uuid}.mov', 1, 760000000.0, 0, 1),
            (2, '{plist_img_uuid}', '0', '{plist_img_uuid}.heic', 0, 760001000.0, 0, 2),
            (3, '{mixed_img_uuid}', '0', '{mixed_img_uuid}.heic', 0, 760002000.0, 0, 3),
            (4, '{deriv_vid_uuid}', '0', '{deriv_vid_uuid}.mp4', 1, 760003000.0, 0, 4),
            (5, '{orig_vid_uuid}', '0', '{orig_vid_uuid}.mov', 1, 760004000.0, 0, 5);
        "#
    ))
    .unwrap();

    // Direct Connector checks: scan(), materialize(), and inspect() agree identically.
    let photos_conn = ApplePhotosConnector::new(&library_dir);
    let scanned = photos_conn.scan().unwrap();
    assert_eq!(scanned.len(), 5);

    let by_uuid = |uuid: &str| {
        let loc = format!("photos://RealLayout/{uuid}");
        scanned.iter().find(|i| i.locator == loc).unwrap().clone()
    };

    assert!(
        by_uuid(vid_uuid).cloud_only,
        "evicted video Item with only .THM/.jpeg must stay cloud_only"
    );
    assert!(matches!(
        photos_conn.materialize(&format!("photos://RealLayout/{vid_uuid}")),
        Err(ConnectorError::CloudOnlyItem(_))
    ));

    assert!(
        by_uuid(plist_img_uuid).cloud_only,
        "image Item with only .plist/.ithmb must stay cloud_only"
    );
    assert!(matches!(
        photos_conn.materialize(&format!("photos://RealLayout/{plist_img_uuid}")),
        Err(ConnectorError::CloudOnlyItem(_))
    ));

    for (uuid, expected_path) in [
        (mixed_img_uuid, &expected_png),
        (deriv_vid_uuid, &expected_mp4),
        (orig_vid_uuid, &expected_orig_mov),
    ] {
        let loc = format!("photos://RealLayout/{uuid}");
        let item = by_uuid(uuid);
        assert!(!item.cloud_only, "Item {uuid} must resolve locally");
        let mat = photos_conn.materialize(&loc).unwrap();
        assert_eq!(
            std::fs::canonicalize(mat.path()).unwrap(),
            std::fs::canonicalize(expected_path).unwrap(),
            "materialize mismatch for {uuid}"
        );
        assert_eq!(
            std::fs::metadata(mat.path()).unwrap().len(),
            item.size_bytes
        );
    }

    // Sync all 5 Items (including real materialized derivative and original videos) end-to-end.
    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_source(
            SourceKind::ApplePhotos,
            library_dir.to_str().unwrap(),
            Some("real-photos"),
        )
        .unwrap();

    let suite = InterpreterSuite::native();
    let pass1 = catalog.sync_all_sources(&suite).unwrap();
    assert_eq!(pass1[0].indexed, 5);
    assert!(
        pass1[0].errors.is_empty(),
        "expected zero sync errors with .THM/.plist/.ithmb sidecars and real videos, got: {:?}",
        pass1[0].errors
    );

    // OCR succeeded on the mixed image's PNG derivative despite .plist and .THM alongside it.
    let hits = catalog
        .search(&SearchQuery::new("INVOICE 4821").with_source("real-photos"))
        .unwrap();
    assert!(
        hits.iter()
            .any(|m| m.locator == format!("photos://RealLayout/{mixed_img_uuid}")),
        "expected OCR hit for mixed_img_uuid, got: {hits:?}"
    );

    // Cloud-only Items and both materialized videos are searchable in the Catalog.
    for (query, expected_uuid) in [
        ("beach_clip", vid_uuid),
        ("edited_only_plist", plist_img_uuid),
        ("derivative_clip", deriv_vid_uuid),
        ("original_family_clip", orig_vid_uuid),
    ] {
        let found = catalog
            .search(&SearchQuery::new(query).with_source("real-photos"))
            .unwrap();
        assert!(
            found
                .iter()
                .any(|m| m.locator == format!("photos://RealLayout/{expected_uuid}")),
            "expected search hit for {query} ({expected_uuid}), got: {found:?}"
        );
    }

    // Idle second pass must report updated=0, skipped=5, errors=0.
    let pass2 = catalog.sync_all_sources(&suite).unwrap();
    assert_eq!(pass2[0].indexed, 0);
    assert_eq!(pass2[0].updated, 0);
    assert_eq!(pass2[0].skipped, 5);
    assert!(pass2[0].errors.is_empty());
}

/// A Photos video whose original is only in iCloud is analysed through its local still
/// preview (a `masters` poster), keeps `media_kind = video`, and peeks as that image.
#[test]
fn apple_photos_video_with_only_a_still_preview_is_interpreted_as_an_image() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let library_dir = tmp.path().join("Stills.photoslibrary");
    let db_dir = library_dir.join("database");
    let masters = library_dir.join("resources/derivatives/masters/0");
    for d in [&db_dir, &masters] {
        std::fs::create_dir_all(d).unwrap();
    }
    let uuid = "0A1B2C3D-9371-458D-8292-8AA41B46A795";
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/receipt_sample.png"),
        masters.join(format!("{uuid}_4_5005_c.png")),
    )
    .unwrap();
    let conn = Connection::open(db_dir.join("Photos.sqlite")).unwrap();
    conn.execute_batch(&format!(
        r#"
        CREATE TABLE ZASSET (
            Z_PK INTEGER PRIMARY KEY,
            ZUUID TEXT NOT NULL,
            ZDIRECTORY TEXT,
            ZFILENAME TEXT,
            ZKIND INTEGER NOT NULL,
            ZDATECREATED REAL,
            ZTRASHEDSTATE INTEGER DEFAULT 0
        );
        INSERT INTO ZASSET VALUES (1, '{uuid}', '0', '{uuid}.mov', 1, 760000000.0, 0);
        "#
    ))
    .unwrap();
    drop(conn);
    let before = snapshot_tree(&library_dir);

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_source(
            SourceKind::ApplePhotos,
            library_dir.to_str().unwrap(),
            Some("stills"),
        )
        .unwrap();
    let suite = InterpreterSuite::native();
    let pass1 = catalog.sync_all_sources(&suite).unwrap();
    assert_eq!(pass1[0].indexed, 1);
    assert!(pass1[0].errors.is_empty(), "{:?}", pass1[0].errors);

    // OCR ran on the still, and the hit is still the video Item.
    let locator = format!("photos://Stills/{uuid}");
    let hits = catalog
        .search(&SearchQuery::new("INVOICE 4821").with_source("stills"))
        .unwrap();
    assert!(hits.iter().any(|m| m.locator == locator), "{hits:?}");

    let peeked = catalog
        .peek(&PeekRequest::new(&locator).with_keyframe())
        .unwrap();
    assert_eq!(peeked.media_kind, ItemMediaKind::Video);
    // Only a still is local, so sound stays unknown rather than guessed.
    let media = peeked.media.clone().expect("media facts");
    assert_eq!(media.format.as_deref(), Some("mov"));
    assert_eq!(media.has_audio, None);
    let keyframe = peeked.keyframe.expect("keyframe from the still preview");
    assert_eq!(keyframe.mime_type, "image/jpeg");
    assert!(keyframe.byte_len > 0);

    let pass2 = catalog.sync_all_sources(&suite).unwrap();
    assert_eq!((pass2[0].updated, pass2[0].skipped), (0, 1));
    assert_eq!(
        snapshot_tree(&library_dir),
        before,
        "never mutate the library"
    );
}

fn write_fake_rclone_script(script_path: &Path, remotes_root: &Path, trace_log: &Path) {
    let script = format!(
        r#"#!/usr/bin/env python3
import datetime
import hashlib
import json
import mimetypes
import os
import shutil
import sys

REMOTES_ROOT = {remotes_root:?}
TRACE_LOG = {trace_log:?}

def log_trace(entry):
    with open(TRACE_LOG, "a", encoding="utf-8") as f:
        f.write(json.dumps(entry) + "\n")

def is_remote_spec(spec):
    if spec.startswith("/") or spec.startswith("."):
        return False
    return ":" in spec

def resolve_spec(spec):
    if is_remote_spec(spec):
        remote, rel = spec.split(":", 1)
        rel = rel.lstrip("/")
        base = os.path.join(REMOTES_ROOT, remote)
        return os.path.join(base, rel) if rel else base
    return spec

def format_modtime(ts):
    dt = datetime.datetime.fromtimestamp(ts, tz=datetime.timezone.utc)
    return dt.strftime("%Y-%m-%dT%H:%M:%S.%f000Z")

def entry_json(full_path, rel_path, include_hash=False):
    st = os.stat(full_path)
    is_dir = os.path.isdir(full_path)
    mime = "inode/directory" if is_dir else (mimetypes.guess_type(full_path)[0] or "application/octet-stream")
    entry = {{
        "Path": rel_path.replace("\\", "/"),
        "Name": os.path.basename(full_path),
        "Size": -1 if is_dir else st.st_size,
        "MimeType": mime,
        "ModTime": format_modtime(st.st_mtime),
        "IsDir": is_dir,
    }}
    if include_hash and not is_dir:
        h = hashlib.sha256()
        with open(full_path, "rb") as f:
            for chunk in iter(lambda: f.read(65536), b""):
                h.update(chunk)
        entry["Hashes"] = {{"sha256": h.hexdigest()}}
    return entry

def cmd_lsjson(args):
    log_trace({{"cmd": "lsjson", "args": args}})
    recursive = False
    files_only = False
    include_hash = False
    positional = []
    for a in args:
        if a in ("--recursive", "-R"):
            recursive = True
        elif a == "--files-only":
            files_only = True
        elif a == "--hash":
            include_hash = True
        elif a.startswith("-"):
            continue
        else:
            positional.append(a)
    if not positional:
        sys.stderr.write("lsjson requires a target\n")
        sys.exit(2)
    target = resolve_spec(positional[0])
    if not os.path.exists(target):
        sys.stderr.write(f"directory not found: {{positional[0]}}\n")
        sys.exit(3)
    out = []
    if os.path.isfile(target):
        out.append(entry_json(target, os.path.basename(target), include_hash))
    else:
        if recursive:
            for root, dirs, files in os.walk(target):
                dirs.sort()
                files.sort()
                if not files_only:
                    for d in dirs:
                        fp = os.path.join(root, d)
                        out.append(entry_json(fp, os.path.relpath(fp, target), include_hash))
                for fn in files:
                    fp = os.path.join(root, fn)
                    out.append(entry_json(fp, os.path.relpath(fp, target), include_hash))
        else:
            for name in sorted(os.listdir(target)):
                fp = os.path.join(target, name)
                if files_only and os.path.isdir(fp):
                    continue
                out.append(entry_json(fp, name, include_hash))
    print(json.dumps(out))

def cmd_copyto(args):
    positional = [a for a in args if not a.startswith("-")]
    src_spec, dst_spec = positional[0], positional[1]
    src = resolve_spec(src_spec)
    dst = resolve_spec(dst_spec)
    log_trace({{"cmd": "copyto", "src": src_spec, "dst": dst_spec, "dst_resolved": dst}})
    if not os.path.isfile(src):
        sys.stderr.write(f"source not found: {{src_spec}}\n")
        sys.exit(3)
    parent = os.path.dirname(dst)
    if parent:
        os.makedirs(parent, exist_ok=True)
    shutil.copy2(src, dst)

def main():
    if len(sys.argv) < 2:
        sys.exit(2)
    sub = sys.argv[1]
    rest = sys.argv[2:]
    if sub == "lsjson":
        cmd_lsjson(rest)
    elif sub == "copyto":
        cmd_copyto(rest)
    else:
        sys.stderr.write(f"unsupported command: {{sub}}\n")
        sys.exit(2)

if __name__ == "__main__":
    main()
"#,
        remotes_root = remotes_root.to_string_lossy(),
        trace_log = trace_log.to_string_lossy(),
    );
    std::fs::write(script_path, script).unwrap();
    let mut perms = std::fs::metadata(script_path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(script_path, perms).unwrap();
}

fn read_trace_entries(trace_log: &Path) -> Vec<serde_json::Value> {
    if !trace_log.exists() {
        return Vec::new();
    }
    std::fs::read_to_string(trace_log)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn rclone_connector_indexes_without_retained_copies_supports_unified_search_peek_and_never_mutates_remote()
 {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let local_dir = tmp.path().join("LocalMac");
    let remotes_root = tmp.path().join("fake_remotes");
    let gdrive_docs = remotes_root.join("gdrive").join("Documents");
    let fake_rclone = tmp.path().join("fake_rclone");
    let trace_log = tmp.path().join("rclone_trace.jsonl");

    std::fs::create_dir_all(&local_dir).unwrap();
    std::fs::create_dir_all(gdrive_docs.join("scans")).unwrap();

    // Local Mac file.
    let local_brief = local_dir.join("local_brief.md");
    std::fs::write(
        &local_brief,
        "Aurora launch readiness checklist stored on Mac desktop.",
    )
    .unwrap();

    // Remote Google Drive files (in sandboxed remote).
    let remote_brief = gdrive_docs.join("cloud_brief.md");
    std::fs::write(
        &remote_brief,
        "Aurora launch readiness checklist synced in Google Drive Documents.",
    )
    .unwrap();

    let png_fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/receipt_sample.png");
    std::fs::copy(&png_fixture, gdrive_docs.join("scans").join("receipt.png")).unwrap();

    write_fake_rclone_script(&fake_rclone, &remotes_root, &trace_log);
    let remote_before = snapshot_tree(&remotes_root);
    let local_before = snapshot_tree(&local_dir);

    // Verify connector contract directly: MaterializedItem drops its temp file cleanly.
    let rclone_conn = RcloneConnector::new("gdrive:Documents").with_binary(&fake_rclone);
    let temp_copy_path: PathBuf;
    {
        let mat = rclone_conn
            .materialize("rclone://gdrive/Documents/cloud_brief.md")
            .unwrap();
        assert!(mat.is_temporary());
        assert!(mat.path().is_file());
        temp_copy_path = mat.path().to_path_buf();
    }
    assert!(
        !temp_copy_path.exists(),
        "MaterializedItem must delete temporary fetched copy on drop (ADR 0002)"
    );
    // Reset trace log before full Catalog test.
    let _ = std::fs::remove_file(&trace_log);

    let mut catalog = Catalog::open(&catalog_path)
        .unwrap()
        .with_rclone_bin(&fake_rclone);
    let local_src = catalog
        .register_local_source(&local_dir, Some("local-mac"))
        .unwrap();
    let gdrive_src = catalog
        .register_source(SourceKind::Rclone, "gdrive:Documents", Some("gdrive"))
        .unwrap();
    assert_eq!(local_src.kind, SourceKind::LocalFolder);
    assert_eq!(gdrive_src.kind, SourceKind::Rclone);
    assert_eq!(gdrive_src.root_locator, "gdrive:Documents");

    // 1. Sync both local Mac and rclone Google Drive Sources.
    let reports = catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();
    assert_eq!(reports.len(), 2);
    let gdrive_report = reports.iter().find(|r| r.source_name == "gdrive").unwrap();
    assert_eq!(gdrive_report.indexed, 2, "report: {gdrive_report:?}");
    assert!(gdrive_report.errors.is_empty());

    // ADR 0002 invariant: every temporary file fetched via `rclone copyto` during sync was cleaned up!
    let sync_traces = read_trace_entries(&trace_log);
    let copyto_targets: Vec<PathBuf> = sync_traces
        .iter()
        .filter(|e| e["cmd"] == "copyto")
        .map(|e| PathBuf::from(e["dst_resolved"].as_str().unwrap()))
        .collect();
    assert_eq!(
        copyto_targets.len(),
        2,
        "expected 2 copyto fetches during initial sync"
    );
    for fetched_tmp in &copyto_targets {
        assert!(
            !fetched_tmp.exists(),
            "temporary fetched cloud file was leaked on disk: {}",
            fetched_tmp.display()
        );
    }

    // Incremental re-sync of unchanged remote items must NOT re-download anything!
    let copyto_count_before_resync = copyto_targets.len();
    let resync_reports = catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();
    let gdrive_resync = resync_reports
        .iter()
        .find(|r| r.source_name == "gdrive")
        .unwrap();
    assert_eq!(gdrive_resync.skipped, 2);
    let copyto_count_after_resync = read_trace_entries(&trace_log)
        .iter()
        .filter(|e| e["cmd"] == "copyto")
        .count();
    assert_eq!(
        copyto_count_after_resync, copyto_count_before_resync,
        "unchanged remote items must not be re-downloaded on incremental sync"
    );

    // 2. Unified search returns Matches across BOTH local Mac and rclone Google Drive together!
    let unified_hits = catalog
        .search(&SearchQuery::new("Aurora launch readiness"))
        .unwrap();
    assert_eq!(
        unified_hits.len(),
        2,
        "expected unified search hits across local-mac and gdrive, got: {unified_hits:?}"
    );
    assert!(unified_hits.iter().any(|m| m.source_name == "local-mac"));
    let cloud_hit = unified_hits
        .iter()
        .find(|m| m.source_name == "gdrive")
        .expect("expected gdrive hit in unified search");
    assert_eq!(
        cloud_hit.locator,
        "rclone://gdrive/Documents/cloud_brief.md"
    );

    // OCR also worked on the remote receipt PNG without retaining a local copy!
    let ocr_hits = catalog
        .search(&SearchQuery::new("INVOICE 4821").with_source("gdrive"))
        .unwrap();
    assert_eq!(ocr_hits.len(), 1);
    assert_eq!(
        ocr_hits[0].locator,
        "rclone://gdrive/Documents/scans/receipt.png"
    );

    // 3. Peek works cleanly on cloud Matches (excerpt peek triggers zero downloads; keyframe cleans temp copy).
    let peeked_text = catalog.peek(&PeekRequest::new(&cloud_hit.locator)).unwrap();
    assert!(
        peeked_text
            .excerpts
            .iter()
            .any(|e| e.text.contains("Google Drive Documents"))
    );
    let copyto_after_text_peek = read_trace_entries(&trace_log)
        .iter()
        .filter(|e| e["cmd"] == "copyto")
        .count();
    assert_eq!(
        copyto_after_text_peek, copyto_count_after_resync,
        "text excerpt peek must serve from SQLite without downloading"
    );

    let peeked_img = catalog
        .peek(&PeekRequest::new(&ocr_hits[0].locator).with_keyframe())
        .unwrap();
    assert!(peeked_img.keyframe.is_some());
    for entry in read_trace_entries(&trace_log)
        .iter()
        .filter(|e| e["cmd"] == "copyto")
    {
        let p = PathBuf::from(entry["dst_resolved"].as_str().unwrap());
        assert!(
            !p.exists(),
            "keyframe peek leaked temp copy: {}",
            p.display()
        );
    }

    // 4. Read-only invariant: the Connector only ever ran `lsjson` (listing) and `copyto`
    //    (streaming one Item into a local TempDir) — never a remote-mutating rclone command —
    //    and both the remote tree and the local Mac Source are byte-identical.
    let mutating: Vec<_> = read_trace_entries(&trace_log)
        .into_iter()
        .filter(|e| e["cmd"] != "lsjson" && e["cmd"] != "copyto")
        .collect();
    assert!(
        mutating.is_empty(),
        "rclone Connector must never run mutating commands: {mutating:?}"
    );
    assert_eq!(snapshot_tree(&remotes_root), remote_before);
    assert_eq!(snapshot_tree(&local_dir), local_before);
    assert!(remote_brief.is_file());
}

#[test]
fn eidx_cli_supports_icloud_apple_photos_and_rclone_sources_end_to_end() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let local_dir = tmp.path().join("LocalMac");
    let icloud_dir = tmp.path().join("CloudDocs");
    let photos_dir = tmp.path().join("TestPhotos.photoslibrary");
    let remotes_root = tmp.path().join("fake_remotes");
    let gdrive_docs = remotes_root.join("gdrive").join("Documents");
    let fake_rclone = tmp.path().join("fake_rclone");
    let trace_log = tmp.path().join("cli_rclone_trace.jsonl");

    std::fs::create_dir_all(&local_dir).unwrap();
    std::fs::create_dir_all(&icloud_dir).unwrap();
    std::fs::create_dir_all(&gdrive_docs).unwrap();
    create_fixture_photos_library(&photos_dir);

    std::fs::write(
        local_dir.join("mac_note.md"),
        "Helios milestone summary on Mac.",
    )
    .unwrap();
    std::fs::write(
        icloud_dir.join("icloud_note.md"),
        "Helios milestone summary in iCloud.",
    )
    .unwrap();
    std::fs::write(
        icloud_dir.join(".evicted_slide.pdf.icloud"),
        b"evicted-stub",
    )
    .unwrap();
    let remote_note = gdrive_docs.join("gdrive_note.md");
    std::fs::write(&remote_note, "Helios milestone summary in Google Drive.").unwrap();
    let png_fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/receipt_sample.png");
    std::fs::copy(&png_fixture, gdrive_docs.join("gdrive_receipt.png")).unwrap();

    write_fake_rclone_script(&fake_rclone, &remotes_root, &trace_log);
    let remote_before = snapshot_tree(&remotes_root);
    let local_before = snapshot_tree(&local_dir);
    let icloud_before = snapshot_tree(&icloud_dir);
    let photos_before = snapshot_tree(&photos_dir);

    // 1. Register local, icloud-drive, apple-photos, and rclone Sources via CLI.
    for (root, name, kind, expected_kind) in [
        (local_dir.to_str().unwrap(), "mac", "local", "local_folder"),
        (
            icloud_dir.to_str().unwrap(),
            "icloud",
            "icloud-drive",
            "icloud_drive",
        ),
        (
            photos_dir.to_str().unwrap(),
            "photos",
            "apple-photos",
            "apple_photos",
        ),
        ("gdrive:Documents", "gdrive", "rclone", "rclone"),
    ] {
        let out = eidx_bin()
            .env("EIDX_RCLONE_BIN", &fake_rclone)
            .args([
                "--catalog",
                catalog_path.to_str().unwrap(),
                "--json",
                "source",
                "add",
                root,
                "--name",
                name,
                "--kind",
                kind,
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "eidx source add --kind {kind} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let parsed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(parsed["name"], name);
        assert_eq!(parsed["kind"], expected_kind);
    }

    // 2. Sync all Sources via CLI.
    let sync_out = eidx_bin()
        .env("EIDX_RCLONE_BIN", &fake_rclone)
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--json",
            "sync",
        ])
        .output()
        .unwrap();
    assert!(
        sync_out.status.success(),
        "eidx sync failed: {}",
        String::from_utf8_lossy(&sync_out.stderr)
    );
    let sync_reports: serde_json::Value = serde_json::from_slice(&sync_out.stdout).unwrap();
    assert_eq!(sync_reports.as_array().unwrap().len(), 4);
    for rep in sync_reports.as_array().unwrap() {
        assert_eq!(
            rep["errors"].as_array().unwrap().len(),
            0,
            "unexpected sync error in report: {rep}"
        );
    }

    // 3. Unified search across Mac, iCloud, and Google Drive via CLI.
    let search_out = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--json",
            "search",
            "Helios milestone",
        ])
        .output()
        .unwrap();
    assert!(
        search_out.status.success(),
        "eidx search failed: {}",
        String::from_utf8_lossy(&search_out.stderr)
    );
    let hits: serde_json::Value = serde_json::from_slice(&search_out.stdout).unwrap();
    let hit_sources: Vec<&str> = hits
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["source_name"].as_str().unwrap())
        .collect();
    assert!(hit_sources.contains(&"mac"), "missing mac hit: {hits}");
    assert!(
        hit_sources.contains(&"icloud"),
        "missing icloud hit: {hits}"
    );
    assert!(
        hit_sources.contains(&"gdrive"),
        "missing gdrive hit: {hits}"
    );

    // Unified OCR search across Apple Photos + Google Drive!
    let ocr_search_out = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--json",
            "search",
            "INVOICE 4821",
        ])
        .output()
        .unwrap();
    assert!(ocr_search_out.status.success());
    let ocr_hits: serde_json::Value = serde_json::from_slice(&ocr_search_out.stdout).unwrap();
    let ocr_sources: Vec<&str> = ocr_hits
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["source_name"].as_str().unwrap())
        .collect();
    assert!(
        ocr_sources.contains(&"photos"),
        "missing photos OCR hit: {ocr_hits}"
    );
    assert!(
        ocr_sources.contains(&"gdrive"),
        "missing gdrive OCR hit: {ocr_hits}"
    );

    // 4. Peek both Apple Photos and rclone Matches via CLI.
    let photos_loc = "photos://TestPhotos/A1B2C3D4-E5F6-4789-ABCD-0123456789AB";
    let gdrive_loc = "rclone://gdrive/Documents/gdrive_note.md";

    for loc in [photos_loc, gdrive_loc] {
        let peek_out = eidx_bin()
            .env("EIDX_RCLONE_BIN", &fake_rclone)
            .args([
                "--catalog",
                catalog_path.to_str().unwrap(),
                "--json",
                "peek",
                loc,
            ])
            .output()
            .unwrap();
        assert!(
            peek_out.status.success(),
            "eidx peek {loc} failed: {}",
            String::from_utf8_lossy(&peek_out.stderr)
        );
        let peeked: serde_json::Value = serde_json::from_slice(&peek_out.stdout).unwrap();
        assert_eq!(peeked["locator"], loc);
        assert!(!peeked["excerpts"].as_array().unwrap().is_empty());
    }

    // 5. Read-only invariant: every Source (local, iCloud, Photos, rclone remote) is
    //    byte-identical after CLI add + sync + search + peek, and the fake rclone saw only
    //    `lsjson`/`copyto` calls.
    assert_eq!(snapshot_tree(&local_dir), local_before);
    assert_eq!(snapshot_tree(&icloud_dir), icloud_before);
    assert_eq!(snapshot_tree(&photos_dir), photos_before);
    assert_eq!(snapshot_tree(&remotes_root), remote_before);
    assert!(remote_note.is_file());
    let mutating: Vec<_> = read_trace_entries(&trace_log)
        .into_iter()
        .filter(|e| e["cmd"] != "lsjson" && e["cmd"] != "copyto")
        .collect();
    assert!(
        mutating.is_empty(),
        "rclone Connector must never run mutating commands: {mutating:?}"
    );

    // 6. The removed mutating subcommands are rejected by the CLI parser.
    for removed in ["plan", "undo"] {
        let out = eidx_bin()
            .args(["--catalog", catalog_path.to_str().unwrap(), removed])
            .output()
            .unwrap();
        assert!(
            !out.status.success(),
            "`eidx {removed}` must not exist in read-only Everyindex"
        );
    }
}

#[test]
fn rclone_lsjson_passes_hash_flag_and_inspect_avoids_full_download() {
    let tmp = TempDir::new().unwrap();
    let remotes_root = tmp.path().join("fake_remotes");
    let gdrive_docs = remotes_root.join("gdrive").join("Documents");
    let fake_rclone = tmp.path().join("fake_rclone");
    let trace_log = tmp.path().join("lsjson_hash_trace.jsonl");
    std::fs::create_dir_all(&gdrive_docs).unwrap();

    let remote_file = gdrive_docs.join("spec.md");
    std::fs::write(&remote_file, "Hash verification without full download").unwrap();
    write_fake_rclone_script(&fake_rclone, &remotes_root, &trace_log);

    let conn = RcloneConnector::new("gdrive:Documents").with_binary(&fake_rclone);
    let scanned = conn.scan().unwrap();
    assert_eq!(scanned.len(), 1);
    assert!(
        scanned[0].content_hash_hint.is_some(),
        "scan() should populate sha256 content_hash_hint when rclone lsjson --hash is passed"
    );
    let expected_hash =
        everyindex::connector::LocalFolderConnector::hash_file(&remote_file).unwrap();
    assert_eq!(
        scanned[0].content_hash_hint.as_deref(),
        Some(expected_hash.as_str())
    );

    let traces = read_trace_entries(&trace_log);
    let lsjson_calls: Vec<&serde_json::Value> =
        traces.iter().filter(|e| e["cmd"] == "lsjson").collect();
    assert!(
        !lsjson_calls.is_empty(),
        "expected lsjson call for scan, got: {lsjson_calls:?}"
    );
    for call in &lsjson_calls {
        let args = call["args"].as_array().unwrap();
        assert!(
            args.iter().any(|a| a == "--hash"),
            "every rclone lsjson call must include --hash, got: {args:?}"
        );
    }

    let copyto_calls = traces.iter().filter(|e| e["cmd"] == "copyto").count();
    assert_eq!(
        copyto_calls, 0,
        "scan() must not download full files when lsjson --hash returns sha256"
    );
}

#[test]
fn markdown_backfill_uses_catalog_text_without_fetching_a_remote_again() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("remotes");
    let vault = root.join("drive/vault");
    std::fs::create_dir_all(vault.join(".obsidian")).unwrap();
    std::fs::write(vault.join(".obsidian/plugin.json"), "PrivatePlugin").unwrap();
    std::fs::write(
        vault.join("remote.MarkDown"),
        "# Spinnaker\nBody [[Dinghy]]",
    )
    .unwrap();
    let script = tmp.path().join("rclone");
    let trace = tmp.path().join("trace.jsonl");
    write_fake_rclone_script(&script, &root, &trace);
    let path = tmp.path().join("catalog.sqlite");
    let mut cat = Catalog::open(&path).unwrap().with_rclone_bin(&script);
    cat.register_rclone_source("drive:vault", Some("vault"))
        .unwrap();
    let suite = InterpreterSuite::native();
    assert_eq!(cat.sync_source("vault", &suite).unwrap().indexed, 1);
    Connection::open(&path).unwrap().execute_batch(
        "DELETE FROM interpretations_fts WHERE rowid IN (SELECT id FROM interpretations WHERE kind='markdown');
         DELETE FROM interpretations WHERE kind='markdown';
         DELETE FROM interpreter_runs WHERE stage='markdown';",
    ).unwrap();
    assert_eq!(cat.sync_source("vault", &suite).unwrap().updated, 1);
    let hits = cat.search(&SearchQuery::new("Spinnaker")).unwrap();
    assert_eq!(hits[0].interpretation_kind, "markdown");
    assert_eq!(cat.sync_source("vault", &suite).unwrap().skipped, 1);
    assert_eq!(
        read_trace_entries(&trace)
            .iter()
            .filter(|e| e["cmd"] == "copyto")
            .count(),
        1
    );
}
