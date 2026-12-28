//! Triage: Decision model evaluation and Decision persistence.
//!
//! Builds [`DecisionInput`]s for Items/Segments (text excerpts and a bounded
//! keyframe/image), runs a [`DecisionInterpreter`] (Clef/Jev-style, ADR 0003) over
//! typed questions, persists the resulting Decisions, and ranks candidates for
//! triage (`triage_matches` over Catalog Matches, `triage_texts` over ad-hoc texts)
//! by a primary question's expected outcome, confidence, and score.

use super::{
    Catalog, CatalogError, DEFAULT_MAX_SNIPPET_CHARS, DEFAULT_PEEK_KEYFRAME_MAX_DIM, Match, Result,
    SearchQuery, Segment, StoredDecision, TriageCandidates, TriageMatchItem, TriageMatchesReport,
    TriageOptions, TriageTextInput, TriageTextItem, TriageTextsReport, now_epoch_ms,
};

use crate::connector::{ItemMediaKind, ItemStatus};
use crate::interpreter::{
    DEFAULT_DECISION_IMAGE_MAX_DIM, DecisionImage, DecisionInput, DecisionInterpreter,
    DecisionQuestion, DecisionResult, InterpretationKind, InterpreterError, extract_keyframe_jpeg,
    render_bounded_image_jpeg, validate_decision_results,
};
use rusqlite::{Connection, params};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

/// Maximum raw image size (10 MiB) read as a fallback when bounded JPEG transcoding fails.
const MAX_RAW_DECISION_IMAGE_BYTES: u64 = 10 * 1024 * 1024;

/// Structured Decision input header: file name, containing folder, and media kind on
/// separate labelled lines so the Decision model can weigh them independently.
fn decision_input_header(relative_path: &str, media_kind: ItemMediaKind) -> String {
    let (folder, name) = match relative_path.rsplit_once('/') {
        Some((folder, name)) => (Some(folder), name),
        None => (None, relative_path),
    };
    let mut header = format!("File name: {name}\n");
    if let Some(folder) = folder {
        header.push_str(&format!("Folder: {folder}\n"));
    }
    header.push_str(&format!("Media kind: {media_kind}"));
    header
}

/// Human-readable label for a stored Interpretation kind, so OCR, PDF text, file contents,
/// and transcripts are not fused into one unlabelled blob.
fn interpretation_section_label(kind: &str) -> &'static str {
    [
        (InterpretationKind::Ocr, "Text visible in the image (OCR)"),
        (InterpretationKind::PdfText, "PDF text"),
        (InterpretationKind::DocumentText, "Document text"),
        (InterpretationKind::Text, "File contents"),
        (InterpretationKind::Transcript, "Spoken transcript"),
        (InterpretationKind::LocatorSummary, "Summary"),
    ]
    .into_iter()
    .find(|(k, _)| k.as_str() == kind)
    .map_or("Summary", |(_, label)| label)
}

impl Catalog {
    pub fn store_decision(
        &self,
        item_id: i64,
        segment_id: Option<i64>,
        result: &DecisionResult,
    ) -> Result<StoredDecision> {
        upsert_decision_on_conn(&self.conn, item_id, segment_id, result)
    }

    pub fn evaluate_item_decisions(
        &self,
        locator: &str,
        segment_id: Option<i64>,
        questions: &[DecisionQuestion],
        interpreter: &dyn DecisionInterpreter,
    ) -> Result<Vec<StoredDecision>> {
        let (item_id, resolved_segment, input) =
            self.build_decision_input_for_locator(locator, segment_id)?;
        let raw_results = interpreter.evaluate(&input, questions)?;
        validate_decision_results(questions, &raw_results)?;

        let seg_id = resolved_segment.map(|s| s.id);
        let tx = self.conn.unchecked_transaction()?;
        let mut stored = Vec::with_capacity(raw_results.len());
        for res in &raw_results {
            stored.push(upsert_decision_on_conn(&tx, item_id, seg_id, res)?);
        }
        tx.commit()?;
        Ok(stored)
    }

