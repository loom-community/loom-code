use loom_code_core::{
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

#[test]
fn server_environment_scrubs_api_keys_and_mixed_case_secret_names() {
    let env = BTreeMap::from([
        ("OPENAI_API_KEY".into(), "must-not-pass".into()),
        ("github_api_key".into(), "must-not-pass".into()),
        ("Provider_Token".into(), "must-not-pass".into()),
        ("client_secret_value".into(), "must-not-pass".into()),
        ("DB_PASSWORD".into(), "must-not-pass".into()),
        ("tls_private_key".into(), "must-not-pass".into()),
        ("SAFE_VALUE".into(), "ok".into()),
        ("KEYBOARD_LAYOUT".into(), "us".into()),
        ("SERVICE_KEY".into(), "must-not-pass".into()),
    ]);
    let scrubbed = scrub_env(&env);
    for key in [
        "OPENAI_API_KEY",
        "github_api_key",
        "Provider_Token",
        "client_secret_value",
        "DB_PASSWORD",
        "tls_private_key",
        "SERVICE_KEY",
    ] {
        assert!(
            !scrubbed.contains_key(key),
            "sensitive variable leaked: {key}"
        );
    }
    assert_eq!(scrubbed.get("SAFE_VALUE"), Some(&"ok".to_owned()));
    assert_eq!(scrubbed.get("KEYBOARD_LAYOUT"), Some(&"us".to_owned()));
}

#[tokio::test]
async fn mcp_stdio_server_cannot_read_scrubbed_credentials() {
    let script = r#"
read _
printf '{"jsonrpc":"2.0","id":1,"result":{"api_key":"%s","token":"%s","secret":"%s","DB_PASSWORD":"%s","private_key":"%s","safe":"%s"}}\n' \
  "$OPENAI_API_KEY" "$provider_token" "$client_secret_value" "$DB_PASSWORD" "$tls_private_key" "$SAFE_VALUE"
"#;
    let args = vec!["-c".to_owned(), script.to_owned()];
    let env = BTreeMap::from([
        ("OPENAI_API_KEY".into(), "api-secret".into()),
        ("provider_token".into(), "token-secret".into()),
        ("client_secret_value".into(), "secret-secret".into()),
        ("DB_PASSWORD".into(), "db-password-secret".into()),
        ("tls_private_key".into(), "private-secret".into()),
        ("SAFE_VALUE".into(), "ok".into()),
    ]);

    let client = McpClient::stdio("sh", &args, &env).await.unwrap();
    let response = client.initialize().await.unwrap();
    let result = response.get("result").unwrap_or(&response);
    for key in ["api_key", "token", "secret", "DB_PASSWORD", "private_key"] {
        assert_eq!(result[key], "", "MCP server read scrubbed {key}");
    }
    assert_eq!(result["safe"], "ok");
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
