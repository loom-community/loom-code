use loom_code_core::budget::Limits;
use loom_code_core::subagent::{
    ApprovalRoute, ChildBudget, ChildBudgetState, Role, SubagentError, SubagentSpec, Worktree,
};
use std::fs;

fn seeded_repo(dir: &std::path::Path) {
    let git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .status()
            .unwrap();
        assert!(status.success());
    };
    git(&["init", "-q"]);
    fs::write(dir.join("seed"), "seed").unwrap();
    git(&["add", "."]);
    git(&[
        "-c",
        "user.email=test@example.com",
        "-c",
        "user.name=test",
        "commit",
        "-qm",
        "seed",
    ]);
}

#[test]
fn roles_narrow_tools_and_reject_self_approval() {
    assert!(Role::Explore.allows_tool("read_file"));
    assert!(!Role::Explore.allows_tool("write_file"));
    assert!(Role::Reviewer.allows_tool("git_diff"));
    assert!(!Role::Reviewer.allows_tool("edit_file"));
    assert!(Role::Implementer.allows_tool("edit_file"));
    assert!(Role::Implementer.allows_tool("read_file"));

    let spec = SubagentSpec::new("child-1", "parent-1", Role::Implementer);
    let route = spec
        .approval_route(
            "edit_file",
            &serde_json::json!({"path": "a", "old": "a", "new": "b"}),
        )
        .unwrap();
    let ApprovalRoute::Escalate(request) = route else {
        panic!("must escalate")
    };
    assert_eq!(
        spec.self_approve(&request),
        Err(SubagentError::SelfApproval)
    );
}

#[test]
fn implementer_requires_independent_linked_worktree() {
    let root = tempfile::tempdir().unwrap();
    seeded_repo(root.path());
    let spec = SubagentSpec::new("child-1", "parent-1", Role::Implementer);
    assert_eq!(
        spec.validate_worktree(root.path(), root.path()),
        Err(SubagentError::NotLinkedWorktree)
    );

    let wt_home = tempfile::tempdir().unwrap();
    let worktree = Worktree::create(root.path(), wt_home.path().join("child"), "child-1").unwrap();
    assert!(spec.validate_worktree(root.path(), worktree.path()).is_ok());
    assert_eq!(worktree.parent(), root.path().canonicalize().unwrap());
    // A directory inside the parent working tree is not independent.
    assert_eq!(
        Worktree::create(root.path(), root.path().join("nested"), "child-2").unwrap_err(),
        SubagentError::NotLinkedWorktree
    );
}

#[test]
fn worktree_from_other_repository_is_rejected() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    seeded_repo(a.path());
    seeded_repo(b.path());
    let wt_home = tempfile::tempdir().unwrap();
    let foreign = Worktree::create(a.path(), wt_home.path().join("wt"), "foreign").unwrap();
    let spec = SubagentSpec::new("child-1", "parent-1", Role::Implementer);
    assert_eq!(
        spec.validate_worktree(b.path(), foreign.path()),
        Err(SubagentError::NotLinkedWorktree)
    );
}

#[test]
fn implementer_write_tools_escalate_to_parent_with_exact_identity() {
    let spec = SubagentSpec::new("child-1", "parent-1", Role::Implementer);
    let args = serde_json::json!({"path": "a.txt", "content": "x", "overwrite": true});
    let ApprovalRoute::Escalate(request) = spec.approval_route("write_file", &args).unwrap() else {
        panic!("implementer write must escalate");
    };
    assert_eq!(request.parent_id, "parent-1");
    assert_eq!(request.child_id, "child-1");
    assert_eq!(request.tool, "write_file");
    assert_eq!(
        request.identity,
        loom_code_core::policy::approval_identity("write_file", &args).unwrap()
    );
    // Reads need no approval; children can never approve anything themselves.
    assert_eq!(
        spec.approval_route("read_file", &serde_json::json!({"path": "a.txt"})),
        Ok(ApprovalRoute::NotRequired)
    );
    assert_eq!(
        spec.self_approve(&request),
        Err(SubagentError::SelfApproval)
    );
}

#[test]
fn read_only_roles_cannot_reach_write_tools_even_via_escalation() {
    let args = serde_json::json!({"path": "a.txt", "content": "x", "overwrite": true});
    for role in [Role::Explore, Role::Reviewer] {
        let spec = SubagentSpec::new("child", "parent", role);
        assert_eq!(
            spec.approval_route("write_file", &args),
            Err(SubagentError::ToolNotAllowed)
        );
    }
}

