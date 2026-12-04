# 03: Cloud Connector strategy (rclone vs. native APIs) and first external Source

Type: grilling
Status: open
Blocked by: None

## Question

How should external cloud **Connectors** be built, and which external **Source** should ship first in v1 ticket `07`?

Key sub-questions:
1. **Substrate:** Wrap `rclone` as the common **Connector** substrate for listing, streaming previews, and cross-**Source** moves, or integrate native APIs (Apple Photos/iCloud Drive local sync hooks, Google Drive API, Google Photos API)?
2. **macOS-specific quirks:** iCloud Drive files often live as macOS dataless/evicted placeholders on disk, and Apple Photos lives behind PhotoKit / `Photos.photoslibrary` rather than a plain folder. How should we read them without triggering full bulk downloads?
3. **First target:** Should v1 ticket `07` target **iCloud Drive / Apple Photos** or **Google Drive / Google Photos** first?

Deliverable: Choose the **Connector** strategy and first cloud **Source**, record an ADR if it carries lock-in, and unblock v1 ticket `07`.
