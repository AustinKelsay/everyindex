# 06: Initial dogfood Source and v1 success bar

Type: grilling
Status: resolved
Blocked by: None

## Question

Which real messy folder(s) on this Mac should be our first dogfood **Source** (for example, `~/Desktop/Screens`, `~/Downloads`, or a subset of `~/Desktop/Reference`), and what 5–10 concrete search and cleanup scenarios define "v1 actually works"?

Examples of what to capture:
- 3–5 real **Search & Peek** queries across documents, screenshots, photos, and screen recordings (including at least one visual video **Segment** query and one exact-OCR query).
- 2–3 real **Decision** + **Action plan** cleanup scenarios (such as separating throwaway debug screenshots from keepers, or filing receipts/exports) with expected before/after locations.

Deliverable: A crisp evaluation checklist that guides v1 tracer-bullet verification and prevents building abstract features nobody uses.

## Answer

Locked in **`~/Desktop/Screens` (~147 items) + `~/Downloads` (~307 items)** as the initial v1 dogfood **Sources**.

v1 success bar:
1. An **Agent** finds a specific screenshot or PDF by exact words inside it (OCR/text).
2. An **Agent** finds a specific moment inside a screen recording by what is visually on screen (Clipstral video **Segments**).
3. **Clef** triages throwaway clutter vs. keepers and the **Agent** proposes a clean, undoable **Action plan** to tidy them up.
