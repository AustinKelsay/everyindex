//! Tiered FTS5 lexical search: strict AND first, then relaxed OR.

use crate::catalog::items::format_segment_locator;
use crate::catalog::snippet::format_compact_snippet;
use crate::catalog::{Catalog, CatalogError, Match, Result};

use crate::connector::ItemMediaKind;
use rusqlite::params;
use std::collections::HashSet;

impl Catalog {
    pub(super) fn search_lexical_fts_tiered(
        &self,
        raw_text: &str,
        source: Option<&str>,
        limit: usize,
        max_snippet_chars: usize,
    ) -> Result<(Vec<Match>, Vec<Match>)> {
        let Some(and_expr) = build_fts_query(raw_text, false) else {
            return Ok((Vec::new(), Vec::new()));
        };
        let exact_matches = self.run_fts_query(&and_expr, source, limit, max_snippet_chars)?;
        let mut or_only = Vec::new();

        if exact_matches.len() < limit
            && let Some(or_expr) = build_fts_query(raw_text, true)
            && or_expr != and_expr
        {
            let mut seen: HashSet<(i64, Option<i64>)> = exact_matches
                .iter()
                .map(|m| (m.item_id, m.segment_id))
                .collect();
            let or_matches = self.run_fts_query(&or_expr, source, limit, max_snippet_chars)?;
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
        source: Option<&str>,
        limit: usize,
        max_snippet_chars: usize,
        allow_or_fallback: bool,
    ) -> Result<Vec<Match>> {
        if allow_or_fallback {
            let (mut exact, or_only) =
                self.search_lexical_fts_tiered(raw_text, source, limit, max_snippet_chars)?;
            exact.extend(or_only);
            return Ok(exact);
        }
        let Some(and_expr) = build_fts_query(raw_text, false) else {
            return Ok(Vec::new());
        };
        self.run_fts_query(&and_expr, source, limit, max_snippet_chars)
    }

    fn run_fts_query(
        &self,
        fts_expr: &str,
        source: Option<&str>,
        limit: usize,
        max_snippet_chars: usize,
    ) -> Result<Vec<Match>> {
        // Captions are never ranked lexically: matching a query's words against machine-written
        // descriptions put captioned videos above the photo being looked for (ADR 0016). Their
        // words are found by meaning instead (`search_semantic_knn`, with a cosine floor).
        let sql = r#"
            SELECT
                items.id,
                interpretations.segment_id,
                segments.segment_index,
                segments.start_ms,
                segments.end_ms,
                items.locator,
                items.relative_path,
                sources.name,
                items.media_kind,
                interpretations.kind,
                bm25(interpretations_fts) AS rank,
                snippet(interpretations_fts, 0, '', '', '...', 24) AS raw_snippet
            FROM interpretations_fts
            JOIN interpretations ON interpretations.id = interpretations_fts.rowid
            JOIN items ON items.id = interpretations.item_id
            JOIN sources ON sources.id = items.source_id
            LEFT JOIN segments ON segments.id = interpretations.segment_id
            WHERE interpretations_fts MATCH ?1
              AND interpretations.kind <> 'caption'
              AND items.status = 'active'
              AND (?2 IS NULL OR sources.name = ?2)
            ORDER BY rank ASC, items.id ASC, COALESCE(interpretations.segment_id, -1) ASC
            LIMIT ?3
        "#;

        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params![fts_expr, source, limit as i64], |row| {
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
            let raw_snippet: String = row.get(11)?;
            let relative_path: String = row.get(6)?;
            let snippet = format_compact_snippet(&raw_snippet, &relative_path, max_snippet_chars);

            Ok(Match {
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
