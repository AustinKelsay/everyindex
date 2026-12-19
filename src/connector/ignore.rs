//! Zero-dependency `.eidxignore`, built-in cache directory skips, and per-Source
//! `--exclude` glob matcher (ADR 0028).
//!
//! All matching runs in guaranteed polynomial/linear time (no backtracking regexes),
//! never follows symlinks, opens files with `O_NOFOLLOW | O_NONBLOCK` on Unix so FIFOs
//! cannot hang scans, never opens macOS `SF_DATALESS` iCloud placeholders, and caps
//! `.eidxignore` file reads at 64 KiB and 1,024 rules per file.

use crate::connector::IcloudDriveConnector;
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::path::Path;

/// Name of the optional per-directory ignore file honored by local and iCloud Sources.
pub const EIDXIGNORE_FILE_NAME: &str = ".eidxignore";

/// Standard Cache Directory Tagging Specification marker file (`CACHEDIR.TAG`).
pub const CACHEDIR_TAG_FILE_NAME: &str = "CACHEDIR.TAG";

/// Mandatory 43-byte prefix defined by <https://bford.info/cachedir/>.
pub const CACHEDIR_TAG_SIGNATURE: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";

/// Built-in low-precedence directory names skipped automatically across tree Sources.
pub const DEFAULT_IGNORED_DIRS: &[&str] = &["node_modules", "__pycache__"];

/// Maximum bytes read from a single `.eidxignore` file (64 KiB).
pub const MAX_EIDXIGNORE_BYTES: u64 = 64 * 1024;

/// Maximum rules loaded from a single `.eidxignore` file.
pub const MAX_RULES_PER_FILE: usize = 1024;

/// Maximum active `.eidxignore` rules held simultaneously along an ancestor chain.
pub const MAX_TOTAL_FILE_RULES: usize = 4096;

/// Maximum per-Source `--exclude` patterns stored in the Catalog.
pub const MAX_EXCLUDE_PATTERNS_PER_SOURCE: usize = 256;

/// Maximum byte length of a single `--exclude` pattern.
pub const MAX_EXCLUDE_PATTERN_BYTES: usize = 256;

