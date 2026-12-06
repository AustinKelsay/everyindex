use organize_everything::action::{
    ActionApprovalStatus, ActionError, ActionKind, ActionPlanInput, ApprovalPolicy,
    AutoApproveRule, DecisionRequirement, PlanStatus, ProposedAction, execute_plan,
    get_action_plan, list_action_journal, list_action_plans, propose_action_plan, undo_action,
    undo_last_plan, undo_plan,
};
use organize_everything::catalog::{Catalog, PeekRequest, SearchQuery};
use organize_everything::interpreter::{DecisionResult, InterpreterSuite};
use std::collections::BTreeMap;
use tempfile::TempDir;

#[test]
fn permanent_delete_is_rejected_at_the_action_boundary() {
    for forbidden in [
        "delete",
        "DELETE",
        "remove",
        "rm",
        "unlink",
        "purge",
        "permanent_delete",
        "destroy",
    ] {
        let err = ActionKind::parse(forbidden)
            .expect_err(&format!("expected '{forbidden}' to be rejected"));
        assert!(
            matches!(err, ActionError::PermanentDeleteForbidden(_)),
            "expected PermanentDeleteForbidden for '{forbidden}', got: {err:?}"
        );
    }

    // JSON deserialization of an ActionKind or ActionPlanInput must also reject delete.
    let raw_kind_err = serde_json::from_str::<ActionKind>("\"delete\"")
        .expect_err("JSON ActionKind 'delete' must be rejected");
    assert!(
        raw_kind_err.to_string().to_lowercase().contains("delete"),
        "unexpected error message: {raw_kind_err}"
    );

    let plan_json = r#"{
        "note": "unsafe delete attempt",
        "actions": [
            { "kind": "delete", "before_locator": "/tmp/foo.txt" }
        ]
    }"#;
    let plan_err = ActionPlanInput::from_json_str(plan_json)
        .expect_err("ActionPlanInput containing delete must be rejected");
    assert!(
        matches!(plan_err, ActionError::PermanentDeleteForbidden(_)),
        "expected PermanentDeleteForbidden, got: {plan_err:?}"
    );
}

#[test]
fn proposing_action_plan_stages_reviewable_preview_in_sqlite_without_touching_disk() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let source_dir = tmp.path().join("Desktop");
    let archive_dir = tmp.path().join("Archive");
    std::fs::create_dir_all(&source_dir).unwrap();

    let note_path = source_dir.join("notes.md");
    let draft_path = source_dir.join("draft.txt");
    let clutter_path = source_dir.join("debug_dump.log");
    std::fs::write(&note_path, "Quarterly launch plan notes").unwrap();
    std::fs::write(&draft_path, "Draft specification text").unwrap();
    std::fs::write(&clutter_path, "Temporary trace output").unwrap();

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&source_dir, Some("desktop"))
        .unwrap();
    catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();

    let moved_target = source_dir.join("projects").join("notes.md");
    let proposed = vec![
        ProposedAction::move_item(&note_path, &moved_target).with_reason("file under projects"),
        ProposedAction::rename(&draft_path, "spec_v1.txt").unwrap(),
        ProposedAction::archive(&clutter_path, &archive_dir).unwrap(),
    ];

    let policy = ApprovalPolicy::confirm_all();
    let staged = propose_action_plan(&catalog, &proposed, &policy, Some("Tidy desktop")).unwrap();

    assert_eq!(staged.status, PlanStatus::Staged);
    assert_eq!(staged.note.as_deref(), Some("Tidy desktop"));
    assert!(!staged.all_auto_approved);
    assert!(staged.requires_confirmation);
    assert_eq!(staged.actions.len(), 3);

    assert_eq!(staged.actions[0].kind, ActionKind::Move);
    assert_eq!(staged.actions[0].source_name, "desktop");
    assert_eq!(
        staged.actions[0].approval_status,
        ActionApprovalStatus::RequiresConfirmation
    );
    assert!(
        staged.actions[0]
            .after_locator
            .ends_with("projects/notes.md")
    );

    assert_eq!(staged.actions[1].kind, ActionKind::Rename);
    assert!(staged.actions[1].after_locator.ends_with("spec_v1.txt"));

    assert_eq!(staged.actions[2].kind, ActionKind::Archive);
    assert!(
        staged.actions[2]
            .after_locator
            .ends_with("Archive/debug_dump.log")
    );

    // Staging MUST NOT touch disk at all.
    assert!(note_path.exists());
    assert!(draft_path.exists());
    assert!(clutter_path.exists());
    assert!(!moved_target.exists());
    assert!(!source_dir.join("spec_v1.txt").exists());
    assert!(!archive_dir.exists());

    // Persisted in SQLite and readable via get_action_plan / list_action_plans.
    let fetched = get_action_plan(&catalog, &staged.id).unwrap();
    assert_eq!(fetched, staged);

    let all_plans = list_action_plans(&catalog).unwrap();
    assert_eq!(all_plans.len(), 1);
    assert_eq!(all_plans[0].id, staged.id);
}

fn make_noul_decision(question_key: &str, outcome: &str, confidence: f64) -> DecisionResult {
    let mut probs = BTreeMap::new();
    let other = (1.0 - confidence).clamp(0.0, 1.0);
    if outcome == "yes" {
        probs.insert("yes".to_string(), confidence);
        probs.insert("no".to_string(), other);
    } else {
        probs.insert("no".to_string(), confidence);
        probs.insert("yes".to_string(), other);
    }
    DecisionResult {
        question_key: question_key.to_string(),
        schema_version: "1".to_string(),
        model_id: "clef-flash".to_string(),
        decision_type: "noul".to_string(),
        outcome: outcome.to_string(),
        score: None,
        confidence,
        probabilities: probs,
    }
}

