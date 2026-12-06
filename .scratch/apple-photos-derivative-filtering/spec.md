# Spec: Filter Compatible Apple Photos Derivatives & Cache Preview Bucket Scans

**Status:** done (shipped `2017177`, review fixes `232ad61`)

## Problem
On a real macOS Apple Photos library (`~/Pictures/Photos Library.photoslibrary`), `ApplePhotosConnector::resolve_local_media_path` matches *any* file in `resources/derivatives/` or `resources/renders/` starting with `<ZUUID>`, sorted lexicographically.

This causes two real-world sync failures:
1. **Video Items with `.THM` / `.jpeg` derivatives:** iCloud-evicted videos have local `<UUID>.THM` (32×32 JPEG icons) and `<UUID>_1_102_o.jpeg` poster thumbnails. Because `.THM` sorts lexicographically before `_` and is not filtered by media kind, the Connector returns `.THM` for an `ItemMediaKind::Video` Item, causing `ffprobe` video slicing to fail (`failed to parse ffprobe duration 'N/A'`).
2. **Image Items with `.plist` adjustment renders (or `.ithmb` / `.THM`):** `resources/renders/<bucket>/<UUID>.plist` adjustment metadata files match `<UUID>*` and fail Apple Vision OCR (`zero-dimensioned image (0 x 0)`).

Additionally, when `ZDIRECTORY` equals the first character of `ZUUID` (the standard macOS Photos layout), `resolve_local_media_path` scans the same preview directory twice and calls `read_dir` on every bucket for every Item during `scan()`.

## Requirements
1. Filter `resources/derivatives/` and `resources/renders/` candidates strictly by `media_kind`-compatible extensions:
   - `ItemMediaKind::Image`: standard readable image extensions (`jpg`, `jpeg`, `png`, `heic`, `heif`, `webp`, `gif`, `bmp`, `tif`, `tiff`) — explicitly rejecting `.plist`, `.aae`, `.thm`, `.ithmb`, and extensionless files.
   - `ItemMediaKind::Video`: standard video container extensions (`mov`, `mp4`, `m4v`, `mkv`, `avi`, `webm`, `3gp`, `mts`, `m2ts`) — explicitly rejecting `.thm`, `.jpeg`, `.plist`, `.aae`, `.ithmb`.
2. Match `<UUID>` at a clean filename boundary (`<uuid>.<ext>` or `<uuid>_...<ext>`, case-insensitive on UUID and extension) so prefix-colliding filenames never cross-match.
3. Deduplicate candidate/preview directories and cache sorted per-bucket directory listings (indexed for `O(1)` lookup by UUID stem) within a single `scan()` pass while validating materialization at selection time, so deletions/evictions mid-scan never return stale paths and resolution matches uncached `materialize()`/`inspect()` identically.
4. Add unit and end-to-end tests proving `.plist`, `.THM`, `.ithmb`, and `.jpeg`-only video derivatives do not cause sync errors, stale cached entries degrade safely, and valid image derivatives plus materialized video derivatives/originals still index and materialize normally.
