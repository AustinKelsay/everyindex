//! Read-only Maildir and Maildir++ detection and mailbox naming.
//!
//! Follows the DJB Maildir specification: reads only regular files under `cur/` and `new/`,
//! skips `tmp/` (in-flight deliveries) and metadata files (`dovecot-*`, `.uidvalidity`, etc.).

use std::{fs, path::Path};

/// True iff `dir` is a real Maildir container (has at least two of `cur`, `new`, `tmp`
/// as real non-symlink subdirectories).
pub(super) fn is_maildir_folder(dir: &Path) -> bool {
    let mut count = 0u8;
    for sub in ["cur", "new", "tmp"] {
        let p = dir.join(sub);
        if fs::symlink_metadata(&p).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink()) {
            count += 1;
        }
    }
    count >= 2
}

/// True iff `path` is a Maildir `tmp/` directory that must be pruned during traversal.
pub(super) fn is_maildir_tmp_dir(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n == "tmp") && path.parent().is_some_and(is_maildir_folder)
}

/// True iff `name` is a non-message Maildir metadata file (Dovecot, Courier, etc.).
pub(super) fn is_maildir_metadata_filename(name: &str) -> bool {
    if name.is_empty() || name.starts_with('.') {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "maildirfolder"
            | "maildirsize"
            | "subscriptions"
            | "dovecot-uidlist"
            | "dovecot-keywords"
            | "dovecot-acl"
            | "dovecot-acl-list"
            | "dovecot-uidvalidity"
    ) || lower.starts_with("dovecot.")
        || lower.starts_with("dovecot-uidvalidity.")
        || lower.starts_with("courierimap")
        || lower.ends_with(".msf")
}

/// True iff `relative` under `root` is a regular Maildir message file inside `<maildir>/cur/`
/// or `<maildir>/new/`, with the Maildir container strictly bounded at or beneath `root`.
pub(super) fn is_maildir_message(root: &Path, relative: &Path) -> bool {
    let Some(name) = relative.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if is_maildir_metadata_filename(name) {
        return false;
    }
    let Some(parent) = relative.parent() else {
        return false;
    };
    if !parent.file_name().is_some_and(|n| n == "cur" || n == "new") {
        return false;
    }
    let Some(maildir_rel) = parent.parent() else {
        return false;
    };
    is_maildir_folder(&root.join(maildir_rel))
}

/// Computes a clean mailbox display name for a Maildir message path relative to the Source root.
/// Handles standard nested Maildirs, Maildir++ dot-folders (`.Work.Receipts/cur/...`),
/// multibyte UTF-8 folder names, and Thunderbird Maildir trees (`ImapMail/host/Work.sbd/Receipts/cur/...`).
pub(super) fn maildir_mailbox_name(relative: &Path) -> String {
    let Some(cur_or_new) = relative.parent() else {
        return "INBOX".into();
    };
    let Some(folder_rel) = cur_or_new.parent() else {
        return "INBOX".into();
    };
    let comps: Vec<&str> = folder_rel.iter().filter_map(|c| c.to_str()).collect();
    let mut parts: Vec<String> = Vec::new();
    for (idx, &comp) in comps.iter().enumerate() {
        if idx == 0 && comps.len() > 1 && matches!(comp, "ImapMail" | "Mail" | "News") {
            continue;
        }
        let cleaned = match comp.len().checked_sub(4) {
            Some(split)
                if comp.as_bytes()[split..].eq_ignore_ascii_case(b".sbd")
                    && comp.is_char_boundary(split) =>
            {
                &comp[..split]
            }
            _ => comp,
        };
        if let Some(dot_folder) = cleaned.strip_prefix('.') {
            for seg in dot_folder.split('.').filter(|s| !s.is_empty()) {
                parts.push(seg.to_owned());
            }
        } else if !cleaned.is_empty() {
            parts.push(cleaned.to_owned());
        }
    }
    if parts.is_empty() {
        "INBOX".into()
    } else {
        parts.join("/")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maildir_mailbox_naming_handles_root_dot_folders_and_thunderbird() {
        assert_eq!(
            maildir_mailbox_name(Path::new("cur/1700.host:2,S")),
            "INBOX"
        );
        assert_eq!(
            maildir_mailbox_name(Path::new(".Sent/cur/1700.host:2,S")),
            "Sent"
        );
        assert_eq!(
            maildir_mailbox_name(Path::new(".Work.Receipts/new/1701.host")),
            "Work/Receipts"
        );
        assert_eq!(
            maildir_mailbox_name(Path::new(
                "ImapMail/imap.example.com/Work.sbd/Receipts/cur/1702"
            )),
            "imap.example.com/Work/Receipts"
        );
    }

    #[test]
    fn metadata_filenames_are_excluded() {
        assert!(is_maildir_metadata_filename(".DS_Store"));
        assert!(is_maildir_metadata_filename("dovecot-uidlist"));
        assert!(is_maildir_metadata_filename("dovecot.index.cache"));
        assert!(is_maildir_metadata_filename("maildirsize"));
        assert!(!is_maildir_metadata_filename(
            "1700000000.M123P456.host:2,S"
        ));
    }
}
