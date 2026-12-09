# Clef media facts, 2026-12-09

The Item triage input now adds known dimensions, duration, audio presence, format and catalog size. Partial facts are included individually. Ad-hoc text triage is unchanged. Decisions are evaluated on request; sync does not automatically re-triage, and previously persisted decisions remain until explicitly re-evaluated.

Three synthetic `eidx-eval run --suite clef --no-baseline` runs on each version, `clef-flash`, threshold 0.85, 20 cases: before and after each had clutter recall 4/6, keeper false positives 0/14, category accuracy 15/18, and passed decision-filter verification. Per-run p50 milliseconds: before 448.03, 60.36, 59.24; after 448.05, 59.10, 58.93. The cold first runs dominate the means; concurrent local-model work may affect timings. These fixtures include media facts but show no quality improvement from them; they do not establish performance on a real library.

The full retrieval plus Clef baseline was not regenerated: these Clef-only runs do not cover its visual and speech retrieval gates, and the documented Whisper model is inside the owner's private directory, which this experiment was instructed not to read. No fixture, answer key or baseline was changed. A separate additive set covering tiny images, short video, and large files would better test the hypothesis.

## Decision

Not shipped. The change was neutral on every gated Clef metric, and Clef decisions drive hiding and clean-up, where a wrongly flagged keeper is the costly error. An unmeasured change to its input is not worth that risk. The implementation (`src/catalog/triage.rs`, plus a test proving facts reach the input and unknowns are omitted) is preserved on the unmerged local branch `clef/media-facts` (28191a9).

Revisit only with an additive fixture set where media facts are the deciding signal: tiny images, sub-second videos, screen recordings and very large raw files, labelled before running. Keep it as a separate suite so the existing 20-case baseline stays comparable.
