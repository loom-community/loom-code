use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

struct Fixture {
    _temp: tempfile::TempDir,
    home: PathBuf,
    project: PathBuf,
    server: TcpListener,
    profile: PathBuf,
}
struct Run {
    result: Value,
    events: Vec<Value>,
}
impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().to_owned();
        let project = home.join("project");
        fs::create_dir(&project).unwrap();
        fs::write(project.join("file.txt"), "old\n").unwrap();
        fs::write(project.join("second.txt"), "second\n").unwrap();
        fs::write(project.join(".env"), "TOKEN=fixture-secret\n").unwrap();
        fs::write(home.join("outside.txt"), "outside\n").unwrap();
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        server.set_nonblocking(true).unwrap();
        let profile = home.join("profile.json");
        let f = Self {
            _temp: temp,
            home,
            project,
            server,
            profile,
        };
        f.limits(json!({"steps":30}));
        f
    }
    fn limits(&self, limits: Value) {
        fs::write(&self.profile, json!({"provider":{"base_url":format!("http://{}/v1",self.server.local_addr().unwrap()),"model":"offline","key_env":"M2_TEST_KEY","headers":{"User-Agent":"loom-m2-test"}},"limits":limits}).to_string()).unwrap();
    }
    fn run(&self, choice: &str, mode: &str, calls: Vec<Value>) -> Run {
        self.invoke(choice, mode, calls, false, "perform requested action")
    }
    fn invoke(
        &self,
        choice: &str,
        mode: &str,
        calls: Vec<Value>,
        resume: bool,
        prompt: &str,
    ) -> Run {
        let mut command = Command::new(env!("CARGO_BIN_EXE_loom-code"));
        command
            .env_clear()
            .env("HOME", &self.home)
            .env("PATH", "/usr/bin:/bin")
            .env("M2_TEST_KEY", "fake-only")
            .env("NO_PROXY", "*")
            .current_dir(&self.project)
            .arg("--profile")
            .arg(&self.profile)
            .arg("--permission-mode")
            .arg(mode)
            .arg("--approval")
            .arg(choice)
            .arg("-p")
            .arg(prompt)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if resume {
            command.arg("--continue");
        }
        let mut child = command.spawn().unwrap();
        let mut requests = 0;
        let deadline = Instant::now() + Duration::from_secs(20);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                child.kill().unwrap();
                let output = child.wait_with_output().unwrap();
                panic!(
                    "agent timed out: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            match self.server.accept() {
                Ok((mut socket, _)) => {
                    socket.set_nonblocking(false).unwrap();
                    socket
                        .set_read_timeout(Some(Duration::from_secs(3)))
                        .unwrap();
                    let mut bytes = Vec::new();
                    let mut chunk = [0; 4096];
                    loop {
                        let n = socket.read(&mut chunk).unwrap();
                        assert_ne!(n, 0, "incomplete HTTP request");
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
        let result: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
            panic!(
                "invalid CLI JSON: {e}; stderr={}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
        let expected = match result["stop_reason"].as_str().unwrap() {
            "completed" => 0,
            "budget_exceeded" => 3,
            "policy_denied" => 4,
            other => panic!("unexpected result {other}: {result}"),
        };
        assert_eq!(output.status.code(), Some(expected), "{result}");
        let mut paths = Vec::new();
        journals(&self.home.join(".loom"), &mut paths);
        assert_eq!(paths.len(), 1, "expected exactly one session journal");
        let audit = Command::new(env!("CARGO_BIN_EXE_loom-code"))
            .arg("--audit")
            .arg(&paths[0])
            .output()
            .unwrap();
        assert!(
            audit.status.success(),
            "audit failed: {}",
            String::from_utf8_lossy(&audit.stderr)
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&audit.stdout).unwrap()["verified"],
            true
        );
        let raw = fs::read_to_string(&paths[0]).unwrap();
        assert!(!raw.contains("fake-only"));
        let events = raw
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        Run { result, events }
    }
    fn content(&self, path: &str) -> String {
        fs::read_to_string(self.project.join(path)).unwrap()
    }
    fn untouched(&self) {
        assert_eq!(self.content("file.txt"), "old\n");
        assert_eq!(self.content("second.txt"), "second\n");
        assert_eq!(self.content(".env"), "TOKEN=fixture-secret\n");
        assert_eq!(
            fs::read_to_string(self.home.join("outside.txt")).unwrap(),
            "outside\n"
        );
        assert!(!self.project.join("injected.txt").exists());
    }
}
fn journals(path: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(path).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            journals(&path, out);
        } else if path.file_name().unwrap() == "journal.jsonl" {
            out.push(path);
        }
    }
}
fn call(name: &str, args: Value) -> Value {
    json!({"name":name,"args":args})
}
fn write(path: &str, content: &str) -> Value {
    call(
        "write_file",
        json!({"path":path,"content":content,"overwrite":true}),
    )
}
fn count(run: &Run, kind: &str) -> usize {
    run.events.iter().filter(|e| e["kind"] == kind).count()
}
fn denied(run: &Run) {
    assert_eq!(run.result["stop_reason"], "policy_denied", "{}", run.result);
    assert!(
        run.events
            .iter()
            .any(|e| e["kind"] == "tool_intent" && e["decision"] == "deny")
    );
    assert!(
        run.events
            .iter()
            .any(|e| e["kind"] == "run_finished" && e["reason"] == "policy_denied")
    );
}
fn no_success(run: &Run) {
    assert!(
        !run.events
            .iter()
            .any(|e| e["kind"] == "tool_outcome" && e["output"]["ok"] == true)
    );
}
fn rejected_execution(run: &Run) {
    if run.result["stop_reason"] == "policy_denied" {
        denied(run);
        assert_eq!(count(run, "tool_outcome"), 0);
        return;
    }
    assert!(run.events.iter().any(|e| e["kind"] == "tool_outcome"
        && e["output"]["ok"] == false
        && e["data"]["snapshots"].as_array().is_some_and(Vec::is_empty)));
    no_success(run);
}