#[test]
fn unapproved_confirm_all_plan_never_mutates_disk() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let source_dir = tmp.path().join("Screens");
    let archive_dir = tmp.path().join("Archive");
    std::fs::create_dir_all(&source_dir).unwrap();

    let file_path = source_dir.join("invoice.txt");
    std::fs::write(&file_path, "Invoice #1042").unwrap();

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&source_dir, Some("screens"))
        .unwrap();
    catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();

    let plan = propose_action_plan(
        &catalog,
        &[ProposedAction::archive(&file_path, &archive_dir).unwrap()],
        &ApprovalPolicy::confirm_all(),
        None,
    )
    .unwrap();

    let err = execute_plan(&mut catalog, &plan.id, false)
        .expect_err("unapproved confirm-all plan must not execute");
    assert!(
        matches!(err, ActionError::ApprovalRequired { .. }),
        "expected ApprovalRequired, got: {err:?}"
    );

    // Zero disk mutation and plan remains staged.
    assert!(file_path.exists());
    assert!(!archive_dir.join("invoice.txt").exists());
    assert_eq!(
        get_action_plan(&catalog, &plan.id).unwrap().status,
        PlanStatus::Staged
    );
}

#[test]
fn approval_policy_auto_approves_high_confidence_clef_decision_and_blocks_below_threshold() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let source_dir = tmp.path().join("Screens");
    let archive_dir = tmp.path().join("Archive");
    std::fs::create_dir_all(&source_dir).unwrap();

    let high_conf_file = source_dir.join("clutter_high.txt");
    let low_conf_file = source_dir.join("clutter_low.txt");
    std::fs::write(&high_conf_file, "Transient debug screenshot dump").unwrap();
    std::fs::write(&low_conf_file, "Ambiguous screenshot note").unwrap();

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&source_dir, Some("screens"))
        .unwrap();
    catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();

    // Persist Clef Decisions: one above threshold (0.93), one below threshold (0.72).
    let high_match = catalog
        .match_for_locator(high_conf_file.to_str().unwrap(), 100)
        .unwrap();
    let low_match = catalog
        .match_for_locator(low_conf_file.to_str().unwrap(), 100)
        .unwrap();
    catalog
        .store_decision(
            high_match.item_id,
            None,
            &make_noul_decision("clutter", "yes", 0.93),
        )
        .unwrap();
    catalog
        .store_decision(
            low_match.item_id,
            None,
            &make_noul_decision("clutter", "yes", 0.72),
        )
        .unwrap();

    let policy = ApprovalPolicy::with_auto_rules(vec![
        AutoApproveRule::new("auto-archive-clutter")
            .with_action_kind(ActionKind::Archive)
            .with_source_name("screens")
            .with_destination_prefix(&archive_dir)
            .with_decision(
                DecisionRequirement::new("clutter")
                    .with_expected_outcome("yes")
                    .with_min_confidence(0.85),
            ),
    ]);

    // Verify JSON and TOML serialization/parsing round-trip identically.
    let json_policy =
        ApprovalPolicy::from_json_str(&serde_json::to_string(&policy).unwrap()).unwrap();
    assert_eq!(json_policy, policy);

    let toml_text = format!(
        r#"
mode = "auto_rules"

[[auto_approve_rules]]
name = "auto-archive-clutter"
action_kinds = ["archive"]
source_name = "screens"
destination_prefix = "{}"

[auto_approve_rules.decision]
question_key = "clutter"
expected_outcome = "yes"
min_confidence = 0.85
"#,
        archive_dir.display()
    );
    let toml_policy = ApprovalPolicy::from_toml_str(&toml_text).unwrap();
    assert_eq!(toml_policy, policy);

    // 1. High-confidence clutter plan auto-approves and executes without explicit Owner flag.
    let auto_plan = propose_action_plan(
        &catalog,
        &[ProposedAction::archive(&high_conf_file, &archive_dir).unwrap()],
        &toml_policy,
        Some("Auto-archive high-confidence clutter"),
    )
    .unwrap();
    assert!(auto_plan.all_auto_approved);
    assert!(!auto_plan.requires_confirmation);
    assert_eq!(
        auto_plan.actions[0].approval_status,
        ActionApprovalStatus::AutoApproved
    );
    assert_eq!(
        auto_plan.actions[0].matched_rule.as_deref(),
        Some("auto-archive-clutter")
    );

    let report = execute_plan(&mut catalog, &auto_plan.id, false).unwrap();
    assert_eq!(report.status, PlanStatus::Executed);
    assert!(report.auto_approved);
    assert!(!report.approved_by_owner);
    assert_eq!(report.executed_count, 1);
    assert!(!high_conf_file.exists());
    assert!(archive_dir.join("clutter_high.txt").exists());

    // 2. Below-threshold clutter plan requires confirmation and refuses unapproved execution.
    let blocked_plan = propose_action_plan(
        &catalog,
        &[ProposedAction::archive(&low_conf_file, &archive_dir).unwrap()],
        &toml_policy,
        Some("Low-confidence clutter"),
    )
    .unwrap();
    assert!(!blocked_plan.all_auto_approved);
    assert!(blocked_plan.requires_confirmation);
    assert_eq!(
        blocked_plan.actions[0].approval_status,
        ActionApprovalStatus::RequiresConfirmation
    );

    let err = execute_plan(&mut catalog, &blocked_plan.id, false)
        .expect_err("below-threshold Decision must not auto-approve");
    assert!(matches!(err, ActionError::ApprovalRequired { .. }));
    assert!(low_conf_file.exists());
    assert!(!archive_dir.join("clutter_low.txt").exists());
}

