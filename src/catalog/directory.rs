//! Read-only Directory live overlay export from the local SQLite Catalog.
//!
//! Emits observed facts only (`status`, `tone`, up to 4 `[Label, Value]` pairs,
//! and optional read-only `executorRef`) without network calls or mutations to
//! Directory's personal layer.

use super::{Catalog, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

/// Local owner-only binding file mapping Directory card IDs to Catalog observations.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectoryCardMap {
    #[serde(default)]
    pub cards: BTreeMap<String, DirectoryCardBinding>,
}

/// How one Directory card binds to observed Catalog state.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DirectoryCardBinding {
    /// Aggregate active Item and Source counts across the local Catalog.
    CatalogSummary {
        #[serde(default)]
        catalog: Option<String>,
        stale_after_secs: Option<u64>,
    },
    /// Aggregate active Item count and last Sync freshness for one named Source.
    SourceSummary {
        #[serde(default)]
        catalog: Option<String>,
        source: String,
        stale_after_secs: Option<u64>,
    },
    /// Observed facts for one active Executor Item matched by `(source, external_id)`.
    ExecutorItem {
        #[serde(default)]
        catalog: Option<String>,
        source: String,
        external_id: String,
        #[serde(default)]
        fields: Vec<String>,
        stale_after_secs: Option<u64>,
    },
}

impl DirectoryCardBinding {
    /// Optional per-card Catalog path override (for example a dedicated private
    /// financial Catalog excluded from Agent-facing MCP and peer serving).
    pub fn catalog_override(&self) -> Option<&str> {
        match self {
            Self::CatalogSummary { catalog, .. }
            | Self::SourceSummary { catalog, .. }
            | Self::ExecutorItem { catalog, .. } => catalog.as_deref(),
        }
    }
}

/// Directory's live overlay response shape (`GET /api/live`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryOverlay {
    pub observed_at: String,
    pub cards: BTreeMap<String, DirectoryOverlayCard>,
}

/// Observed-facts-only overlay entry for a single Directory card.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryOverlayCard {
    pub status: String,
    pub tone: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<[String; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executor_ref: Option<String>,
}

impl DirectoryOverlay {
    pub fn empty() -> Self {
        Self {
            observed_at: now_utc_rfc3339(),
            cards: BTreeMap::new(),
        }
    }

    pub fn offline_for(map: &DirectoryCardMap) -> Self {
        let cards = map
            .cards
            .keys()
            .map(|id| (id.clone(), Self::offline_card()))
            .collect();
        Self {
            observed_at: now_utc_rfc3339(),
            cards,
        }
    }

    pub fn offline_card() -> DirectoryOverlayCard {
        DirectoryOverlayCard {
            status: "Offline".into(),
            tone: "offline".into(),
            fields: Vec::new(),
            executor_ref: None,
        }
    }
}

