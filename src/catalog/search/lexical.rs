//! Tiered FTS5 lexical search: strict AND first, then relaxed OR.

use crate::catalog::items::format_segment_locator;
use crate::catalog::snippet::format_compact_snippet;
use crate::catalog::{Catalog, CatalogError, Match, Result};

use crate::connector::ItemMediaKind;
use rusqlite::params_from_iter;
use std::collections::HashSet;

impl Catalog {
    pub(super) fn search_lexical_fts_tiered(
        &self,
        raw_text: &str,
        scope: super::SearchScope<'_>,
        limit: usize,
        max_snippet_chars: usize,
    ) -> Result<(Vec<Match>, Vec<Match>)> {
        let Some(and_expr) = build_fts_query(raw_text, false) else {
            return Ok((Vec::new(), Vec::new()));
        };
        let exact_matches =
            self.run_fts_query(&and_expr, raw_text, scope, limit, max_snippet_chars)?;
        let mut or_only = Vec::new();

        if exact_matches.len() < limit
            && let Some(or_expr) = build_fts_query(raw_text, true)
            && or_expr != and_expr
        {
            let mut seen: HashSet<(i64, Option<i64>)> = exact_matches
                .iter()
                .map(|m| (m.item_id, m.segment_id))
                .collect();
            let or_matches =
                self.run_fts_query(&or_expr, raw_text, scope, limit, max_snippet_chars)?;
            for m in or_matches {
                if seen.insert((m.item_id, m.segment_id)) {
                    or_only.push(m);
                    if exact_matches.len() + or_only.len() >= limit {
                        break;
                    }
                }
            }
        }

        Ok((exact_matches, or_only))
    }

    pub(super) fn search_lexical_fts(
        &self,
        raw_text: &str,
        scope: super::SearchScope<'_>,
        limit: usize,
        max_snippet_chars: usize,
        allow_or_fallback: bool,
    ) -> Result<Vec<Match>> {
        if allow_or_fallback {
            let (mut exact, or_only) =
                self.search_lexical_fts_tiered(raw_text, scope, limit, max_snippet_chars)?;
            exact.extend(or_only);
            return Ok(exact);
        }
        let Some(and_expr) = build_fts_query(raw_text, false) else {
            return Ok(Vec::new());
        };
        self.run_fts_query(&and_expr, raw_text, scope, limit, max_snippet_chars)
    }

    fn run_fts_query(
        &self,
        fts_expr: &str,
        raw_text: &str,
        scope: super::SearchScope<'_>,
        limit: usize,
        max_snippet_chars: usize,
    ) -> Result<Vec<Match>> {
        // Compute BM25 ranking and LIMIT *before* reading `interpretations.content`, instead of
        // calling FTS5 `snippet()` inside the pre-LIMIT projection (which forces SQLite to scan
        // and tokenize every OR-matched document before sorting).
        let mut bound = vec![fts_expr.to_owned().into()];
        let scope = scope.predicate(&mut bound);
        // At most two rows per note (text and Markdown). Keep the better lexical
        // signal before the candidate cutoff and RRF, without loading extra bodies.
        bound.push((limit as i64).saturating_mul(2).into());
        bound.push((limit as i64).into());
        let sql = format!(
            r#"
            WITH matched AS (
                SELECT
                    interpretations.id AS interp_id,
                    items.id AS item_id,
                    interpretations.segment_id,
                    segments.segment_index,
                    segments.start_ms,
                    segments.end_ms,
                    items.locator,
                    items.relative_path,
                    sources.name AS source_name,
                    items.media_kind,
                    interpretations.kind AS interp_kind,
                    bm25(interpretations_fts) AS rank
                FROM interpretations_fts
                JOIN interpretations ON interpretations.id = interpretations_fts.rowid
                JOIN items ON items.id = interpretations.item_id
                JOIN sources ON sources.id = items.source_id
                LEFT JOIN segments ON segments.id = interpretations.segment_id
                WHERE interpretations_fts MATCH ?1
                  AND {scope}
                ORDER BY rank ASC, items.id ASC, COALESCE(interpretations.segment_id, -1) ASC
                LIMIT ?
            ), ranked AS (
                SELECT *, row_number() OVER (
                    PARTITION BY item_id, CASE
                        WHEN segment_id IS NULL AND interp_kind IN ('text', 'markdown') THEN 0
                        ELSE interp_id
                    END
                    ORDER BY rank, interp_id
                ) AS position
                FROM matched
            )
            SELECT
                m.item_id,
                m.segment_id,
                m.segment_index,
                m.start_ms,
                m.end_ms,
                m.locator,
                m.relative_path,
                m.source_name,
                m.media_kind,
                m.interp_kind,
                m.rank,
                interpretations.content
            FROM ranked m
            JOIN interpretations ON interpretations.id = m.interp_id
            WHERE m.position = 1
            ORDER BY m.rank ASC, m.item_id ASC, COALESCE(m.segment_id, -1) ASC
            LIMIT ?
        "#
        );

        let query_terms = extract_query_terms(raw_text);
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params_from_iter(bound), |row| {
            let media_str: String = row.get(8)?;
            let media_kind = ItemMediaKind::parse(&media_str).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    8,
                    rusqlite::types::Type::Text,
                    Box::new(CatalogError::UnknownMediaKind(media_str)),
                )
            })?;
            let segment_id: Option<i64> = row.get(1)?;
            let segment_index = row.get::<_, Option<i64>>(2)?.map(|v| v as usize);
            let start_ms: Option<i64> = row.get(3)?;
            let end_ms: Option<i64> = row.get(4)?;
            let item_locator: String = row.get(5)?;
            let locator = match (start_ms, end_ms) {
                (Some(s), Some(e)) => format_segment_locator(&item_locator, s, e),
                _ => item_locator,
            };
            let raw_rank: f64 = row.get(10)?;
            let content: String = row.get(11)?;
            let relative_path: String = row.get(6)?;
            let raw_snippet = extract_query_snippet(&content, &query_terms, max_snippet_chars);
            let snippet = format_compact_snippet(&raw_snippet, &relative_path, max_snippet_chars);

            Ok(Match {
                peer: None,
                item_id: row.get(0)?,
                segment_id,
                segment_index,
                start_ms,
                end_ms,
                locator,
                relative_path,
                source_name: row.get(7)?,
                media_kind,
                interpretation_kind: row.get(9)?,
                score: (-raw_rank).max(1e-6),
                snippet,
            })
        })?;

        let mut matches = Vec::new();
        for row in rows {
            matches.push(row?);
        }
        Ok(matches)
    }
}

