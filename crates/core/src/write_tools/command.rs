//! Approval-gated argv execution. The caller must authorize the exact arguments.
use super::{confined, valid_path};
use crate::tools;
use serde_json::{Value, json};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

pub fn command_class(args: &Value) -> &'static str {
    let a: Vec<_> = args["argv"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    match a.as_slice() {
        [
            "rm" | "sudo" | "dd" | "mkfs" | "shutdown" | "reboot" | "sh" | "bash" | "zsh"
            | "python" | "python3" | "perl" | "node" | "eval",
            ..,
        ] => "destructive",
        ["curl" | "wget" | "ssh" | "scp", ..]
        | ["git", "push" | "fetch" | "pull" | "clone", ..] => "network",
        ["git", "status" | "diff" | "log"]
        | [
            "echo" | "cat" | "ls" | "pwd" | "grep" | "rg" | "head" | "tail" | "wc",
            ..,
        ] => "read",
        _ => "write",
    }
}

pub fn sandbox_status() -> &'static str {
    static STATUS: OnceLock<&'static str> = OnceLock::new();
    STATUS.get_or_init(|| {
        #[cfg(target_os = "macos")]
        if Command::new("/usr/bin/sandbox-exec")
            .env_clear()
            .args(["-p", "(version 1)(allow default)", "/usr/bin/true"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            return "macOS Seatbelt (sandbox-exec)";
        }
        #[cfg(target_os = "linux")]
        if Command::new("/usr/bin/bwrap")
            .env_clear()
            .args(["--unshare-all", "--ro-bind", "/", "/", "--", "/bin/true"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            return if linux_landlock_available() {
                "Linux bubblewrap (namespaces); Landlock available"
            } else {
                "Linux bubblewrap (namespaces); Landlock unavailable"
            };
        }
        if cfg!(target_os = "linux") {
            linux_sandbox_status(false, linux_landlock_available())
        } else {
            "degraded: no OS sandbox; explicit approval required"
        }
    })
}

fn linux_sandbox_status(bwrap: bool, landlock: bool) -> &'static str {
    match (bwrap, landlock) {
        (true, true) => "Linux bubblewrap (namespaces); Landlock available",
        (true, false) => "Linux bubblewrap (namespaces); Landlock unavailable",
        (false, true) => {
            "degraded: bubblewrap unavailable; Landlock available; explicit approval required"
        }
        (false, false) => {
            "degraded: bubblewrap unavailable; Landlock unavailable; explicit approval required"
        }
    }
}

#[cfg(target_os = "linux")]
fn linux_landlock_available() -> bool {
    // Landlock is exposed through securityfs when the kernel has enabled it.
    // Keep this probe side-effect free so status reporting is safe before approval.
    Path::new("/sys/kernel/security/landlock").is_dir()
        || Path::new("/sys/kernel/security/landlock/features").is_file()
}

#[cfg(not(target_os = "linux"))]
fn linux_landlock_available() -> bool {
    false
}

fn confined_dir(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let mut p = root.canonicalize().map_err(|e| e.to_string())?;
    if rel == "." {
        return Ok(p);
    }
    if !valid_path(rel) {
        return Err("invalid cwd".into());
    }
    for part in Path::new(rel).components() {
        p.push(part);
        if !fs::symlink_metadata(&p).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink()) {
            return Err("symlink or invalid cwd".into());
        }
    }
    Ok(p)
}

pub(super) fn command(root: &Path, args: &Value) -> Result<Value, String> {
    if !super::validate("run_command", args) {
        return Err("invalid arguments".into());
    }
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let dir = confined_dir(&root, args["cwd"].as_str().unwrap_or("."))?;
    let a: Vec<_> = args["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    match a.as_slice() {
        ["git", "add", "--", path] => {
            confined(&dir, path, false)?;
            let git = dir.join(".git");
            if !fs::symlink_metadata(&git).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink()) || git.join("commondir").exists() { return Err("local git repository required".into()); }
            let repo = git2::Repository::open(&dir).map_err(|e| e.to_string())?;
            if repo.workdir().and_then(|p| p.canonicalize().ok()).as_deref() != Some(dir.as_path()) { return Err("git root mismatch".into()); }
            let mut index = repo.index().map_err(|e| e.to_string())?;
            index.add_path(Path::new(path)).map_err(|e| e.to_string())?;
            index.write().map_err(|e| e.to_string())?;
            return Ok(json!({"ok":true,"output":{"stdout":"","stderr":"","exit_code":0},"error":null,"truncated":false,"sandbox":"in-process libgit2"}));
        }
        ["git", op @ ("status" | "diff" | "log")] => {
            let mut result = tools::execute(&dir, &format!("git_{op}"), &json!({}));
            result["sandbox"] = json!("in-process libgit2");
            return Ok(result);
        }
        ["echo", ..] => {},
        ["cargo", "test"] if dir.join("Cargo.toml").is_file() => {},
        _ => return Err("command not on MVP allowlist (interpreters, program paths and injected options refused)".into()),
    }
    let program = if a[0] == "echo" {
        PathBuf::from("/bin/echo")
    } else {
        cargo_path()?
    };
    let mut child = sandbox_command(&root, &program)?;
    child.args(&a[1..]);
    scrub(&mut child, &root);
    run(
        child,
        &dir,
        Duration::from_secs(args["timeout_s"].as_u64().unwrap_or(10)),
    )
}

