//! Connectors provide the read/write boundary for Sources (local folders, cloud drives).

pub mod local;

pub use local::LocalFolderConnector;

use serde::{Deserialize, Serialize};
use std::fmt;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    LocalFolder,
}

impl SourceKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            SourceKind::LocalFolder => "local_folder",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "local_folder" => Some(SourceKind::LocalFolder),
            _ => None,
        }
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedItem {
    pub locator: String,
    pub relative_path: String,
    pub media_kind: ItemMediaKind,
    pub size_bytes: u64,
    pub modified_ns: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSnapshot {
    pub size_bytes: u64,
    pub modified_ns: i64,
    pub content_hash: String,
}

#[derive(Debug, Error)]
pub enum ConnectorError {
    #[error("io error while scanning source: {0}")]
    Io(#[from] std::io::Error),
    #[error("walkdir error: {0}")]
    Walk(#[from] walkdir::Error),
    #[error("source root does not exist or is not a directory: {0}")]
    InvalidRoot(String),
    #[error("source item does not exist on disk: {0}")]
    SourceMissing(String),
    #[error("destination path already exists: {0}")]
    DestinationExists(String),
}

pub trait Connector {
    fn scan(&self) -> Result<Vec<ScannedItem>, ConnectorError>;
}