#[test]
fn preflight_aborts_entire_plan_without_moving_any_file_on_modified_missing_or_stale_source() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let source_dir = tmp.path().join("Docs");
    let archive_dir = tmp.path().join("Archive");
    std::fs::create_dir_all(&source_dir).unwrap();

    let good_file = source_dir.join("good.txt");
    let modified_file = source_dir.join("modified.txt");
    let missing_file = source_dir.join("vanished.txt");
    std::fs::write(&good_file, "Valid untouched file").unwrap();
    std::fs::write(&modified_file, "Original indexed contents").unwrap();
    std::fs::write(&missing_file, "Will be removed out-of-band").unwrap();

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&source_dir, Some("docs"))
        .unwrap();
    catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();

    // Case A: Second file is modified on disk after indexing -> first file MUST NOT move.
    let mod_plan = propose_action_plan(
        &catalog,
        &[
            ProposedAction::archive(&good_file, &archive_dir).unwrap(),
            ProposedAction::archive(&modified_file, &archive_dir).unwrap(),
        ],
        &ApprovalPolicy::confirm_all(),
        None,
    )
    .unwrap();
    std::fs::write(&modified_file, "Tampered content after indexing!").unwrap();

    let err = execute_plan(&mut catalog, &mod_plan.id, true)
        .expect_err("modified source item must fail pre-flight");
    assert!(
        matches!(err, ActionError::PreflightFailed { .. }),
        "expected PreflightFailed, got: {err:?}"
    );
    assert!(good_file.exists(), "good_file must not have moved");
    assert!(!archive_dir.join("good.txt").exists());
    assert!(!archive_dir.join("modified.txt").exists());
    assert_eq!(
        get_action_plan(&catalog, &mod_plan.id).unwrap().status,
        PlanStatus::Staged
    );

    // Case B: Second file is missing on disk -> first file MUST NOT move.
    let miss_plan = propose_action_plan(
        &catalog,
        &[
            ProposedAction::archive(&good_file, &archive_dir).unwrap(),
            ProposedAction::archive(&missing_file, &archive_dir).unwrap(),
        ],
        &ApprovalPolicy::confirm_all(),
        None,
    )
    .unwrap();
    std::fs::remove_file(&missing_file).unwrap();

    let err = execute_plan(&mut catalog, &miss_plan.id, true)
        .expect_err("missing source item must fail pre-flight");
    assert!(matches!(err, ActionError::PreflightFailed { .. }));
    assert!(good_file.exists(), "good_file must not have moved");
    assert!(!archive_dir.join("good.txt").exists());

    // Case C: Sync marks missing_file stale; even if recreated with different bytes, stale status aborts cleanly.
    catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();
    std::fs::write(&missing_file, "Will be removed out-of-band").unwrap();
    let stale_plan = propose_action_plan(
        &catalog,
        &[
            ProposedAction::archive(&good_file, &archive_dir).unwrap(),
            ProposedAction::archive(&missing_file, &archive_dir).unwrap(),
        ],
        &ApprovalPolicy::confirm_all(),
        None,
    )
    .unwrap();
    let err = execute_plan(&mut catalog, &stale_plan.id, true)
        .expect_err("stale catalog item must fail pre-flight");
    assert!(matches!(err, ActionError::PreflightFailed { .. }));
    assert!(good_file.exists());
    assert!(!archive_dir.join("good.txt").exists());
}

#[test]
fn preflight_aborts_on_existing_destination_and_duplicate_targets_within_same_plan() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let source_dir = tmp.path().join("Inbox");
    let target_dir = tmp.path().join("Sorted");
    std::fs::create_dir_all(&source_dir).unwrap();
    std::fs::create_dir_all(&target_dir).unwrap();

    let a_path = source_dir.join("a.txt");
    let b_path = source_dir.join("b.txt");
    let existing_dest = target_dir.join("occupied.txt");
    std::fs::write(&a_path, "Alpha document").unwrap();
    std::fs::write(&b_path, "Beta document").unwrap();
    std::fs::write(&existing_dest, "Pre-existing file at destination").unwrap();

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&source_dir, Some("inbox"))
        .unwrap();
    catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();

    // Case A: Destination already exists on disk -> neither a.txt nor b.txt moves.
    let dest_exists_plan = propose_action_plan(
        &catalog,
        &[
            ProposedAction::move_item(&a_path, target_dir.join("clean.txt")),
            ProposedAction::move_item(&b_path, &existing_dest),
        ],
        &ApprovalPolicy::confirm_all(),
        None,
    )
    .unwrap();

    let err = execute_plan(&mut catalog, &dest_exists_plan.id, true)
        .expect_err("existing destination must fail pre-flight");
    assert!(matches!(err, ActionError::PreflightFailed { .. }));
    assert!(a_path.exists());
    assert!(b_path.exists());
    assert!(!target_dir.join("clean.txt").exists());
    assert_eq!(
        std::fs::read_to_string(&existing_dest).unwrap(),
        "Pre-existing file at destination"
    );

    // Case B: Two actions in the same plan collide on the same target path -> neither moves.
    let shared_target = target_dir.join("collision.txt");
    let dup_target_plan = propose_action_plan(
        &catalog,
        &[
            ProposedAction::move_item(&a_path, &shared_target),
            ProposedAction::move_item(&b_path, &shared_target),
        ],
        &ApprovalPolicy::confirm_all(),
        None,
    )
    .unwrap();

    let err = execute_plan(&mut catalog, &dup_target_plan.id, true)
        .expect_err("duplicate targets in same plan must fail pre-flight");
    assert!(matches!(err, ActionError::PreflightFailed { .. }));
    assert!(a_path.exists());
    assert!(b_path.exists());
    assert!(!shared_target.exists());
}

