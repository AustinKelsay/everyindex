//! Local, owner-only configuration file (`config.toml`) for `eidx` (ADR 0035).
//!
//! Pure Rust, zero-`unsafe`, zero external TOML dependencies. Parses and writes a
//! strict flat TOML 1.0 subset (`key = "string"` / `'literal'` / `true` / `false`,
//! `#` comments) with bounded reads, symlink/FIFO/world-writable protection, and
//! atomic `0600` writes.

use crate::interpreter::{
    local_model_url, validate_speech_model, validate_tesseract_lang, validate_triage_model,
    validate_visual_model,
};
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// Maximum size accepted for `config.toml` (64 KiB).
pub const MAX_CONFIG_BYTES: usize = 64 * 1024;

/// Supported value type for a [`ConfigKey`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigValueKind {
    Bool,
    String,
}

/// Typed value stored in [`ConfigFile`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigValue {
    Bool(bool),
    String(String),
}

impl ConfigValue {
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            Self::String(_) => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s),
            Self::Bool(_) => None,
        }
    }

    /// Plain display representation suitable for `eidx config get`.
    pub fn to_plain_string(&self) -> String {
        match self {
            Self::Bool(b) => b.to_string(),
            Self::String(s) => s.clone(),
        }
    }

    /// Serialize as a JSON value (`bool` or `string`).
    pub fn to_json_value(&self) -> serde_json::Value {
        match self {
            Self::Bool(b) => serde_json::Value::Bool(*b),
            Self::String(s) => serde_json::Value::String(s.clone()),
        }
    }
}

/// All supported top-level keys in `config.toml` (ADR 0035).
///
/// Shell-command hooks (`clipstral_cmd`, `speech_cmd`, `EIDX_RERANK_CMD`) and
/// peer tokens (`EIDX_PEER_TOKEN`) are intentionally excluded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ConfigKey {
    Catalog,
    Visual,
    Semantic,
    Rerank,
    QueryLog,
    OllamaUrl,
    ClefModel,
    SemanticUrl,
    SemanticModel,
    RerankUrl,
    RerankModel,
    VisualUrl,
    VisualModel,
    SpeechUrl,
    SpeechModel,
    TriageUrl,
    TriageModel,
    WhisperModel,
    WhisperBin,
    TesseractBin,
    TesseractLang,
    RcloneBin,
    ClipstralModel,
    ClipstralPreset,
    ClipstralHelper,
    RerankHelper,
}

impl ConfigKey {
    /// Canonical serialization order for `config.toml` and `eidx config show`.
    pub const ALL: &'static [ConfigKey] = &[
        Self::Catalog,
        Self::Semantic,
        Self::SemanticUrl,
        Self::SemanticModel,
        Self::Rerank,
        Self::RerankUrl,
        Self::RerankModel,
        Self::RerankHelper,
        Self::Visual,
        Self::VisualUrl,
        Self::VisualModel,
        Self::ClipstralModel,
        Self::ClipstralPreset,
        Self::ClipstralHelper,
        Self::SpeechUrl,
        Self::SpeechModel,
        Self::WhisperModel,
        Self::WhisperBin,
        Self::TriageUrl,
        Self::TriageModel,
        Self::OllamaUrl,
        Self::ClefModel,
        Self::TesseractBin,
        Self::TesseractLang,
        Self::RcloneBin,
        Self::QueryLog,
    ];

    /// Canonical snake_case TOML key name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Catalog => "catalog",
            Self::Visual => "visual",
            Self::Semantic => "semantic",
            Self::Rerank => "rerank",
            Self::QueryLog => "query_log",
            Self::OllamaUrl => "ollama_url",
            Self::ClefModel => "clef_model",
            Self::SemanticUrl => "semantic_url",
            Self::SemanticModel => "semantic_model",
            Self::RerankUrl => "rerank_url",
            Self::RerankModel => "rerank_model",
            Self::VisualUrl => "visual_url",
            Self::VisualModel => "visual_model",
            Self::SpeechUrl => "speech_url",
            Self::SpeechModel => "speech_model",
            Self::TriageUrl => "triage_url",
            Self::TriageModel => "triage_model",
            Self::WhisperModel => "whisper_model",
            Self::WhisperBin => "whisper_bin",
            Self::TesseractBin => "tesseract_bin",
            Self::TesseractLang => "tesseract_lang",
            Self::RcloneBin => "rclone_bin",
            Self::ClipstralModel => "clipstral_model",
            Self::ClipstralPreset => "clipstral_preset",
            Self::ClipstralHelper => "clipstral_helper",
            Self::RerankHelper => "rerank_helper",
        }
    }

    /// Look up a key by its exact snake_case name.
    pub fn parse_key(raw: &str) -> Option<Self> {
        match raw {
            "catalog" => Some(Self::Catalog),
            "visual" => Some(Self::Visual),
            "semantic" => Some(Self::Semantic),
            "rerank" => Some(Self::Rerank),
            "query_log" => Some(Self::QueryLog),
            "ollama_url" => Some(Self::OllamaUrl),
            "clef_model" => Some(Self::ClefModel),
            "semantic_url" => Some(Self::SemanticUrl),
            "semantic_model" => Some(Self::SemanticModel),
            "rerank_url" => Some(Self::RerankUrl),
            "rerank_model" => Some(Self::RerankModel),
            "visual_url" => Some(Self::VisualUrl),
            "visual_model" => Some(Self::VisualModel),
            "speech_url" => Some(Self::SpeechUrl),
            "speech_model" => Some(Self::SpeechModel),
            "triage_url" => Some(Self::TriageUrl),
            "triage_model" => Some(Self::TriageModel),
            "whisper_model" => Some(Self::WhisperModel),
            "whisper_bin" => Some(Self::WhisperBin),
            "tesseract_bin" => Some(Self::TesseractBin),
            "tesseract_lang" => Some(Self::TesseractLang),
            "rclone_bin" => Some(Self::RcloneBin),
            "clipstral_model" => Some(Self::ClipstralModel),
            "clipstral_preset" => Some(Self::ClipstralPreset),
            "clipstral_helper" => Some(Self::ClipstralHelper),
            "rerank_helper" => Some(Self::RerankHelper),
            _ => None,
        }
    }

    /// Value type expected for this key.
    pub const fn value_kind(self) -> ConfigValueKind {
        match self {
            Self::Visual | Self::Semantic | Self::Rerank | Self::QueryLog => ConfigValueKind::Bool,
            _ => ConfigValueKind::String,
        }
    }

    /// Whether this key holds a filesystem path eligible for leading `~/` expansion.
    pub const fn is_path(self) -> bool {
        matches!(
            self,
            Self::Catalog
                | Self::WhisperModel
                | Self::WhisperBin
                | Self::TesseractBin
                | Self::RcloneBin
                | Self::ClipstralModel
                | Self::ClipstralHelper
                | Self::RerankHelper
        )
    }

    /// Whether this key holds a loopback HTTP(S) URL.
    pub const fn is_url(self) -> bool {
        matches!(
            self,
            Self::OllamaUrl
                | Self::SemanticUrl
                | Self::RerankUrl
                | Self::VisualUrl
                | Self::SpeechUrl
                | Self::TriageUrl
        )
    }
}

