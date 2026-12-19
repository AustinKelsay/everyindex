//! End-to-end tests for Linux `systemd --user` background Sync timer (ADR 0026):
//! `eidx systemd print|install|status|uninstall`, shared flag forwarding, fake `systemctl`
//! lifecycle (default dir, custom `--unit-dir`, `--no-load` uninstall), read-only no-catalog
//! guarantees, and unit-name / collision / injection validation.

#![cfg(unix)]

use everyindex::{
    catalog::Catalog,
    connector::SourceKind,
    systemd::{
        DEFAULT_SYSTEMD_ENV_PATH, SystemdSyncConfig, install_sync_units, uninstall_sync_units,
    },
};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::tempdir;

fn eidx(home: &Path, catalog: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_eidx"));
    cmd.env_clear()
        .env("HOME", home)
        .env("PATH", home)
        .arg("--catalog")
        .arg(catalog);
    cmd
}

fn write_fake_systemctl(dir: &Path) -> PathBuf {
    let log = dir.join("systemctl.log");
    let script = dir.join("systemctl");
    fs::write(
        &script,
        format!(
            r#"#!/bin/sh
PATH=/usr/bin:/bin
echo "$*" >> "{log}"
case "$2" in
  is-active)
    test -f "{dir}/active-$3" || exit 3
    ;;
  is-enabled)
    if test -f "{dir}/enabled-$3"; then
      echo "enabled"
      exit 0
    fi
    echo "disabled"
    exit 1
    ;;
  show)
    if test -f "{dir}/fragment-$6"; then
      cat "{dir}/fragment-$6"
    fi
    exit 0
    ;;
  link)
    if [ "$3" = "--force" ]; then
      src="$4"
    else
      src="$3"
    fi
    unit="$(basename "$src")"
    printf '%s\n' "$src" > "{dir}/linked-$unit"
    ;;
  enable)
    target="$4"
    unit="$(basename "$target")"
    : > "{dir}/active-$unit"
    : > "{dir}/enabled-$unit"
    if [ "$target" != "$unit" ]; then
      printf '%s\n' "$target" > "{dir}/fragment-$unit"
    else
      printf '%s/.config/systemd/user/%s\n' "$HOME" "$unit" > "{dir}/fragment-$unit"
    fi
    ;;
  disable)
    if [ "$3" = "--now" ]; then
      unit="$4"
    else
      unit="$3"
    fi
    if [ ! -f "{dir}/enabled-$unit" ] && [ ! -f "{dir}/linked-$unit" ]; then
      echo "Unit file $unit does not exist." >&2
      exit 1
    fi
    rm -f "{dir}/active-$unit" "{dir}/enabled-$unit" "{dir}/linked-$unit" "{dir}/fragment-$unit"
    ;;
  daemon-reload|restart)
    exit 0
    ;;
  *)
    exit 1
    ;;
esac
"#,
            log = log.display(),
            dir = dir.display(),
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    log
}