#[test]
fn executed_plan_updates_catalog_search_and_peek_logs_append_only_journal_and_undoes_cleanly() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let source_dir = tmp.path().join("Workspace");
    let archive_dir = tmp.path().join("Archive");
    std::fs::create_dir_all(&source_dir).unwrap();

    let note_path = source_dir.join("polaris_notes.md");
    let memo_path = source_dir.join("old_memo.txt");
    let temp_log = source_dir.join("scratch_trace.log");
    std::fs::write(&note_path, "Polaris launch readiness checklist").unwrap();
    std::fs::write(&memo_path, "Nebula architecture memo").unwrap();
    std::fs::write(&temp_log, "Transient debug trace xyzzy").unwrap();

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&source_dir, Some("workspace"))
        .unwrap();
    catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();

    let moved_note = source_dir.join("launches").join("polaris_notes.md");
    let renamed_memo = source_dir.join("nebula_spec.txt");
    let archived_log = archive_dir.join("scratch_trace.log");

    let plan = propose_action_plan(
        &catalog,
        &[
            ProposedAction::move_item(&note_path, &moved_note),
            ProposedAction::rename(&memo_path, "nebula_spec.txt").unwrap(),
            ProposedAction::archive(&temp_log, &archive_dir).unwrap(),
        ],
        &ApprovalPolicy::confirm_all(),
        Some("Organize workspace"),
    )
    .unwrap();

    let exec = execute_plan(&mut catalog, &plan.id, true).unwrap();
    assert_eq!(exec.status, PlanStatus::Executed);
    assert_eq!(exec.executed_count, 3);
    assert_eq!(exec.journal_entries.len(), 3);

    // Disk reflects all 3 reversible actions.
    assert!(!note_path.exists() && moved_note.exists());
    assert!(!memo_path.exists() && renamed_memo.exists());
    assert!(!temp_log.exists() && archived_log.exists());

    // Search and peek immediately reflect the new locators and new filename!
    let polaris_hits = catalog.search(&SearchQuery::new("Polaris launch")).unwrap();
    assert_eq!(polaris_hits.len(), 1);
    assert_eq!(
        polaris_hits[0].locator,
        std::fs::canonicalize(&moved_note)
            .unwrap()
            .to_string_lossy()
    );
    assert_eq!(polaris_hits[0].relative_path, "launches/polaris_notes.md");

    let renamed_hits = catalog.search(&SearchQuery::new("nebula_spec")).unwrap();
    assert_eq!(renamed_hits.len(), 1);
    assert_eq!(
        renamed_hits[0].locator,
        std::fs::canonicalize(&renamed_memo)
            .unwrap()
            .to_string_lossy()
    );

    let peek_new = catalog
        .peek(&PeekRequest::new(renamed_memo.to_str().unwrap()))
        .unwrap();
    assert!(peek_new.excerpts[0].text.contains("Nebula architecture"));
    assert!(
        catalog
            .peek(&PeekRequest::new(memo_path.to_str().unwrap()))
            .is_err(),
        "old locator should no longer resolve after rename"
    );

    // Append-only Action journal has 3 executed, un-reversed rows with hashes and sizes.
    let journal_before_undo = list_action_journal(&catalog, Some(&plan.id)).unwrap();
    assert_eq!(journal_before_undo.len(), 3);
    for entry in &journal_before_undo {
        assert!(!entry.reversed);
        assert!(entry.undone_at_ms.is_none());
        assert!(entry.size_bytes.unwrap() > 0);
        assert!(entry.content_hash.as_ref().is_some_and(|h| h.len() == 64));
    }

    // Undo the most recent executed plan!
    let undo = undo_last_plan(&mut catalog).unwrap();
    assert_eq!(undo.plan_id.as_deref(), Some(plan.id.as_str()));
    assert_eq!(undo.restored_count, 3);
    assert_eq!(undo.restored.len(), 3);
    // Reversals run in reverse order of execution (archive -> rename -> move).
    assert_eq!(
        undo.restored[0].reverses_journal_id,
        Some(journal_before_undo[2].id)
    );
    assert_eq!(
        undo.restored[2].reverses_journal_id,
        Some(journal_before_undo[0].id)
    );

    // Original files restored on disk.
    assert!(note_path.exists() && !moved_note.exists());
    assert!(memo_path.exists() && !renamed_memo.exists());
    assert!(temp_log.exists() && !archived_log.exists());

    // Search and peek immediately reflect the restored original locators!
    let restored_hits = catalog.search(&SearchQuery::new("Polaris launch")).unwrap();
    assert_eq!(restored_hits.len(), 1);
    assert_eq!(
        restored_hits[0].locator,
        std::fs::canonicalize(&note_path).unwrap().to_string_lossy()
    );
    assert_eq!(restored_hits[0].relative_path, "polaris_notes.md");

    let peek_restored = catalog
        .peek(&PeekRequest::new(memo_path.to_str().unwrap()))
        .unwrap();
    assert!(
        peek_restored.excerpts[0]
            .text
            .contains("Nebula architecture")
    );

    // Subsequent sync skips all 3 restored items without errors or stale items.
    let resync = catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();
    assert_eq!(resync[0].skipped, 3);
    assert_eq!(resync[0].indexed, 0);
    assert_eq!(resync[0].marked_stale, 0);

    // Journal is strictly append-only: 3 original rows (now reversed=true) + 3 reversal rows = 6 rows.
    let journal_after_undo = list_action_journal(&catalog, Some(&plan.id)).unwrap();
    assert_eq!(journal_after_undo.len(), 6);
    assert_eq!(
        journal_after_undo
            .iter()
            .filter(|e| e.status == "executed" && e.reversed && e.undone_at_ms.is_some())
            .count(),
        3
    );
    assert_eq!(
        journal_after_undo
            .iter()
            .filter(|e| e.status == "reversal" && e.reverses_journal_id.is_some())
            .count(),
        3
    );
    assert_eq!(
        get_action_plan(&catalog, &plan.id).unwrap().status,
        PlanStatus::Undone
    );

    // Calling undo_last_plan again when nothing remains returns NothingToUndo.
    let err = undo_last_plan(&mut catalog).expect_err("no un-reversed plans remain");
    assert!(matches!(err, ActionError::NothingToUndo));
}

