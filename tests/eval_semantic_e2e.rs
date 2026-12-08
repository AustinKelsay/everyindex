//! `eidx-eval --semantic`: the `semantic` retrieval category, the committed
//! `everyindex-synthetic-semantic-v1` Answer key and Baseline, and the
//! `semantic_enabled` coverage gate (ADR 0012, ADR 0013).

mod common;

use common::{NoopOcr, NoopPdf, repo_root};
use everyindex::eval::{
    AnswerKey, RetrievalCategory, RetrievalEvalOptions, RetrievalQuery, RetrievalSection,
    diff_scorecards, find_unresolved_items_for_corpus, read_scorecard, run_retrieval_eval,
};
use everyindex::interpreter::{
    InterpreterError, InterpreterSuite, TEXT_EMBEDDING_DIM, TextEmbeddingInterpreter,
    normalize_text_embedding,
};
use tempfile::TempDir;

/// Embeds each word onto one of a few concept axes, so a paraphrase that shares no
/// words with its target still lands close to it.
struct ConceptEmbedder;

const CONCEPTS: &[&[&str]] = &[
    &[
        "food",
        "buy",
        "groceries",
        "milk",
        "bread",
        "apples",
        "store",
    ],
    &["invoice", "bill", "owe", "supplier", "payment", "vendor"],
];

fn embed(text: &str) -> Vec<f32> {
    let mut v = vec![0.0f32; TEXT_EMBEDDING_DIM];
    for word in text
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        if let Some(axis) = CONCEPTS.iter().position(|g| g.contains(&word)) {
            v[axis] += 1.0;
        }
    }
    if v.iter().all(|x| *x == 0.0) {
        v[TEXT_EMBEDDING_DIM - 1] = 1.0;
    }
    normalize_text_embedding(v, TEXT_EMBEDDING_DIM).unwrap()
}

impl TextEmbeddingInterpreter for ConceptEmbedder {
    fn name(&self) -> &str {
        "concept_embed"
    }

    fn version(&self) -> &str {
        "concept_embed-v1"
    }

    fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, InterpreterError> {
        Ok(texts.iter().map(|t| embed(t)).collect())
    }

    fn embed_query(&self, query: &str) -> Result<Vec<f32>, InterpreterError> {
        Ok(embed(query))
    }
}

fn query(id: &str, category: RetrievalCategory, text: &str, expected: &str) -> RetrievalQuery {
    RetrievalQuery {
        id: id.to_string(),
        category,
        query: Some(text.to_string()),
        reference_image: None,
        expected_items: vec![expected.to_string()],
        expected_segment_range_ms: None,
        min_visual_similarity: None,
        requires_speech: false,
        notes: None,
    }
}

#[test]
fn semantic_queries_are_skipped_without_semantic_and_scored_with_it() {
    let tmp = TempDir::new().unwrap();
    let corpus = tmp.path().join("corpus");
    std::fs::create_dir_all(corpus.join("docs")).unwrap();
    std::fs::write(corpus.join("docs/list.txt"), "milk bread apples").unwrap();
    std::fs::write(corpus.join("docs/invoice.txt"), "invoice payment vendor").unwrap();

    let key = AnswerKey {
        schema_version: "1".to_string(),
        name: "semantic-mini".to_string(),
        description: None,
        default_segment_window_secs: None,
        sources: vec![],
        retrieval: RetrievalSection {
            queries: vec![
                query(
                    "sem-food",
                    RetrievalCategory::Semantic,
                    "food to buy at the store",
                    "docs/list.txt",
                ),
                query(
                    "exact-invoice",
                    RetrievalCategory::ExactText,
                    "invoice payment",
                    "docs/invoice.txt",
                ),
            ],
        },
        clef: Default::default(),
        agent: Default::default(),
    };
    let opts = RetrievalEvalOptions {
        corpus_dir: corpus,
        answer_key_path: tmp.path().join("answer_key.json"),
        private_mode: false,
        suite_label: "retrieval".to_string(),
        segment_window_secs: None,
        clipstral_model: None,
        clipstral_preset: None,
        max_regression: 0.05,
        top_k: 5,
    };

    let lexical = InterpreterSuite::new(Box::new(NoopOcr), Box::new(NoopPdf));
    let sc = run_retrieval_eval(&key, &opts, &lexical).unwrap();
    let ret = sc.retrieval.as_ref().unwrap();
    assert!(!sc.config.semantic_enabled);
    assert_eq!(sc.config.semantic_model, None);
    assert_eq!(ret.skipped_queries, 1, "semantic query must be skipped");
    assert_eq!(ret.evaluated_queries, 1);
    let json = serde_json::to_value(&sc).unwrap();
    assert!(
        json["config"].get("semantic_enabled").is_none(),
        "Scorecards without --semantic keep their shape"
    );

    let semantic = InterpreterSuite::new(Box::new(NoopOcr), Box::new(NoopPdf))
        .with_text_embedding(Box::new(ConceptEmbedder));
    let sc = run_retrieval_eval(&key, &opts, &semantic).unwrap();
    let ret = sc.retrieval.as_ref().unwrap();
    assert!(sc.config.semantic_enabled);
    assert!(
        sc.config
            .semantic_model
            .as_deref()
            .is_some_and(|m| m.starts_with("concept_embed-v1")),
        "got {:?}",
        sc.config.semantic_model
    );
    assert_eq!(ret.skipped_queries, 0);
    let sem = ret
        .query_results
        .iter()
        .find(|q| q.id == "sem-food")
        .unwrap();
    assert!(
        sem.hit_at_1,
        "the paraphrase shares no words with its target; only the dense pass can find it"
    );
    let cat = &ret.by_category["semantic"];
    assert_eq!(cat.evaluated, 1);
    assert!((cat.hit_at_1 - 1.0).abs() < 1e-9);
}

