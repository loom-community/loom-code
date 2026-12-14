use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
};

#[derive(Debug, PartialEq, Eq)]
pub struct StudioResponse {
    pub status: u16,
    pub content_type: &'static str,
    pub body: String,
}

pub struct StudioState {
    pub data_root: PathBuf,
    pub token: String,
}

pub fn handle_request(
    state: &StudioState,
    method: &str,
    target: &str,
    token: Option<&str>,
) -> StudioResponse {
    if token != Some(state.token.as_str()) {
        return response(401, "text/plain", "unauthorized");
    }
    if method != "GET" {
        return response(405, "text/plain", "read-only");
    }
    let path = target.split('?').next().unwrap_or(target);
    if path.contains("..") || path.contains('%') || !path.starts_with('/') {
        return response(400, "text/plain", "invalid path");
    }
    match path {
        "/" => response(200, "text/html", INDEX),
        "/api/sessions" => response(200, "application/json", sessions_json(&state.data_root)),
        p if p.starts_with("/api/sessions/") => {
            let id = &p[14..];
            if id.is_empty() || id.contains('/') || id.contains('.') {
                return response(400, "text/plain", "invalid session id");
            }
            let value = session_json(&state.data_root, id);
            if value.is_null() {
                response(404, "text/plain", "not found")
            } else {
                response(200, "application/json", value.to_string())
            }
        }
        _ => response(404, "text/plain", "not found"),
    }
}

fn response(status: u16, content_type: &'static str, body: impl Into<String>) -> StudioResponse {
    StudioResponse {
        status,
        content_type,
        body: body.into(),
    }
}
fn sessions_json(root: &Path) -> String {
    let sessions = fs::read_dir(root)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let entry = entry.ok()?;
            if !entry.file_type().ok()?.is_dir() {
                return None;
            }
            Some(json!({"id": entry.file_name().to_string_lossy()}))
        })
        .collect::<Vec<_>>();
    json!({"sessions": sessions}).to_string()
}
fn session_json(root: &Path, id: &str) -> Value {
    let dir = root.join(id);
    if !dir.is_dir() {
        return Value::Null;
    }
    let meta = fs::read(dir.join("meta.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .unwrap_or_else(|| json!({}));
    let journal = fs::read_to_string(dir.join("journal.jsonl"))
        .ok()
        .map(|raw| {
            raw.lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let approvals = journal
        .iter()
        .filter(|e| {
            matches!(
                e["kind"].as_str(),
                Some("approval_pending" | "approval_resolved")
            )
        })
        .cloned()
        .collect::<Vec<_>>();
    let budget = journal
        .iter()
        .filter(|e| e["kind"].as_str().is_some_and(|k| k.starts_with("budget_")))
        .cloned()
        .collect::<Vec<_>>();
    json!({"id": id, "meta": meta, "parent_id": meta.get("parent_id").cloned().unwrap_or(Value::Null), "journal": journal, "approvals": approvals, "budget": budget})
}
pub fn serve(listener: TcpListener, state: StudioState) -> std::io::Result<()> {
    for mut stream in listener.incoming().flatten() {
        let _ = serve_stream(&mut stream, &state);
    }
    Ok(())
}
fn serve_stream(stream: &mut TcpStream, state: &StudioState) -> std::io::Result<()> {
    let mut bytes = [0_u8; 16 * 1024];
    let size = stream.read(&mut bytes)?;
    let request = String::from_utf8_lossy(&bytes[..size]);
    let mut lines = request.lines();
    let mut parts = lines.next().unwrap_or_default().split_whitespace();
    let method = parts.next().unwrap_or_default();
    let target = parts.next().unwrap_or_default();
    let token = lines.find_map(|line| {
        line.strip_prefix("Authorization: Bearer ")
            .or_else(|| line.strip_prefix("authorization: Bearer "))
    });
    let result = handle_request(state, method, target, token);
    write!(
        stream,
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        result.status,
        result.content_type,
        result.body.len(),
        result.body
    )
}
const INDEX: &str = "<!doctype html><title>Loom Studio</title><h1>Loom Studio</h1><p>Read-only local session view.</p>";

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn state() -> (tempfile::TempDir, StudioState) {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join("sessions")).unwrap();
        (
            temp,
            StudioState {
                data_root: Path::new("sessions").to_path_buf(),
                token: "secret-token".into(),
            },
        )
    }

    #[test]
    fn rejects_missing_or_invalid_token() {
        let (_temp, state) = state();
        assert_eq!(
            handle_request(&state, "GET", "/api/sessions", None).status,
            401
        );
        assert_eq!(
            handle_request(&state, "GET", "/api/sessions", Some("wrong")).status,
            401
        );
    }

    #[test]
    fn serves_read_only_session_endpoint_with_token() {
        let (_temp, state) = state();
        let response = handle_request(&state, "GET", "/api/sessions", Some("secret-token"));
        assert_eq!(response.status, 200);
        assert_eq!(response.content_type, "application/json");
        assert!(response.body.contains("sessions"));
    }

    #[test]
    fn rejects_mutating_methods_and_path_traversal() {
        let (_temp, state) = state();
        assert_eq!(
            handle_request(&state, "POST", "/api/sessions", Some("secret-token")).status,
            405
        );
        assert_eq!(
            handle_request(&state, "GET", "/api/../secret", Some("secret-token")).status,
            400
        );
        assert_eq!(
            handle_request(&state, "GET", "/api/%2e%2e/secret", Some("secret-token")).status,
            400
        );
    }

    #[test]
    fn exposes_journal_timeline_approvals_budget_and_parent_tree_read_only() {
        let (temp, mut state) = state();
        let session = temp.path().join("sessions").join("abc");
        fs::create_dir_all(&session).unwrap();
        fs::write(
            session.join("meta.json"),
            r#"{"id":"abc","parent_id":"root"}"#,
        )
        .unwrap();
        fs::write(
            session.join("journal.jsonl"),
            r#"{"kind":"approval_pending","seq":1,"data":{"resource":"tokens"}}
{"kind":"budget_reserved","seq":2,"data":{"amount":3}}
{"kind":"fork","seq":3,"data":{"parent_id":"root"}}
"#,
        )
        .unwrap();
        state.data_root = temp.path().join("sessions");
        let response = handle_request(&state, "GET", "/api/sessions/abc", Some("secret-token"));
        assert_eq!(response.status, 200);
        for key in ["journal", "approvals", "budget", "parent_id"] {
            assert!(response.body.contains(key), "missing {key}");
        }
    }
}
