//! Decision-driven search: Decision-only queries and Decision filters that narrow any
//! query, evaluated in SQL over `(item_id, segment_id)` scopes.

use crate::catalog::items::format_segment_locator;
use crate::catalog::snippet::truncate_chars;
use crate::catalog::{Catalog, CatalogError, DecisionFilter, Match, Result};

use crate::connector::ItemMediaKind;
use rusqlite::params_from_iter;
use rusqlite::types::Value;
use std::collections::HashMap;

impl Catalog {
    pub(super) fn apply_decision_filters_to_matches(
        &self,
        matches: Vec<Match>,
        filters: &[DecisionFilter],
        limit: usize,
    ) -> Result<Vec<Match>> {
        if filters.is_empty() {
            return Ok(matches.into_iter().take(limit).collect());
        }
        if matches.is_empty() || filters.iter().any(filter_has_nan_threshold) {
            return Ok(Vec::new());
        }

        let mut unique_scopes: Vec<(i64, Option<i64>)> =
            matches.iter().map(|m| (m.item_id, m.segment_id)).collect();
        unique_scopes.sort_unstable();
        unique_scopes.dedup();

        // Push latest-Decision resolution and all filter predicates into set-based SQL.
        let passing_scopes = self.evaluate_decision_filters_sql(&unique_scopes, filters)?;

        let mut filtered = Vec::new();
        for m in matches {
            if passing_scopes.contains_key(&(m.item_id, m.segment_id)) {
                filtered.push(m);
                if filtered.len() >= limit {
                    break;
                }
            }
        }
        Ok(filtered)
    }

    /// Evaluates `filters` against `candidate_scopes` `(item_id, segment_id)` entirely in SQL
    /// using segment-first resolution with item-level fallback, returning only surviving scopes
    /// mapped to each filter's matched `(answer, confidence)`.
    fn evaluate_decision_filters_sql(
        &self,
        candidate_scopes: &[(i64, Option<i64>)],
        filters: &[DecisionFilter],
    ) -> Result<MatchedDecisionMap> {
        if candidate_scopes.is_empty() || filters.is_empty() {
            return Ok(HashMap::new());
        }

        // 15 filters = 30 LEFT JOINs per query, safely below SQLite's 64-table limit.
        const MAX_FILTERS_PER_SQL: usize = 15;
        // 200 candidate scopes = 400 bind params, leaving ample headroom for filter params.
        const MAX_SCOPES_PER_SQL: usize = 200;

        let mut surviving: MatchedDecisionMap = candidate_scopes
            .iter()
            .copied()
            .map(|k| (k, Vec::with_capacity(filters.len())))
            .collect();

        for filter_chunk in filters.chunks(MAX_FILTERS_PER_SQL) {
            if surviving.is_empty() {
                break;
            }
            let current_scopes: Vec<(i64, Option<i64>)> = surviving.keys().copied().collect();
            let mut next_surviving: MatchedDecisionMap = HashMap::new();

            for scope_chunk in current_scopes.chunks(MAX_SCOPES_PER_SQL) {
                let mut bound: Vec<Value> = Vec::new();
                let mut value_rows = Vec::with_capacity(scope_chunk.len());
                for &(item_id, seg_id) in scope_chunk {
                    let p_item = push_sql_val(&mut bound, Value::Integer(item_id));
                    let p_seg = push_sql_val(
                        &mut bound,
                        seg_id.map(Value::Integer).unwrap_or(Value::Null),
                    );
                    value_rows.push(format!("({p_item}, {p_seg})"));
                }

                let mut ctes = vec![format!(
                    "cand(item_id, segment_id) AS (VALUES {})",
                    value_rows.join(", ")
                )];
                let parts =
                    build_decision_filter_sql_clauses(filter_chunk, "cand", "cand", &mut bound);
                ctes.extend(parts.ctes);

                let sql = format!(
                    "WITH {ctes}
                     SELECT
                         cand.item_id,
                         cand.segment_id,
                         {filter_cols}
                     FROM cand
                     {joins}
                     WHERE {wheres}",
                    ctes = ctes.join(",\n"),
                    filter_cols = parts.select_cols.join(", "),
                    joins = parts.joins.join("\n"),
                    wheres = parts.where_clauses.join("\n                       AND "),
                );

                let mut stmt = self.conn.prepare(&sql)?;
                let rows = stmt.query_map(params_from_iter(bound.iter()), |row| {
                    let item_id: i64 = row.get(0)?;
                    let segment_id: Option<i64> = row.get(1)?;
                    let mut matched = Vec::with_capacity(filter_chunk.len());
                    for i in 0..filter_chunk.len() {
                        let answer: String = row.get(2 + i * 2)?;
                        let conf: f64 = row.get(2 + i * 2 + 1)?;
                        matched.push((answer, conf));
                    }
                    Ok(((item_id, segment_id), matched))
                })?;
                for row in rows {
                    let (key, mut chunk_matched) = row?;
                    if let Some(mut acc) = surviving.remove(&key) {
                        acc.append(&mut chunk_matched);
                        next_surviving.insert(key, acc);
                    }
                }
            }
            surviving = next_surviving;
        }

        Ok(surviving)
    }

