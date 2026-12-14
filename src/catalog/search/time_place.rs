//! Natural-language date/range parsing and Catalog-grounded place constraint extraction.
//!
//! Pure UTC calendar arithmetic (no external date crates). Supports:
//! - Explicit CLI/MCP bounds (`--after`, `--before`, `--place`)
//! - Unambiguous natural-language time phrases (`from March 2025`, `in 2024`, `yesterday`,
//!   `last month`, `last summer`, `past 7 days`, `before 2025-11-01`, `October 31, 2025`)
//! - Catalog-grounded place mentions (`in Austin`, `trip to San Francisco`, `taken in Tokyo`)
//!   that only activate when the Catalog actually stores a matching `media_facts.place_name`.

use crate::catalog::types::civil_from_days;
use crate::connector::ItemMediaKind;
use crate::interpreter::{days_from_civil, days_in_month};

const NS_PER_SEC: i64 = 1_000_000_000;
const SECS_PER_DAY: i64 = 86_400;

/// Half-open UTC nanosecond interval `[after_ns, before_ns)` extracted from text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TimeRange {
    pub after_ns: Option<i64>,
    pub before_ns: Option<i64>,
}

impl TimeRange {
    pub fn is_empty(&self) -> bool {
        self.after_ns.is_none() && self.before_ns.is_none()
    }
}

/// Natural-language time and place constraints parsed from a free-text search query.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NlConstraints {
    pub time_range: TimeRange,
    pub place: Option<String>,
    /// Query text with the extracted time/place phrases removed.
    pub residual_query: String,
    /// True when `residual_query` is empty or consists solely of generic media/file kind words
    /// (e.g. `"photos"`, `"videos"`, `"pdfs"`), so the query can be answered directly via
    /// `search_by_media`.
    pub pure_metadata_query: bool,
    /// Media kinds inferred when `pure_metadata_query` is true (empty means any kind).
    pub inferred_kinds: Vec<ItemMediaKind>,
}

#[cfg(test)]
impl NlConstraints {
    pub fn has_constraints(&self) -> bool {
        !self.time_range.is_empty() || self.place.is_some()
    }
}

/// Parses an explicit `--after` or `--before` date/period string into a UTC Unix nanosecond
/// bound.
///
/// Half-open semantics:
/// - `--after 2025-10-01` -> `>= 2025-10-01T00:00:00Z`
/// - `--before 2025-11-01` -> `< 2025-11-01T00:00:00Z`
/// - `--after 2025-03` -> `>= 2025-03-01T00:00:00Z`
/// - `--before 2025-04` -> `< 2025-04-01T00:00:00Z`
/// - `--after "last month"` -> start of last month; `--before "last month"` -> start of last month
pub fn parse_date_bound(raw: &str, now_secs: i64) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(ns) = crate::interpreter::parse_iso8601_to_unix_ns(trimmed) {
        return Some(ns);
    }
    let tokens: Vec<String> = trimmed
        .split_whitespace()
        .map(clean_token)
        .filter(|t| !t.is_empty())
        .collect();
    let (range, consumed) = parse_period_at(&tokens, 0, now_secs, true)?;
    if consumed != tokens.len() {
        return None;
    }
    range.after_ns.or(range.before_ns)
}

