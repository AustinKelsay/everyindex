//! Resolve request phrasing and metadata constraints once per text search.
use super::{Catalog, SearchQuery, app, strip_request_phrasing, time_place};
use crate::catalog::now_epoch_ms;

pub(crate) struct QueryPlan {
    pub query: SearchQuery,
    pub metadata_only: bool,
    pub retrieval_text: String,
    pub fallback_text: Option<String>,
    pub rerank_text: String,
    pub soft_time_boost: Option<time_place::TimeRange>,
}

impl QueryPlan {
    /// Share the app scope and remaining words. A pure date listing can
    /// also share the caller's UTC window across a midnight boundary. If
    /// grounding affected classification, let each Catalog decide afresh.
    pub(crate) fn peer_query(&self, original: &SearchQuery) -> SearchQuery {
        let mut query = self.query.clone();
        if self.chronological() && query.media_filter.place == original.media_filter.place {
            query.text = None;
        } else {
            query.media_filter = original.media_filter.clone();
            if query.source.is_none() && query.source_kinds.is_empty() {
                query.text = original.text.clone();
            }
        }
        query
    }

    /// Only Item listings use capture time. Image and Decision searches
    /// also have no text, but carry their own ranking.
    pub(crate) fn chronological(&self) -> bool {
        self.metadata_only
            && self.query.image_path.is_none()
            && self.query.decision_filters.is_empty()
            && (self.query.has_people()
                || self.query.source.is_some()
                || !self.query.source_kinds.is_empty()
                || !self.query.media_filter.is_empty())
    }
}

impl Catalog {
    pub(crate) fn plan_search(&self, query: &SearchQuery) -> QueryPlan {
        self.plan_search_at(query, now_epoch_ms() / 1000)
    }

    fn plan_search_at(&self, query: &SearchQuery, now_secs: i64) -> QueryPlan {
        let mut scoped = query.clone();
        let original = query.text.as_deref().unwrap_or_default().trim();
        if query.image_path.is_none() && !original.is_empty() {
            let stripped = strip_request_phrasing(original);
            let text = if stripped.is_empty() {
                original
            } else {
                stripped
            };
            let residual = if let Some((kind, residual)) = app::extract(text, now_secs, &mut scoped)
            {
                if query.source.is_none() && query.source_kinds.is_empty() {
                    scoped.source_kinds.push(kind);
                }
                residual
            } else {
                text
            };
            scoped.text = (!residual.is_empty()).then(|| residual.to_owned());
        }
        self.plan_constraints(scoped, original.to_owned(), now_secs)
    }

    /// Scoped requests already carry the caller's residual topic. Parsing
    /// "latest notes" again in "emails about latest notes" would list all Mail.
    pub(crate) fn plan_peer_search(&self, query: &SearchQuery) -> QueryPlan {
        if query.source.is_none() && query.source_kinds.is_empty() {
            return self.plan_search(query);
        }
        self.plan_constraints(
            query.clone(),
            query.text.clone().unwrap_or_default(),
            now_epoch_ms() / 1000,
        )
    }

