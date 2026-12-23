use super::{App, Inventory, Result, Session, failed, identifier, insert};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Table {
    pub app: String,
    table: String,
    id: String,
    fields: Vec<String>,
    #[serde(default)]
    filter: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
struct Rows {
    columns: Vec<String>,
    rows: Vec<Vec<Value>>,
    truncated: bool,
}

fn select(session: &mut Session, app: &App, sql: &str, params: Vec<Value>) -> Result<Rows> {
    session.call(
        "tools.executor.appRecords.database",
        json!({
            "path":{"app":app.id},"body":{"sql":sql,"params":params}
        }),
    )
}

pub(super) fn discover(session: &mut Session, app: &App) -> Result<Value> {
    let mut tables: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut offset = 0;
    loop {
        let page = select(
            session,
            app,
            "SELECT m.name, p.name FROM sqlite_schema AS m JOIN pragma_table_info(m.name) AS p WHERE m.type = 'table' AND m.name NOT GLOB 'sqlite_*' ORDER BY m.name, p.cid LIMIT 500 OFFSET ?",
            vec![json!(offset)],
        )?;
        let n = page.rows.len();
        for row in page.rows {
            let [Value::String(table), Value::String(column)] = row.as_slice() else {
                return Err(failed("invalid Executor table metadata"));
            };
            tables
                .entry(table.clone())
                .or_default()
                .push(column.clone());
        }
        if !page.truncated && n < 500 {
            break;
        }
        if n == 0 {
            return Err(failed("incomplete Executor table metadata"));
        }
        offset += n;
    }
    Ok(json!(tables))
}

impl Table {
    fn columns(&self) -> impl Iterator<Item = &String> {
        std::iter::once(&self.id).chain(&self.fields)
    }

    pub fn validate(&self, session: &mut Session, app: &App) -> Result<()> {
        if self.fields.is_empty()
            || !identifier(&self.table)
            || !self
                .columns()
                .chain(self.filter.keys())
                .all(|s| identifier(s))
            || self
                .filter
                .values()
                .any(|v| !(v.is_null() || v.is_string() || v.is_number()))
        {
            return Err(failed(
                "expected a table, ID and selected columns with simple names",
            ));
        }
        let tables = discover(session, app)?;
        if !self.columns().chain(self.filter.keys()).all(|c| {
            tables[&self.table]
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v == c))
        }) {
            return Err(failed("mapped table or column missing in Executor"));
        }
        Ok(())
    }

    pub fn load(&self, session: &mut Session, app: &App, root: &str) -> Result<Inventory> {
        self.validate(session, app)?;
        let columns = self
            .columns()
            .map(|s| format!(r#"t."{s}""#))
            .collect::<Vec<_>>()
            .join(", ");
        let predicate = if self.filter.is_empty() {
            String::new()
        } else {
            let terms = self
                .filter
                .keys()
                .map(|key| format!(r#"t."{key}" IS ?"#))
                .collect::<Vec<_>>();
            format!(" WHERE {}", terms.join(" AND "))
        };
        let sql = format!(
            r#"SELECT {columns}, count(*) OVER () FROM "{}" AS t{predicate} ORDER BY 1 LIMIT 500 OFFSET ?"#,
            self.table
        );
        let mut inventory = Inventory::default();
        let mut offset = 0;
        let mut pages = 0usize;
        let mut expected = None;
        loop {
            pages += 1;
            let mut params: Vec<_> = self.filter.values().cloned().collect();
            params.push(json!(offset));
            let page = select(session, app, &sql, params)?;
            let width = self.fields.len() + 2;
            if page.columns.len() != width
                || !self.columns().eq(page.columns.iter().take(width - 1))
            {
                return Err(failed("unexpected Executor columns"));
            }
            if page.rows.is_empty() && (page.truncated || offset > 0) {
                return Err(failed(
                    "incomplete Executor table. Check the selected field sizes.",
                ));
            }
            for row in &page.rows {
                if row.len() != width {
                    return Err(failed("invalid Executor row"));
                }
                let total = row[width - 1]
                    .as_u64()
                    .ok_or_else(|| failed("missing Executor row count"))?;
                if expected.replace(total).is_some_and(|n| n != total) {
                    return Err(failed("Executor row count changed during Sync"));
                }
                insert(
                    &mut inventory,
                    &app.slug,
                    root,
                    &row[0],
                    row[1..width - 1].iter().collect(),
                )?;
            }
            offset += page.rows.len();
            if offset as u64 == expected.unwrap_or_default() && !page.truncated {
                break;
            }
            if offset as u64 >= expected.unwrap_or_default() {
                return Err(failed("inconsistent Executor table size"));
            }
        }
        if pages > 1 {
            inventory.uncertain_absence =
                Some("Paginated Executor table scan spanned multiple queries without a snapshot.");
        }
        Ok(inventory)
    }
}
