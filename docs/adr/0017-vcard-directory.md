# Contacts from an explicit vCard export

An **Owner** can register a vCard file or directory as a searchable Contacts **Source** on macOS or Linux. Each **Catalog** resolves people filters locally at query time using the handles of all active cards whose names or nicknames match. A card contributes directory identities only. Mail and Messages supply the roles that qualify a **Match**.

## Considered Options

- Reading the live macOS address book would require platform access and a separate implementation on Linux. An export keeps consent explicit on both platforms.
- Adding names to message bodies would require reindexing and embedding those **Items** after a contact changes. The existing v6 participant and word indexes can resolve the same names during retrieval.

## Consequences

- The Owner refreshes the export and runs **Sync** on Contacts. A UID supplies stable identity. Without one, changing the set of normalized handles changes the locator. A card with neither identifier is skipped.
- Only names, nicknames, organizations, email addresses and telephone numbers enter the searchable text. The Connector ignores notes and photos.
- The original filter goes to peers and the opt-in **Query log**. Each peer uses its own directory. Serving a Catalog exposes its searchable Contacts to trusted callers under ADR 0016.

## Amendments / Current State

An **Owner** can now opt into live macOS Contacts without refreshing an export. Omitting the root for `--kind contacts` or `--kind apple-contacts` on macOS registers `macos-contacts://default`. A file or directory still selects the portable vCard Connector on either platform. Registration reads no cards. Setup starts both choices unchecked.

The live Adapter uses Contacts.framework under ARC. Doctor and Setup only ask `CNContactStore` for the current authorization status. Sync requires authorized or limited access and enumerates only the visible cards. The fetch requests the identifier, five name components, nickname, organization, emails and phones. Explicit name assembly avoids requesting a formatter’s wider key set. Notes, photos, postal addresses, birthdays and social profiles are excluded. A hash of the identifier supplies the opaque locator. Both paths use the same directory projection and query-time resolution in schema v6. No peer protocol change is needed.

The CLI never calls the permission request API. [Apple’s Contacts guidance](https://developer.apple.com/documentation/contacts/accessing-the-contact-store) warns that accessing contacts without a usage description can terminate an app. The macOS binary embeds `NSContactsUsageDescription` as a precaution. Check **System Settings → Privacy & Security → Contacts** for the calling app. A terminal grant may not cover a launchd job. If the app is absent or access is restricted, use a vCard export.

A failed read leaves the previous searchable directory intact. A successful Sync reconciles the complete visible set, including deletions and changes to limited access. Revoking permission alone does not erase indexed data. Remove the Source to clear its entries from the Catalog.
