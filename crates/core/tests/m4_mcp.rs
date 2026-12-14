use loom_core::{
    mcp::{Effect, McpClient, McpError, ToolDescriptor, policy_decision, scrub_env},
    policy::Decision,
};
use serde_json::json;
use std::collections::BTreeMap;

#[test]
fn unknown_effect_is_highest_risk_and_requires_approval() {
    let tool = ToolDescriptor::from_json(&json!({
        "name": "mystery",
        "inputSchema": {"type":"object"}
    }))
    .unwrap();
    assert_eq!(tool.effect, Effect::Unknown);
    assert!(tool.requires_approval());
}

#[test]
fn known_effect_annotations_are_parsed() {
    let tool = ToolDescriptor::from_json(&json!({
        "name": "read",
        "description": "read data",
        "annotations": {"sideEffect": "read"},
        "inputSchema": {"type":"object"}
    }))
    .unwrap();
    assert_eq!(tool.effect, Effect::Read);
    assert!(!tool.requires_approval());
}

#[test]
fn mcp_effect_tightens_agent_approval_boundary() {
    assert_eq!(policy_decision(Effect::Read, false), Decision::Allow);
    assert_eq!(
        policy_decision(Effect::External, false),
        Decision::RequireApproval
    );
    assert_eq!(
        policy_decision(Effect::Unknown, false),
        Decision::RequireApproval
    );
    assert_eq!(policy_decision(Effect::Unknown, true), Decision::Allow);
}

#[test]
fn server_environment_scrubs_secret_like_variables() {
    let env = BTreeMap::from([
        ("PATH".into(), "/bin".into()),
        ("API_TOKEN".into(), "secret".into()),
        ("NORMAL".into(), "ok".into()),
        ("AWS_SECRET_ACCESS_KEY".into(), "secret".into()),
    ]);
    let scrubbed = scrub_env(&env);
    assert_eq!(scrubbed.get("PATH").map(String::as_str), Some("/bin"));
    assert_eq!(scrubbed.get("NORMAL").map(String::as_str), Some("ok"));
    assert!(!scrubbed.contains_key("API_TOKEN"));
    assert!(!scrubbed.contains_key("AWS_SECRET_ACCESS_KEY"));
}

#[tokio::test]
async fn disconnected_transport_fails_closed() {
    let client = McpClient::disconnected();
    let error = client.list_tools().await.unwrap_err();
    assert!(matches!(
        error,
        McpError::Disconnected | McpError::Transport(_)
    ));
}