    pub(super) fn search_by_decisions(
        &self,
        filters: &[DecisionFilter],
        source: Option<&str>,
        limit: usize,
        max_snippet_chars: usize,
    ) -> Result<Vec<Match>> {
        if filters.is_empty() || filters.iter().any(filter_has_nan_threshold) {
            return Ok(Vec::new());
        }

        // Push up to 15 Decision filters (30 LEFT JOINs) into one SQL query with ORDER BY + LIMIT;
        // any overflow filters beyond 15 are evaluated via set-based SQL in `evaluate_decision_filters_sql`.
        const MAX_SQL_CTE_FILTERS: usize = 15;
        let sql_filters = &filters[..filters.len().min(MAX_SQL_CTE_FILTERS)];
        let overflow_filters = &filters[sql_filters.len()..];

        let mut bound: Vec<Value> = Vec::new();
        let p_anchor_q = push_sql_val(&mut bound, Value::Text(sql_filters[0].question_key.clone()));
        let p_source = push_sql_opt_text(&mut bound, source);

        // Construct the anchor candidate domain independently of model_id / schema_version so
        // Segment scopes inherit matching item-level Decisions identically for filter 0 and 1..N.
        let mut ctes = vec![format!(
            "anchor_candidates AS (
                SELECT DISTINCT d.item_id, d.segment_id
                FROM decisions d
                JOIN items ON items.id = d.item_id
                JOIN sources ON sources.id = items.source_id
                WHERE d.question_key = {p_anchor_q}
                  AND items.status = 'active'
                  AND ({p_source} IS NULL OR sources.name = {p_source})
            )"
        )];
        let parts =
            build_decision_filter_sql_clauses(sql_filters, "ac", "anchor_candidates", &mut bound);
        ctes.extend(parts.ctes);

        let avg_conf_expr = format!(
            "(({}) / {:.1})",
            parts.conf_terms.join(" + "),
            sql_filters.len() as f64
        );
        let limit_clause = if overflow_filters.is_empty() {
            let p_limit = push_sql_val(&mut bound, Value::Integer(limit as i64));
            format!("LIMIT {p_limit}")
        } else {
            String::new()
        };

        let sql = format!(
            "WITH {ctes}
             SELECT
                 ac.item_id,
                 ac.segment_id,
                 segments.segment_index,
                 segments.start_ms,
                 segments.end_ms,
                 items.locator,
                 items.relative_path,
                 sources.name,
                 items.media_kind,
                 {avg_conf_expr} AS avg_conf,
                 {filter_cols}
             FROM anchor_candidates ac
             JOIN items ON items.id = ac.item_id
             JOIN sources ON sources.id = items.source_id
             LEFT JOIN segments ON segments.id = ac.segment_id
             {joins}
             WHERE {wheres}
             ORDER BY avg_conf DESC, ac.item_id ASC, COALESCE(ac.segment_id, -1) ASC
             {limit_clause}",
            ctes = ctes.join(",\n"),
            filter_cols = parts.select_cols.join(", "),
            joins = parts.joins.join("\n"),
            wheres = parts.where_clauses.join("\n               AND "),
        );

