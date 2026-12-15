# Calendar events from EventKit and iCalendar exports

An **Owner** can register a read-only Calendar **Source** using an explicit `.ics` file or directory on macOS or Linux. On macOS, omitting the path registers `macos-calendar://default` for live EventKit access. Both choices start unchecked in Setup. Both produce the same text **Items**, participant roles and media facts under the canonical kind `calendar`.

## Considered Options

- Reading the macOS Calendar database directly would couple the Connector to a private schema and require a separate approach to recurring events. EventKit supplies occurrences through the public framework and respects the calling app’s Calendar access.
- Expanding arbitrary recurrence rules in exports would require choosing a horizon for unbounded series and interpreting exceptions, exclusions and custom time zones. The portable Connector indexes the explicit `VEVENT` components in the export. Owners who need expanded occurrences can use EventKit or an export containing those instances.
- A separate event index would duplicate date, place and people filters. Schema v6 already supports the required facts and roles.

## Consequences

- Registration reads no events. Doctor and Setup check only the authorization status. The CLI never requests permission. Sync requires Full Access (legacy Authorized). Write Only cannot read events. A background job may have different permission from an interactive terminal. The macOS executable embeds Contacts and Calendar usage descriptions together in a single `__TEXT,__info_plist` section.
- EventKit queries the past five years through the next two in slices of at most 730 days. A hash of the event identifier and original occurrence date distinguishes recurring instances and deduplicates overlaps. An event that moves between calendars can receive a new identifier. A successful Sync retires events that were deleted, cancelled or left the window. Failed reads and invalid live snapshots leave the previous **Catalog** searchable.
- The portable locator hashes the canonical root and the event UID with any `RECURRENCE-ID`. Moving an exception keeps its identity when its original recurrence ID is unchanged. The parser skips cancelled, incomplete and invalid events, ignores nested components such as alarms, and never opens event URLs or attachments. It interprets UTC and IANA time zones, resolves floating times in the host zone, and maps date-only values to midnight UTC to preserve the written day. Custom `VTIMEZONE` definitions are unsupported. Events with unresolvable time zones are skipped.
- The event start drives date filters and chronological listings. Location supplies the place. Organizers count as senders and attendees as members. Contacts resolves names on each machine at search time (ADR 0017). Existing peer fields carry the filters (ADR 0016).
- Calendar names, event titles, times, locations, notes, URLs and participants become searchable. Serving a Catalog exposes these details to trusted Tailnet peers. Revoking access leaves previously indexed data available. Removing the Source clears its Catalog entries without changing the calendar.