    pub fn list_decisions(
        &self,
        locator: &str,
        segment_id: Option<i64>,
    ) -> Result<Vec<StoredDecision>> {
        let (item, seg) = self.resolve_item_and_segment(locator, None, segment_id)?;
        self.load_stored_decisions(item.item_id, seg.map(|s| s.id))
    }

    /// Resolves Catalog triage candidates (explicit locators, search query, or active Items)
    /// and evaluates + ranks them via [`Self::triage_matches`].
    pub fn triage(
        &self,
        candidates: &TriageCandidates,
        questions: &[DecisionQuestion],
        interpreter: &dyn DecisionInterpreter,
        options: &TriageOptions,
    ) -> Result<TriageMatchesReport> {
        let resolved = match candidates {
            TriageCandidates::Locators(locators) => {
                let mut out = Vec::with_capacity(locators.len());
                for loc in locators {
                    out.push(self.match_for_locator(loc, DEFAULT_MAX_SNIPPET_CHARS)?);
                }
                out
            }
            TriageCandidates::Query {
                text,
                source,
                limit,
            } => {
                let mut sq = SearchQuery::new(text)
                    .with_limit(*limit)
                    .with_max_snippet_chars(DEFAULT_MAX_SNIPPET_CHARS);
                if let Some(src) = source {
                    sq = sq.with_source(src);
                }
                self.search(&sq)?
            }
            TriageCandidates::Active { source, limit } => {
                self.list_active_matches(source.as_deref(), *limit, DEFAULT_MAX_SNIPPET_CHARS)?
            }
        };
        self.triage_matches(&resolved, questions, interpreter, options)
    }

    pub fn triage_texts(
        messages: &[TriageTextInput],
        questions: &[DecisionQuestion],
        interpreter: &dyn DecisionInterpreter,
        options: &TriageOptions,
    ) -> Result<TriageTextsReport> {
        triage_texts(messages, questions, interpreter, options)
    }

    pub fn triage_matches(
        &self,
        matches: &[Match],
        questions: &[DecisionQuestion],
        interpreter: &dyn DecisionInterpreter,
        options: &TriageOptions,
    ) -> Result<TriageMatchesReport> {
        if questions.is_empty() {
            return Err(CatalogError::Interpreter(
                InterpreterError::DecisionValidation {
                    question_key: String::new(),
                    message: "at least one DecisionQuestion is required for triage".to_string(),
                },
            ));
        }

        let mut ranked: Vec<(usize, TriageMatchItem)> = Vec::new();
        let mut pending_writes: Vec<(i64, Option<i64>, DecisionResult)> = Vec::new();
        for (idx, m) in matches.iter().enumerate() {
            let (item_id, resolved_seg, input) =
                self.build_decision_input_for_locator(&m.locator, m.segment_id)?;
            let results = interpreter.evaluate(&input, questions)?;
            validate_decision_results(questions, &results)?;

            let seg_id = resolved_seg.map(|s| s.id).or(m.segment_id);
            if options.persist {
                for res in &results {
                    pending_writes.push((item_id, seg_id, res.clone()));
                }
            }

            let primary =
                select_primary_decision(&results, options.primary_question_key.as_deref())
                    .ok_or_else(|| {
                        CatalogError::Interpreter(InterpreterError::DecisionValidation {
                            question_key: options.primary_question_key.clone().unwrap_or_default(),
                            message: "primary question key not found in decision results"
                                .to_string(),
                        })
                    })?;

            if !triage_options_accept(primary, options) {
                continue;
            }
            let priority_score =
                compute_priority_score(primary, options.expected_outcome.as_deref());
            ranked.push((
                idx,
                TriageMatchItem {
                    matched: m.clone(),
                    decisions: results,
                    priority_score,
                },
            ));
        }

        if !pending_writes.is_empty() {
            let tx = self.conn.unchecked_transaction()?;
            for (item_id, seg_id, res) in &pending_writes {
                upsert_decision_on_conn(&tx, *item_id, *seg_id, res)?;
            }
            tx.commit()?;
        }

        ranked.sort_by(|(idx_a, a), (idx_b, b)| {
            b.priority_score
                .total_cmp(&a.priority_score)
                .then_with(|| idx_a.cmp(idx_b))
        });
        if let Some(top_k) = options.top_k {
            ranked.truncate(top_k);
        }

        Ok(TriageMatchesReport {
            evaluated: matches.len(),
            selected: ranked.into_iter().map(|(_, item)| item).collect(),
        })
    }

