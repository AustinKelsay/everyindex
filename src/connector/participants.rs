//! People observed in structured Source metadata. Directory entries stay
//! separate from app observations until a people filter is evaluated.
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
    /// An explicitly registered directory entry, never a message participant.
    ContactIdentity,
}

impl ParticipantRole {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Sender => "sender",
            Self::Recipient => "recipient",
            Self::Cc => "cc",
            Self::Member => "member",
            Self::SelfSender => "self",
            Self::ContactIdentity => "contact_identity",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Participant {
    pub role: ParticipantRole,
    pub handle: String,
    pub display_name: Option<String>,
    /// Additional names for the same directory handle.
    pub aliases: Vec<String>,
}

impl Participant {
    pub(super) fn new(role: ParticipantRole, handle: &str, display_name: Option<String>) -> Self {
        Self {
            role,
            handle: normalize_handle(handle),
            display_name,
            aliases: Vec::new(),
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
