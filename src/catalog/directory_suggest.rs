//! Read-only Directory card discovery & suggestion export (`eidx directory suggest`).
//!
//! Directory is a curated visual map, not an inbox. This module inspects the local
//! SQLite Catalog in read-only mode (no network calls, no writes to Directory or the
//! Catalog) to spot high-signal newly indexed candidates (skills, repositories,
//! structured-fact Executor accounts/nodes, and opt-in synced Sources) that are not
//! yet represented in Directory, and emits valid Directory v1 card suggestions ready
//! to route through the Owner's Universal Inbox (`#inbox` -> Clarify) or import via
//! Directory's "Add only new items".

use super::directory::{
    DirectoryCardBinding, DirectoryCardMap, has_table, now_epoch_ms, now_utc_rfc3339,
};
use super::{Catalog, Result};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

/// Maximum number of suggestions returned by a single call (bounded retrieval, ADR 0004).
pub const MAX_SUGGEST_LIMIT: usize = 200;
/// Default suggestion limit when `--limit` is omitted.
pub const DEFAULT_SUGGEST_LIMIT: usize = 25;

/// High-signal candidate categories eligible for Directory promotion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectorySuggestionKind {
    /// Local or cloud `SKILL.md` manifest.
    Skill,
    /// Synced repository Item from a git-forge Executor Source (excluding issues/PRs).
    Repo,
    /// Synced Executor Item carrying structured scalar `executor_facts` (account, node, wallet, profile).
    Account,
    /// Synced non-empty Everyindex Source not yet bound as a `source_summary` card.
    Source,
}

impl DirectorySuggestionKind {
    /// Default high-signal candidate kinds when the caller does not filter explicitly.
    pub fn defaults() -> Vec<Self> {
        vec![Self::Skill, Self::Repo, Self::Account]
    }
}

/// Minimal read-only subset of a Directory v1 inventory export used purely to skip
/// cards that are already curated in Directory.
#[derive(Debug, Default, Deserialize)]
pub struct DirectoryInventorySnapshot {
    #[serde(default)]
    pub cards: Vec<DirectoryInventoryCardSummary>,
}

#[derive(Debug, Default, Deserialize)]
pub struct DirectoryInventoryCardSummary {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub links: Vec<Vec<String>>,
}

/// Read-only index of cards and bindings already present in Directory, used to
/// suppress duplicate suggestions.
#[derive(Debug, Default, Clone)]
pub struct DirectoryExistingIndex {
    card_ids: HashSet<String>,
    titles: HashSet<String>,
    links: HashSet<String>,
    bound_executor_items: HashSet<(String, String)>,
    bound_sources: HashSet<String>,
}

impl DirectoryExistingIndex {
    /// Incorporate card IDs and bindings from `directory-cards.json`.
    pub fn extend_from_map(&mut self, map: &DirectoryCardMap) {
        for (card_id, binding) in &map.cards {
            let trimmed = card_id.trim();
            if !trimmed.is_empty() {
                self.card_ids.insert(trimmed.to_ascii_lowercase());
            }
            match binding {
                DirectoryCardBinding::ExecutorItem {
                    source,
                    external_id,
                    ..
                } => {
                    self.bound_executor_items
                        .insert((source.to_ascii_lowercase(), external_id.to_owned()));
                }
                DirectoryCardBinding::SourceSummary { source, .. } => {
                    self.bound_sources.insert(source.to_ascii_lowercase());
                }
                DirectoryCardBinding::CatalogSummary { .. } => {}
            }
        }
    }

    /// Incorporate existing card IDs, titles, and links from a Directory v1 JSON inventory.
    pub fn extend_from_inventory(&mut self, inv: &DirectoryInventorySnapshot) {
        for card in &inv.cards {
            let id = card.id.trim();
            if !id.is_empty() {
                self.card_ids.insert(id.to_ascii_lowercase());
            }
            let title = normalize_title(&card.title);
            if !title.is_empty() {
                self.titles.insert(title);
            }
            for pair in &card.links {
                if let Some(url) = pair.get(1).map(|u| normalize_link(u))
                    && !url.is_empty()
                {
                    self.links.insert(url);
                }
            }
        }
    }

    fn contains_card(&self, card: &DirectoryV1Card) -> bool {
        if self.card_ids.contains(&card.id.to_ascii_lowercase()) {
            return true;
        }
        let norm_title = normalize_title(&card.title);
        if !norm_title.is_empty() && self.titles.contains(&norm_title) {
            return true;
        }
        card.links
            .iter()
            .any(|[_, url]| self.links.contains(&normalize_link(url)))
    }