    fn build_decision_input_for_locator(
        &self,
        locator: &str,
        segment_id: Option<i64>,
    ) -> Result<(i64, Option<Segment>, DecisionInput)> {
        let (item, resolved_segment) = self.resolve_item_and_segment(locator, None, segment_id)?;
        if item.status != ItemStatus::Active {
            return Err(CatalogError::ItemNotFound(locator.into()));
        }

        let seg_filter = resolved_segment.as_ref().map(|s| s.id);
        let mut stmt = self.conn.prepare(
            "SELECT kind, content
             FROM interpretations
             WHERE item_id = ?1
               AND (?2 IS NULL OR segment_id IS NULL OR segment_id = ?2)
             ORDER BY id ASC",
        )?;
        let rows: Vec<(String, String)> = stmt
            .query_map(params![item.item_id, seg_filter], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);

        let mut input = DecisionInput::default();
        let mut has_extracted_text = false;
        let mut sections = Vec::with_capacity(rows.len());
        for (kind, content) in &rows {
            let trimmed = content.trim();
            if trimmed.is_empty() {
                continue;
            }
            if kind != InterpretationKind::LocatorSummary.as_str() {
                has_extracted_text = true;
            }
            sections.push(format!(
                "{}:\n{trimmed}",
                interpretation_section_label(kind)
            ));
        }
        let header = decision_input_header(&item.relative_path, item.media_kind);
        let joined_text = sections.join("\n\n");

        if joined_text.is_empty() {
            input = input.with_text(header);
        } else {
            input = input.with_text(format!("{header}\n\n{joined_text}"));
        }

        match item.media_kind {
            ItemMediaKind::Image => {
                let mut visual_err: Option<CatalogError> = None;
                let source = self
                    .load_source_for_item(item.item_id)?
                    .ok_or_else(|| CatalogError::SourceNotFound(item.source_name.clone()))?;
                match self
                    .connector_for_source(&source)
                    .and_then(|c| c.materialize(&item.locator).map_err(CatalogError::from))
                {
                    Ok(materialized) => {
                        match render_bounded_image_jpeg(
                            materialized.path(),
                            DEFAULT_DECISION_IMAGE_MAX_DIM,
                        ) {
                            Ok(bounded) => {
                                drop(materialized);
                                input = input.with_image(DecisionImage::from_bytes(
                                    bounded.bytes,
                                    bounded.mime_type,
                                ));
                            }
                            Err(render_err) => {
                                let mime = infer_image_mime_type(materialized.path());
                                if matches!(
                                    mime,
                                    "image/png" | "image/jpeg" | "image/webp" | "image/gif"
                                ) && let Ok(Some(bytes)) = read_file_bounded(
                                    materialized.path(),
                                    MAX_RAW_DECISION_IMAGE_BYTES,
                                ) {
                                    drop(materialized);
                                    input =
                                        input.with_image(DecisionImage::from_bytes(bytes, mime));
                                } else {
                                    drop(materialized);
                                    visual_err = Some(CatalogError::Interpreter(render_err));
                                }
                            }
                        }
                    }
                    Err(err) => {
                        visual_err = Some(err);
                    }
                }
                if !has_extracted_text && let Some(err) = visual_err {
                    return Err(err);
                }
            }
            ItemMediaKind::Video => {
                let mut visual_err: Option<CatalogError> = None;
                let source = self
                    .load_source_for_item(item.item_id)?
                    .ok_or_else(|| CatalogError::SourceNotFound(item.source_name.clone()))?;
                match self
                    .connector_for_source(&source)
                    .and_then(|c| c.materialize(&item.locator).map_err(CatalogError::from))
                {
                    Ok(materialized) => {
                        let timestamp_ms = resolved_segment
                            .as_ref()
                            .map(|seg| seg.start_ms + (seg.end_ms - seg.start_ms) / 2)
                            .unwrap_or(0);
                        match extract_keyframe_jpeg(
                            materialized.path(),
                            timestamp_ms,
                            DEFAULT_PEEK_KEYFRAME_MAX_DIM,
                        ) {
                            Ok(kf) => {
                                input = input
                                    .with_image(DecisionImage::from_bytes(kf.bytes, kf.mime_type));
                            }
                            Err(err) => {
                                visual_err = Some(CatalogError::Interpreter(err));
                            }
                        }
                        drop(materialized);
                    }
                    Err(err) => {
                        visual_err = Some(err);
                    }
                }
                if !has_extracted_text && let Some(err) = visual_err {
                    return Err(err);
                }
            }
            ItemMediaKind::Text | ItemMediaKind::Pdf | ItemMediaKind::Audio => {}
        }

        if input.is_empty() {
            input = input.with_text(format!("{} ({})", item.relative_path, item.media_kind));
        }

        Ok((item.item_id, resolved_segment, input))
    }