fn cargo_path() -> Result<PathBuf, String> {
    // Never resolve an executable from repository-controlled PATH entries.
    let mut candidates = vec![
        PathBuf::from("/opt/homebrew/bin/cargo"),
        PathBuf::from("/usr/local/bin/cargo"),
        PathBuf::from("/usr/bin/cargo"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        candidates.push(PathBuf::from(home).join(".cargo/bin/cargo"));
    }
    candidates
        .into_iter()
        .find(|p| p.is_file())
        .ok_or_else(|| "trusted cargo executable unavailable".into())
}

fn scrub(cmd: &mut Command, root: &Path) {
    cmd.env_clear()
        .env(
            "PATH",
            "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
        )
        .env("LANG", "C")
        .env("HOME", root)
        .env("TMPDIR", root)
        .env("CARGO_TARGET_DIR", root.join("target"))
        .env("CARGO_NET_OFFLINE", "true");
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        if home.join(".cargo/bin/rustc").is_file() {
            cmd.env("RUSTC", home.join(".cargo/bin/rustc"))
                .env("RUSTDOC", home.join(".cargo/bin/rustdoc"));
        }
        cmd.env("RUSTUP_HOME", home.join(".rustup"));
        // Keep credentials and global Cargo config out of the child environment.
        cmd.env("CARGO_HOME", root.join(".loom-cargo"));
        #[cfg(target_os = "macos")]
        if Path::new("/Library/Developer/CommandLineTools/SDKs/MacOSX.sdk").is_dir() {
            cmd.env("SDKROOT", "/Library/Developer/CommandLineTools/SDKs/MacOSX.sdk")
                .env("PATH", "/Library/Developer/CommandLineTools/usr/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin");
        }
    }
}

