use organize_everything::action::{
    ActionError, ActionKind, ApprovalPolicy, PlanStatus, ProposedAction, execute_plan,
    list_action_journal, propose_action_plan, undo_last_plan,
};
use organize_everything::catalog::{Catalog, PeekRequest, SearchQuery};
use organize_everything::connector::{
    ApplePhotosConnector, Connector, ConnectorError, IcloudDriveConnector, RcloneConnector,
    SourceKind,
};
use organize_everything::interpreter::InterpreterSuite;
use rusqlite::Connection;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

fn oe_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_oe"))
}

#[test]
fn icloud_drive_indexes_materialized_files_catalogs_evicted_placeholders_without_download_and_supports_reversible_move_undo()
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

    // Attempting to mutate an evicted placeholder via Action plan is also rejected cleanly.
    let evicted_move_target = icloud_root.join("archive").join("quarterly_report.pdf");
    let evicted_plan_res = propose_action_plan(
        &catalog,
        &[ProposedAction::move_item(
            &evicted_hits[0].locator,
            &evicted_move_target,
        )],
        &ApprovalPolicy::confirm_all(),
        Some("attempt move evicted"),
    );
    match evicted_plan_res {
        Err(ActionError::Connector(ConnectorError::CloudOnlyItem(_))) => {}
        Ok(plan) => {
            let exec_err = execute_plan(&mut catalog, &plan.id, true)
                .expect_err("executing move on evicted placeholder must fail");
            assert!(
                matches!(
                    exec_err,
                    ActionError::PreflightFailed { .. }
                        | ActionError::Connector(ConnectorError::CloudOnlyItem(_))
                ),
                "unexpected error executing evicted placeholder move: {exec_err:?}"
            );
        }
        Err(other) => panic!("unexpected error proposing evicted move: {other:?}"),
    }

    // Materialized iCloud file supports reversible in-place move + undo!
    let moved_budget = icloud_root.join("archive").join("budget_q4.md");
    let plan = propose_action_plan(
        &catalog,
        &[ProposedAction::move_item(&budget_path, &moved_budget)],
        &ApprovalPolicy::confirm_all(),
        Some("Archive iCloud budget"),
    )
    .unwrap();
    let exec = execute_plan(&mut catalog, &plan.id, true).unwrap();
    assert_eq!(exec.status, PlanStatus::Executed);
    assert!(!budget_path.exists());
    assert!(moved_budget.exists());

    // Undo restores the materialized iCloud file cleanly.
    let undone = undo_last_plan(&mut catalog).unwrap();
    assert_eq!(undone.restored_count, 1);
    assert!(budget_path.exists());
    assert!(!moved_budget.exists());
}

fn create_fixture_photos_library(library_dir: &Path) {
    let db_dir = library_dir.join("database");
    let orig_a = library_dir.join("originals").join("A");
    let deriv_b = library_dir.join("resources").join("derivatives").join("B");
    std::fs::create_dir_all(&db_dir).unwrap();
    std::fs::create_dir_all(&orig_a).unwrap();
    std::fs::create_dir_all(&deriv_b).unwrap();

    let png_fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/receipt_sample.png");
    std::fs::copy(
        &png_fixture,
        orig_a.join("A1B2C3D4-E5F6-4789-ABCD-0123456789AB.png"),
    )
    .unwrap();
    std::fs::copy(
        &png_fixture,
        deriv_b.join("B2C3D4E5-F6A7-4890-BCDE-112233445566_1_105_c.png"),
    )
    .unwrap();

    let db_path = db_dir.join("Photos.sqlite");
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(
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
            (1, 1, 'cafe_receipt.png', 12345),
            (2, 2, 'whiteboard_preview.heic', 54321),
            (3, 3, 'kyoto_sunset_clip.mov', 9876543),
            (4, 4, 'deleted_photo.jpg', 1111);

        INSERT INTO ZASSET (Z_PK, ZUUID, ZDIRECTORY, ZFILENAME, ZKIND, ZDATECREATED, ZTRASHEDSTATE, ZADDITIONALATTRIBUTES)
        VALUES
            (1, 'A1B2C3D4-E5F6-4789-ABCD-0123456789AB', 'A', 'A1B2C3D4-E5F6-4789-ABCD-0123456789AB.png', 0, 760000000.0, 0, 1),
            (2, 'B2C3D4E5-F6A7-4890-BCDE-112233445566', 'B', 'B2C3D4E5-F6A7-4890-BCDE-112233445566.heic', 0, 760001000.0, 0, 2),
            (3, 'C3D4E5F6-A7B8-4901-CDEF-223344556677', 'C', 'C3D4E5F6-A7B8-4901-CDEF-223344556677.mov', 1, 760002000.0, 0, 3),
            (4, 'D4E5F6A7-B8C9-4012-DEF0-334455667788', 'D', 'D4E5F6A7-B8C9-4012-DEF0-334455667788.jpg', 0, 760003000.0, 1, 4);
        "#,
    )
    .unwrap();
}