pub(super) fn now_utc_rfc3339() -> String {
    OffsetDateTime::now_utc()
        .replace_nanosecond(0)
        .unwrap_or_else(|_| OffsetDateTime::now_utc())
        .format(&Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".into())
}

pub(super) fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

fn format_age(age_secs: i64) -> String {
    let s = age_secs.max(0);
    if s < 60 {
        format!("{s}s ago")
    } else if s < 3600 {
        format!("{}m ago", s / 60)
    } else if s < 86_400 {
        format!("{}h ago", s / 3600)
    } else {
        format!("{}d ago", s / 86_400)
    }
}

fn freshness(
    observed_at_ms: Option<i64>,
    now_ms: i64,
    stale_after_secs: u64,
) -> (&'static str, &'static str, Option<String>) {
    let Some(ts_ms) = observed_at_ms else {
        return ("Offline", "offline", None);
    };
    let age_ms = (now_ms - ts_ms).max(0);
    let age_secs = age_ms / 1000;
    let limit_ms = i64::try_from(stale_after_secs.saturating_mul(1000)).unwrap_or(i64::MAX);
    let updated = Some(format_age(age_secs));
    if stale_after_secs == 0 || age_ms > limit_ms {
        ("Stale", "warn", updated)
    } else {
        ("Synced", "live", updated)
    }
}

impl Catalog {
    /// Builds a read-only Directory live overlay from locally synced Catalog facts,
    /// using the same sidecar-safe read-only snapshot recheck as [`Catalog::stats`].
    pub fn directory_overlay(
        &self,
        map: &DirectoryCardMap,
        default_stale_after_secs: u64,
    ) -> Result<DirectoryOverlay> {
        let now_ms = now_epoch_ms();
        let cards = self.with_fresh_readonly_conn(|conn| {
            let has_refs = has_table(conn, "executor_refs")?;
            let has_facts = has_table(conn, "executor_facts")?;
            let mut out = BTreeMap::new();
            for (card_id, binding) in &map.cards {
                let card = eval_binding(
                    conn,
                    binding,
                    now_ms,
                    default_stale_after_secs,
                    has_refs,
                    has_facts,
                )?;
                out.insert(card_id.clone(), card);
            }
            Ok(out)
        })?;

        Ok(DirectoryOverlay {
            observed_at: now_utc_rfc3339(),
            cards,
        })
    }

    /// Evaluates a single binding against this Catalog using a fresh read-only snapshot.
    pub fn directory_overlay_card(
        &self,
        binding: &DirectoryCardBinding,
        default_stale_after_secs: u64,
    ) -> Result<DirectoryOverlayCard> {
        let now_ms = now_epoch_ms();
        self.with_fresh_readonly_conn(|conn| {
            let has_refs = has_table(conn, "executor_refs")?;
            let has_facts = has_table(conn, "executor_facts")?;
            eval_binding(
                conn,
                binding,
                now_ms,
                default_stale_after_secs,
                has_refs,
                has_facts,
            )
        })
    }
}

fn eval_binding(
    conn: &Connection,
    binding: &DirectoryCardBinding,
    now_ms: i64,
    default_stale_after_secs: u64,
    has_refs: bool,
    has_facts: bool,
) -> Result<DirectoryOverlayCard> {
    match binding {
        DirectoryCardBinding::CatalogSummary {
            stale_after_secs, ..
        } => build_catalog_summary_card(
            conn,
            now_ms,
            stale_after_secs.unwrap_or(default_stale_after_secs),
        ),
        DirectoryCardBinding::SourceSummary {
            source,
            stale_after_secs,
            ..
        } => build_source_summary_card(
            conn,
            source,
            now_ms,
            stale_after_secs.unwrap_or(default_stale_after_secs),
        ),
        DirectoryCardBinding::ExecutorItem {
            source,
            external_id,
            fields,
            stale_after_secs,
            ..
        } => build_executor_item_card(
            conn,
            source,
            external_id,
            fields,
            now_ms,
            stale_after_secs.unwrap_or(default_stale_after_secs),
            has_refs,
            has_facts,
        ),
    }
}

pub(super) fn has_table(conn: &Connection, name: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        [name],
        |row| row.get(0),
    )?)
}