#[test]
fn systemd_print_install_status_uninstall_roundtrip_without_creating_catalog() {
    let tmp = tempdir().unwrap();
    let home = tmp.path();
    let catalog = home.join("data/catalog.sqlite");
    let unit_dir = home.join("units");

    // 1. `eidx systemd print --json` forwards interpreter flags and creates NO Catalog.
    let print_out = eidx(home, &catalog)
        .args([
            "--no-semantic",
            "--no-rerank",
            "--tesseract-lang",
            "eng+deu",
            "--json",
            "systemd",
            "print",
            "--interval-secs",
            "420",
        ])
        .output()
        .unwrap();
    assert!(
        print_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&print_out.stderr)
    );
    assert!(!catalog.exists(), "systemd print must not create Catalog");
    let printed: serde_json::Value = serde_json::from_slice(&print_out.stdout).unwrap();
    assert_eq!(printed["unit_prefix"], "everyindex-sync");
    assert_eq!(printed["interval_secs"], 420);
    let svc = printed["service_unit"].as_str().unwrap();
    let timer = printed["timer_unit"].as_str().unwrap();
    assert!(svc.contains("Type=oneshot"), "{svc}");
    assert!(
        svc.contains(r#"Environment="PATH=%h/.local/bin:/usr/local/bin:/usr/bin:/bin""#),
        "{svc}"
    );
    assert!(svc.contains("\"--tesseract-lang\" \"eng+deu\""), "{svc}");
    assert!(svc.contains("\"--no-semantic\""), "{svc}");
    assert!(svc.contains("\"--no-rerank\""), "{svc}");
    assert!(timer.contains("OnBootSec=2min"), "{timer}");
    assert!(timer.contains("OnUnitInactiveSec=420s"), "{timer}");
    assert!(timer.contains("Unit=everyindex-sync.service"), "{timer}");
    assert!(!timer.contains("Persistent=true"), "{timer}");

    // 2. `eidx systemd install --unit-dir <dir> --no-load` writes both unit files atomically.
    let install_out = eidx(home, &catalog)
        .args([
            "--no-semantic",
            "--no-rerank",
            "--json",
            "systemd",
            "install",
            "--unit-dir",
            unit_dir.to_str().unwrap(),
            "--no-load",
        ])
        .output()
        .unwrap();
    assert!(
        install_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&install_out.stderr)
    );
    assert!(!catalog.exists());
    let installed: serde_json::Value = serde_json::from_slice(&install_out.stdout).unwrap();
    assert_eq!(installed["loaded"], false);
    assert!(unit_dir.join("everyindex-sync.service").is_file());
    assert!(unit_dir.join("everyindex-sync.timer").is_file());

    // 3. `eidx systemd status --unit-dir <dir> --json` reports both installed and surfaces
    //    unavailable systemctl via `detail`.
    let status_out = eidx(home, &catalog)
        .args([
            "--json",
            "systemd",
            "status",
            "--unit-dir",
            unit_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(status_out.status.success());
    let status: serde_json::Value = serde_json::from_slice(&status_out.stdout).unwrap();
    assert_eq!(status["service_installed"], true);
    assert_eq!(status["timer_installed"], true);
    assert_eq!(status["active"], false);
    assert_eq!(status["enabled"], false);
    assert!(
        status["detail"]
            .as_str()
            .is_some_and(|d| d.contains("systemctl")),
        "{status}"
    );

    // 4. `eidx systemd uninstall --unit-dir <dir> --no-load` (alias for `--no-unload`) removes
    //    both files cleanly and reports accurate `unloaded`/`removed` JSON fields.
    let uninstall_out = eidx(home, &catalog)
        .args([
            "--json",
            "systemd",
            "uninstall",
            "--unit-dir",
            unit_dir.to_str().unwrap(),
            "--no-load",
        ])
        .output()
        .unwrap();
    assert!(
        uninstall_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&uninstall_out.stderr)
    );
    let uninstalled: serde_json::Value = serde_json::from_slice(&uninstall_out.stdout).unwrap();
    assert_eq!(uninstalled["unloaded"], false);
    assert_eq!(uninstalled["removed"], true);
    assert_eq!(uninstalled["removed_service"], true);
    assert_eq!(uninstalled["removed_timer"], true);
    assert!(!unit_dir.join("everyindex-sync.service").exists());
    assert!(!unit_dir.join("everyindex-sync.timer").exists());

    // Second uninstall when already absent reports removed=false, unloaded=false.
    let second_uninstall = eidx(home, &catalog)
        .args([
            "--json",
            "systemd",
            "uninstall",
            "--unit-dir",
            unit_dir.to_str().unwrap(),
            "--no-unload",
        ])
        .output()
        .unwrap();
    assert!(second_uninstall.status.success());
    let second_json: serde_json::Value = serde_json::from_slice(&second_uninstall.stdout).unwrap();
    assert_eq!(second_json["unloaded"], false);
    assert_eq!(second_json["removed"], false);
}

