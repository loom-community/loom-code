use anyhow::Result;
use loom_code_core::{fork::fork_session, session::Session};
use serde_json::json;
use std::fs;

#[test]
fn fork_copies_history_at_seq_and_isolates_parent_and_standing_grants() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut parent = Session::open(tmp.path(), false)?;
    let parent_id = parent.id.clone();
    parent
        .journal
        .append("run_started", json!({"data":{"task":"root"}}))?;
    parent.journal.append(
        "approval_resolved",
        json!({
            "approval_id":"grant",
            "call_id":"call",
            "args_hash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "decision":"approved",
            "data":{"choice":"standing reuse"}
        }),
    )?;
    parent
        .journal
        .append("model_completed", json!({"output":"before fork"}))?;
    let parent_before = fs::read_to_string(parent.dir.join("journal.jsonl"))?;

    let child = fork_session(&parent, 3)?;
    assert_ne!(child.id, parent_id);
    assert_eq!(child.parent_session, parent_id);
    assert_eq!(child.fork_seq, 3);
    assert_eq!(child.history[0]["kind"], "fork");
    assert_eq!(child.history[0]["data"]["parent_session"], parent_id);
    assert_eq!(child.history[0]["data"]["child_id"], child.id);
    assert_eq!(child.history[0]["data"]["fork_seq"], 3);
    assert!(
        child
            .history
            .iter()
            .all(|event| event["run_id"] == child.id)
    );
    assert!(
        child
            .history
            .iter()
            .all(|event| event["data"]["choice"] != "standing reuse")
    );
    assert!(
        child
            .history
            .iter()
            .any(|event| event["output"] == "before fork")
    );

    drop(child);
    assert_eq!(
        fs::read_to_string(parent.dir.join("journal.jsonl"))?,
        parent_before
    );
    Ok(())
}
