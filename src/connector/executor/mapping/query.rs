use super::{
    App, Inventory, LocalFolderConnector, Result, Session, failed, format_text, identifier, insert,
    native, raw_id_string,
};
use crate::connector::{ItemMediaKind, ScannedItem};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashSet},
    rc::Rc,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Query {
    pub app: String,
    tool: String,
    #[serde(default)]
    input: Map<String, Value>,
    #[serde(default)]
    items: String,
    id: String,
    fields: Vec<String>,
    #[serde(default)]
    facts: BTreeMap<String, String>,
    #[serde(default)]
    scalar_only: bool,
    cursor: Option<Cursor>,
    total: Option<String>,
    detail: Option<Detail>,
    document_tool: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    next: String,
    param: String,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Detail {
    tool: String,
    #[serde(default)]
    input: Map<String, Value>,
    param: String,
    id: String,
    fields: Vec<String>,
    #[serde(default)]
    defer: bool,
}

fn safe_segment(s: &str) -> bool {
    identifier(s) && !matches!(s, "__proto__" | "prototype" | "constructor")
}

pub(super) fn path(app: &App, name: &str) -> String {
    let mut path = String::from("tools");
    for part in std::iter::once(app.slug.as_str()).chain(name.split('.')) {
        if part.contains('-') || part.starts_with(|c: char| c.is_ascii_digit()) {
            path.push_str(&format!("[{part:?}]"));
        } else {
            path.push('.');
            path.push_str(part);
        }
    }
    path
}

#[derive(Deserialize)]
struct Listing {
    items: Vec<Value>,
    next: Option<String>,
}

// Executor's search/describe surface does not attest that an operation is a
// query. Only accept unambiguous catalog entries for this specific app.
pub(super) fn reads(session: &mut Session, app: &App) -> Result<Vec<Value>> {
    let deployment = app
        .host_deployment
        .as_ref()
        .or(app.active_deployment.as_ref())
        .ok_or_else(|| failed("Executor app has no active deployment"))?;
    let mut request = json!({"query":{"app":app.id}});
    let mut cursors = HashSet::new();
    let mut names = HashSet::new();
    let mut reads = Vec::new();
    loop {
        let page: Listing = session
            .call("tools.executor.tools.list", request.clone())
            .map_err(|_| failed(
                "Executor could not confirm read-only tools for this app. For apps with local tables try executor discover APP --tables.",
            ))?;
        for item in page.items {
            let name = item["name"]
                .as_str()
                .ok_or_else(|| failed("invalid Executor tool metadata"))?;
            if item["app"] != app.id || !names.insert(name.to_owned()) {
                return Err(failed("ambiguous Executor tool metadata"));
            }
            if item["deployment"] == *deployment
                && item["readOnly"] == true
                && item["kindConfirmed"] == true
                && item["annotations"]["destructiveHint"] != true
                && item["annotations"]["readOnlyHint"] != false
                && name.split('.').all(safe_segment)
                && safe_segment(&app.slug)
            {
                reads.push(json!({
                    "tool":name, "description":item["description"],
                    "inputSchema":item["inputSchema"], "outputSchema":item["outputSchema"]
                }));
            }
        }
        let Some(next) = page.next else {
            return Ok(reads);
        };
        if next.is_empty() || !cursors.insert(next.clone()) {
            return Err(failed("invalid Executor metadata cursor"));
        }
        request["query"]["cursor"] = json!(next);
    }
}

fn field<'a>(v: &'a Value, pointer: &str) -> Result<&'a Value> {
    v.pointer(pointer)
        .ok_or_else(|| failed("mapped field missing in Executor response"))
}

fn selected<'a>(v: &'a Value, pointers: &[String]) -> Result<Vec<&'a Value>> {
    pointers.iter().map(|p| field(v, p)).collect()
}

pub(super) fn check_response(value: &Value) -> Result<()> {
    if value["truncated"] == true
        || value["incompleteSearch"] == true
        || value["ok"] == false
        || !value["error"].is_null()
        || !(value["errors"].is_null() || value["errors"] == json!([]))
    {
        return Err(failed("Executor returned partial data or errors"));
    }
    Ok(())
}