    pub(super) fn load_stored_decisions(
        &self,
        item_id: i64,
        segment_id: Option<i64>,
    ) -> Result<Vec<StoredDecision>> {
        let mut stmt = self.conn.prepare(
            "SELECT
                 id, item_id, segment_id, model_name, question_key, schema_version,
                 decision_type, answer, score, confidence, probabilities_json, created_at_ms
             FROM decisions
             WHERE item_id = ?1
               AND (?2 IS NULL OR segment_id IS NULL OR segment_id = ?2)
             ORDER BY question_key ASC, created_at_ms DESC, id DESC",
        )?;
        let rows = stmt.query_map(params![item_id, segment_id], row_to_stored_decision)?;
        let mut decisions = Vec::new();
        for row in rows {
            decisions.push(row?);
        }
        Ok(decisions)
    }
}

fn read_file_bounded(path: &Path, max_bytes: u64) -> std::io::Result<Option<Vec<u8>>> {
    let file = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)?;
    if (buf.len() as u64) > max_bytes {
        return Ok(None);
    }
    Ok(Some(buf))
}

fn upsert_decision_on_conn(
    conn: &Connection,
    item_id: i64,
    segment_id: Option<i64>,
    result: &DecisionResult,
) -> Result<StoredDecision> {
    let now = now_epoch_ms();
    let probabilities_json =
        serde_json::to_string(&result.probabilities).unwrap_or_else(|_| "{}".to_string());

    let id: i64 = conn.query_row(
        "INSERT INTO decisions (
             item_id, segment_id, model_name, question_key, schema_version,
             decision_type, answer, score, confidence, probabilities_json, created_at_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(item_id, COALESCE(segment_id, -1), question_key, schema_version, model_name)
         DO UPDATE SET
             decision_type = excluded.decision_type,
             answer = excluded.answer,
             score = excluded.score,
             confidence = excluded.confidence,
             probabilities_json = excluded.probabilities_json,
             created_at_ms = excluded.created_at_ms
         RETURNING id",
        params![
            item_id,
            segment_id,
            result.model_id,
            result.question_key,
            result.schema_version,
            result.decision_type,
            result.outcome,
            result.score,
            result.confidence,
            probabilities_json,
            now
        ],
        |row| row.get(0),
    )?;

    Ok(StoredDecision {
        id,
        item_id,
        segment_id,
        model_id: result.model_id.clone(),
        question_key: result.question_key.clone(),
        schema_version: result.schema_version.clone(),
        decision_type: result.decision_type.clone(),
        outcome: result.outcome.clone(),
        score: result.score,
        confidence: result.confidence,
        probabilities: result.probabilities.clone(),
        created_at_ms: now,
    })
}