fn extract_query_terms(raw: &str) -> Vec<String> {
    let mut terms: Vec<String> = raw
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .map(|t| t.trim().to_lowercase())
        .filter(|t| !t.is_empty() && t.chars().any(char::is_alphanumeric))
        .collect();
    // Prefer longer/more specific terms first when centering the excerpt.
    terms.sort_by_key(|t| std::cmp::Reverse(t.chars().count()));
    terms.dedup();
    terms
}

/// Extracts a bounded excerpt centered around the first matched query term in `content`
/// without invoking SQLite FTS5 `snippet()`.
fn extract_query_snippet(content: &str, query_terms: &[String], max_chars: usize) -> String {
    if content.trim().is_empty() {
        return String::new();
    }
    let window_chars = max_chars.max(64);
    let lowered = content.to_lowercase();
    // Only use byte offsets from `lowered` directly on `content` when byte lengths match;
    // otherwise slice `lowered`? No, map via char indices cleanly when lengths differ!
    let match_char_idx = query_terms.iter().find_map(|term| {
        let pos = lowered.find(term.as_str())?;
        Some(lowered[..pos].chars().count())
    });

    let Some(hit_char) = match_char_idx else {
        // Fallback: opening window of `content`.
        return content.chars().take(window_chars + 32).collect();
    };

    let lead = window_chars / 3;
    let start_char = hit_char.saturating_sub(lead);
    let end_char = start_char + window_chars;

    let mut char_iter = content.char_indices();
    let start_byte = if start_char == 0 {
        0
    } else {
        char_iter.nth(start_char).map_or(content.len(), |(b, _)| b)
    };
    // Advance start_byte forward to a word boundary when slicing mid-document, without passing hit.
    let mut slice_start = start_byte;
    if slice_start > 0
        && let Some(rel_ws) = content[slice_start..].find(char::is_whitespace)
    {
        let candidate = slice_start + rel_ws;
        let hit_byte = content
            .char_indices()
            .nth(hit_char)
            .map_or(content.len(), |(b, _)| b);
        if candidate < hit_byte {
            slice_start = candidate;
        }
    }

    let slice_end = content
        .char_indices()
        .nth(end_char)
        .map_or(content.len(), |(b, _)| b);
    let excerpt = content[slice_start..slice_end.max(slice_start)].trim();
    let mut out = String::with_capacity(excerpt.len() + 6);
    if slice_start > 0 && !excerpt.is_empty() {
        out.push_str("...");
    }
    out.push_str(excerpt);
    if slice_end < content.len() && !excerpt.is_empty() {
        out.push_str("...");
    }
    out
}

fn build_fts_query(raw: &str, use_or: bool) -> Option<String> {
    let tokens: Vec<String> = raw
        .split_whitespace()
        .filter_map(|token| {
            let cleaned = token.replace('"', "");
            let trimmed = cleaned.trim();
            if trimmed.is_empty() || !trimmed.chars().any(char::is_alphanumeric) {
                None
            } else {
                Some(format!("\"{trimmed}\""))
            }
        })
        .collect();
    if tokens.is_empty() {
        None
    } else if use_or && tokens.len() > 1 {
        Some(tokens.join(" OR "))
    } else {
        Some(tokens.join(" "))
    }
}

#[cfg(test)]
mod snippet_tests {
    use super::*;

    #[test]
    fn centers_excerpt_around_matched_term_in_long_document() {
        let prefix = "filler ".repeat(120);
        let content = format!("{prefix}target marker-zq appears right here in the middle");
        let terms = extract_query_terms("marker-zq");
        let snippet = extract_query_snippet(&content, &terms, 120);
        assert!(snippet.contains("marker-zq"));
        assert!(snippet.starts_with("..."));
        assert!(!snippet.contains("filler filler filler filler filler filler filler"));
    }

    #[test]
    fn handles_unicode_and_missing_terms_safely() {
        let content = "Café résumé — naïve façade — İstanbul budget notes 2026";
        let terms = extract_query_terms("budget");
        let snippet = extract_query_snippet(content, &terms, 64);
        assert!(snippet.contains("budget"));

        let fallback = extract_query_snippet(content, &extract_query_terms("unmatched"), 64);
        assert!(fallback.starts_with("Café"));
        assert!(extract_query_snippet("   ", &terms, 64).is_empty());
    }
}
