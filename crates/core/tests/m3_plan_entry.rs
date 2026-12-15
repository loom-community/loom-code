use loom_code_core::plan::{Plan, PlanStatus, PlanStep};
use serde_json::json;

#[test]
fn structured_plan_can_be_extracted_and_rendered() {
    let value = json!({"plan_id":"p-1","steps":[{"description":"fix","files":["src/lib.rs"],"risk":"low"}]});
    let plan = Plan::from_value(&value).unwrap();
    assert_eq!(plan.plan_id, "p-1");
    assert_eq!(plan.steps[0], PlanStep::new("fix", ["src/lib.rs"], "low"));
    assert_eq!(plan.status, PlanStatus::Pending);
}

#[test]
fn non_plan_model_text_is_not_treated_as_plan() {
    assert!(Plan::from_value(&json!({"content":"ordinary answer"})).is_err());
}