#[test]
fn apple_photos_reads_photos_sqlite_indexes_with_ocr_and_refuses_in_library_mutation() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let library_dir = tmp.path().join("TestPhotos.photoslibrary");
    create_fixture_photos_library(&library_dir);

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

    // In-library mutation (rename or move) MUST be refused explicitly!
    let rename_err = propose_action_plan(
        &catalog,
        &[ProposedAction::rename(expected_locator, "renamed_receipt.png").unwrap()],
        &ApprovalPolicy::confirm_all(),
        Some("illegal photos rename"),
    )
    .expect_err("renaming inside .photoslibrary must be rejected");
    assert!(
        matches!(
            rename_err,
            ActionError::Connector(ConnectorError::UnsupportedMutation(_))
        ),
        "expected UnsupportedMutation for Photos rename, got: {rename_err:?}"
    );

    let move_err = propose_action_plan(
        &catalog,
        &[ProposedAction::move_item(
            expected_locator,
            tmp.path().join("moved_out.png"),
        )],
        &ApprovalPolicy::confirm_all(),
        Some("illegal photos move"),
    )
    .expect_err("moving out of .photoslibrary must be rejected");
    assert!(
        matches!(
            move_err,
            ActionError::Connector(ConnectorError::UnsupportedMutation(_))
        ),
        "expected UnsupportedMutation for Photos move, got: {move_err:?}"
    );

    // Original file inside .photoslibrary remains completely untouched.
    assert!(
        library_dir
            .join("originals/A/A1B2C3D4-E5F6-4789-ABCD-0123456789AB.png")
            .is_file()
    );

    // Safe reversible copy-out/export Action to a local folder succeeds and can be undone!
    let export_target = tmp.path().join("exports").join("cafe_receipt.png");
    let export_plan = propose_action_plan(
        &catalog,
        &[ProposedAction::export(expected_locator, &export_target)],
        &ApprovalPolicy::confirm_all(),
        Some("Export receipt from Apple Photos"),
    )
    .unwrap();
    assert_eq!(export_plan.actions[0].kind, ActionKind::Export);
    let exec = execute_plan(&mut catalog, &export_plan.id, true).unwrap();
    assert_eq!(exec.status, PlanStatus::Executed);
    assert!(export_target.is_file());
    assert!(
        library_dir
            .join("originals/A/A1B2C3D4-E5F6-4789-ABCD-0123456789AB.png")
            .is_file(),
        "original inside .photoslibrary must remain intact after export"
    );

    // Undo cleanly removes the exported copy while leaving .photoslibrary untouched.
    let undone = undo_last_plan(&mut catalog).unwrap();
    assert_eq!(undone.restored_count, 1);
    assert!(!export_target.exists());
    assert!(
        library_dir
            .join("originals/A/A1B2C3D4-E5F6-4789-ABCD-0123456789AB.png")
            .is_file()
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
        let inspected = photos_conn.inspect(&loc).unwrap();
        assert_eq!(inspected.size_bytes, item.size_bytes);
        assert_eq!(inspected.modified_ns, item.modified_ns);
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

def cmd_moveto(args):
    positional = [a for a in args if not a.startswith("-")]
    src_spec, dst_spec = positional[0], positional[1]
    src = resolve_spec(src_spec)
    dst = resolve_spec(dst_spec)
    log_trace({{"cmd": "moveto", "src": src_spec, "dst": dst_spec}})
    if not os.path.isfile(src):
        sys.stderr.write(f"source not found: {{src_spec}}\n")
        sys.exit(3)
    if os.path.exists(src + ".fail_moveto"):
        sys.stderr.write(f"simulated transient moveto failure for {{src_spec}}\n")
        sys.exit(1)
    parent = os.path.dirname(dst)
    if parent:
        os.makedirs(parent, exist_ok=True)
    shutil.move(src, dst)

def main():
    if len(sys.argv) < 2:
        sys.exit(2)
    sub = sys.argv[1]
    rest = sys.argv[2:]
    if sub == "lsjson":
        cmd_lsjson(rest)
    elif sub == "copyto":
        cmd_copyto(rest)
    elif sub == "moveto":
        cmd_moveto(rest)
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
fn rclone_connector_indexes_without_retained_copies_supports_unified_search_peek_and_reversible_cross_source_move()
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

    // 4. Within-remote reversible move + undo (`rclone moveto`).
    let remote_reorg = "rclone://gdrive/Documents/organized/cloud_brief_v2.md";
    let reorg_plan = propose_action_plan(
        &catalog,
        &[ProposedAction::move_item(&cloud_hit.locator, remote_reorg)],
        &ApprovalPolicy::confirm_all(),
        Some("Reorganize inside Google Drive"),
    )
    .unwrap();
    let reorg_exec = execute_plan(&mut catalog, &reorg_plan.id, true).unwrap();
    assert_eq!(reorg_exec.status, PlanStatus::Executed);
    assert!(!remote_brief.exists());
    assert!(gdrive_docs.join("organized/cloud_brief_v2.md").is_file());

    let reorg_undo = undo_last_plan(&mut catalog).unwrap();
    assert_eq!(reorg_undo.restored_count, 1);
    assert!(remote_brief.is_file());
    assert!(!gdrive_docs.join("organized/cloud_brief_v2.md").exists());

    // 5. Cross-Source reversible move (Google Drive remote -> local Mac) + `undo` (local Mac -> Google Drive)!
    let local_dest = local_dir.join("pulled").join("cloud_brief.md");
    let pull_plan = propose_action_plan(
        &catalog,
        &[ProposedAction::move_item(&cloud_hit.locator, &local_dest)],
        &ApprovalPolicy::confirm_all(),
        Some("Pull cloud brief onto local Mac"),
    )
    .unwrap();
    let pull_exec = execute_plan(&mut catalog, &pull_plan.id, true).unwrap();
    assert_eq!(pull_exec.status, PlanStatus::Executed);
    assert!(!remote_brief.exists(), "source should be moved off remote");
    assert!(
        local_dest.is_file(),
        "destination should exist on local Mac"
    );

    // Catalog immediately reflects the new local Mac locator & Source!
    let after_pull_hits = catalog
        .search(&SearchQuery::new("Google Drive Documents"))
        .unwrap();
    assert_eq!(after_pull_hits.len(), 1);
    assert_eq!(after_pull_hits[0].source_name, "local-mac");
    assert!(
        after_pull_hits[0]
            .locator
            .ends_with("pulled/cloud_brief.md")
    );

    // Undo restores the Item BACK to the Google Drive remote and removes the local file!
    let pull_undo = undo_last_plan(&mut catalog).unwrap();
    assert_eq!(pull_undo.restored_count, 1);
    assert!(
        remote_brief.is_file(),
        "undo must restore file back to Google Drive remote"
    );
    assert!(
        !local_dest.exists(),
        "undo must move file off local Mac back to remote"
    );

    // Catalog is restored back to `gdrive` + `rclone://...` locator!
    let after_undo_hits = catalog
        .search(&SearchQuery::new("Google Drive Documents"))
        .unwrap();
    assert_eq!(after_undo_hits.len(), 1);
    assert_eq!(after_undo_hits[0].source_name, "gdrive");
    assert_eq!(
        after_undo_hits[0].locator,
        "rclone://gdrive/Documents/cloud_brief.md"
    );

    let journal = list_action_journal(&catalog, Some(&pull_plan.id)).unwrap();
    assert_eq!(
        journal.len(),
        2,
        "expected executed + reversal entries in action_journal"
    );
    assert!(journal[0].reversed);
    assert_eq!(journal[1].status, "reversal");
}

