use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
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
    let (path, query) = target.split_once('?').map_or((target, ""), |(p, q)| (p, q));
    // Browsers cannot attach an Authorization header to a navigation, so the
    // same token may also arrive as a `token` query parameter.
    let query_token = query
        .split('&')
        .find_map(|pair| pair.strip_prefix("token="))
        .map(percent_decode);
    let authorized =
        token == Some(state.token.as_str()) || query_token.as_deref() == Some(state.token.as_str());
    if !authorized {
        return response(401, "text/plain", "unauthorized");
    }
    if method != "GET" {
        return response(405, "text/plain", "read-only");
    }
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

/// Decode a query-string value (`%XX` escapes and `+` for space).
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                match std::str::from_utf8(&bytes[i + 1..i + 3])
                    .ok()
                    .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                {
                    Some(byte) => {
                        out.push(byte);
                        i += 3;
                    }
                    None => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Percent-encode a token so it can be embedded in the printed browser URL.
pub fn token_query_value(token: &str) -> String {
    let mut out = String::new();
    for byte in token.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn read_meta(dir: &Path) -> Value {
    fs::read(dir.join("meta.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .unwrap_or_else(|| json!({}))
}

/// The parent link is `parent_session` in fork metadata; older fixtures used
/// `parent_id`. Expose whichever is present.
fn parent_of(meta: &Value) -> Value {
    meta.get("parent_session")
        .or_else(|| meta.get("parent_id"))
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or(Value::Null)
}

fn sessions_json(root: &Path) -> String {
    let mut sessions = fs::read_dir(root)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let entry = entry.ok()?;
            if !entry.file_type().ok()?.is_dir() {
                return None;
            }
            let meta = read_meta(&entry.path());
            let id = entry.file_name().to_string_lossy().into_owned();
            Some(json!({
                "id": id,
                "created_at": meta.get("created_at").cloned().unwrap_or(Value::Null),
                "parent_id": parent_of(&meta),
            }))
        })
        .collect::<Vec<_>>();
    sessions.sort_by(|a, b| {
        b["created_at"]
            .as_str()
            .unwrap_or_default()
            .cmp(a["created_at"].as_str().unwrap_or_default())
            .then_with(|| {
                a["id"]
                    .as_str()
                    .unwrap_or_default()
                    .cmp(b["id"].as_str().unwrap_or_default())
            })
    });
    let tree = session_tree(&sessions);
    json!({"sessions": sessions, "tree": tree}).to_string()
}

fn session_tree(sessions: &[Value]) -> Vec<Value> {
    fn build_node(id: &str, sessions: &[Value], ancestors: &mut Vec<String>) -> Option<Value> {
        if ancestors.iter().any(|ancestor| ancestor == id) {
            return None;
        }
        let source = sessions.iter().find(|session| session["id"] == id)?.clone();
        ancestors.push(id.to_owned());
        let children = sessions
            .iter()
            .filter(|session| session["parent_id"].as_str() == Some(id))
            .filter_map(|session| build_node(session["id"].as_str()?, sessions, ancestors))
            .collect::<Vec<_>>();
        ancestors.pop();

        let mut node = source;
        node["children"] = Value::Array(children);
        Some(node)
    }

    sessions
        .iter()
        .filter(|session| {
            session["parent_id"]
                .as_str()
                .is_none_or(|parent| !sessions.iter().any(|candidate| candidate["id"] == parent))
        })
        .filter_map(|session| build_node(session["id"].as_str()?, sessions, &mut Vec::new()))
        .collect()
}
fn session_json(root: &Path, id: &str) -> Value {
    let dir = root.join(id);
    if !dir.is_dir() {
        return Value::Null;
    }
    let meta = read_meta(&dir);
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
    let parent_id = parent_of(&meta);
    let children = fs::read_dir(root)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let e = e.ok()?;
            if !e.file_type().ok()?.is_dir() {
                return None;
            }
            let m = read_meta(&e.path());
            (parent_of(&m).as_str() == Some(id))
                .then(|| e.file_name().to_string_lossy().into_owned())
        })
        .collect::<Vec<_>>();
    json!({"id": id, "meta": meta, "parent_id": parent_id, "children": children, "journal": journal, "approvals": approvals, "budget": budget})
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
        line.split_once(':')
            .filter(|(name, _)| name.eq_ignore_ascii_case("authorization"))
            .and_then(|(_, value)| value.trim().strip_prefix("Bearer "))
            .map(str::trim)
    });
    let result = handle_request(state, method, target, token);
    let headers = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        result.status,
        result.content_type,
        result.body.len(),
    );
    stream
        .write_all(headers.as_bytes())
        .and_then(|_| stream.write_all(result.body.as_bytes()))
        .and_then(|_| stream.flush())
        .and_then(|_| stream.shutdown(Shutdown::Write))
}
const INDEX: &str = include_str!("studio_index.html");

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn state() -> (tempfile::TempDir, StudioState) {
        let temp = tempfile::tempdir().unwrap();
        let data_root = temp.path().join("sessions");
        fs::create_dir_all(&data_root).unwrap();
        (
            temp,
            StudioState {
                data_root,
                token: String::from("secret-token"),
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

    #[test]
    fn home_page_accepts_query_token_and_serves_the_real_app() {
        let (_temp, mut state) = state();
        state.token = "open-sesame".into();
        let page = handle_request(&state, "GET", "/?token=open-sesame", None);
        assert_eq!(page.status, 200);
        assert_eq!(page.content_type, "text/html");
        assert!(page.body.contains("Loom Studio"));
        assert!(page.body.contains("/api/sessions"));
        assert!(page.body.contains("timeline"));
        assert_eq!(
            handle_request(&state, "GET", "/?token=wrong", None).status,
            401
        );
        assert_eq!(handle_request(&state, "GET", "/", None).status, 401);
    }

    #[test]
    fn query_token_is_percent_decoded_for_every_route() {
        let (_temp, mut state) = state();
        state.token = "a b+c/d".into();
        for target in ["/?token=a%20b%2Bc%2Fd", "/api/sessions?token=a+b%2Bc%2Fd"] {
            assert_eq!(
                handle_request(&state, "GET", target, None).status,
                200,
                "{target}"
            );
        }
        assert_eq!(
            handle_request(&state, "GET", "/api/sessions?token=a%20b", None).status,
            401
        );
    }

    #[test]
    fn token_query_value_round_trips_through_percent_decode() {
        let token = "a b+c/d%e";
        assert_eq!(percent_decode(&token_query_value(token)), token);
    }

    #[test]
    fn session_list_reads_real_meta_newest_first_and_skips_pointer_files() {
        let (temp, mut state) = state();
        let root = temp.path().join("sessions");
        for (id, created) in [
            ("older", "2026-01-01T00:00:00Z"),
            ("newer", "2026-02-01T00:00:00Z"),
        ] {
            let dir = root.join(id);
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("meta.json"),
                format!(r#"{{"id":"{id}","created_at":"{created}"}}"#),
            )
            .unwrap();
        }
        fs::write(root.join("latest"), "newer").unwrap();
        state.data_root = root;
        let token = state.token.clone();
        let response = handle_request(&state, "GET", "/api/sessions", Some(&token));
        assert_eq!(response.status, 200);
        let body: Value = serde_json::from_str(&response.body).unwrap();
        let sessions = body["sessions"].as_array().unwrap();
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0]["id"], "newer");
        assert_eq!(sessions[0]["created_at"], "2026-02-01T00:00:00Z");
        assert_eq!(sessions[1]["id"], "older");
        assert!(!response.body.contains("latest"));
    }

    #[test]
    fn fork_metadata_parent_session_is_exposed_as_parent() {
        let (temp, mut state) = state();
        let session = temp.path().join("sessions").join("child");
        fs::create_dir_all(&session).unwrap();
        fs::write(
            session.join("meta.json"),
            r#"{"id":"child","parent_session":"parent-uuid","fork_seq":2}"#,
        )
        .unwrap();
        state.data_root = temp.path().join("sessions");
        let token = state.token.clone();
        let detail = handle_request(&state, "GET", "/api/sessions/child", Some(&token));
        let body: Value = serde_json::from_str(&detail.body).unwrap();
        assert_eq!(body["parent_id"], "parent-uuid");
        let list = handle_request(&state, "GET", "/api/sessions", Some(&token));
        let body: Value = serde_json::from_str(&list.body).unwrap();
        assert_eq!(body["sessions"][0]["parent_id"], "parent-uuid");
    }

    #[test]
    fn session_tree_contains_only_roots_with_nested_children() {
        let (temp, mut state) = state();
        let root = temp.path().join("sessions");
        for (id, meta) in [
            ("root", r#"{"created_at":"2026-01-01T00:00:00Z"}"#),
            (
                "child",
                r#"{"created_at":"2026-01-02T00:00:00Z","parent_session":"root"}"#,
            ),
            (
                "grandchild",
                r#"{"created_at":"2026-01-03T00:00:00Z","parent_id":"child"}"#,
            ),
        ] {
            let dir = root.join(id);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("meta.json"), meta).unwrap();
        }
        state.data_root = root;

        let response = handle_request(&state, "GET", "/api/sessions", Some("secret-token"));
        let body: Value = serde_json::from_str(&response.body).unwrap();
        let tree = body["tree"].as_array().unwrap();
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0]["id"], "root");
        assert_eq!(tree[0]["children"][0]["id"], "child");
        assert_eq!(tree[0]["children"][0]["children"][0]["id"], "grandchild");
        assert!(
            tree[0]["children"][0]["children"][0]["children"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }
}
