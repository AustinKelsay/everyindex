# Organize Everything, Visually

**Index files where they live. Find them by words, pictures, or speech. Let your Agent tidy up behind an Approval policy, with one-command undo.**

Open the interactive version at [`index.html`](index.html) or the widescreen PDF at [`organize-everything-guide.pdf`](organize-everything-guide.pdf).

> For Mac users and the AI Agents they trust with their files. Every plate is real `oe` output, captured on 2026-12-06 against the synthetic `evals/corpus/` in a throwaway Catalog.

## Walkthrough video

[![Walkthrough video poster](../marketing/out/poster.png)](../marketing/out/poster.png)

The walkthrough MP4 (`marketing/out/organize-everything-explainer.mp4`, about 24 MB) is kept out of git and generated locally: run `bun marketing/render.ts` from the repo root, then open [`index.html`](index.html) to play it with chapter buttons. Without rendering, browse the tracked [video contact sheet](../marketing/out/video-contact-sheet.png) or the [poster](../marketing/out/poster.png).

| Time | Chapter |
| --- | --- |
| 0:00 | Organize Everything |
| 0:05 | Three ideas |
| 0:13 | Index without copying |
| 0:21 | Search, then Peek |
| 0:31 | Calibrated Clef triage |
| 0:37 | Policy-gated actions and Undo |
| 0:47 | Always on, private by default |
| 0:53 | Index in place. Undo your Actions. |

---

## Part 1: Connect & Index in Place

Point `oe` at folders you already use. It reads them in place and keeps a small local **Catalog** of what is inside.

### 1. Register Sources, then sync

![oe source add registers four Sources in place, then a first sync indexes 25 Items and an idle sync skips all 25.](annotated/01-sources-and-sync.png)

`oe source add` registers a folder as a **Source**. Your files stay where they are. The Catalog records where each **Item** lives and what it contains.

`oe sync` runs local **Interpreters** on new or changed Items. Run it again and every unchanged Item is skipped.

- **First pass:** 25 Items across 4 Sources in 6.4 s
- **Idle pass:** 25 skipped, 0 indexed, in 11 ms
- **Your files:** 0 copied, 0 changed. One Catalog file of 4.4 MB.

> **More Sources:** iCloud Drive, Apple Photos, and rclone remotes work the same way with `--kind icloud-drive`, `--kind apple-photos`, or `--kind rclone`.

```bash
oe source add ~/Desktop/Screens --name screens
oe --visual \
  --whisper-model ~/.local/share/organize-everything/models/ggml-large-v3-turbo-q5_0.bin \
  sync
```

### Interpreters at a glance

| Interpreter | Reads | Gives your Agent |
| --- | --- | --- |
| **Apple Vision OCR** | Screenshots, photos, video keyframes | Exact words inside images |
| **pdftotext** | PDFs | Page text |
| **Clipstral MLX** (8bit) | Images and 15 s video Segments | Visual meaning, so a scene query finds a picture with no words |
| **Whisper** (`whisper-cli`) | Speech in audio and video | Timestamped transcripts |
| **Clef** via Ollama | Items you choose to triage | Calibrated Decisions (Part 2) |

Every Interpreter runs on this Mac. Indexing never uploads an Item.

---

## Part 2: Search, Peek & Clef Triage

Your Agent looks in two steps. **Search** returns small **Matches**. **Peek** opens one Match with a bounded view.

### 2. Search words, pictures, and speech at once

![oe search returns compact Matches from OCR, PDF text, Clipstral visual similarity, video Segments, and a Whisper transcript.](annotated/02-hybrid-search.png)

`oe search` ranks in tiers: exact text first, then visual matches above a 0.18 similarity floor, then a looser text fallback.

Video hits come back as **Segments**. The locator carries the time range, like `#15000-30000`.

- **Exact text:** OCR, PDF text, and notes, ranked first
- **Visual:** Clipstral finds the lighthouse art with no matching words
- **Speech:** A Whisper transcript Match with its exact range

> **Search by example:** `oe --visual search --image <file>` finds look-alike Images and Segments. The reference is left out unless you pass `--include-self`.

```bash
oe --visual search "canary 503" --limit 4
```

### 3. Peek at one Match, not the whole file

![oe peek opens one video Segment with a bounded OCR excerpt and a single 512 px keyframe, plus a bounded transcript window.](annotated/03-bounded-peek.png)

Pass any Match locator to `oe peek`. Add `--keyframe` for one JPEG frame or `--transcript` for a transcript window.

Every view is bounded. Excerpts cap at 1000 characters by default and page with `--offset`. Keyframes default to 512 px.

- **This Segment:** 109 OCR characters and one 17 KB frame
- **Over MCP:** Keyframes arrive as native image blocks your Agent can see

```bash
oe peek ~/"Movies/Recordings/Screen Recording 2026-11-18 at 4.22.56 PM.mov#15000-30000" --keyframe
```

### 4. Triage with calibrated Clef Decisions

![Clef triage scores every screenshot with a calibrated yes or no, and only two clear the synthetic 0.80 demo confidence bar.](annotated/04-clef-triage.png)

`oe triage` asks a typed question: `noul` for yes or no, `choice` for one of your options, `score` for a number.

Each **Decision** stores its outcome, probabilities, and confidence. Search filters and your Approval policy can both use it.

The 0.80 bar here is a synthetic demo threshold for this small corpus. The eval suite gates auto-approval at 0.85.

- **Clutter:** 2 of 12 screenshots cleared the 0.80 demo bar
- **Keepers:** The tax summary came back no at 0.98 confidence
- **Choice:** The hotel receipt landed in receipt at 0.95 probability