#[test]
fn committed_semantic_answer_key_resolves_and_keeps_controls_in_sync() {
    let path = repo_root().join("evals/answer_key_semantic.json");
    let key = AnswerKey::load(&path).expect("load evals/answer_key_semantic.json");
    let corpus = repo_root().join("evals/corpus");
    assert_eq!(
        find_unresolved_items_for_corpus(&key, &corpus).unwrap(),
        Vec::<String>::new()
    );

    let semantic: Vec<_> = key
        .retrieval
        .queries
        .iter()
        .filter(|q| q.category == RetrievalCategory::Semantic)
        .collect();
    assert!(
        semantic.len() >= 6,
        "expected >= 6 semantic queries, got {}",
        semantic.len()
    );
    for category in [
        RetrievalCategory::ExactText,
        RetrievalCategory::Visual,
        RetrievalCategory::Negative,
    ] {
        assert!(
            key.retrieval.queries.iter().any(|q| q.category == category),
            "missing {category:?} control"
        );
    }

    // Controls are verbatim copies of everyindex-synthetic-v1 queries, so a change to
    // one key cannot silently diverge from the other.
    let main = AnswerKey::load(&repo_root().join("evals/answer_key.json")).unwrap();
    for q in key
        .retrieval
        .queries
        .iter()
        .filter(|q| q.category != RetrievalCategory::Semantic)
    {
        let original = main
            .retrieval
            .queries
            .iter()
            .find(|m| m.id == q.id)
            .unwrap_or_else(|| panic!("control {} is not in answer_key.json", q.id));
        assert_eq!(q, original, "control {} drifted from answer_key.json", q.id);
    }

    // Paraphrases share no distinctive word (5+ letters) with their plain-text targets.
    for q in &semantic {
        let target = &q.expected_items[0];
        if !(target.ends_with(".md") || target.ends_with(".txt")) {
            continue;
        }
        let body = std::fs::read_to_string(corpus.join(target))
            .unwrap()
            .to_lowercase();
        for word in q
            .query
            .as_deref()
            .unwrap()
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.len() >= 5)
        {
            assert!(
                !body.contains(word),
                "{} shares '{word}' with {target}",
                q.id
            );
        }
    }
}

#[test]
fn committed_semantic_baseline_gates_dropping_semantic() {
    let baseline =
        read_scorecard(&repo_root().join("evals/baseline_semantic.json")).expect("read baseline");
    assert!(baseline.config.semantic_enabled);
    assert_eq!(
        baseline.config.answer_key_name,
        "everyindex-synthetic-semantic-v1"
    );
    let ret = baseline.retrieval.as_ref().unwrap();
    assert_eq!(ret.by_category["semantic"].evaluated, 12);

    assert!(
        diff_scorecards(&baseline, &baseline, 0.05)
            .regressions
            .is_empty()
    );

    let mut without = baseline.clone();
    without.config.semantic_enabled = false;
    without.config.semantic_model = None;
    let diff = diff_scorecards(&without, &baseline, 0.05);
    assert!(
        diff.regressions
            .iter()
            .any(|r| r.contains("semantic_enabled dropped")),
        "got {:?}",
        diff.regressions
    );
}
