# 02: Clef Decision calibration & keeper-safety eval suite

**What to build:** Extend `evals/answer_key.json` and `oe-eval` with the Clef sorting suite (`--suite clef` and included in `--suite all`): label ~20+ synthetic throwaway clutter vs. important keeper **Items** (plus category buckets like `debug`, `receipt`, `reference`, `personal`) inside `evals/corpus/`, evaluate them through local Ollama Clef (`--clef-model`, defaulting to `clef-flash`), and score clutter recall, **keeper false-positive rate at auto-approve threshold (`>= 0.85`)**, category accuracy, and per-item latency—enforcing a hard regression gate if keeper false positives exceed the allowed ceiling.

**Blocked by:** 01: Synthetic Eval corpus, Retrieval eval suite, and Baseline diff runner.

**Status:** ready-for-agent

- [ ] `evals/answer_key.json` includes labeled clutter-vs-keeper (`noul`) and category (`choice`) expectations over synthetic **Eval corpus** **Items**
- [ ] `oe-eval run --suite clef` evaluates every labeled **Item** via `OllamaClefInterpreter` (or injected stub in tests) and records clutter recall, keeper false-positive rate at `confidence >= 0.85`, category accuracy, and latency in the **Scorecard**
- [ ] Hard regression gate fails red (non-zero exit) if keeper false positives exceed the configured ceiling or regress above **Baseline**
- [ ] Fast `cargo test` integration tests verify scoring, keeper-safety failure gating, and **Baseline** diffing using deterministic stub `DecisionInterpreter`s
