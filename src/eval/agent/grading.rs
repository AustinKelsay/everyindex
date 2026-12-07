//! Deterministic MCP tool-call and evidence grading helpers for Agent eval tasks.

use super::PiToolCall;
use super::workspace::{canonicalize_with_existing_ancestor, resolve_item_locators_in_workspace};
use crate::catalog::Catalog;
use crate::eval::{AnswerKeySource, segment_meets_localization_threshold, segment_temporal_iou};
use serde_json::Value;
use std::path::Path;

fn contains_item_id(haystack: &str, expected_id: i64) -> bool {
    let target = expected_id.to_string();
    for key in ["\"item_id\"", "\"image_item_id\"", "item_id"] {
        let mut rest = haystack;
        while let Some(pos) = rest.find(key) {
            let after_key = &rest[pos + key.len()..];
            let trimmed = after_key.trim_start();
            if let Some(after_sep) = trimmed
                .strip_prefix(':')
                .or_else(|| trimmed.strip_prefix('='))
            {
                let digits_start = after_sep.trim_start();
                let digits: String = digits_start
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                if digits == target {
                    return true;
                }
            }
            rest = after_key;
        }
    }
    false
}

fn normalize_for_item_match(raw: &str) -> String {
    raw.replace('\\', "/")
        .replace("/u202f", " ")
        .replace("/u202F", " ")
        .replace('\u{202f}', " ")
        .to_ascii_lowercase()
}

fn result_text_matches_expected_item(
    result_text: &str,
    expected_items: &[String],
    original_sources: &[AnswerKeySource],
    copied_sources: &[AnswerKeySource],
    catalog: &Catalog,
) -> bool {
    let norm_res = normalize_for_item_match(result_text);
    for expected in expected_items {
        let norm_expected = normalize_for_item_match(expected);
        let stripped_rel = copied_sources
            .iter()
            .find_map(|src| {
                norm_expected.strip_prefix(&format!("{}/", src.name.to_ascii_lowercase()))
            })
            .unwrap_or(&norm_expected);
        let basename = Path::new(stripped_rel)
            .file_name()
            .and_then(|f| f.to_str())
            .filter(|b| !b.is_empty());

        let resolved_item_ids: Vec<i64> =
            resolve_item_locators_in_workspace(original_sources, copied_sources, expected)
                .into_iter()
                .filter_map(|loc| catalog.match_for_locator(&loc, 0).ok())
                .map(|m| m.item_id)
                .collect();

        if norm_res.contains(&norm_expected) || norm_res.contains(stripped_rel) {
            return true;
        }
        if let Some(base) = basename
            && norm_res.contains(base)
        {
            return true;
        }
        if resolved_item_ids
            .into_iter()
            .any(|id| contains_item_id(result_text, id))
        {
            return true;
        }
    }
    false
}

/// Verifies expected-item evidence strictly against non-error EIDX MCP tool **results** (never
/// treating tool call arguments alone as proof of a match). When `"peek"` is required, at least
/// one non-error `peek` call's result must match an expected item.
pub(super) fn expected_item_appeared_in_mcp_results(
    calls: &[PiToolCall],
    expected_items: &[String],
    require_peek_evidence: bool,
    original_sources: &[AnswerKeySource],
    copied_sources: &[AnswerKeySource],
    catalog: &Catalog,
) -> bool {
    calls.iter().any(|call| {
        if !call.is_mcp || call.is_error {
            return false;
        }
        if require_peek_evidence
            && !call
                .canonical_mcp_tool
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case("peek"))
        {
            return false;
        }
        let Some(ref res) = call.result_text else {
            return false;
        };
        result_text_matches_expected_item(
            res,
            expected_items,
            original_sources,
            copied_sources,
            catalog,
        )
    })
}

fn call_requested_peek_view(call: &PiToolCall, expected_view: &str) -> bool {
    let Some(ref args) = call.arguments_json else {
        return false;
    };
    if let Some(views) = args.get("views").and_then(Value::as_array)
        && views
            .iter()
            .filter_map(Value::as_str)
            .any(|v| v.eq_ignore_ascii_case(expected_view))
    {
        return true;
    }
    if let Some(view) = args.get("view").and_then(Value::as_str)
        && view.eq_ignore_ascii_case(expected_view)
    {
        return true;
    }
    expected_view.eq_ignore_ascii_case("keyframe")
        && args.get("keyframe").and_then(Value::as_bool) == Some(true)
}

pub(super) fn normalize_exact_locator(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    canonicalize_with_existing_ancestor(Path::new(trimmed))
        .to_string_lossy()
        .replace('\\', "/")
}