#[test]
fn oe_cli_supports_icloud_apple_photos_and_rclone_sources_end_to_end() {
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
        let out = oe_bin()
            .env("OE_RCLONE_BIN", &fake_rclone)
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
            "oe source add --kind {kind} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let parsed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(parsed["name"], name);
        assert_eq!(parsed["kind"], expected_kind);
    }

    // 2. Sync all Sources via CLI.
    let sync_out = oe_bin()
        .env("OE_RCLONE_BIN", &fake_rclone)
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
        "oe sync failed: {}",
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
    let search_out = oe_bin()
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
        "oe search failed: {}",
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
    let ocr_search_out = oe_bin()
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
        let peek_out = oe_bin()
            .env("OE_RCLONE_BIN", &fake_rclone)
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
            "oe peek {loc} failed: {}",
            String::from_utf8_lossy(&peek_out.stderr)
        );
        let peeked: serde_json::Value = serde_json::from_slice(&peek_out.stdout).unwrap();
        assert_eq!(peeked["locator"], loc);
        assert!(!peeked["excerpts"].as_array().unwrap().is_empty());
    }

    // 5. CLI refuses mutating inside Apple Photos.
    let bad_photos_plan = oe_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "plan",
            "propose",
            "--rename",
            photos_loc,
            "illegal.png",
        ])
        .output()
        .unwrap();
    assert!(
        !bad_photos_plan.status.success(),
        "expected CLI to refuse renaming Apple Photos item"
    );

    // 6. CLI cross-Source plan propose -> execute -> undo (Google Drive -> local Mac -> Google Drive)!
    let local_dest = local_dir.join("from_gdrive").join("gdrive_note.md");
    let propose_out = oe_bin()
        .env("OE_RCLONE_BIN", &fake_rclone)
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--json",
            "plan",
            "propose",
            "--move",
            gdrive_loc,
            local_dest.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        propose_out.status.success(),
        "oe plan propose failed: {}",
        String::from_utf8_lossy(&propose_out.stderr)
    );
    let plan: serde_json::Value = serde_json::from_slice(&propose_out.stdout).unwrap();
    let plan_id = plan["id"].as_str().unwrap();

    let exec_out = oe_bin()
        .env("OE_RCLONE_BIN", &fake_rclone)
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--json",
            "plan",
            "execute",
            plan_id,
            "--yes",
        ])
        .output()
        .unwrap();
    assert!(
        exec_out.status.success(),
        "oe plan execute failed: {}",
        String::from_utf8_lossy(&exec_out.stderr)
    );
    assert!(local_dest.is_file());
    assert!(!remote_note.exists());

    let undo_out = oe_bin()
        .env("OE_RCLONE_BIN", &fake_rclone)
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--json",
            "undo",
        ])
        .output()
        .unwrap();
    assert!(
        undo_out.status.success(),
        "oe undo failed: {}",
        String::from_utf8_lossy(&undo_out.stderr)
    );
    assert!(!local_dest.exists());
    assert!(remote_note.is_file());
}

