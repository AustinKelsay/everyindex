//! Answer key schema, corpus validation, and corpus fingerprinting (ADR 0010).

use super::{
    AgentSection, ClefSection, EvalError, Result, agent, canonicalize_locator_key,
    resolve_corpus_file, resolve_eval_sources, resolve_source_item_path,
    resolve_source_item_target,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::path::{Component, Path, PathBuf};
use walkdir::WalkDir;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnswerKeySource {
    pub name: String,
    pub root: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetrievalCategory {
    ExactText,
    SpeechTranscript,
    Visual,
    ImageSimilarity,
    Negative,
    /// Paraphrase queries that share no rare words with their target; evaluated only
    /// with `--semantic` (ADR 0012).
    Semantic,
}

impl RetrievalCategory {
    pub fn as_str(&self) -> &'static str {
        match self {
            RetrievalCategory::ExactText => "exact_text",
            RetrievalCategory::SpeechTranscript => "speech_transcript",
            RetrievalCategory::Visual => "visual",
            RetrievalCategory::ImageSimilarity => "image_similarity",
            RetrievalCategory::Negative => "negative",
            RetrievalCategory::Semantic => "semantic",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RetrievalQuery {
    pub id: String,
    pub category: RetrievalCategory,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_image: Option<String>,
    #[serde(default)]
    pub expected_items: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_segment_range_ms: Option<[i64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_visual_similarity: Option<f32>,
    #[serde(default)]
    pub requires_speech: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RetrievalSection {
    #[serde(default)]
    pub queries: Vec<RetrievalQuery>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnswerKey {
    pub schema_version: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_segment_window_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<AnswerKeySource>,
    #[serde(default)]
    pub retrieval: RetrievalSection,
    #[serde(default)]
    pub clef: ClefSection,
    #[serde(default)]
    pub agent: AgentSection,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorpusValidationSummary {
    pub total_files: usize,
    pub total_bytes: u64,
    pub referenced_files: usize,
}

impl AnswerKey {
    pub fn load(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path)?;
        let key: AnswerKey = serde_json::from_str(&raw)?;
        key.validate_schema(path)?;
        Ok(key)
    }

    pub(super) fn validate_schema(&self, path: &Path) -> Result<()> {
        let path_str = path.display().to_string();
        if self.schema_version.trim().is_empty() {
            return Err(EvalError::InvalidAnswerKey {
                path: path_str,
                reason: "schema_version must not be empty".to_string(),
            });
        }
        if self.name.trim().is_empty() {
            return Err(EvalError::InvalidAnswerKey {
                path: path_str,
                reason: "name must not be empty".to_string(),
            });
        }
        let mut seen_source_names = HashSet::new();
        for src in &self.sources {
            if src.root.trim().is_empty() {
                return Err(EvalError::InvalidAnswerKey {
                    path: path_str,
                    reason: format!("source '{}' root must not be empty", src.name),
                });
            }
            if src.name.trim().is_empty() {
                return Err(EvalError::InvalidAnswerKey {
                    path: path_str,
                    reason: "source name must not be empty".to_string(),
                });
            }
            if src
                .name
                .chars()
                .any(|c| c.is_control() || c == '/' || c == '\\')
            {
                return Err(EvalError::InvalidAnswerKey {
                    path: path_str,
                    reason: format!(
                        "source name '{}' must be a single normal path segment without separators or control characters",
                        src.name
                    ),
                });
            }
            let mut comps = Path::new(&src.name).components();
            let is_single_normal =
                matches!(comps.next(), Some(Component::Normal(_))) && comps.next().is_none();
            if !is_single_normal {
                return Err(EvalError::InvalidAnswerKey {
                    path: path_str,
                    reason: format!(
                        "source name '{}' must be a single normal path segment (no '.', '..', or path prefix)",
                        src.name
                    ),
                });
            }
            if !seen_source_names.insert(src.name.as_str()) {
                return Err(EvalError::InvalidAnswerKey {
                    path: path_str,
                    reason: format!("duplicate source name '{}'", src.name),
                });
            }
        }
        let mut seen_ids = HashSet::new();
        for q in &self.retrieval.queries {
            if q.id.trim().is_empty() {
                return Err(EvalError::InvalidAnswerKey {
                    path: path_str,
                    reason: "retrieval query id must not be empty".to_string(),
                });
            }
            if !seen_ids.insert(q.id.as_str()) {
                return Err(EvalError::InvalidAnswerKey {
                    path: path_str,
                    reason: format!("duplicate retrieval query id '{}'", q.id),
                });
            }
            match q.category {
                RetrievalCategory::ExactText
                | RetrievalCategory::SpeechTranscript
                | RetrievalCategory::Visual
                | RetrievalCategory::Semantic => {
                    if q.query.as_deref().map(str::trim).unwrap_or("").is_empty() {
                        return Err(EvalError::InvalidAnswerKey {
                            path: path_str,
                            reason: format!(
                                "retrieval query '{}' requires non-empty 'query'",
                                q.id
                            ),
                        });
                    }
                    if q.expected_items.is_empty() {
                        return Err(EvalError::InvalidAnswerKey {
                            path: path_str,
                            reason: format!(
                                "retrieval query '{}' requires at least one expected_items entry",
                                q.id
                            ),
                        });
                    }
                }
                RetrievalCategory::ImageSimilarity => {
                    if q.reference_image
                        .as_deref()
                        .map(str::trim)
                        .unwrap_or("")
                        .is_empty()
                    {
                        return Err(EvalError::InvalidAnswerKey {
                            path: path_str,
                            reason: format!(
                                "image_similarity query '{}' requires 'reference_image'",
                                q.id
                            ),
                        });
                    }
                    if q.expected_items.is_empty() {
                        return Err(EvalError::InvalidAnswerKey {
                            path: path_str,
                            reason: format!(
                                "image_similarity query '{}' requires at least one expected_items entry",
                                q.id
                            ),
                        });
                    }
                }
                RetrievalCategory::Negative => {
                    if q.query.as_deref().map(str::trim).unwrap_or("").is_empty() {
                        return Err(EvalError::InvalidAnswerKey {
                            path: path_str,
                            reason: format!("negative query '{}' requires non-empty 'query'", q.id),
                        });
                    }
                }
            }
            if let Some(ms) = q.min_visual_similarity
                && !ms.is_finite()
            {
                return Err(EvalError::InvalidAnswerKey {
                    path: path_str,
                    reason: format!(
                        "query '{}' has non-finite min_visual_similarity ({ms})",
                        q.id
                    ),
                });
            }
            if let Some([start_ms, end_ms]) = q.expected_segment_range_ms
                && (start_ms < 0 || end_ms <= start_ms)
            {
                return Err(EvalError::InvalidAnswerKey {
                    path: path_str,
                    reason: format!(
                        "query '{}' has invalid expected_segment_range_ms [{start_ms}, {end_ms}]",
                        q.id
                    ),
                });
            }
        }
        self.clef.validate_schema(&path_str)?;
        agent::validate_agent_tasks(&self.agent.tasks, &path_str)?;
        Ok(())
    }

    /// Validates that every file referenced by `retrieval.queries` exists under `corpus_dir`.
    pub fn validate_corpus(&self, corpus_dir: &Path) -> Result<CorpusValidationSummary> {
        if !corpus_dir.is_dir() {
            return Err(EvalError::MissingCorpusPath(
                corpus_dir.display().to_string(),
            ));
        }

        let mut referenced = HashSet::new();
        for q in &self.retrieval.queries {
            for rel in &q.expected_items {
                let candidate = resolve_corpus_file(corpus_dir, rel);
                if !candidate.is_file() {
                    return Err(EvalError::MissingCorpusPath(format!(
                        "{} (referenced by query '{}')",
                        candidate.display(),
                        q.id
                    )));
                }
                referenced.insert(rel.clone());
            }
            if let Some(ref img_rel) = q.reference_image {
                let candidate = resolve_corpus_file(corpus_dir, img_rel);
                if !candidate.is_file() {
                    return Err(EvalError::MissingCorpusPath(format!(
                        "{} (reference_image for query '{}')",
                        candidate.display(),
                        q.id
                    )));
                }
                referenced.insert(img_rel.clone());
            }
        }
        agent::validate_agent_corpus(&self.agent.tasks, corpus_dir, &mut referenced)?;

        for case in &self.clef.cases {
            let candidate = resolve_corpus_file(corpus_dir, &case.item);
            if !candidate.is_file() {
                return Err(EvalError::MissingCorpusPath(format!(
                    "{} (referenced by clef case '{}')",
                    candidate.display(),
                    case.id
                )));
            }
            referenced.insert(case.item.clone());
        }

        let mut total_files = 0usize;
        let mut total_bytes = 0u64;
        for entry in WalkDir::new(corpus_dir).follow_links(false) {
            let entry = entry.map_err(|err| std::io::Error::other(err.to_string()))?;
            if entry.file_type().is_file() {
                total_files += 1;
                total_bytes += entry
                    .metadata()
                    .map_err(|err| std::io::Error::other(err.to_string()))?
                    .len();
            }
        }

        Ok(CorpusValidationSummary {
            total_files,
            total_bytes,
            referenced_files: referenced.len(),
        })
    }
}

pub fn corpus_size_bytes(corpus_dir: &Path) -> Result<u64> {
    if !corpus_dir.is_dir() {
        return Err(EvalError::MissingCorpusPath(
            corpus_dir.display().to_string(),
        ));
    }
    let mut total = 0u64;
    for entry in WalkDir::new(corpus_dir).follow_links(false) {
        let entry = entry.map_err(|err| std::io::Error::other(err.to_string()))?;
        if entry.file_type().is_file() {
            total += entry
                .metadata()
                .map_err(|err| std::io::Error::other(err.to_string()))?
                .len();
        }
    }
    Ok(total)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalConfig {
    pub suite: String,
    pub answer_key_name: String,
    pub answer_key_path: String,
    pub private_mode: bool,
    pub visual_enabled: bool,
    #[serde(default)]
    pub speech_enabled: bool,
    /// `--semantic` dense text search was on (ADR 0012). Omitted from JSON when off, so
    /// Scorecards from runs without it are unchanged.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub semantic_enabled: bool,
    /// The text-embedding Interpreter version (model + chunking tag) when `semantic_enabled`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clipstral_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clipstral_preset: Option<String>,
    pub segment_window_secs: u64,
    pub max_regression: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corpus_fingerprint: Option<String>,
}

/// Computes a deterministic SHA-256 hex digest over the Answer key JSON and sorted corpus
/// source file paths + sizes/content hashes so Scorecards can detect corpus drift.
pub fn compute_corpus_fingerprint(
    answer_key_path: &Path,
    sources: &[AnswerKeySource],
) -> Option<String> {
    let mut hasher = Sha256::new();
    hasher.update(b"eidx-eval-corpus-v1\n");
    if let Ok(key_bytes) = std::fs::read(answer_key_path) {
        hasher.update(b"answer_key:");
        hasher.update((key_bytes.len() as u64).to_le_bytes());
        hasher.update(&key_bytes);
    }

    let mut sorted_sources = sources.to_vec();
    sorted_sources.sort_by(|a, b| a.name.cmp(&b.name));

    for src in &sorted_sources {
        hasher.update(b"\nsource:");
        hasher.update(src.name.as_bytes());
        let root = Path::new(&src.root);
        if !root.is_dir() {
            continue;
        }
        let mut entries: Vec<(String, PathBuf, u64)> = Vec::new();
        for entry in WalkDir::new(root)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| {
                e.depth() == 0 || !e.file_name().to_str().is_some_and(|n| n.starts_with('.'))
            })
            .flatten()
        {
            if !entry.file_type().is_file() {
                continue;
            }
            let Ok(rel) = entry.path().strip_prefix(root) else {
                continue;
            };
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            entries.push((rel_str, entry.path().to_path_buf(), size));
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));

        for (rel_str, path, size) in entries {
            hasher.update(b"\nfile:");
            hasher.update(rel_str.as_bytes());
            hasher.update(b":");
            hasher.update(size.to_le_bytes());
            if let Ok(mut f) = std::fs::File::open(&path) {
                let mut file_hasher = Sha256::new();
                if std::io::copy(&mut f, &mut file_hasher).is_ok() {
                    hasher.update(file_hasher.finalize());
                }
            }
        }
    }

    Some(format!("{:x}", hasher.finalize()))
}

/// Computes a deterministic SHA-256 hex digest for **private mode** over ONLY the Answer key
/// JSON and the sorted Answer-key-referenced files, skipping all unrelated files under personal
/// source directories (e.g. `~/Downloads`, `~/Desktop/Screens`).
pub fn compute_private_corpus_fingerprint(
    answer_key_path: &Path,
    answer_key: &AnswerKey,
    sources: &[AnswerKeySource],
) -> Option<String> {
    let mut hasher = Sha256::new();
    hasher.update(b"eidx-eval-private-corpus-v1\n");
    if let Ok(key_bytes) = std::fs::read(answer_key_path) {
        hasher.update(b"answer_key:");
        hasher.update((key_bytes.len() as u64).to_le_bytes());
        hasher.update(&key_bytes);
    }

    let mut specs: Vec<&str> = Vec::new();
    for q in &answer_key.retrieval.queries {
        for item in &q.expected_items {
            specs.push(item.as_str());
        }
        if let Some(ref img) = q.reference_image {
            specs.push(img.as_str());
        }
    }
    for c in &answer_key.clef.cases {
        specs.push(c.item.as_str());
    }
    for t in &answer_key.agent.tasks {
        for item in &t.expected_items {
            specs.push(item.as_str());
        }
    }

    let mut referenced_files: BTreeMap<(String, String), Option<PathBuf>> = BTreeMap::new();
    for spec in specs {
        if let Some((src_name, rel_path, resolved_path)) = resolve_source_item_target(sources, spec)
        {
            let key = if !src_name.is_empty() {
                (src_name, rel_path)
            } else {
                (
                    String::new(),
                    canonicalize_locator_key(&resolved_path.to_string_lossy()),
                )
            };
            referenced_files.entry(key).or_insert(Some(resolved_path));
        } else {
            let norm = spec.replace('\\', "/");
            referenced_files
                .entry((String::new(), norm))
                .or_insert(None);
        }
    }

    for ((src_name, rel_str), maybe_path) in referenced_files {
        hasher.update(b"\nref:");
        hasher.update(src_name.as_bytes());
        hasher.update(b":");
        hasher.update(rel_str.as_bytes());
        if let Some(path) = maybe_path
            && let Ok(meta) = std::fs::metadata(&path)
        {
            hasher.update(b":present:");
            hasher.update(meta.len().to_le_bytes());
            if let Ok(mut f) = std::fs::File::open(&path) {
                let mut file_hasher = Sha256::new();
                if std::io::copy(&mut f, &mut file_hasher).is_ok() {
                    hasher.update(file_hasher.finalize());
                }
            }
        } else {
            hasher.update(b":missing");
        }
    }

    Some(format!("{:x}", hasher.finalize()))
}

pub(crate) fn compute_corpus_fingerprint_for_mode(
    answer_key_path: &Path,
    answer_key: &AnswerKey,
    sources: &[AnswerKeySource],
    private_mode: bool,
) -> Option<String> {
    if private_mode {
        compute_private_corpus_fingerprint(answer_key_path, answer_key, sources)
    } else {
        compute_corpus_fingerprint(answer_key_path, sources)
    }
}

/// Validates that all `expected_items`, `reference_image`, `clef.cases`, and `agent` item
/// specifiers resolve under the configured eval **Sources**, returning warning messages for
/// any unresolved items (without aborting the run).
pub fn find_unresolved_answer_key_items(
    answer_key: &AnswerKey,
    sources: &[AnswerKeySource],
) -> Vec<String> {
    let mut warnings = Vec::new();
    for q in &answer_key.retrieval.queries {
        for item in &q.expected_items {
            if resolve_source_item_path(sources, item).is_none() {
                warnings.push(format!(
                    "retrieval query '{}' expected_item '{}' did not resolve under configured sources",
                    q.id, item
                ));
            }
        }
        if let Some(ref img) = q.reference_image
            && resolve_source_item_path(sources, img).is_none()
        {
            warnings.push(format!(
                "retrieval query '{}' reference_image '{}' did not resolve under configured sources",
                q.id, img
            ));
        }
    }
    for c in &answer_key.clef.cases {
        if resolve_source_item_path(sources, &c.item).is_none() {
            warnings.push(format!(
                "clef case '{}' item '{}' did not resolve under configured sources",
                c.id, c.item
            ));
        }
    }
    for t in &answer_key.agent.tasks {
        for item in &t.expected_items {
            if resolve_source_item_path(sources, item).is_none() {
                warnings.push(format!(
                    "agent task '{}' expected_item '{}' did not resolve under configured sources",
                    t.id, item
                ));
            }
        }
    }
    warnings
}

/// Convenience wrapper resolving eval **Sources** for `answer_key` / `corpus_dir` and
/// returning load-time warnings for any unresolved item references.
pub fn find_unresolved_items_for_corpus(
    answer_key: &AnswerKey,
    corpus_dir: &Path,
) -> Result<Vec<String>> {
    let sources = resolve_eval_sources(answer_key, corpus_dir)?;
    Ok(find_unresolved_answer_key_items(answer_key, &sources))
}
