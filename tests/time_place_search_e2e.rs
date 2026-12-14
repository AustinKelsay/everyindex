//! Synthetic E2E coverage for Hill Climb #5: natural-language & explicit time/place search,
//! offline Apple Photos reverse-location & capture-date extraction, JPEG EXIF capture/GPS
//! probing, date boundaries, ambiguous mentions, and missing-metadata fallbacks.

use everyindex::catalog::{Catalog, MediaFilter, PeekRequest, SearchQuery, parse_date_bound};
use everyindex::connector::ItemMediaKind;
use everyindex::interpreter::{InterpreterSuite, parse_iso8601_to_unix_ns};
use everyindex::mcp::McpServer;
use rusqlite::Connection;
use serde_json::json;
use tempfile::TempDir;

const CORE_DATA_EPOCH_OFFSET_SECS: f64 = 978_307_200.0;

fn unix_secs_to_core_data(unix_secs: i64) -> f64 {
    unix_secs as f64 - CORE_DATA_EPOCH_OFFSET_SECS
}

/// Builds a synthetic JPEG carrying an APP1 EXIF `DateTimeOriginal` and GPS coordinates.
fn synthetic_exif_jpeg(
    date_str: &str,
    lat_deg: u32,
    lat_ref: &str,
    lon_deg: u32,
    lon_ref: &str,
) -> Vec<u8> {
    let mut tiff = Vec::new();
    tiff.extend_from_slice(b"II\x2A\x00");
    tiff.extend_from_slice(&8u32.to_le_bytes());

    let ifd0_off = 8usize;
    let exif_ifd_off = ifd0_off + 2 + 2 * 12 + 4;
    let gps_ifd_off = exif_ifd_off + 2 + 12 + 4;
    let data_start = gps_ifd_off + 2 + 4 * 12 + 4;
    let mut date_bytes = date_str.as_bytes().to_vec();
    date_bytes.push(0);
    let date_off = data_start;
    let lat_off = date_off + date_bytes.len();
    let lon_off = lat_off + 24;

    tiff.extend_from_slice(&2u16.to_le_bytes());
    tiff.extend_from_slice(&0x8769u16.to_le_bytes());
    tiff.extend_from_slice(&4u16.to_le_bytes());
    tiff.extend_from_slice(&1u32.to_le_bytes());
    tiff.extend_from_slice(&(exif_ifd_off as u32).to_le_bytes());
    tiff.extend_from_slice(&0x8825u16.to_le_bytes());
    tiff.extend_from_slice(&4u16.to_le_bytes());
    tiff.extend_from_slice(&1u32.to_le_bytes());
    tiff.extend_from_slice(&(gps_ifd_off as u32).to_le_bytes());
    tiff.extend_from_slice(&0u32.to_le_bytes());

    tiff.extend_from_slice(&1u16.to_le_bytes());
    tiff.extend_from_slice(&0x9003u16.to_le_bytes());
    tiff.extend_from_slice(&2u16.to_le_bytes());
    tiff.extend_from_slice(&(date_bytes.len() as u32).to_le_bytes());
    tiff.extend_from_slice(&(date_off as u32).to_le_bytes());
    tiff.extend_from_slice(&0u32.to_le_bytes());

    tiff.extend_from_slice(&4u16.to_le_bytes());
    tiff.extend_from_slice(&0x0001u16.to_le_bytes());
    tiff.extend_from_slice(&2u16.to_le_bytes());
    tiff.extend_from_slice(&2u32.to_le_bytes());
    tiff.extend_from_slice(&[lat_ref.as_bytes()[0], 0, 0, 0]);
    tiff.extend_from_slice(&0x0002u16.to_le_bytes());
    tiff.extend_from_slice(&5u16.to_le_bytes());
    tiff.extend_from_slice(&3u32.to_le_bytes());
    tiff.extend_from_slice(&(lat_off as u32).to_le_bytes());
    tiff.extend_from_slice(&0x0003u16.to_le_bytes());
    tiff.extend_from_slice(&2u16.to_le_bytes());
    tiff.extend_from_slice(&2u32.to_le_bytes());
    tiff.extend_from_slice(&[lon_ref.as_bytes()[0], 0, 0, 0]);
    tiff.extend_from_slice(&0x0004u16.to_le_bytes());
    tiff.extend_from_slice(&5u16.to_le_bytes());
    tiff.extend_from_slice(&3u32.to_le_bytes());
    tiff.extend_from_slice(&(lon_off as u32).to_le_bytes());
    tiff.extend_from_slice(&0u32.to_le_bytes());

    tiff.extend_from_slice(&date_bytes);
    for (n, d) in [(lat_deg, 1u32), (0, 1), (0, 1)] {
        tiff.extend_from_slice(&n.to_le_bytes());
        tiff.extend_from_slice(&d.to_le_bytes());
    }
    for (n, d) in [(lon_deg, 1u32), (0, 1), (0, 1)] {
        tiff.extend_from_slice(&n.to_le_bytes());
        tiff.extend_from_slice(&d.to_le_bytes());
    }

    const VALID_16X16_JPEG_BODY: &[u8] = &[
        0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00, 0x01, 0x00,
        0x01, 0x00, 0x00, 0xFF, 0xDB, 0x00, 0x43, 0x00, 0x10, 0x0B, 0x0C, 0x0E, 0x0C, 0x0A, 0x10,
        0x0E, 0x0D, 0x0E, 0x12, 0x11, 0x10, 0x13, 0x18, 0x28, 0x1A, 0x18, 0x16, 0x16, 0x18, 0x31,
        0x23, 0x25, 0x1D, 0x28, 0x3A, 0x33, 0x3D, 0x3C, 0x39, 0x33, 0x38, 0x37, 0x40, 0x48, 0x5C,
        0x4E, 0x40, 0x44, 0x57, 0x45, 0x37, 0x38, 0x50, 0x6D, 0x51, 0x57, 0x5F, 0x62, 0x67, 0x68,
        0x67, 0x3E, 0x4D, 0x71, 0x79, 0x70, 0x64, 0x78, 0x5C, 0x65, 0x67, 0x63, 0xFF, 0xDB, 0x00,
        0x43, 0x01, 0x11, 0x12, 0x12, 0x18, 0x15, 0x18, 0x2F, 0x1A, 0x1A, 0x2F, 0x63, 0x42, 0x38,
        0x42, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63,
        0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63,
        0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0x63,
        0x63, 0x63, 0x63, 0x63, 0x63, 0x63, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00, 0x10, 0x00, 0x10,
        0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01, 0xFF, 0xC4, 0x00, 0x1F, 0x00,
        0x00, 0x01, 0x05, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0xFF, 0xC4,
        0x00, 0xB5, 0x10, 0x00, 0x02, 0x01, 0x03, 0x03, 0x02, 0x04, 0x03, 0x05, 0x05, 0x04, 0x04,
        0x00, 0x00, 0x01, 0x7D, 0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41,
        0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xA1, 0x08, 0x23, 0x42,
        0xB1, 0xC1, 0x15, 0x52, 0xD1, 0xF0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0A, 0x16, 0x17,
        0x18, 0x19, 0x1A, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2A, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39,
        0x3A, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4A, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58,
        0x59, 0x5A, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6A, 0x73, 0x74, 0x75, 0x76, 0x77,
        0x78, 0x79, 0x7A, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8A, 0x92, 0x93, 0x94, 0x95,
        0x96, 0x97, 0x98, 0x99, 0x9A, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7, 0xA8, 0xA9, 0xAA, 0xB2,
        0xB3, 0xB4, 0xB5, 0xB6, 0xB7, 0xB8, 0xB9, 0xBA, 0xC2, 0xC3, 0xC4, 0xC5, 0xC6, 0xC7, 0xC8,
        0xC9, 0xCA, 0xD2, 0xD3, 0xD4, 0xD5, 0xD6, 0xD7, 0xD8, 0xD9, 0xDA, 0xE1, 0xE2, 0xE3, 0xE4,
        0xE5, 0xE6, 0xE7, 0xE8, 0xE9, 0xEA, 0xF1, 0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF7, 0xF8, 0xF9,
        0xFA, 0xFF, 0xC4, 0x00, 0x1F, 0x01, 0x00, 0x03, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
        0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
        0x08, 0x09, 0x0A, 0x0B, 0xFF, 0xC4, 0x00, 0xB5, 0x11, 0x00, 0x02, 0x01, 0x02, 0x04, 0x04,
        0x03, 0x04, 0x07, 0x05, 0x04, 0x04, 0x00, 0x01, 0x02, 0x77, 0x00, 0x01, 0x02, 0x03, 0x11,
        0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71, 0x13, 0x22, 0x32, 0x81,
        0x08, 0x14, 0x42, 0x91, 0xA1, 0xB1, 0xC1, 0x09, 0x23, 0x33, 0x52, 0xF0, 0x15, 0x62, 0x72,
        0xD1, 0x0A, 0x16, 0x24, 0x34, 0xE1, 0x25, 0xF1, 0x17, 0x18, 0x19, 0x1A, 0x26, 0x27, 0x28,
        0x29, 0x2A, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
        0x4A, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5A, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68,
        0x69, 0x6A, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7A, 0x82, 0x83, 0x84, 0x85, 0x86,
        0x87, 0x88, 0x89, 0x8A, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9A, 0xA2, 0xA3,
        0xA4, 0xA5, 0xA6, 0xA7, 0xA8, 0xA9, 0xAA, 0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB7, 0xB8, 0xB9,
        0xBA, 0xC2, 0xC3, 0xC4, 0xC5, 0xC6, 0xC7, 0xC8, 0xC9, 0xCA, 0xD2, 0xD3, 0xD4, 0xD5, 0xD6,
        0xD7, 0xD8, 0xD9, 0xDA, 0xE2, 0xE3, 0xE4, 0xE5, 0xE6, 0xE7, 0xE8, 0xE9, 0xEA, 0xF2, 0xF3,
        0xF4, 0xF5, 0xF6, 0xF7, 0xF8, 0xF9, 0xFA, 0xFF, 0xDA, 0x00, 0x0C, 0x03, 0x01, 0x00, 0x02,
        0x11, 0x03, 0x11, 0x00, 0x3F, 0x00, 0xBB, 0x45, 0x14, 0x57, 0x69, 0xC8, 0x7F, 0xFF, 0xD9,
    ];

    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
    let seg_len = (2 + 6 + tiff.len()) as u16;
    jpeg.extend_from_slice(&seg_len.to_be_bytes());
    jpeg.extend_from_slice(b"Exif\0\0");
    jpeg.extend_from_slice(&tiff);
    jpeg.extend_from_slice(VALID_16X16_JPEG_BODY);
    jpeg
}

