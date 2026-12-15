//! Constraints shared by all candidate producers, before ranking or limiting.
use super::{Catalog, CatalogError, Result, SearchQuery};
use crate::connector::{SourceKind, name_key, normalize_handle};
use rusqlite::types::Value;

#[derive(Clone, Copy)]
pub(super) struct SearchScope<'a> {
    source: Option<&'a str>,
    kinds: &'a [SourceKind],
    from: Option<&'a str>,
    with: Option<&'a str>,
}

impl SearchQuery {
    pub(super) fn scope(&self) -> SearchScope<'_> {
        SearchScope {
            source: self.source.as_deref(),
            kinds: &self.source_kinds,
            from: self.from.as_deref(),
            with: self.with.as_deref(),
        }
    }
}

impl<'a> SearchScope<'a> {
    pub(super) fn named(source: Option<&'a str>) -> Self {
        Self {
            source,
            kinds: &[],
            from: None,
            with: None,
        }
    }

    /// SQL over the joined `items` and `sources` tables. Append bindings in
    /// statement order, including any parameters preceding this predicate.
    pub(super) fn predicate(self, bound: &mut Vec<Value>) -> String {
        let mut sql = String::from("items.status = 'active'");
        self.append_sources(&mut sql, bound);
        if let Some(author) = self.from {
            let roles = if author.trim().eq_ignore_ascii_case("me") {
                "'sender','self'"
            } else {
                "'sender'"
            };
            append_person(&mut sql, bound, author, roles);
        }
        if let Some(person) = self.with {
            append_person(
                &mut sql,
                bound,
                person,
                "'sender','recipient','cc','member'",
            );
        }
        sql
    }

    fn append_sources(self, sql: &mut String, bound: &mut Vec<Value>) {
        if let Some(name) = self.source {
            sql.push_str(" AND sources.name = ?");
            bound.push(name.to_owned().into());
        }
        if !self.kinds.is_empty() {
            let placeholders = vec!["?"; self.kinds.len()].join(", ");
            sql.push_str(&format!(" AND sources.kind IN ({placeholders})"));
            bound.extend(self.kinds.iter().map(|kind| Value::Text(kind.to_string())));
        }
    }
}

/// Keep each role test on the matching observation. Two filters may be
/// satisfied by different participants, but never multiply an Item's score.
/// Resolve directory names only here, across this Catalog's active Contacts
/// regardless of the requested app. The Query log and peer request keep the input.
fn append_person(sql: &mut String, bound: &mut Vec<Value>, value: &str, roles: &str) {
    sql.push_str(&format!(
        " AND EXISTS (
            SELECT 1 FROM item_participants p
            WHERE p.item_id=items.id AND p.role IN ({roles})
              AND p.id IN (
                  WITH named(id) AS (
                      SELECT id FROM item_participants WHERE name_key=?
                      UNION ALL SELECT participant_id FROM participant_words WHERE word=?
                  )
                  SELECT id FROM named
                  UNION ALL SELECT id FROM item_participants WHERE handle=?
                  UNION ALL SELECT id FROM item_participants WHERE handle IN (
                      SELECT c.handle FROM named
                      JOIN item_participants c ON c.id=named.id
                      JOIN items card ON card.id=c.item_id
                      WHERE c.role='contact_identity' AND card.status='active'
                  )
              ))"
    ));
    let name = name_key(value);
    let handle = if name == "me" {
        "me".to_owned()
    } else {
        normalize_handle(value)
    };
    bound.extend([Value::Text(name.clone()), name.into(), handle.into()]);
}

impl Catalog {
    /// A read-only v5 peer cannot upgrade. A migrated Source is ready only
    /// once Sync has committed its participant snapshot, even if it was empty.
    pub(crate) fn check_people_scope(&self, query: &SearchQuery) -> Result<()> {
        if !query.has_people() {
            return Ok(());
        }
        if [&query.from, &query.with]
            .into_iter()
            .flatten()
            .any(|s| s.trim().is_empty())
        {
            return Err(CatalogError::EmptyPerson);
        }
        let version: i64 = self
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version < 6 {
            return Err(CatalogError::PeopleSyncRequired);
        }
        let mut sql = String::from(
            "SELECT EXISTS(SELECT 1 FROM sources
            WHERE sources.kind IN ('apple_mail','apple_messages','calendar')
              AND NOT EXISTS (SELECT 1 FROM participant_coverage WHERE source_id=sources.id)",
        );
        let mut bound = Vec::new();
        query.scope().append_sources(&mut sql, &mut bound);
        sql.push(')');
        if self
            .conn
            .query_row(&sql, rusqlite::params_from_iter(bound), |r| {
                r.get::<_, bool>(0)
            })?
        {
            return Err(CatalogError::PeopleSyncRequired);
        }
        Ok(())
    }
}
