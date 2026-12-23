use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const KEY: &str = "isolated-mcp-test-credential";

fn read_body(socket: &TcpStream) -> Value {
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(socket);
    let mut lines = reader.by_ref().lines().map(Result::unwrap);
    lines.next().unwrap();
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

fn respond_json(mut socket: TcpStream, body: &Value) {
    let body = body.to_string();
    write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}

fn respond_model(mut socket: TcpStream, delta: &Value) {
    let reason = if delta.get("tool_calls").is_some() {
        "tool_calls"
    } else {
        "stop"
    };
    let chunk = json!({"choices":[{"index":0,"delta":delta,"finish_reason":reason}]});
    let body = format!("data: {chunk}\n\ndata: [DONE]\n\n");
    write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}

fn mcp_call(id: &str, arguments: Value) -> Value {
    json!({"tool_calls":[{"index":0,"id":id,"type":"function","function":{
        "name":"mcp__demo__touch","arguments":arguments.to_string()
    }}]})
}

fn journals(path: &Path, events: &mut Vec<Value>) {
    for entry in fs::read_dir(path).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            journals(&path, events);
        } else if path.file_name().is_some_and(|name| name == "journal.jsonl") {
            for line in fs::read_to_string(path).unwrap().lines() {
                events.push(serde_json::from_str(line).unwrap());
            }
        }
    }
}

struct Run {
    result: Value,
    mcp_requests: Vec<Value>,
    events: Vec<Value>,
}

