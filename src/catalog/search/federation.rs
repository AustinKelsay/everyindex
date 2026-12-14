//! Prepare bounded remote evidence, then schedule a single caller-side ranking pass.
use super::*;
use crate::connector::SourceKind;

const PASSAGE_CHARS: usize = 2000;

impl Catalog {
    pub(crate) fn federated_rerank(&self, plan: &QueryPlan) -> bool {
        !plan.metadata_only
            && plan.query.rerank.unwrap_or(self.rerank_enabled)
            && self.reranker.as_deref().is_some_and(|r| r.available())
    }

    pub(crate) fn candidates(&self, plan: &QueryPlan, vectors: &QueryVectors) -> Result<Pool> {
        self.retrieve_text(plan, Embeddings::Provided(vectors), true)
    }

    /// The caller may recognize a place that this Catalog only knows as
    /// literal text. Preserve those bounded text hits and timestamp them
    /// from the same read snapshot for the caller's chronological merge.
    pub(crate) fn timed_text_matches(
        &self,
        plan: &QueryPlan,
        vectors: &QueryVectors,
    ) -> Result<(Vec<TimedMatch>, bool)> {
        let _snapshot = ReadSnapshotGuard::begin(&self.conn)?;
        let outcome = self.search_plan(plan, Embeddings::Provided(vectors))?;
        let mut timestamp = self.conn.prepare(
            "SELECT COALESCE(f.captured_at_ns, items.modified_ns)
             FROM items LEFT JOIN media_facts f ON f.item_id = items.id
             WHERE items.id = ?",
        )?;
        let mut rows = Vec::with_capacity(outcome.matches.len());
        for hit in outcome.matches {
            let sort_timestamp_ns = timestamp.query_row([hit.item_id], |row| row.get(0))?;
            rows.push(TimedMatch {
                hit,
                sort_timestamp_ns,
            });
        }
        Ok((rows, outcome.confident))
    }

    pub(crate) fn peer_candidates(&self, plan: &QueryPlan, vectors: &QueryVectors) -> Result<Pool> {
        // Evidence and passages must describe the same snapshot even during Sync.
        let _snapshot = ReadSnapshotGuard::begin(&self.conn)?;
        let mut pool = self.candidates(plan, vectors)?;
        pool.confident = Self::confidence(
            &pool.candidates[..pool.base_len],
            plan,
            pool.both_embeddings,
        );
        let limit = plan.query.limit;
        // Keep room for the same provisional transcript competitors as a local query.
        let extras = pool.candidates.split_off(pool.base_len);
        pool.candidates.sort_by_key(|c| c.duplicate);
        pool.candidates.truncate(limit.saturating_sub(extras.len()));
        pool.candidates.extend(extras);
        pool.candidates.truncate(limit);
        let mut passages = HashMap::new();
        for c in &mut pool.candidates {
            let id = c.hit.item_id;
            if let Some(text) = c.rerank_text.take() {
                passages.insert(id, text);
            }
            if c.hit.media_kind == ItemMediaKind::Image {
                c.ocr_chars = Some(self.ocr_chars(id)?);
            }
            if matches!(
                c.hit.media_kind,
                ItemMediaKind::Image | ItemMediaKind::Video
            ) {
                c.visual_previewable = self
                    .load_source_for_item(id)?
                    .is_some_and(|s| s.kind != SourceKind::Rclone);
            }
            if !c.duplicate
                && c.ocr_chars
                    .is_none_or(|n| n >= rerank::IMAGE_RERANK_MIN_OCR_CHARS)
            {
                c.rerank_text = Some(
                    self.cached_passage(&mut passages, id, &plan.rerank_text)?
                        .chars()
                        .take(PASSAGE_CHARS)
                        .collect(),
                );
            }
        }
        Ok(pool)
    }
}

impl Pool {
    pub(crate) fn merge(pools: Vec<Self>) -> Self {
        // BM25 and the two RRF stages have different scales. Use rank within
        // each Catalog as the prior, with local first and peer name breaking ties.
        let both_embeddings = pools.iter().any(|p| p.both_embeddings);
        let mut ranked: Vec<_> = pools
            .into_iter()
            .flat_map(|p| p.candidates.into_iter().enumerate())
            .collect();
        ranked.sort_by(|(a, x), (b, y)| {
            (x.provisional, x.duplicate, a, &x.hit.peer).cmp(&(
                y.provisional,
                y.duplicate,
                b,
                &y.hit.peer,
            ))
        });
        let base_len = ranked.partition_point(|(_, c)| !c.provisional);
        Self {
            candidates: ranked.into_iter().map(|(_, c)| c).collect(),
            base_len,
            both_embeddings,
            confident: false,
        }
    }

    pub(crate) fn bound_context(&mut self, legacy: bool) {
        for c in &mut self.candidates {
            if let Some(passage) = &mut c.rerank_text
                && let Some((end, _)) = passage.char_indices().nth(PASSAGE_CHARS)
            {
                passage.truncate(end);
            }
            if legacy {
                c.retrieval.exact = self.confident;
                c.visual_previewable = false;
            }
        }
    }
}
