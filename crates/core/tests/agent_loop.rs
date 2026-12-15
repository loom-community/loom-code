use loom_code_core::{budget::Limits, loop_state::conversation};
use serde_json::json;

#[test]
fn resume_keeps_only_completed_turns() {
    let history = vec![
        json!({"kind":"run_started","data":{"prompt":"q"}}),
        json!({"kind":"run_finished","reason":"completed","data":{"answer":"a"}}),
        json!({"kind":"run_started","data":{"prompt":"interrupted"}}),
    ];
    assert_eq!(
        conversation(&history),
        vec![
            json!({"role":"user","content":"q"}),
            json!({"role":"assistant","content":"a"})
        ]
    );
}

#[test]
fn zero_step_budget_stops_before_request() {
    let limits: Limits = serde_json::from_value(json!({"steps":0})).unwrap();
    let mut budget = loom_code_core::budget::Budget::new(limits);
    assert_eq!(budget.reserve(None), Err("steps"));
}
