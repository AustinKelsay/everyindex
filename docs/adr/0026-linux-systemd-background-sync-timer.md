# ADR 0026: Linux `systemd --user` Background Sync Timer

- **Status:** Accepted
- **Date:** 2026-12-18

## Decision

Add a dedicated `systemd --user` background Sync timer (`everyindex-sync.service` + `everyindex-sync.timer`) with full CLI management (`eidx systemd print|install|uninstall|status`) and guided `eidx setup` integration, bringing Linux background Sync scheduling to parity with macOS `launchd` without altering Catalog schema (**v7**) or Tailnet peer protocols.

1. **Non-overlapping oneshot service + monotonic timer pair.**
   - `<unit_prefix>.service` runs `Type=oneshot` with `Nice=10`, `IOSchedulingClass=idle`, `Environment="PATH=%h/.local/bin:/usr/local/bin:/usr/bin:/bin"`, and an `ExecStart=` command built from the exact same shared argument builder as `launchd` (forwarding `--catalog`, `--visual`, `--clipstral-*`, `--no-semantic`, `--semantic-model`, `--no-rerank`, `--speech-cmd`, `--whisper-*`, `--rclone-bin`, `--tesseract-bin`, `--tesseract-lang`, `--source`, and `--segment-window-secs`).
   - `<unit_prefix>.timer` is a monotonic timer using `OnBootSec=2min`, `OnUnitInactiveSec=<interval_secs>s` (default `300s`), and `Unit=<unit_prefix>.service` (`WantedBy=timers.target`), so Sync runs shortly after boot/login and never overlaps with a prior Sync pass.
2. **Strict unit-name and argument validation.**
   - Unit prefixes must be non-empty, at most 64 ASCII bytes, start with an ASCII alphanumeric character, not end in `.`, contain only `[A-Za-z0-9._-]`, and never contain `..`, `/`, or `\`.
   - Argument quoting escapes `\`, `"`, `%`, and `$` for systemd's `ExecStart` parser and rejects empty program paths and all control characters so crafted paths or flags cannot inject directives into the unit file. `Environment="PATH=..."` is double-quoted and escaped to prevent space-splitting or line-continuation injection while preserving `%h`.
3. **Cross-platform CLI surface (`eidx systemd`).**
   - `eidx systemd print`, `install [--unit-dir <DIR>] [--no-load]`, `uninstall [--unit-dir <DIR>] [--no-unload|--no-load]`, and `status [--unit-dir <DIR>]` mirror `eidx launchd` 1-to-1, with all four subcommands handled prior to opening the Catalog (never creating an empty Catalog; `--source NAME` verifies registration via read-only `Catalog::inspect_sources`).
   - `print`, `install --no-load`, `uninstall --no-unload`, and `status` work cleanly on both Linux and macOS for previewing and cross-platform testing. Custom `--unit-dir` installs link the paired `.service` unit before enabling the `.timer`, and uninstall unlinks both cleanly.
4. **Guided setup parity on Linux.**
   - `eidx setup` discovers `background_installed` on both macOS (`launchd`) and Linux (`systemd --user`), prompts for background Sync on both platforms, checks both `.service` and `.timer` files for unchanged/TOCTOU state before applying, and installs/reloads atomically via `NamedTempFile` + `persist`.

## Considered Options

- **Keep Linux users on manual `cron` or foreground `eidx watch`:** Rejected. Linux already ships a first-class `systemd --user` Tailnet peer service (`everyindex-peer.service`), leaving scheduled background Sync as the last gap in Linux operational parity.
- **Run a persistent `eidx watch` daemon unit instead of a `oneshot` + `.timer` pair:** Rejected. A `Type=oneshot` + monotonic `.timer` pair consumes zero idle RAM between ticks, guarantees non-overlapping runs via `OnUnitInactiveSec`, runs shortly after login/boot via `OnBootSec=2min`, and matches `launchd`'s periodic fallback model cleanly.

## Consequences

- Linux users get one-command scheduled background Sync (`eidx systemd install` or `eidx setup`), keeping local and Tailnet-served Catalogs fresh automatically.
- Shared `sync_program_arguments` prevents interpreter-flag drift between macOS `launchd` and Linux `systemd`.
- `eidx setup --dry-run --json` now reports `background_installed` and `plan.background_sync` uniformly on both macOS and Linux.