    fn contains_executor_item(&self, source: &str, external_id: &str) -> bool {
        self.bound_executor_items
            .contains(&(source.to_ascii_lowercase(), external_id.to_owned()))
    }

    fn contains_source(&self, source: &str) -> bool {
        self.bound_sources.contains(&source.to_ascii_lowercase())
    }
}

/// Options controlling read-only Directory card discovery.
#[derive(Debug, Clone)]
pub struct DirectorySuggestOptions {
    /// Candidate kinds to scan (empty => `DirectorySuggestionKind::defaults()`).
    pub kinds: Vec<DirectorySuggestionKind>,
    /// Optional Source name allowlist (empty => all Sources in this Catalog).
    pub sources: Vec<String>,
    /// Optional recency window in seconds against `first_seen_at_ms` (or `created_at_ms` for Sources).
    pub since_secs: Option<u64>,
    /// Maximum number of suggestions to emit (clamped to `1..=MAX_SUGGEST_LIMIT`).
    pub limit: usize,
    /// Existing Directory cards/bindings to exclude.
    pub existing: DirectoryExistingIndex,
}

impl Default for DirectorySuggestOptions {
    fn default() -> Self {
        Self {
            kinds: DirectorySuggestionKind::defaults(),
            sources: Vec::new(),
            since_secs: None,
            limit: DEFAULT_SUGGEST_LIMIT,
            existing: DirectoryExistingIndex::default(),
        }
    }
}

/// Portable Directory v1 card record conforming to Directory's `store.js` validator.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryV1Card {
    pub id: String,
    pub title: String,
    pub path: Vec<String>,
    pub also_in: Vec<Vec<String>>,
    pub summary: String,
    pub source: String,
    pub status: String,
    pub observed: String,
    pub keywords: String,
    pub image: String,
    pub notes: String,
    pub fields: Vec<[String; 2]>,
    pub links: Vec<[String; 2]>,
    pub related: Vec<String>,
}

/// Portable Directory v1 JSON exchange document directly accepted by Directory's
/// "Import & export -> Add only new items".
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DirectoryV1Document {
    pub version: u32,
    pub cards: Vec<DirectoryV1Card>,
    pub decks: Vec<serde_json::Value>,
}

/// Optional `directory-cards.json` overlay binding snippet paired with a suggestion so
/// accepting a card during Clarify can also wire its live overlay without guessing IDs.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DirectoryOverlayBindingHint {
    SourceSummary {
        source: String,
    },
    ExecutorItem {
        source: String,
        external_id: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        fields: Vec<String>,
    },
}

/// One suggested Directory card promotion with provenance and optional overlay binding.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectorySuggestion {
    pub kind: DirectorySuggestionKind,
    pub reason: String,
    pub source: String,
    pub locator: String,
    pub first_seen_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executor_ref: Option<String>,
    pub card: DirectoryV1Card,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overlay_binding: Option<DirectoryOverlayBindingHint>,
}

/// Structured output of `eidx directory suggest`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectorySuggestReport {
    pub observed_at: String,
    pub total_candidates: usize,
    pub truncated: bool,
    pub suggestions: Vec<DirectorySuggestion>,
}

impl DirectorySuggestReport {
    pub fn empty() -> Self {
        Self {
            observed_at: now_utc_rfc3339(),
            total_candidates: 0,
            truncated: false,
            suggestions: Vec::new(),
        }
    }

    /// Convert suggestions into a directly importable Directory v1 JSON document.
    pub fn into_directory_v1(self) -> DirectoryV1Document {
        DirectoryV1Document {
            version: 1,
            cards: self.suggestions.into_iter().map(|s| s.card).collect(),
            decks: Vec::new(),
        }
    }

    /// Render compact Universal Inbox Markdown bullets ready for `#inbox` -> Clarify.
    pub fn render_inbox_markdown(&self) -> String {
        if self.suggestions.is_empty() {
            return "No new Directory card suggestions.\n".into();
        }
        let mut out = String::new();
        out.push_str(&format!(
            "## Directory card suggestions ({})\n\n",
            self.suggestions.len()
        ));
        for s in &self.suggestions {
            let path = s.card.path.join(" / ");
            out.push_str(&format!(
                "- **{}** (`{}` · `{}`)\n",
                s.card.title, s.card.id, path
            ));
            if !s.card.summary.is_empty() {
                out.push_str(&format!("  - {}\n", s.card.summary));
            }
            if let Some([label, url]) = s.card.links.first() {
                out.push_str(&format!("  - {label}: {url}\n"));
            }
            if let Some(ref er) = s.executor_ref {
                out.push_str(&format!("  - Read-only handle: `{er}`\n"));
            }
        }
        if self.truncated {
            out.push_str(&format!(
                "\n_(Showing {} of {} candidates; re-run with a higher `--limit` or narrower `--kind`/`--source`.)_\n",
                self.suggestions.len(),
                self.total_candidates
            ));
        }
        out
    }
}

