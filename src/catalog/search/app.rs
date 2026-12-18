//! Only a leading app noun with a grammatical cue can narrow a search.
use super::{SearchQuery, time_place};
use crate::connector::{SourceKind, normalize_handle};

fn split(text: &str) -> (&str, &str) {
    text.split_once(char::is_whitespace)
        .map_or((text, ""), |(word, rest)| (word, rest.trim_start()))
}

fn topic(rest: &str) -> &str {
    let (article, topic) = split(rest);
    if article.eq_ignore_ascii_case("the") && !topic.is_empty() {
        topic
    } else {
        rest
    }
}

/// Only the span between an app cue and "about" or a date can be a
/// participant. Explicit filters can express arbitrary names and handles.
fn person(tail: &str, now_secs: i64) -> Option<(&str, &str)> {
    let (_, rest) = split(tail);
    let date = time_place::first_time_word(tail, now_secs);
    if matches!(date, Some(0 | 1)) {
        return None;
    }
    let mut remaining = rest;
    let mut index = 1;
    while !remaining.is_empty() && date != Some(index) {
        let (word, after) = split(remaining);
        if word.eq_ignore_ascii_case("about") {
            break;
        }
        remaining = after;
        index += 1;
    }
    let value = rest[..rest.len() - remaining.len()].trim();
    let (cue, words) = split(remaining);
    let residual = if cue.eq_ignore_ascii_case("about") {
        topic(words)
    } else {
        remaining
    };
    let handle = normalize_handle(value);
    let digits = handle.strip_prefix('+').unwrap_or(&handle);
    let is_handle = (!digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit()))
        || (value.contains('@') && !value.contains(char::is_whitespace));
    let is_name = value.split_whitespace().all(|word| {
        word.starts_with(char::is_alphabetic)
            && word
                .chars()
                .all(|c| c.is_alphabetic() || matches!(c, '-' | '’' | '\'' | '.'))
    }) && !matches!(
        split(value).0.to_ascii_lowercase().as_str(),
        "the"
            | "a"
            | "an"
            | "my"
            | "attachments"
            | "photos"
            | "images"
            | "videos"
            | "links"
            | "files"
            | "pdfs"
    );
    (!value.is_empty() && (is_handle || is_name)).then_some((value, residual))
}

/// Leave date clauses intact for the UTC parser. Recency alone asks for a
/// listing, while "recent emails about X" still retrieves and ranks X.
pub(super) fn extract<'a>(
    text: &'a str,
    now_secs: i64,
    query: &mut SearchQuery,
) -> Option<(SourceKind, &'a str)> {
    use SourceKind::*;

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
        ("calendar", "event" | "events") => (Calendar, after_next),
        ("calendar" | "meeting" | "meetings", _) => (Calendar, tail),
        ("reminders", _) => (Reminders, tail),
        ("notes", _) => (AppleNotes, tail),
        (
            "browser" | "safari" | "ardia" | "arc" | "dia" | "chrome" | "brave" | "edge"
            | "vivaldi" | "chromium" | "firefox" | "zen",
            "history" | "bookmarks",
        ) => (Browser, after_next),
        ("bookmarks", _) => (Browser, tail),
        _ => return None,
    };
    let (cue, rest) = split(tail);
    match cue.to_ascii_lowercase().as_str() {
        "" if recent => Some((kind, "")),
        "about" if !rest.is_empty() => Some((kind, topic(rest))),
        "from" | "with"
            if matches!(kind, AppleMail | AppleMessages | Calendar) && !rest.is_empty() =>
        {
            let author = cue.eq_ignore_ascii_case("from");
            if let Some((value, residual)) = person(tail, now_secs) {
                let filter = if author {
                    &mut query.from
                } else {
                    &mut query.with
                };
                filter.get_or_insert_with(|| value.to_owned());
                Some((kind, residual))
            } else {
                author.then_some((kind, tail))
            }
        }
        "from" if kind == Reminders => {
            (time_place::first_time_word(tail, now_secs) == Some(0)).then_some((kind, tail))
        }
        "from" if !rest.is_empty() => Some((kind, tail)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_cues_require_a_topic_person_date_or_listing() {
        for (text, tail, guest) in [
            ("meetings with Sarah", "", Some("Sarah")),
            ("meetings with Sarah last week", "last week", Some("Sarah")),
            ("meetings about roadmap", "roadmap", None),
            ("in my calendar about dentist", "dentist", None),
            ("recent meetings", "", None),
            ("latest calendar events", "", None),
            ("calendar events from yesterday", "from yesterday", None),
        ] {
            let mut query = SearchQuery::new(text);
            assert_eq!(
                extract(text, 1709251200, &mut query),
                Some((SourceKind::Calendar, tail)),
                "{text}"
            );
            assert_eq!(query.with.as_deref(), guest);
            assert!(query.from.is_none());
        }
        for text in [
            "meeting notes",
            "calendar app",
            "how to schedule a meeting",
            "meeting",
            "calendar",
            "meetings",
            "calendar events",
            "latest meeting notes",
        ] {
            let mut query = SearchQuery::new(text);
            assert_eq!(extract(text, 1709251200, &mut query), None, "{text}");
            assert!(!query.has_people());
        }
    }

    #[test]
    fn reminders_need_an_explicit_topic_date_or_listing() {
        for (text, tail) in [
            ("in my reminders about taxes", "taxes"),
            ("reminders about dentist", "dentist"),
            ("my reminders from yesterday", "from yesterday"),
            ("recent reminders", ""),
            ("latest reminders", ""),
        ] {
            let mut query = SearchQuery::new(text);
            assert_eq!(
                extract(text, 1709251200, &mut query),
                Some((SourceKind::Reminders, tail)),
                "{text}"
            );
            assert!(!query.has_people());
        }
        for text in [
            "reminder email",
            "gentle reminder",
            "how to set a reminder",
            "reminder",
            "reminders",
            "reminders from Alex",
            "reminders about",
        ] {
            let mut query = SearchQuery::new(text);
            assert_eq!(extract(text, 1709251200, &mut query), None, "{text}");
            assert!(!query.has_people());
        }
    }

    #[test]
    fn browser_family_cues_require_history_or_bookmarks() {
        for (text, tail) in [
            ("chrome bookmarks about rust", "rust"),
            ("in my firefox history about postgres", "postgres"),
            ("recent zen bookmarks", ""),
            ("latest arc history", ""),
            ("in my brave bookmarks about wasm", "wasm"),
            ("edge history from yesterday", "from yesterday"),
            ("safari bookmarks about cooking", "cooking"),
        ] {
            let mut query = SearchQuery::new(text);
            assert_eq!(
                extract(text, 1709251200, &mut query),
                Some((SourceKind::Browser, tail)),
                "{text}"
            );
        }
        for text in [
            "chrome bumper",
            "zen garden",
            "safari trip",
            "arc reactor",
            "brave new world",
            "edge computing",
            "firefox logo",
        ] {
            let mut query = SearchQuery::new(text);
            assert_eq!(extract(text, 1709251200, &mut query), None, "{text}");
        }
    }
}