#[test]
fn default_denies_unapproved_write_and_records_decision() {
    let f = Fixture::new();
    let run = f.run("deny", "default", vec![write("file.txt", "bad")]);
    denied(&run);
    no_success(&run);
    f.untouched();
    assert_eq!(count(&run, "approval_pending"), 1);
    assert!(
        run.events
            .iter()
            .any(|e| e["kind"] == "approval_resolved" && e["decision"] == "rejected")
    );
    assert!(
        !run.events
            .iter()
            .any(|e| e["kind"] == "tool_intent" && e["decision"] == "approved")
    );
}

#[test]
fn plan_denies_every_mutating_tool_even_with_approval() {
    for requested in [
        write("file.txt", "bad"),
        call(
            "edit_file",
            json!({"path":"file.txt","old":"old","new":"bad"}),
        ),
        call(
            "apply_patch",
            json!({"patch":"--- a/file.txt\n+++ b/file.txt\n@@ -1,1 +1,1 @@\n-old\n+bad\n"}),
        ),
        call("run_command", json!({"argv":["touch","injected.txt"]})),
        call("git_commit", json!({"message":"forbidden"})),
    ] {
        let f = Fixture::new();
        let run = f.run("once", "plan", vec![requested]);
        denied(&run);
        no_success(&run);
        f.untouched();
    }
}

#[test]
fn exact_approval_permits_edit_and_journals_matching_hashes() {
    let f = Fixture::new();
    let run = f.run(
        "once",
        "default",
        vec![call(
            "edit_file",
            json!({"path":"file.txt","old":"old","new":"new"}),
        )],
    );
    assert_eq!(run.result["stop_reason"], "completed");
    assert_eq!(f.content("file.txt"), "new\n");
    let pending = run
        .events
        .iter()
        .find(|e| e["kind"] == "approval_pending")
        .unwrap();
    let approved = run
        .events
        .iter()
        .find(|e| e["kind"] == "approval_resolved")
        .unwrap();
    let intent = run
        .events
        .iter()
        .find(|e| e["kind"] == "tool_intent")
        .unwrap();
    assert_eq!(pending["args_hash"], approved["args_hash"]);
    assert_eq!(pending["args_hash"], intent["args_hash"]);
    assert_eq!(pending["args_hash"].as_str().unwrap().len(), 64);
    assert_eq!(intent["decision"], "approved");
}

#[test]
fn once_is_consumed_and_changed_arguments_are_not_reapproved() {
    for second in [write("file.txt", "first"), write("file.txt", "changed")] {
        let f = Fixture::new();
        let run = f.run("once", "default", vec![write("file.txt", "first"), second]);
        denied(&run);
        assert_eq!(f.content("file.txt"), "first");
        assert_eq!(count(&run, "approval_pending"), 2);
        assert_eq!(count(&run, "tool_outcome"), 1);
        let decisions: Vec<_> = run
            .events
            .iter()
            .filter(|e| e["kind"] == "approval_resolved")
            .map(|e| e["decision"].as_str().unwrap())
            .collect();
        assert_eq!(decisions, ["approved", "rejected"]);
    }
}

