# Manual Cloud Connector Smoke Checks

Automated tests cover iCloud Drive, Apple Photos, and `rclone` Connectors using local fixtures and a deterministic fake `rclone` binary. Before tagging a release or trusting a new macOS/rclone version with live data, run these short manual smoke checks against dedicated test folders so real Apple FileProvider flags, macOS Photos TCC permissions, and live Google Drive `rclone` APIs are verified end to end.

Everyindex is strictly read-only (ADR 0011). Every check below also confirms that indexing, search, and peek leave the **Source** unchanged.

> **Privacy boundary (ADR 0006):** All commands below run 100% locally on your Mac. The **Catalog** stores only **Item** locators, **Segment** timestamps, **Interpretations**, and **Decisions**—never copies of source files (ADR 0002). Use a disposable Catalog file (`$EIDX_CATALOG` below) so your primary Catalog stays clean.

## Prerequisites

- Built binary: `cargo build --release --bin eidx` (or invoke `cargo run --bin eidx -- ...`).
- Use an isolated Catalog path for every check:
  ```bash
  export EIDX_CATALOG=/tmp/eidx-cloud-smoke.sqlite
  rm -f "$EIDX_CATALOG" "$EIDX_CATALOG-wal" "$EIDX_CATALOG-shm"
  ```

---

## 1. macOS iCloud Drive (`--kind icloud-drive`)

Goal: Verify materialized files index cleanly, while evicted (`SF_DATALESS` / `.<name>.icloud`) placeholders are cataloged without triggering an iCloud download, and nothing in the folder changes.

1. Create a small scratch subfolder inside iCloud Drive:
   ```bash
   ICLOUD_TEST="$HOME/Library/Mobile Documents/com~apple~CloudDocs/eidx-smoke-test"
   mkdir -p "$ICLOUD_TEST"
   printf "iCloud smoke test: orbital telemetry note\n" > "$ICLOUD_TEST/note.md"
   ```
2. Optional (evicted placeholder check): Place a second test file (e.g., `evicted.pdf`) in `$ICLOUD_TEST`, wait for iCloud sync to upload it, then right-click in Finder -> **Remove Download** (or run `brctl evict "$ICLOUD_TEST/evicted.pdf"`). Confirm `ls -laO "$ICLOUD_TEST"` shows `dataless` or `.evicted.pdf.icloud`.
3. Record a listing, then register and sync:
   ```bash
   ls -laO "$ICLOUD_TEST" > /tmp/eidx-icloud-before.txt
   eidx source add "$ICLOUD_TEST" --kind icloud-drive --name icloud-smoke
   eidx sync --source icloud-smoke
   ```
   - **Verify:** `note.md` is indexed with zero errors. If you created an evicted file, verify it was NOT downloaded (`ls -laO "$ICLOUD_TEST"` still shows `dataless`/`.icloud`) and appears in `eidx search "evicted"` with a `cloud_only` summary.
4. Search and peek the materialized file:
   ```bash
   eidx search "orbital telemetry" --source icloud-smoke
   eidx peek "$ICLOUD_TEST/note.md"
   ```
   - **Verify:** `note.md` is the top **Match**, and `peek` returns a bounded excerpt.
5. Confirm the folder is unchanged:
   ```bash
   ls -laO "$ICLOUD_TEST" | diff /tmp/eidx-icloud-before.txt -
   ```
   - **Verify:** No diff. No placeholder was downloaded and no file was moved or renamed.

---

## 2. macOS Apple Photos (`--kind apple-photos`)

Goal: Verify read-only `Photos.sqlite` indexing, OCR/keyframe peek, and that the library is never modified.

> **macOS permission note:** Reading `~/Pictures/Photos Library.photoslibrary/database/Photos.sqlite` requires your terminal app to have **Full Disk Access** (or Photos Library access) in System Settings -> Privacy & Security.