impl Catalog {
    /// Scans the local Catalog in read-only mode for high-signal Items and Sources not
    /// yet represented in Directory and returns bounded, valid Directory v1 suggestions.
    pub fn directory_suggestions(
        &self,
        opts: &DirectorySuggestOptions,
    ) -> Result<DirectorySuggestReport> {
        let now_ms = now_epoch_ms();
        let observed_at = now_utc_rfc3339();
        let observed_date = observed_at.get(..10).unwrap_or("1970-01-01").to_owned();
        let cutoff_ms = opts.since_secs.map(|s| {
            let delta = i64::try_from(s.saturating_mul(1000)).unwrap_or(i64::MAX);
            now_ms.saturating_sub(delta)
        });
        let kinds: HashSet<DirectorySuggestionKind> = if opts.kinds.is_empty() {
            DirectorySuggestionKind::defaults().into_iter().collect()
        } else {
            opts.kinds.iter().copied().collect()
        };
        let source_filter: HashSet<String> = opts
            .sources
            .iter()
            .map(|s| s.to_ascii_lowercase())
            .collect();
        let limit = opts.limit.clamp(1, MAX_SUGGEST_LIMIT);

        let all_candidates = self.with_fresh_readonly_conn(|conn| {
            let has_refs = has_table(conn, "executor_refs")?;
            let has_facts = has_table(conn, "executor_facts")?;

            let mut collected: Vec<(i64, DirectorySuggestion)> = Vec::new();
            let mut seen_item_ids: HashSet<i64> = HashSet::new();

            if kinds.contains(&DirectorySuggestionKind::Skill) {
                collect_skill_suggestions(
                    conn,
                    cutoff_ms,
                    &source_filter,
                    &observed_date,
                    &opts.existing,
                    &mut seen_item_ids,
                    &mut collected,
                )?;
            }
            if kinds.contains(&DirectorySuggestionKind::Repo) && has_refs {
                collect_repo_suggestions(
                    conn,
                    cutoff_ms,
                    &source_filter,
                    &observed_date,
                    has_facts,
                    &opts.existing,
                    &mut seen_item_ids,
                    &mut collected,
                )?;
            }
            if kinds.contains(&DirectorySuggestionKind::Account) && has_refs && has_facts {
                collect_account_suggestions(
                    conn,
                    cutoff_ms,
                    &source_filter,
                    &observed_date,
                    &opts.existing,
                    &mut seen_item_ids,
                    &mut collected,
                )?;
            }
            if kinds.contains(&DirectorySuggestionKind::Source) {
                collect_source_suggestions(
                    conn,
                    cutoff_ms,
                    &source_filter,
                    &observed_date,
                    &opts.existing,
                    &mut collected,
                )?;
            }

            Ok(collected)
        })?;

        // Sort newest-first, breaking ties deterministically by card ID.
        let mut sorted = all_candidates;
        sorted
            .sort_by(|(ts_a, a), (ts_b, b)| ts_b.cmp(ts_a).then_with(|| a.card.id.cmp(&b.card.id)));

        // Deduplicate card IDs across candidates so `DirectoryV1Document` always has unique IDs.
        let mut emitted_ids: HashSet<String> = HashSet::new();
        let mut unique: Vec<DirectorySuggestion> = Vec::with_capacity(sorted.len());
        for (_, suggestion) in sorted {
            let key = suggestion.card.id.to_ascii_lowercase();
            if emitted_ids.insert(key) {
                unique.push(suggestion);
            }
        }

        let total_candidates = unique.len();
        let truncated = total_candidates > limit;
        unique.truncate(limit);

        Ok(DirectorySuggestReport {
            observed_at,
            total_candidates,
            truncated,
            suggestions: unique,
        })
    }
}

fn source_allowed(filter: &HashSet<String>, source_name: &str) -> bool {
    filter.is_empty() || filter.contains(&source_name.to_ascii_lowercase())
}