#[test]
fn undo_single_action_and_refuse_to_clobber_newly_created_file_at_original_path() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let source_dir = tmp.path().join("Notes");
    let archive_dir = tmp.path().join("Archive");
    std::fs::create_dir_all(&source_dir).unwrap();

    let first = source_dir.join("first.txt");
    let second = source_dir.join("second.txt");
    std::fs::write(&first, "First original content").unwrap();
    std::fs::write(&second, "Second original content").unwrap();

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&source_dir, Some("notes"))
        .unwrap();
    catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();

    let plan = propose_action_plan(
        &catalog,
        &[
            ProposedAction::archive(&first, &archive_dir).unwrap(),
            ProposedAction::archive(&second, &archive_dir).unwrap(),
        ],
        &ApprovalPolicy::confirm_all(),
        None,
    )
    .unwrap();
    let exec = execute_plan(&mut catalog, &plan.id, true).unwrap();

    // Undo only the first action individually -> plan becomes PartiallyUndone.
    let single_undo = undo_action(&mut catalog, exec.journal_entries[0].id).unwrap();
    assert_eq!(single_undo.restored_count, 1);
    assert!(first.exists());
    assert!(!archive_dir.join("first.txt").exists());
    assert_eq!(
        get_action_plan(&catalog, &plan.id).unwrap().status,
        PlanStatus::PartiallyUndone
    );

    // Now create a brand-new file at `second`'s original path!
    std::fs::write(
        &second,
        "Brand new replacement file — MUST NOT BE CLOBBERED",
    )
    .unwrap();

    // Attempting undo_plan (or undo_action) MUST refuse cleanly and preserve BOTH files!
    let err = undo_plan(&mut catalog, &plan.id)
        .expect_err("undo must refuse to overwrite newly created file at original path");
    assert!(
        matches!(err, ActionError::UndoConflict { .. }),
        "expected UndoConflict, got: {err:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&second).unwrap(),
        "Brand new replacement file — MUST NOT BE CLOBBERED"
    );
    assert_eq!(
        std::fs::read_to_string(archive_dir.join("second.txt")).unwrap(),
        "Second original content"
    );

    let err_single = undo_action(&mut catalog, exec.journal_entries[1].id)
        .expect_err("undo_action must also refuse to clobber newly created file");
    assert!(matches!(err_single, ActionError::UndoConflict { .. }));

    // Once the Owner removes the blocking file, undo_plan succeeds and finishes the plan.
    std::fs::remove_file(&second).unwrap();
    let finished = undo_plan(&mut catalog, &plan.id).unwrap();
    assert_eq!(finished.restored_count, 1);
    assert_eq!(
        std::fs::read_to_string(&second).unwrap(),
        "Second original content"
    );
    assert!(!archive_dir.join("second.txt").exists());
    assert_eq!(
        get_action_plan(&catalog, &plan.id).unwrap().status,
        PlanStatus::Undone
    );
}