#[test]
fn systemd_install_reinstall_status_and_uninstall_drive_systemctl_user_lifecycle() {
    let tmp = tempdir().unwrap();
    let home = tmp.path();
    let log = write_fake_systemctl(home);
    let unit_dir = home.join(".config/systemd/user");
    let cfg = SystemdSyncConfig {
        unit_prefix: "everyindex-sync".into(),
        program_arguments: vec!["/usr/local/bin/eidx".into(), "sync".into()],
        interval_secs: 300,
        env_path: DEFAULT_SYSTEMD_ENV_PATH.into(),
    };

    // 1. Default-dir install calls daemon-reload + enable --now (no restart on fresh install).
    let catalog = home.join("catalog.sqlite");
    let first = eidx(home, &catalog)
        .args(["systemd", "install"])
        .output()
        .unwrap();
    assert!(
        first.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let log1 = fs::read_to_string(&log).unwrap();
    assert!(log1.contains("--user daemon-reload"), "{log1}");
    assert!(
        log1.contains("--user enable --now everyindex-sync.timer"),
        "{log1}"
    );
    assert!(!log1.contains("restart"), "{log1}");

    // 2. Status queries fake systemctl and reports active=true, enabled=true, no detail.
    let st = eidx(home, &catalog)
        .args(["--json", "systemd", "status"])
        .output()
        .unwrap();
    assert!(st.status.success());
    let st_json: serde_json::Value = serde_json::from_slice(&st.stdout).unwrap();
    assert_eq!(st_json["active"], true);
    assert_eq!(st_json["enabled"], true);
    assert!(st_json.get("detail").is_none(), "{st_json}");

    // 3. Second install (replacing existing units) must call `restart`.
    let second = eidx(home, &catalog)
        .args(["systemd", "install", "--interval-secs", "600"])
        .output()
        .unwrap();
    assert!(second.status.success());
    let log2 = fs::read_to_string(&log).unwrap();
    assert!(
        log2.contains("--user restart everyindex-sync.timer"),
        "{log2}"
    );

    // 4. Status on a DIFFERENT --unit-dir notices FragmentPath mismatch instead of falsely
    //    reporting the default timer as active for the custom directory.
    let other_dir = home.join("other-units");
    let other_st = eidx(home, &catalog)
        .args([
            "--json",
            "systemd",
            "status",
            "--unit-dir",
            other_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(other_st.status.success());
    let other_json: serde_json::Value = serde_json::from_slice(&other_st.stdout).unwrap();
    assert_eq!(other_json["active"], false);
    assert_eq!(other_json["enabled"], false);
    assert!(
        other_json["detail"]
            .as_str()
            .is_some_and(|d| d.contains("different directory")),
        "{other_json}"
    );

    // 5. Uninstall calls `disable --now` + `daemon-reload` and removes both unit files.
    let rm = eidx(home, &catalog)
        .args(["--json", "systemd", "uninstall"])
        .output()
        .unwrap();
    assert!(rm.status.success());
    let rm_json: serde_json::Value = serde_json::from_slice(&rm.stdout).unwrap();
    assert_eq!(rm_json["unloaded"], true);
    assert_eq!(rm_json["removed"], true);
    let log3 = fs::read_to_string(&log).unwrap();
    assert!(
        log3.contains("--user disable --now everyindex-sync.timer"),
        "{log3}"
    );
    assert!(!unit_dir.join("everyindex-sync.service").exists());
    assert!(!unit_dir.join("everyindex-sync.timer").exists());

    // 6. Installing with `--no-load` and uninstalling WITHOUT `--no-unload` tolerates an
    //    unregistered unit cleanly and still removes both files.
    let no_load = eidx(home, &catalog)
        .args(["systemd", "install", "--no-load"])
        .output()
        .unwrap();
    assert!(no_load.status.success());
    let clean_rm = eidx(home, &catalog)
        .args(["--json", "systemd", "uninstall"])
        .output()
        .unwrap();
    assert!(
        clean_rm.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&clean_rm.stderr)
    );
    let clean_json: serde_json::Value = serde_json::from_slice(&clean_rm.stdout).unwrap();
    assert_eq!(clean_json["unloaded"], false);
    assert_eq!(clean_json["removed"], true);
    assert!(!unit_dir.join("everyindex-sync.service").exists());
    assert!(!unit_dir.join("everyindex-sync.timer").exists());

    // 7. Custom `--unit-dir` live install links the paired `.service`, enables the `.timer`,
    //    and uninstall unlinks both cleanly.
    let custom_dir = home.join("custom-units");
    let custom_install = eidx(home, &catalog)
        .args([
            "systemd",
            "install",
            "--unit-dir",
            custom_dir.to_str().unwrap(),
            "--unit-prefix",
            "eidx-custom",
        ])
        .output()
        .unwrap();
    assert!(
        custom_install.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&custom_install.stderr)
    );
    let custom_log = fs::read_to_string(&log).unwrap();
    assert!(
        custom_log.contains("--user link ") && custom_log.contains("eidx-custom.service"),
        "{custom_log}"
    );
    assert!(
        custom_log.contains("--user enable --now ") && custom_log.contains("eidx-custom.timer"),
        "{custom_log}"
    );
    let custom_uninstall = eidx(home, &catalog)
        .args([
            "--json",
            "systemd",
            "uninstall",
            "--unit-dir",
            custom_dir.to_str().unwrap(),
            "--unit-prefix",
            "eidx-custom",
        ])
        .output()
        .unwrap();
    assert!(custom_uninstall.status.success());
    let custom_rm_log = fs::read_to_string(&log).unwrap();
    assert!(
        custom_rm_log.contains("--user disable --now eidx-custom.timer"),
        "{custom_rm_log}"
    );
    assert!(
        custom_rm_log.contains("--user disable eidx-custom.service"),
        "{custom_rm_log}"
    );
    assert!(!custom_dir.join("eidx-custom.service").exists());
    assert!(!custom_dir.join("eidx-custom.timer").exists());

    // Direct library helpers with load=false / unload=false also work cleanly.
    let (svc, tmr) = install_sync_units(&unit_dir, &cfg, false).unwrap();
    assert!(svc.is_file() && tmr.is_file());
    let res = uninstall_sync_units(&unit_dir, "everyindex-sync", false).unwrap();
    assert!(!res.unloaded && res.removed_service && res.removed_timer);
    assert!(!svc.exists() && !tmr.exists());
}

#[test]
fn systemd_rejects_bad_prefix_zero_interval_catalog_collision_and_unknown_source() {
    let tmp = tempdir().unwrap();
    let home = tmp.path();
    let catalog = home.join("catalog.sqlite");
    let docs = home.join("docs");
    fs::create_dir(&docs).unwrap();
    let cat = Catalog::open(&catalog).unwrap();
    cat.register_source(
        SourceKind::LocalFolder,
        docs.to_str().unwrap(),
        Some("docs"),
    )
    .unwrap();
    drop(cat);

    // Invalid unit prefixes (path traversal, suffix, empty string, trailing dot).
    for bad in ["../escape", "foo.service", "", "foo."] {
        let out = eidx(home, &catalog)
            .args(["systemd", "print", "--unit-prefix", bad])
            .output()
            .unwrap();
        assert!(!out.status.success(), "expected '{bad}' to be rejected");
    }

    // Zero interval.
    let zero = eidx(home, &catalog)
        .args(["systemd", "print", "--interval-secs", "0"])
        .output()
        .unwrap();
    assert!(!zero.status.success());

    // Unknown --source fails cleanly; registered --source succeeds.
    let missing = eidx(home, &catalog)
        .args(["systemd", "print", "--source", "nonexistent"])
        .output()
        .unwrap();
    assert!(!missing.status.success());

    let ok = eidx(home, &catalog)
        .args(["systemd", "print", "--source", "docs"])
        .output()
        .unwrap();
    assert!(
        ok.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let stdout = String::from_utf8_lossy(&ok.stdout);
    assert!(stdout.contains("\"--source\" \"docs\""), "{stdout}");

    // Catalog colliding with destination unit file must be rejected before writing.
    let unit_dir = home.join("units");
    let colliding_catalog = unit_dir.join("everyindex-sync.service");
    let collision = eidx(home, &colliding_catalog)
        .args([
            "systemd",
            "install",
            "--unit-dir",
            unit_dir.to_str().unwrap(),
            "--no-load",
        ])
        .output()
        .unwrap();
    assert!(!collision.status.success());
    assert!(!colliding_catalog.exists());
}