fn read_item_text(conn: &Connection, item_id: i64) -> Result<String> {
    let text: Option<String> = conn
        .query_row(
            "SELECT substr(content, 1, 8192)
             FROM interpretations
             WHERE item_id = ?1 AND segment_id IS NULL
             ORDER BY CASE kind WHEN 'markdown' THEN 0 WHEN 'text' THEN 1 WHEN 'document' THEN 2 ELSE 3 END, id ASC
             LIMIT 1",
            [item_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(text.unwrap_or_default())
}

fn read_item_facts(conn: &Connection, item_id: i64) -> Result<Vec<(String, String)>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT facts_json FROM executor_facts WHERE item_id = ?1",
            [item_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(raw
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default())
}

fn collect_skill_suggestions(
    conn: &Connection,
    cutoff_ms: Option<i64>,
    source_filter: &HashSet<String>,
    observed_date: &str,
    existing: &DirectoryExistingIndex,
    seen_item_ids: &mut HashSet<i64>,
    out: &mut Vec<(i64, DirectorySuggestion)>,
) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT i.id, s.name, i.locator, i.relative_path, i.first_seen_at_ms
         FROM items i
         JOIN sources s ON s.id = i.source_id
         WHERE i.status = 'active'
           AND s.kind IN ('local_folder', 'icloud_drive')
           AND (i.relative_path = 'SKILL.md' OR i.relative_path LIKE '%/SKILL.md')
           AND (?1 IS NULL OR i.first_seen_at_ms >= ?1)
         ORDER BY i.first_seen_at_ms DESC",
    )?;
    let rows = stmt
        .query_map([cutoff_ms], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    for (item_id, source_name, locator, rel_path, first_seen_ms) in rows {
        if !source_allowed(source_filter, &source_name) || has_ignored_skill_segment(&rel_path) {
            continue;
        }
        let text = read_item_text(conn, item_id)?;
        let (fm_name, fm_desc) = parse_yaml_frontmatter(&text);
        let dir_name = skill_dir_name(&rel_path, &locator);
        let title = fm_name
            .filter(|s| !s.is_empty())
            .or_else(|| first_markdown_heading(&text))
            .or(dir_name.clone())
            .unwrap_or_else(|| "Unnamed skill".into());
        let slug = slugify(dir_name.as_deref().unwrap_or(&title));
        if slug.is_empty() {
            continue;
        }
        let summary = fm_desc
            .filter(|s| !s.is_empty())
            .or_else(|| first_body_line(&text))
            .map(|s| truncate_chars(&s, 180))
            .unwrap_or_else(|| format!("Discovered skill manifest in {source_name}."));

        let mut links = Vec::new();
        if let Some(file_url) = local_path_to_file_url(&locator) {
            links.push(["Skill".into(), file_url]);
        }

        let card = DirectoryV1Card {
            id: format!("skill:{slug}"),
            title: sanitize_inline(&title),
            path: vec!["Skills".into(), "Discovered".into()],
            also_in: Vec::new(),
            summary: sanitize_inline(&summary),
            source: format!("Everyindex ({source_name})"),
            status: "On disk".into(),
            observed: observed_date.to_owned(),
            keywords: format!("skill {}", slug.replace('-', " ")),
            image: String::new(),
            notes: String::new(),
            fields: vec![
                ["Source".into(), sanitize_inline(&source_name)],
                ["Kind".into(), "Skill".into()],
            ],
            links,
            related: Vec::new(),
        };

        if existing.contains_card(&card) {
            continue;
        }
        seen_item_ids.insert(item_id);
        out.push((
            first_seen_ms,
            DirectorySuggestion {
                kind: DirectorySuggestionKind::Skill,
                reason: format!("Discovered SKILL.md manifest in '{source_name}'"),
                source: source_name,
                locator,
                first_seen_at: format_epoch_ms_rfc3339(first_seen_ms),
                executor_ref: None,
                card,
                overlay_binding: None,
            },
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn collect_repo_suggestions(
    conn: &Connection,
    cutoff_ms: Option<i64>,
    source_filter: &HashSet<String>,
    observed_date: &str,
    has_facts: bool,
    existing: &DirectoryExistingIndex,
    seen_item_ids: &mut HashSet<i64>,
    out: &mut Vec<(i64, DirectorySuggestion)>,
) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT i.id, s.name, i.locator, i.relative_path, i.first_seen_at_ms, r.app, r.external_id
         FROM items i
         JOIN sources s ON s.id = i.source_id
         JOIN executor_refs r ON r.item_id = i.id
         WHERE i.status = 'active'
           AND (?1 IS NULL OR i.first_seen_at_ms >= ?1)
         ORDER BY i.first_seen_at_ms DESC",
    )?;
    let rows = stmt
        .query_map([cutoff_ms], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    for (item_id, source_name, locator, rel_path, first_seen_ms, app, external_id) in rows {
        if !source_allowed(source_filter, &source_name)
            || existing.contains_executor_item(&source_name, &external_id)
            || !is_repo_source_candidate(&app, &source_name)
        {
            continue;
        }
        let text = read_item_text(conn, item_id)?;
        let facts = if has_facts {
            read_item_facts(conn, item_id)?
        } else {
            Vec::new()
        };
        let url = find_repo_url(&text, &facts);
        if is_issue_or_pr_item(&source_name, &text, url.as_deref()) {
            continue;
        }

        let raw_title = first_non_url_line(&text)
            .or_else(|| strip_txt_ext(&rel_path))
            .unwrap_or_else(|| external_id.clone());
        let title = sanitize_inline(&raw_title);
        if title.is_empty() {
            continue;
        }

        let slug = slugify(&title);
        let id_slug = if slug.is_empty() {
            slugify(&external_id)
        } else {
            slug
        };
        if id_slug.is_empty() {
            continue;
        }

        let summary = second_non_url_line(&text, &raw_title)
            .map(|s| truncate_chars(&s, 180))
            .unwrap_or_else(|| format!("Synced repository from {source_name}."));

        let mut links = Vec::new();
        if let Some(u) = url.filter(|u| is_safe_http_url(u)) {
            links.push(["Repository".into(), u]);
        }

        let mut fields = Vec::new();
        let mut fact_labels = Vec::new();
        for (k, v) in facts.into_iter().take(3) {
            let k = sanitize_inline(&k);
            let v = sanitize_inline(&v);
            if !k.is_empty() && !v.is_empty() {
                fact_labels.push(k.clone());
                fields.push([k, v]);
            }
        }
        if fields.is_empty() {
            fields.push(["Source".into(), sanitize_inline(&source_name)]);
            fields.push(["App".into(), sanitize_inline(&app)]);
        }

        let card = DirectoryV1Card {
            id: format!("repo:{id_slug}"),
            title,
            path: vec!["Projects".into(), "Repositories".into()],
            also_in: Vec::new(),
            summary: sanitize_inline(&summary),
            source: format!("Everyindex ({source_name})"),
            status: "Synced".into(),
            observed: observed_date.to_owned(),
            keywords: format!("repo {} {}", app, id_slug.replace('-', " ")),
            image: String::new(),
            notes: String::new(),
            fields,
            links,
            related: Vec::new(),
        };

        if existing.contains_card(&card) {
            continue;
        }
        seen_item_ids.insert(item_id);
        out.push((
            first_seen_ms,
            DirectorySuggestion {
                kind: DirectorySuggestionKind::Repo,
                reason: format!("Synced repository in '{source_name}' not yet in Directory"),
                source: source_name.clone(),
                locator,
                first_seen_at: format_epoch_ms_rfc3339(first_seen_ms),
                executor_ref: Some(format!("{app}:{external_id}")),
                card,
                overlay_binding: Some(DirectoryOverlayBindingHint::ExecutorItem {
                    source: source_name,
                    external_id,
                    fields: fact_labels,
                }),
            },
        ));
    }
    Ok(())
}

fn collect_account_suggestions(
    conn: &Connection,
    cutoff_ms: Option<i64>,
    source_filter: &HashSet<String>,
    observed_date: &str,
    existing: &DirectoryExistingIndex,
    seen_item_ids: &mut HashSet<i64>,
    out: &mut Vec<(i64, DirectorySuggestion)>,
) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT i.id, s.name, i.locator, i.relative_path, i.first_seen_at_ms, r.app, r.external_id, f.facts_json
         FROM items i
         JOIN sources s ON s.id = i.source_id
         JOIN executor_refs r ON r.item_id = i.id
         JOIN executor_facts f ON f.item_id = i.id
         WHERE i.status = 'active'
           AND (?1 IS NULL OR i.first_seen_at_ms >= ?1)
         ORDER BY i.first_seen_at_ms DESC",
    )?;
    let rows = stmt
        .query_map([cutoff_ms], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    for (item_id, source_name, locator, rel_path, first_seen_ms, app, external_id, facts_json) in
        rows
    {
        if seen_item_ids.contains(&item_id)
            || !source_allowed(source_filter, &source_name)
            || existing.contains_executor_item(&source_name, &external_id)
        {
            continue;
        }
        let parsed_facts: Vec<(String, String)> =
            serde_json::from_str(&facts_json).unwrap_or_default();
        if parsed_facts.is_empty() {
            continue;
        }

        let text = read_item_text(conn, item_id)?;
        let raw_title = strip_txt_ext(&rel_path)
            .or_else(|| first_non_url_line(&text))
            .unwrap_or_else(|| external_id.clone());
        let title = sanitize_inline(&raw_title);
        if title.is_empty() {
            continue;
        }

        let app_slug = slugify(&app);
        let ext_slug = slugify(&external_id);
        let id = if ext_slug.is_empty() {
            format!("account:{app_slug}:{}", slugify(&title))
        } else {
            format!("account:{app_slug}:{ext_slug}")
        };

        let (path, also_in) = infer_account_paths(&app, &source_name);
        let mut fields = Vec::new();
        let mut fact_labels = Vec::new();
        for (k, v) in parsed_facts.into_iter().take(3) {
            let k = sanitize_inline(&k);
            let v = sanitize_inline(&v);
            if !k.is_empty() && !v.is_empty() {
                fact_labels.push(k.clone());
                fields.push([k, v]);
            }
        }
        if fields.is_empty() {
            continue;
        }

        let card = DirectoryV1Card {
            id,
            title,
            path,
            also_in,
            summary: format!("Observed {app} item in {source_name}."),
            source: format!("Everyindex ({source_name})"),
            status: "Synced".into(),
            observed: observed_date.to_owned(),
            keywords: format!(
                "{} {}",
                app.replace('-', " "),
                source_name.replace('-', " ")
            ),
            image: String::new(),
            notes: String::new(),
            fields,
            links: Vec::new(),
            related: Vec::new(),
        };

        if existing.contains_card(&card) {
            continue;
        }
        seen_item_ids.insert(item_id);
        out.push((
            first_seen_ms,
            DirectorySuggestion {
                kind: DirectorySuggestionKind::Account,
                reason: format!("Unbound structured-fact Item in '{source_name}' ({app})"),
                source: source_name.clone(),
                locator,
                first_seen_at: format_epoch_ms_rfc3339(first_seen_ms),
                executor_ref: Some(format!("{app}:{external_id}")),
                card,
                overlay_binding: Some(DirectoryOverlayBindingHint::ExecutorItem {
                    source: source_name,
                    external_id,
                    fields: fact_labels,
                }),
            },
        ));
    }
    Ok(())
}

fn collect_source_suggestions(
    conn: &Connection,
    cutoff_ms: Option<i64>,
    source_filter: &HashSet<String>,
    observed_date: &str,
    existing: &DirectoryExistingIndex,
    out: &mut Vec<(i64, DirectorySuggestion)>,
) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT s.name, s.kind, s.root_locator, s.created_at_ms, s.last_synced_at_ms,
                (SELECT COUNT(*) FROM items i WHERE i.source_id = s.id AND i.status = 'active') AS active_count
         FROM sources s
         WHERE s.last_synced_at_ms IS NOT NULL
           AND (?1 IS NULL OR s.created_at_ms >= ?1)
         ORDER BY s.created_at_ms DESC",
    )?;
    let rows = stmt
        .query_map([cutoff_ms], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, Option<i64>>(4)?,
                r.get::<_, i64>(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    for (name, kind, root_locator, created_ms, _last_synced, active_count) in rows {
        if active_count <= 0
            || !source_allowed(source_filter, &name)
            || existing.contains_source(&name)
        {
            continue;
        }
        let slug = slugify(&name);
        if slug.is_empty() {
            continue;
        }
        let card = DirectoryV1Card {
            id: format!("source:{slug}"),
            title: sanitize_inline(&name),
            path: vec!["Software".into(), "Sources".into()],
            also_in: Vec::new(),
            summary: format!("Indexed Everyindex Source ({kind}, {active_count} active items)."),
            source: "Everyindex".into(),
            status: "Synced".into(),
            observed: observed_date.to_owned(),
            keywords: format!("source {kind} {}", name.replace('-', " ")),
            image: String::new(),
            notes: String::new(),
            fields: vec![
                ["Kind".into(), sanitize_inline(&kind)],
                ["Items".into(), active_count.to_string()],
            ],
            links: Vec::new(),
            related: Vec::new(),
        };
        if existing.contains_card(&card) {
            continue;
        }
        out.push((
            created_ms,
            DirectorySuggestion {
                kind: DirectorySuggestionKind::Source,
                reason: format!("Synced Source '{name}' not yet bound in Directory"),
                source: name.clone(),
                locator: root_locator,
                first_seen_at: format_epoch_ms_rfc3339(created_ms),
                executor_ref: None,
                card,
                overlay_binding: Some(DirectoryOverlayBindingHint::SourceSummary { source: name }),
            },
        ));
    }
    Ok(())
}

fn infer_account_paths(app: &str, source_name: &str) -> (Vec<String>, Vec<Vec<String>>) {
    let hay = format!(
        "{} {}",
        app.to_ascii_lowercase(),
        source_name.to_ascii_lowercase()
    );
    if hay.contains("lnd") || hay.contains("lightning") {
        return (
            vec!["Financials".into(), "Bitcoin".into()],
            vec![vec!["Infrastructure".into(), "Nodes".into()]],
        );
    }
    if hay.contains("bitcoin") || hay.contains("btc") {
        return (vec!["Financials".into(), "Bitcoin".into()], Vec::new());
    }
    if hay.contains("plaid") || hay.contains("bank") || hay.contains("chase") {
        return (vec!["Financials".into(), "Accounts".into()], Vec::new());
    }
    if hay.contains("twitter") || hay.contains("nostr") || hay.contains("social") || app == "x" {
        return (vec!["Social".into(), "Accounts".into()], Vec::new());
    }
    (vec!["Software".into(), "Accounts".into()], Vec::new())
}

fn is_repo_source_candidate(app: &str, source_name: &str) -> bool {
    let a = app.to_ascii_lowercase();
    let s = source_name.to_ascii_lowercase();
    if s.contains("issue") || s.contains("pull") || s.ends_with("-prs") {
        return false;
    }
    matches!(a.as_str(), "github" | "gitlab" | "gitea" | "forgejo")
        || a.contains("github")
        || a.contains("gitlab")
        || s.contains("repo")
}

fn is_issue_or_pr_item(source_name: &str, text: &str, url: Option<&str>) -> bool {
    let s = source_name.to_ascii_lowercase();
    if s.contains("issue") || s.contains("pull") {
        return true;
    }
    if let Some(u) = url {
        let lower = u.to_ascii_lowercase();
        if lower.contains("/issues/")
            || lower.contains("/pull/")
            || lower.contains("/merge_requests/")
        {
            return true;
        }
    }
    let lower_text = text.to_ascii_lowercase();
    lower_text.contains("/issues/") || lower_text.contains("/pull/")
}

fn find_repo_url(text: &str, facts: &[(String, String)]) -> Option<String> {
    for (_, val) in facts {
        if is_safe_http_url(val) {
            return Some(val.trim().to_owned());
        }
    }
    for token in text.split_whitespace() {
        let cleaned = token
            .trim_matches(|c: char| matches!(c, '(' | ')' | '<' | '>' | '"' | '\'' | ',' | ';'));
        if is_safe_http_url(cleaned) {
            return Some(cleaned.to_owned());
        }
    }
    None
}

/// Validates HTTP(S) URLs strictly against Directory's `store.js` link contract:
/// only `http://` or `https://`, non-empty host, and NO embedded credentials (`user:pass@`).
fn is_safe_http_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    let rest = if let Some(r) = trimmed.strip_prefix("https://") {
        r
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        r
    } else {
        return false;
    };
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    !authority.is_empty() && !authority.contains('@') && authority.contains('.')
}

/// Converts an absolute local filesystem path into a valid `file:///...` URL without a
/// hostname, percent-encoding whitespace and reserved characters for Directory's validator.
fn local_path_to_file_url(path: &str) -> Option<String> {
    if !path.starts_with('/') || path.starts_with("//") {
        return None;
    }
    let mut out = String::from("file://");
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            other => {
                out.push_str(&format!("%{other:02X}"));
            }
        }
    }
    Some(out)
}