pub(super) fn path_is_within_root(norm_path: &str, norm_root: &str) -> bool {
    norm_path == norm_root
        || norm_path
            .strip_prefix(norm_root)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn extract_segment_ranges_from_text(text: &str) -> Vec<(u64, u64)> {
    let mut ranges = Vec::new();
    // 1. Parse JSON segment { start_ms, end_ms } if text is JSON.
    if let Ok(val) = serde_json::from_str::<Value>(text) {
        let mut stack = vec![&val];
        while let Some(cur) = stack.pop() {
            match cur {
                Value::Object(map) => {
                    if let (Some(s), Some(e)) = (
                        map.get("start_ms").and_then(Value::as_u64),
                        map.get("end_ms").and_then(Value::as_u64),
                    ) && e > s
                    {
                        ranges.push((s, e));
                    }
                    for v in map.values() {
                        stack.push(v);
                    }
                }
                Value::Array(items) => {
                    for v in items {
                        stack.push(v);
                    }
                }
                _ => {}
            }
        }
    }
    // 2. Parse `#start-end` timestamp suffixes (e.g. `recording.mov#15000-30000`).
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'#' {
            let mut j = i + 1;
            let start_pos = j;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > start_pos && j < bytes.len() && bytes[j] == b'-' {
                let s_str = &text[start_pos..j];
                j += 1;
                let end_pos = j;
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                if j > end_pos
                    && let (Ok(s), Ok(e)) = (s_str.parse::<u64>(), text[end_pos..j].parse::<u64>())
                    && e > s
                {
                    ranges.push((s, e));
                }
            }
        }
        i += 1;
    }
    ranges
}

enum KeyframeTimestamp {
    Absent,
    Valid(u64),
    Malformed,
}

fn extract_keyframe_timestamp(val: &Value) -> KeyframeTimestamp {
    let Some(kf) = val.get("keyframe") else {
        return KeyframeTimestamp::Absent;
    };
    let Some(ts_val) = kf.get("timestamp_ms") else {
        return KeyframeTimestamp::Absent;
    };
    match ts_val.as_u64() {
        Some(ts) => KeyframeTimestamp::Valid(ts),
        None => KeyframeTimestamp::Malformed,
    }
}

pub(super) fn peek_call_satisfies_view_and_segment(
    call: &PiToolCall,
    expected_view: &str,
    expected_segment_range_ms: Option<[i64; 2]>,
    expected_items: &[String],
    original_sources: &[AnswerKeySource],
    copied_sources: &[AnswerKeySource],
    catalog: &Catalog,
) -> bool {
    if !call.is_mcp
        || call.is_error
        || !call
            .canonical_mcp_tool
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case("peek"))
    {
        return false;
    }
    if !call_requested_peek_view(call, expected_view) {
        return false;
    }
    // Keyframe peeks MUST return an actual image content block (never text-only metadata).
    if expected_view.eq_ignore_ascii_case("keyframe") && !call.has_image_block {
        return false;
    }
    if !expected_items.is_empty() {
        let Some(ref res) = call.result_text else {
            return false;
        };
        if !result_text_matches_expected_item(
            res,
            expected_items,
            original_sources,
            copied_sources,
            catalog,
        ) {
            return false;
        }
    }
    if let Some([exp_start, exp_end]) = expected_segment_range_ms
        && exp_start >= 0
        && exp_end > exp_start
    {
        // Strictly extract segment/keyframe timestamps from the tool RESULT text (never request arguments).
        let Some(ref res) = call.result_text else {
            return false;
        };
        let exp = [exp_start as u64, exp_end as u64];
        if expected_view.eq_ignore_ascii_case("keyframe") {
            let Ok(val) = serde_json::from_str::<Value>(res) else {
                return false;
            };
            let temporal_ok = match extract_keyframe_timestamp(&val) {
                KeyframeTimestamp::Valid(ts) => {
                    // When keyframe.timestamp_ms is present and valid, require strict half-open
                    // [start, end) containment and NEVER fall back to segment IoU.
                    ts >= exp[0] && ts < exp[1]
                }
                KeyframeTimestamp::Malformed => {
                    // Present-but-malformed keyframe.timestamp_ms (float, string, negative, null)
                    // MUST fail immediately without falling back to segment IoU.
                    false
                }
                KeyframeTimestamp::Absent => {
                    // Only fall back to segment temporal IoU >= 0.5 when keyframe.timestamp_ms is absent.
                    let seg_obj = val.get("segment").unwrap_or(&val);
                    match (
                        seg_obj.get("start_ms").and_then(Value::as_i64),
                        seg_obj.get("end_ms").and_then(Value::as_i64),
                    ) {
                        (Some(s), Some(e)) if s >= 0 && e > s => {
                            segment_temporal_iou(s as u64, e as u64, exp)
                                >= crate::eval::SEGMENT_IOU_THRESHOLD - 1e-9
                        }
                        _ => false,
                    }
                }
            };
            if !temporal_ok {
                return false;
            }
        } else {
            let ranges = extract_segment_ranges_from_text(res);
            if !ranges
                .into_iter()
                .any(|(s, e)| segment_meets_localization_threshold(s, e, exp))
            {
                return false;
            }
        }
    }
    true
}

pub(super) fn call_is_valid_image_search(call: &PiToolCall) -> bool {
    if !call.is_mcp
        || call.is_error
        || !call
            .canonical_mcp_tool
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case("search"))
    {
        return false;
    }
    let Some(ref args) = call.arguments_json else {
        return false;
    };
    let has_image_path = args
        .get("image_path")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    let has_image_item_id = match args.get("image_item_id") {
        Some(Value::Number(n)) => n.as_i64().is_some_and(|id| id > 0),
        Some(Value::String(s)) => !s.trim().is_empty(),
        _ => false,
    };
    has_image_path || has_image_item_id
}
