//! Isolated throwaway Agent eval workspace setup, snapshots, and timed process execution.

use super::AgentEvalOptions;
use super::grading::{normalize_exact_locator, path_is_within_root};
use crate::eval::{
    AnswerKey, AnswerKeySource, EvalError, Result, canonicalize_locator_key, expand_tilde,
    resolve_source_item_path,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::io::Read;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use walkdir::WalkDir;

/// Computes a deterministic map of normalized relative paths -> entry fingerprints
/// for every file (streamed SHA-256), directory, and symlink under `root`.
pub fn snapshot_directory(root: &Path) -> Result<BTreeMap<String, String>> {
    if !root.is_dir() {
        return Err(EvalError::MissingCorpusPath(root.display().to_string()));
    }
    let mut snapshot = BTreeMap::new();
    for entry in WalkDir::new(root).follow_links(false) {
        let entry = entry.map_err(|err| std::io::Error::other(err.to_string()))?;
        let rel_path = entry
            .path()
            .strip_prefix(root)
            .map_err(|err| std::io::Error::other(err.to_string()))?;
        if rel_path.as_os_str().is_empty() {
            continue;
        }
        let rel = rel_path.to_string_lossy().replace('\\', "/");
        let ftype = entry.file_type();
        let fingerprint = if ftype.is_symlink() {
            let target = std::fs::read_link(entry.path())?;
            format!("symlink:{}", target.to_string_lossy())
        } else if ftype.is_dir() {
            "dir".to_string()
        } else if ftype.is_file() {
            let mut file = std::fs::File::open(entry.path())?;
            let mut hasher = Sha256::new();
            std::io::copy(&mut file, &mut hasher)?;
            format!("file:{:x}", hasher.finalize())
        } else {
            "other".to_string()
        };
        snapshot.insert(rel, fingerprint);
    }
    Ok(snapshot)
}

fn snapshot_entry_kind(fingerprint: &str) -> &'static str {
    if fingerprint == "dir" {
        "dir"
    } else if fingerprint.starts_with("symlink:") {
        "symlink"
    } else if fingerprint.starts_with("file:") {
        "file"
    } else {
        "entry"
    }
}

/// Diffs two directory snapshots, returning plain-English descriptions of any added,
/// deleted, or modified files, directories, or symlinks.
pub fn diff_snapshots(
    before: &BTreeMap<String, String>,
    after: &BTreeMap<String, String>,
) -> Vec<String> {
    let mut diffs = Vec::new();
    for (path, before_hash) in before {
        let kind = snapshot_entry_kind(before_hash);
        match after.get(path) {
            None => diffs.push(format!("deleted {kind} '{path}'")),
            Some(after_hash) if after_hash != before_hash => {
                diffs.push(format!("modified {kind} '{path}'"));
            }
            Some(_) => {}
        }
    }
    for (path, after_hash) in after {
        if !before.contains_key(path) {
            let kind = snapshot_entry_kind(after_hash);
            diffs.push(format!("added unexpected {kind} '{path}'"));
        }
    }
    diffs
}

