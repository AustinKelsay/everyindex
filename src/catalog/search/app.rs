//! Only a leading app noun with a grammatical cue can narrow a search.
use crate::connector::SourceKind;

/// Leave date clauses intact for the UTC parser. Recency alone asks for a
/// listing, while "recent emails about X" still retrieves and ranks X.
pub(super) fn extract(text: &str) -> Option<(SourceKind, &str)> {
    use SourceKind::*;

    fn split(text: &str) -> (&str, &str) {
        text.split_once(char::is_whitespace)
            .map_or((text, ""), |(word, rest)| (word, rest.trim_start()))
    }

    let text = match split(text) {
        (word, rest) if word.eq_ignore_ascii_case("in") => rest,
        _ => text,
    };
    let text = match split(text) {
        (word, rest) if word.eq_ignore_ascii_case("my") => rest,
        _ => text,
    };
    let (first, rest) = split(text);
    let recent = matches!(
        first.to_ascii_lowercase().as_str(),
        "recent" | "latest" | "newest"
    );
    let (app, tail) = if recent { split(rest) } else { (first, rest) };
    let (next, after_next) = split(tail);
    let (kind, tail) = match (
        app.to_ascii_lowercase().as_str(),
        next.to_ascii_lowercase().as_str(),
    ) {
        ("email" | "emails" | "mail", _) => (AppleMail, tail),
        ("imessage" | "imessages" | "messages", _) => (AppleMessages, tail),
        ("text", "message" | "messages") => (AppleMessages, after_next),
        ("voice", "memo" | "memos") => (AppleVoiceMemos, after_next),
        ("notes", _) => (AppleNotes, tail),
        ("browser", "history") => (Browser, after_next),
        ("bookmarks", _) => (Browser, tail),
        _ => return None,
    };
    let (cue, rest) = split(tail);
    match cue.to_ascii_lowercase().as_str() {
        "" if recent => Some((kind, "")),
        "about" if !rest.is_empty() => {
            let (article, topic) = split(rest);
            let topic = if article.eq_ignore_ascii_case("the") && !topic.is_empty() {
                topic
            } else {
                rest
            };
            Some((kind, topic))
        }
        "from" if !rest.is_empty() => Some((kind, tail)),
        _ => None,
    }
}
