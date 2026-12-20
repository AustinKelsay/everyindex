//! Amazon Kindle `My Clippings.txt` parser (ADR 0037).
//!
//! Parses line-anchored `==========`-delimited clipping blocks with UTF-8 BOM /
//! directional-mark normalization, balanced trailing `(Author)` extraction,
//! Highlight & Note metadata (page, location, English/ISO date formats), and exact
//! duplicate filtering.

use super::{
    MAX_ITEM_BYTES, MAX_READING_FILE_BYTES, MAX_READING_ITEMS, is_local_regular_file,
    list_sorted_entries_bounded, list_sorted_subdirs, read_bounded_file, read_file_prefix,
    sanitize_header_field, truncate_utf8,
};
use crate::connector::{
    ConnectorError, LocalFolderConnector,
    chat_exports::parse_iso_timestamp_ns,
    native::{self, Inventory},
};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use time::{Date, Month, PrimitiveDateTime, Time};

const KINDLE_SEPARATOR: &str = "==========";

pub(super) fn is_kindle_root(root: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(root) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return false;
    }
    if meta.is_file() {
        return is_kindle_file(root);
    }
    if meta.is_dir() {
        if direct_kindle_files(root).next().is_some() {
            return true;
        }
        // Check 1 level of sorted non-symlink child directories (e.g. combined reading folder or Kindle `documents/`).
        for sub in list_sorted_subdirs(root) {
            if direct_kindle_files(&sub).next().is_some() {
                return true;
            }
        }
    }
    false
}

fn is_kindle_file(path: &Path) -> bool {
    if !path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
    {
        return false;
    }
    let Some(prefix) = read_file_prefix(path, 32 * 1024) else {
        return false;
    };
    let text = String::from_utf8_lossy(&prefix);
    let mut has_sep = false;
    let mut has_meta = false;
    let mut non_empty_seen = 0usize;
    let mut second_non_empty_is_meta = false;

    for line in text.lines() {
        let trimmed = strip_bidi_and_bom(line).trim();
        if trimmed.is_empty() {
            continue;
        }
        non_empty_seen += 1;
        if trimmed == KINDLE_SEPARATOR {
            has_sep = true;
        } else if is_kindle_meta_line(trimmed) {
            has_meta = true;
            if non_empty_seen == 2 {
                second_non_empty_is_meta = true;
            }
        }
        if (has_sep && has_meta) || second_non_empty_is_meta {
            return true;
        }
    }
    false
}

fn direct_kindle_files(dir: &Path) -> impl Iterator<Item = PathBuf> {
    list_sorted_entries_bounded(dir)
        .into_iter()
        .filter(|p| is_local_regular_file(p) && is_kindle_file(p))
}

pub(super) fn scan_root(
    root: &Path,
    prefix: &str,
    inventory: &mut Inventory,
    count: &mut usize,
) -> Result<(), ConnectorError> {
    let meta = fs::symlink_metadata(root).map_err(ConnectorError::Io)?;
    if meta.is_file() {
        return scan_file(root, prefix, inventory, count, true);
    }
    let mut files: Vec<PathBuf> = direct_kindle_files(root).collect();
    for sub in list_sorted_subdirs(root) {
        files.extend(direct_kindle_files(&sub));
    }
    files.sort();
    files.dedup();
    for path in files {
        if *count >= MAX_READING_ITEMS {
            break;
        }
        scan_file(&path, prefix, inventory, count, false)?;
    }
    Ok(())
}

