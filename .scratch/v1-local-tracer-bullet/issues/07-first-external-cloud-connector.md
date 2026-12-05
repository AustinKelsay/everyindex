# 07: First external cloud Source Connector

**What to build:** Implement the first external cloud **Connector** for Apple (**iCloud Drive & Apple Photos** natively on macOS per ADR 0009, respecting evicted cloud-only placeholders so libraries are never bulk-downloaded), followed by **Google Drive** via local `rclone` behind the exact same **Connector** trait—supporting unified `search`/`peek` and reversible cross-**Source** **Actions** through the **Action journal**.

**Blocked by:** 01: Local folder indexing, OCR, and Search/Peek for text; 05: Action plans, Approval policy, and Action journal undo.

**Status:** done (merged `8d08ad1`, code-review fixes `e4f00f1`)

- [x] External cloud **Source** enumerates **Items** and streams lightweight previews/bytes to local **Interpreters** without retaining full local duplicates after indexing
- [x] Unified `search` returns **Matches** seamlessly across both local Mac and cloud **Sources** with clear **Source** locators
- [x] `peek` works on cloud **Matches** without forcing a full bulk download of the library
- [x] Reversible **Actions** (including moving/copying an **Item** onto the local Mac or reorganizing within the cloud **Source**) go through the same **Action plan**, **Approval policy**, and **Action journal** undo flow
- [x] Contract tests verify the **Connector** against a mock/sandboxed remote plus documented manual smoke checks against a real test folder
