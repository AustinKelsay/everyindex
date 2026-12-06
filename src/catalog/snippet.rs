//! Bounded text shaping shared by Match snippets and Peek excerpts.

pub(super) fn format_timestamp_ms(ms: i64) -> String {
    let total_secs = (ms.max(0) / 1000) as u64;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins:02}:{secs:02}")
}

pub(super) fn format_compact_snippet(
    raw_snippet: &str,
    fallback: &str,
    max_chars: usize,
) -> String {
    let collapsed = collapse_whitespace(raw_snippet);
    let source_text = if collapsed.is_empty() {
        fallback
    } else {
        collapsed.as_str()
    };
    truncate_chars(source_text, max_chars)
}

fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len().min(256));
    let mut prev_space = true;
    for ch in input.chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

pub(super) fn truncate_chars(input: &str, max_chars: usize) -> String {
    let count = input.chars().count();
    if count <= max_chars {
        return input.to_string();
    }
    let keep = max_chars.saturating_sub(3);
    let mut out: String = input.chars().take(keep).collect();
    out.push_str("...");
    out
}

pub(super) fn normalize_unicode_spaces(input: &str) -> String {
    input
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect()
}
