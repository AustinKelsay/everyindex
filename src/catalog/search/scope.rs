//! Constraints shared by all candidate producers, before ranking or limiting.
use super::SearchQuery;
use crate::connector::SourceKind;
use rusqlite::types::Value;

#[derive(Clone, Copy)]
pub(super) struct SearchScope<'a> {
    source: Option<&'a str>,
    kinds: &'a [SourceKind],
}

impl SearchQuery {
    pub(super) fn scope(&self) -> SearchScope<'_> {
        SearchScope {
            source: self.source.as_deref(),
            kinds: &self.source_kinds,
        }
    }
}

impl<'a> SearchScope<'a> {
    pub(super) fn named(source: Option<&'a str>) -> Self {
        Self { source, kinds: &[] }
    }

    /// SQL over the joined `items` and `sources` tables. Append bindings in
    /// statement order, including any parameters preceding this predicate.
    pub(super) fn predicate(self, bound: &mut Vec<Value>) -> String {
        let mut sql = String::from("items.status = 'active'");
        if let Some(name) = self.source {
            sql.push_str(" AND sources.name = ?");
            bound.push(name.to_owned().into());
        }
        if !self.kinds.is_empty() {
            let placeholders = vec!["?"; self.kinds.len()].join(", ");
            sql.push_str(&format!(" AND sources.kind IN ({placeholders})"));
            bound.extend(self.kinds.iter().map(|kind| Value::Text(kind.to_string())));
        }
        sql
    }
}
