use loom_code_core::plan::{PathDecision, Plan, PlanStatus, PlanStep};

#[test]
fn plan_is_structured_with_id_files_and_risk() {
    let plan = Plan::new(
        "plan-42",
        vec![PlanStep::new(
            "update config",
            vec!["src/config.rs"],
            "medium",
        )],
    );

    assert_eq!(plan.plan_id, "plan-42");
    assert_eq!(plan.status, PlanStatus::Pending);
    assert_eq!(plan.steps[0].files, vec!["src/config.rs"]);
    assert_eq!(plan.steps[0].risk, "medium");
}

#[test]
fn approval_moves_plan_to_default_status() {
    let mut plan = Plan::new("plan-1", vec![]);

    plan.approve().unwrap();

    assert_eq!(plan.status, PlanStatus::Approved);
    assert!(plan.is_default());
}

#[test]
fn paths_outside_approved_plan_require_reapproval() {
    let mut plan = Plan::new(
        "plan-1",
        vec![PlanStep::new("edit", vec!["src/lib.rs"], "low")],
    );
    plan.approve().unwrap();

    assert_eq!(plan.check_path("src/lib.rs"), PathDecision::Allowed);
    assert_eq!(
        plan.check_path("src/other.rs"),
        PathDecision::RequiresReapproval
    );
}