/// Extracts unambiguous natural-language time and Catalog-grounded place constraints from `query`.
pub fn extract_nl_time_place(
    query: &str,
    now_secs: i64,
    place_exists: impl Fn(&str) -> bool,
) -> NlConstraints {
    let raw_words: Vec<&str> = query.split_whitespace().collect();
    if raw_words.is_empty() {
        return NlConstraints {
            residual_query: String::new(),
            ..NlConstraints::default()
        };
    }
    let clean: Vec<String> = raw_words.iter().map(|w| clean_token(w)).collect();
    let mut consumed = vec![false; raw_words.len()];
    let mut time_range = TimeRange::default();
    let mut place: Option<String> = None;

    // 1. Extract natural-language time constraint (first unambiguous match).
    let mut i = 0usize;
    while i < clean.len() {
        if let Some((range, span_len)) = match_time_clause(&clean, i, now_secs) {
            time_range = range;
            for flag in &mut consumed[i..i + span_len] {
                *flag = true;
            }
            break;
        }
        i += 1;
    }

    // 2. Extract Catalog-grounded place constraint (spatial preposition + 1..=3 word span).
    let mut i = 0usize;
    while i < clean.len() {
        if consumed[i] {
            i += 1;
            continue;
        }
        let prep_len = spatial_preposition_len(&clean, i);
        if prep_len == 0 {
            i += 1;
            continue;
        }
        let cand_start = i + prep_len;
        if cand_start >= clean.len() || consumed[cand_start] {
            i += 1;
            continue;
        }
        // Try longest candidate (3 -> 2 -> 1 words) not crossing consumed tokens or stop-triggers.
        let mut matched: Option<(String, usize)> = None;
        for wlen in (1..=3).rev() {
            let cand_end = cand_start + wlen;
            if cand_end > clean.len() || consumed[cand_start..cand_end].iter().any(|&c| c) {
                continue;
            }
            if clean[cand_start..cand_end]
                .iter()
                .any(|w| w.is_empty() || is_non_place_word(w))
            {
                continue;
            }
            let cand_str = raw_words[cand_start..cand_end]
                .iter()
                .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '\''))
                .collect::<Vec<_>>()
                .join(" ");
            if cand_str.chars().count() < 2 {
                continue;
            }
            if place_exists(&cand_str) {
                matched = Some((cand_str, prep_len + wlen));
                break;
            }
        }
        if let Some((found_place, span_len)) = matched {
            place = Some(found_place);
            for flag in &mut consumed[i..i + span_len] {
                *flag = true;
            }
            break;
        }
        i += 1;
    }

    let residual_words: Vec<&str> = raw_words
        .iter()
        .enumerate()
        .filter_map(|(idx, &w)| (!consumed[idx]).then_some(w))
        .collect();
    let residual_query = residual_words.join(" ");
    let (pure_metadata_query, inferred_kinds) = if !time_range.is_empty() || place.is_some() {
        classify_residual_media_only(&residual_query)
    } else {
        (false, Vec::new())
    };

    NlConstraints {
        time_range,
        place,
        residual_query,
        pure_metadata_query,
        inferred_kinds,
    }
}

fn clean_token(raw: &str) -> String {
    raw.trim_matches(|c: char| !c.is_alphanumeric() && c != '-')
        .to_ascii_lowercase()
}

fn spatial_preposition_len(clean: &[String], i: usize) -> usize {
    let w0 = clean[i].as_str();
    let w1 = clean.get(i + 1).map(String::as_str);
    match (w0, w1) {
        ("trip", Some("to"))
        | ("visit", Some("to"))
        | ("vacation", Some("in"))
        | ("taken", Some("in" | "at" | "near"))
        | ("shot", Some("in" | "at" | "near"))
        | ("recorded", Some("in" | "at")) => 2,
        ("in" | "from" | "at" | "near" | "around", _) => 1,
        _ => 0,
    }
}

fn is_non_place_word(word: &str) -> bool {
    matches!(
        word,
        "a" | "an"
            | "the"
            | "my"
            | "our"
            | "your"
            | "this"
            | "that"
            | "last"
            | "past"
            | "next"
            | "today"
            | "yesterday"
            | "week"
            | "month"
            | "year"
            | "days"
            | "weeks"
            | "months"
            | "years"
            | "and"
            | "or"
            | "of"
            | "for"
            | "with"
            | "about"
            | "from"
            | "in"
            | "at"
            | "on"
            | "to"
            | "before"
            | "after"
            | "since"
            | "during"
            | "photos"
            | "photo"
            | "pictures"
            | "picture"
            | "videos"
            | "video"
            | "screenshots"
            | "screenshot"
            | "notes"
            | "note"
            | "files"
            | "file"
            | "documents"
            | "document"
            | "pdfs"
            | "pdf"
    )
}

/// Locate a date before interpreting an app's "from" as an author cue.
/// Return a word offset so the caller can retain the original spelling.
pub(super) fn first_time_word(text: &str, now_secs: i64) -> Option<usize> {
    let clean: Vec<_> = text.split_whitespace().map(clean_token).collect();
    (0..clean.len()).find(|&i| match_time_clause(&clean, i, now_secs).is_some())
}