#[test]
fn child_allocation_must_fit_inside_parent_limits() {
    let parent = Limits {
        steps: Some(10),
        tokens: Some(1000),
        cost: Some(1.0),
        ..Limits::default()
    };
    let ok = Limits {
        steps: Some(4),
        tokens: Some(400),
        cost: Some(0.4),
        ..Limits::default()
    };
    let child = ChildBudget::allocate("child-1", "parent-1", &parent, ok.clone()).unwrap();
    assert_eq!(child.limits(), &ok);
    assert_eq!(child.state(), ChildBudgetState::Reserved);

    let too_big = Limits {
        steps: Some(11),
        ..Limits::default()
    };
    assert_eq!(
        ChildBudget::allocate("child-1", "parent-1", &parent, too_big).unwrap_err(),
        SubagentError::BudgetExceeded
    );
    // An unbounded child dimension cannot be carved from a bounded parent one.
    let unbounded = Limits {
        steps: None,
        ..Limits::default()
    };
    assert_eq!(
        ChildBudget::allocate("child-1", "parent-1", &parent, unbounded).unwrap_err(),
        SubagentError::BudgetExceeded
    );
}

#[test]
fn budget_lifecycle_emits_journal_events_with_association() {
    let parent = Limits {
        steps: Some(10),
        ..Limits::default()
    };
    let mut child = ChildBudget::allocate(
        "child-1",
        "parent-1",
        &parent,
        Limits {
            steps: Some(6),
            ..Limits::default()
        },
    )
    .unwrap();
    let allocated = child.event("subagent_budget_allocated");
    assert_eq!(allocated["child_id"], "child-1");
    assert_eq!(allocated["parent_id"], "parent-1");
    assert_eq!(allocated["limits"]["steps"], 6);

    for _ in 0..3 {
        child.reserve(None).unwrap();
    }
    child.settle(3, 100, 0.1).unwrap();
    let settled = child.event("subagent_budget_settled");
    assert_eq!(settled["tokens"], 103);
    assert_eq!(settled["cost"], 0.1);
    assert_eq!(child.state(), ChildBudgetState::Settled);

    assert_eq!(child.release(), 3);
    let released = child.event("subagent_budget_released");
    assert_eq!(released["returned_steps"], 3);
    assert_eq!(child.state(), ChildBudgetState::Released);
    // Settling or releasing twice is rejected.
    assert_eq!(child.settle(0, 0, 0.0), Err(SubagentError::BudgetExceeded));
    assert_eq!(child.release(), 0);
}

#[test]
fn child_budget_settle_and_release_stay_within_allocation() {
    let parent = Limits {
        steps: Some(10),
        ..Limits::default()
    };
    let mut child = ChildBudget::allocate(
        "child-1",
        "parent-1",
        &parent,
        Limits {
            steps: Some(4),
            ..Limits::default()
        },
    )
    .unwrap();
    assert_eq!(child.state(), ChildBudgetState::Reserved);
    for _ in 0..4 {
        child.reserve(None).unwrap();
    }
    assert_eq!(child.reserve(None), Err(SubagentError::BudgetExceeded));
    child.settle(40, 60, 0.0).unwrap();
    assert_eq!(child.release(), 0);
    assert_eq!(child.state(), ChildBudgetState::Released);
    assert_eq!(child.settle(1, 1, 0.0), Err(SubagentError::BudgetExceeded));
}

#[test]
fn child_budget_release_returns_unused_steps() {
    let parent = Limits {
        steps: Some(10),
        ..Limits::default()
    };
    let mut child = ChildBudget::allocate(
        "child-1",
        "parent-1",
        &parent,
        Limits {
            steps: Some(6),
            ..Limits::default()
        },
    )
    .unwrap();
    for _ in 0..3 {
        child.reserve(None).unwrap();
    }
    assert_eq!(child.release(), 3);
    assert_eq!(child.state(), ChildBudgetState::Released);
    assert_eq!(child.release(), 0);
    assert_eq!(child.reserve(None), Err(SubagentError::BudgetExceeded));
}

#[test]
fn parent_child_association_is_required() {
    let spec = SubagentSpec::new("child", "parent", Role::Explore);
    assert_eq!(spec.parent_id(), "parent");
    assert_eq!(spec.child_id(), "child");
    assert_eq!(
        spec.approval_route("read_file", &serde_json::json!({"path": "a"})),
        Ok(ApprovalRoute::NotRequired)
    );
    assert_eq!(
        SubagentSpec::new("", "parent", Role::Explore)
            .approval_route("read_file", &serde_json::json!({"path": "a"})),
        Err(SubagentError::InvalidAssociation)
    );
}