impl fmt::Display for ConfigKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Errors produced when loading, parsing, validating, or saving `config.toml`.
#[derive(Debug)]
pub struct ConfigError {
    category: ConfigErrorCategory,
    message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigErrorCategory {
    NotFound,
    UnsafeFile,
    TooLarge,
    Io,
    InvalidUtf8,
    InvalidSyntaxOrValue,
}

impl ConfigError {
    fn new(category: ConfigErrorCategory, message: impl Into<String>) -> Self {
        Self {
            category,
            message: message.into(),
        }
    }

    pub fn category(&self) -> ConfigErrorCategory {
        self.category
    }

    /// Redacted static summary safe for `eidx doctor` (never leaks paths, URLs, or model names).
    pub const fn redacted_summary(&self) -> &'static str {
        match self.category {
            ConfigErrorCategory::NotFound => "configured file not found",
            ConfigErrorCategory::UnsafeFile => {
                "config file is a symlink, non-regular file, or group/world-writable"
            }
            ConfigErrorCategory::TooLarge => "config file exceeds 64 KiB size limit",
            ConfigErrorCategory::Io => "cannot read config file",
            ConfigErrorCategory::InvalidUtf8 => "config file is not valid UTF-8",
            ConfigErrorCategory::InvalidSyntaxOrValue => "config file has invalid syntax or values",
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ConfigError {}

/// Outcome of loading `config.toml` at CLI startup, retained for `eidx doctor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigLoadStatus {
    Disabled,
    NotPresent,
    Loaded { count: usize },
    Invalid { summary: &'static str },
}

/// Validated, in-memory representation of `config.toml`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ConfigFile {
    values: BTreeMap<ConfigKey, ConfigValue>,
}

impl ConfigFile {
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn get(&self, key: ConfigKey) -> Option<&ConfigValue> {
        self.values.get(&key)
    }

    pub fn get_bool(&self, key: ConfigKey) -> Option<bool> {
        self.values.get(&key).and_then(ConfigValue::as_bool)
    }

    pub fn get_str(&self, key: ConfigKey) -> Option<&str> {
        self.values.get(&key).and_then(ConfigValue::as_str)
    }

    pub fn get_path(&self, key: ConfigKey) -> Option<PathBuf> {
        let raw = self.get_str(key)?;
        if key.is_path() {
            Some(expand_tilde(raw))
        } else {
            Some(PathBuf::from(raw))
        }
    }

    /// Set a validated typed value.
    pub fn set(&mut self, key: ConfigKey, value: ConfigValue) -> Result<(), ConfigError> {
        validate_value(key, &value)?;
        self.values.insert(key, value);
        Ok(())
    }

    /// Parse a CLI string value for `key` (e.g. `eidx config set <key> <value>`), validate, and store it.
    pub fn set_from_cli_str(
        &mut self,
        key: ConfigKey,
        raw: &str,
    ) -> Result<ConfigValue, ConfigError> {
        let value = parse_cli_value(key, raw)?;
        validate_value(key, &value)?;
        self.values.insert(key, value.clone());
        Ok(value)
    }

    /// Remove `key` if present, returning whether it existed.
    pub fn unset(&mut self, key: ConfigKey) -> bool {
        self.values.remove(&key).is_some()
    }

    /// Iterate configured `(key, value)` pairs in canonical order.
    pub fn iter_canonical(&self) -> impl Iterator<Item = (ConfigKey, &ConfigValue)> {
        ConfigKey::ALL
            .iter()
            .filter_map(|&k| self.values.get(&k).map(|v| (k, v)))
    }

    /// Serialize to canonical flat TOML 1.0.
    pub fn to_toml(&self) -> String {
        let mut out = String::new();
        for (key, value) in self.iter_canonical() {
            out.push_str(key.as_str());
            out.push_str(" = ");
            match value {
                ConfigValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
                ConfigValue::String(s) => write_toml_basic_string(&mut out, s),
            }
            out.push('\n');
        }
        out
    }