#[cfg(target_os = "macos")]
fn seatbelt(root: &Path) -> String {
    fn quote(p: &Path) -> String {
        format!(
            "\"{}\"",
            p.to_string_lossy()
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
        )
    }
    let mut reads = vec![
        root.to_path_buf(),
        PathBuf::from("/System"),
        PathBuf::from("/Library/Developer"),
        PathBuf::from("/Applications/Xcode.app"),
        PathBuf::from("/usr"),
        PathBuf::from("/bin"),
        PathBuf::from("/sbin"),
        PathBuf::from("/opt/homebrew"),
        PathBuf::from("/private/var/db"),
        PathBuf::from("/dev"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        reads.push(PathBuf::from(home).join(".rustup"));
    }
    let rules = reads
        .iter()
        .map(|p| format!("(subpath {})", quote(p)))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        r#"(version 1)
(deny default)
(allow process* sysctl-read mach-lookup ipc-posix* file-read-metadata)
(allow file-read* (literal "/") (literal "/private/etc/ssl/openssl.cnf") {rules})
(allow file-map-executable {rules})
(allow file-write* (subpath {root}) (literal "/dev/null"))
(deny network*)
(deny file-read-data file-write* (regex #"(^|/)([.]git|[.]ssh|[.]aws|[.]gnupg)(/|$)" #"(^|/)([.]env[^/]*|[^/]*[.]env([.][^/]*)?|secrets([.][^/]*)?|credentials([.]json)?|[.]netrc|_netrc|[.]npmrc|[.]pypirc|id_rsa[^/]*|id_dsa[^/]*|id_ecdsa[^/]*|id_ed25519[^/]*|[^/]*[.](pem|key|p8|ppk|jks|p12|pfx|kdbx))$"))
"#,
        root = quote(root)
    )
}

fn sandbox_command(root: &Path, program: &Path) -> Result<Command, String> {
    #[cfg(target_os = "macos")]
    if sandbox_status().starts_with("macOS") {
        let mut cmd = Command::new("/usr/bin/sandbox-exec");
        cmd.args(["-p", &seatbelt(root)]).arg(program);
        return Ok(cmd);
    }
    #[cfg(target_os = "linux")]
    if sandbox_status().starts_with("Linux") {
        // Hide existing secrets and Git metadata under private mounts.
        fn collect(p: &Path, hidden: &mut Vec<(PathBuf, bool)>) -> Result<(), String> {
            for e in fs::read_dir(p).map_err(|e| e.to_string())? {
                let e = e.map_err(|e| e.to_string())?;
                let path = e.path();
                let m = e.file_type().map_err(|e| e.to_string())?;
                if m.is_symlink() {
                    return Err("symlinks present; isolated command refused".into());
                }
                if tools::sensitive(Path::new(&e.file_name())) {
                    hidden.push((path, m.is_dir()));
                    continue;
                }
                if m.is_dir() {
                    collect(&path, hidden)?;
                }
            }
            Ok(())
        }
        let mut hidden = Vec::new();
        collect(root, &mut hidden)?;
        let mut cmd = Command::new("/usr/bin/bwrap");
        cmd.args(["--unshare-all", "--die-with-parent"]);
        for p in ["/usr", "/bin", "/sbin", "/lib", "/lib64"] {
            cmd.args(["--ro-bind-try", p, p]);
        }
        cmd.args(["--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp"]);
        if let Some(home) = std::env::var_os("HOME") {
            for sub in [".rustup", ".cargo/bin"] {
                let bin = PathBuf::from(&home).join(sub);
                if bin.is_dir() {
                    cmd.arg("--ro-bind").arg(&bin).arg(&bin);
                }
            }
        }
        cmd.arg("--bind").arg(root).arg(root);
        for (path, directory) in hidden {
            if directory {
                cmd.arg("--tmpfs").arg(path);
            } else {
                cmd.args(["--ro-bind", "/dev/null"]).arg(path);
            }
        }
        cmd.arg("--").arg(program);
        return Ok(cmd);
    }
    let _ = root;
    Ok(Command::new(program))
}

fn run(mut cmd: Command, dir: &Path, timeout: Duration) -> Result<Value, String> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let out = capture(child.stdout.take().unwrap());
    let err = capture(child.stderr.take().unwrap());
    let deadline = Instant::now() + timeout;
    let result = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Err(e) => break Err(e.to_string()),
            _ if Instant::now() >= deadline => break Err("command timeout".into()),
            _ => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    // Kill the whole process group even after the leader exits: grandchildren may
    // otherwise retain pipes or continue mutating files after command completion.
    #[cfg(unix)]
    {
        let _ = Command::new("/bin/kill")
            .env_clear()
            .args(["-KILL", "--", &format!("-{}", child.id())])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
    let status = result?;
    // Bound pipe completion even if a hostile descendant escaped the group.
    let _ = out.1.recv_timeout(Duration::from_millis(250));
    let _ = err.1.recv_timeout(Duration::from_millis(250));
    let stdout = out.0.lock().map_err(|_| "stdout poisoned")?;
    let stderr = err.0.lock().map_err(|_| "stderr poisoned")?;
    Ok(
        json!({"ok":status.success(),"output":{"stdout":String::from_utf8_lossy(&stdout.0),"stderr":String::from_utf8_lossy(&stderr.0),"exit_code":status.code()},"error":null,"truncated":stdout.1 || stderr.1,"sandbox":sandbox_status()}),
    )
}

type Capture = Arc<Mutex<(Vec<u8>, bool)>>;
fn capture(mut pipe: impl Read + Send + 'static) -> (Capture, std::sync::mpsc::Receiver<()>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let result = Arc::new(Mutex::new((Vec::new(), false)));
    let target = result.clone();
    std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        while let Ok(n) = pipe.read(&mut chunk) {
            if n == 0 {
                break;
            }
            let mut out = target.lock().unwrap();
            let keep = n.min(65536 - out.0.len());
            out.0.extend_from_slice(&chunk[..keep]);
            out.1 |= keep < n;
        }
        let _ = tx.send(());
    });
    (result, rx)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn classification_and_injection() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(
            command_class(&json!({"argv":["git","add","--","file"]})),
            "write"
        );
        for argv in [
            json!(["sh", "-c", "touch PWNED"]),
            json!(["cargo", "test", "--target-dir", "/tmp/x"]),
            json!(["git", "-c", "alias.x=!touch PWNED", "x"]),
        ] {
            assert!(command(d.path(), &json!({"argv":argv})).is_err());
        }
        let r = command(d.path(), &json!({"argv":["echo","one; touch PWNED"]})).unwrap();
        assert_eq!(r["output"]["stdout"], "one; touch PWNED\n");
        assert!(!d.path().join("PWNED").exists());
    }
    #[test]
    fn stage_one_safe_file() {
        let d = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(d.path()).unwrap();
        fs::write(d.path().join("ok"), "ok").unwrap();
        fs::write(d.path().join(".env"), "secret").unwrap();
        command(d.path(), &json!({"argv":["git","add","--","ok"]})).unwrap();
        assert_eq!(repo.index().unwrap().len(), 1);
        assert!(command(d.path(), &json!({"argv":["git","add","--",".env"]})).is_err());
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn cargo_can_test_but_cannot_escape_or_read_secrets_or_connect() {
        assert!(sandbox_status().starts_with("macOS"));
        let d = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(d.path().join(".env"), "fixture-secret").unwrap();
        fs::write(
            d.path().join("Cargo.toml"),
            "[package]\nname='sandbox_probe'\nversion='0.1.0'\nedition='2021'\n",
        )
        .unwrap();
        fs::create_dir(d.path().join("src")).unwrap();
        let source = format!(
            r#"#[test] fn sandbox() {{
            assert!(std::fs::write({:?}, "escaped").is_err());
            assert!(std::fs::read(".env").is_err());
            assert!(std::net::TcpListener::bind("127.0.0.1:0").is_err());
            assert!(std::env::var("OPENAI_API_KEY").is_err());
        }}"#,
            outside.path().join("escape")
        );
        fs::write(d.path().join("src/lib.rs"), source).unwrap();
        let r = command(d.path(), &json!({"argv":["cargo","test"],"timeout_s":30})).unwrap();
        assert_eq!(r["ok"], true, "{r}");
        assert!(!outside.path().join("escape").exists());
    }
    #[cfg(unix)]
    #[test]
    fn timeout_kills_descendant_and_large_output_is_drained() {
        let d = tempfile::tempdir().unwrap();
        let mut c = Command::new("/bin/sh");
        c.args(["-c", "(sleep 0.4; touch survived) & wait"]);
        let now = Instant::now();
        assert!(run(c, d.path(), Duration::from_millis(100)).is_err());
        assert!(now.elapsed() < Duration::from_secs(1));
        let mut c = Command::new("/bin/sh");
        c.args([
            "-c",
            "i=0; while [ $i -lt 20000 ]; do echo 123456789; i=$((i+1)); done",
        ]);
        let r = run(c, d.path(), Duration::from_secs(5)).unwrap();
        assert_eq!(r["ok"], true);
        assert_eq!(r["truncated"], true);
        std::thread::sleep(Duration::from_millis(450));
        assert!(!d.path().join("survived").exists());
    }

    #[test]
    fn sandbox_status_names_linux_isolation_capabilities() {
        let status = sandbox_status();
        #[cfg(target_os = "linux")]
        {
            assert!(status.contains("Landlock"), "{status}");
            assert!(
                status.starts_with("Linux bubblewrap") || status.starts_with("degraded:"),
                "{status}"
            );
        }
        #[cfg(target_os = "macos")]
        assert!(status.starts_with("macOS Seatbelt"), "{status}");
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        assert!(status.starts_with("degraded:"), "{status}");
    }

    #[test]
    fn linux_status_distinguishes_bwrap_and_landlock() {
        assert_eq!(
            linux_sandbox_status(true, true),
            "Linux bubblewrap (namespaces); Landlock available"
        );
        assert_eq!(
            linux_sandbox_status(true, false),
            "Linux bubblewrap (namespaces); Landlock unavailable"
        );
        assert_eq!(
            linux_sandbox_status(false, true),
            "degraded: bubblewrap unavailable; Landlock available; explicit approval required"
        );
        assert_eq!(
            linux_sandbox_status(false, false),
            "degraded: bubblewrap unavailable; Landlock unavailable; explicit approval required"
        );
    }
}