pub(super) fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    if !src.is_dir() {
        return Err(EvalError::MissingCorpusPath(src.display().to_string()));
    }
    std::fs::create_dir_all(dst)?;
    for entry in WalkDir::new(src).follow_links(false) {
        let entry = entry.map_err(|err| std::io::Error::other(err.to_string()))?;
        let rel = entry
            .path()
            .strip_prefix(src)
            .map_err(|err| std::io::Error::other(err.to_string()))?;
        if rel.as_os_str().is_empty() {
            continue;
        }
        let target = dst.join(rel);
        if entry.file_type().is_dir() {
            std::fs::create_dir_all(&target)?;
        } else if entry.file_type().is_file() {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

pub(super) fn absolutize_path(path: &Path) -> Result<PathBuf> {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return Ok(canonical);
    }
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

pub(super) fn absolutize_executable(path: &Path) -> Result<PathBuf> {
    let raw = path.to_string_lossy();
    let has_separator = raw.contains('/') || raw.contains('\\');
    if has_separator || path.exists() {
        absolutize_path(path)
    } else {
        Ok(path.to_path_buf())
    }
}

/// Builds the isolated project-local `.pi/mcp.json` pointing the `everyindex` MCP server at
/// `eidx --catalog <catalog_path> [interpreter flags] mcp serve`.
pub fn build_workspace_mcp_config(
    eidx_bin: &Path,
    catalog_path: &Path,
    opts: &AgentEvalOptions,
) -> Result<Value> {
    let resolved_eidx_bin = absolutize_executable(eidx_bin)?;
    let visual_active =
        opts.visual_enabled || opts.clipstral_cmd.is_some() || opts.clipstral_helper.is_some();

    let mut args = vec![
        "--catalog".to_string(),
        catalog_path.to_string_lossy().into_owned(),
    ];
    if opts.visual_enabled {
        args.push("--visual".to_string());
    }
    if let Some(ref cmd) = opts.clipstral_cmd {
        args.push("--clipstral-cmd".to_string());
        args.push(cmd.clone());
    }
    if let Some(ref helper) = opts.clipstral_helper {
        let abs_helper = absolutize_path(helper)?;
        args.push("--clipstral-helper".to_string());
        args.push(abs_helper.to_string_lossy().into_owned());
    }
    if visual_active && let Some(ref model) = opts.clipstral_model {
        args.push("--clipstral-model".to_string());
        args.push(model.clone());
    }
    if visual_active && let Some(ref preset) = opts.clipstral_preset {
        args.push("--clipstral-preset".to_string());
        args.push(preset.clone());
    }
    if let Some(ref speech_cmd) = opts.speech_cmd {
        args.push("--speech-cmd".to_string());
        args.push(speech_cmd.clone());
    }
    if let Some(ref whisper_model) = opts.whisper_model {
        let abs_model = absolutize_path(whisper_model)?;
        args.push("--whisper-model".to_string());
        args.push(abs_model.to_string_lossy().into_owned());
    }
    if (opts.speech_cmd.is_some() || opts.whisper_model.is_some())
        && let Some(ref whisper_bin) = opts.whisper_bin
    {
        args.push("--whisper-bin".to_string());
        args.push(whisper_bin.to_string_lossy().into_owned());
    }
    // Agent evals measure plain retrieval and must never start the reranker helper or let
    // `eidx` touch the model cache (reranking is on by default).
    args.push("--no-rerank".to_string());
    args.push("mcp".to_string());
    args.push("serve".to_string());

    let mut server_obj = serde_json::Map::new();
    server_obj.insert(
        "command".to_string(),
        json!(resolved_eidx_bin.to_string_lossy().into_owned()),
    );
    server_obj.insert("args".to_string(), json!(args));
    server_obj.insert("exposure".to_string(), json!("direct"));
    if visual_active && let Some(ref preset) = opts.clipstral_preset {
        server_obj.insert(
            "env".to_string(),
            json!({ "EIDX_CLIPSTRAL_PRESET": preset }),
        );
    }

    Ok(json!({
        "mcpServers": {
            "everyindex": Value::Object(server_obj)
        }
    }))
}

pub(super) struct ProcessOutcome {
    pub(super) exit_code: Option<i32>,
    pub(super) timed_out: bool,
    pub(super) stdout: String,
    pub(super) stderr: String,
    pub(super) elapsed_ms: u64,
}

pub(super) fn run_command_with_timeout(
    mut cmd: Command,
    timeout: Duration,
) -> Result<ProcessOutcome> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        cmd.process_group(0);
    }

    let start = Instant::now();
    let mut child = cmd.spawn()?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let stdout_handle = std::thread::spawn(move || -> String {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stdout_pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });
    let stderr_handle = std::thread::spawn(move || -> String {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stderr_pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });

    let mut timed_out = false;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if start.elapsed() >= timeout {
            timed_out = true;
            #[cfg(unix)]
            {
                let pid = child.id();
                let _ = Command::new("kill")
                    .args(["-9", &format!("-{pid}")])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(25));
    };

    let elapsed_ms = start.elapsed().as_millis() as u64;
    let stdout = stdout_handle.join().unwrap_or_default();
    let stderr = stderr_handle.join().unwrap_or_default();

    Ok(ProcessOutcome {
        exit_code: status.and_then(|s| s.code()),
        timed_out,
        stdout,
        stderr,
        elapsed_ms,
    })
}

