# Index-in-place Catalog, not a file store

The **Catalog** stores only **Item** locators, **Segment** timestamps, and **Interpretations** locally; it does not copy, mirror, or ingest source files into a central managed store. **Items** stay in their native **Sources** (Mac folders, iCloud, Google) and are read or mutated in place through **Connectors**, keeping disk usage small and avoiding split-brain duplicates.

## Considered Options

- **Central vault / local mirror (DevonThink or Immich style):** Rejected because personal photo/video/cloud libraries can reach terabytes and duplicating them creates sync conflicts with native Finder, iCloud, and Google apps.

## Consequences

- External cloud **Connectors** must fetch lightweight previews, thumbnails, or temporary streams for **Interpreters** without retaining full local copies unless the **Owner** explicitly executes an **Action** that moves an **Item** onto the local Mac.
- **Catalog** entries can go stale when **Items** move outside our **Connectors**, so **Connectors** must detect missing or moved locators on sync and before executing any **Action**.