    /// Serialize as a JSON map of canonical key names to typed values.
    pub fn to_json_map(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut map = serde_json::Map::new();
        for (key, value) in self.iter_canonical() {
            map.insert(key.as_str().to_string(), value.to_json_value());
        }
        map
    }

    /// Parse and validate a flat TOML 1.0 string.
    pub fn parse_toml(input: &str) -> Result<Self, ConfigError> {
        if input.starts_with('\u{FEFF}') {
            return Err(ConfigError::new(
                ConfigErrorCategory::InvalidSyntaxOrValue,
                "config.toml line 1: unexpected UTF-8 BOM; save as UTF-8 without BOM",
            ));
        }
        let mut cfg = Self::default();
        let mut seen = HashSet::new();

        for (idx, raw_line) in input.lines().enumerate() {
            let line_no = idx + 1;
            if raw_line.contains('\r') {
                return Err(ConfigError::new(
                    ConfigErrorCategory::InvalidSyntaxOrValue,
                    format!("config.toml line {line_no}: unexpected carriage return"),
                ));
            }
            let trimmed = raw_line.trim_start_matches([' ', '\t']);
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.starts_with('#') {
                validate_comment(trimmed, line_no)?;
                continue;
            }
            if trimmed.starts_with('[') {
                return Err(ConfigError::new(
                    ConfigErrorCategory::InvalidSyntaxOrValue,
                    format!(
                        "config.toml line {line_no}: section headers are not supported; use flat top-level keys (e.g. semantic_url = \"http://127.0.0.1:8080\")"
                    ),
                ));
            }
            let Some((raw_key, raw_rhs)) = trimmed.split_once('=') else {
                return Err(ConfigError::new(
                    ConfigErrorCategory::InvalidSyntaxOrValue,
                    format!("config.toml line {line_no}: expected 'key = value'"),
                ));
            };
            let key_str = raw_key.trim_end_matches([' ', '\t']);
            if key_str.is_empty() {
                return Err(ConfigError::new(
                    ConfigErrorCategory::InvalidSyntaxOrValue,
                    format!("config.toml line {line_no}: missing key before '='"),
                ));
            }
            let key = ConfigKey::parse_key(key_str).ok_or_else(|| {
                ConfigError::new(
                    ConfigErrorCategory::InvalidSyntaxOrValue,
                    format!("config.toml line {line_no}: unknown config key '{key_str}'"),
                )
            })?;
            if !seen.insert(key) {
                return Err(ConfigError::new(
                    ConfigErrorCategory::InvalidSyntaxOrValue,
                    format!("config.toml line {line_no}: duplicate config key '{key}'"),
                ));
            }
            let rhs = raw_rhs.trim_start_matches([' ', '\t']);
            let value = parse_toml_value(key, rhs, line_no)?;
            validate_value(key, &value).map_err(|err| {
                ConfigError::new(
                    ConfigErrorCategory::InvalidSyntaxOrValue,
                    format!("config.toml line {line_no}: {err}"),
                )
            })?;
            cfg.values.insert(key, value);
        }

        Ok(cfg)
    }

    /// Load and validate `config.toml` from `path`.
    ///
    /// Returns `Ok(None)` when the file does not exist (`ENOENT`). Rejects symlinks,
    /// non-regular files, world-writable files (Unix), oversized files (> 64 KiB),
    /// invalid UTF-8, syntax errors, unknown/duplicate keys, and invalid values.
    pub fn load_optional(path: &Path) -> Result<Option<Self>, ConfigError> {
        let Some(bytes) = read_bounded_regular_file(path)? else {
            return Ok(None);
        };
        let text = String::from_utf8(bytes).map_err(|_| {
            ConfigError::new(
                ConfigErrorCategory::InvalidUtf8,
                "config file is not valid UTF-8",
            )
        })?;
        Self::parse_toml(&text).map(Some)
    }

    /// Load `config.toml` from an explicitly requested path, failing if missing.
    pub fn load_required(path: &Path) -> Result<Self, ConfigError> {
        match Self::load_optional(path)? {
            Some(cfg) => Ok(cfg),
            None => Err(ConfigError::new(
                ConfigErrorCategory::NotFound,
                format!("config file not found: {}", path.display()),
            )),
        }
    }

    /// Atomically load, mutate, and persist `config.toml` under an adjacent lock file.
    ///
    /// If `create_if_missing` is `false` and the file does not exist, `edit` is invoked on
    /// an empty config and no directory or file is created when the resulting config is empty.
    pub fn update_at_path<T>(
        path: &Path,
        create_if_missing: bool,
        edit: impl FnOnce(&mut Self) -> Result<T, ConfigError>,
    ) -> Result<T, ConfigError> {
        validate_target_path_shape(path)?;
        reject_target_symlink(path)?;

        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));

        if !create_if_missing && !path.exists() {
            let mut empty = Self::default();
            return edit(&mut empty);
        }

        ensure_private_parent_dir(dir)?;

        let lock_path = lock_file_path(path);
        let lock = open_lock_file(&lock_path)?;
        lock.lock().map_err(|e| {
            ConfigError::new(
                ConfigErrorCategory::Io,
                format!("cannot lock config file: {e}"),
            )
        })?;

        // Re-check target symlink under the lock before loading or persisting.
        reject_target_symlink(path)?;
        let existing = Self::load_optional(path)?;
        let original = existing.clone().unwrap_or_default();
        let mut cfg = original.clone();
        let outcome = edit(&mut cfg)?;

        // Avoid creating an empty file on concurrent delete when `create_if_missing == false`,
        // and avoid rewriting (and stripping comments) when nothing changed.
        if (!create_if_missing && existing.is_none() && cfg.is_empty())
            || (existing.is_some() && cfg == original)
        {
            return Ok(outcome);
        }