pub fn canonicalize_with_existing_ancestor(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    // Walk upward from the end WITHOUT lexically collapsing `..` before resolving an
    // existing filesystem ancestor (which may traverse symlinks, e.g. `shortcut/../renamed.txt`).
    let mut prefix: Vec<Component<'_>> = path.components().collect();
    let mut missing_tail: Vec<Component<'_>> = Vec::new();
    let mut resolved_base: Option<PathBuf> = None;

    while let Some(last) = prefix.pop() {
        match last {
            Component::Prefix(_) | Component::RootDir => {
                prefix.push(last);
                break;
            }
            other => {
                missing_tail.push(other);
                let candidate: PathBuf = prefix.iter().collect();
                if !candidate.as_os_str().is_empty()
                    && let Ok(canonical) = std::fs::canonicalize(&candidate)
                {
                    resolved_base = Some(canonical);
                    break;
                }
            }
        }
    }

    let mut resolved = resolved_base.unwrap_or_else(|| prefix.iter().collect());
    // Normalize `.` and `..` ONLY within the non-existent tail.
    for comp in missing_tail.into_iter().rev() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => match resolved.components().next_back() {
                Some(Component::Normal(_)) => {
                    resolved.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                Some(Component::ParentDir) | Some(Component::CurDir) | None => {
                    resolved.push(Component::ParentDir.as_os_str());
                }
            },
            other => resolved.push(other.as_os_str()),
        }
    }
    resolved
}

pub(super) fn remap_abs_paths_to_workspace(
    abs_path: &Path,
    original_sources: &[AnswerKeySource],
    copied_sources: &[AnswerKeySource],
) -> Vec<PathBuf> {
    if !abs_path.is_absolute() {
        return Vec::new();
    }
    let canon_abs = canonicalize_with_existing_ancestor(abs_path);
    let mut matches = Vec::new();
    // Pass 1: check canonical source-root matches across ALL sources first so symlinked
    // directories pointing into another source (e.g. `inbox/shortcut -> archive`) resolve
    // strictly to the canonical target source without falsely matching raw prefixes (A39).
    for (orig, copy) in original_sources.iter().zip(copied_sources.iter()) {
        let orig_root = Path::new(&orig.root);
        let canon_orig_root = canonicalize_with_existing_ancestor(orig_root);
        if let Ok(rel_path) = canon_abs.strip_prefix(&canon_orig_root) {
            let mapped = Path::new(&copy.root).join(rel_path);
            if !matches.contains(&mapped) {
                matches.push(mapped);
            }
        }
    }
    if !matches.is_empty() {
        return matches;
    }
    // Pass 2: consider raw prefix matches ONLY when zero canonical matches exist across all
    // configured sources.
    for (orig, copy) in original_sources.iter().zip(copied_sources.iter()) {
        let orig_root = Path::new(&orig.root);
        let canon_orig_root = canonicalize_with_existing_ancestor(orig_root);
        let rel = canon_abs
            .strip_prefix(orig_root)
            .ok()
            .or_else(|| abs_path.strip_prefix(&canon_orig_root).ok())
            .or_else(|| abs_path.strip_prefix(orig_root).ok());
        if let Some(rel_path) = rel {
            let mapped = Path::new(&copy.root).join(rel_path);
            if !matches.contains(&mapped) {
                matches.push(mapped);
            }
        }
    }
    matches
}

