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

const KEY: &str = "isolated-test-credential-51092";

fn read_request(socket: &TcpStream) -> Value {
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(socket);
    let mut lines = reader.by_ref().lines().map(Result::unwrap);
    assert_eq!(lines.next().unwrap(), "POST /v1/chat/completions HTTP/1.1");
    let mut length = None;
    let mut authenticated = false;
    let mut custom_header = false;
    for line in lines.take_while(|line| !line.is_empty()) {
        let (name, value) = line.split_once(':').unwrap();
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = Some(value.trim().parse::<usize>().unwrap()),
            "authorization" => authenticated = value.trim() == format!("Bearer {KEY}"),
            "x-fixture" => custom_header = value.trim() == "headless",
            _ => {}
        }
    }
    assert!(authenticated && custom_header);
    let mut body = vec![0; length.unwrap()];
    reader.read_exact(&mut body).unwrap();
    let request: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(request["model"], "offline");
    assert_eq!(request["stream"], true);
    request
}

fn respond(mut socket: TcpStream, delta: Option<&Value>) {
    // Repeat the error for retries, including the secret to exercise redaction.
    let (status, body) = match delta {
        Some(delta) => {
            let reason = if delta.get("tool_calls").is_some() {
                "tool_calls"
            } else {
                "stop"
            };
            let chunk = json!({"choices":[{"index":0,"delta":delta,"finish_reason":reason}]});
            ("200 OK", format!("data: {chunk}\n\ndata: [DONE]\n\n"))
        }
        None => ("400 Bad Request", format!("invalid credential {KEY}")),
    };
    write!(socket, "HTTP/1.1 {status}\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
}

fn inspect_files(dir: &Path, events: &mut Vec<Value>) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            inspect_files(&path, events);
        } else if entry.file_type().unwrap().is_file() {
            let bytes = fs::read(&path).unwrap();
            assert!(
                !String::from_utf8_lossy(&bytes).contains(KEY),
                "key in {path:?}"
            );
            if entry.file_name() == "journal.jsonl" {
                for line in bytes.as_slice().lines() {
                    events.push(serde_json::from_str(&line.unwrap()).unwrap());
                }
            }
        }
    }
}

struct Run {
    result: Value,
    requests: Vec<Value>,
    events: Vec<Value>,
}

fn run(home: &Path, steps: u32, args: &[&str], deltas: &[Value], code: i32, reason: &str) -> Run {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let profile = home.join("profile.json");
    let config = json!({
        "provider": {"base_url":format!("http://{}/v1",server.local_addr().unwrap()),
                     "model":"offline","key_env":"TEST_KEY","headers":{"x-fixture":"headless"}},
        "limits":{"steps":steps}
    });
    fs::write(&profile, config.to_string()).unwrap();
    let project = home.join("project");
    fs::create_dir_all(project.join(".git")).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_loom-code"))
        .env_clear()
        .env("HOME", home)
        .env("TEST_KEY", KEY)
        .env("NO_PROXY", "*")
        .current_dir(project)
        .arg("--profile")
        .arg(profile)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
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
                respond(socket, deltas.get(requests.len() - 1));
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(5)),
            Err(e) => panic!("accept: {e}"),
        }
    }
    let output = child.wait_with_output().unwrap();
    assert!(!String::from_utf8_lossy(&output.stdout).contains(KEY));
    assert!(!String::from_utf8_lossy(&output.stderr).contains(KEY));
    let mut events = Vec::new();
    inspect_files(home, &mut events);
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["stop_reason"], reason, "{result}");
    Run {
        result,
        requests,
        events,
    }
}

fn read_call(index: u32, id: &str, path: &str) -> Value {
    json!({"index":index,"id":id,"type":"function","function":{
        "name":"read_file","arguments":json!({"path":path}).to_string()
    }})
}

#[test]
fn parallel_calls_return_both_results_and_audit_each_call() {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("a.txt"), "copper").unwrap();
    fs::write(project.join("b.txt"), "silver").unwrap();
    let calls = json!({"tool_calls":[read_call(0,"call-a","a.txt"),read_call(1,"call-b","b.txt")]});
    let run = run(
        home.path(),
        10,
        &["-p", "read both"],
        &[calls, json!({"content":"both read"})],
        0,
        "completed",
    );
    assert_eq!(run.result["answer"], "both read");
    assert_eq!(run.requests.len(), 2);
    let messages = run.requests[1]["messages"].as_array().unwrap();
    let results: Vec<_> = messages.iter().filter(|m| m["role"] == "tool").collect();
    assert_eq!(results.len(), 2);
    for (id, expected) in [("call-a", "copper"), ("call-b", "silver")] {
        let result = results.iter().find(|m| m["tool_call_id"] == id).unwrap();
        assert!(result["content"].as_str().unwrap().contains(expected));
        let kinds: Vec<_> = run
            .events
            .iter()
            .filter(|e| e["call_id"] == id)
            .filter_map(|e| e["kind"].as_str())
            .filter(|k| matches!(*k, "tool_intent" | "tool_outcome"))
            .collect();
        assert_eq!(kinds, ["tool_intent", "tool_outcome"]);
    }
}

#[test]
fn continue_restores_the_prior_exchange_in_the_same_session() {
    let home = tempfile::tempdir().unwrap();
    let first = run(
        home.path(),
        10,
        &["-p", "first task"],
        &[json!({"content":"first answer"})],
        0,
        "completed",
    );
    let next = run(
        home.path(),
        10,
        &["-p", "next task", "--continue"],
        &[json!({"content":"next answer"})],
        0,
        "completed",
    );
    let id = first.result["session_id"].as_str().unwrap();
    assert!(!id.is_empty());
    assert_eq!(next.result["session_id"], id);
    assert_eq!(next.result["answer"], "next answer");
    let turns: Vec<_> = next.requests[0]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] != "system")
        .map(|m| (m["role"].as_str().unwrap(), m["content"].as_str().unwrap()))
        .collect();
    assert_eq!(
        turns,
        [
            ("user", "first task"),
            ("assistant", "first answer"),
            ("user", "next task")
        ]
    );
}

#[test]
fn zero_steps_stops_before_contacting_provider() {
    let home = tempfile::tempdir().unwrap();
    let run = run(
        home.path(),
        0,
        &["-p", "no steps"],
        &[],
        3,
        "budget_exceeded",
    );
    assert!(run.requests.is_empty());
}

#[test]
fn sensitive_file_is_denied_without_sending_its_contents() {
    let home = tempfile::tempdir().unwrap();
    fs::create_dir(home.path().join("project")).unwrap();
    fs::write(home.path().join("project/.env"), "sensitive-fixture").unwrap();
    let delta = json!({"tool_calls":[read_call(0,"denied",".env")]});
    let run = run(
        home.path(),
        10,
        &["-p", "read env"],
        &[delta],
        4,
        "policy_denied",
    );
    assert_eq!(run.requests.len(), 1);
    assert!(!run.result.to_string().contains("sensitive-fixture"));
    assert!(!json!(run.events).to_string().contains("sensitive-fixture"));
}

#[test]
fn provider_error_does_not_leak_echoed_credentials() {
    let home = tempfile::tempdir().unwrap();
    let run = run(
        home.path(),
        10,
        &["-p", "provider failure"],
        &[],
        5,
        "provider_error",
    );
    assert!(!run.requests.is_empty());
}