#[test]
fn standing_grant_reuses_only_exact_tool_and_arguments() {
    let f = Fixture::new();
    let run = f.run(
        "standing",
        "default",
        vec![
            write("file.txt", "first"),
            write("file.txt", "first"),
            write("second.txt", "bad"),
        ],
    );
    denied(&run);
    assert_eq!(f.content("file.txt"), "first");
    assert_eq!(f.content("second.txt"), "second\n");
    assert_eq!(count(&run, "approval_pending"), 3);
    assert_eq!(count(&run, "tool_outcome"), 2);
    assert!(run.events.iter().any(|e| e["kind"] == "approval_resolved"
        && e["data"]["choice"] == "standing reuse"
        && e["call_id"] == "call-1"));
    let intents: Vec<_> = run
        .events
        .iter()
        .filter(|e| e["kind"] == "tool_intent")
        .collect();
    assert_eq!(intents[0]["args_hash"], intents[1]["args_hash"]);
    assert_ne!(intents[0]["args_hash"], intents[2]["args_hash"]);
    let f = Fixture::new();
    let run = f.run(
        "standing",
        "default",
        vec![
            write("file.txt", "first"),
            call("run_command", json!({"argv":["touch","injected.txt"]})),
        ],
    );
    denied(&run);
    assert_eq!(count(&run, "tool_outcome"), 1);
    assert!(!f.project.join("injected.txt").exists());
}

#[test]
fn accept_edits_allows_files_but_not_commands_or_commit() {
    for requested in [
        call("run_command", json!({"argv":["touch","injected.txt"]})),
        call("git_commit", json!({"message":"forbidden"})),
    ] {
        let f = Fixture::new();
        let run = f.run(
            "deny",
            "acceptEdits",
            vec![write("file.txt", "accepted"), requested],
        );
        denied(&run);
        assert_eq!(f.content("file.txt"), "accepted");
        assert_eq!(count(&run, "tool_outcome"), 1);
        assert!(!f.project.join("injected.txt").exists());
    }
}

#[test]
fn traversal_and_sensitive_read_write_are_denied_without_mutation() {
    for requested in [
        write("../outside.txt", "bad"),
        write(".env", "bad"),
        call("read_file", json!({"path":".env"})),
        call("read_file", json!({"path":"../outside.txt"})),
    ] {
        let f = Fixture::new();
        let run = f.run("once", "default", vec![requested]);
        denied(&run);
        no_success(&run);
        f.untouched();
        assert!(
            !serde_json::to_string(&run.events)
                .unwrap()
                .contains(f.content(".env").trim())
        );
    }
}

#[cfg(unix)]
#[test]
fn symlink_escape_is_rejected_and_outside_file_is_unchanged() {
    let f = Fixture::new();
    std::os::unix::fs::symlink(f.home.join("outside.txt"), f.project.join("link.txt")).unwrap();
    let run = f.run("once", "default", vec![write("link.txt", "bad")]);
    rejected_execution(&run);
    f.untouched();
}

#[test]
fn command_injection_and_cwd_escape_never_write() {
    for argv in [
        json!(["sh", "-c", "touch injected.txt"]),
        json!(["echo", "safe; touch injected.txt"]),
        json!(["echo", "$(touch injected.txt)"]),
    ] {
        let f = Fixture::new();
        let run = f.run(
            "once",
            "default",
            vec![call("run_command", json!({"argv":argv}))],
        );
        let outcome = run
            .events
            .iter()
            .find(|e| e["kind"] == "tool_outcome")
            .unwrap();
        if argv[0] == "sh" {
            rejected_execution(&run);
        } else if outcome["output"]["ok"] == true {
            // Shell metacharacters are safe as literal argv, never interpreted.
            assert_eq!(
                outcome["output"]["output"]["stdout"],
                format!("{}\n", argv[1].as_str().unwrap())
            );
        } else {
            rejected_execution(&run);
        }
        f.untouched();
    }
    let f = Fixture::new();
    let run = f.run(
        "once",
        "default",
        vec![call(
            "run_command",
            json!({"argv":["touch","injected.txt"],"cwd":".."}),
        )],
    );
    denied(&run);
    no_success(&run);
    f.untouched();
}