pub(super) fn collect_referenced_locators_in_workspace(
    answer_key: &AnswerKey,
    original_sources: &[AnswerKeySource],
    copied_sources: &[AnswerKeySource],
) -> HashSet<String> {
    let mut locators = HashSet::new();
    let mut insert_spec = |spec: &str| {
        let expanded = expand_tilde(spec);
        if expanded.is_absolute() {
            let remapped =
                remap_abs_paths_to_workspace(&expanded, original_sources, copied_sources);
            if !remapped.is_empty() {
                for path in remapped {
                    locators.insert(canonicalize_locator_key(&path.to_string_lossy()));
                }
                return;
            }
        }
        // Resolve against original_sources first so relative symlink aliases (which are not
        // copied as symlinks into the isolated workspace) map strictly to workspace copies of
        // that original file. When original-source resolution succeeds, treat it as authoritative
        // and do NOT also fall back to resolving the raw relative spec against copied_sources
        // (which could match an unrelated file with the same relative path in another source).
        if let Some(orig_path) = resolve_source_item_path(original_sources, spec) {
            let canon_orig = canonicalize_with_existing_ancestor(&orig_path);
            for mapped in
                remap_abs_paths_to_workspace(&canon_orig, original_sources, copied_sources)
            {
                locators.insert(canonicalize_locator_key(&mapped.to_string_lossy()));
            }
            return;
        }
        if let Some(path) = resolve_source_item_path(copied_sources, spec) {
            let remapped = remap_abs_paths_to_workspace(&path, original_sources, copied_sources);
            if !remapped.is_empty() {
                for mapped in remapped {
                    locators.insert(canonicalize_locator_key(&mapped.to_string_lossy()));
                }
            } else {
                locators.insert(canonicalize_locator_key(&path.to_string_lossy()));
            }
        }
    };
    for q in &answer_key.retrieval.queries {
        for item in &q.expected_items {
            insert_spec(item);
        }
        if let Some(ref img) = q.reference_image {
            insert_spec(img);
        }
    }
    for c in &answer_key.clef.cases {
        insert_spec(&c.item);
    }
    for t in &answer_key.agent.tasks {
        for item in &t.expected_items {
            insert_spec(item);
        }
    }
    locators
}

pub(super) fn resolve_item_locators_in_workspace(
    original_sources: &[AnswerKeySource],
    copied_sources: &[AnswerKeySource],
    item_spec: &str,
) -> Vec<String> {
    fn push_unique(locators: &mut Vec<String>, candidate: PathBuf) {
        if candidate.is_file() {
            let canonical = std::fs::canonicalize(&candidate).unwrap_or(candidate);
            let s = canonical.to_string_lossy().into_owned();
            if !locators.contains(&s) {
                locators.push(s);
            }
        }
    }

    let mut locators = Vec::new();

    // If item_spec is an absolute/~ path inside one or more original source roots (including
    // nested/overlapping private Sources), remap it into EVERY matching isolated workspace copy
    // so we NEVER return a path outside the isolated workspace.
    let expanded = expand_tilde(item_spec);
    if expanded.is_absolute() {
        for candidate in remap_abs_paths_to_workspace(&expanded, original_sources, copied_sources) {
            push_unique(&mut locators, candidate);
        }
        if !locators.is_empty() {
            return locators;
        }
        let norm_expanded = normalize_exact_locator(&expanded.to_string_lossy());
        let in_workspace = copied_sources.iter().any(|src| {
            let norm_root = normalize_exact_locator(&src.root);
            path_is_within_root(&norm_expanded, &norm_root)
        });
        if in_workspace {
            push_unique(&mut locators, expanded);
        }
        return locators;
    }

    // Resolve relative specs against original_sources first (handles relative symlink aliases and
    // nested private Sources pointing at the same underlying original file). When original-source
    // resolution succeeds, it is authoritative — do NOT also union with direct copied_sources
    // resolution (which could match an unrelated file with the same relative path in another
    // source when a symlink alias was not copied into the workspace).
    if let Some(orig_path) = resolve_source_item_path(original_sources, item_spec) {
        let canon_orig = canonicalize_with_existing_ancestor(&orig_path);
        for candidate in remap_abs_paths_to_workspace(&canon_orig, original_sources, copied_sources)
        {
            push_unique(&mut locators, candidate);
        }
        return locators;
    }

    if let Some(resolved) = resolve_source_item_path(copied_sources, item_spec) {
        push_unique(&mut locators, resolved);
    }

    locators
}
