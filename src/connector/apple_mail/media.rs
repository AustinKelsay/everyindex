use super::{
    ConnectorError, IcloudDriveConnector, ItemMediaKind, Message, ParsedMail, Path, ScannedItem,
    WalkDir, native,
};
use sha2::{Digest, Sha256};
use std::time::UNIX_EPOCH;

pub(super) struct Media {
    pub data: Vec<u8>,
    pub extension: String,
    kind: ItemMediaKind,
    name: String,
}

// MIME filenames are display metadata only. Only a known media extension may
// reach a temporary path, even for a part named "../../something.png".
pub(super) fn decode(part: &ParsedMail<'_>) -> Option<Media> {
    if !part.subparts.is_empty() {
        return None;
    }
    let disposition = part.get_content_disposition();
    let filename = disposition
        .params
        .get("filename")
        .or_else(|| part.ctype.params.get("name"));
    let mut name = filename
        .map(|s| native::component(s))
        .unwrap_or_else(|| "attachment".into());
    if native::media_kind(Path::new(&name)).is_none() {
        let ext = if let Some(doc_fmt) =
            crate::connector::DocumentFormat::from_mime(&part.ctype.mimetype)
        {
            doc_fmt.extension()
        } else {
            match part.ctype.mimetype.as_str() {
                "application/pdf" => "pdf",
                "image/jpeg" => "jpg",
                "image/tiff" => "tiff",
                "image/png" => "png",
                "image/heic" => "heic",
                "image/heif" => "heif",
                "image/gif" => "gif",
                "image/webp" => "webp",
                "image/bmp" => "bmp",
                "audio/mpeg" => "mp3",
                "audio/mp4" | "audio/x-m4a" => "m4a",
                "audio/wav" | "audio/x-wav" => "wav",
                "audio/ogg" => "ogg",
                "audio/flac" => "flac",
                "audio/aac" => "aac",
                "video/quicktime" => "mov",
                "video/mp4" => "mp4",
                "video/webm" => "webm",
                "video/x-matroska" => "mkv",
                _ => return None,
            }
        };
        name.push('.');
        name.push_str(ext);
    }
    let kind = native::media_kind(Path::new(&name))?;
    let extension = Path::new(&name).extension()?.to_str()?.to_ascii_lowercase();
    let data = part.get_body_raw().ok()?;
    if data.is_empty() {
        return None;
    }
    Some(Media {
        data,
        extension,
        kind,
        name,
    })
}

impl Message {
    pub(super) fn attachments(
        &self,
        items: &mut Vec<ScannedItem>,
        mail: &ParsedMail<'_>,
        prefix: &str,
        relative: &str,
    ) {
        self.attachments_with_locator(items, mail, |index| {
            format!("{prefix}att/{relative}#{index}")
        });
    }

    pub(super) fn attachments_with_locator(
        &self,
        items: &mut Vec<ScannedItem>,
        mail: &ParsedMail<'_>,
        make_locator: impl Fn(usize) -> String,
    ) {
        // A stable depth-first index includes containers and non-media parts.
        for (index, part) in mail.parts().enumerate() {
            let Some(media) = decode(part) else { continue };
            items.push(ScannedItem {
                locator: make_locator(index),
                relative_path: format!("{}/{}", self.title, media.name),
                media_kind: media.kind,
                size_bytes: media.data.len() as u64,
                modified_ns: self.date.unwrap_or_default(),
                content_hash_hint: Some(format!("{:x}", Sha256::digest(&media.data))),
                cloud_only: false,
                metadata_note: Some(self.headers.clone()),
                still_preview: false,
                document_format: None,
            });
        }
    }

    pub(super) fn sidecars(
        &self,
        items: &mut Vec<ScannedItem>,
        root: &Path,
        prefix: &str,
        relative: &Path,
    ) -> Result<(), ConnectorError> {
        // Messages/42.partial.emlx and Attachments/42/... share a shard.
        let parent = relative.parent().unwrap();
        let shard = if parent.ends_with("Messages") {
            parent.parent().unwrap()
        } else {
            parent
        };
        let stem = relative.file_stem().unwrap().to_str().unwrap();
        let id = stem.strip_suffix(".partial").unwrap_or(stem);
        if matches!(id, "" | "." | "..") {
            return Ok(());
        }
        let Some(folder) = native::local_entry(root, &shard.join("Attachments").join(id))? else {
            return Ok(());
        };
        if !folder.is_dir() {
            return Ok(());
        }
        for entry in WalkDir::new(folder)
            .follow_root_links(false)
            .into_iter()
            .filter_entry(|e| !IcloudDriveConnector::is_cloud_only_path(e.path()))
        {
            let entry = entry?;
            if !entry.file_type().is_file() {
                continue;
            }
            let Some(kind) = native::media_kind(entry.path()) else {
                continue;
            };
            let Some(rel) = entry.path().strip_prefix(root).unwrap().to_str() else {
                continue;
            };
            let meta = entry.metadata()?;
            items.push(ScannedItem {
                locator: format!("{prefix}side/{rel}"),
                relative_path: format!("{}/{}", self.title, entry.file_name().to_string_lossy()),
                media_kind: kind,
                size_bytes: meta.len(),
                modified_ns: meta
                    .modified()?
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos() as i64,
                content_hash_hint: None,
                cloud_only: false,
                metadata_note: Some(self.headers.clone()),
                still_preview: false,
                document_format: None,
            });
        }
        Ok(())
    }
}