#[test]
fn apple_photos_capture_date_and_place_support_explicit_and_nl_search() {
    let tmp = TempDir::new().unwrap();
    let lib = tmp.path().join("Trips.photoslibrary");
    std::fs::create_dir_all(lib.join("database")).unwrap();

    let conn = Connection::open(lib.join("database/Photos.sqlite")).unwrap();
    let mar_2025 = parse_iso8601_to_unix_ns("2025-03-15T14:00:00Z").unwrap() / 1_000_000_000;
    let oct_31_end = parse_iso8601_to_unix_ns("2025-10-31T23:59:59Z").unwrap() / 1_000_000_000;
    let nov_01_start = parse_iso8601_to_unix_ns("2025-11-01T00:00:00Z").unwrap() / 1_000_000_000;
    let feb_leap = parse_iso8601_to_unix_ns("2024-02-29T12:00:00Z").unwrap() / 1_000_000_000;

    conn.execute_batch(&format!(
        r#"
        CREATE TABLE ZMOMENT (Z_PK INTEGER PRIMARY KEY, ZTITLE TEXT);
        CREATE TABLE ZADDITIONALASSETATTRIBUTES (
            Z_PK INTEGER PRIMARY KEY,
            ZORIGINALFILENAME TEXT,
            ZORIGINALFILESIZE INTEGER,
            ZREVERSELOCATIONDATA BLOB
        );
        CREATE TABLE ZASSET (
            Z_PK INTEGER PRIMARY KEY,
            ZUUID TEXT NOT NULL,
            ZDIRECTORY TEXT,
            ZFILENAME TEXT,
            ZKIND INTEGER,
            ZDATECREATED REAL,
            ZWIDTH INTEGER,
            ZHEIGHT INTEGER,
            ZDURATION REAL,
            ZLATITUDE REAL,
            ZLONGITUDE REAL,
            ZADDITIONALATTRIBUTES INTEGER,
            ZMOMENT INTEGER,
            ZTRASHEDSTATE INTEGER DEFAULT 0
        );
        INSERT INTO ZMOMENT VALUES
            (1, 'Austin, Texas'),
            (2, 'San Francisco, California'),
            (3, 'Tokyo, Japan');
        INSERT INTO ZADDITIONALASSETATTRIBUTES VALUES
            (1, 'austin_march.jpg', 1000, NULL),
            (2, 'sf_oct31.jpg', 1000, NULL),
            (3, 'sf_nov01.jpg', 1000, NULL),
            (4, 'tokyo_leap.mov', 2000, NULL),
            (5, 'no_location.jpg', 1000, NULL);
        INSERT INTO ZASSET VALUES
            (1, 'A1111111-1111-1111-1111-111111111111', 'A', 'austin_march.jpg', 0, {}, 4032, 3024, 0.0, 30.2672, -97.7431, 1, 1, 0),
            (2, 'A2222222-2222-2222-2222-222222222222', 'A', 'sf_oct31.jpg',     0, {}, 4032, 3024, 0.0, 37.7749, -122.4194, 2, 2, 0),
            (3, 'A3333333-3333-3333-3333-333333333333', 'A', 'sf_nov01.jpg',     0, {}, 4032, 3024, 0.0, 37.7749, -122.4194, 3, 2, 0),
            (4, 'A4444444-4444-4444-4444-444444444444', 'A', 'tokyo_leap.mov',   1, {}, 1920, 1080, 9.5, 35.6762, 139.6503, 4, 3, 0),
            (5, 'A5555555-5555-5555-5555-555555555555', 'A', 'no_location.jpg',  0, {}, 2000, 1500, 0.0, -180.0, -180.0, 5, NULL, 0);
        "#,
        unix_secs_to_core_data(mar_2025),
        unix_secs_to_core_data(oct_31_end),
        unix_secs_to_core_data(nov_01_start),
        unix_secs_to_core_data(feb_leap),
        unix_secs_to_core_data(mar_2025),
    ))
    .unwrap();
    drop(conn);

    let mut catalog = Catalog::open(tmp.path().join("catalog.sqlite")).unwrap();
    let src = catalog
        .register_apple_photos_source(&lib, Some("trips"))
        .unwrap();
    let report = catalog
        .sync_source(&src.name, &InterpreterSuite::native())
        .unwrap();
    assert_eq!(report.indexed, 5);

    // 1. Peek exposes captured_at_ns, coordinates, and place_name (filtering -180 sentinel).
    let austin_peek = catalog
        .peek(&PeekRequest::new(
            "photos://Trips/A1111111-1111-1111-1111-111111111111",
        ))
        .unwrap();
    let media = austin_peek.media.expect("media_facts populated");
    assert_eq!(media.place_name.as_deref(), Some("Austin, Texas"));
    assert!(media.captured_at_ns.is_some());
    assert!(media.summary().contains("2025-03-15"));
    assert!(media.summary().contains("Austin, Texas"));

    let noloc_peek = catalog
        .peek(&PeekRequest::new(
            "photos://Trips/A5555555-5555-5555-5555-555555555555",
        ))
        .unwrap();
    let noloc_media = noloc_peek.media.unwrap();
    assert_eq!(noloc_media.latitude, None);
    assert_eq!(noloc_media.longitude, None);
    assert_eq!(noloc_media.place_name, None);

    // 2. Exact date boundary: Oct 31 23:59:59 is in Oct 2025; Nov 01 00:00:00 is excluded.
    let now_secs = parse_iso8601_to_unix_ns("2026-12-12T00:00:00Z").unwrap() / 1_000_000_000;
    let oct_only = catalog
        .search(&SearchQuery::from_media_filter(MediaFilter {
            created_after_ns: parse_date_bound("2025-10-01", now_secs),
            created_before_ns: parse_date_bound("2025-11-01", now_secs),
            ..MediaFilter::default()
        }))
        .unwrap();
    assert_eq!(oct_only.len(), 1);
    assert_eq!(oct_only[0].relative_path, "sf_oct31.jpg");

    // 3. Natural-language pure time + grounded place query ("photos in Austin from March 2025").
    let nl_austin = catalog
        .search(&SearchQuery::new("photos in Austin from March 2025"))
        .unwrap();
    assert_eq!(nl_austin.len(), 1);
    assert_eq!(nl_austin[0].relative_path, "austin_march.jpg");

    // 4. Multi-word place + explicit month boundary ("photos in San Francisco from November 2025").
    let nl_sf = catalog
        .search(&SearchQuery::new(
            "photos in San Francisco from November 2025",
        ))
        .unwrap();
    assert_eq!(nl_sf.len(), 1);
    assert_eq!(nl_sf[0].relative_path, "sf_nov01.jpg");

    // 5. Leap-day video in Tokyo ("videos in Tokyo from 2024").
    let nl_tokyo = catalog
        .search(&SearchQuery::new("videos in Tokyo from 2024"))
        .unwrap();
    assert_eq!(nl_tokyo.len(), 1);
    assert_eq!(nl_tokyo[0].relative_path, "tokyo_leap.mov");
    assert_eq!(nl_tokyo[0].media_kind, ItemMediaKind::Video);

    // A Photos place must not turn a literal phrase in another Source into a hard filter.
    let docs = tmp.path().join("docs");
    std::fs::create_dir(&docs).unwrap();
    std::fs::write(docs.join("agenda.txt"), "conference in Austin").unwrap();
    catalog.register_local_source(docs, Some("docs")).unwrap();
    catalog
        .sync_source("docs", &InterpreterSuite::native())
        .unwrap();
    let scoped = SearchQuery::new("conference in Austin")
        .with_source_kinds([everyindex::connector::SourceKind::LocalFolder]);
    let literal = catalog.search(&scoped).unwrap();
    assert_eq!(literal.len(), 1);
    assert_eq!(literal[0].relative_path, "agenda.txt");

    // 6. MCP `search` tool honors explicit `after`, `before`, and `place` parameters.
    let mut mcp = McpServer::new(catalog);
    let resp = mcp
        .handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "search",
                "arguments": {
                    "place": "San Francisco",
                    "after": "2025-11-01",
                    "before": "2025-12-01"
                }
            }
        }))
        .unwrap();
    let payload: serde_json::Value =
        serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let matches = payload["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0]["relative_path"], "sf_nov01.jpg");
}

