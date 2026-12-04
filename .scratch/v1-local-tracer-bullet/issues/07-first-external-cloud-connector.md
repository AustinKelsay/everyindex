# 07: First external cloud Source Connector

**What to build:** Implement the first external cloud **Connector** (iCloud Drive/Photos or Google Drive/Photos, as decided in open question `03`), indexing cloud **Items** in place into the local **Catalog** without hoarding local copies and supporting reversible **Actions** both within the cloud **Source** and between the cloud **Source** and the local Mac.

**Blocked by:** 01: Local folder indexing, OCR, and Search/Peek for text; 05: Action plans, Approval policy, and Action journal undo (and `.scratch/open-questions/issues/03-cloud-connector-strategy-rclone-vs-native.md`).

**Status:** needs-info

- [ ] External cloud **Source** enumerates **Items** and streams lightweight previews/bytes to local **Interpreters** without retaining full local duplicates after indexing
- [ ] Unified `search` returns **Matches** seamlessly across both local Mac and cloud **Sources** with clear **Source** locators
- [ ] `peek` works on cloud **Matches** without forcing a full bulk download of the library
- [ ] Reversible **Actions** (including moving/copying an **Item** onto the local Mac or reorganizing within the cloud **Source**) go through the same **Action plan**, **Approval policy**, and **Action journal** undo flow
- [ ] Contract tests verify the **Connector** against a mock/sandboxed remote plus documented manual smoke checks against a real test folder
