//! Local folder safeguards are independent of search providers and ignore globs.
//! Only filesystem metadata is consulted. No session file or config is opened.
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(crate) struct ProtectedPaths {
    roots: HashSet<PathBuf>,
}

impl ProtectedPaths {
    pub(crate) fn automatic() -> Self {
        let mut paths = Self::default();
        if let Some(home) = std::env::var_os("HOME").filter(|s| !s.is_empty()) {
            let home = PathBuf::from(home);
            // A hidden directory can itself be a Source. Limit these to harness
            // storage, so e.g. a Source under .codex/skills remains usable.
            for relative in [
                ".claude/projects",
                ".codex/sessions",
                ".codex/archived_sessions",
                ".local/share/opencode/opencode.db",
                ".local/share/opencode/tool-output",
                ".factory/sessions",
                ".pi/agent/sessions",
                ".cursor/chats",
                ".cursor/acp-sessions",
                ".cursor/projects",
                ".grok/sessions",
                ".t3/userdata/providers/antigravity",
                ".gemini/antigravity",
                ".hermes/sessions",
                ".hermes/state.db",
                ".t3/userdata/statev2.sqlite",
                ".local/share/goose/sessions/sessions.db",
            ] {
                paths.insert(&home.join(relative));
            }
        }
        if let Some(root) = std::env::var_os("DISTILL_HOME").filter(|s| !s.is_empty()) {
            paths.insert(Path::new(&root));
        }
        paths
    }

    pub(crate) fn insert(&mut self, path: &Path) {
        self.roots.insert(path.to_owned());
        if let Ok(real) = path.canonicalize() {
            self.roots.insert(real);
        }
    }

    pub(crate) fn contains(&self, path: &Path) -> bool {
        path.ancestors()
            .any(|ancestor| self.roots.contains(ancestor))
    }

    pub(crate) fn blocks_root(&self, path: &Path) -> bool {
        self.contains(path) || path.ancestors().any(is_archive_root)
    }

    pub(crate) fn blocks_entry(&self, path: &Path, is_dir: bool) -> bool {
        // The walker checked the root's ancestors and prunes at every
        // protected directory. No need to hash the full ancestry of each file.
        self.roots.contains(path) || (is_dir && is_archive_root(path))
    }
}

/// Recognize a Distill home in any location, including a linked machine's
/// parent. A software project named "distill" is not a sufficient signal.
pub(crate) fn is_archive_root(path: &Path) -> bool {
    let dir = |name: &str| path.join(name).symlink_metadata().is_ok_and(|m| m.is_dir());
    dir("raw")
        && dir("sessions")
        && ((dir("state") && dir("runs"))
            || path.join("raw/manifest.jsonl").is_file()
            || path.join("sessions/index.jsonl").is_file())
}