fn has_ignored_skill_segment(rel_path: &str) -> bool {
    rel_path.split('/').any(|seg| {
        matches!(
            seg,
            ".git" | "node_modules" | "target" | "dist" | "build" | ".venv" | "__pycache__"
        )
    })
}

fn skill_dir_name(rel_path: &str, locator: &str) -> Option<String> {
    let from_rel = rel_path
        .rsplit('/')
        .nth(1)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(name) = from_rel {
        return Some(name.to_owned());
    }
    locator
        .rsplit('/')
        .nth(1)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn parse_yaml_frontmatter(text: &str) -> (Option<String>, Option<String>) {
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return (None, None);
    }
    let mut fields: BTreeMap<String, String> = BTreeMap::new();
    for line in lines {
        let trimmed = line.trim();
        if trimmed == "---" {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().trim_matches(|c| c == '"' || c == '\'').trim();
            if !val.is_empty() && val != "|" && val != ">" {
                fields.insert(key, val.to_owned());
            }
        }
    }
    (fields.remove("name"), fields.remove("description"))
}

fn first_markdown_heading(text: &str) -> Option<String> {
    let body = strip_frontmatter(text);
    for line in body.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("# ") {
            let heading = rest.trim();
            if !heading.is_empty() {
                return Some(heading.to_owned());
            }
        }
    }
    None
}