pub fn triage_texts(
    messages: &[TriageTextInput],
    questions: &[DecisionQuestion],
    interpreter: &dyn DecisionInterpreter,
    options: &TriageOptions,
) -> Result<TriageTextsReport> {
    if questions.is_empty() {
        return Err(CatalogError::Interpreter(
            InterpreterError::DecisionValidation {
                question_key: String::new(),
                message: "at least one DecisionQuestion is required for triage".to_string(),
            },
        ));
    }

    let mut ranked: Vec<(usize, TriageTextItem)> = Vec::new();
    for (idx, msg) in messages.iter().enumerate() {
        let input = DecisionInput::from_text(&msg.text);
        let results = interpreter.evaluate(&input, questions)?;
        validate_decision_results(questions, &results)?;

        let primary = select_primary_decision(&results, options.primary_question_key.as_deref())
            .ok_or_else(|| {
                CatalogError::Interpreter(InterpreterError::DecisionValidation {
                    question_key: options.primary_question_key.clone().unwrap_or_default(),
                    message: "primary question key not found in decision results".to_string(),
                })
            })?;

        if !triage_options_accept(primary, options) {
            continue;
        }
        let priority_score = compute_priority_score(primary, options.expected_outcome.as_deref());
        ranked.push((
            idx,
            TriageTextItem {
                id: msg.id.clone(),
                text: msg.text.clone(),
                decisions: results,
                priority_score,
            },
        ));
    }

    ranked.sort_by(|(idx_a, a), (idx_b, b)| {
        b.priority_score
            .total_cmp(&a.priority_score)
            .then_with(|| idx_a.cmp(idx_b))
    });
    if let Some(top_k) = options.top_k {
        ranked.truncate(top_k);
    }

    Ok(TriageTextsReport {
        evaluated: messages.len(),
        selected: ranked.into_iter().map(|(_, item)| item).collect(),
    })
}

fn select_primary_decision<'a>(
    results: &'a [DecisionResult],
    primary_key: Option<&str>,
) -> Option<&'a DecisionResult> {
    match primary_key {
        Some(key) => results.iter().find(|r| r.question_key == key),
        None => results.first(),
    }
}

fn triage_options_accept(primary: &DecisionResult, options: &TriageOptions) -> bool {
    if let Some(ref expected) = options.expected_outcome
        && &primary.outcome != expected
    {
        return false;
    }
    if let Some(min_conf) = options.min_confidence
        && primary.confidence < min_conf
    {
        return false;
    }
    if let Some(min_score) = options.min_score {
        match primary.score {
            Some(val) if val >= min_score => {}
            _ => return false,
        }
    }
    true
}

fn compute_priority_score(primary: &DecisionResult, expected_outcome: Option<&str>) -> f64 {
    if let Some(score) = primary.score {
        return score;
    }
    if primary.decision_type == "noul" {
        if expected_outcome == Some("no") {
            return primary
                .probabilities
                .get("no")
                .copied()
                .unwrap_or(primary.confidence);
        }
        return primary
            .probabilities
            .get("yes")
            .copied()
            .unwrap_or(primary.confidence);
    }
    if let Some(exp) = expected_outcome
        && let Some(p) = primary.probabilities.get(exp)
    {
        return *p;
    }
    primary.confidence
}

pub(super) fn row_to_stored_decision(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredDecision> {
    let probs_json: String = row.get(10)?;
    let probabilities: BTreeMap<String, f64> =
        serde_json::from_str(&probs_json).unwrap_or_default();
    Ok(StoredDecision {
        id: row.get(0)?,
        item_id: row.get(1)?,
        segment_id: row.get(2)?,
        model_id: row.get(3)?,
        question_key: row.get(4)?,
        schema_version: row.get(5)?,
        decision_type: row.get(6)?,
        outcome: row.get(7)?,
        score: row.get(8)?,
        confidence: row.get(9)?,
        probabilities,
        created_at_ms: row.get(11)?,
    })
}

fn infer_image_mime_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("heic") => "image/heic",
        Some("tiff" | "tif") => "image/tiff",
        Some("bmp") => "image/bmp",
        _ => "image/png",
    }
}
