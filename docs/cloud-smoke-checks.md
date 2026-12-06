# Manual Cloud Connector Smoke Checks

Automated tests cover iCloud Drive, Apple Photos, and `rclone` Connectors using local fixtures and a deterministic fake `rclone` binary. Before tagging a release or trusting a new macOS/rclone version with live data, run these short manual smoke checks against dedicated test folders so real Apple FileProvider flags, macOS Photos TCC permissions, and live Google Drive `rclone` APIs are verified end to end.

> **Privacy boundary (ADR 0006):** All commands below run 100% locally on your Mac. The **Catalog** stores only **Item** locators, **Segment** timestamps, and **Interpretations**—never copies of source files (ADR 0002). Use a disposable Catalog file (`$OE_CATALOG` below) so your primary Catalog stays clean.

## Prerequisites

- Built binary: `cargo build --release` (or invoke `cargo run -- ...`).
- Use an isolated Catalog path for every check:
  ```bash
  export OE_CATALOG=/tmp/oe-cloud-smoke.sqlite
  rm -f "$OE_CATALOG" "$OE_CATALOG-wal" "$OE_CATALOG-shm"
  ```

---

## 1. macOS iCloud Drive (`--kind icloud-drive`)

Goal: Verify materialized files index and move/undo cleanly, while evicted (`SF_DATALESS` / `.<name>.icloud`) placeholders are cataloged without triggering an iCloud download and refused on mutation.

1. Create a small scratch subfolder inside iCloud Drive:
   ```bash
   ICLOUD_TEST="$HOME/Library/Mobile Documents/com~apple~CloudDocs/oe-smoke-test"
   mkdir -p "$ICLOUD_TEST/archive"
   printf "iCloud smoke test: orbital telemetry note\n" > "$ICLOUD_TEST/note.md"
   ```
2. Optional (evicted placeholder check): Place a second test file (e.g., `evicted.pdf`) in `$ICLOUD_TEST`, wait for iCloud sync to upload it, then right-click in Finder -> **Remove Download** (or run `brctl evict "$ICLOUD_TEST/evicted.pdf"`). Confirm `ls -laO "$ICLOUD_TEST"` shows `dataless` or `.evicted.pdf.icloud`.
3. Register and sync:
   ```bash
   oe source add "$ICLOUD_TEST" --kind icloud-drive --name icloud-smoke
   oe sync --source icloud-smoke
   ```
   - **Verify:** `note.md` is indexed with zero errors. If you created an evicted file, verify it was NOT downloaded (`ls -laO "$ICLOUD_TEST"` still shows `dataless`/`.icloud`) and appears in `oe search "evicted"` with a `cloud_only` summary.
4. Test reversible move + undo on the materialized file:
   ```bash
   PLAN_ID=$(oe --json plan propose \
     --move "$ICLOUD_TEST/note.md" "$ICLOUD_TEST/archive/note.md" \
     | jq -r '.id')
   oe plan execute "$PLAN_ID" --yes
   oe search "orbital telemetry"
   oe undo --plan "$PLAN_ID"
   ```
   - **Verify:** `note.md` moves to `archive/note.md`, search updates immediately, and `oe undo` restores `$ICLOUD_TEST/note.md`.
5. If you created an evicted placeholder, confirm mutation is refused:
   ```bash
   oe plan propose --move "$ICLOUD_TEST/.evicted.pdf.icloud" "$ICLOUD_TEST/archive/evicted.pdf"
   ```
   - **Verify:** Command exits non-zero with a `cloud-only` error and does not trigger a download.

---

## 2. macOS Apple Photos (`--kind apple-photos`)

Goal: Verify read-only `Photos.sqlite` indexing, OCR/keyframe peek, refusal of in-library mutation, and reversible `--export` + `undo`.

> **macOS permission note:** Reading `~/Pictures/Photos Library.photoslibrary/database/Photos.sqlite` requires your terminal app to have **Full Disk Access** (or Photos Library access) in System Settings -> Privacy & Security.

1. Register and sync (use a dedicated small test `.photoslibrary` if you want a fast run, or omit `<ROOT>` to use the default library):
   ```bash
   oe source add "$HOME/Pictures/Photos Library.photoslibrary" --kind apple-photos --name photos-smoke
   oe sync --source photos-smoke
   ```
   - **Verify:** Sync completes without modifying any file inside `.photoslibrary` (`Photos.sqlite` is opened `SQLITE_OPEN_READ_ONLY`).
   - **Verify (iCloud-optimized libraries):** The sync report shows zero errors for videos that have only `.THM`/`.jpeg` poster derivatives locally, or images with `.plist` adjustment renders. Incompatible derivatives are skipped rather than handed to `ffprobe` or Apple Vision.
