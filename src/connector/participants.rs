//! People observed in structured Source metadata. A handle belongs to this
//! observation only. No address book or cross-handle inference is involved.
use std::collections::HashMap;

pub type Participants = HashMap<String, Vec<Participant>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ParticipantRole {
    Sender,
    Recipient,
    Cc,
    Member,
    /// The Owner sent an outgoing message. Apple supplies no sender handle.
    SelfSender,
}

impl ParticipantRole {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Sender => "sender",
            Self::Recipient => "recipient",
            Self::Cc => "cc",
            Self::Member => "member",
            Self::SelfSender => "self",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Participant {
    pub role: ParticipantRole,
    pub handle: String,
    pub display_name: Option<String>,
}

impl Participant {
    pub(super) fn new(role: ParticipantRole, handle: &str, display_name: Option<String>) -> Self {
        Self {
            role,
            handle: normalize_handle(handle),
            display_name,
        }
    }
}

pub(crate) fn normalize_handle(value: &str) -> String {
    let value = value.trim();
    if value.contains('@') {
        return value.to_ascii_lowercase();
    }
    let compact = value.replace([' ', '-', '(', ')', '.'], "");
    let digits = compact.strip_prefix('+').unwrap_or(&compact);
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        compact
    } else {
        value.to_owned()
    }
}

pub(crate) fn name_key(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}
