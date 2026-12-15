use anyhow::Result;
use loom_code_core::checkpoint::{
    ApprovalBinding, CheckpointSummary, CheckpointThreshold, ReplayState, replay, save,
    should_checkpoint, verify_approval_bindings,
};
use serde_json::json;
use std::fs;

#[test]
fn threshold_and_summary_capture_checkpoint_state() -> Result<()> {
    let threshold = CheckpointThreshold {
        event_interval: 3,
        ..Default::default()
    };
    assert!(!should_checkpoint(2, 0, &threshold, 0, 0, 10));
    assert!(should_checkpoint(3, 0, &threshold, 0, 0, 10));
    let summary = CheckpointSummary::new(
        vec!["src/lib.rs".into()],
        vec![ApprovalBinding {
            approval_id: "a1".into(),
            name: "edit_file".into(),
            args_hash: "a".repeat(64),
        }],
        json!({"tokens": 90}),
    );
    assert_eq!(summary.modified_files, vec!["src/lib.rs"]);
    assert!(!summary.binding_hash.is_empty());
    Ok(())
}

#[test]
fn replay_restores_summary_and_invalidates_changed_approval_hash() -> Result<()> {
    let hash = "a".repeat(64);
    let summary = CheckpointSummary::new(
        vec!["a".into()],
        vec![ApprovalBinding {
            approval_id: "x".into(),
            name: "edit_file".into(),
            args_hash: hash.clone(),
        }],
        json!({"tokens": 5}),
    );
    let events = vec![json!({"kind":"checkpoint_saved","seq":0,"data":summary.as_data()})];
    let state: ReplayState = replay(&events)?;
    assert!(state.summary.modified_files.contains(&"a".into()));
    assert!(verify_approval_bindings(
        &state,
        &[("edit_file".into(), hash)]
    )?);
    assert!(!verify_approval_bindings(
        &state,
        &[("edit_file".into(), "b".repeat(64))]
    )?);
    Ok(())
}

#[test]
fn save_and_recover_roundtrip_verified_journal() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("journal.jsonl");
    let mut journal = loom_code_core::journal::Journal::open(&path, "run")?;
    let summary = CheckpointSummary::new(vec!["a".into()], vec![], json!({"tokens": 5}));
    save(&mut journal, &summary)?;
    drop(journal);
    let recovered = loom_code_core::checkpoint::recover(&path)?;
    assert_eq!(recovered.summary, summary);
    assert!(!fs::read_to_string(path)?.is_empty());
    Ok(())
}