        let rendered = cfg.to_toml();
        if rendered.len() > MAX_CONFIG_BYTES {
            return Err(ConfigError::new(
                ConfigErrorCategory::TooLarge,
                format!("config file exceeds maximum size ({MAX_CONFIG_BYTES} bytes)"),
            ));
        }
        write_atomic_private(path, dir, &rendered)?;
        Ok(outcome)
    }
}

/// Information about a supported configuration key (for documentation/help/JSON).
#[derive(Debug, Clone, Serialize)]
pub struct ConfigKeyInfo {
    pub key: &'static str,
    pub value_type: &'static str,
}

pub fn supported_keys() -> Vec<ConfigKeyInfo> {
    ConfigKey::ALL
        .iter()
        .map(|&k| ConfigKeyInfo {
            key: k.as_str(),
            value_type: match k.value_kind() {
                ConfigValueKind::Bool => "bool",
                ConfigValueKind::String => "string",
            },
        })
        .collect()
}

/// Default config path (`$XDG_CONFIG_HOME/everyindex/config.toml` when absolute,
/// otherwise `$HOME/.config/everyindex/config.toml`).
pub fn default_config_path() -> Option<PathBuf> {
    default_config_path_from(
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

/// Pure helper for [`default_config_path`].
pub fn default_config_path_from(xdg: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    if let Some(xdg) = xdg
        && !xdg.is_empty()
    {
        let p = Path::new(xdg);
        if p.is_absolute() {
            return Some(p.join("everyindex").join("config.toml"));
        }
    }
    if let Some(home) = home
        && !home.is_empty()
    {
        return Some(
            Path::new(home)
                .join(".config")
                .join("everyindex")
                .join("config.toml"),
        );
    }
    None
}

/// Expand a leading `~/` against `HOME` (leaving `~other/...` and other paths untouched).
pub fn expand_tilde(raw: &str) -> PathBuf {
    expand_tilde_with_home(raw, std::env::var_os("HOME").as_deref())
}

/// Pure helper for [`expand_tilde`].
pub fn expand_tilde_with_home(raw: &str, home: Option<&OsStr>) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/")
        && let Some(home) = home
        && !home.is_empty()
    {
        return Path::new(home).join(rest);
    }
    PathBuf::from(raw)
}

/// Parse a CLI string argument for `eidx config set <key> <value>`.
pub fn parse_cli_value(key: ConfigKey, raw: &str) -> Result<ConfigValue, ConfigError> {
    match key.value_kind() {
        ConfigValueKind::Bool => match raw.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => Ok(ConfigValue::Bool(true)),
            "false" | "0" | "no" | "off" => Ok(ConfigValue::Bool(false)),
            _ => Err(ConfigError::new(
                ConfigErrorCategory::InvalidSyntaxOrValue,
                format!("'{key}' expects a boolean (true or false)"),
            )),
        },
        ConfigValueKind::String => Ok(ConfigValue::String(raw.to_string())),
    }
}

/// Validate a typed value against the security and domain rules for `key`.
pub fn validate_value(key: ConfigKey, value: &ConfigValue) -> Result<(), ConfigError> {
    match (key.value_kind(), value) {
        (ConfigValueKind::Bool, ConfigValue::Bool(_)) => Ok(()),
        (ConfigValueKind::Bool, ConfigValue::String(_)) => Err(ConfigError::new(
            ConfigErrorCategory::InvalidSyntaxOrValue,
            format!("'{key}' expects a boolean (true or false)"),
        )),
        (ConfigValueKind::String, ConfigValue::Bool(_)) => Err(ConfigError::new(
            ConfigErrorCategory::InvalidSyntaxOrValue,
            format!("'{key}' expects a string"),
        )),
        (ConfigValueKind::String, ConfigValue::String(s)) => {
            if s.trim().is_empty() {
                return Err(ConfigError::new(
                    ConfigErrorCategory::InvalidSyntaxOrValue,
                    format!(
                        "'{key}' must not be empty (use `eidx config unset {key}` to remove it)"
                    ),
                ));
            }
            if s.chars().any(char::is_control) {
                return Err(ConfigError::new(
                    ConfigErrorCategory::InvalidSyntaxOrValue,
                    format!("'{key}' must not contain control characters"),
                ));
            }
            if key.is_url() {
                let url = local_model_url(s).map_err(|msg| {
                    ConfigError::new(
                        ConfigErrorCategory::InvalidSyntaxOrValue,
                        format!("'{key}': {msg}"),
                    )
                })?;
                if key == ConfigKey::OllamaUrl && url.query().is_some() {
                    return Err(ConfigError::new(
                        ConfigErrorCategory::InvalidSyntaxOrValue,
                        format!("'{key}': Ollama base URL must not include a query string"),
                    ));
                }
                return Ok(());
            }
            match key {
                ConfigKey::VisualModel => {
                    validate_model_token(key, s)?;
                    validate_visual_model(s).map_err(|msg| {
                        ConfigError::new(
                            ConfigErrorCategory::InvalidSyntaxOrValue,
                            format!("'{key}': {msg}"),
                        )
                    })
                }
                ConfigKey::SpeechModel => {
                    validate_model_token(key, s)?;
                    validate_speech_model(s).map_err(|msg| {
                        ConfigError::new(
                            ConfigErrorCategory::InvalidSyntaxOrValue,
                            format!("'{key}': {msg}"),
                        )
                    })
                }
                ConfigKey::TriageModel => {
                    validate_model_token(key, s)?;
                    validate_triage_model(s).map_err(|msg| {
                        ConfigError::new(
                            ConfigErrorCategory::InvalidSyntaxOrValue,
                            format!("'{key}': {msg}"),
                        )
                    })
                }
                ConfigKey::ClefModel
                | ConfigKey::SemanticModel
                | ConfigKey::RerankModel
                | ConfigKey::ClipstralModel => validate_model_token(key, s),
                ConfigKey::ClipstralPreset => validate_clipstral_preset(s),
                ConfigKey::WhisperBin | ConfigKey::TesseractBin | ConfigKey::RcloneBin => {
                    if !s.chars().any(std::path::is_separator) && s.starts_with('-') {
                        return Err(ConfigError::new(
                            ConfigErrorCategory::InvalidSyntaxOrValue,
                            format!(
                                "'{key}' executable name must not start with '-' (use an explicit path)"
                            ),
                        ));
                    }
                    Ok(())
                }
                ConfigKey::TesseractLang => validate_tesseract_lang(s).map(|_| ()).map_err(|msg| {
                    ConfigError::new(
                        ConfigErrorCategory::InvalidSyntaxOrValue,
                        format!("'{key}': {msg}"),
                    )
                }),
                _ => Ok(()),
            }
        }
    }
}

