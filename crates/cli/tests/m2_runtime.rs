use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

fn run(choice: &str, mode: &str, calls: Vec<Value>) -> (Value, Vec<Value>, String) {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let project = home.join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("file.txt"), "old\n").unwrap();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let profile = home.join("profile.json");
    fs::write(&profile,json!({"provider":{"base_url":format!("http://{}/v1",server.local_addr().unwrap()),"model":"offline","key_env":"M2_TEST_KEY","headers":{"User-Agent":"loom-m2-test"}},"limits":{"steps":15}}).to_string()).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_loom-code"))
        .env_clear()
        .env("HOME", home)
        .env("M2_TEST_KEY", "fake-only")
        .env("NO_PROXY", "*")
        .current_dir(&project)
        .arg("--profile")
        .arg(&profile)
        .arg("--permission-mode")
        .arg(mode)
        .arg("--approval")
        .arg(choice)
        .arg("-p")
        .arg("perform requested action")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut requests = 0;
    let deadline = Instant::now() + Duration::from_secs(20);
    while child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "agent timed out");
        match server.accept() {
            Ok((mut socket, _)) => {
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut bytes = Vec::new();
                let mut chunk = [0; 4096];
                loop {
                    let n = socket.read(&mut chunk).unwrap();
                    bytes.extend_from_slice(&chunk[..n]);
                    if let Some(pos) = bytes.windows(4).position(|x| x == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&bytes[..pos]);
                        assert!(
                            head.to_ascii_lowercase()
                                .contains("user-agent: loom-m2-test")
                        );
                        let length = head
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .and_then(|s| s.trim().parse::<usize>().ok())
                            })
                            .unwrap();
                        if bytes.len() >= pos + 4 + length {
                            break;
                        }
                    }
                }
                let delta = if requests < calls.len() {
                    json!({"tool_calls":[{"index":0,"id":format!("call-{requests}"),"type":"function","function":{"name":calls[requests]["name"],"arguments":calls[requests]["args"].to_string()}}]})
                } else {
                    json!({"content":"finished"})
                };
                let reason = if requests < calls.len() {
                    "tool_calls"
                } else {
                    "stop"
                };
                let body = format!(
                    "data: {}\n\ndata: [DONE]\n\n",
                    json!({"choices":[{"index":0,"delta":delta,"finish_reason":reason}]})
                );
                write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
                requests += 1;
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(5))
            }
            Err(e) => panic!("server failed: {e}"),
        }
    }
    let output = child.wait_with_output().unwrap();
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    let content = fs::read_to_string(project.join("file.txt")).unwrap();
    let mut events = vec![];
    fn visit(path: &std::path::Path, events: &mut Vec<Value>) {
        for entry in fs::read_dir(path).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if path.is_dir() {
                visit(&path, events)
            } else if path.file_name().unwrap() == "journal.jsonl" {
                for line in fs::read_to_string(path).unwrap().lines() {
                    events.push(serde_json::from_str(line).unwrap())
                }
            }
        }
    }
    visit(home, &mut events);
    (result, events, content)
}
fn call(name: &str, args: Value) -> Value {
    json!({"name":name,"args":args})
}

#[test]
fn default_denies_unapproved_write_and_records_decision() {
    let (result, events, content) = run(
        "deny",
        "default",
        vec![call(
            "edit_file",
            json!({"path":"file.txt","old":"old","new":"new"}),
        )],
    );
    assert_eq!(result["stop_reason"], "policy_denied");
    assert_eq!(content, "old\n");
    assert_eq!(
        events
            .iter()
            .filter(|e| e["kind"] == "approval_pending")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| e["kind"] == "approval_resolved" && e["decision"] == "rejected")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| e["kind"] == "tool_intent" && e["decision"] == "approved")
            .count(),
        0
    );
}
#[test]
fn plan_denies_even_approved_write() {
    let (result, events, content) = run(
        "once",
        "plan",
        vec![call(
            "write_file",
            json!({"path":"file.txt","content":"bad","overwrite":true}),
        )],
    );
    assert_eq!(result["stop_reason"], "policy_denied");
    assert_eq!(content, "old\n");
    assert!(
        events
            .iter()
            .any(|e| e["kind"] == "tool_intent" && e["decision"] == "deny")
    );
}
#[test]
fn exact_approval_permits_edit_and_journals_matching_hashes() {
    let (result, events, content) = run(
        "once",
        "default",
        vec![call(
            "edit_file",
            json!({"path":"file.txt","old":"old","new":"new"}),
        )],
    );
    assert_eq!(result["stop_reason"], "completed");
    assert_eq!(content, "new\n");
    let pending = events
        .iter()
        .find(|e| e["kind"] == "approval_pending")
        .unwrap();
    let approved = events
        .iter()
        .find(|e| e["kind"] == "approval_resolved")
        .unwrap();
    let intent = events.iter().find(|e| e["kind"] == "tool_intent").unwrap();
    assert_eq!(pending["args_hash"], approved["args_hash"]);
    assert_eq!(pending["args_hash"], intent["args_hash"]);
    assert_eq!(intent["decision"], "approved");
}