fn match_time_clause(clean: &[String], i: usize, now_secs: i64) -> Option<(TimeRange, usize)> {
    let w = clean[i].as_str();

    // Preposition-led clauses: `since/after/before/in/from/during/on <period>`
    if matches!(
        w,
        "since" | "after" | "before" | "in" | "from" | "during" | "on"
    ) {
        // Handle `from <period> to <period>` ranges.
        if w == "from"
            && let Some((start_r, len1)) = parse_period_at(clean, i + 1, now_secs, true)
            && clean.get(i + 1 + len1).map(String::as_str) == Some("to")
            && let Some((end_r, len2)) = parse_period_at(clean, i + 2 + len1, now_secs, true)
        {
            return Some((
                TimeRange {
                    after_ns: start_r.after_ns,
                    before_ns: end_r.before_ns,
                },
                2 + len1 + len2,
            ));
        }

        if let Some((period, len)) = parse_period_at(clean, i + 1, now_secs, true) {
            let range = match w {
                "since" => TimeRange {
                    after_ns: period.after_ns,
                    before_ns: None,
                },
                "after" => TimeRange {
                    after_ns: period.before_ns.or(period.after_ns),
                    before_ns: None,
                },
                "before" => TimeRange {
                    after_ns: None,
                    before_ns: period.after_ns,
                },
                _ => period,
            };
            return Some((range, 1 + len));
        }
    }

    // Bare (un-prepositioned) unambiguous time expressions ONLY (`allow_ambiguous = false`).
    parse_period_at(clean, i, now_secs, false)
}

