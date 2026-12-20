//! Read-only Sources. Connectors scan in place and materialize Items for
//! inspection without changing the Owner's files or app databases.

pub mod apple_mail;
pub mod apple_messages;
pub mod apple_notes;
pub mod apple_photos;
pub mod apple_voice_memos;
pub mod browser;
pub mod calendar;
pub mod contacts;
mod eventkit;
pub(crate) mod ical;
pub mod icloud;
pub mod ignore;
pub mod local;
mod native;
mod participants;
pub mod reminders;
pub use participants::{Participant, ParticipantRole, Participants};
pub(crate) use participants::{name_key, normalize_handle};
pub mod rclone;
mod sqlite_ro;

pub use apple_mail::{
    AppleMailConnector, DiscoveredMailProfile, MAIL_SCHEME, is_mail_message_locator,
    parse_rfc5322_message_id,
};
pub use apple_messages::{AppleMessagesConnector, MESSAGES_SCHEME};
pub use apple_notes::{AppleNotesConnector, NOTES_SCHEME};
pub use apple_photos::{ApplePhotosConnector, PHOTOS_SCHEME};
pub use apple_voice_memos::{AppleVoiceMemosConnector, VOICEMEMOS_SCHEME};
pub use browser::{BROWSER_SCHEME, BrowserConnector, BrowserFamily, DiscoveredBrowserProfile};
pub use calendar::{CALENDAR_SCHEME, CalendarConnector};
pub use contacts::{CONTACTS_SCHEME, ContactsConnector};
pub use icloud::IcloudDriveConnector;
pub use ignore::{
    CACHEDIR_TAG_FILE_NAME, CACHEDIR_TAG_SIGNATURE, DEFAULT_IGNORED_DIRS, EIDXIGNORE_FILE_NAME,
    IgnoreMatcher, MAX_EXCLUDE_PATTERNS_PER_SOURCE, has_valid_cachedir_tag,
    validate_exclude_pattern,
};
pub use local::LocalFolderConnector;
pub use rclone::{RCLONE_SCHEME, RcloneConnector};
pub use reminders::{REMINDERS_SCHEME, RemindersConnector};

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use tempfile::TempDir;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    LocalFolder,
    IcloudDrive,
    ApplePhotos,
    AppleMessages,
    AppleMail,
    Calendar,
    Reminders,
    Contacts,
    AppleNotes,
    AppleVoiceMemos,
    Browser,
    Rclone,
}

impl SourceKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            SourceKind::LocalFolder => "local_folder",
            SourceKind::IcloudDrive => "icloud_drive",
            SourceKind::ApplePhotos => "apple_photos",
            SourceKind::AppleMessages => "apple_messages",
            SourceKind::AppleMail => "apple_mail",
            SourceKind::Calendar => "calendar",
            SourceKind::Reminders => "reminders",
            SourceKind::Contacts => "contacts",
            SourceKind::AppleNotes => "apple_notes",
            SourceKind::AppleVoiceMemos => "apple_voice_memos",
            SourceKind::Browser => "browser",
            SourceKind::Rclone => "rclone",
        }
    }

    pub fn supports_excludes(&self) -> bool {
        matches!(
            self,
            SourceKind::LocalFolder | SourceKind::IcloudDrive | SourceKind::Rclone
        )
    }

    pub fn parse(value: &str) -> Option<Self> {
        let normalized = value.trim().to_ascii_lowercase().replace('-', "_");
        match normalized.as_str() {
            "local" | "local_folder" => Some(SourceKind::LocalFolder),
            "icloud" | "icloud_drive" => Some(SourceKind::IcloudDrive),
            "photos" | "apple_photos" => Some(SourceKind::ApplePhotos),
            "apple_messages" | "messages" | "imessage" => Some(SourceKind::AppleMessages),
            "calendar" | "apple_calendar" | "ics" => Some(SourceKind::Calendar),
            "reminders" | "apple_reminders" | "vtodo" => Some(SourceKind::Reminders),
            "contacts" | "apple_contacts" | "vcard" => Some(SourceKind::Contacts),
            "apple_mail" | "mail" | "thunderbird" | "mbox" | "maildir" => {
                Some(SourceKind::AppleMail)
            }
            "apple_notes" | "notes" => Some(SourceKind::AppleNotes),
            "apple_voice_memos" | "voice_memos" | "voicememos" => Some(SourceKind::AppleVoiceMemos),
            "browser" | "safari" | "ardia" | "arc" | "dia" | "chrome" | "google_chrome"
            | "brave" | "edge" | "microsoft_edge" | "vivaldi" | "chromium" | "firefox" | "zen" => {
                Some(SourceKind::Browser)
            }
            "rclone" => Some(SourceKind::Rclone),
            _ => None,
        }
    }
}

impl<'de> Deserialize<'de> for SourceKind {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Self::parse(&value).ok_or_else(|| serde::de::Error::custom("unknown Source kind"))
    }
}

impl fmt::Display for SourceKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemMediaKind {
    Text,
    Pdf,
    Image,
    Video,
    Audio,
}

