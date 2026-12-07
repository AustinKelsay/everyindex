# Native macOS Connectors for Apple and local rclone for external clouds

Apple **Sources** (iCloud Drive and Apple Photos) use native macOS integration first—taking advantage of existing local sign-in while respecting macOS evicted/dataless iCloud placeholders—whereas Google Drive and future external cloud **Sources** wrap local `rclone` as the common **Connector** substrate.

## Considered Options

- **Custom direct REST/OAuth clients per cloud provider:** Rejected for external drives because maintaining separate auth, pagination, rate-limit, and move logic for Google Drive, Dropbox, S3, etc. duplicates what local `rclone` already solves privately on-host.
- **Using `rclone` for iCloud Drive / Apple Photos:** Rejected because Apple Photos and macOS iCloud Drive have tighter native macOS hooks and avoid extra credential fragility.

## Consequences

- Ticket `07` delivers the Apple **Connector** (iCloud Drive / Apple Photos) first, followed by Google Drive via `rclone`.
- Google Photos imposes stricter third-party API restrictions than Google Drive and will require separate handling if added later.

## Amendments / Current State

- Shipped **Connectors**, all read-only behind `trait Connector { kind, scan, materialize, inspect, exists }`:
  - `LocalFolderConnector`
  - `IcloudDriveConnector` (dataless placeholders indexed as `cloud_only` but never downloaded)
  - `ApplePhotosConnector`: read-only `Photos.sqlite`, `photos://<Library>/<UUID>` locators. Derivatives are filtered by media-kind-compatible extension.
  - `RcloneConnector`: `rclone://<remote>/<path>`, `lsjson --hash`, temporary materialization.
- ADR 0011 removed `move_within`, cross-**Source** transfer, and Apple Photos `export`. `rclone` is used only to list and fetch.
- Google Photos remains unsupported.
- Live checks: `docs/cloud-smoke-checks.md`.
