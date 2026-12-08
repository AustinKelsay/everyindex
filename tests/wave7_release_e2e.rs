//! Wave 7 end-to-end tests for release packaging: an installed `eidx` (release
//! tarball, `install.sh`, or Homebrew layout) resolves the bundled Clipstral helper
//! from `<prefix>/share/everyindex/helpers/clipstral/` without a repo checkout.

mod common;

use common::{eidx_bin_path, repo_root};
use serde_json::Value;
use std::process::Command;
use tempfile::TempDir;

#[test]
fn installed_prefix_layout_resolves_bundled_clipstral_helper() {
    let tmp = TempDir::new().unwrap();
    let prefix = tmp.path().join("Cellar/eidx/0.1.0");
    let bin_dir = prefix.join("bin");
    let helper_dir = prefix.join("share/everyindex/helpers/clipstral");
    let empty_home = tmp.path().join("home");
    let cwd = tmp.path().join("elsewhere");
    for d in [&bin_dir, &helper_dir, &empty_home, &cwd] {
        std::fs::create_dir_all(d).unwrap();
    }
    let installed = bin_dir.join("eidx");
    std::fs::copy(eidx_bin_path(), &installed).unwrap();
    for f in ["clipstral_embed.py", "pyproject.toml", "uv.lock"] {
        std::fs::copy(
            repo_root().join("helpers/clipstral").join(f),
            helper_dir.join(f),
        )
        .unwrap();
    }
    // Homebrew links `<brew>/bin/eidx -> ../Cellar/eidx/<v>/bin/eidx`.
    let linked_bin = tmp.path().join("bin");
    std::fs::create_dir_all(&linked_bin).unwrap();
    std::os::unix::fs::symlink(&installed, linked_bin.join("eidx")).unwrap();

    for exe in [installed.clone(), linked_bin.join("eidx")] {
        let out = Command::new(&exe)
            .current_dir(&cwd)
            .env("HOME", &empty_home)
            .env_remove("EIDX_CLIPSTRAL_HELPER")
            .args(["--visual", "--json", "mcp", "setup"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "installed eidx mcp setup failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let payload: Value = serde_json::from_slice(&out.stdout).unwrap();
        let args: Vec<String> = payload["mcpServers"]["everyindex"]["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        let idx = args
            .iter()
            .position(|a| a == "--clipstral-helper")
            .expect("installed eidx must resolve the bundled helper");
        let resolved = std::fs::canonicalize(&args[idx + 1]).unwrap();
        assert_eq!(
            resolved,
            std::fs::canonicalize(helper_dir.join("clipstral_embed.py")).unwrap(),
            "{} resolved the wrong helper",
            exe.display()
        );
    }
}