1. Register and sync (use a dedicated small test `.photoslibrary` if you want a fast run, or omit `<ROOT>` to use the default library):
   ```bash
   eidx source add "$HOME/Pictures/Photos Library.photoslibrary" --kind apple-photos --name photos-smoke
   eidx sync --source photos-smoke
   ```
   - **Verify:** Sync completes without modifying any file inside `.photoslibrary` (`Photos.sqlite` is opened `SQLITE_OPEN_READ_ONLY`).
   - **Verify (iCloud-optimized libraries):** The sync report shows zero errors for videos that have only `.THM`/`.jpeg` poster derivatives locally, or images with `.plist` adjustment renders. Incompatible derivatives are skipped rather than handed to `ffprobe` or Apple Vision.
   - **Verify (iCloud-only videos):** A video whose original is not downloaded but has a `masters` poster or `cvt` frame is indexed from that still (`eidx peek <locator> --keyframe` returns it, `media_kind` stays `video`), and nothing is downloaded.
2. Search and peek a known photo locator (`photos://<LibraryName>/<UUID>`):
   ```bash
   eidx search "<word-from-a-known-photo-or-filename>" --source photos-smoke
   eidx peek "photos://Photos Library/<UUID>" --keyframe
   ```
   - **Verify:** Returns bounded OCR excerpt / metadata and a resized JPEG keyframe without copying the original into the Catalog directory.
3. Confirm the library is untouched:
   ```bash
   stat -f '%m %z' "$HOME/Pictures/Photos Library.photoslibrary/database/Photos.sqlite"
   ```
   - **Verify:** Run it before step 1 and after step 2; the modification time and size match unless the Photos app itself wrote in between.

---

## 3. Google Drive via Local `rclone` (`--kind rclone`)

Goal: Verify `rclone lsjson --hash`, indexing without retained local copies, unified search + peek across Sources, and that the remote is never modified.

1. Prerequisites: `rclone` installed locally and configured with a remote (e.g., `gdrive:`). Create a dedicated remote test folder and upload one text file and one image:
   ```bash
   rclone mkdir gdrive:eidx-smoke-test
   printf "Google Drive smoke test: polaris checklist\n" | rclone rcat gdrive:eidx-smoke-test/cloud_note.md
   rclone copyto tests/fixtures/receipt_sample.png gdrive:eidx-smoke-test/receipt.png
   ```
2. Verify `rclone lsjson --hash` works on your remote, and save the listing:
   ```bash
   rclone lsjson --recursive --files-only --hash gdrive:eidx-smoke-test > /tmp/eidx-gdrive-before.json
   ```
3. Register both a local test folder and the `rclone` remote, then sync:
   ```bash
   LOCAL_TEST="/tmp/eidx-local-smoke"
   mkdir -p "$LOCAL_TEST"
   printf "Local Mac smoke test: polaris checklist\n" > "$LOCAL_TEST/mac_note.md"

   eidx source add "$LOCAL_TEST" --kind local --name local-smoke
   eidx source add "gdrive:eidx-smoke-test" --kind rclone --name gdrive-smoke
   eidx sync
   ```
   - **Verify:**
     - `eidx search "polaris checklist"` returns **Matches** from both `local-smoke` and `gdrive-smoke`.
     - `eidx search "INVOICE 4821" --source gdrive-smoke` finds `rclone://gdrive/eidx-smoke-test/receipt.png` via local Apple Vision OCR.
     - `eidx peek "rclone://gdrive/eidx-smoke-test/cloud_note.md"` returns a bounded excerpt.
     - No temporary downloaded copies remain in `/tmp` or next to `$EIDX_CATALOG` (ADR 0002).
     - Running `eidx sync --source gdrive-smoke` a second time reports `skipped=2` with zero re-downloads.
4. Confirm the remote is unchanged:
   ```bash
   rclone lsjson --recursive --files-only --hash gdrive:eidx-smoke-test | diff /tmp/eidx-gdrive-before.json -
   ```
   - **Verify:** No diff in names, sizes, or hashes.

---

## Cleanup

Remove temporary test folders and disposable Catalog files once checks pass:

```bash
rm -rf /tmp/eidx-cloud-smoke.sqlite* /tmp/eidx-local-smoke /tmp/eidx-icloud-before.txt /tmp/eidx-gdrive-before.json
rm -rf "$HOME/Library/Mobile Documents/com~apple~CloudDocs/eidx-smoke-test"
rclone purge gdrive:eidx-smoke-test
```
