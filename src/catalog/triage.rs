//! Triage: Decision model evaluation and Decision persistence.
//!
//! Builds [`DecisionInput`]s for Items/Segments (text excerpts and a bounded
//! keyframe/image), runs a [`DecisionInterpreter`] (Clef/Jev-style, ADR 0003) over
//! typed questions, persists the resulting Decisions, and ranks candidates for
//! triage (`triage_matches` over Catalog Matches, `triage_texts` over ad-hoc texts)
//! by a primary question's expected outcome, confidence, and score.

use super::items::parse_segment_locator;
use super::{
    Catalog, CatalogError, DEFAULT_PEEK_KEYFRAME_MAX_DIM, Match, Result, Segment, StoredDecision,
    TriageMatchItem, TriageMatchesReport, TriageOptions, TriageTextInput, TriageTextItem,
    TriageTextsReport, now_epoch_ms,
};

use crate::connector::ItemMediaKind;
use crate::interpreter::{
    DEFAULT_DECISION_IMAGE_MAX_DIM, DecisionImage, DecisionInput, DecisionInterpreter,
    DecisionQuestion, DecisionResult, InterpreterError, extract_keyframe_jpeg,
    render_bounded_image_jpeg, validate_decision_results,
};
use rusqlite::{OptionalExtension, params};
use std::collections::BTreeMap;
use std::path::Path;

impl Catalog {
    pub fn store_decision(
        &self,
        item_id: i64,
        segment_id: Option<i64>,
        result: &DecisionResult,
    ) -> Result<StoredDecision> {
        let now = now_epoch_ms();
        let probabilities_json =
            serde_json::to_string(&result.probabilities).unwrap_or_else(|_| "{}".to_string());

        let existing_id: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM decisions
                 WHERE item_id = ?1
                   AND segment_id IS ?2
                   AND question_key = ?3
                   AND schema_version = ?4
                   AND model_name = ?5",
                params![
                    item_id,
                    segment_id,
                    result.question_key,
                    result.schema_version,
                    result.model_id
                ],
                |row| row.get(0),
            )
            .optional()?;

