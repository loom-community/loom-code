use anyhow::Result;
use loom_code_core::budget::Limits;
use loom_code_core::checkpoint::{
    ApprovalBinding, CheckpointSummary, replay, verify_approval_bindings,
};
use loom_code_core::fork::fork_session;
use loom_code_core::plan::{PathDecision, Plan, PlanStep};
use loom_code_core::session::Session;
use loom_code_core::subagent::{ApprovalRoute, ChildBudget, Role, SubagentError, SubagentSpec};
use serde_json::json;
use std::fs;

#[test]
fn explore_and_reviewer_cannot_write_tools() {
    for role in [Role::Explore, Role::Reviewer] {
        assert!(!role.allows_tool("edit_file"));
        assert!(!role.allows_tool("write_file"));
        assert!(!role.allows_tool("apply_patch"));
        let spec = SubagentSpec::new("child-1", "parent-1", role);
        assert_eq!(
            spec.approval_route("edit_file", &json!({"path":"a","old":"a","new":"b"})),
            Err(SubagentError::ToolNotAllowed)
        );
    }
}

#[test]
fn implementer_rejects_a_non_linked_worktree_even_when_marker_is_forged() -> Result<()> {
    let root = tempfile::tempdir()?;
    let ordinary = root.path().join("ordinary-child");
    fs::create_dir_all(&ordinary)?;
    fs::write(ordinary.join(".loom-linked-worktree"), "child-1")?;

    let spec = SubagentSpec::new("child-1", "parent-1", Role::Implementer);
    assert_eq!(
        spec.validate_worktree(root.path(), &ordinary),
        Err(SubagentError::NotLinkedWorktree)
    );
    Ok(())
}

#[test]
fn child_budget_rejects_spending_beyond_reserved_allocation() {
    let parent = Limits {
        steps: Some(100),
        ..Limits::default()
    };
    let mut budget = ChildBudget::allocate(
        "child-1",
        "parent-1",
        &parent,
        Limits {
            steps: Some(60),
            ..Limits::default()
        },
    )
    .unwrap();
    for _ in 0..60 {
        budget.reserve(None).unwrap();
    }
    assert_eq!(budget.reserve(None), Err(SubagentError::BudgetExceeded));
}

#[test]
fn child_agent_cannot_self_approve_a_write() {
    let spec = SubagentSpec::new("child-1", "parent-1", Role::Implementer);
    let ApprovalRoute::Escalate(request) = spec
        .approval_route(
            "write_file",
            &json!({"path":"a","content":"x","overwrite":true}),
        )
        .unwrap()
    else {
        panic!("implementer write must escalate to the parent");
    };
    assert_eq!(
        spec.self_approve(&request),
        Err(SubagentError::SelfApproval)
    );
}

#[test]
fn an_unplanned_write_requires_a_new_approval() {
    let mut plan = Plan::new(
        "plan-1",
        vec![PlanStep::new("edit source", ["src/lib.rs"], "medium")],
    );
    plan.approve().unwrap();

    assert_eq!(plan.check_path("src/lib.rs"), PathDecision::Allowed);
    assert_eq!(
        plan.check_path("Cargo.toml"),
        PathDecision::RequiresReapproval
    );
}

#[test]
fn checkpoint_old_approval_hash_is_invalid_after_state_changes() -> Result<()> {
    let old_hash = "a".repeat(64);
    let summary = CheckpointSummary::new(
        vec!["src/lib.rs".into()],
        vec![ApprovalBinding {
            approval_id: "approval-1".into(),
            name: "edit_file".into(),
            args_hash: old_hash.clone(),
        }],
        json!({"tokens": 10}),
    );
    let event = json!({
        "kind": "checkpoint_saved",
        "seq": 7,
        "data": summary,
    });
    let state = replay(&[event])?;

    assert!(verify_approval_bindings(
        &state,
        &[("edit_file".into(), old_hash.clone())]
    )?);
    assert!(!verify_approval_bindings(
        &state,
        &[("edit_file".into(), "b".repeat(64))]
    )?);
    Ok(())
}

#[test]
fn fork_does_not_inherit_a_parent_standing_grant() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut parent = Session::open(tmp.path(), false)?;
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

    let child = fork_session(&parent, 1)?;
    assert!(child.history.iter().all(|event| {
        event["kind"] != "approval_resolved" || event["data"]["choice"] != "standing reuse"
    }));
    Ok(())
}