fn validate_comment(comment: &str, line_no: usize) -> Result<(), ConfigError> {
    if comment
        .chars()
        .any(|c| (c < '\x20' && c != '\t') || c == '\x7f')
    {
        return Err(ConfigError::new(
            ConfigErrorCategory::InvalidSyntaxOrValue,
            format!("config.toml line {line_no}: control character in comment"),
        ));
    }
    Ok(())
}

fn validate_trailing(rest: &str, line_no: usize) -> Result<(), ConfigError> {
    let trimmed = rest.trim_start_matches([' ', '\t']);
    if trimmed.is_empty() {
        return Ok(());
    }
    if trimmed.starts_with('#') {
        return validate_comment(trimmed, line_no);
    }
    Err(ConfigError::new(
        ConfigErrorCategory::InvalidSyntaxOrValue,
        format!("config.toml line {line_no}: unexpected trailing tokens after value"),
    ))
}

fn parse_toml_value(key: ConfigKey, rhs: &str, line_no: usize) -> Result<ConfigValue, ConfigError> {
    if rhs.is_empty() || rhs.starts_with('#') {
        return Err(ConfigError::new(
            ConfigErrorCategory::InvalidSyntaxOrValue,
            format!("config.toml line {line_no}: missing value for '{key}'"),
        ));
    }
    match key.value_kind() {
        ConfigValueKind::Bool => {
            if rhs.starts_with('"') || rhs.starts_with('\'') {
                return Err(ConfigError::new(
                    ConfigErrorCategory::InvalidSyntaxOrValue,
                    format!(
                        "config.toml line {line_no}: '{key}' expects a boolean (true or false), not a string"
                    ),
                ));
            }
            let end = rhs.find([' ', '\t', '#']).unwrap_or(rhs.len());
            let token = &rhs[..end];
            let rest = &rhs[end..];
            let val = match token {
                "true" => true,
                "false" => false,
                _ => {
                    return Err(ConfigError::new(
                        ConfigErrorCategory::InvalidSyntaxOrValue,
                        format!("config.toml line {line_no}: '{key}' expects 'true' or 'false'"),
                    ));
                }
            };
            validate_trailing(rest, line_no)?;
            Ok(ConfigValue::Bool(val))
        }
        ConfigValueKind::String => {
            if rhs.starts_with("\"\"\"") || rhs.starts_with("'''") {
                return Err(ConfigError::new(
                    ConfigErrorCategory::InvalidSyntaxOrValue,
                    format!(
                        "config.toml line {line_no}: multiline strings are not supported for '{key}'"
                    ),
                ));
            }
            let (s, rest) = if let Some(after_quote) = rhs.strip_prefix('"') {
                parse_basic_string(after_quote, line_no)?
            } else if let Some(after_quote) = rhs.strip_prefix('\'') {
                parse_literal_string(after_quote, line_no)?
            } else {
                return Err(ConfigError::new(
                    ConfigErrorCategory::InvalidSyntaxOrValue,
                    format!(
                        "config.toml line {line_no}: '{key}' expects a quoted string (\"...\" or '...')"
                    ),
                ));
            };
            validate_trailing(rest, line_no)?;
            Ok(ConfigValue::String(s))
        }
    }
}

fn parse_basic_string(input: &str, line_no: usize) -> Result<(String, &str), ConfigError> {
    let mut out = String::new();
    let mut chars = input.char_indices();
    while let Some((idx, ch)) = chars.next() {
        match ch {
            '"' => return Ok((out, &input[idx + 1..])),
            '\\' => {
                let Some((_, esc)) = chars.next() else {
                    return Err(ConfigError::new(
                        ConfigErrorCategory::InvalidSyntaxOrValue,
                        format!("config.toml line {line_no}: unterminated escape sequence"),
                    ));
                };
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'b' => out.push('\u{0008}'),
                    'f' => out.push('\u{000C}'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'u' => out.push(parse_unicode_escape(&mut chars, 4, line_no)?),
                    'U' => out.push(parse_unicode_escape(&mut chars, 8, line_no)?),
                    _ => {
                        return Err(ConfigError::new(
                            ConfigErrorCategory::InvalidSyntaxOrValue,
                            format!("config.toml line {line_no}: invalid escape '\\{esc}'"),
                        ));
                    }
                }
            }
            c if (c < '\x20' && c != '\t') || c == '\x7f' => {
                return Err(ConfigError::new(
                    ConfigErrorCategory::InvalidSyntaxOrValue,
                    format!("config.toml line {line_no}: unescaped control character in string"),
                ));
            }
            c => out.push(c),
        }
    }
    Err(ConfigError::new(
        ConfigErrorCategory::InvalidSyntaxOrValue,
        format!("config.toml line {line_no}: unterminated double-quoted string"),
    ))
}