        struct SqlDecisionRow {
            item_id: i64,
            segment_id: Option<i64>,
            segment_index: Option<usize>,
            start_ms: Option<i64>,
            end_ms: Option<i64>,
            item_locator: String,
            relative_path: String,
            source_name: String,
            media_kind: ItemMediaKind,
            avg_conf: f64,
            matched_outcomes: Vec<(String, f64)>,
        }

        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows: Vec<SqlDecisionRow> = stmt
            .query_map(params_from_iter(bound.iter()), |row| {
                let media_str: String = row.get(8)?;
                let media_kind = ItemMediaKind::parse(&media_str).ok_or_else(|| {
                    rusqlite::Error::FromSqlConversionFailure(
                        8,
                        rusqlite::types::Type::Text,
                        Box::new(CatalogError::UnknownMediaKind(media_str)),
                    )
                })?;
                let mut matched_outcomes = Vec::with_capacity(sql_filters.len());
                for i in 0..sql_filters.len() {
                    let answer: String = row.get(10 + i * 2)?;
                    let conf: f64 = row.get(10 + i * 2 + 1)?;
                    matched_outcomes.push((answer, conf));
                }
                Ok(SqlDecisionRow {
                    item_id: row.get(0)?,
                    segment_id: row.get(1)?,
                    segment_index: row.get::<_, Option<i64>>(2)?.map(|v| v as usize),
                    start_ms: row.get(3)?,
                    end_ms: row.get(4)?,
                    item_locator: row.get(5)?,
                    relative_path: row.get(6)?,
                    source_name: row.get(7)?,
                    media_kind,
                    avg_conf: row.get(9)?,
                    matched_outcomes,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);

        let overflow_map = if !overflow_filters.is_empty() && !rows.is_empty() {
            let scopes: Vec<(i64, Option<i64>)> =
                rows.iter().map(|r| (r.item_id, r.segment_id)).collect();
            Some(self.evaluate_decision_filters_sql(&scopes, overflow_filters)?)
        } else {
            None
        };

        let mut matches = Vec::with_capacity(rows.len().min(limit));
        for row in rows {
            let mut summary_parts: Vec<String> = Vec::with_capacity(filters.len());
            for (filter, (answer, conf)) in sql_filters.iter().zip(row.matched_outcomes.iter()) {
                summary_parts.push(format!("{}={} ({:.2})", filter.question_key, answer, conf));
            }

            let mut total_conf = row.avg_conf * (sql_filters.len() as f64);
            if let Some(ref map) = overflow_map {
                let Some(extra_matched) = map.get(&(row.item_id, row.segment_id)) else {
                    continue;
                };
                for (filter, (answer, conf)) in overflow_filters.iter().zip(extra_matched.iter()) {
                    total_conf += conf;
                    summary_parts.push(format!("{}={} ({:.2})", filter.question_key, answer, conf));
                }
            }

            let avg_conf = if overflow_filters.is_empty() {
                row.avg_conf
            } else {
                total_conf / (filters.len() as f64)
            };
            let raw_snippet = format!("{} — {}", summary_parts.join(", "), row.relative_path);
            let snippet = truncate_chars(&raw_snippet, max_snippet_chars);
            let locator = match (row.start_ms, row.end_ms) {
                (Some(s), Some(e)) => format_segment_locator(&row.item_locator, s, e),
                _ => row.item_locator,
            };

            matches.push(Match {
                peer: None,
                item_id: row.item_id,
                segment_id: row.segment_id,
                segment_index: row.segment_index,
                start_ms: row.start_ms,
                end_ms: row.end_ms,
                locator,
                relative_path: row.relative_path,
                source_name: row.source_name,
                media_kind: row.media_kind,
                interpretation_kind: "decision".to_string(),
                score: avg_conf,
                snippet,
            });
        }

        if !overflow_filters.is_empty() {
            matches.sort_by(|a, b| {
                b.score
                    .total_cmp(&a.score)
                    .then_with(|| a.item_id.cmp(&b.item_id))
                    .then_with(|| a.segment_id.cmp(&b.segment_id))
            });
            matches.truncate(limit);
        }
        Ok(matches)
    }
}

type DecisionScopeKey = (i64, Option<i64>);
type MatchedDecisionMap = HashMap<DecisionScopeKey, Vec<(String, f64)>>;

struct DecisionFilterSqlClauses {
    ctes: Vec<String>,
    joins: Vec<String>,
    where_clauses: Vec<String>,
    select_cols: Vec<String>,
    conf_terms: Vec<String>,
}

fn push_sql_val(bound: &mut Vec<Value>, val: Value) -> String {
    bound.push(val);
    format!("?{}", bound.len())
}

fn push_sql_opt_text(bound: &mut Vec<Value>, val: Option<&str>) -> String {
    push_sql_val(
        bound,
        val.map(|s| Value::Text(s.to_string()))
            .unwrap_or(Value::Null),
    )
}

fn push_sql_opt_real(bound: &mut Vec<Value>, val: Option<f64>) -> String {
    push_sql_val(bound, val.map(Value::Real).unwrap_or(Value::Null))
}

fn build_decision_filter_sql_clauses(
    filters: &[DecisionFilter],
    scope_alias: &str,
    scope_cte: &str,
    bound: &mut Vec<Value>,
) -> DecisionFilterSqlClauses {
    let mut ctes = Vec::with_capacity(filters.len());
    let mut joins = Vec::with_capacity(filters.len() * 2);
    let mut where_clauses = Vec::with_capacity(filters.len() * 4);
    let mut select_cols = Vec::with_capacity(filters.len() * 2);
    let mut conf_terms = Vec::with_capacity(filters.len());

    for (i, filter) in filters.iter().enumerate() {
        let p_q = push_sql_val(bound, Value::Text(filter.question_key.clone()));
        let p_sv = push_sql_opt_text(bound, filter.schema_version.as_deref());
        let p_m = push_sql_opt_text(bound, filter.model_id.as_deref());
        ctes.push(format!(
            "f{i}_ranked AS (
                SELECT
                    d.id,
                    d.item_id,
                    d.segment_id,
                    d.answer,
                    d.score,
                    d.confidence,
                    ROW_NUMBER() OVER (
                        PARTITION BY d.item_id, COALESCE(d.segment_id, -1)
                        ORDER BY d.created_at_ms DESC, d.id DESC
                    ) AS rn
                FROM decisions d
                WHERE d.item_id IN (SELECT DISTINCT item_id FROM {scope_cte})
                  AND d.question_key = {p_q}
                  AND ({p_sv} IS NULL OR d.schema_version = {p_sv})
                  AND ({p_m} IS NULL OR d.model_name = {p_m})
            )"
        ));

        joins.push(format!(
            "LEFT JOIN f{i}_ranked f{i}_seg
                ON f{i}_seg.rn = 1
               AND {scope_alias}.segment_id IS NOT NULL
               AND f{i}_seg.item_id = {scope_alias}.item_id
               AND f{i}_seg.segment_id = {scope_alias}.segment_id"
        ));
        joins.push(format!(
            "LEFT JOIN f{i}_ranked f{i}_item
                ON f{i}_item.rn = 1
               AND f{i}_item.item_id = {scope_alias}.item_id
               AND f{i}_item.segment_id IS NULL"
        ));

        let ans_expr = format!(
            "CASE WHEN f{i}_seg.id IS NOT NULL THEN f{i}_seg.answer ELSE f{i}_item.answer END"
        );
        let conf_expr = format!(
            "CASE WHEN f{i}_seg.id IS NOT NULL THEN f{i}_seg.confidence ELSE f{i}_item.confidence END"
        );
        let score_expr = format!(
            "CASE WHEN f{i}_seg.id IS NOT NULL THEN f{i}_seg.score ELSE f{i}_item.score END"
        );

        conf_terms.push(conf_expr.clone());
        select_cols.push(ans_expr.clone());
        select_cols.push(conf_expr.clone());

        let p_exp = push_sql_opt_text(bound, filter.expected_outcome.as_deref());
        let p_conf = push_sql_opt_real(bound, filter.min_confidence);
        let p_score = push_sql_opt_real(bound, filter.min_score);
        where_clauses.push(format!("COALESCE(f{i}_seg.id, f{i}_item.id) IS NOT NULL"));
        where_clauses.push(format!("({p_exp} IS NULL OR ({ans_expr}) = {p_exp})"));
        where_clauses.push(format!("({p_conf} IS NULL OR ({conf_expr}) >= {p_conf})"));
        where_clauses.push(format!(
            "({p_score} IS NULL OR (({score_expr}) IS NOT NULL AND ({score_expr}) >= {p_score}))"
        ));
    }

    DecisionFilterSqlClauses {
        ctes,
        joins,
        where_clauses,
        select_cols,
        conf_terms,
    }
}

fn filter_has_nan_threshold(filter: &DecisionFilter) -> bool {
    filter.min_confidence.is_some_and(f64::is_nan) || filter.min_score.is_some_and(f64::is_nan)
}
