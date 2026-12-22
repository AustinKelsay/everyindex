//! Versioned document reads share the MCP connection that verified the listing.
//! Defer reads until materialization so unchanged documents cost no download.
use super::{Inventory, LocalFolderConnector, Result, Session, failed, native, query};
use crate::connector::{DocumentFormat, ItemMediaKind, MaterializedItem, ScannedItem};
use crate::interpreter::document::MAX_DOCUMENT_FILE_BYTES;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{cell::RefCell, fs::File, io::Write, rc::Rc};

#[derive(Clone)]
pub(super) struct Reader {
    session: Rc<RefCell<Session>>,
    app: String,
    tool: String,
    account: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Document {
    id: String,
    name: String,
    version: String,
    modified_time: String,
    size: Option<String>,
    document: String,
}

#[derive(Deserialize)]
struct Part {
    id: String,
    version: String,
    offset: u64,
    total: u64,
    data: String,
}

impl Reader {
    pub(super) fn new(
        session: Rc<RefCell<Session>>,
        app: String,
        tool: String,
        account: Value,
    ) -> Self {
        Self {
            session,
            app,
            tool,
            account,
        }
    }

    pub(super) fn add(&self, inventory: &mut Inventory, root: &str, row: &Value) -> Result<()> {
        let doc: Document =
            serde_json::from_value(row.clone()).map_err(|_| failed("Invalid document metadata"))?;
        let format = DocumentFormat::from_extension(&doc.document);
        if doc.id.trim().is_empty()
            || doc.version.is_empty()
            || doc.name.trim().is_empty()
            || (format.is_none() && !matches!(doc.document.as_str(), "pdf" | "txt"))
        {
            return Err(failed("Invalid document identity or format"));
        }
        let locator = format!(
            "{root}/{}",
            LocalFolderConnector::hash_str(&row["id"].to_string())
        );
        if inventory.contains(&locator) {
            return Err(failed("duplicate mapped Item ID"));
        }
        let mut name = native::component(&doc.name);
        let suffix = format!(".{}", doc.document);
        if !name.to_ascii_lowercase().ends_with(&suffix) {
            name.push_str(&suffix);
        }
        let item = ScannedItem {
            locator,
            relative_path: name,
            media_kind: if doc.document == "pdf" {
                ItemMediaKind::Pdf
            } else {
                ItemMediaKind::Text
            },
            size_bytes: doc
                .size
                .as_deref()
                .unwrap_or("0")
                .parse()
                .map_err(|_| failed("Invalid document size"))?,
            modified_ns: super::super::timestamp(&doc.modified_time)?,
            content_hash_hint: None,
            metadata_note: None,
            cloud_only: false,
            still_preview: false,
            document_format: format,
        };
        let reader = self.clone();
        inventory.set_executor_ref(item.locator.clone(), self.app.clone(), doc.id.clone());
        inventory.deferred(item, move || reader.download(&doc));
        Ok(())
    }

    fn download(&self, doc: &Document) -> Result<MaterializedItem> {
        let dir = native::private_dir()?;
        let path = dir.path().join(format!("item.{}", doc.document));
        let mut file = File::create(&path)?;
        let mut offset = 0u64;
        let mut total = None;
        loop {
            let response: Value = self.session.borrow_mut().call(
                &self.tool,
                json!({
                    "account": self.account, "id": doc.id, "version":doc.version, "offset":offset
                }),
            )?;
            query::check_response(&response)?;
            let part: Part =
                serde_json::from_value(response).map_err(|_| failed("Malformed document chunk"))?;
            if part.id != doc.id
                || part.version != doc.version
                || part.offset != offset
                || total
                    .replace(part.total)
                    .is_some_and(|old| old != part.total)
            {
                return Err(failed("Document identity, version or range changed"));
            }
            if part.total > MAX_DOCUMENT_FILE_BYTES {
                return Err(failed("Document exceeds local extraction limit"));
            }
            let bytes = STANDARD
                .decode(part.data)
                .map_err(|_| failed("Malformed document bytes"))?;
            offset += bytes.len() as u64;
            if offset > part.total || (offset < part.total && bytes.is_empty()) {
                return Err(failed("Invalid document chunk length"));
            }
            file.write_all(&bytes)?;
            if offset == part.total {
                break;
            }
        }
        drop(file);
        Ok(MaterializedItem::temporary(path, dir))
    }
}