fn parse_unicode_escape(
    chars: &mut std::str::CharIndices<'_>,
    digits: usize,
    line_no: usize,
) -> Result<char, ConfigError> {
    let mut value: u32 = 0;
    for _ in 0..digits {
        let Some((_, hex)) = chars.next() else {
            return Err(ConfigError::new(
                ConfigErrorCategory::InvalidSyntaxOrValue,
                format!("config.toml line {line_no}: truncated Unicode escape"),
            ));
        };
        let Some(d) = hex.to_digit(16) else {
            return Err(ConfigError::new(
                ConfigErrorCategory::InvalidSyntaxOrValue,
                format!("config.toml line {line_no}: invalid hex digit in Unicode escape"),
            ));
        };
        value = (value << 4) | d;
    }
    char::from_u32(value).ok_or_else(|| {
        ConfigError::new(
            ConfigErrorCategory::InvalidSyntaxOrValue,
            format!("config.toml line {line_no}: invalid Unicode scalar in escape"),
        )
    })
}

fn parse_literal_string(input: &str, line_no: usize) -> Result<(String, &str), ConfigError> {
    for (idx, ch) in input.char_indices() {
        if ch == '\'' {
            return Ok((input[..idx].to_string(), &input[idx + 1..]));
        }
        if (ch < '\x20' && ch != '\t') || ch == '\x7f' {
            return Err(ConfigError::new(
                ConfigErrorCategory::InvalidSyntaxOrValue,
                format!("config.toml line {line_no}: control character in literal string"),
            ));
        }
    }
    Err(ConfigError::new(
        ConfigErrorCategory::InvalidSyntaxOrValue,
        format!("config.toml line {line_no}: unterminated single-quoted string"),
    ))
}

fn write_toml_basic_string(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                use fmt::Write as _;
                let _ = write!(out, "\\u{:04X}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn read_bounded_regular_file(path: &Path) -> Result<Option<Vec<u8>>, ConfigError> {
    let file = match open_regular_readonly(path) {
        Ok(Some(f)) => f,
        Ok(None) => return Ok(None),
        Err(err) => return Err(err),
    };
    let meta = file.metadata().map_err(|e| {
        ConfigError::new(
            ConfigErrorCategory::Io,
            format!("cannot inspect config file: {e}"),
        )
    })?;
    if !meta.is_file() {
        return Err(ConfigError::new(
            ConfigErrorCategory::UnsafeFile,
            "config path must be a regular file",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o022 != 0 {
            return Err(ConfigError::new(
                ConfigErrorCategory::UnsafeFile,
                "refusing to read group- or world-writable config file (run `chmod 600` on it)",
            ));
        }
    }
    if meta.len() > MAX_CONFIG_BYTES as u64 {
        return Err(ConfigError::new(
            ConfigErrorCategory::TooLarge,
            format!("config file exceeds maximum size ({MAX_CONFIG_BYTES} bytes)"),
        ));
    }
    let mut buf = Vec::new();
    file.take((MAX_CONFIG_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| {
            ConfigError::new(
                ConfigErrorCategory::Io,
                format!("cannot read config file: {e}"),
            )
        })?;
    if buf.len() > MAX_CONFIG_BYTES {
        return Err(ConfigError::new(
            ConfigErrorCategory::TooLarge,
            format!("config file exceeds maximum size ({MAX_CONFIG_BYTES} bytes)"),
        ));
    }
    Ok(Some(buf))
}

#[cfg(unix)]
fn open_regular_readonly(path: &Path) -> Result<Option<File>, ConfigError> {
    use std::os::unix::fs::OpenOptionsExt;
    match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(f) => Ok(Some(f)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) if e.raw_os_error() == Some(libc::ELOOP) => Err(ConfigError::new(
            ConfigErrorCategory::UnsafeFile,
            "refusing to follow symlinked config file",
        )),
        Err(e) => Err(ConfigError::new(
            ConfigErrorCategory::Io,
            format!("cannot open config file: {e}"),
        )),
    }
}

#[cfg(not(unix))]
fn open_regular_readonly(path: &Path) -> Result<Option<File>, ConfigError> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(ConfigError::new(
            ConfigErrorCategory::UnsafeFile,
            "refusing to follow symlinked config file",
        ));
    }
    match File::open(path) {
        Ok(f) => Ok(Some(f)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(ConfigError::new(
            ConfigErrorCategory::Io,
            format!("cannot open config file: {e}"),
        )),
    }
}

fn reject_target_symlink(path: &Path) -> Result<(), ConfigError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(ConfigError::new(
            ConfigErrorCategory::UnsafeFile,
            "refusing to write through symlinked config file",
        )),
        Ok(meta) if !meta.is_file() => Err(ConfigError::new(
            ConfigErrorCategory::UnsafeFile,
            "config path must be a regular file",
        )),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(ConfigError::new(
            ConfigErrorCategory::Io,
            format!("cannot inspect config path: {e}"),
        )),
    }
}

fn validate_model_token(key: ConfigKey, s: &str) -> Result<(), ConfigError> {
    if s != s.trim() {
        return Err(ConfigError::new(
            ConfigErrorCategory::InvalidSyntaxOrValue,
            format!("'{key}' must not have leading or trailing whitespace"),
        ));
    }
    if s.starts_with('-') {
        return Err(ConfigError::new(
            ConfigErrorCategory::InvalidSyntaxOrValue,
            format!("'{key}' must not start with '-'"),
        ));
    }
    Ok(())
}