fn scan_file(
    path: &Path,
    prefix: &str,
    inventory: &mut Inventory,
    count: &mut usize,
    is_single_file_root: bool,
) -> Result<(), ConnectorError> {
    let Some(bytes) = read_bounded_file(path, MAX_READING_FILE_BYTES, is_single_file_root)? else {
        return Ok(());
    };
    let text = String::from_utf8_lossy(&bytes);
    let mut seen_hashes: HashSet<String> = HashSet::new();

    // Split only on standalone `==========` separator lines (never mid-quote!).
    let mut block_lines: Vec<&str> = Vec::new();
    let flush_block = |lines: &mut Vec<&str>,
                       inventory: &mut Inventory,
                       count: &mut usize,
                       seen_hashes: &mut HashSet<String>| {
        if lines.is_empty() || *count >= MAX_READING_ITEMS {
            lines.clear();
            return;
        }
        let Some(clip) = parse_clipping_lines(lines) else {
            lines.clear();
            return;
        };
        lines.clear();

        let dedup_key = format!(
            "{}\0{}\0{}\0{}\0{}",
            clip.book, clip.author, clip.kind, clip.location, clip.body
        );
        let hash = LocalFolderConnector::hash_str(&dedup_key);
        if !seen_hashes.insert(hash.clone()) {
            return;
        }
        let short = &hash[..24];
        let locator = format!("{prefix}/reading/kindle/{short}");
        if inventory.contains(&locator) {
            return;
        }

        let mut rendered = format!("Source: Kindle\nBook: {}\n", clip.book);
        if !clip.author.is_empty() {
            rendered.push_str(&format!("Author: {}\n", clip.author));
        }
        rendered.push_str(&format!("Kind: {}\n", clip.kind));
        if !clip.location.is_empty() {
            rendered.push_str(&format!("Location: {}\n", clip.location));
        }
        rendered.push_str(&format!("Date: {}\n\n", native::date(clip.added_ns)));
        let remaining = MAX_ITEM_BYTES.saturating_sub(rendered.len() + 2);
        rendered.push_str(truncate_utf8(&clip.body, remaining));
        rendered.push('\n');

        let rel_path = format!(
            "Kindle/{}/{}-{}.txt",
            native::component(&clip.book),
            clip.kind.to_ascii_lowercase(),
            &short[..8]
        );
        inventory.text(locator, rel_path, rendered, clip.added_ns, clip.added_ns);
        *count += 1;
    };

    for raw_line in text.lines() {
        let trimmed = strip_bidi_and_bom(raw_line).trim();
        if trimmed == KINDLE_SEPARATOR {
            flush_block(&mut block_lines, inventory, count, &mut seen_hashes);
            if *count >= MAX_READING_ITEMS {
                break;
            }
        } else {
            block_lines.push(raw_line);
        }
    }
    flush_block(&mut block_lines, inventory, count, &mut seen_hashes);
    Ok(())
}

struct KindleClipping {
    book: String,
    author: String,
    kind: &'static str,
    location: String,
    added_ns: Option<i64>,
    body: String,
}

fn parse_clipping_lines(raw_lines: &[&str]) -> Option<KindleClipping> {
    let mut lines = raw_lines
        .iter()
        .map(|l| strip_bidi_and_bom(l).trim_end_matches('\r'))
        .skip_while(|l| l.trim().is_empty());

    let title_line = lines.next()?.trim();
    if title_line.is_empty() {
        return None;
    }
    let meta_line = sanitize_header_field(lines.next()?);
    if !is_kindle_meta_line(&meta_line) {
        return None;
    }
    let body_lines: Vec<&str> = lines.skip_while(|l| l.trim().is_empty()).collect();
    let body = body_lines.join("\n").trim().to_string();
    if body.is_empty() {
        // Kindle Bookmarks have an empty body; skip them cleanly.
        return None;
    }

    let (book, author) = split_title_and_author(title_line);
    let (kind, location, added_ns) = parse_meta_line(&meta_line);
    Some(KindleClipping {
        book,
        author,
        kind,
        location,
        added_ns,
        body,
    })
}

fn strip_bidi_and_bom(s: &str) -> &str {
    s.trim_start_matches(|c: char| {
        matches!(
            c,
            '\u{FEFF}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}'
        )
    })
}