/// Validates a user-supplied `--exclude` pattern (CLI or Catalog API) and returns its
/// normalized trimmed form.
pub fn validate_exclude_pattern(raw: &str) -> Result<String, String> {
    let trimmed = trim_unescaped_trailing_spaces(raw);
    if trimmed.is_empty() {
        return Err("exclude pattern cannot be empty".to_string());
    }
    if trimmed.len() > MAX_EXCLUDE_PATTERN_BYTES {
        return Err(format!(
            "exclude pattern exceeds maximum length of {MAX_EXCLUDE_PATTERN_BYTES} bytes"
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err("exclude pattern cannot contain control characters or newlines".to_string());
    }
    if trimmed.starts_with('#') {
        return Err(
            "exclude pattern cannot start with '#' (escape literal '#' as '\\#')".to_string(),
        );
    }
    if has_parent_traversal_segment(trimmed) {
        return Err("exclude pattern cannot contain '..' path traversal segments".to_string());
    }
    if IgnoreRule::parse("", trimmed).is_none() {
        return Err(format!("invalid exclude pattern '{trimmed}'"));
    }
    Ok(trimmed.to_string())
}

fn has_parent_traversal_segment(pattern: &str) -> bool {
    let rest = pattern.strip_prefix('!').unwrap_or(pattern);
    rest.split('/').any(|seg| seg == "..")
}

fn trim_unescaped_trailing_spaces(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut end = bytes.len();
    while end > 0 && matches!(bytes[end - 1], b' ' | b'\t') {
        // Count preceding backslashes to distinguish escaped `\ ` from trailing whitespace.
        let mut slashes = 0usize;
        let mut idx = end - 1;
        while idx > 0 && bytes[idx - 1] == b'\\' {
            slashes += 1;
            idx -= 1;
        }
        if slashes % 2 == 1 {
            break;
        }
        end -= 1;
    }
    &line[..end]
}

fn split_rel_segments(rel_path: &str) -> Vec<&str> {
    rel_path
        .trim_matches('/')
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect()
}

#[derive(Debug, Clone)]
struct IgnoreRule {
    /// Directory relative to Source root where this rule is scoped (`""` for Source root).
    base_dir: String,
    base_segments: Vec<String>,
    negated: bool,
    dir_only: bool,
    anchored: bool,
    segments: Vec<String>,
}

impl IgnoreRule {
    fn parse(base_dir: &str, raw_line: &str) -> Option<Self> {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let line = trim_unescaped_trailing_spaces(line);
        if line.is_empty() || line.starts_with('#') {
            return None;
        }

        let (negated, rest) = if let Some(after) = line.strip_prefix('!') {
            (true, after)
        } else if let Some(after) = line.strip_prefix("\\#") {
            return Self::finish_parse(base_dir, false, &format!("#{after}"));
        } else if let Some(after) = line.strip_prefix("\\!") {
            return Self::finish_parse(base_dir, false, &format!("!{after}"));
        } else {
            (false, line)
        };

        Self::finish_parse(base_dir, negated, rest)
    }

    fn finish_parse(base_dir: &str, negated: bool, pattern: &str) -> Option<Self> {
        if pattern.is_empty() {
            return None;
        }
        let (dir_only, pat) = match pattern.strip_suffix('/') {
            Some(stripped) => (true, stripped.trim_end_matches('/')),
            None => (false, pattern),
        };
        if pat.is_empty() {
            return None;
        }
        let (leading_slash, pat) = match pat.strip_prefix('/') {
            Some(stripped) => (true, stripped.trim_start_matches('/')),
            None => (false, pat),
        };
        if pat.is_empty() {
            return None;
        }
        let anchored = leading_slash || pat.contains('/');
        let mut segments: Vec<String> = Vec::new();
        for seg in pat.split('/').filter(|s| !s.is_empty() && *s != ".") {
            if seg == ".." {
                return None;
            }
            // Collapse consecutive `**` segments.
            if seg == "**" && segments.last().is_some_and(|prev| prev == "**") {
                continue;
            }
            segments.push(seg.to_owned());
        }
        if segments.is_empty() {
            return None;
        }
        let clean_base = base_dir.trim_matches('/').to_owned();
        let base_segments = split_rel_segments(&clean_base)
            .into_iter()
            .map(str::to_owned)
            .collect();
        Some(Self {
            base_dir: clean_base,
            base_segments,
            negated,
            dir_only,
            anchored,
            segments,
        })
    }

    /// Strips this rule's `base_segments` prefix from `segs`. Returns `None` if `segs` is
    /// outside (or equal to) this rule's base directory.
    fn relative_subsegments<'a>(&self, segs: &'a [&'a str]) -> Option<&'a [&'a str]> {
        if self.base_segments.is_empty() {
            return (!segs.is_empty()).then_some(segs);
        }
        if segs.len() <= self.base_segments.len() {
            return None;
        }
        for (a, b) in self.base_segments.iter().zip(segs.iter()) {
            if a != b {
                return None;
            }
        }
        Some(&segs[self.base_segments.len()..])
    }

    /// Direct match against a single target path `segs` (NO ancestor loop; ancestor state is
    /// tracked per prefix in `IgnoreMatcher::is_ignored` so `!dir/` never wipes deeper ignores).
    fn matches_direct(&self, segs: &[&str], is_dir: bool) -> bool {
        if self.dir_only && !is_dir {
            return false;
        }
        let Some(sub_segs) = self.relative_subsegments(segs) else {
            return false;
        };
        if self.anchored {
            match_path_segments(&self.segments, sub_segs)
        } else {
            if self.segments.len() == 1 && self.segments[0] == "**" {
                return true;
            }
            sub_segs
                .last()
                .is_some_and(|leaf| match_segment(&self.segments[0], leaf))
        }
    }

    /// Conservative check: could this negation rule match any descendant inside `dir_segs`?
    /// Used solely to decide whether `WalkDir` can prune `dir_segs` early.
    fn could_negate_descendant(&self, dir_segs: &[&str]) -> bool {
        if !self.negated {
            return false;
        }
        if !self.base_segments.is_empty() {
            let shared = self
                .base_segments
                .iter()
                .zip(dir_segs.iter())
                .take_while(|(a, b)| a.as_str() == **b)
                .count();
            if shared < self.base_segments.len().min(dir_segs.len()) {
                return false;
            }
            if dir_segs.len() < self.base_segments.len() {
                // `dir_segs` is a strict ancestor of `base_segments`: rule lives deeper inside.
                return true;
            }
        }
        if !self.anchored {
            // Unanchored negation like `!keep.md` can match inside any directory.
            return true;
        }
        let sub_dir = &dir_segs[self.base_segments.len()..];
        if sub_dir.is_empty() {
            return true;
        }
        pattern_can_enter_dir(&self.segments, sub_dir)
    }
}

/// Returns true if `pat_segs` could match some path strictly under `dir_segs`.
fn pattern_can_enter_dir(pat_segs: &[String], dir_segs: &[&str]) -> bool {
    let m = dir_segs.len();
    let mut dp = vec![false; m + 1];
    dp[0] = true;
    for seg in pat_segs {
        if seg == "**" && dp.iter().any(|&v| v) {
            return true;
        }
        let mut next = vec![false; m + 1];
        for j in 0..m {
            if dp[j] && match_segment(seg, dir_segs[j]) {
                next[j + 1] = true;
            }
        }
        dp = next;
        if dp[m] {
            return true;
        }
    }
    false
}

/// Linear-time DP path-segment glob matching supporting `**`.
/// A trailing `**` in a multi-segment pattern (`foo/**`) requires at least one segment
/// underneath `foo` so it matches entries inside directory `foo`, never a regular file `foo`.
fn match_path_segments(pat_segs: &[String], path_segs: &[&str]) -> bool {
    let m = path_segs.len();
    let p_len = pat_segs.len();
    let mut dp = vec![false; m + 1];
    dp[0] = true;
    for (idx, pat) in pat_segs.iter().enumerate() {
        let mut next = vec![false; m + 1];
        if pat == "**" {
            let require_one = p_len > 1 && idx + 1 == p_len;
            let mut seen = false;
            for j in 0..=m {
                if require_one {
                    next[j] = seen;
                    seen |= dp[j];
                } else {
                    seen |= dp[j];
                    next[j] = seen;
                }
            }
        } else {
            for j in 0..m {
                if dp[j] && match_segment(pat, path_segs[j]) {
                    next[j + 1] = true;
                }
            }
        }
        dp = next;
    }
    dp[m]
}

#[derive(Debug, Clone)]
enum SegToken {
    Star,
    AnyChar,
    Literal(char),
    Class {
        negated: bool,
        ranges: Vec<(char, char)>,
    },
}

fn parse_segment_tokens(pattern: &str) -> Vec<SegToken> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut tokens = Vec::with_capacity(chars.len());
    let mut i = 0usize;
    while i < chars.len() {
        match chars[i] {
            '\\' if i + 1 < chars.len() => {
                tokens.push(SegToken::Literal(chars[i + 1]));
                i += 2;
            }
            '*' => {
                if !matches!(tokens.last(), Some(SegToken::Star)) {
                    tokens.push(SegToken::Star);
                }
                i += 1;
            }
            '?' => {
                tokens.push(SegToken::AnyChar);
                i += 1;
            }
            '[' => {
                if let Some((tok, next_i)) = parse_char_class(&chars, i) {
                    tokens.push(tok);
                    i = next_i;
                } else {
                    tokens.push(SegToken::Literal('['));
                    i += 1;
                }
            }
            c => {
                tokens.push(SegToken::Literal(c));
                i += 1;
            }
        }
    }
    tokens
}

fn parse_char_class(chars: &[char], start: usize) -> Option<(SegToken, usize)> {
    let mut i = start + 1;
    if i >= chars.len() {
        return None;
    }
    let negated = matches!(chars[i], '!' | '^');
    if negated {
        i += 1;
    }
    let mut ranges = Vec::new();
    let mut first = true;
    while i < chars.len() {
        if chars[i] == ']' && !first {
            return Some((SegToken::Class { negated, ranges }, i + 1));
        }
        first = false;
        let lo = if chars[i] == '\\' && i + 1 < chars.len() {
            i += 1;
            chars[i]
        } else {
            chars[i]
        };
        i += 1;
        if i + 1 < chars.len() && chars[i] == '-' && chars[i + 1] != ']' {
            i += 1;
            let hi = if chars[i] == '\\' && i + 1 < chars.len() {
                i += 1;
                chars[i]
            } else {
                chars[i]
            };
            i += 1;
            // Per POSIX fnmatch, a reversed range `[z-a]` matches nothing.
            if lo <= hi {
                ranges.push((lo, hi));
            }
        } else {
            ranges.push((lo, lo));
        }
    }
    None
}

/// Guaranteed O(P × T) DP glob matcher for a single path segment (no `/` inside).
fn match_segment(pattern: &str, text: &str) -> bool {
    let tokens = parse_segment_tokens(pattern);
    let tchars: Vec<char> = text.chars().collect();
    let m = tchars.len();
    let mut dp = vec![false; m + 1];
    dp[0] = true;
    for tok in &tokens {
        let mut next = vec![false; m + 1];
        match tok {
            SegToken::Star => {
                let mut seen = false;
                for j in 0..=m {
                    seen |= dp[j];
                    next[j] = seen;
                }
            }
            SegToken::AnyChar => {
                for j in 0..m {
                    if dp[j] {
                        next[j + 1] = true;
                    }
                }
            }
            SegToken::Literal(expected) => {
                for j in 0..m {
                    if dp[j] && tchars[j] == *expected {
                        next[j + 1] = true;
                    }
                }
            }
            SegToken::Class { negated, ranges } => {
                for j in 0..m {
                    if dp[j] {
                        let ch = tchars[j];
                        let in_set = ranges.iter().any(|&(lo, hi)| ch >= lo && ch <= hi);
                        if in_set != *negated {
                            next[j + 1] = true;
                        }
                    }
                }
            }
        }
        dp = next;
    }
    dp[m]
}

fn open_regular_nonblocking(path: &Path) -> io::Result<Option<fs::File>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !meta.file_type().is_file() || IcloudDriveConnector::is_dataless_metadata(&meta) {
        return Ok(None);
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = match opts.open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let fmeta = file.metadata()?;
    if !fmeta.is_file() || IcloudDriveConnector::is_dataless_metadata(&fmeta) {
        return Ok(None);
    }
    Ok(Some(file))
}

/// Safely opens a regular non-symlink file with bounded reads, skipping macOS `SF_DATALESS`
/// evicted iCloud placeholders and preventing Unix FIFO open hangs.
fn read_bounded_regular_file(path: &Path, max_bytes: u64) -> io::Result<Option<Vec<u8>>> {
    let Some(file) = open_regular_nonblocking(path)? else {
        return Ok(None);
    };
    let mut buf = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("file exceeds {max_bytes}-byte cap"),
        ));
    }
    Ok(Some(buf))
}