    fn plan_constraints(
        &self,
        mut query: SearchQuery,
        rerank_text: String,
        now_secs: i64,
    ) -> QueryPlan {
        let raw_text = query.text.as_deref().unwrap_or_default().trim();
        if query.image_path.is_some() || raw_text.is_empty() {
            return QueryPlan {
                query,
                metadata_only: true,
                retrieval_text: String::new(),
                fallback_text: None,
                rerank_text,
                soft_time_boost: None,
            };
        }

        // Ground places only among Items eligible for this search.
        let has_explicit_time = query.media_filter.created_after_ns.is_some()
            || query.media_filter.created_before_ns.is_some();
        let has_explicit_place = query
            .media_filter
            .place
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty());
        let nl = time_place::extract_nl_time_place(raw_text, now_secs, |cand| {
            !has_explicit_place
                && self
                    .has_matching_place(cand, query.scope())
                    .unwrap_or(false)
        });
        let nl_applied_time = !has_explicit_time && !nl.time_range.is_empty();
        if nl_applied_time && nl.pure_metadata_query {
            query.media_filter.created_after_ns = nl.time_range.after_ns;
            query.media_filter.created_before_ns = nl.time_range.before_ns;
        }
        // A topical date promotes matching capture dates without excluding
        // documents that merely mention the period.
        let soft_time_boost = (nl_applied_time && !nl.pure_metadata_query).then_some(nl.time_range);
        let nl_applied_place = nl.place.is_some();
        if nl_applied_place {
            query.media_filter.place = nl.place;
        }
        // Explicit bounds override a spoken date without turning it into a topic.
        let metadata_only = nl.pure_metadata_query;
        if metadata_only && query.media_filter.kinds.is_empty() {
            query.media_filter.kinds = nl.inferred_kinds;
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
            query,
            metadata_only,
            retrieval_text,
            fallback_text,
            rerank_text,
            soft_time_boost,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connector::SourceKind::*;

    #[test]
    fn app_phrasing_separates_scope_and_topic_from_reranking() {
        let catalog = Catalog::open(":memory:").unwrap();
        for (text, kind, topic) in [
            ("in my emails about the cabin", AppleMail, "cabin"),
            ("Show me recent emails about Cabin", AppleMail, "Cabin"),
            ("iMessage about dinner", AppleMessages, "dinner"),
            ("in my messages about dinner", AppleMessages, "dinner"),
            ("text messages about dinner", AppleMessages, "dinner"),
            ("in my notes about cabin", AppleNotes, "cabin"),
            ("in my browser history about rust", Browser, "rust"),
            ("in my bookmarks about rust", Browser, "rust"),
            ("recent emails", AppleMail, ""),
            ("latest voice memos", AppleVoiceMemos, ""),
            ("newest notes", AppleNotes, ""),
            ("recent messages", AppleMessages, ""),
            ("latest bookmarks", Browser, ""),
            ("recent browser history", Browser, ""),
        ] {
            let plan = catalog.plan_search(&SearchQuery::new(text));
            assert_eq!(plan.query.source_kinds, [kind], "{text}");
            assert_eq!(plan.retrieval_text, topic, "{text}");
            assert_eq!(plan.metadata_only, topic.is_empty(), "{text}");
            assert_eq!(plan.rerank_text, text);
            assert!(plan.query.media_filter.is_empty() && plan.soft_time_boost.is_none());
        }
    }

    #[test]
    fn app_people_preserve_topics_dates_and_explicit_filters() {
        let catalog = Catalog::open(":memory:").unwrap();
        let plan = |text| catalog.plan_search_at(&SearchQuery::new(text), 1_709_251_200);
        for (text, kind, from, with, topic) in [
            (
                "emails from Alex about invoices",
                AppleMail,
                Some("Alex"),
                None,
                "invoices",
            ),
            ("in my emails from Alex", AppleMail, Some("Alex"), None, ""),
            (
                "messages with Sarah",
                AppleMessages,
                None,
                Some("Sarah"),
                "",
            ),
            (
                "emails from Alex Rivera about the cabin",
                AppleMail,
                Some("Alex Rivera"),
                None,
                "cabin",
            ),
            (
                "messages with Sarah about the cabin last month",
                AppleMessages,
                None,
                Some("Sarah"),
                "cabin last month",
            ),
            (
                "iMessage from Alex yesterday",
                AppleMessages,
                Some("Alex"),
                None,
                "yesterday",
            ),
            (
                "emails from yesterday",
                AppleMail,
                None,
                None,
                "from yesterday",
            ),
            (
                "messages from March 2025",
                AppleMessages,
                None,
                None,
                "from March 2025",
            ),
        ] {
            let p = plan(text);
            assert_eq!(p.query.source_kinds, [kind], "{text}");
            assert_eq!(
                (p.query.from.as_deref(), p.query.with.as_deref()),
                (from, with),
                "{text}"
            );
            assert_eq!(p.retrieval_text, topic, "{text}");
            assert_eq!(p.rerank_text, text);
        }
        let dated = plan("iMessage from Alex yesterday");
        assert!(dated.chronological() && dated.query.media_filter.created_after_ns.is_some());
        let topic = plan("messages with Sarah about the cabin last month");
        assert!(topic.soft_time_boost.is_some());
        assert_eq!(topic.fallback_text.as_deref(), Some("cabin"));
        let explicit = catalog
            .plan_search(&SearchQuery::new("emails from Alex about invoices").with_from("Jo"));
        assert_eq!(explicit.query.from.as_deref(), Some("Jo"));
        assert_eq!(explicit.retrieval_text, "invoices");
        let explicit =
            catalog.plan_search(&SearchQuery::new("messages with Sarah").with_participant("Lee"));
        assert_eq!(explicit.query.with.as_deref(), Some("Lee"));
        for text in [
            "letter from Oregon",
            "coffee with milk",
            "photo from yesterday",
            "messages with attachments",
            "notes from Alex",
            "emails about coffee with milk",
        ] {
            assert!(!plan(text).query.has_people(), "{text}");
        }
    }

    #[test]
    fn ordinary_topics_do_not_acquire_an_app_scope() {
        let catalog = Catalog::open(":memory:").unwrap();
        for text in [
            "PDF about email security",
            "how to send an iMessage",
            "photos of mountains",
            "email",
            "mail",
            "notes",
            "messages",
            "photos",
            "memo",
            "voice memo",
            "notes in markdown",
            "email security",
            "recent email security",
            "notes about",
        ] {
            let plan = catalog.plan_search(&SearchQuery::new(text));
            assert!(plan.query.source_kinds.is_empty(), "{text}");
            assert!(!plan.metadata_only, "{text}");
            assert_eq!(plan.retrieval_text, text);
        }
    }

    #[test]
    fn app_dates_use_half_open_utc_ranges_at_calendar_boundaries() {
        let catalog = Catalog::open(":memory:").unwrap();
        let ns = |iso| crate::interpreter::parse_iso8601_to_unix_ns(iso).unwrap();
        for (text, kind, now, start, end) in [
            (
                "voice memo from yesterday",
                AppleVoiceMemos,
                "2024-03-01T00:00:00Z",
                "2024-02-29",
                "2024-03-01",
            ),
            (
                "voice memo from yesterday",
                AppleVoiceMemos,
                "2024-02-29T23:59:59Z",
                "2024-02-28",
                "2024-02-29",
            ),
            (
                "voice memos from last week",
                AppleVoiceMemos,
                "2024-03-04T00:00:00Z",
                "2024-02-26",
                "2024-03-04",
            ),
            (
                "voice memos from last week",
                AppleVoiceMemos,
                "2024-03-03T23:59:59Z",
                "2024-02-19",
                "2024-02-26",
            ),
            (
                "my notes from March 2025",
                AppleNotes,
                "2025-04-01T00:00:00Z",
                "2025-03-01",
                "2025-04-01",
            ),
            (
                "my notes from last month",
                AppleNotes,
                "2025-01-01T00:00:00Z",
                "2024-12-01",
                "2025-01-01",
            ),
        ] {
            let plan = catalog.plan_search_at(&SearchQuery::new(text), ns(now) / 1_000_000_000);
            assert_eq!(plan.query.source_kinds, [kind]);
            assert!(
                plan.metadata_only && plan.soft_time_boost.is_none(),
                "{text}"
            );
            assert_eq!(plan.query.media_filter.created_after_ns, Some(ns(start)));
            assert_eq!(plan.query.media_filter.created_before_ns, Some(ns(end)));
        }
    }

    #[test]
    fn app_topics_keep_soft_dates_and_explicit_scope_wins() {
        let catalog = Catalog::open(":memory:").unwrap();
        let q = SearchQuery::new("recent emails about cabin from March 2025");
        for query in [
            q.clone().with_source("journal"),
            q.with_source_kinds([AppleNotes, Browser]),
        ] {
            let plan = catalog.plan_search(&query);
            assert_eq!(plan.query.source, query.source);
            assert_eq!(plan.query.source_kinds, query.source_kinds);
            assert!(!plan.metadata_only && plan.query.media_filter.is_empty());
            assert!(plan.soft_time_boost.is_some());
            assert_eq!(plan.retrieval_text, "cabin from March 2025");
            assert_eq!(plan.fallback_text.as_deref(), Some("cabin"));
        }
    }
}
