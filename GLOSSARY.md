# Everyindex

**Everyindex** (`eidx`) is a local, private, read-only, agent-first multimodal index across an **Owner**'s local folders and cloud **Sources**. It builds a lightweight local **Catalog** with specialized local **Interpreters** and gives **Agents** bounded search, inspection, and **Decision** triage. It never copies source files into a separate vault, and it never moves, renames, tags, exports, or deletes them (ADR 0011).

## Language

### Actors & Boundaries

**Owner**:
The person whose local machine and cloud **Sources** are indexed, and who registers those **Sources** and chooses which **Agents** may query the **Catalog**.
_Avoid_: User, human, operator

**Agent**:
An AI caller (local or trusted private cloud) that queries the **Catalog** through the read-only tool interface: `search`, `peek`, and `triage`.
_Avoid_: Client, assistant, bot

**Privacy boundary**:
The explicit separation keeping the **Catalog** and **Interpreters** local to the **Owner**'s machine, while making clear that connecting a non-private cloud LLM as an **Agent** sends the data the tools return (**Matches**, **Peek** excerpts, keyframes, transcripts, **Decisions**) off-host.
_Avoid_: Sandbox, fence, security model

### Sources & Index

**Source**:
A local or cloud location where the **Owner**'s files live (such as a Mac folder, iCloud Drive, an Apple Photos library, or a Google Drive remote).
_Avoid_: Provider, storage, drive, backend

**Session Match**

An authorized result from an optional Distill query. It identifies a historical exchange, generated summary or opening by a private, revision-bound locator. It has no Catalog Item ID. A session Peek asks Distill for a fresh authorized read ([ADR 0039](docs/adr/0039-distill-session-search.md)).

**Protected path**

A local file or directory kept out of folder and iCloud Drive Sources throughout one Catalog. Explicit protection also removes any previous ordinary Items at or below that path. A per-Source exclusion has narrower scope ([ADR 0040](docs/adr/0040-protected-local-paths.md)).

**Connector**:
The read-only boundary for one **Source** that lists, inspects, and temporarily materializes **Items** in place, without ever changing them.
_Avoid_: Adapter, plugin, integration

**Item**:
A single file or media unit in a **Source**—such as a document, PDF, photo, screenshot, audio clip, or video—identified by its native locator rather than copied locally.
_Avoid_: File, asset, artifact, record, object

**Segment**:
A bounded time window of a video or audio **Item** (such as a 15–60 second slice of a screen recording) indexed independently so search resolves to a specific moment.
_Avoid_: Clip, chunk, window, slice

**Sync**:
An incremental pass that reconciles the **Catalog** with a **Source**: it records new, changed, and missing **Items** and runs **Interpreters** only where **Interpretations** are absent or outdated, never copying **Items**.
_Avoid_: Ingest, import, crawl, backup

**Catalog**:
The local index storing **Item** locators, **Segment** timestamps, **Interpretations**, and **Decisions** without hoarding copies of source **Items**.
_Avoid_: Store, vault, archive, database, locker

### Understanding & Retrieval

**Interpreter**:
A specialized local model or extractor—such as visual embedding (Clipstral), text embedding for semantic search, OCR, speech-to-text, a **Decision model**, or an optional summarizer—that produces **Interpretations** for an **Item** or **Segment**.
_Avoid_: Enricher, extractor, worker, processor

**Interpretation**:
A structured output produced by an **Interpreter** for an **Item** or **Segment**, including visual vectors, extracted text, transcripts, **Decisions**, or summaries.
_Avoid_: Metadata, annotation, signal, embedding

**Decision model**:
A non-generative model (such as Clef or Jev) that evaluates an **Item** or **Segment** against typed questions (`yes/no`, `choice`, `score`) and returns calibrated probabilities in a single pass.
_Avoid_: Classifier, router, LLM judge

**Decision**:
A typed, probability-scored answer produced by a **Decision model** for an **Item** or **Segment** (for example, whether a screenshot is clutter or which project bucket it fits).
_Avoid_: Tag, label, verdict, classification

**Match**:
A compact search result returned to an **Agent** identifying an **Item** or **Segment**, its **Source**, relevance score, and minimal locator prior to deeper inspection.
_Avoid_: Hit, result, row

**Reranker**:
A local model that refines the order of retrieved **Matches** by judging their stored text against the **Agent**’s query. It does not change whether the search is confident.
_Avoid_: Second search, confidence model

**Peek**:
A bounded, targeted inspection of a specific **Match**—such as a keyframe, short OCR excerpt, transcript window, or **Decisions**—that gives an **Agent** detail without flooding its context.
_Avoid_: Fetch, open, dump, read

**Query log**:
An opt-in, local-only file (`query_log.jsonl`, beside the **Catalog**) recording the **Owner**'s real searches, **Peeks**, and `eidx mark` choices as query text plus **Item** and **Segment** ids, never snippets, contents, or paths. It exists so a **Hill climb** can use real queries (ADR 0015).
_Avoid_: History, telemetry, analytics

### Evaluation

**Eval corpus**:
A fixed, reproducible collection of non-private synthetic **Items** (documents, PDFs, screenshots, photos, and multi-scene screen recordings) paired with an **Answer key** used to measure real-model quality.
_Avoid_: Test set, fixture dump, dataset

**Answer key**:
The expected search **Matches**, **Segment** timestamp windows, **Decisions**, and read-only **Agent** task outcomes used to grade a run against an **Eval corpus** or a private local **Source**.
_Avoid_: Ground truth, labels, golden file

**Scorecard**:
The structured JSON and terminal summary produced by one eval run measuring retrieval accuracy, **Decision** accuracy and keeper false-positive rate, **Agent** task smoothness and read-only safety, and latency.
_Avoid_: Report, metrics dump, log

**Baseline**:
The pinned **Scorecard** that every new eval run diffs against to catch regressions and verify model or code improvements.
_Avoid_: Control, incumbent, reference

**Hill climb**:
An experiment loop that improves **search** quality against a private known-item **Answer key** built from the **Owner**'s **Catalog**: one change at a time, kept only when the `dev` split improves under the keep rule, then confirmed once on the held-out `test` split (ADR 0013).
_Avoid_: Tuning run, sweep, optimization pass

**Ledger**:
The committed, aggregate-only record of one **Hill climb**: eval design, **Baseline**, every experiment with its metrics and verdict, and the held-out results.
_Avoid_: Lab notebook, experiment log, results dump

## Retired terms

**Action**, **Action plan**, **Approval policy**, and **Action journal** named the mutation layer of the former Organize Everything (`oe`) design. ADR 0011 deleted that layer; ADR 0005 keeps them as history. Don't use them for current behaviour.