/// Parses a calendar period starting at `clean[i]`.
/// When `with_prep` is false, refuses bare years (`2024`), bare month names (`may`, `march`),
/// and bare seasons (`fall`, `spring`) so topical words and document titles are never mis-filtered.
fn parse_period_at(
    clean: &[String],
    i: usize,
    now_secs: i64,
    with_prep: bool,
) -> Option<(TimeRange, usize)> {
    let w0 = clean.get(i)?.as_str();
    let w1 = clean.get(i + 1).map(String::as_str);
    let w2 = clean.get(i + 2).map(String::as_str);

    let now_days = now_secs.div_euclid(SECS_PER_DAY);
    let (now_y, now_m, now_d) = civil_from_days(now_days);

    // Relative single-word days
    if w0 == "today" {
        return Some((day_range(now_y, now_m, now_d)?, 1));
    }
    if w0 == "yesterday" {
        return Some((
            TimeRange {
                after_ns: Some((now_days - 1) * SECS_PER_DAY * NS_PER_SEC),
                before_ns: Some(now_days * SECS_PER_DAY * NS_PER_SEC),
            },
            1,
        ));
    }

    // `past/last N days/weeks/months/years`
    if matches!(w0, "past" | "last")
        && let (Some(num_s), Some(unit)) = (w1, w2)
        && let Ok(n) = num_s.parse::<i64>()
        && (1..=3650).contains(&n)
    {
        let start_days = match unit {
            "day" | "days" => Some(now_days - n),
            "week" | "weeks" => Some(now_days - n * 7),
            "month" | "months" => {
                let (y, m) = shift_months(now_y, now_m, -n);
                days_from_civil(y, m, now_d.min(days_in_month(y, m)))
            }
            "year" | "years" => {
                let y = now_y - n;
                days_from_civil(y, now_m, now_d.min(days_in_month(y, now_m)))
            }
            _ => None,
        };
        if let Some(sd) = start_days {
            return Some((
                TimeRange {
                    after_ns: Some(sd * SECS_PER_DAY * NS_PER_SEC),
                    before_ns: Some((now_days + 1) * SECS_PER_DAY * NS_PER_SEC),
                },
                3,
            ));
        }
    }

    // `this/last week|month|year|<season>|<month_name>`
    if matches!(w0, "this" | "last")
        && let Some(target) = w1
    {
        match target {
            "week" => {
                // ISO week starting Monday (1970-01-01 was Thursday = weekday 3 in Mon=0..Sun=6).
                let dow = (now_days + 3).rem_euclid(7);
                let this_mon = now_days - dow;
                let start = if w0 == "this" { this_mon } else { this_mon - 7 };
                return Some((
                    TimeRange {
                        after_ns: Some(start * SECS_PER_DAY * NS_PER_SEC),
                        before_ns: Some((start + 7) * SECS_PER_DAY * NS_PER_SEC),
                    },
                    2,
                ));
            }
            "month" => {
                let (y, m) = if w0 == "this" {
                    (now_y, now_m)
                } else {
                    shift_months(now_y, now_m, -1)
                };
                return Some((month_range(y, m)?, 2));
            }
            "year" => {
                let y = if w0 == "this" { now_y } else { now_y - 1 };
                return Some((year_range(y)?, 2));
            }
            "spring" | "summer" | "fall" | "autumn" | "winter" => {
                let y = if w0 == "last" {
                    most_recent_season_year(target, now_y, now_m)
                } else {
                    now_y
                };
                return Some((season_range(target, y)?, 2));
            }
            _ => {
                if let Some(m) = parse_month_name(target) {
                    let y = if w0 == "last" {
                        if m < now_m { now_y } else { now_y - 1 }
                    } else {
                        now_y
                    };
                    return Some((month_range(y, m)?, 2));
                }
            }
        }
    }

    // `<season> YYYY` (e.g. `summer 2025`)
    if matches!(w0, "spring" | "summer" | "fall" | "autumn" | "winter")
        && let Some(yr_s) = w1
        && let Some(y) = parse_year(yr_s)
    {
        return Some((season_range(w0, y)?, 2));
    }

    // ISO date `YYYY-MM-DD` or `YYYY-MM`
    if let Some(range) = parse_iso_date_or_month(w0) {
        return Some((range, 1));
    }

    // `Month DD YYYY` (e.g. `October 31, 2025`, `Oct 31 2025`)
    if let Some(m) = parse_month_name(w0) {
        if let (Some(day_s), Some(yr_s)) = (w1, w2)
            && let Some(d) = parse_day_of_month(day_s)
            && let Some(y) = parse_year(yr_s)
            && let Some(r) = day_range(y, m, d)
        {
            return Some((r, 3));
        }
        // `Month YYYY` (e.g. `March 2025`)
        if let Some(yr_s) = w1
            && let Some(y) = parse_year(yr_s)
            && let Some(r) = month_range(y, m)
        {
            return Some((r, 2));
        }
        // `in/from/during <Month>` (only with a temporal preposition, never bare `"may"` or `"march"`!)
        if with_prep {
            let y = if m <= now_m { now_y } else { now_y - 1 };
            return Some((month_range(y, m)?, 1));
        }
    }

    // Bare 4-digit year `YYYY` (only with temporal preposition or explicit `--after`/`--before`)
    if with_prep && let Some(y) = parse_year(w0) {
        return Some((year_range(y)?, 1));
    }

    None
}

fn parse_year(s: &str) -> Option<i64> {
    if s.len() != 4 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let y: i64 = s.parse().ok()?;
    (1970..=2100).contains(&y).then_some(y)
}

fn parse_day_of_month(s: &str) -> Option<u32> {
    let trimmed = s
        .strip_suffix("st")
        .or_else(|| s.strip_suffix("nd"))
        .or_else(|| s.strip_suffix("rd"))
        .or_else(|| s.strip_suffix("th"))
        .unwrap_or(s);
    let d: u32 = trimmed.parse().ok()?;
    (1..=31).contains(&d).then_some(d)
}

fn parse_month_name(s: &str) -> Option<u32> {
    match s {
        "jan" | "january" => Some(1),
        "feb" | "february" => Some(2),
        "mar" | "march" => Some(3),
        "apr" | "april" => Some(4),
        "may" => Some(5),
        "jun" | "june" => Some(6),
        "jul" | "july" => Some(7),
        "aug" | "august" => Some(8),
        "sep" | "sept" | "september" => Some(9),
        "oct" | "october" => Some(10),
        "nov" | "november" => Some(11),
        "dec" | "december" => Some(12),
        _ => None,
    }
}