fn validate_clipstral_preset(s: &str) -> Result<(), ConfigError> {
    if s.len() > 64
        || s.starts_with('-')
        || s.starts_with('.')
        || s.contains("..")
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(ConfigError::new(
            ConfigErrorCategory::InvalidSyntaxOrValue,
            "'clipstral_preset' must be 1..=64 ASCII characters ([A-Za-z0-9._-], not starting with '-' or '.', without '..')",
        ));
    }
    Ok(())
}

fn validate_target_path_shape(path: &Path) -> Result<(), ConfigError> {
    let raw = path.to_string_lossy();
    if raw.is_empty() || raw.ends_with(std::path::is_separator) || path.file_name().is_none() {
        return Err(ConfigError::new(
            ConfigErrorCategory::UnsafeFile,
            "config path must point to a file, not a directory",
        ));
    }
    Ok(())
}

fn ensure_private_parent_dir(dir: &Path) -> Result<(), ConfigError> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir).map_err(|e| {
        ConfigError::new(
            ConfigErrorCategory::Io,
            format!("cannot create config directory: {e}"),
        )
    })
}

fn lock_file_path(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".lock");
    PathBuf::from(os)
}

fn open_lock_file(lock_path: &Path) -> Result<File, ConfigError> {
    let mut opts = OpenOptions::new();
    opts.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = opts.open(lock_path).map_err(|e| {
        #[cfg(unix)]
        if matches!(
            e.raw_os_error(),
            Some(libc::ELOOP | libc::EISDIR | libc::ENXIO)
        ) {
            return ConfigError::new(
                ConfigErrorCategory::UnsafeFile,
                "refusing to use symlinked or non-regular config lock file",
            );
        }
        ConfigError::new(
            ConfigErrorCategory::Io,
            format!("cannot open config lock file: {e}"),
        )
    })?;
    let meta = file.metadata().map_err(|e| {
        ConfigError::new(
            ConfigErrorCategory::Io,
            format!("cannot inspect config lock file: {e}"),
        )
    })?;
    if !meta.is_file() {
        return Err(ConfigError::new(
            ConfigErrorCategory::UnsafeFile,
            "config lock path must be a regular file",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o022 != 0 {
            return Err(ConfigError::new(
                ConfigErrorCategory::UnsafeFile,
                "refusing to use group- or world-writable config lock file",
            ));
        }
    }
    Ok(file)
}

fn write_atomic_private(path: &Path, dir: &Path, content: &str) -> Result<(), ConfigError> {
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| {
        ConfigError::new(
            ConfigErrorCategory::Io,
            format!("cannot create temporary config file: {e}"),
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|e| {
                ConfigError::new(
                    ConfigErrorCategory::Io,
                    format!("cannot set config file permissions: {e}"),
                )
            })?;
    }
    tmp.write_all(content.as_bytes()).map_err(|e| {
        ConfigError::new(
            ConfigErrorCategory::Io,
            format!("cannot write config file: {e}"),
        )
    })?;
    tmp.as_file().sync_all().map_err(|e| {
        ConfigError::new(
            ConfigErrorCategory::Io,
            format!("cannot sync config file: {e}"),
        )
    })?;
    tmp.persist(path).map_err(|e| {
        ConfigError::new(
            ConfigErrorCategory::Io,
            format!("cannot replace config file: {e}"),
        )
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_path_prefers_absolute_xdg_then_home() {
        assert_eq!(
            default_config_path_from(Some(OsStr::new("/xdg")), Some(OsStr::new("/home/u"))),
            Some(PathBuf::from("/xdg/everyindex/config.toml"))
        );
        // Relative XDG_CONFIG_HOME is ignored per XDG Base Directory spec.
        assert_eq!(
            default_config_path_from(Some(OsStr::new("rel/xdg")), Some(OsStr::new("/home/u"))),
            Some(PathBuf::from("/home/u/.config/everyindex/config.toml"))
        );
        assert_eq!(
            default_config_path_from(Some(OsStr::new("")), Some(OsStr::new("/home/u"))),
            Some(PathBuf::from("/home/u/.config/everyindex/config.toml"))
        );
        assert_eq!(default_config_path_from(None, None), None);
    }

    #[test]
    fn tilde_expansion_only_expands_leading_tilde_slash() {
        let home = Some(OsStr::new("/Users/owner"));
        assert_eq!(
            expand_tilde_with_home("~/Library/catalog.sqlite", home),
            PathBuf::from("/Users/owner/Library/catalog.sqlite")
        );
        assert_eq!(
            expand_tilde_with_home("~other/catalog.sqlite", home),
            PathBuf::from("~other/catalog.sqlite")
        );
        assert_eq!(
            expand_tilde_with_home("/abs/path", home),
            PathBuf::from("/abs/path")
        );
    }

    #[test]
    fn round_trip_all_supported_keys_and_comments() {
        let input = r#"
# Local Everyindex defaults
catalog = "~/everyindex/catalog.sqlite" # trailing comment
semantic = true
semantic_url = "http://127.0.0.1:8080"
semantic_model = 'qwen3-embed'
rerank = false
rerank_url = "http://[::1]:8081/rerank"
rerank_model = "bge-reranker"
visual = true
visual_url = "http://localhost:8082"
visual_model = "clipstral-local"
speech_url = "http://127.0.0.1:8083"
speech_model = "whisper-1"
triage_url = "http://127.0.0.1:8084/v1/systemone"
triage_model = "clef-local"
ollama_url = "http://127.0.0.1:11434"
clef_model = "clef"
tesseract_lang = "eng+deu"
query_log = false
"#;
        let cfg = ConfigFile::parse_toml(input).expect("valid config parses");
        assert_eq!(cfg.len(), 18);
        assert_eq!(cfg.get_bool(ConfigKey::Semantic), Some(true));
        assert_eq!(cfg.get_bool(ConfigKey::Rerank), Some(false));
        assert_eq!(
            cfg.get_str(ConfigKey::SemanticUrl),
            Some("http://127.0.0.1:8080")
        );
        assert_eq!(cfg.get_str(ConfigKey::SemanticModel), Some("qwen3-embed"));

        let rendered = cfg.to_toml();
        let reparsed = ConfigFile::parse_toml(&rendered).expect("canonical TOML round-trips");
        assert_eq!(cfg, reparsed);
    }

    #[test]
    fn rejects_unknown_duplicate_sections_non_loopback_and_bad_types() {
        let cases = [
            "sematic_url = \"http://127.0.0.1:8080\"",
            "semantic = true\nsemantic = false",
            "[models]\nsemantic_url = \"http://127.0.0.1:8080\"",
            "semantic_url = \"https://api.example.com/v1/embeddings\"",
            "ollama_url = \"http://192.168.1.10:11434\"",
            "ollama_url = \"http://127.0.0.1:11434?x=1\"",
            "semantic = \"true\"",
            "semantic_url = true",
            "triage_model = \"bad\\nmodel\"",
            "tesseract_lang = \"../etc/passwd\"",
            "semantic_url = \"http://127.0.0.1:8080\" junk",
            "semantic_url = \"unterminated",
            "semantic_url = \"\"\"multiline\"\"\"",
        ];
        for bad in cases {
            assert!(
                ConfigFile::parse_toml(bad).is_err(),
                "expected config rejection for: {bad}"
            );
        }
    }

    #[test]
    fn atomic_update_enforces_private_permissions_and_rejects_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("everyindex").join("config.toml");

        ConfigFile::update_at_path(&cfg_path, true, |cfg| {
            cfg.set_from_cli_str(ConfigKey::SemanticUrl, "http://127.0.0.1:8080")?;
            cfg.set_from_cli_str(ConfigKey::Rerank, "false")?;
            Ok(())
        })
        .unwrap();

        let loaded = ConfigFile::load_required(&cfg_path).unwrap();
        assert_eq!(
            loaded.get_str(ConfigKey::SemanticUrl),
            Some("http://127.0.0.1:8080")
        );
        assert_eq!(loaded.get_bool(ConfigKey::Rerank), Some(false));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file_mode = fs::metadata(&cfg_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(file_mode, 0o600);
            let dir_mode = fs::metadata(cfg_path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);

            // Symlinked config must be rejected on both read and write.
            let link = dir.path().join("link.toml");
            std::os::unix::fs::symlink(&cfg_path, &link).unwrap();
            let err = ConfigFile::load_optional(&link).unwrap_err();
            assert_eq!(err.category(), ConfigErrorCategory::UnsafeFile);
            let write_err = ConfigFile::update_at_path(&link, true, |_| Ok(())).unwrap_err();
            assert_eq!(write_err.category(), ConfigErrorCategory::UnsafeFile);

            // Group-writable and world-writable configs must be rejected on read.
            fs::set_permissions(&cfg_path, fs::Permissions::from_mode(0o660)).unwrap();
            let gw_err = ConfigFile::load_optional(&cfg_path).unwrap_err();
            assert_eq!(gw_err.category(), ConfigErrorCategory::UnsafeFile);

            fs::set_permissions(&cfg_path, fs::Permissions::from_mode(0o602)).unwrap();
            let ww_err = ConfigFile::load_optional(&cfg_path).unwrap_err();
            assert_eq!(ww_err.category(), ConfigErrorCategory::UnsafeFile);
        }
    }

    #[test]
    fn rejects_bom_leading_hyphen_models_bad_preset_and_oversized_writes() {
        assert!(ConfigFile::parse_toml("\u{FEFF}semantic = true\n").is_err());
        for bad in [
            "semantic_model = \"-evil\"",
            "triage_model = \" leading\"",
            "clipstral_preset = \"../secret\"",
            "clipstral_preset = \"-4bit\"",
            "rclone_bin = \"--exec\"",
        ] {
            assert!(
                ConfigFile::parse_toml(bad).is_err(),
                "expected rejection for: {bad}"
            );
        }

        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("cfg.toml");
        fs::write(&cfg_path, "# keep my comment\nsemantic = true\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&cfg_path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        // Unsetting a key that is not set preserves existing comments verbatim.
        let removed =
            ConfigFile::update_at_path(&cfg_path, false, |c| Ok(c.unset(ConfigKey::Rerank)))
                .unwrap();
        assert!(!removed);
        assert!(
            fs::read_to_string(&cfg_path)
                .unwrap()
                .contains("# keep my comment")
        );

        // Attempting to write > MAX_CONFIG_BYTES fails before touching the file.
        let huge = "a".repeat(MAX_CONFIG_BYTES);
        let err = ConfigFile::update_at_path(&cfg_path, true, |c| {
            c.set_from_cli_str(ConfigKey::Catalog, &huge)
        })
        .unwrap_err();
        assert_eq!(err.category(), ConfigErrorCategory::TooLarge);
        assert!(ConfigFile::load_required(&cfg_path).is_ok());
    }

    #[test]
    fn rejects_oversized_config_file() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("big.toml");
        let big = format!("# {}\n", "a".repeat(MAX_CONFIG_BYTES + 16));
        fs::write(&cfg_path, big).unwrap();
        let err = ConfigFile::load_optional(&cfg_path).unwrap_err();
        assert_eq!(err.category(), ConfigErrorCategory::TooLarge);
    }
}