/// Returns true iff `dir` contains a valid regular `CACHEDIR.TAG` marker file starting with
/// the standard Cache Directory Tagging Specification signature.
pub fn has_valid_cachedir_tag(dir: &Path) -> bool {
    let tag_path = dir.join(CACHEDIR_TAG_FILE_NAME);
    let Ok(Some(mut file)) = open_regular_nonblocking(&tag_path) else {
        return false;
    };
    let mut sig = [0u8; 43];
    if file.read_exact(&mut sig).is_err() {
        return false;
    }
    sig == CACHEDIR_TAG_SIGNATURE
}

fn is_ancestor_or_eq(base_dir: &str, current_dir: &str) -> bool {
    if base_dir.is_empty() {
        return true;
    }
    current_dir == base_dir
        || current_dir
            .strip_prefix(base_dir)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Combined ignore engine for one Source scan:
/// built-in cache skips < `.eidxignore` files (root -> nested) < per-Source `--exclude` rules.
#[derive(Debug, Clone)]
pub struct IgnoreMatcher {
    default_rules: Vec<IgnoreRule>,
    cachedir_prefixes: Vec<String>,
    file_rules: Vec<IgnoreRule>,
    override_rules: Vec<IgnoreRule>,
}

impl IgnoreMatcher {
    /// Creates a matcher preloaded with built-in default skips and per-Source `--exclude` rules.
    pub fn new(exclude_patterns: &[String]) -> Self {
        let default_rules = DEFAULT_IGNORED_DIRS
            .iter()
            .filter_map(|dir| IgnoreRule::parse("", &format!("{dir}/")))
            .collect();
        let override_rules = exclude_patterns
            .iter()
            .take(MAX_EXCLUDE_PATTERNS_PER_SOURCE)
            .filter_map(|pat| IgnoreRule::parse("", pat))
            .collect();
        Self {
            default_rules,
            cachedir_prefixes: Vec::new(),
            file_rules: Vec::new(),
            override_rules,
        }
    }

    /// Drops out-of-scope sibling `.eidxignore` rules and `CACHEDIR.TAG` markers once depth-first
    /// traversal moves to a directory outside their subtree.
    pub fn enter_dir(&mut self, rel_dir: &str) {
        let clean = rel_dir.trim_matches('/');
        self.file_rules
            .retain(|rule| is_ancestor_or_eq(&rule.base_dir, clean));
        self.cachedir_prefixes
            .retain(|prefix| is_ancestor_or_eq(prefix, clean));
    }

    /// Loads `.eidxignore` inside `dir_path` (scoped to `rel_dir`, empty string for Source root)
    /// if it exists as a regular non-symlink file. Returns an error if the file is unreadable,
    /// exceeds the 64 KiB cap, or exceeds the per-file / active rule limits.
    pub fn load_eidxignore_in(&mut self, dir_path: &Path, rel_dir: &str) -> io::Result<()> {
        let path = dir_path.join(EIDXIGNORE_FILE_NAME);
        let Some(bytes) = read_bounded_regular_file(&path, MAX_EIDXIGNORE_BYTES)? else {
            return Ok(());
        };
        let text = String::from_utf8_lossy(&bytes);
        let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
        let mut added = 0usize;
        for line in text.lines() {
            if let Some(rule) = IgnoreRule::parse(rel_dir, line) {
                if added >= MAX_RULES_PER_FILE {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("exceeds {MAX_RULES_PER_FILE} rules per {EIDXIGNORE_FILE_NAME}"),
                    ));
                }
                if self.file_rules.len() >= MAX_TOTAL_FILE_RULES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "exceeds {MAX_TOTAL_FILE_RULES} active {EIDXIGNORE_FILE_NAME} rules"
                        ),
                    ));
                }
                self.file_rules.push(rule);
                added += 1;
            }
        }
        Ok(())
    }

    /// Records a discovered `CACHEDIR.TAG` directory as a default-precedence literal prefix skip
    /// so directory names with glob metacharacters work safely and higher-precedence `!` rules in
    /// `.eidxignore` or `--exclude` can still override it.
    pub fn mark_cachedir(&mut self, rel_dir: &str) {
        let clean = rel_dir.trim_matches('/');
        if !clean.is_empty() && !self.cachedir_prefixes.iter().any(|p| p == clean) {
            self.cachedir_prefixes.push(clean.to_owned());
        }
    }

    /// Returns true if `rel_path` (slash-separated relative to Source root) is ignored.
    /// Evaluates per-prefix ignore state so a directory negation (`!dir/`) clears ancestor
    /// directory ignores without clearing deeper file-level or nested directory ignores.
    pub fn is_ignored(&self, rel_path: &str, is_dir: bool) -> bool {
        let segs = split_rel_segments(rel_path);
        let n = segs.len();
        if n == 0 {
            return false;
        }
        let mut ignored_at = vec![false; n];
        // Initialize default-precedence `CACHEDIR.TAG` directory marks.
        if !self.cachedir_prefixes.is_empty() {
            let mut prefix = String::new();
            for (idx, seg) in segs.iter().enumerate() {
                if idx > 0 {
                    prefix.push('/');
                }
                prefix.push_str(seg);
                let prefix_is_dir = idx + 1 < n || is_dir;
                if prefix_is_dir && self.cachedir_prefixes.iter().any(|p| p == &prefix) {
                    ignored_at[idx] = true;
                }
            }
        }
        for rule in self
            .default_rules
            .iter()
            .chain(self.file_rules.iter())
            .chain(self.override_rules.iter())
        {
            for k in 1..=n {
                let prefix_is_dir = k < n || is_dir;
                if rule.matches_direct(&segs[..k], prefix_is_dir) {
                    if rule.negated {
                        for slot in &mut ignored_at[..k] {
                            *slot = false;
                        }
                    } else {
                        ignored_at[k - 1] = true;
                    }
                }
            }
        }
        ignored_at.into_iter().any(|v| v)
    }

    /// Returns true when `dir_rel` is ignored AND no active `!` negation rule can re-include
    /// descendants inside `dir_rel`, making early `WalkDir::skip_current_dir()` safe.
    pub fn can_prune_dir(&self, dir_rel: &str) -> bool {
        if !self.is_ignored(dir_rel, true) {
            return false;
        }
        let dir_segs = split_rel_segments(dir_rel);
        if dir_segs.is_empty() {
            return false;
        }
        let has_descendant_negation = self
            .file_rules
            .iter()
            .chain(self.override_rules.iter())
            .any(|rule| rule.could_negate_descendant(&dir_segs));
        !has_descendant_negation
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn validates_exclude_patterns() {
        assert_eq!(validate_exclude_pattern("*.log").unwrap(), "*.log");
        assert_eq!(validate_exclude_pattern("drafts/  ").unwrap(), "drafts/");
        assert_eq!(validate_exclude_pattern(r"notes\ ").unwrap(), r"notes\ ");
        assert!(validate_exclude_pattern("").is_err());
        assert!(validate_exclude_pattern("   ").is_err());
        assert!(validate_exclude_pattern("#comment").is_err());
        assert!(validate_exclude_pattern("../escape.txt").is_err());
        assert!(validate_exclude_pattern("bad\nline").is_err());
        assert!(validate_exclude_pattern(&"a".repeat(MAX_EXCLUDE_PATTERN_BYTES + 1)).is_err());
    }

    #[test]
    fn matches_globs_negations_anchoring_and_classes() {
        let matcher = IgnoreMatcher::new(&[
            "*.log".into(),
            "!important.log".into(),
            "build/".into(),
            "!build/release.md".into(),
            "/root-only.txt".into(),
            "docs/**/draft?.md".into(),
            "**/global.tmp".into(),
            "only_inside/**".into(),
            "part-[0-9].txt".into(),
            "rev-[z-a].txt".into(),
        ]);

        // Defaults skip node_modules and __pycache__.
        assert!(matcher.is_ignored("node_modules", true));
        assert!(matcher.is_ignored("app/node_modules/pkg/readme.md", false));
        assert!(matcher.is_ignored("src/__pycache__/mod.py", false));

        // Wildcard + negation.
        assert!(matcher.is_ignored("debug.log", false));
        assert!(matcher.is_ignored("sub/debug.log", false));
        assert!(!matcher.is_ignored("sub/important.log", false));

        // Directory rule + descendant negation.
        assert!(matcher.is_ignored("build", true));
        assert!(!matcher.can_prune_dir("build"));
        assert!(matcher.is_ignored("build/tmp.md", false));
        assert!(!matcher.is_ignored("build/release.md", false));

        // Root anchoring.
        assert!(matcher.is_ignored("root-only.txt", false));
        assert!(!matcher.is_ignored("nested/root-only.txt", false));

        // Double-star edge cases (`**/`, `/**`, `a/**/b`).
        assert!(matcher.is_ignored("docs/draft1.md", false));
        assert!(matcher.is_ignored("docs/a/b/draftX.md", false));
        assert!(!matcher.is_ignored("docs/draft10.md", false));
        assert!(matcher.is_ignored("global.tmp", false));
        assert!(matcher.is_ignored("a/b/global.tmp", false));
        assert!(!matcher.is_ignored("only_inside", false));
        assert!(matcher.is_ignored("only_inside/child.txt", false));

        // Character classes (including POSIX reversed range matching nothing).
        assert!(matcher.is_ignored("part-5.txt", false));
        assert!(!matcher.is_ignored("part-a.txt", false));
        assert!(!matcher.is_ignored("rev-m.txt", false));
    }

    #[test]
    fn dir_negation_preserves_deeper_file_and_subdir_ignores() {
        // Classic allowlist pattern: `*`, `!docs/`, `!docs/readme.md`.
        let allowlist =
            IgnoreMatcher::new(&["*".into(), "!docs/".into(), "!docs/readme.md".into()]);
        assert!(!allowlist.is_ignored("docs", true));
        assert!(allowlist.is_ignored("docs/secret.txt", false));
        assert!(!allowlist.is_ignored("docs/readme.md", false));

        // `*.log` followed by `!important/` must keep `important/debug.log` ignored.
        let logs = IgnoreMatcher::new(&["*.log".into(), "!important/".into()]);
        assert!(logs.is_ignored("important/debug.log", false));
        assert!(!logs.is_ignored("important/readme.md", false));

        // `!target/` overrides CACHEDIR.TAG on `target/`, while keeping `target/node_modules/` ignored!
        let mut cached = IgnoreMatcher::new(&["!target/".into()]);
        cached.mark_cachedir("target");
        assert!(!cached.is_ignored("target/doc/keep.md", false));
        assert!(cached.is_ignored("target/node_modules/pkg/index.md", false));
    }

    #[test]
    fn prunes_ignored_dirs_when_no_negations_can_descend() {
        let matcher = IgnoreMatcher::new(&["vendor/".into(), "dist/".into()]);
        assert!(matcher.can_prune_dir("node_modules"));
        assert!(matcher.can_prune_dir("vendor"));
        assert!(matcher.can_prune_dir("a/b/dist"));
        assert!(!matcher.can_prune_dir("src"));
    }

    #[test]
    fn cachedir_tag_detection_requires_exact_signature_and_regular_file() {
        let tmp = TempDir::new().unwrap();
        let valid = tmp.path().join("target");
        fs::create_dir(&valid).unwrap();
        fs::write(
            valid.join(CACHEDIR_TAG_FILE_NAME),
            format!(
                "{}\n# Created by cargo\n",
                std::str::from_utf8(CACHEDIR_TAG_SIGNATURE).unwrap()
            ),
        )
        .unwrap();
        assert!(has_valid_cachedir_tag(&valid));

        let fake = tmp.path().join("personal-target");
        fs::create_dir(&fake).unwrap();
        fs::write(fake.join(CACHEDIR_TAG_FILE_NAME), "not a signature\n").unwrap();
        assert!(!has_valid_cachedir_tag(&fake));
    }

    #[test]
    fn nested_eidxignore_scopes_strips_bom_and_expires_siblings() {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join(EIDXIGNORE_FILE_NAME), "\u{FEFF}*.tmp\n").unwrap();
        let sub = tmp.path().join("notes");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join(EIDXIGNORE_FILE_NAME), "secret.md\n!override.tmp\n").unwrap();

        let mut matcher = IgnoreMatcher::new(&["override.tmp".into()]);
        matcher.load_eidxignore_in(tmp.path(), "").unwrap();
        matcher.load_eidxignore_in(&sub, "notes").unwrap();

        assert!(matcher.is_ignored("foo.tmp", false));
        assert!(matcher.is_ignored("notes/secret.md", false));
        assert!(!matcher.is_ignored("other/secret.md", false));
        // Per-Source `--exclude override.tmp` overrides nested `!override.tmp`.
        assert!(matcher.is_ignored("notes/override.tmp", false));

        // Leaving `notes` drops `notes/.eidxignore` rules while retaining root `.eidxignore`.
        matcher.enter_dir("other");
        assert!(matcher.is_ignored("other/foo.tmp", false));
        assert!(!matcher.is_ignored("notes/secret.md", false));
    }
}
