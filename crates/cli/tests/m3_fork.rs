//! CLI entry tests for `--fork <session-id>[@<seq>]` (M3 task 4).
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

const KEY: &str = "isolated-test-credential-51092";

fn write_profile(home: &Path, addr: std::net::SocketAddr) {
    let config = json!({
        "provider": {"base_url":format!("http://{addr}/v1"),
                     "model":"offline","key_env":"TEST_KEY","headers":{"x-fixture":"headless"}},
        "limits":{"steps":10}
    });
    fs::write(home.join("profile.json"), config.to_string()).unwrap();
    fs::create_dir_all(home.join("project/.git")).unwrap();
}

fn command(home: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_loom-code"));
    cmd.env_clear()
        .env("HOME", home)
        .env("TEST_KEY", KEY)
        .env("NO_PROXY", "*")
        .current_dir(home.join("project"))
        .arg("--profile")
        .arg(home.join("profile.json"))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

/// Run without a provider: for argument errors that must fail before any request.
fn run_raw(home: &Path, args: &[&str]) -> Output {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    write_profile(home, server.local_addr().unwrap());
    command(home, args).output().unwrap()
}

fn read_request(socket: &TcpStream) -> Value {
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(socket);
    let mut lines = reader.by_ref().lines().map(Result::unwrap);
    assert_eq!(lines.next().unwrap(), "POST /v1/chat/completions HTTP/1.1");
    let mut length = None;
    for line in lines.take_while(|line| !line.is_empty()) {
        let (name, value) = line.split_once(':').unwrap();
        if name.eq_ignore_ascii_case("content-length") {
            length = Some(value.trim().parse::<usize>().unwrap());
        }
    }
    let mut body = vec![0; length.unwrap()];
    reader.read_exact(&mut body).unwrap();
    serde_json::from_slice(&body).unwrap()
}

fn respond(mut socket: TcpStream, delta: &Value) {
    let chunk = json!({"choices":[{"index":0,"delta":delta,"finish_reason":"stop"}]});
    let body = format!("data: {chunk}\n\ndata: [DONE]\n\n");
    write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
}

/// Run against a loopback provider returning one plain content reply per step.
fn run(home: &Path, args: &[&str], replies: &[&str], code: i32) -> (Value, Vec<Value>) {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    write_profile(home, server.local_addr().unwrap());
    let mut child = command(home, args).spawn().unwrap();
    let mut requests = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(15);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("CLI timed out after {} requests", requests.len());
        }
        match server.accept() {
            Ok((socket, _)) => {
                socket.set_nonblocking(false).unwrap();
                requests.push(read_request(&socket));
                let content = replies.get(requests.len() - 1).copied().unwrap_or("done");
                respond(socket, &json!({"content": content}));
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(5)),
            Err(e) => panic!("accept: {e}"),
        }
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    (result, requests)
}

fn turns(request: &Value) -> Vec<(String, String)> {
    request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] != "system")
        .map(|m| {
            (
                m["role"].as_str().unwrap().to_owned(),
                m["content"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[test]
fn fork_rejects_invalid_session_id_as_headless_json_error() {
    let home = tempfile::tempdir().unwrap();
    let output = run_raw(home.path(), &["-p", "task", "--fork", "not-a-uuid"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["stop_reason"], "error");
    assert!(
        result["detail"].as_str().unwrap().contains("session"),
        "{result}"
    );
}

#[test]
fn fork_conflicts_with_continue() {
    let home = tempfile::tempdir().unwrap();
    let output = run_raw(
        home.path(),
        &[
            "-p",
            "task",
            "--fork",
            "0b9d6c4e-1f2a-4c3d-9e8f-7a6b5c4d3e2f",
            "--continue",
        ],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("cannot be used with"), "{stderr}");
}

#[test]
fn fork_creates_a_child_session_that_replays_parent_history() {
    let home = tempfile::tempdir().unwrap();
    let (first, _) = run(home.path(), &["-p", "first task"], &["first answer"], 0);
    let parent_id = first["session_id"].as_str().unwrap().to_owned();
    assert!(!parent_id.is_empty());
    let (child, requests) = run(
        home.path(),
        &["-p", "child task", "--fork", &parent_id],
        &["child answer"],
        0,
    );
    assert_eq!(child["stop_reason"], "completed");
    assert_eq!(child["answer"], "child answer");
    let child_id = child["session_id"].as_str().unwrap();
    assert_ne!(child_id, parent_id);
    assert_eq!(
        turns(&requests[0]),
        [
            ("user".into(), "first task".into()),
            ("assistant".into(), "first answer".into()),
            ("user".into(), "child task".into()),
        ]
    );
}
