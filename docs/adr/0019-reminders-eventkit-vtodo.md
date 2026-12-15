# Reminders from EventKit and portable iCalendar tasks

An **Owner** can register a read-only Reminders **Source** independently of Calendar. The canonical kind is `reminders`. An explicit file or directory selects portable iCalendar tasks on macOS or Linux. Only `macos-reminders://default` selects live macOS Reminders. Both paths supply the same text **Items** and date facts.

## Considered Options

- Combining tasks with Calendar would allow one opt-in to expose a second collection. EventKit grants access separately for each entity type. The two Connectors share iCalendar framing, date conversion and bridge memory management. Each selects its own entity type, permissions and component.
- Reading a private database would couple Sync to an undocumented format. EventKit supplies the public read interface, but its asynchronous completion can return nil or stall. Treating either as an empty collection could erase the last usable index.
- Dedicated task columns or peer fields would require migrations. Existing searchable text, capture dates and Source kind filters in schema v6 cover the required queries.

## Consequences

- Registration reads no reminders. Setup and Doctor check only Reminders authorization. Sync requires Full Access (legacy Authorized) for the calling app. Write Only cannot read. The CLI never requests permission.
- Live Sync queries all accessible lists, including completed reminders. A 15-second deadline covers store creation, submission and waiting for completion. A timeout schedules cancellation. The completion retains its semaphore and result storage independently of the caller. A nil result, revoked access or invalid snapshot fails Sync before reconciliation. A successful empty array retires all previous Items for the Source.
- Portable Sync reads explicit `VTODO` components. It skips alarms, cancelled tasks, missing UIDs and invalid dates or priorities. It ignores recurrence rules and indexes one Item per UID per root, taking the first valid entry in file order. Each canonical root belongs to one Source, so use distinct roots for Calendar and Reminders. Neither Connector follows URLs.
- Locators hash the UID or EventKit calendar item identifier. A new identifier produces a new Item. A due date drives chronological listings and date filters, with completion time as the fallback. Undated tasks retain no capture date. Date-only values preserve the written day at midnight UTC. Floating times use the host zone. The shared parser resolves IANA zones and ignores custom time zone definitions as in [ADR 0018](0018-calendar-eventkit-ics.md).
- Titles, lists, categories, status, priority, dates, notes and URLs become searchable by trusted Tailnet peers when the **Catalog** is served. Revoking access leaves the previous snapshot searchable. Removing the Source clears its Catalog entries. After a successful Sync, deleted tasks lose their text, media facts and embeddings.