fn first_body_line(text: &str) -> Option<String> {
    let body = strip_frontmatter(text);
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with('#')
            || trimmed.starts_with("```")
            || trimmed == "---"
        {
            continue;
        }
        return Some(trimmed.to_owned());
    }
    None
}

fn strip_frontmatter(text: &str) -> &str {
    if let Some(rest) = text.strip_prefix("---\n")
        && let Some(end) = rest.find("\n---")
    {
        return &rest[end + 4..];
    }
    if let Some(rest) = text.strip_prefix("---\r\n")
        && let Some(end) = rest.find("\r\n---")
    {
        return &rest[end + 5..];
    }
    text
}

fn first_non_url_line(text: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty() && !is_safe_http_url(trimmed) {
            return Some(trimmed.to_owned());
        }
    }
    None
}

fn second_non_url_line(text: &str, first_title: &str) -> Option<String> {
    let mut skipped_title = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || is_safe_http_url(trimmed) {
            continue;
        }
        if !skipped_title && trimmed == first_title {
            skipped_title = true;
            continue;
        }
        return Some(trimmed.to_owned());
    }
    None
}

fn strip_txt_ext(rel_path: &str) -> Option<String> {
    let base = rel_path.rsplit('/').next().unwrap_or(rel_path).trim();
    let stripped = base.strip_suffix(".txt").unwrap_or(base).trim();
    if stripped.is_empty() {
        None
    } else {
        Some(stripped.to_owned())
    }
}