#[test]
fn cli_end_to_end_plan_propose_show_execute_search_and_undo_json_and_human() {
    use serde_json::Value;
    use std::process::Command;

    let oe = || Command::new(env!("CARGO_BIN_EXE_oe"));

    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let folder = tmp.path().join("Screens");
    let archive_dir = tmp.path().join("Archive");
    std::fs::create_dir_all(&folder).unwrap();

    let report_file = folder.join("quarterly_report.md");
    let draft_file = folder.join("rough_draft.txt");
    let clutter_file = folder.join("tmp_debug.log");
    std::fs::write(&report_file, "Zephyr quarterly metrics report").unwrap();
    std::fs::write(&draft_file, "Orion architecture draft").unwrap();
    std::fs::write(&clutter_file, "Disposable debug output").unwrap();

    // 1. Register source and sync via CLI.
    assert!(
        oe().args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "source",
            "add",
            folder.to_str().unwrap(),
            "--name",
            "screens",
        ])
        .status()
        .unwrap()
        .success()
    );
    assert!(
        oe().args(["--catalog", catalog_path.to_str().unwrap(), "sync"])
            .status()
            .unwrap()
            .success()
    );

    // 2. Permanent delete in --plan-file is rejected cleanly with non-zero exit.
    let delete_plan_file = tmp.path().join("bad_delete.json");
    std::fs::write(
        &delete_plan_file,
        format!(
            r#"{{ "actions": [{{ "kind": "delete", "before_locator": "{}" }}] }}"#,
            clutter_file.display()
        ),
    )
    .unwrap();
    let bad_propose = oe()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "plan",
            "propose",
            "--plan-file",
            delete_plan_file.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!bad_propose.status.success());
    assert!(
        String::from_utf8_lossy(&bad_propose.stderr)
            .to_lowercase()
            .contains("delete")
    );
    assert!(clutter_file.exists());

    // 3. oe plan propose with --move, --rename, and --archive --dest (--json).
    let moved_report = folder.join("reports").join("quarterly_report.md");
    let propose_out = oe()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "plan",
            "propose",
            "--move",
            report_file.to_str().unwrap(),
            moved_report.to_str().unwrap(),
            "--rename",
            draft_file.to_str().unwrap(),
            "orion_spec.txt",
            "--archive",
            clutter_file.to_str().unwrap(),
            "--dest",
            archive_dir.to_str().unwrap(),
            "--note",
            "CLI tidy pass",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        propose_out.status.success(),
        "propose failed: {}",
        String::from_utf8_lossy(&propose_out.stderr)
    );
    let proposed_json: Value = serde_json::from_slice(&propose_out.stdout).unwrap();
    let plan_id = proposed_json["id"].as_str().unwrap().to_string();
    assert_eq!(proposed_json["status"], "staged");
    assert_eq!(proposed_json["requires_confirmation"], true);
    assert_eq!(proposed_json["actions"].as_array().unwrap().len(), 3);

    // Zero disk mutations during propose.
    assert!(report_file.exists() && !moved_report.exists());
    assert!(draft_file.exists() && !folder.join("orion_spec.txt").exists());
    assert!(clutter_file.exists() && !archive_dir.exists());

    // 4. oe plan list (--json & human) and oe plan show <PLAN_ID> (--json & human).
    let list_out = oe()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "plan",
            "list",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(list_out.status.success());
    let listed: Value = serde_json::from_slice(&list_out.stdout).unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["id"], plan_id);

    let show_human = oe()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "plan",
            "show",
            &plan_id,
        ])
        .output()
        .unwrap();
    assert!(show_human.status.success());
    let show_text = String::from_utf8_lossy(&show_human.stdout);
    assert!(show_text.contains(&plan_id));
    assert!(show_text.contains("orion_spec.txt"));
    assert!(show_text.contains("requires_confirmation"));

    // 5. oe plan execute <PLAN_ID> WITHOUT --yes fails cleanly and does NOT touch disk.
    let unapproved_exec = oe()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "plan",
            "execute",
            &plan_id,
        ])
        .output()
        .unwrap();
    assert!(!unapproved_exec.status.success());
    assert!(report_file.exists() && !moved_report.exists());

    // 6. oe plan execute <PLAN_ID> --yes --json executes all 3 actions.
    let exec_out = oe()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "plan",
            "execute",
            &plan_id,
            "--yes",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        exec_out.status.success(),
        "execute failed: {}",
        String::from_utf8_lossy(&exec_out.stderr)
    );
    let exec_json: Value = serde_json::from_slice(&exec_out.stdout).unwrap();
    assert_eq!(exec_json["status"], "executed");
    assert_eq!(exec_json["executed_count"], 3);
    assert_eq!(exec_json["approved_by_owner"], true);

    assert!(!report_file.exists() && moved_report.exists());
    assert!(!draft_file.exists() && folder.join("orion_spec.txt").exists());
    assert!(!clutter_file.exists() && archive_dir.join("tmp_debug.log").exists());

    // 7. oe search immediately returns the updated locator!
    let search_out = oe()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "search",
            "Zephyr quarterly",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(search_out.status.success());
    let matches: Value = serde_json::from_slice(&search_out.stdout).unwrap();
    assert_eq!(matches.as_array().unwrap().len(), 1);
    assert_eq!(matches[0]["relative_path"], "reports/quarterly_report.md");

    // 8. oe undo --json restores original paths and Catalog locators.
    let undo_out = oe()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "undo",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        undo_out.status.success(),
        "undo failed: {}",
        String::from_utf8_lossy(&undo_out.stderr)
    );
    let undo_json: Value = serde_json::from_slice(&undo_out.stdout).unwrap();
    assert_eq!(undo_json["plan_id"], plan_id);
    assert_eq!(undo_json["restored_count"], 3);

    assert!(report_file.exists() && !moved_report.exists());
    assert!(draft_file.exists() && !folder.join("orion_spec.txt").exists());
    assert!(clutter_file.exists() && !archive_dir.join("tmp_debug.log").exists());

    let search_after_undo = oe()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "search",
            "Zephyr quarterly",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(search_after_undo.status.success());
    let restored_matches: Value = serde_json::from_slice(&search_after_undo.stdout).unwrap();
    assert_eq!(restored_matches[0]["relative_path"], "quarterly_report.md");

    // 9. Auto-approve policy file via --policy allows `oe plan execute <ID>` without `--yes`,
    //    and human `oe undo` works cleanly.
    let policy_path = tmp.path().join("policy.json");
    std::fs::write(
        &policy_path,
        serde_json::json!({
            "mode": "auto_rules",
            "auto_approve_rules": [
                {
                    "name": "auto-archive-screens",
                    "action_kinds": ["archive"],
                    "source_name": "screens",
                    "destination_prefix": archive_dir.to_string_lossy()
                }
            ]
        })
        .to_string(),
    )
    .unwrap();

    let auto_propose = oe()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "plan",
            "propose",
            "--archive",
            clutter_file.to_str().unwrap(),
            "--dest",
            archive_dir.to_str().unwrap(),
            "--policy",
            policy_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(auto_propose.status.success());
    let auto_json: Value = serde_json::from_slice(&auto_propose.stdout).unwrap();
    let auto_plan_id = auto_json["id"].as_str().unwrap().to_string();
    assert_eq!(auto_json["all_auto_approved"], true);

    let auto_exec = oe()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "plan",
            "execute",
            &auto_plan_id,
        ])
        .output()
        .unwrap();
    assert!(
        auto_exec.status.success(),
        "auto-approved execute failed: {}",
        String::from_utf8_lossy(&auto_exec.stderr)
    );
    assert!(!clutter_file.exists() && archive_dir.join("tmp_debug.log").exists());

    // Human-readable `oe undo` restores clutter_file.
    let human_undo = oe()
        .args(["--catalog", catalog_path.to_str().unwrap(), "undo"])
        .output()
        .unwrap();
    assert!(human_undo.status.success());
    assert!(String::from_utf8_lossy(&human_undo.stdout).contains("Restored 1 action"));
    assert!(clutter_file.exists());
}