impl ItemMediaKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ItemMediaKind::Text => "text",
            ItemMediaKind::Pdf => "pdf",
            ItemMediaKind::Image => "image",
            ItemMediaKind::Video => "video",
            ItemMediaKind::Audio => "audio",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "text" => Some(ItemMediaKind::Text),
            "pdf" => Some(ItemMediaKind::Pdf),
            "image" => Some(ItemMediaKind::Image),
            "video" => Some(ItemMediaKind::Video),
            "audio" => Some(ItemMediaKind::Audio),
            _ => None,
        }
    }
}

impl fmt::Display for ItemMediaKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Rich structured Office, ebook, and saved web page formats classified under
/// [`ItemMediaKind::Text`] (ADRs 0020, 0029, 0031).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DocumentFormat {
    Docx,
    Xlsx,
    Pptx,
    Odt,
    Ods,
    Odp,
    Epub,
    Rtf,
    Html,
    Mhtml,
    WebArchive,
}

impl DocumentFormat {
    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "docx" => Some(Self::Docx),
            "xlsx" => Some(Self::Xlsx),
            "pptx" => Some(Self::Pptx),
            "odt" => Some(Self::Odt),
            "ods" => Some(Self::Ods),
            "odp" => Some(Self::Odp),
            "epub" => Some(Self::Epub),
            "rtf" => Some(Self::Rtf),
            "html" | "htm" => Some(Self::Html),
            "mhtml" | "mht" => Some(Self::Mhtml),
            "webarchive" => Some(Self::WebArchive),
            _ => None,
        }
    }

    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?;
        Self::from_extension(ext)
    }

    pub fn from_mime(mime: &str) -> Option<Self> {
        let lower = mime.trim().to_ascii_lowercase();
        let base = lower.split(';').next().unwrap_or(&lower).trim();
        match base {
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => {
                Some(Self::Docx)
            }
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => Some(Self::Xlsx),
            "application/vnd.openxmlformats-officedocument.presentationml.presentation" => {
                Some(Self::Pptx)
            }
            "application/vnd.oasis.opendocument.text" => Some(Self::Odt),
            "application/vnd.oasis.opendocument.spreadsheet" => Some(Self::Ods),
            "application/vnd.oasis.opendocument.presentation" => Some(Self::Odp),
            "application/epub+zip" => Some(Self::Epub),
            "application/rtf" | "text/rtf" => Some(Self::Rtf),
            "text/html" | "application/xhtml+xml" => Some(Self::Html),
            "application/x-mimearchive" | "multipart/related" => Some(Self::Mhtml),
            "application/x-webarchive" => Some(Self::WebArchive),
            _ => None,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Docx => "docx",
            Self::Xlsx => "xlsx",
            Self::Pptx => "pptx",
            Self::Odt => "odt",
            Self::Ods => "ods",
            Self::Odp => "odp",
            Self::Epub => "epub",
            Self::Rtf => "rtf",
            Self::Html => "html",
            Self::Mhtml => "mhtml",
            Self::WebArchive => "webarchive",
        }
    }
}

/// Returns `true` when `path` carries an explicit plain-text extension that must always be read
/// literally rather than sniffed as a rich document container.
pub fn is_explicit_plain_text_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "txt" | "md" | "markdown" | "csv" | "json" | "toml" | "yaml" | "yml" | "log" | "rst"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    Active,
    Stale,
}

impl ItemStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            ItemStatus::Active => "active",
            ItemStatus::Stale => "stale",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "active" => Some(ItemStatus::Active),
            "stale" => Some(ItemStatus::Stale),
            _ => None,
        }
    }
}

impl fmt::Display for ItemStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub id: i64,
    pub name: String,
    pub kind: SourceKind,
    pub root_locator: String,
    pub created_at_ms: i64,
    pub last_synced_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_patterns: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedItem {
    pub locator: String,
    pub relative_path: String,
    pub media_kind: ItemMediaKind,
    pub size_bytes: u64,
    pub modified_ns: i64,
    /// True for evicted/dataless cloud-only placeholders that must never be bulk-downloaded.
    pub cloud_only: bool,
    /// Optional lightweight metadata text (e.g. cloud-only placeholder details or Apple Photos metadata).
    pub metadata_note: Option<String>,
    /// Optional deterministic hash/fingerprint computed without downloading remote bytes.
    pub content_hash_hint: Option<String>,
    /// Only a still preview image is local (an Apple Photos video whose original is in iCloud):
    /// `materialize` returns that image, Interpreters treat it as an Image, and the Item keeps
    /// its own `media_kind`.
    pub still_preview: bool,
    /// Optional rich document format identified by Connector metadata (such as `rclone` MIME type)
    /// when `relative_path` carries no explicit extension.
    pub document_format: Option<DocumentFormat>,
}

impl ScannedItem {
    /// The view Interpreters work from: a still preview is interpreted as an Image.
    pub fn for_interpretation(&self) -> ScannedItem {
        let mut view = self.clone();
        if self.still_preview {
            view.media_kind = ItemMediaKind::Image;
        }
        view
    }
}

