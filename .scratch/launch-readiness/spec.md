# Launch Readiness Spec (`v0.1.0`)

**Status:** in-progress

## Goal

Take the polished `main` (after `pre-release-polish` Waves 1-4) to a clean, installable, documented `v0.1.0` release, in three waves plus a history cleanup:

1. **Wave 5 (`01-cli-ops.md`):** Day-two Owner commands: `eidx status` (per-Source breakdown), `eidx compact` (Catalog maintenance), `eidx completions <shell>`.
2. **Wave 6 (`02-watch-and-clef.md`):** Event-driven `eidx watch` (FSEvents via `notify` with debounce, interval fallback) and a measured Clef triage quality hill-climb using `eidx-eval compare`.
3. **Wave 7 (`03-release-packaging-guide.md`):** Tag-driven GitHub release workflow (prebuilt `aarch64-apple-darwin` tarball bundling the Clipstral helper), `install.sh`, an in-repo Homebrew formula, README install section, guide refresh covering every `v0.1.0` command, the guide PDF moved out of git and into release assets, and repo topics/homepage.
4. **History cleanup (Owner-approved):** `git filter-repo` rewrite that replaces leaked host strings in historical commits and strips historical guide PDF blobs, then force-push `main`, then tag `v0.1.0`.

## Decisions

- `.scratch/` stays tracked; it is the repo's documented issue tracker.
- The repository stays **private** after the release; the Owner flips visibility.
- The Homebrew formula lives in this repo (`Formula/eidx.rb`, tapped with an explicit URL) rather than in a separate tap repo.

## Out of Scope

- New Connectors, GUI launchers, crates.io publishing, notarization.
- Changing the read-only Source invariant (ADR 0011).
- Editing `evals/answer_key.json` questions or expectations to make Clef numbers look better.