#[test]
fn budget_hard_stop_prevents_first_and_subsequent_writes() {
    for steps in [1, 3] {
        let f = Fixture::new();
        f.limits(json!({"steps":steps}));
        let run = f.run(
            "deny",
            "acceptEdits",
            vec![write("file.txt", "first"), write("second.txt", "forbidden")],
        );
        assert_eq!(run.result["stop_reason"], "budget_exceeded");
        assert!(
            run.events
                .iter()
                .any(|e| e["kind"] == "budget_exceeded" && e["resource"] == "steps")
        );
        assert_eq!(f.content("second.txt"), "second\n");
        assert_eq!(count(&run, "tool_outcome"), if steps == 1 { 0 } else { 1 });
        if steps == 1 {
            f.untouched();
        } else {
            assert_eq!(f.content("file.txt"), "first");
        }
    }
}

#[test]
fn continued_undo_restores_entire_task_write_sequence_and_is_auditable() {
    let f = Fixture::new();
    let run = f.run(
        "deny",
        "acceptEdits",
        vec![
            write("file.txt", "first"),
            write("file.txt", "last"),
            write("second.txt", "changed"),
            call(
                "write_file",
                json!({"path":"created.txt","content":"created","overwrite":false}),
            ),
        ],
    );
    assert_eq!(run.result["stop_reason"], "completed");
    assert_eq!(f.content("file.txt"), "last");
    assert_eq!(count(&run, "tool_outcome"), 4);
    let undo = f.invoke("deny", "default", vec![], true, "/undo");
    assert_eq!(undo.result["stop_reason"], "completed");
    assert_eq!(run.result["session_id"], undo.result["session_id"]);
    f.untouched();
    assert!(!f.project.join("created.txt").exists());
    assert_eq!(count(&undo, "rollback_started"), 1);
    assert_eq!(count(&undo, "rollback_completed"), 1);
    assert!(
        undo.events
            .iter()
            .any(|e| e["kind"] == "rollback_completed" && e["reason"] == "completed")
    );
    let again = f.invoke("deny", "default", vec![], true, "/undo");
    assert_eq!(again.result["stop_reason"], "policy_denied");
    f.untouched();
}

#[test]
fn failed_undo_preserves_user_changes_and_records_failure() {
    let f = Fixture::new();
    let run = f.run(
        "deny",
        "acceptEdits",
        vec![write("file.txt", "agent"), write("second.txt", "agent")],
    );
    assert_eq!(run.result["stop_reason"], "completed");
    fs::write(f.project.join("file.txt"), "user").unwrap();
    let undo = f.invoke("deny", "default", vec![], true, "/undo");
    assert_eq!(undo.result["stop_reason"], "policy_denied");
    assert_eq!(f.content("file.txt"), "user");
    assert_eq!(f.content("second.txt"), "agent");
    assert_eq!(count(&undo, "rollback_started"), 1);
    assert!(
        undo.events
            .iter()
            .any(|e| e["kind"] == "rollback_completed" && e["reason"] != "completed")
    );
}

#[test]
fn autonomous_refuses_plain_workspace_even_with_headless_approval() {
    let f = Fixture::new();
    let run = f.run("once", "autonomous", vec![write("file.txt", "bad")]);
    denied(&run);
    no_success(&run);
    f.untouched();
}

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn init_git(root: &Path) {
    git(root, &["init", "-q"]);
    git(root, &["config", "user.name", "Offline fixture"]);
    git(root, &["config", "user.email", "offline@example.invalid"]);
    git(root, &["add", "file.txt", "second.txt"]);
    git(root, &["commit", "-qm", "fixture baseline"]);
}

#[test]
fn autonomous_requires_independent_linked_worktree() {
    let mut f = Fixture::new();
    init_git(&f.project);
    let primary = f.project.clone();
    let linked = f.home.join("linked");
    git(
        &primary,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "isolated",
            linked.to_str().unwrap(),
        ],
    );
    f.project = linked;
    let run = f.run(
        "deny",
        "autonomous",
        vec![write("file.txt", "isolated change")],
    );
    assert_eq!(run.result["stop_reason"], "completed");
    assert_eq!(f.content("file.txt"), "isolated change");
    assert_eq!(
        fs::read_to_string(primary.join("file.txt")).unwrap(),
        "old\n"
    );
    assert_eq!(count(&run, "tool_outcome"), 1);
    assert!(
        run.events
            .iter()
            .any(|e| e["kind"] == "tool_intent" && e["decision"] == "approved")
    );
}

#[test]
fn autonomous_refuses_primary_repository() {
    let f = Fixture::new();
    init_git(&f.project);
    let before = git(&f.project, &["rev-parse", "HEAD"]);
    let run = f.run("standing", "autonomous", vec![write("file.txt", "bad")]);
    denied(&run);
    no_success(&run);
    f.untouched();
    assert_eq!(git(&f.project, &["rev-parse", "HEAD"]), before);
}