fn parse_iso_date_or_month(s: &str) -> Option<TimeRange> {
    let parts: Vec<&str> = s.split('-').collect();
    match parts.as_slice() {
        [y_s, m_s, d_s] if y_s.len() == 4 && m_s.len() == 2 && d_s.len() == 2 => {
            let y = parse_year(y_s)?;
            let m: u32 = m_s.parse().ok()?;
            let d: u32 = d_s.parse().ok()?;
            day_range(y, m, d)
        }
        [y_s, m_s] if y_s.len() == 4 && m_s.len() == 2 => {
            let y = parse_year(y_s)?;
            let m: u32 = m_s.parse().ok()?;
            month_range(y, m)
        }
        _ => None,
    }
}

fn shift_months(year: i64, month: u32, delta: i64) -> (i64, u32) {
    let total = year * 12 + i64::from(month - 1) + delta;
    let y = total.div_euclid(12);
    let m = (total.rem_euclid(12) + 1) as u32;
    (y, m)
}

fn day_range(y: i64, m: u32, d: u32) -> Option<TimeRange> {
    let start_days = days_from_civil(y, m, d)?;
    Some(TimeRange {
        after_ns: Some(start_days * SECS_PER_DAY * NS_PER_SEC),
        before_ns: Some((start_days + 1) * SECS_PER_DAY * NS_PER_SEC),
    })
}

fn month_range(y: i64, m: u32) -> Option<TimeRange> {
    let start_days = days_from_civil(y, m, 1)?;
    let (ny, nm) = shift_months(y, m, 1);
    let end_days = days_from_civil(ny, nm, 1)?;
    Some(TimeRange {
        after_ns: Some(start_days * SECS_PER_DAY * NS_PER_SEC),
        before_ns: Some(end_days * SECS_PER_DAY * NS_PER_SEC),
    })
}

fn year_range(y: i64) -> Option<TimeRange> {
    let start_days = days_from_civil(y, 1, 1)?;
    let end_days = days_from_civil(y + 1, 1, 1)?;
    Some(TimeRange {
        after_ns: Some(start_days * SECS_PER_DAY * NS_PER_SEC),
        before_ns: Some(end_days * SECS_PER_DAY * NS_PER_SEC),
    })
}

fn most_recent_season_year(season: &str, now_y: i64, now_m: u32) -> i64 {
    let season_end_month = match season {
        "spring" => 5,
        "summer" => 8,
        "fall" | "autumn" => 11,
        "winter" => 2,
        _ => 12,
    };
    if now_m > season_end_month {
        now_y
    } else {
        now_y - 1
    }
}

fn season_range(season: &str, year: i64) -> Option<TimeRange> {
    let (start_y, start_m, end_y, end_m) = match season {
        "spring" => (year, 3, year, 6),
        "summer" => (year, 6, year, 9),
        "fall" | "autumn" => (year, 9, year, 12),
        // Meteorological winter: Dec of `year - 1` through end of Feb of `year`.
        "winter" => (year - 1, 12, year, 3),
        _ => return None,
    };
    let start_days = days_from_civil(start_y, start_m, 1)?;
    let end_days = days_from_civil(end_y, end_m, 1)?;
    Some(TimeRange {
        after_ns: Some(start_days * SECS_PER_DAY * NS_PER_SEC),
        before_ns: Some(end_days * SECS_PER_DAY * NS_PER_SEC),
    })
}