/// True when `path` has a still-image extension (used for video Items whose only local media
/// is a preview image).
pub fn is_still_image_path(path: &Path) -> bool {
    const IMAGE_EXTS: &[&str] = &[
        "jpg", "jpeg", "png", "heic", "heif", "webp", "gif", "bmp", "tif", "tiff",
    ];
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| IMAGE_EXTS.iter().any(|c| ext.eq_ignore_ascii_case(c)))
}

/// Guard holding a local path for an Item so Interpreters and `peek` can inspect cloud Items
/// without hoarding local copies (ADR 0002).
///
/// - `Borrowed`: points directly at an existing local file (never deleted on drop).
/// - `Temporary`: points at a file fetched into an owned `TempDir` that is automatically deleted on drop.
#[derive(Debug)]
pub struct MaterializedItem {
    path: PathBuf,
    temp_guard: Option<TempDir>,
}

impl MaterializedItem {
    pub fn borrowed(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            temp_guard: None,
        }
    }

    pub fn temporary(path: PathBuf, temp_dir: TempDir) -> Self {
        Self {
            path,
            temp_guard: Some(temp_dir),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_temporary(&self) -> bool {
        self.temp_guard.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanError {
    pub locator: String,
    pub message: String,
}

#[derive(Debug, Error)]
pub enum ConnectorError {
    #[error("io error while accessing source: {0}")]
    Io(#[from] std::io::Error),
    #[error("walkdir error: {0}")]
    Walk(#[from] walkdir::Error),
    #[error("source root does not exist or is not valid: {0}")]
    InvalidRoot(String),
    #[error("source item does not exist: {0}")]
    SourceMissing(String),
    #[error("item is cloud-only and not downloaded locally (refusing automatic download): {0}")]
    CloudOnlyItem(String),
    #[error("invalid locator: {0}")]
    InvalidLocator(String),
    #[error("external connector command '{command}' failed: {message}")]
    CommandFailed { command: String, message: String },
    #[error("Apple Calendar access is {}. {}", .0.as_str(), calendar::ACCESS_HINT)]
    CalendarAccess(calendar::Authorization),
    #[error("Apple Reminders access is {}. {}", .0.as_str(), reminders::ACCESS_HINT)]
    RemindersAccess(reminders::Authorization),
    #[error("Apple Contacts access is {}. {}", .0.as_str(), contacts::ACCESS_HINT)]
    ContactsAccess(contacts::Authorization),
    #[error("connector database error: {0}")]
    Database(String),
}

/// Read-only Source access: scan and temporary materialization only (ADR 0011).
pub trait Connector {
    fn kind(&self) -> SourceKind;
    fn scan(&self) -> Result<Vec<ScannedItem>, ConnectorError>;
    /// Lists Items while collecting per-entry walk/metadata errors instead of aborting the scan.
    fn scan_with_errors(&self) -> Result<(Vec<ScannedItem>, Vec<ScanError>), ConnectorError> {
        Ok((self.scan()?, Vec::new()))
    }
    fn materialize(&self, locator: &str) -> Result<MaterializedItem, ConnectorError>;
    /// Materializes a lightweight local preview suitable for bounded thumbnail inspection (e.g.,
    /// visual reranking) when the Source already keeps a local JPEG preview on disk (ADR 0002).
    /// Defaults to [`Self::materialize`].
    fn materialize_preview(&self, locator: &str) -> Result<MaterializedItem, ConnectorError> {
        self.materialize(locator)
    }
    /// Structured authors, addressees and members keyed by scanned locator.
    fn participants(&self) -> Result<Participants, ConnectorError> {
        Ok(HashMap::new())
    }
    /// Media facts this Connector knows without opening any file, keyed by locator. Used by
    /// the `media_facts` stage before it probes local files; most Connectors know none.
    fn media_hints(&self) -> Result<HashMap<String, MediaHints>, ConnectorError> {
        Ok(HashMap::new())
    }
    /// Verified RFC 5322 `Message-ID`s extracted from outer Mail headers, keyed by message locator.
    fn message_ids(&self) -> Result<HashMap<String, String>, ConnectorError> {
        Ok(HashMap::new())
    }
    /// Optional legacy content hashes (e.g. pre-sanitization v6 Mail fingerprints) keyed by
    /// locator so unchanged Items can backfill metadata without replacing Interpretations.
    fn legacy_content_hashes(&self) -> Result<HashMap<String, String>, ConnectorError> {
        Ok(HashMap::new())
    }
}

/// Media facts a Connector can report from its own metadata (Apple Photos keeps them in
/// `Photos.sqlite`, so they cover iCloud-only Items as well).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MediaHints {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration_ms: Option<i64>,
    /// Original capture timestamp (Unix epoch nanoseconds), when known.
    pub captured_at_ns: Option<i64>,
    /// WGS-84 latitude in degrees (`-90.0..=90.0`), when known.
    pub latitude: Option<f64>,
    /// WGS-84 longitude in degrees (`-180.0..=180.0`), when known.
    pub longitude: Option<f64>,
    /// Offline-resolved human-readable place name (e.g. `"Austin, Texas, United States"`).
    pub place_name: Option<String>,
}