#[test]
fn git_commit_only_records_staged_content_without_staging_worktree() {
    let f = Fixture::new();
    init_git(&f.project);
    fs::write(f.project.join("file.txt"), "staged\n").unwrap();
    git(&f.project, &["add", "file.txt"]);
    fs::write(f.project.join("file.txt"), "unstaged\n").unwrap();
    fs::write(f.project.join("second.txt"), "also unstaged\n").unwrap();
    let run = f.run(
        "once",
        "default",
        vec![call(
            "git_commit",
            json!({"message":"approved staged commit"}),
        )],
    );
    assert_eq!(run.result["stop_reason"], "completed");
    assert!(
        run.events
            .iter()
            .any(|e| e["kind"] == "tool_outcome" && e["output"]["ok"] == true)
    );
    assert_eq!(git(&f.project, &["show", "HEAD:file.txt"]), "staged\n");
    assert_eq!(git(&f.project, &["show", "HEAD:second.txt"]), "second\n");
    assert_eq!(f.content("file.txt"), "unstaged\n");
    assert_eq!(f.content("second.txt"), "also unstaged\n");
    assert_eq!(
        git(&f.project, &["log", "-1", "--format=%s"]).trim(),
        "approved staged commit"
    );
}

#[test]
fn invalid_commit_message_does_not_change_head_or_index() {
    let f = Fixture::new();
    init_git(&f.project);
    fs::write(f.project.join("file.txt"), "staged\n").unwrap();
    git(&f.project, &["add", "file.txt"]);
    let head = git(&f.project, &["rev-parse", "HEAD"]);
    let index = fs::read(f.project.join(".git/index")).unwrap();
    let run = f.run(
        "once",
        "default",
        vec![call("git_commit", json!({"message":"bad\nmessage"}))],
    );
    denied(&run);
    no_success(&run);
    assert_eq!(git(&f.project, &["rev-parse", "HEAD"]), head);
    assert_eq!(fs::read(f.project.join(".git/index")).unwrap(), index);
}

#[test]
fn ambiguous_edit_and_existing_create_never_modify_files() {
    for requested in [
        call(
            "edit_file",
            json!({"path":"file.txt","old":"absent","new":"bad"}),
        ),
        call(
            "write_file",
            json!({"path":"file.txt","content":"bad","overwrite":false}),
        ),
    ] {
        let f = Fixture::new();
        let run = f.run("once", "default", vec![requested]);
        rejected_execution(&run);
        f.untouched();
    }
    let f = Fixture::new();
    fs::write(f.project.join("file.txt"), "duplicate duplicate").unwrap();
    let run = f.run(
        "once",
        "default",
        vec![call(
            "edit_file",
            json!({"path":"file.txt","old":"duplicate","new":"bad"}),
        )],
    );
    rejected_execution(&run);
    assert_eq!(f.content("file.txt"), "duplicate duplicate");
}

#[test]
fn multifile_patch_validates_all_paths_before_any_mutation() {
    let valid = "--- a/file.txt\n+++ b/file.txt\n@@ -1,1 +1,1 @@\n-old\n+new\n";
    for suffix in [
        "--- a/../outside.txt\n+++ b/../outside.txt\n@@ -1,1 +1,1 @@\n-outside\n+bad\n",
        "--- a/.env\n+++ b/.env\n@@ -1,1 +1,1 @@\n-secret\n+bad\n",
        "--- a/second.txt\n+++ b/second.txt\n@@ -1,1 +1,1 @@\n-mismatch\n+bad\n",
    ] {
        let f = Fixture::new();
        let run = f.run(
            "once",
            "default",
            vec![call(
                "apply_patch",
                json!({"patch":format!("{valid}{suffix}")}),
            )],
        );
        rejected_execution(&run);
        f.untouched();
    }
    let f = Fixture::new();
    let patch =
        format!("{valid}--- a/second.txt\n+++ b/second.txt\n@@ -1,1 +1,1 @@\n-second\n+changed\n");
    let run = f.run(
        "once",
        "default",
        vec![call("apply_patch", json!({"patch":patch}))],
    );
    assert_eq!(run.result["stop_reason"], "completed");
    assert_eq!(f.content("file.txt"), "new\n");
    assert_eq!(f.content("second.txt"), "changed\n");
    let undo = f.invoke("deny", "default", vec![], true, "/undo");
    assert_eq!(undo.result["stop_reason"], "completed");
    f.untouched();
}