#[test]
fn local_exif_capture_date_ambiguous_words_and_missing_metadata_fallback() {
    let tmp = TempDir::new().unwrap();
    let folder = tmp.path().join("docs_and_pics");
    std::fs::create_dir_all(&folder).unwrap();

    // Local JPEG with EXIF capture date in March 2023 (while filesystem mtime is "now").
    std::fs::write(
        folder.join("roadtrip.jpg"),
        synthetic_exif_jpeg("2023:03:20 09:15:00", 30, "N", 97, "W"),
    )
    .unwrap();
    // Plain text note with ambiguous words ("may", "march", "fall", "in markdown") and a
    // topical reference to "2024 tax return" whose mtime is today (no EXIF capture date).
    std::fs::write(
        folder.join("tax_notes.md"),
        "How may I march forward in fall? Notes in markdown for my 2024 tax return deduction.",
    )
    .unwrap();

    let mut catalog = Catalog::open(tmp.path().join("catalog.sqlite")).unwrap();
    let src = catalog
        .register_local_source(&folder, Some("local"))
        .unwrap();
    catalog
        .sync_source(&src.name, &InterpreterSuite::native())
        .unwrap();

    // 1. Local JPEG EXIF captured_at_ns (March 2023) is picked up by NL date query despite fresh mtime!
    let mar_2023 = catalog
        .search(&SearchQuery::new("photos from March 2023"))
        .unwrap();
    assert_eq!(mar_2023.len(), 1);
    assert_eq!(mar_2023[0].relative_path, "roadtrip.jpg");

    // 2. Ambiguous query ("how may I march forward in fall") is NOT mis-filtered.
    let ambig = catalog
        .search(&SearchQuery::new("how may I march forward in fall"))
        .unwrap();
    assert!(!ambig.is_empty());
    assert_eq!(ambig[0].relative_path, "tax_notes.md");

    // 3. Ungrounded place ("notes in markdown") is NOT mis-filtered.
    let ungrounded = catalog
        .search(&SearchQuery::new("notes in markdown"))
        .unwrap();
    assert!(!ungrounded.is_empty());
    assert_eq!(ungrounded[0].relative_path, "tax_notes.md");

    // 4. Topical date query whose file was saved later ("tax return from 2024") falls back cleanly
    //    instead of returning empty when no file timestamp matches 2024.
    let fallback = catalog
        .search(&SearchQuery::new("tax return from 2024"))
        .unwrap();
    assert!(!fallback.is_empty());
    assert_eq!(fallback[0].relative_path, "tax_notes.md");

    // 5. Explicit `--place` on items with missing place metadata stays strictly empty (never guesses).
    let strict_place = catalog
        .search(&SearchQuery::from_media_filter(MediaFilter {
            place: Some("Austin".to_string()),
            ..MediaFilter::default()
        }))
        .unwrap();
    assert!(strict_place.is_empty());
}