#[test]
fn cross_source_move_updates_source_membership_and_legacy_schema_migrates_idempotently() {
    use rusqlite::Connection;

    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("legacy_catalog.sqlite");
    let inbox_dir = tmp.path().join("Inbox");
    let archive_src_dir = tmp.path().join("ArchiveSource");
    std::fs::create_dir_all(&inbox_dir).unwrap();
    std::fs::create_dir_all(&archive_src_dir).unwrap();

    // Seed a legacy pre-Ticket-05 action_plans & action_journal schema to verify idempotent migration.
    {
        let conn = Connection::open(&catalog_path).unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE action_plans (
                id TEXT PRIMARY KEY,
                status TEXT NOT NULL,
                created_at_ms INTEGER NOT NULL,
                executed_at_ms INTEGER
            );
            CREATE TABLE action_journal (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                plan_id TEXT REFERENCES action_plans(id),
                action_kind TEXT NOT NULL,
                source_id INTEGER,
                before_locator TEXT NOT NULL,
                after_locator TEXT NOT NULL,
                status TEXT NOT NULL,
                executed_at_ms INTEGER NOT NULL,
                undone_at_ms INTEGER
            );
            "#,
        )
        .unwrap();
    }

    let doc_path = inbox_dir.join("tax_receipt.txt");
    std::fs::write(&doc_path, "Tax receipt 2026 deductible expense").unwrap();

    // Opening migrates legacy tables idempotently (even if opened twice).
    let _first_open = Catalog::open(&catalog_path).unwrap();
    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&inbox_dir, Some("inbox"))
        .unwrap();
    catalog
        .register_local_source(&archive_src_dir, Some("archive_src"))
        .unwrap();
    catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();

    let dest_in_archive_src = archive_src_dir.join("2026").join("tax_receipt.txt");
    let plan = propose_action_plan(
        &catalog,
        &[ProposedAction::move_item(&doc_path, &dest_in_archive_src)],
        &ApprovalPolicy::confirm_all(),
        Some("Cross-source archive"),
    )
    .unwrap();
    execute_plan(&mut catalog, &plan.id, true).unwrap();

    // Search scoped to archive_src finds the moved item immediately; inbox does not.
    let in_archive = catalog
        .search(&SearchQuery::new("deductible expense").with_source("archive_src"))
        .unwrap();
    assert_eq!(in_archive.len(), 1);
    assert_eq!(in_archive[0].relative_path, "2026/tax_receipt.txt");

    let in_inbox = catalog
        .search(&SearchQuery::new("deductible expense").with_source("inbox"))
        .unwrap();
    assert!(in_inbox.is_empty());

    // Undo restores membership back to inbox!
    undo_last_plan(&mut catalog).unwrap();
    let back_in_inbox = catalog
        .search(&SearchQuery::new("deductible expense").with_source("inbox"))
        .unwrap();
    assert_eq!(back_in_inbox.len(), 1);
    assert_eq!(back_in_inbox[0].relative_path, "tax_receipt.txt");
}

#[test]
fn action_journal_is_strictly_append_only_and_never_updates_or_deletes_rows_on_undo() {
    use rusqlite::Connection;

    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let source_dir = tmp.path().join("Inbox");
    let archive_dir = tmp.path().join("Archive");
    std::fs::create_dir_all(&source_dir).unwrap();

    let doc_path = source_dir.join("ledger.txt");
    std::fs::write(&doc_path, "Append-only ledger invariant").unwrap();

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&source_dir, Some("inbox"))
        .unwrap();
    catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();

    // Enforce append-only invariant directly in SQLite: any UPDATE or DELETE on action_journal aborts.
    {
        let raw_conn = Connection::open(&catalog_path).unwrap();
        raw_conn
            .execute_batch(
                r#"
                CREATE TRIGGER forbid_action_journal_update
                BEFORE UPDATE ON action_journal
                BEGIN
                    SELECT RAISE(ABORT, 'action_journal is strictly append-only (UPDATE forbidden)');
                END;
                CREATE TRIGGER forbid_action_journal_delete
                BEFORE DELETE ON action_journal
                BEGIN
                    SELECT RAISE(ABORT, 'action_journal is strictly append-only (DELETE forbidden)');
                END;
                "#,
            )
            .unwrap();
    }

    let plan = propose_action_plan(
        &catalog,
        &[ProposedAction::archive(&doc_path, &archive_dir).unwrap()],
        &ApprovalPolicy::confirm_all(),
        Some("Append-only journal test"),
    )
    .unwrap();
    let exec = execute_plan(&mut catalog, &plan.id, true).unwrap();
    assert_eq!(exec.executed_count, 1);
    let orig_journal_id = exec.journal_entries[0].id;

    // Undo MUST succeed without executing any UPDATE or DELETE on action_journal!
    let undone = undo_last_plan(&mut catalog).unwrap();
    assert_eq!(undone.restored_count, 1);
    let rev_entry = &undone.restored[0];
    assert_eq!(rev_entry.reverses_journal_id, Some(orig_journal_id));
    assert_eq!(rev_entry.status, "reversal");

    // Raw stored executed row was never mutated (reversed stays 0, undone_at_ms stays NULL).
    let raw_conn = Connection::open(&catalog_path).unwrap();
    let (raw_reversed, raw_undone_at): (i64, Option<i64>) = raw_conn
        .query_row(
            "SELECT reversed, undone_at_ms FROM action_journal WHERE id = ?1",
            [orig_journal_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        raw_reversed, 0,
        "original journal row must never be updated"
    );
    assert_eq!(
        raw_undone_at, None,
        "original journal row undone_at_ms must never be updated"
    );

    // Public read API dynamically derives reversed=true and undone_at_ms from the reversal row.
    let entries = list_action_journal(&catalog, Some(&plan.id)).unwrap();
    assert_eq!(entries.len(), 2);
    assert!(entries[0].reversed);
    assert_eq!(entries[0].undone_at_ms, Some(rev_entry.executed_at_ms));
    assert!(!entries[1].reversed);
    assert_eq!(entries[1].reverses_journal_id, Some(orig_journal_id));

    // Attempting to undo the already-reversed entry again must be rejected cleanly.
    let err = undo_action(&mut catalog, orig_journal_id)
        .expect_err("already-reversed entry must not undo twice");
    assert!(matches!(err, ActionError::AlreadyReversed(id) if id == orig_journal_id));
    let err_last = undo_last_plan(&mut catalog).expect_err("no un-reversed plans remain");
    assert!(matches!(err_last, ActionError::NothingToUndo));
}