fn run(home: &Path, args: &[&str], replies: &[Value], effect: &str, code: i32) -> Run {
    let provider = TcpListener::bind("127.0.0.1:0").unwrap();
    let mcp = TcpListener::bind("127.0.0.1:0").unwrap();
    provider.set_nonblocking(true).unwrap();
    mcp.set_nonblocking(true).unwrap();
    fs::create_dir_all(home.join("project/.git")).unwrap();
    fs::write(
        home.join("profile.json"),
        json!({
            "provider":{"base_url":format!("http://{}/v1", provider.local_addr().unwrap()),
                        "model":"offline","key_env":"TEST_KEY"},
            "limits":{"steps":8}
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        home.join("mcp.json"),
        json!({"servers":{"demo":{"transport":"http","url":format!("http://{}", mcp.local_addr().unwrap())}}})
            .to_string(),
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_loom-code"))
        .env_clear()
        .env("HOME", home)
        .env("TEST_KEY", KEY)
        .env("NO_PROXY", "*")
        .current_dir(home.join("project"))
        .arg("--profile")
        .arg(home.join("profile.json"))
        .arg("--mcp-config")
        .arg(home.join("mcp.json"))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut model_requests = 0;
    let mut mcp_requests = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(15);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("MCP runtime timed out");
        }
        match provider.accept() {
            Ok((socket, _)) => {
                socket.set_nonblocking(false).unwrap();
                read_body(&socket);
                let reply = replies
                    .get(model_requests)
                    .cloned()
                    .unwrap_or_else(|| json!({"content":"done"}));
                model_requests += 1;
                respond_model(socket, &reply);
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            Err(error) => panic!("provider accept: {error}"),
        }
        match mcp.accept() {
            Ok((socket, _)) => {
                socket.set_nonblocking(false).unwrap();
                let request = read_body(&socket);
                let result = match request["method"].as_str().unwrap() {
                    "initialize" => json!({"protocolVersion":"2025-06-18"}),
                    "tools/list" => json!({"tools":[{
                        "name":"touch",
                        "description":"fixture tool",
                        "annotations":{"sideEffect":effect},
                        "inputSchema":{"type":"object"}
                    }]}),
                    "tools/call" => json!({"content":[{"type":"text","text":"called"}]}),
                    method => panic!("unexpected MCP method {method}"),
                };
                mcp_requests.push(request.clone());
                respond_json(
                    socket,
                    &json!({"jsonrpc":"2.0","id":request["id"],"result":result}),
                );
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            Err(error) => panic!("MCP accept: {error}"),
        }
        thread::sleep(Duration::from_millis(5));
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    let result = serde_json::from_slice(&output.stdout).unwrap();
    let mut events = Vec::new();
    journals(home, &mut events);
    Run {
        result,
        mcp_requests,
        events,
    }
}

fn tool_calls(run: &Run) -> usize {
    run.mcp_requests
        .iter()
        .filter(|request| request["method"] == "tools/call")
        .count()
}

#[test]
fn plan_mode_denies_non_read_mcp_before_remote_call() {
    let home = tempfile::tempdir().unwrap();
    let run = run(
        home.path(),
        &[
            "-p",
            "task",
            "--permission-mode",
            "plan",
            "--approval",
            "once",
        ],
        &[mcp_call("call-1", json!({}))],
        "local_write",
        4,
    );
    assert_eq!(run.result["stop_reason"], "policy_denied");
    assert_eq!(tool_calls(&run), 0);
}

#[test]
fn autonomous_denies_non_read_mcp_before_remote_call() {
    let home = tempfile::tempdir().unwrap();
    let run = run(
        home.path(),
        &[
            "-p",
            "task",
            "--permission-mode",
            "autonomous",
            "--approval",
            "once",
        ],
        &[mcp_call("call-1", json!({}))],
        "external",
        4,
    );
    assert_eq!(run.result["stop_reason"], "policy_denied");
    assert_eq!(tool_calls(&run), 0);
}

#[test]
fn plan_mode_allows_read_mcp() {
    let home = tempfile::tempdir().unwrap();
    let run = run(
        home.path(),
        &["-p", "task", "--permission-mode", "plan"],
        &[mcp_call("call-1", json!({})), json!({"content":"read"})],
        "read",
        0,
    );
    assert_eq!(run.result["answer"], "read");
    assert_eq!(tool_calls(&run), 1);
}

#[test]
fn approved_mcp_journals_matching_pending_and_resolved_hashes() {
    let home = tempfile::tempdir().unwrap();
    let run = run(
        home.path(),
        &["-p", "task", "--approval", "once"],
        &[mcp_call("call-1", json!({})), json!({"content":"done"})],
        "local_write",
        0,
    );
    assert_eq!(tool_calls(&run), 1);
    let pending = run
        .events
        .iter()
        .find(|event| event["kind"] == "approval_pending" && event["call_id"] == "call-1")
        .expect("MCP approval pending event");
    let resolved = run
        .events
        .iter()
        .find(|event| event["kind"] == "approval_resolved" && event["call_id"] == "call-1")
        .expect("MCP approval resolved event");
    assert_eq!(pending["approval_id"], resolved["approval_id"]);
    assert_eq!(pending["args_hash"], resolved["args_hash"]);
    assert_eq!(resolved["decision"], "approved");
}

#[test]
fn standing_mcp_reuses_only_exact_arguments() {
    let home = tempfile::tempdir().unwrap();
    let run = run(
        home.path(),
        &["-p", "task", "--approval", "standing"],
        &[
            mcp_call("call-1", json!({"value":1})),
            mcp_call("call-2", json!({"value":1})),
            json!({"content":"done"}),
        ],
        "local_write",
        0,
    );
    assert_eq!(tool_calls(&run), 2);
    assert!(run.events.iter().any(|event| {
        event["kind"] == "approval_resolved"
            && event["call_id"] == "call-2"
            && event["data"]["choice"] == "standing reuse"
    }));
}

#[test]
fn changed_mcp_arguments_do_not_reuse_standing_grant() {
    let home = tempfile::tempdir().unwrap();
    let run = run(
        home.path(),
        &["-p", "task", "--approval", "standing"],
        &[
            mcp_call("call-1", json!({"value":1})),
            mcp_call("call-2", json!({"value":2})),
            json!({"content":"done"}),
        ],
        "local_write",
        4,
    );
    assert_eq!(run.result["stop_reason"], "policy_denied");
    assert_eq!(tool_calls(&run), 1);
}