impl Query {
    pub fn validate(&self, session: &mut Session, app: &App) -> Result<()> {
        let pointers = std::iter::once(&self.id)
            .chain([&self.items])
            .chain(&self.fields)
            .chain(self.facts.values())
            .chain(self.total.iter())
            .chain(self.cursor.iter().map(|c| &c.next))
            .chain(
                self.detail
                    .iter()
                    .flat_map(|d| std::iter::once(&d.id).chain(&d.fields)),
            );
        if pointers
            .into_iter()
            .any(|s| !s.is_empty() && !s.starts_with('/'))
            || self.facts.keys().any(|k| k.trim().is_empty())
            || self.facts.values().any(|v| v.is_empty())
            || self.fields.is_empty() && self.detail.is_none()
            || self
                .cursor
                .as_ref()
                .is_some_and(|c| c.param.is_empty() || self.input.contains_key(&c.param))
            || self.detail.as_ref().is_some_and(|d| {
                d.fields.is_empty() || d.param.is_empty() || d.input.contains_key(&d.param)
            })
        {
            return Err(failed(
                "invalid mapping fields, JSON pointers or input parameters",
            ));
        }
        if self.document_tool.is_some()
            && (self.detail.is_some()
                || self.id != "/id"
                || self.fields != ["/name"]
                || !self.input.get("account").is_some_and(Value::is_string))
        {
            return Err(failed("Invalid document mapping"));
        }
        let reads = reads(session, app)?;
        for name in std::iter::once(&self.tool)
            .chain(self.detail.iter().map(|d| &d.tool))
            .chain(&self.document_tool)
        {
            if !reads.iter().any(|r| r["tool"] == *name) {
                return Err(failed(
                    "Executor did not confirm this tool as a read-only query",
                ));
            }
        }
        Ok(())
    }