2. Search and peek a known photo locator (`photos://<LibraryName>/<UUID>`):
   ```bash
   oe search "<word-from-a-known-photo-or-filename>" --source photos-smoke
   oe peek "photos://Photos Library/<UUID>" --keyframe
   ```
   - **Verify:** Returns bounded OCR excerpt / metadata and a resized JPEG keyframe without copying the original into the Catalog directory.
3. Verify in-library mutations are refused:
   ```bash
   oe plan propose --rename "photos://Photos Library/<UUID>" "illegal.jpg"
   ```
   - **Verify:** Rejected with an Apple Photos read-only error.
4. Verify safe reversible `--export` + `undo`:
   ```bash
   EXPORT_DST="/tmp/oe-smoke-export.jpg"
   PLAN_ID=$(oe --json plan propose \
     --export "photos://Photos Library/<UUID>" "$EXPORT_DST" \
     | jq -r '.id')
   oe plan execute "$PLAN_ID" --yes
   ls -lh "$EXPORT_DST"
   oe undo --plan "$PLAN_ID"
   ```
   - **Verify:** File is copied to `$EXPORT_DST`, original inside `.photoslibrary` is untouched, and `oe undo` removes `$EXPORT_DST`.

---

## 3. Google Drive via Local `rclone` (`--kind rclone`)

Goal: Verify `rclone lsjson --hash`, indexing without retained local copies, unified search + peek, within-remote move, and cross-**Source** move + `undo`.

1. Prerequisites: `rclone` installed locally and configured with a remote (e.g., `gdrive:`). Create a dedicated remote test folder and upload one text file and one image:
   ```bash
   rclone mkdir gdrive:oe-smoke-test
   printf "Google Drive smoke test: polaris checklist\n" | rclone rcat gdrive:oe-smoke-test/cloud_note.md
   rclone copyto tests/fixtures/receipt_sample.png gdrive:oe-smoke-test/receipt.png
   ```
2. Verify `rclone lsjson --hash` works on your remote:
   ```bash
   rclone lsjson --recursive --files-only --hash gdrive:oe-smoke-test
   ```
3. Register both a local test folder and the `rclone` remote, then sync:
   ```bash
   LOCAL_TEST="/tmp/oe-local-smoke"
   mkdir -p "$LOCAL_TEST"
   printf "Local Mac smoke test: polaris checklist\n" > "$LOCAL_TEST/mac_note.md"

   oe source add "$LOCAL_TEST" --kind local --name local-smoke
   oe source add "gdrive:oe-smoke-test" --kind rclone --name gdrive-smoke
   oe sync
   ```
   - **Verify:**
     - `oe search "polaris checklist"` returns **Matches** from both `local-smoke` and `gdrive-smoke`.
     - `oe search "INVOICE 4821" --source gdrive-smoke` finds `rclone://gdrive/oe-smoke-test/receipt.png` via local Apple Vision OCR.
     - No temporary downloaded copies remain in `/tmp` or next to `$OE_CATALOG` (ADR 0002).
     - Running `oe sync --source gdrive-smoke` a second time reports `skipped=2` with zero re-downloads.
4. Test reversible cross-**Source** move (Google Drive -> local Mac) and `undo` (local Mac -> Google Drive):
   ```bash
   PLAN_ID=$(oe --json plan propose \
     --move "rclone://gdrive/oe-smoke-test/cloud_note.md" "$LOCAL_TEST/pulled_note.md" \
     | jq -r '.id')
   oe plan execute "$PLAN_ID" --yes
   ls -la "$LOCAL_TEST/pulled_note.md"
   oe search "Google Drive smoke test"
   oe undo --plan "$PLAN_ID"
   ```
   - **Verify:**
     - After `execute`, `pulled_note.md` exists locally, is gone from `gdrive:oe-smoke-test`, and Catalog search shows `source_name = local-smoke`.
     - After `undo`, `pulled_note.md` is removed locally, `gdrive:oe-smoke-test/cloud_note.md` is restored remotely, and Catalog search shows `source_name = gdrive-smoke`.

---

## Cleanup

Remove temporary test folders and disposable Catalog files once checks pass:

```bash
rm -rf /tmp/oe-cloud-smoke.sqlite* /tmp/oe-local-smoke /tmp/oe-smoke-export.jpg
rm -rf "$HOME/Library/Mobile Documents/com~apple~CloudDocs/oe-smoke-test"
rclone purge gdrive:oe-smoke-test
```