#[test]
fn mid_plan_rclone_failure_commits_already_moved_item_to_catalog_and_journal_for_undo() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let remotes_root = tmp.path().join("fake_remotes");
    let gdrive_docs = remotes_root.join("gdrive").join("Documents");
    let fake_rclone = tmp.path().join("fake_rclone");
    let trace_log = tmp.path().join("mid_plan_trace.jsonl");
    std::fs::create_dir_all(&gdrive_docs).unwrap();

    let first_file = gdrive_docs.join("first_ok.md");
    let second_file = gdrive_docs.join("second_boom.md");
    std::fs::write(&first_file, "First document succeeds during mid-plan test").unwrap();
    std::fs::write(&second_file, "Second document fails during mid-plan moveto").unwrap();
    // Sidecar marker (ignored by scanner) telling fake rclone to fail moveto on second_boom.md.
    std::fs::write(gdrive_docs.join("second_boom.md.fail_moveto"), b"fail").unwrap();

    write_fake_rclone_script(&fake_rclone, &remotes_root, &trace_log);

    let mut catalog = Catalog::open(&catalog_path)
        .unwrap()
        .with_rclone_bin(&fake_rclone);
    catalog
        .register_source(SourceKind::Rclone, "gdrive:Documents", Some("gdrive"))
        .unwrap();
    catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();

    let plan = propose_action_plan(
        &catalog,
        &[
            ProposedAction::move_item(
                "rclone://gdrive/Documents/first_ok.md",
                "rclone://gdrive/Documents/sorted/first_ok.md",
            ),
            ProposedAction::move_item(
                "rclone://gdrive/Documents/second_boom.md",
                "rclone://gdrive/Documents/sorted/second_boom.md",
            ),
        ],
        &ApprovalPolicy::confirm_all(),
        Some("Two-item plan with mid-plan failure"),
    )
    .unwrap();

    let err = execute_plan(&mut catalog, &plan.id, true)
        .expect_err("second action moveto failure must return error");
    assert!(
        matches!(
            err,
            ActionError::Connector(ConnectorError::CommandFailed { .. })
        ),
        "expected CommandFailed, got: {err:?}"
    );

    // First item ALREADY moved on remote — it MUST be recorded in action_journal AND updated in Catalog!
    assert!(!first_file.exists());
    assert!(gdrive_docs.join("sorted/first_ok.md").is_file());
    assert!(second_file.is_file());

    let journal = list_action_journal(&catalog, Some(&plan.id)).unwrap();
    assert_eq!(
        journal.len(),
        1,
        "already-moved first action must be durably journaled immediately: {journal:?}"
    );
    assert_eq!(
        journal[0].after_locator,
        "rclone://gdrive/Documents/sorted/first_ok.md"
    );

    let search_hits = catalog
        .search(&SearchQuery::new("First document succeeds"))
        .unwrap();
    assert_eq!(search_hits.len(), 1);
    assert_eq!(
        search_hits[0].locator,
        "rclone://gdrive/Documents/sorted/first_ok.md"
    );

    // Owner can cleanly undo the already-executed first action via undo_last_plan!
    let undone = undo_last_plan(&mut catalog).unwrap();
    assert_eq!(undone.restored_count, 1);
    assert!(first_file.is_file());
    assert!(!gdrive_docs.join("sorted/first_ok.md").exists());
}

