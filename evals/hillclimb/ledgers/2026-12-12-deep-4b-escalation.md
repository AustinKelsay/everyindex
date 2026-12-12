# Hill Climb #8 — Optional 4B deep reranker escalation (`feat/hc8-rerank-4b`)

Aggregates only. No query text, filenames, paths, snippets, or media content leave the machine. Workflow: `evals/hillclimb/README.md`, ADRs 0013–0014.

## Motivation

Hill Climb #6 showed that `10/11` top-10 `doc` misses and `13/15` top-10 `screenshot` misses already send their complete (`<= 240`-word) text to `Qwen3-Reranker-0.6B-4bit`, pointing to model reasoning capacity rather than passage slicing as the bottleneck on vague, paraphrased, and partial-memory queries.

## Dev experiments (`--split dev`, aggregates only)

Model tested: `vserifsaglam/Qwen3-Reranker-4B-4bit-MLX` (`2.17 GB`, pinned revision `9655b27c01d2ff1c49f7e672a04b70d630161b46`). Note: unrelated host background load averaged `65–765` during these runs, inflating wall latencies ~2.5–3× while rankings remained deterministic.

| # | Variant | `main dev` (`n=187`) | `extra dev` (`n=32`) | Verdict |
|---|---|---|---|---|
| 0 | Baseline `0.6B` only | `0.749 / 0.904 / 0.936 / 0.816` (`neg_fp 0.000`) | `0.656 / 0.844 / 0.906 / 0.746` (`neg_fp 0.100`) | Baseline |
| 1 | Full `4B` replacing `0.6B` | `0.727 / 0.920 / 0.936 / 0.811` (`win=11 loss=11`; `partial_memory +0.043`, `vague_paraphrase R@5 +0.095`, `doc MRR +0.022`; regressed `visual_description -0.077`, `screenshot -0.036`) | `0.688 / 0.844 / 0.906 / 0.767` (`win=2 loss=0`) | **Discard** as full replacement (`win=11 loss=11`) |
| 2 | Hybrid `0.6B → 4B` blend (`0.5/0.5`), trigger `top1 < 0.85 \|\| margin < 0.25`, `top-8` | `0.754 / 0.914 / 0.936 / 0.824` (`win=9 loss=3`) | `0.688 / 0.844 / 0.906 / 0.767` (`win=2 loss=0`) | Superseded by #4 |
| 3 | Tighter trigger `top1 < 0.70 \|\| margin < 0.15`, `top-8` | `0.754 / 0.914 / 0.936 / 0.824` (`win=9 loss=3`) | `0.688 / 0.844 / 0.906 / 0.767` (`win=2 loss=0`) | Still escalated `top1 < 0.05` photo/negative queries |
| 4 | Add lower floor: `0.05 <= top1 && (top1 < 0.70 \|\| margin < 0.15)`, `0.5/0.5` blend, `top-8` | **`0.759 / 0.914 / 0.936 / 0.827`** (`+0.011 / +0.011 / +0.000 / +0.011`, **`win=9 loss=2`**; `doc +0.015`, `screenshot +0.018`, `photo +0.000`, `av +0.000`, `partial_memory +0.043`, `question +0.021`, `vague_paraphrase R@5 +0.048`) | **`0.688 / 0.844 / 0.906 / 0.767`** (`+0.031 / +0.021`, **`win=2 loss=0`**) | **Frozen finalist** |

## Shipped design

- **Optional, zero-download at search time:** Mirrors `Qwen3-VL-Reranker-2B` (`eidx fetch-rerank-model --deep` downloads the optional 2.2 GB 4B escalator; `eidx doctor` reports `deep_rerank_model`). When not cached or when `EIDX_RERANK_DEEP=0`, search stays on the pure `0.6B` path with zero extra RAM or latency.
- **Selective escalation (`helpers/rerank/rerank.py`):** Runs `0.6B` first; when `4B` is cached and `0.05 <= top1 && (top1 < 0.70 || top1 - top2 < 0.15)`, scores the top-8 `0.6B` candidates in a single `4B` batch and blends `0.5 * p_06b + 0.5 * p_4b`.
- **Timeout safety (`src/interpreter/rerank.rs`):** Uses an `8 s` warm request timeout (matching visual rerank) only when the 4B escalator is cached and enabled.

## Quality gate results (all 6 gates `CHECK PASS`, strong held-out generalization)

Host load averaged `294–349` from unrelated background processes during the final six-gate sweep (`0` errors, `0` timeouts).

- `main: lexical` (`n=393`) — **CHECK PASS** (`+0.000`)
- `main: semantic` (`n=393`) — **CHECK PASS** (`+0.000`)
- `main: rerank` (`n=393`, `0.6B + 4B` hybrid) — **CHECK PASS**
  - `dev`: `all_positive = 0.759 / 0.914 / 0.936 / 0.827` (`hit@1 +0.016`, `MRR@20 +0.015` vs committed baseline), `mod:doc = 0.769`, `mod:screenshot = 0.714`, `mod:photo = 0.804`, `mod:av = 0.700`, `neg_fp = 0.000`.
  - `test` *(held-out)*: **`all_positive = 0.768 / 0.928 / 0.967 / 0.842`** (`hit@1 +0.006`, `R@5 +0.011`, **`MRR@20 +0.010`**), **`mod:screenshot = 0.778 / 0.852 (+0.037 / +0.031)`**, **`mod:doc = 0.800 / 0.871 (+0.000 / +0.011)`**, `mod:photo = 0.685 / 0.773 (-0.018 / -0.009)`, `mod:av = 1.000 / 1.000`, `style:vague_paraphrase R@5 = 0.800 (+0.050)`, `style:visual_description hit@1 = 0.840 (+0.040)`, `neg_fp = 0.000`.
- `extra: lexical` (`n=120`) — **CHECK PASS** (`+0.000`)
- `extra: semantic` (`n=120`) — **CHECK PASS** (`+0.000`)
- `extra: rerank` (`n=120`, `0.6B + 4B` hybrid) — **CHECK PASS**
  - `dev`: **`0.688 / 0.844 / 0.906 / 0.767`** (`+0.031 / +0.021`), `neg_fp = 0.100`.
  - `test` *(held-out)*: **`0.750 / 0.964 / 1.000 / 0.836`** (`+0.000 / +0.003`), `neg_fp = 0.167`.