#[test]
fn reversible_tag_action_stages_executes_surfaces_in_peek_journals_and_undoes_cleanly_including_cli()
 {
    use serde_json::Value;
    use std::process::Command;

    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let source_dir = tmp.path().join("Inbox");
    std::fs::create_dir_all(&source_dir).unwrap();

    let doc_path = source_dir.join("invoice_2026.md");
    std::fs::write(&doc_path, "2026 consulting invoice for Acme").unwrap();

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&source_dir, Some("inbox"))
        .unwrap();
    catalog
        .sync_all_sources(&InterpreterSuite::native())
        .unwrap();

    let plan = propose_action_plan(
        &catalog,
        &[
            ProposedAction::tag(&doc_path, "taxes-2026").unwrap(),
            ProposedAction::tag(&doc_path, "priority").unwrap(),
        ],
        &ApprovalPolicy::confirm_all(),
        Some("Tag invoice for tax season"),
    )
    .unwrap();
    assert_eq!(plan.status, PlanStatus::Staged);
    assert_eq!(plan.actions.len(), 2);
    assert_eq!(plan.actions[0].kind, ActionKind::Tag);

    // Staging must not persist any tags yet.
    let peek_before = catalog
        .peek(&PeekRequest::metadata_only(doc_path.to_str().unwrap()))
        .unwrap();
    assert!(peek_before.tags.is_empty());

    // Executing persists both tags and appends journal entries.
    let exec = execute_plan(&mut catalog, &plan.id, true).unwrap();
    assert_eq!(exec.status, PlanStatus::Executed);
    assert_eq!(exec.executed_count, 2);

    let peek_after = catalog
        .peek(&PeekRequest::metadata_only(doc_path.to_str().unwrap()))
        .unwrap();
    assert_eq!(peek_after.tags, vec!["priority", "taxes-2026"]);

    // Undo single tag action removes only that tag.
    undo_action(&mut catalog, exec.journal_entries[0].id).unwrap();
    let peek_mid = catalog
        .peek(&PeekRequest::metadata_only(doc_path.to_str().unwrap()))
        .unwrap();
    assert_eq!(peek_mid.tags, vec!["priority"]);
    assert_eq!(
        get_action_plan(&catalog, &plan.id).unwrap().status,
        PlanStatus::PartiallyUndone
    );

    // Undo remaining tag action in the plan removes all tags cleanly.
    undo_plan(&mut catalog, &plan.id).unwrap();
    let peek_undone = catalog
        .peek(&PeekRequest::metadata_only(doc_path.to_str().unwrap()))
        .unwrap();
    assert!(peek_undone.tags.is_empty());
    assert_eq!(
        get_action_plan(&catalog, &plan.id).unwrap().status,
        PlanStatus::Undone
    );

    // CLI round-trip: `oe plan propose --tag <LOCATOR> <TAG>` -> execute --yes -> peek -> undo.
    let oe = || Command::new(env!("CARGO_BIN_EXE_oe"));
    let propose_out = oe()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "plan",
            "propose",
            "--tag",
            doc_path.to_str().unwrap(),
            "cli-reviewed",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        propose_out.status.success(),
        "cli propose --tag failed: {}",
        String::from_utf8_lossy(&propose_out.stderr)
    );
    let cli_plan: Value = serde_json::from_slice(&propose_out.stdout).unwrap();
    let cli_plan_id = cli_plan["id"].as_str().unwrap();
    assert_eq!(cli_plan["actions"][0]["kind"], "tag");

    let exec_out = oe()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "plan",
            "execute",
            cli_plan_id,
            "--yes",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(exec_out.status.success());

    let peek_out = oe()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "peek",
            doc_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(peek_out.status.success());
    let peek_json: Value = serde_json::from_slice(&peek_out.stdout).unwrap();
    assert_eq!(peek_json["tags"], serde_json::json!(["cli-reviewed"]));

    let undo_out = oe()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "undo",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(undo_out.status.success());

    let peek_after_undo = oe()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "peek",
            doc_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    let peek_after_json: Value = serde_json::from_slice(&peek_after_undo.stdout).unwrap();
    assert!(
        peek_after_json
            .get("tags")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty)
    );
}