fn classify_residual_media_only(residual: &str) -> (bool, Vec<ItemMediaKind>) {
    let trimmed = super::strip_request_phrasing(residual.trim());
    let words: Vec<String> = trimmed
        .split_whitespace()
        .map(clean_token)
        .filter(|w| !w.is_empty())
        .collect();
    if words.is_empty() {
        return (true, Vec::new());
    }
    let mut kinds: Vec<ItemMediaKind> = Vec::new();
    let mut push_kind = |k: ItemMediaKind| {
        if !kinds.contains(&k) {
            kinds.push(k);
        }
    };
    for w in &words {
        match w.as_str() {
            "a" | "an" | "the" | "my" | "all" | "any" | "every" | "of" | "files" | "file"
            | "items" | "item" | "media" | "everything" | "stuff" | "taken" | "shot"
            | "recorded" | "saved" | "created" => {}
            "photo" | "photos" | "picture" | "pictures" | "pic" | "pics" | "image" | "images"
            | "snapshot" | "snapshots" => push_kind(ItemMediaKind::Image),
            "video" | "videos" | "clip" | "clips" | "movie" | "movies" => {
                push_kind(ItemMediaKind::Video)
            }
            "audio" | "recording" | "recordings" | "memo" | "memos" | "voice" => {
                push_kind(ItemMediaKind::Audio)
            }
            "pdf" | "pdfs" => push_kind(ItemMediaKind::Pdf),
            "note" | "notes" | "doc" | "docs" | "document" | "documents" => {
                push_kind(ItemMediaKind::Text);
                push_kind(ItemMediaKind::Pdf);
            }
            _ => return (false, Vec::new()),
        }
    }
    (true, kinds)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc_secs(y: i64, m: u32, d: u32) -> i64 {
        days_from_civil(y, m, d).unwrap() * SECS_PER_DAY
    }

    #[test]
    fn parses_explicit_date_bounds_and_month_boundaries() {
        let now = utc_secs(2026, 12, 12);
        assert_eq!(
            parse_date_bound("2025-10-31", now),
            Some(utc_secs(2025, 10, 31) * NS_PER_SEC)
        );
        assert_eq!(
            parse_date_bound("2025-11-01", now),
            Some(utc_secs(2025, 11, 1) * NS_PER_SEC)
        );
        assert_eq!(
            parse_date_bound("March 2025", now),
            Some(utc_secs(2025, 3, 1) * NS_PER_SEC)
        );
        assert_eq!(
            parse_date_bound("2024", now),
            Some(utc_secs(2024, 1, 1) * NS_PER_SEC)
        );
        assert_eq!(
            parse_date_bound("last month", now),
            Some(utc_secs(2026, 11, 1) * NS_PER_SEC)
        );
        assert_eq!(
            parse_date_bound("yesterday", now),
            Some(utc_secs(2026, 12, 11) * NS_PER_SEC)
        );
        assert_eq!(parse_date_bound("not a date", now), None);
    }

    #[test]
    fn extracts_combined_nl_time_and_grounded_place_for_pure_media_query() {
        let now = utc_secs(2026, 12, 12);
        let c = extract_nl_time_place("photos from Austin last March", now, |p| {
            p.eq_ignore_ascii_case("Austin")
        });
        assert_eq!(c.place.as_deref(), Some("Austin"));
        assert_eq!(
            c.time_range.after_ns,
            Some(utc_secs(2026, 3, 1) * NS_PER_SEC)
        );
        assert_eq!(
            c.time_range.before_ns,
            Some(utc_secs(2026, 4, 1) * NS_PER_SEC)
        );
        assert!(c.pure_metadata_query);
        assert_eq!(c.inferred_kinds, vec![ItemMediaKind::Image]);
    }

    #[test]
    fn ignores_ambiguous_words_and_ungrounded_places() {
        let now = utc_secs(2026, 12, 12);
        let c1 = extract_nl_time_place("how may I march forward in fall", now, |_| false);
        assert!(!c1.has_constraints());
        assert_eq!(c1.residual_query, "how may I march forward in fall");

        let c2 = extract_nl_time_place("notes in markdown about 2024 tax return", now, |p| {
            p.eq_ignore_ascii_case("Austin")
        });
        assert!(!c2.has_constraints());
    }

    #[test]
    fn handles_multi_word_cities_and_date_ranges() {
        let now = utc_secs(2026, 12, 12);
        let c = extract_nl_time_place(
            "sunset beach in San Francisco from Oct 2025 to Dec 2025",
            now,
            |p| p.eq_ignore_ascii_case("San Francisco"),
        );
        assert_eq!(c.place.as_deref(), Some("San Francisco"));
        assert_eq!(
            c.time_range.after_ns,
            Some(utc_secs(2025, 10, 1) * NS_PER_SEC)
        );
        assert_eq!(
            c.time_range.before_ns,
            Some(utc_secs(2026, 1, 1) * NS_PER_SEC)
        );
        assert!(!c.pure_metadata_query);
        assert_eq!(c.residual_query, "sunset beach");
    }
}