fn build_catalog_summary_card(
    conn: &Connection,
    now_ms: i64,
    stale_after_secs: u64,
) -> Result<DirectoryOverlayCard> {
    let (items, sources, last_synced): (i64, i64, Option<i64>) = conn.query_row(
        "SELECT
             (SELECT COUNT(*) FROM items WHERE status = 'active'),
             (SELECT COUNT(*) FROM sources),
             (SELECT MAX(last_synced_at_ms) FROM sources)",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let (status, tone, updated) = freshness(last_synced, now_ms, stale_after_secs);
    if tone == "offline" {
        return Ok(DirectoryOverlay::offline_card());
    }
    let mut fields = vec![
        ["Items".into(), items.to_string()],
        ["Sources".into(), sources.to_string()],
    ];
    if let Some(age) = updated {
        fields.push(["Updated".into(), age]);
    }
    Ok(DirectoryOverlayCard {
        status: status.into(),
        tone: tone.into(),
        fields,
        executor_ref: None,
    })
}

fn build_source_summary_card(
    conn: &Connection,
    source_name: &str,
    now_ms: i64,
    stale_after_secs: u64,
) -> Result<DirectoryOverlayCard> {
    let row: Option<(i64, Option<i64>)> = conn
        .query_row(
            "SELECT
                 (SELECT COUNT(*) FROM items i WHERE i.source_id = s.id AND i.status = 'active'),
                 s.last_synced_at_ms
             FROM sources s
             WHERE s.name = ?1",
            [source_name],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((items, last_synced)) = row else {
        return Ok(DirectoryOverlay::offline_card());
    };
    let (status, tone, updated) = freshness(last_synced, now_ms, stale_after_secs);
    if tone == "offline" {
        return Ok(DirectoryOverlay::offline_card());
    }
    let mut fields = vec![["Items".into(), items.to_string()]];
    if let Some(age) = updated {
        fields.push(["Updated".into(), age]);
    }
    Ok(DirectoryOverlayCard {
        status: status.into(),
        tone: tone.into(),
        fields,
        executor_ref: None,
    })
}

#[allow(clippy::too_many_arguments)]
fn build_executor_item_card(
    conn: &Connection,
    source_name: &str,
    external_id: &str,
    wanted_fields: &[String],
    now_ms: i64,
    stale_after_secs: u64,
    has_refs: bool,
    has_facts: bool,
) -> Result<DirectoryOverlayCard> {
    if !has_refs {
        return Ok(DirectoryOverlay::offline_card());
    }
    let found: Option<(i64, String, String, i64, Option<i64>)> = conn
        .query_row(
            "SELECT i.id, r.app, r.external_id, i.last_seen_at_ms, s.last_synced_at_ms
             FROM items i
             JOIN sources s ON s.id = i.source_id
             JOIN executor_refs r ON r.item_id = i.id
             WHERE s.name = ?1
               AND i.status = 'active'
               AND r.external_id = ?2
             LIMIT 1",
            params![source_name, external_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;
    let Some((item_id, app, ext_id, last_seen_ms, source_synced_ms)) = found else {
        return Ok(DirectoryOverlay::offline_card());
    };
    let (mut status, mut tone, updated) = freshness(Some(last_seen_ms), now_ms, stale_after_secs);
    if tone == "offline" {
        return Ok(DirectoryOverlay::offline_card());
    }
    // If a newer Sync ran for this Source without observing this Item (uncertain absence),
    // never present its older facts as freshly Synced.
    if source_synced_ms.is_some_and(|synced| last_seen_ms < synced) {
        status = "Stale";
        tone = "warn";
    }

    let stored: Vec<(String, String)> = if has_facts {
        conn.query_row(
            "SELECT facts_json FROM executor_facts WHERE item_id = ?1",
            [item_id],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
    } else {
        Vec::new()
    };

    let mut fields: Vec<[String; 2]> = Vec::new();
    if wanted_fields.is_empty() {
        for (k, v) in stored.into_iter().take(3) {
            fields.push([k, v]);
        }
    } else {
        for label in wanted_fields {
            if fields.len() == 3 {
                break;
            }
            if let Some((k, v)) = stored.iter().find(|(k, _)| k.eq_ignore_ascii_case(label)) {
                fields.push([k.clone(), v.clone()]);
            }
        }
    }
    if let Some(age) = updated {
        fields.push(["Updated".into(), age]);
    }

    Ok(DirectoryOverlayCard {
        status: status.into(),
        tone: tone.into(),
        fields,
        executor_ref: Some(format!("{app}:{ext_id}")),
    })
}