        let id = if let Some(existing_id) = existing_id {
            self.conn.execute(
                "UPDATE decisions
                 SET decision_type = ?1,
                     answer = ?2,
                     score = ?3,
                     confidence = ?4,
                     probabilities_json = ?5,
                     created_at_ms = ?6
                 WHERE id = ?7",
                params![
                    result.decision_type,
                    result.outcome,
                    result.score,
                    result.confidence,
                    probabilities_json,
                    now,
                    existing_id
                ],
            )?;
            existing_id
        } else {
            self.conn.execute(
                "INSERT INTO decisions (
                     item_id, segment_id, model_name, question_key, schema_version,
                     decision_type, answer, score, confidence, probabilities_json, created_at_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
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
            )?;
            self.conn.last_insert_rowid()
        };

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
        let mut stored = Vec::with_capacity(raw_results.len());
        for res in &raw_results {
            stored.push(self.store_decision(item_id, seg_id, res)?);
        }
        Ok(stored)
    }

    pub fn list_decisions(
        &self,
        locator: &str,
        segment_id: Option<i64>,
    ) -> Result<Vec<StoredDecision>> {
        let (base_locator, parsed_range) = parse_segment_locator(locator);
        let item_id = self
            .resolve_item_id(base_locator)?
            .ok_or_else(|| CatalogError::ItemNotFound(locator.to_string()))?;

        let resolved_seg_id = if let Some(seg_id) = segment_id {
            Some(
                self.load_segment_by_id(item_id, seg_id)?
                    .ok_or_else(|| CatalogError::SegmentNotFound(format!("segment_id={seg_id}")))?
                    .id,
            )
        } else if let Some((start_ms, end_ms)) = parsed_range {
            Some(
                self.load_segment_by_range(item_id, start_ms, end_ms)?
                    .ok_or_else(|| CatalogError::SegmentNotFound(format!("{start_ms}-{end_ms}")))?
                    .id,
            )
        } else {
            None
        };

        self.load_stored_decisions(item_id, resolved_seg_id)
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
        for (idx, m) in matches.iter().enumerate() {
            let (item_id, resolved_seg, input) =
                self.build_decision_input_for_locator(&m.locator, m.segment_id)?;
            let results = interpreter.evaluate(&input, questions)?;
            validate_decision_results(questions, &results)?;

            let seg_id = resolved_seg.map(|s| s.id).or(m.segment_id);
            if options.persist {
                for res in &results {
                    self.store_decision(item_id, seg_id, res)?;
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
        let (base_locator, parsed_range) = parse_segment_locator(locator);
        let mut item_row = self.load_item_for_peek(base_locator)?;
        if item_row.is_none()
            && let Ok(canonical) = std::fs::canonicalize(base_locator)
        {
            let canonical_str = canonical.to_string_lossy().into_owned();
            if canonical_str != base_locator {
                item_row = self.load_item_for_peek(&canonical_str)?;
            }
        }
        let item = item_row.ok_or_else(|| CatalogError::ItemNotFound(locator.to_string()))?;

        let resolved_segment = if let Some(seg_id) = segment_id {
            Some(
                self.load_segment_by_id(item.item_id, seg_id)?
                    .ok_or_else(|| {
                        CatalogError::SegmentNotFound(format!(
                            "segment_id={seg_id} for item '{}'",
                            item.locator
                        ))
                    })?,
            )
        } else if let Some((start_ms, end_ms)) = parsed_range {
            Some(
                self.load_segment_by_range(item.item_id, start_ms, end_ms)?
                    .ok_or_else(|| {
                        CatalogError::SegmentNotFound(format!(
                            "{start_ms}-{end_ms} for item '{}'",
                            item.locator
                        ))
                    })?,
            )
        } else {
            None
        };

        let seg_filter = resolved_segment.as_ref().map(|s| s.id);
        let mut stmt = self.conn.prepare(
            "SELECT content
             FROM interpretations
             WHERE item_id = ?1
               AND (?2 IS NULL OR segment_id IS NULL OR segment_id = ?2)
             ORDER BY id ASC",
        )?;
        let texts: Vec<String> = stmt
            .query_map(params![item.item_id, seg_filter], |row| {
                row.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);

        let mut input = DecisionInput::default();
        let header = format!("File: {} ({})", item.relative_path, item.media_kind);
        let joined_text = texts
            .into_iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");

        if joined_text.is_empty() {
            input = input.with_text(header);
        } else {
            input = input.with_text(format!("{header}\n\n{joined_text}"));
        }

        match item.media_kind {
            ItemMediaKind::Image => {
                if let Some(source) = self.load_source_for_item(item.item_id)?
                    && let Ok(connector) = self.connector_for_source(&source)
                    && let Ok(materialized) = connector.materialize(&item.locator)
                {
                    if let Ok(bounded) = render_bounded_image_jpeg(
                        materialized.path(),
                        DEFAULT_DECISION_IMAGE_MAX_DIM,
                    ) {
                        drop(materialized);
                        input = input.with_image(DecisionImage::from_bytes(
                            bounded.bytes,
                            bounded.mime_type,
                        ));
                    } else {
                        let mime = infer_image_mime_type(materialized.path());
                        if matches!(
                            mime,
                            "image/png" | "image/jpeg" | "image/webp" | "image/gif"
                        ) && let Ok(bytes) = std::fs::read(materialized.path())
                        {
                            drop(materialized);
                            input = input.with_image(DecisionImage::from_bytes(bytes, mime));
                        }
                    }
                }
            }
            ItemMediaKind::Video => {
                if let Some(source) = self.load_source_for_item(item.item_id)?
                    && let Ok(connector) = self.connector_for_source(&source)
                    && let Ok(materialized) = connector.materialize(&item.locator)
                {
                    let timestamp_ms = resolved_segment
                        .as_ref()
                        .map(|seg| seg.start_ms + (seg.end_ms - seg.start_ms) / 2)
                        .unwrap_or(0);
                    if let Ok(kf) = extract_keyframe_jpeg(
                        materialized.path(),
                        timestamp_ms,
                        DEFAULT_PEEK_KEYFRAME_MAX_DIM,
                    ) {
                        input = input.with_image(DecisionImage::from_bytes(kf.bytes, kf.mime_type));
                    }
                    drop(materialized);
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