#[test]
fn undo_refuses_evicted_icloud_placeholder_without_touching_it() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let icloud_root = tmp.path().join("CloudDocs");
    std::fs::create_dir_all(&icloud_root).unwrap();

    let doc_path = icloud_root.join("report.md");
    std::fs::write(&doc_path, "Quarterly iCloud report").unwrap();

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_source(
            SourceKind::IcloudDrive,
            icloud_root.to_str().unwrap(),
            Some("icloud-docs"),
        )
        .unwrap();
    catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();

    // Move to a path that later looks like an evicted `.name.icloud` placeholder.
    let placeholder_dest = icloud_root.join(".report.md.icloud");
    let plan = propose_action_plan(
        &catalog,
        &[ProposedAction::move_item(&doc_path, &placeholder_dest)],
        &ApprovalPolicy::confirm_all(),
        Some("Simulate evicted destination before undo"),
    )
    .unwrap();
    execute_plan(&mut catalog, &plan.id, true).unwrap();
    assert!(placeholder_dest.is_file());

    // Attempting to undo an evicted `.icloud` placeholder MUST refuse cleanly and leave it untouched!
    let undo_err = undo_last_plan(&mut catalog)
        .expect_err("undo must refuse to move an evicted iCloud placeholder");
    assert!(
        matches!(
            undo_err,
            ActionError::UndoConflict { .. }
                | ActionError::Connector(ConnectorError::CloudOnlyItem(_))
        ),
        "expected UndoConflict or CloudOnlyItem, got: {undo_err:?}"
    );
    assert!(
        placeholder_dest.is_file(),
        "evicted placeholder must remain untouched"
    );
    assert!(!doc_path.exists());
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

    let snap = conn.inspect("rclone://gdrive/Documents/spec.md").unwrap();
    assert_eq!(
        Some(snap.content_hash.as_str()),
        scanned[0].content_hash_hint.as_deref()
    );

    let traces = read_trace_entries(&trace_log);
    let lsjson_calls: Vec<&serde_json::Value> =
        traces.iter().filter(|e| e["cmd"] == "lsjson").collect();
    assert!(
        lsjson_calls.len() >= 2,
        "expected lsjson calls for scan + inspect, got: {lsjson_calls:?}"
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
        "inspect() must not fall back to full-file copyto download when lsjson --hash returns sha256"
    );
}