> **Model:** This guide uses the 27B `clef` model with `--clef-model clef`. The default is `clef-flash` 9B.

```bash
oe --clef-model clef triage --source screens --all \
  --question is_throwaway_clutter --kind noul \
  --expect yes --min-confidence 0.80 \
  --instructions "Is this temporary throwaway clutter safe to archive?"
```

### Search and Peek at a glance

| Command | Returns |
| --- | --- |
| `oe search "words"` | Compact Matches with short snippets |
| `oe --visual search "a scene"` | Adds visual Matches above the 0.18 floor |
| `oe --visual search --image <file>` | Look-alike Images and video Segments |
| `oe search --decision key=outcome` | Items filtered by a stored Decision |
| `oe peek <locator> --keyframe` | One bounded JPEG frame |
| `oe peek <locator> --transcript` | One bounded transcript window |
| `oe triage --source screens --all --question is_clutter --kind noul --instructions "Is this throwaway clutter?" --expect yes --min-confidence 0.85` | Calibrated yes or no Decisions at the 0.85 eval bar (also `choice` and `score`) |

Matches stay small on purpose. Your Agent peeks only at what it needs.

---

## Part 3: Approval-Gated Actions, Undo & Always-On MCP

Every change is staged first. Your **Approval policy** decides what may run. The **Action journal** records every step for one-command undo.

### 5. Stage, approve, execute, undo

![An Approval policy auto-approves archiving high-confidence clutter, a keeper still needs confirmation, and oe undo restores both files. The policy shows your home directory as ~/ only for privacy; destination_prefix needs an absolute path.](annotated/05-plan-policy-undo.png)

`oe plan propose` stages an **Action plan** without touching disk. Actions are move, rename, archive, export, and tag. Permanent deletion is never offered.

The default policy is confirm-all. This `policy.toml` auto-approves only archiving screens clutter that Clef marked yes at the 0.80 demo bar. The tax summary still waits for `--yes`.

`oe undo` reverses your Actions and refuses unsafe conflicts: missing files, occupied destinations, modified exports, or cloud-only Items.

- **Executed:** 2 files archived, each written to the Action journal
- **Undone:** Both files back in place after `oe undo --plan`

> **Absolute paths:** `destination_prefix` needs an absolute path. The matcher does not expand `~/`; the plate shows it only to scrub your home directory.

```bash
oe plan propose --policy ~/.config/oe/policy.toml \
  --archive ~/"Desktop/Screens/Screenshot 2026-11-25 at 1.07.51 PM.png" \
  --archive ~/"Desktop/Screens/empty_terminal_tab.png" \
  --dest ~/Desktop/Screens/_ClutterArchive --note "Archive high-confidence clutter"
oe plan execute <PLAN_ID>
oe undo --plan <PLAN_ID>
```

### 6. Keep it fresh, then hand it to your Agent

![oe watch indexes a new screenshot on its first tick, launchd install writes a LaunchAgent, and oe mcp setup prints the Privacy boundary warning.](annotated/06-background-and-mcp.png)

`oe watch` syncs on an interval. `oe launchd install` writes a macOS LaunchAgent that syncs when folders change, with a timed fallback. Drop `--no-load` to load it right away.

`oe mcp setup` prints the **Privacy boundary** warning and a ready MCP config. With `--policy-only-execution`, the server rejects `approved_by_owner: true`, so only policy-approved Actions run over MCP.

- **New screenshot:** Indexed on the first watch tick, skipped on the next

> **Privacy boundary:** A cloud model connected as your Agent receives whatever MCP tools return. Prefer a local or privacy-preserving model.

```bash
oe --visual watch --interval-secs 2 --max-runs 2
oe --visual launchd install --interval-secs 300 --no-load
oe mcp setup --policy ~/.config/oe/policy.toml --policy-only-execution
```

### Safety at a glance

| Piece | What it does |
| --- | --- |
| **Action plan** | A staged preview. Nothing moves until it executes. |
| **Approval policy** | Confirm-all by default. Opt-in rules by Action kind, Source, destination, and Decision. |
| `--policy-only-execution` | MCP Agents cannot approve their own plans. |
| **Action journal** | An append-only record of every executed Action. |
| `oe undo` | Reverses the latest plan, a named plan, or one journal entry. Refuses unsafe conflicts: missing files, occupied destinations, modified exports, or cloud-only Items. |
| **Privacy boundary** | Indexing stays local. An Agent provider sees only what tools return. |

MCP tools: search, peek, triage, propose_action_plan, execute_action_plan, action_status, undo_action.

---

## Agent prompts to try

Connect your Agent with `oe mcp setup`, then try:

1. **Find a moment** (search + peek): "Find the screen recording where the canary deploy failed. Peek that Segment with a keyframe and tell me the incident number."
2. **Hear it** (transcript): "Search for the voice note about the reimbursement ledger and quote the transcript with its time range."
3. **Look-alikes** (image search): "Find screenshots that look like debug_stacktrace_tmp_01.png and tell me the closest match."
4. **Triage** (noul): "Triage my screens Source with the yes or no question is_throwaway_clutter. List only yes answers at 0.80 confidence or higher. Do not change any files."
5. **Tidy up** (Action plan): "Propose an Action plan that archives those screenshots into ~/Desktop/Screens/_ClutterArchive. Show me the plan and wait for my approval."
6. **Undo** (Action journal): "Undo the last Action plan and confirm every file is back where it started."

---

## What will you find first?

```bash
oe source add ~/Desktop --name desktop
```

Rebuild this guide with `node guide/build.mjs` (add `--capture` to re-run every `oe` command).
