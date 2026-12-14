//! Resolve request phrasing and metadata constraints once per text search.
use super::{Catalog, SearchQuery, strip_request_phrasing, time_place};
use crate::catalog::now_epoch_ms;

pub(crate) struct QueryPlan {
    pub query: SearchQuery,
    pub metadata_only: bool,
    pub retrieval_text: String,
    pub fallback_text: Option<String>,
    pub rerank_text: String,
    pub soft_time_boost: Option<time_place::TimeRange>,
}

impl Catalog {
    pub(crate) fn plan_search(&self, query: &SearchQuery) -> QueryPlan {
        if query.image_path.is_none()
            && let Some(text) = query
                .text
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            return self.plan_text(query, text);
        }
        QueryPlan {
            query: query.clone(),
            metadata_only: true,
            retrieval_text: String::new(),
            fallback_text: None,
            rerank_text: String::new(),
            soft_time_boost: None,
        }
    }

    fn plan_text(&self, query: &SearchQuery, raw_text: &str) -> QueryPlan {
        let stripped = strip_request_phrasing(raw_text);
        let raw_text = if stripped.is_empty() {
            raw_text
        } else {
            stripped
        };

        // 2b. Natural-language time & Catalog-grounded place extraction when the caller did not
        // already supply explicit `--after`/`--before`/`--place` filters.
        let now_secs = now_epoch_ms() / 1000;
        let has_explicit_time = query.media_filter.created_after_ns.is_some()
            || query.media_filter.created_before_ns.is_some();
        let has_explicit_place = query
            .media_filter
            .place
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty());
        let nl = if !has_explicit_time || !has_explicit_place {
            time_place::extract_nl_time_place(raw_text, now_secs, |cand| {
                !has_explicit_place
                    && self
                        .has_matching_place(cand, query.source.as_deref())
                        .unwrap_or(false)
            })
        } else {
            time_place::NlConstraints::default()
        };
        let mut effective_query = query.clone();
        let mut nl_applied_time = false;
        let mut nl_applied_place = false;
        let mut soft_time_boost = None;
        if !has_explicit_time && !nl.time_range.is_empty() {
            nl_applied_time = true;
            if nl.pure_metadata_query {
                effective_query.media_filter.created_after_ns = nl.time_range.after_ns;
                effective_query.media_filter.created_before_ns = nl.time_range.before_ns;
            } else {
                // Topical queries ("tax return from 2024", "beach photo from March 2025"):
                // never hard-exclude documents whose content mentions the date; instead promote
                // candidates with a matching stored `captured_at_ns`.
                soft_time_boost = Some(nl.time_range);
            }
        }
        if !has_explicit_place && let Some(ref place) = nl.place {
            effective_query.media_filter.place = Some(place.clone());
            nl_applied_place = true;
        }
        let metadata_only = (nl_applied_time || nl_applied_place) && nl.pure_metadata_query;
        if metadata_only && effective_query.media_filter.kinds.is_empty() {
            effective_query.media_filter.kinds = nl.inferred_kinds;
        }

        // Keep date tokens available for document search. A grounded place is
        // already a hard filter. Both attempts rerank against the original intent.
        let residual = nl.residual_query;
        let retrieval_text = if nl_applied_place && !residual.trim().is_empty() {
            residual.clone()
        } else {
            raw_text.to_owned()
        };
        let fallback_text =
            (nl_applied_time && !residual.trim().is_empty() && residual != retrieval_text)
                .then_some(residual);
        QueryPlan {
            query: effective_query,
            metadata_only,
            retrieval_text,
            fallback_text,
            rerank_text: raw_text.to_owned(),
            soft_time_boost,
        }
    }
}
