# Organize Everything

A local, private, agent-first indexing and organization interface across an **Owner**'s local folders and cloud **Sources**. It builds a lightweight local **Catalog** using specialized local **Interpreters** and exposes search, inspection, and approval-gated, reversible **Actions** to **Agents** without copying source files into a separate vault.

## Language

### Actors & Boundaries

**Owner**:
The person whose local machine and cloud **Sources** are indexed and who configures the **Approval policy** and approves or undoes **Action plans**.
_Avoid_: User, human, operator

**Agent**:
An AI caller (local or trusted private cloud) that queries the **Catalog** and proposes **Action plans** through the tool interface.
_Avoid_: Client, assistant, bot

**Privacy boundary**:
The explicit separation keeping the **Catalog** and **Interpreters** local to the **Owner**'s machine while making clear that connecting a non-private cloud LLM to the agent interface sends returned data off-host.
_Avoid_: Sandbox, fence, security model

### Sources & Index

**Source**:
A local or cloud location where the **Owner**'s files live (such as a Mac folder, iCloud Drive, an Apple Photos library, or a Google Drive remote).
_Avoid_: Provider, storage, drive, backend

**Connector**:
The read/write boundary for one **Source** that lists, reads, and inspects **Items** in place, and mutates them where the **Source** allows it (an Apple Photos library is read-only).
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
The local index storing **Item** locators, **Segment** timestamps, and **Interpretations** without hoarding copies of source **Items**.
_Avoid_: Store, vault, archive, database, locker

### Understanding & Retrieval

**Interpreter**:
A specialized local model or extractor—such as visual embedding (Clipstral), OCR, speech-to-text, a **Decision model**, or an optional summarizer—that produces **Interpretations** for an **Item** or **Segment**.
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

**Peek**:
A bounded, targeted inspection of a specific **Match**—such as a keyframe, short OCR excerpt, transcript window, or **Decisions**—that gives an **Agent** detail without flooding its context.
_Avoid_: Fetch, open, dump, read

### Organization & Safety

**Action**:
A reversible change applied to one or more **Items** through their **Connectors**, such as renaming, tagging, archiving, moving within or between **Sources**, or exporting a copy out of a read-only **Source**.
_Avoid_: Operation, mutation, job, command

**Action plan**:
A proposed batch of **Actions** assembled for review and gated by the **Approval policy** before execution.
_Avoid_: Batch, changeset, diff, queue

**Approval policy**:
The **Owner**'s configuration defining which **Actions** require explicit approval and which may run automatically (including confidence thresholds on **Decisions**).
_Avoid_: Permissions, guardrails, ruleset

**Action journal**:
The append-only local history of executed **Actions** that records before/after locators so the **Owner** can quickly undo any change.
_Avoid_: Audit log, history, undo stack

### Evaluation

**Eval corpus**:
A fixed, reproducible collection of non-private synthetic **Items** (documents, PDFs, screenshots, photos, and multi-scene screen recordings) paired with an **Answer key** used to measure real-model quality.
_Avoid_: Test set, fixture dump, dataset

**Answer key**:
The expected search **Matches**, **Segment** timestamp windows, **Decisions**, and **Agent** task outcomes used to grade a run against an **Eval corpus** or a private local **Source**.
_Avoid_: Ground truth, labels, golden file

**Scorecard**:
The structured JSON and terminal summary produced by one eval run measuring retrieval accuracy, **Decision** accuracy and keeper false-positive rate, **Agent** task smoothness, and latency.
_Avoid_: Report, metrics dump, log

**Baseline**:
The pinned **Scorecard** that every new eval run diffs against to catch regressions and verify model or code improvements.
_Avoid_: Control, incumbent, reference
