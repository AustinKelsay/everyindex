//! Inspect the schema locally. Ignore prose, examples, defaults and external references.
use super::{identifier, select_fields};
use serde_json::{Map, Value, json};
use std::collections::{HashSet, VecDeque};

fn resolve<'a>(root: &'a Value, node: &'a Value) -> Option<&'a Value> {
    match node.get("$ref") {
        Some(reference) => root.pointer(reference.as_str()?.strip_prefix('#')?),
        None => Some(node),
    }
}

fn scalar(node: &Value) -> bool {
    let allowed = |v: &Value| {
        matches!(
            v.as_str(),
            Some("string" | "integer" | "number" | "boolean" | "null")
        )
    };
    allowed(&node["type"])
        || node["type"]
            .as_array()
            .is_some_and(|types| !types.is_empty() && types.iter().all(allowed))
}

fn projection(root: &Value, row: &Value, collection: &str) -> Option<(String, Vec<String>)> {
    let props = resolve(root, row)?["properties"].as_object()?;
    let columns = props.iter().filter_map(|(key, col)| {
        let col = resolve(root, col)?;
        (scalar(col) || (key == "author" && scalar(&col["properties"]["name"])))
            .then_some(key.as_str())
    });
    let (id, fields) = select_fields(collection, columns)?;
    let paths = fields
        .into_iter()
        .map(|key| {
            if key == "author" && resolve(root, &props[key]).is_some_and(|v| !scalar(v)) {
                "/author/name".to_owned()
            } else {
                format!("/{key}")
            }
        })
        .collect();
    Some((format!("/{id}"), paths))
}

fn pagination(mapping: &mut Value, input: &Value, output: &Value, supplied: &Map<String, Value>) {
    let props = &output["properties"];
    // A bare "count" can be the length of this page. Only propose an
    // explicit total before letting Sync retire absent Items.
    for key in ["total", "totalCount", "total_count"] {
        if matches!(props[key]["type"].as_str(), Some("number" | "integer")) {
            mapping["total"] = json!(format!("/{key}"));
            break;
        }
    }
    for (next, param) in [
        ("nextCursor", "cursor"),
        ("next_cursor", "cursor"),
        ("nextPageToken", "pageToken"),
        ("next_page_token", "page_token"),
        ("next", "after"),
        ("next", "cursor"),
    ] {
        if props.get(next).is_some()
            && input["properties"].get(param).is_some()
            && !supplied.contains_key(param)
        {
            mapping["cursor"] = json!({"next":format!("/{next}"),"param":param});
            break;
        }
    }
}

// A tool may return several collections. Keep them separate for the Owner to choose.
pub(super) fn mappings(
    app: &str,
    tool: &Value,
    schema: &Value,
    input: &Map<String, Value>,
) -> Vec<Value> {
    let mut pending = VecDeque::from([(String::new(), schema)]);
    let mut visited = HashSet::new();
    let mut mappings = Vec::new();
    while let Some((path, node)) = pending.pop_front() {
        let Some(node) = resolve(schema, node) else {
            continue;
        };
        if !visited.insert(std::ptr::from_ref(node)) {
            continue;
        }
        if let Some(row) = node.get("items") {
            let collection = path.rsplit('/').next().unwrap_or_default();
            if let Some((id, fields)) = projection(schema, row, collection) {
                let mut mapping = json!({"app":app,"tool":tool["tool"],"items":path,"id":id,"fields":fields,"scalar_only":true});
                if !input.is_empty() {
                    mapping["input"] = json!(input);
                }
                pagination(&mut mapping, &tool["inputSchema"], schema, input);
                mappings.push(mapping);
            }
        } else if let Some(props) = node["properties"].as_object() {
            for (key, child) in props {
                if identifier(key) {
                    pending.push_back((format!("{path}/{key}"), child));
                }
            }
        }
    }
    mappings
}

// Keep field names and types only. Use columns shared by all rows on the
// first page, so a missing field cannot break the very first Sync.
pub(super) fn shape(value: &Value) -> Value {
    match value {
        Value::Array(rows) => {
            let Some(first) = rows.first() else {
                return json!({"type":"array"});
            };
            let mut item = shape(first);
            if let Some(props) = item["properties"].as_object_mut() {
                for row in &rows[1..] {
                    props.retain(|key, field| {
                        let Some(other) = row.get(key) else {
                            return false;
                        };
                        if other.is_null() {
                            return !field["properties"].is_object();
                        }
                        if field["type"] == "null" {
                            if other.is_object() {
                                return false;
                            }
                            *field = shape(other);
                        }
                        if field["type"] == "object" {
                            return key == "author"
                                && other.get("name").is_some_and(Value::is_string);
                        }
                        !other.is_array() && !other.is_object()
                    });
                }
            }
            json!({"type":"array","items":item})
        }
        Value::Object(obj) => {
            let properties: Map<_, _> = obj
                .iter()
                .filter(|(key, _)| identifier(key))
                .map(|(key, value)| (key.clone(), shape(value)))
                .collect();
            json!({"type":"object","properties":properties})
        }
        Value::Number(_) => json!({"type":"number"}),
        Value::Bool(_) => json!({"type":"boolean"}),
        Value::String(_) => json!({"type":"string"}),
        Value::Null => json!({"type":"null"}),
    }
}