fn sanitize_inline(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let cleaned = sanitize_inline(s);
    if cleaned.chars().count() <= max_chars {
        return cleaned;
    }
    let prefix: String = cleaned.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{}…", prefix.trim_end())
}

fn slugify(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_dash = false;
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_matches('-').to_owned()
}

fn normalize_title(s: &str) -> String {
    sanitize_inline(s).to_ascii_lowercase()
}

fn normalize_link(s: &str) -> String {
    s.trim().trim_end_matches('/').to_ascii_lowercase()
}

fn format_epoch_ms_rfc3339(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    OffsetDateTime::from_unix_timestamp(secs)
        .ok()
        .and_then(|dt| dt.format(&Rfc3339).ok())
        .unwrap_or_else(|| "1970-01-01T00:00:00Z".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_yaml_frontmatter_and_rejects_unsafe_urls() {
        let md = "---\nname: \"my-skill\"\ndescription: 'Fast local helper'\n---\n# Ignored\nBody";
        assert_eq!(
            parse_yaml_frontmatter(md),
            (Some("my-skill".into()), Some("Fast local helper".into()))
        );

        assert!(is_safe_http_url("https://github.com/owner/repo"));
        assert!(!is_safe_http_url("https://user:pass@github.com/owner/repo"));
        assert!(!is_safe_http_url("javascript:alert(1)"));
        assert_eq!(
            local_path_to_file_url("/Users/owner/My Skills/SKILL.md").as_deref(),
            Some("file:///Users/owner/My%20Skills/SKILL.md")
        );
        assert_eq!(local_path_to_file_url("relative/SKILL.md"), None);
    }

    #[test]
    fn slugify_and_issue_filter_behave_deterministically() {
        assert_eq!(slugify("Owner/EveryIndex_v2!"), "owner-everyindex-v2");
        assert!(is_repo_source_candidate("github", "github-repos"));
        assert!(!is_repo_source_candidate("github", "github-issues"));
        assert!(is_issue_or_pr_item(
            "github-repos",
            "https://github.com/a/b/issues/42",
            Some("https://github.com/a/b/issues/42")
        ));
        assert!(!is_issue_or_pr_item(
            "github-repos",
            "everyindex\nhttps://github.com/a/everyindex",
            Some("https://github.com/a/everyindex")
        ));
    }
}
