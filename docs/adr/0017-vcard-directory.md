# Contacts from an explicit vCard export

An **Owner** can register a vCard file or directory as a searchable Contacts **Source** on macOS or Linux. Each **Catalog** resolves people filters locally at query time using the handles of all active cards whose names or nicknames match. A card contributes directory identities only. Mail and Messages supply the roles that qualify a **Match**.

## Considered Options

- Reading the live macOS address book would require platform access and a separate implementation on Linux. An export keeps consent explicit on both platforms.
- Adding names to message bodies would require reindexing and embedding those **Items** after a contact changes. The existing v6 participant and word indexes can resolve the same names during retrieval.

## Consequences

- The Owner refreshes the export and runs **Sync** on Contacts. A UID supplies stable identity. Without one, changing the set of normalized handles changes the locator. A card with neither identifier is skipped.
- Only names, nicknames, organizations, email addresses and telephone numbers enter the searchable text. The Connector ignores notes and photos.
- The original filter goes to peers and the opt-in **Query log**. Each peer uses its own directory. Serving a Catalog exposes its searchable Contacts to trusted callers under ADR 0016.
