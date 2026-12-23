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

const KEY: &str = "isolated-governance-test-credential";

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

fn respond(mut socket: TcpStream, delta: &Value) {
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

fn write_call(id: &str) -> Value {
    json!({"tool_calls":[{"index":0,"id":id,"type":"function","function":{
        "name":"write_file",
        "arguments":json!({"path":"outside.txt","content":"changed","overwrite":true}).to_string()
    }}]})
}

fn events(home: &Path) -> Vec<Value> {
    let mut out = Vec::new();
    fn visit(path: &Path, out: &mut Vec<Value>) {
        for entry in fs::read_dir(path).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                visit(&path, out);
            } else if path.file_name().is_some_and(|name| name == "journal.jsonl") {
                for line in fs::read_to_string(path).unwrap().lines() {
                    out.push(serde_json::from_str(line).unwrap());
                }
            }
        }
    }
    visit(home, &mut out);
    out
}

fn run(
    home: &Path,
    steps: u32,
    args: &[&str],
    replies: &[Value],
    answers: &str,
    code: i32,
) -> (Value, Vec<Value>) {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    fs::create_dir_all(home.join("project/.git")).unwrap();
    fs::write(
        home.join("profile.json"),
        json!({
            "provider":{"base_url":format!("http://{}/v1", server.local_addr().unwrap()),
                        "model":"offline","key_env":"TEST_KEY"},
            "limits":{"steps":steps}
        })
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
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(answers.as_bytes())
        .unwrap();
    let mut requests = 0;
    let deadline = Instant::now() + Duration::from_secs(15);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("governance runtime timed out after {requests} requests");
        }
        match server.accept() {
            Ok((socket, _)) => {
                socket.set_nonblocking(false).unwrap();
                read_body(&socket);
                let reply = replies
                    .get(requests)
                    .cloned()
                    .unwrap_or_else(|| json!({"content":"done"}));
                requests += 1;
                respond(socket, &reply);
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            Err(error) => panic!("accept: {error}"),
        }
        thread::sleep(Duration::from_millis(5));
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    let result = serde_json::from_slice(&output.stdout).unwrap();
    (result, events(home))
}

#[test]
fn checkpoint_records_live_modified_files_and_resolved_approvals() {
    let home = tempfile::tempdir().unwrap();
    let (result, events) = run(
        home.path(),
        2,
        &["-p", "write", "--approval", "once"],
        &[write_call("call-1")],
        "",
        3,
    );
    assert_eq!(result["stop_reason"], "budget_exceeded");
    assert_eq!(
        fs::read_to_string(home.path().join("project/outside.txt")).unwrap(),
        "changed"
    );
    let checkpoint = events
        .iter()
        .rev()
        .find(|event| {
            event["kind"] == "checkpoint_saved" && event["data"]["modified_files"].is_array()
        })
        .expect("materialized checkpoint");
    assert_eq!(checkpoint["data"]["modified_files"], json!(["outside.txt"]));
    assert_eq!(checkpoint["data"]["pending_approvals"], json!([]));
}

#[test]
fn plan_deviation_requires_fresh_approval_despite_standing_grant() {
    let home = tempfile::tempdir().unwrap();
    let plan = json!({
        "plan_id":"plan-1",
        "steps":[{"description":"edit allowed file","files":["allowed.txt"],"risk":"low"}]
    })
    .to_string();
    let (result, events) = run(
        home.path(),
        8,
        &[
            "-p",
            "write",
            "--permission-mode",
            "plan",
            "--approval",
            "prompt",
        ],
        &[
            json!({"content":plan}),
            write_call("call-1"),
            write_call("call-2"),
            json!({"content":"done"}),
        ],
        "standing\nstanding\ndeny\n",
        4,
    );
    assert_eq!(result["stop_reason"], "policy_denied");
    assert_eq!(
        events
            .iter()
            .filter(|event| event["kind"] == "tool_outcome")
            .count(),
        1
    );
    assert!(events.iter().any(|event| {
        event["kind"] == "approval_resolved"
            && event["call_id"] == "call-2"
            && event["decision"] == "rejected"
    }));
    assert!(events.iter().any(|event| event["kind"] == "plan_deviation"));
}