fn is_kindle_meta_line(line: &str) -> bool {
    let trimmed = line.trim_start();
    if !trimmed.starts_with("- ") {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.contains("highlight")
        || lower.contains("note")
        || lower.contains("bookmark")
        || lower.contains("location")
        || lower.contains("loc.")
        || lower.contains("added on")
}

/// Split `Book Title (Edition) (Author Name)` using the LAST balanced parenthesized group.
fn split_title_and_author(raw: &str) -> (String, String) {
    let clean = sanitize_header_field(raw);
    if clean.ends_with(')') {
        let mut depth = 0usize;
        for (idx, ch) in clean.char_indices().rev() {
            match ch {
                ')' => depth += 1,
                '(' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        let book = clean[..idx].trim();
                        let author = clean[idx + 1..clean.len() - 1].trim();
                        if !book.is_empty() && !author.is_empty() {
                            return (book.to_string(), author.to_string());
                        }
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    (clean, String::new())
}

fn find_ascii_ci(haystack: &str, needle_lower: &str) -> Option<usize> {
    let lower = haystack.to_ascii_lowercase();
    lower.find(needle_lower)
}

fn parse_meta_line(line: &str) -> (&'static str, String, Option<i64>) {
    let lower = line.to_ascii_lowercase();
    let kind =
        if lower.contains("your note") || lower.contains("note on") || lower.starts_with("- note ")
        {
            "Note"
        } else if lower.contains("your bookmark")
            || lower.contains("bookmark on")
            || lower.starts_with("- bookmark ")
        {
            "Bookmark"
        } else {
            "Highlight"
        };

    let mut loc_parts = Vec::new();
    let mut added_ns = None;
    for seg in line.split('|') {
        let s = seg.trim();
        if let Some(idx) = find_ascii_ci(s, "added on ") {
            let after_added = s[idx + "added on ".len()..].trim();
            added_ns = parse_kindle_date(after_added);
            continue;
        }
        if let Some(idx) = find_ascii_ci(s, "page ") {
            let part = sanitize_header_field(&s[idx..]);
            if !part.is_empty() && !loc_parts.contains(&part) {
                loc_parts.push(part);
            }
        }
        if let Some(idx) = find_ascii_ci(s, "location ").or_else(|| find_ascii_ci(s, "loc. ")) {
            let part = sanitize_header_field(&s[idx..]);
            if !part.is_empty() && !loc_parts.contains(&part) {
                loc_parts.push(part);
            }
        }
    }
    let location = sanitize_header_field(&loc_parts.join(", "));
    (kind, location, added_ns)
}

/// Parse Kindle dates like:
/// - `Tuesday, January 14, 2025 9:15:30 PM`
/// - `Tuesday 14 January 2025 21:15:30`
/// - `January 14, 2025 at 9:15:30 AM GMT`
/// - `2025-01-14 21:15:30` (ISO fallback)
fn parse_kindle_date(raw: &str) -> Option<i64> {
    let clean = sanitize_header_field(raw);
    if let Some(iso_ns) = parse_iso_timestamp_ns(&clean) {
        return Some(iso_ns);
    }

    // Tokenize, dropping optional leading weekday (with or without comma) and optional `"at"` / TZ.
    let mut tokens: Vec<&str> = clean.split_whitespace().collect();
    if tokens
        .first()
        .is_some_and(|w| is_weekday_word(w.trim_end_matches(',')))
    {
        tokens.remove(0);
    }
    if tokens.len() < 4 {
        return None;
    }

    let (year, month, day, mut time_idx) = if let Some(m) = parse_month_name(tokens[0]) {
        let d: u8 = tokens[1].trim_end_matches(',').parse().ok()?;
        let y: i32 = tokens[2].trim_end_matches(',').parse().ok()?;
        (y, m, d, 3usize)
    } else if let Ok(d) = tokens[0].trim_end_matches(',').parse::<u8>() {
        let m = parse_month_name(tokens[1])?;
        let y: i32 = tokens[2].trim_end_matches(',').parse().ok()?;
        (y, m, d, 3usize)
    } else {
        return None;
    };

    if !(1970..=2200).contains(&year) {
        return None;
    }
    if tokens
        .get(time_idx)
        .is_some_and(|t| t.eq_ignore_ascii_case("at"))
    {
        time_idx += 1;
    }
    if time_idx >= tokens.len() {
        return None;
    }
    let mut time_tokens = tokens[time_idx..].to_vec();
    if time_tokens.len() >= 2
        && matches!(
            time_tokens.last().unwrap().to_ascii_uppercase().as_str(),
            "GMT" | "UTC" | "Z"
        )
    {
        time_tokens.pop();
    }

    let date = Date::from_calendar_date(year, month, day).ok()?;
    let time_str = time_tokens.join(" ");
    let (h, min, sec) = parse_time_hms(&time_str)?;
    let time = Time::from_hms(h, min, sec).ok()?;
    let dt = PrimitiveDateTime::new(date, time).assume_utc();
    i64::try_from(dt.unix_timestamp_nanos()).ok()
}

fn is_weekday_word(w: &str) -> bool {
    matches!(
        w.to_ascii_lowercase().as_str(),
        "monday"
            | "tuesday"
            | "wednesday"
            | "thursday"
            | "friday"
            | "saturday"
            | "sunday"
            | "mon"
            | "tue"
            | "wed"
            | "thu"
            | "fri"
            | "sat"
            | "sun"
    )
}

fn parse_month_name(raw: &str) -> Option<Month> {
    match raw
        .trim_end_matches([',', '.'])
        .to_ascii_lowercase()
        .as_str()
    {
        "january" | "jan" => Some(Month::January),
        "february" | "feb" => Some(Month::February),
        "march" | "mar" => Some(Month::March),
        "april" | "apr" => Some(Month::April),
        "may" => Some(Month::May),
        "june" | "jun" => Some(Month::June),
        "july" | "jul" => Some(Month::July),
        "august" | "aug" => Some(Month::August),
        "september" | "sep" | "sept" => Some(Month::September),
        "october" | "oct" => Some(Month::October),
        "november" | "nov" => Some(Month::November),
        "december" | "dec" => Some(Month::December),
        _ => None,
    }
}

fn parse_time_hms(raw: &str) -> Option<(u8, u8, u8)> {
    let upper = raw.trim().replace('.', "").to_ascii_uppercase();
    let (core, meridiem) = if let Some(t) = upper.strip_suffix("AM") {
        (t.trim(), Some(false))
    } else if let Some(t) = upper.strip_suffix("PM") {
        (t.trim(), Some(true))
    } else {
        (upper.as_str(), None)
    };
    let mut parts = core.split(':');
    let mut h: u8 = parts.next()?.parse().ok()?;
    let m: u8 = parts.next()?.parse().ok()?;
    let s: u8 = parts.next().map_or(Some(0), |v| v.parse().ok())?;
    if parts.next().is_some() || m > 59 || s > 59 {
        return None;
    }
    match meridiem {
        Some(false) => {
            if h == 0 || h > 12 {
                return None;
            }
            if h == 12 {
                h = 0;
            }
        }
        Some(true) => {
            if h == 0 || h > 12 {
                return None;
            }
            if h != 12 {
                h += 12;
            }
        }
        None => {
            if h > 23 {
                return None;
            }
        }
    }
    Some((h, m, s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kindle_handles_embedded_equals_single_clipping_and_highlight_vs_note() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("My Clippings.txt");
        // Single highlight containing `==========` inline, plus Note with identical text, plus UK/at date.
        fs::write(
            &file,
            "\u{FEFF}Designing Data-Intensive Applications (2nd Edition) (Martin Kleppmann)\r\n\
             - Highlight Loc. 100-110 | Added on Tuesday 14 January 2025 at 21:15:30 GMT\r\n\
             \r\n\
             ASCII rule inside highlight: ==================== stays intact.\r\n\
             ==========\r\n\
             Designing Data-Intensive Applications (2nd Edition) (Martin Kleppmann)\r\n\
             - Note Loc. 100-110 | Added on 2025-01-15T09:00:00Z\r\n\
             \r\n\
             ASCII rule inside highlight: ==================== stays intact.\r\n",
        )
        .unwrap();

        assert!(is_kindle_root(&file));
        let mut inv = Inventory::default();
        let mut count = 0;
        scan_root(&file, "notes://root", &mut inv, &mut count).unwrap();
        assert_eq!(
            count, 2,
            "Highlight and Note with identical text must not collide"
        );
        let texts = inv.text_values();
        assert!(texts.iter().any(|t| {
            t.contains("Kind: Highlight")
                && t.contains("Author: Martin Kleppmann")
                && t.contains("Book: Designing Data-Intensive Applications (2nd Edition)")
                && t.contains("Date: 2025-01-14")
                && t.contains("====================")
        }));
        assert!(
            texts
                .iter()
                .any(|t| t.contains("Kind: Note") && t.contains("Date: 2025-01-15"))
        );

        // Single clipping without trailing separator still passes sniffing!
        let single = tmp.path().join("single.txt");
        fs::write(
            &single,
            "Short Book (Jane Doe)\n- Your Highlight on Page 12 | Location 42 | Added on January 5, 2025 8:00:00 AM\n\nOne single quote.\n",
        )
        .unwrap();
        assert!(is_kindle_root(&single));
    }
}