    fn extract_facts(&self, row: &Value) -> Result<Vec<(String, String)>> {
        let mut facts = Vec::with_capacity(self.facts.len());
        for (label, pointer) in &self.facts {
            let val = field(row, pointer)?;
            if val.is_null() {
                continue;
            }
            if val.is_object() || val.is_array() {
                return Err(failed(
                    "Directory facts must be scalar values. Review the mapping again.",
                ));
            }
            let text = val
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| val.to_string());
            if !text.trim().is_empty() {
                facts.push((label.clone(), text));
            }
        }
        Ok(facts)
    }

    pub fn load(&self, mut session: Session, app: &App, root: &str) -> Result<Inventory> {
        self.validate(&mut session, app)?;
        let session = Rc::new(RefCell::new(session));
        let documents = self.document_tool.as_ref().map(|tool| {
            super::document::Reader::new(
                session.clone(),
                app.slug.clone(),
                path(app, tool),
                self.input["account"].clone(),
            )
        });
        let mut input = Value::Object(self.input.clone());
        let mut inventory = Inventory::default();
        let mut cursors = HashSet::new();
        let mut count = 0;
        let mut expected = None;
        loop {
            let page: Value = session
                .borrow_mut()
                .call(&path(app, &self.tool), input.clone())?;
            check_response(&page)?;
            if let Some(total) = &self.total {
                let n = field(&page, total)?
                    .as_u64()
                    .ok_or_else(|| failed("invalid mapped total"))?;
                if expected.replace(n).is_some_and(|last| last != n) {
                    return Err(failed("mapped total changed during Sync"));
                }
            }
            let rows = field(&page, &self.items)?
                .as_array()
                .ok_or_else(|| failed("expected an array of mapped Items"))?;
            for row in rows {
                let id = field(row, &self.id)?;
                let mut fields = selected(row, &self.fields)?;
                if self.scalar_only && fields.iter().any(|v| v.is_object() || v.is_array()) {
                    return Err(failed(
                        "An approved scalar field became a collection. Review the mapping again.",
                    ));
                }
                if let Some(d) = &self.detail
                    && d.defer
                {
                    super::validate_id(id)?;
                    let raw_id = raw_id_string(id);
                    let locator =
                        format!("{root}/{}", LocalFolderConnector::hash_str(&id.to_string()));
                    if inventory.contains(&locator) || inventory.has_executor_ref_id(&raw_id) {
                        return Err(failed("duplicate mapped Item ID"));
                    }
                    let relative_path = if fields.is_empty() {
                        String::new()
                    } else {
                        format_text(fields.clone())
                            .map(|(name, _)| name)
                            .unwrap_or_default()
                    };
                    let had_list_title = !relative_path.is_empty();
                    let list_values: Vec<Value> = fields.into_iter().cloned().collect();
                    let session = session.clone();
                    let detail_path = path(app, &d.tool);
                    let detail_cfg = d.clone();
                    let item_id = id.clone();
                    let scalar_only = self.scalar_only;
                    let item = ScannedItem {
                        locator,
                        relative_path,
                        media_kind: ItemMediaKind::Text,
                        size_bytes: 0,
                        modified_ns: 0,
                        content_hash_hint: None,
                        metadata_note: None,
                        cloud_only: false,
                        still_preview: false,
                        document_format: None,
                    };
                    inventory.set_executor_ref(item.locator.clone(), app.slug.clone(), raw_id);
                    if !self.facts.is_empty() {
                        inventory
                            .set_executor_facts(item.locator.clone(), self.extract_facts(row)?);
                    }
                    inventory.deferred(item, move || {
                        let mut args = Value::Object(detail_cfg.input.clone());
                        args[&detail_cfg.param] = item_id.clone();
                        let detail: Value = session.borrow_mut().call(&detail_path, args)?;
                        check_response(&detail)?;
                        if field(&detail, &detail_cfg.id)? != &item_id {
                            return Err(failed("mapped detail identity changed during Sync"));
                        }
                        let detail_fields = selected(&detail, &detail_cfg.fields)?;
                        if scalar_only
                            && detail_fields.iter().any(|v| v.is_object() || v.is_array())
                        {
                            return Err(failed(
                                "An approved scalar field became a collection. Review the mapping again.",
                            ));
                        }
                        let mut all: Vec<&Value> = list_values.iter().collect();
                        all.extend(detail_fields);
                        let (name, text) = format_text(all)?;
                        let item = native::temporary("item.txt", text.as_bytes())?;
                        Ok(if !had_list_title {
                            item.with_relative_path(name)
                        } else {
                            item
                        })
                    });
                    count += 1;
                    continue;
                }
                let detail: Value;
                if let Some(d) = &self.detail {
                    super::validate_id(id)?;
                    let mut args = Value::Object(d.input.clone());
                    args[&d.param] = id.clone();
                    detail = session.borrow_mut().call(&path(app, &d.tool), args)?;
                    check_response(&detail)?;
                    if field(&detail, &d.id)? != id {
                        return Err(failed("mapped detail identity changed during Sync"));
                    }
                    fields.extend(selected(&detail, &d.fields)?);
                }
                if self.scalar_only && fields.iter().any(|v| v.is_object() || v.is_array()) {
                    return Err(failed(
                        "An approved scalar field became a collection. Review the mapping again.",
                    ));
                }
                let locator = format!("{root}/{}", LocalFolderConnector::hash_str(&id.to_string()));
                if !self.facts.is_empty() {
                    inventory.set_executor_facts(locator, self.extract_facts(row)?);
                }
                if let Some(reader) = &documents
                    && !field(row, "/document")?.is_null()
                {
                    reader.add(&mut inventory, root, row)?;
                } else {
                    insert(&mut inventory, &app.slug, root, id, fields)?;
                }
                count += 1;
            }
            let Some(cursor) = &self.cursor else { break };
            let next = field(&page, &cursor.next)?;
            if next.is_null() || next == "" {
                break;
            }
            if !(next.is_string() || next.is_number()) || !cursors.insert(next.clone()) {
                return Err(failed("invalid or repeated mapped cursor"));
            }
            input[&cursor.param] = next.clone();
        }
        if let Some(n) = expected {
            if n != count {
                return Err(failed("incomplete mapped listing"));
            }
        } else {
            inventory.uncertain_absence = Some(if self.cursor.is_some() {
                "Reached the end of pagination without an exact total to verify removals."
            } else {
                "The mapping reads a single page without an exact total to verify removals."
            });
        }
        Ok(inventory)
    }
}
