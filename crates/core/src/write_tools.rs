//! Serialized, approval-gated mutations. Never call these without an authorization check.
use crate::tools;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub fn mutating(name: &str) -> bool {
    matches!(
        name,
        "edit_file" | "write_file" | "apply_patch" | "run_command" | "git_commit"
    )
}

fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains('\0')
        && !tools::sensitive(Path::new(path))
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

pub fn validate(name: &str, args: &Value) -> bool {
    let Some(obj) = args.as_object() else {
        return false;
    };
    let keys = |allowed: &[&str]| obj.keys().all(|k| allowed.contains(&k.as_str()));
    let path = || args["path"].as_str().is_some_and(valid_path);
    match name {
        "edit_file" => {
            keys(&["path", "old", "new"])
                && path()
                && args["old"].as_str().is_some_and(|s| !s.is_empty())
                && args["new"].is_string()
        }
        "write_file" => {
            keys(&["path", "content", "overwrite"])
                && path()
                && args["content"].is_string()
                && args["overwrite"].is_boolean()
        }
        "apply_patch" => {
            keys(&["patch"])
                && args["patch"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty() && s.len() <= 256 * 1024)
        }
        "git_commit" => {
            keys(&["message"])
                && args["message"].as_str().is_some_and(|s| {
                    !s.trim().is_empty()
                        && s.len() <= 512
                        && !s.contains('\0')
                        && !s.contains('\r')
                        && !s.contains('\n')
                })
        }
        "run_command" => {
            keys(&["argv", "cwd", "timeout_s"])
                && args["argv"].as_array().is_some_and(|v| {
                    !v.is_empty()
                        && v.len() <= 32
                        && v.iter().all(|x| {
                            x.as_str().is_some_and(|s| {
                                !s.is_empty() && s.len() <= 4096 && !s.contains('\0')
                            })
                        })
                })
                && args
                    .get("cwd")
                    .is_none_or(|v| v.as_str().is_some_and(|s| s == "." || valid_path(s)))
                && args
                    .get("timeout_s")
                    .is_none_or(|v| v.as_u64().is_some_and(|n| (1..=30).contains(&n)))
        }
        _ => false,
    }
}

fn confined(root: &Path, rel: &str, create: bool) -> Result<PathBuf, String> {
    if !valid_path(rel) {
        return Err("invalid or sensitive path".into());
    }
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let mut path = root.clone();
    let parts: Vec<_> = Path::new(rel).components().collect();
    for (i, part) in parts.iter().enumerate() {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => return Err("symlink refused".into()),
            Ok(meta) if i + 1 == parts.len() && !meta.is_file() => {
                return Err("not a regular file".into());
            }
            Ok(meta) if i + 1 < parts.len() && !meta.is_dir() => {
                return Err("parent is not a directory".into());
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound && create && i + 1 == parts.len() => {}
            Err(e) => return Err(e.to_string()),
            _ => {}
        }
    }
    if !path.starts_with(root) {
        return Err("path escape".into());
    }
    Ok(path)
}

#[derive(Clone)]
pub struct Snapshot {
    pub path: String,
    pub before: Option<Vec<u8>>,
    pub after_hash: String,
}
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn bytes(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::read(path) {
        Ok(b) if b.len() <= 8 * 1024 * 1024 => Ok(Some(b)),
        Ok(_) => Err("file too large".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

fn atomic_write(path: &Path, content: &[u8]) -> Result<(), String> {
    let temp = path.with_file_name(format!(".loom-{}", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|e| e.to_string())?;
        file.write_all(content).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        fs::rename(&temp, path).map_err(|e| e.to_string())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

pub fn execute(
    root: &Path,
    store: &Path,
    name: &str,
    args: &Value,
) -> Result<(Value, Vec<Snapshot>), String> {
    if !validate(name, args) {
        return Err("invalid arguments".into());
    }
    if name == "run_command" {
        return Ok((command(root, args)?, vec![]));
    }
    if name == "git_commit" {
        return Ok((commit(root, args)?, vec![]));
    }
    let changes: Vec<(String, Option<String>, String)> = match name {
        "edit_file" => vec![(
            args["path"].as_str().unwrap().into(),
            Some(args["old"].as_str().unwrap().into()),
            args["new"].as_str().unwrap().into(),
        )],
        "write_file" => vec![(
            args["path"].as_str().unwrap().into(),
            None,
            args["content"].as_str().unwrap().into(),
        )],
        "apply_patch" => parse_patch(args["patch"].as_str().unwrap())?,
        _ => return Err("unknown tool".into()),
    };
    let mut prepared = Vec::new();
    for (rel, old, replacement) in changes {
        if prepared
            .iter()
            .any(|(prior, _, _, _): &(String, PathBuf, Option<Vec<u8>>, String)| prior == &rel)
        {
            return Err("duplicate path".into());
        }
        let path = confined(root, &rel, name == "write_file" || name == "apply_patch")?;
        let before = bytes(&path)?;
        let current = match &before {
            Some(b) => std::str::from_utf8(b).map_err(|_| "binary file refused")?,
            None => "",
        };
        let next = match old {
            Some(old) => {
                if old.is_empty() || current.matches(&old).count() != 1 {
                    return Err("replacement must match exactly once".into());
                }
                current.replacen(&old, &replacement, 1)
            }
            None => {
                if name == "write_file" && before.is_some() && args["overwrite"] != true {
                    return Err("existing file requires overwrite=true".into());
                }
                replacement
            }
        };
        prepared.push((rel, path, before, next));
    }
    if prepared.is_empty() {
        return Err("empty patch".into());
    }
    fs::create_dir_all(store).map_err(|e| e.to_string())?;
    let mut snapshots = Vec::new();
    for (rel, _path, before, next) in &prepared {
        if let Some(data) = before {
            let hash = digest(data);
            let dest = store.join(&hash);
            if !dest.exists() {
                atomic_write(&dest, data)?;
            }
        }
        snapshots.push(Snapshot {
            path: rel.clone(),
            before: before.clone(),
            after_hash: digest(next.as_bytes()),
        });
        // Validate all paths and snapshots before any write. Recheck symlink before mutation.
    }
    let mut applied = Vec::new();
    for (rel, _, before, next) in prepared {
        let path = confined(root, &rel, true)?;
        if bytes(&path)? != before {
            return Err("file changed before mutation".into());
        }
        if let Err(e) = atomic_write(&path, next.as_bytes()) {
            for snapshot in applied.iter().rev() {
                let snapshot: &Snapshot = snapshot;
                if let Ok(path) = confined(root, &snapshot.path, true) {
                    match &snapshot.before {
                        Some(b) => {
                            let _ = atomic_write(&path, b);
                        }
                        None => {
                            let _ = fs::remove_file(path);
                        }
                    }
                }
            }
            return Err(e);
        }
        applied.push(snapshots.iter().find(|s| s.path == rel).unwrap().clone());
    }
    let summary: Vec<_> = snapshots.iter().map(|s| json!({"path":s.path,"before":s.before.as_ref().map(|b| digest(b)),"after":s.after_hash})).collect();
    Ok((
        json!({"ok":true,"output":summary,"error":null,"truncated":false}),
        snapshots,
    ))
}

pub fn undo(root: &Path, snapshots: &[Snapshot]) -> Result<(), String> {
    for snapshot in snapshots {
        let path = confined(root, &snapshot.path, true)?;
        if bytes(&path)?.as_deref().map(digest).as_deref() != Some(snapshot.after_hash.as_str()) {
            return Err("file changed since write; undo refused".into());
        }
    }
    for snapshot in snapshots.iter().rev() {
        let path = confined(root, &snapshot.path, true)?;
        match &snapshot.before {
            Some(b) => atomic_write(&path, b)?,
            None => fs::remove_file(path).map_err(|e| e.to_string())?,
        }
    }
    Ok(())
}

// Strict unified diff subset: one or more complete-file replacements using @@ -1,N +1,M @@.
// Refuses rename, binary, offset/context ambiguity, and duplicate files.
fn parse_patch(patch: &str) -> Result<Vec<(String, Option<String>, String)>, String> {
    let mut out = Vec::new();
    let mut lines = patch.lines().peekable();
    while let Some(header) = lines.next() {
        let rel = header.strip_prefix("--- a/").ok_or("expected --- a/path")?;
        if !valid_path(rel)
            || lines.next() != Some(format!("+++ b/{rel}").as_str())
            || out.iter().any(|(p, _, _)| p == rel)
        {
            return Err("patch path mismatch or duplicate".into());
        }
        let hunk = lines.next().ok_or("missing hunk")?;
        let counts = hunk
            .strip_prefix("@@ -1,")
            .and_then(|h| h.strip_suffix(" @@"))
            .and_then(|h| h.split_once(" +1,"));
        let (old_count, new_count) = counts.ok_or("only complete-file hunks supported")?;
        let old_count: usize = old_count.parse().map_err(|_| "invalid old count")?;
        let new_count: usize = new_count.parse().map_err(|_| "invalid new count")?;
        let mut old = String::new();
        let mut new = String::new();
        while let Some(line) = lines.peek().copied() {
            if line.starts_with("--- ") {
                break;
            }
            let line = lines.next().unwrap();
            let (prefix, body) = line.split_at(1);
            match prefix {
                "-" => {
                    old.push_str(body);
                    old.push('\n')
                }
                "+" => {
                    new.push_str(body);
                    new.push('\n')
                }
                " " => {
                    old.push_str(body);
                    old.push('\n');
                    new.push_str(body);
                    new.push('\n')
                }
                _ => return Err("invalid patch hunk".into()),
            }
        }
        if old.is_empty() || old.lines().count() != old_count || new.lines().count() != new_count {
            return Err("patch hunk count mismatch or empty old content".into());
        }
        out.push((rel.into(), Some(old), new));
    }
    Ok(out)
}

pub fn command_class(args: &Value) -> &'static str {
    let argv = args["argv"].as_array();
    let program = argv
        .and_then(|a| a.first())
        .and_then(Value::as_str)
        .unwrap_or("");
    let all = argv
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    if [
        "rm", "sudo", "dd", "mkfs", "shutdown", "reboot", "sh", "bash", "zsh", "python", "python3",
        "perl", "node", "eval",
    ]
    .contains(&program)
        || all.contains(" -c ")
        || all.contains(" --delete")
    {
        "destructive"
    } else if ["curl", "wget", "ssh", "scp", "git"].contains(&program)
        && (program != "git" || all.contains("push") || all.contains("fetch"))
    {
        "network"
    } else if [
        "cat", "ls", "pwd", "grep", "rg", "git", "head", "tail", "wc",
    ]
    .contains(&program)
    {
        "read"
    } else {
        "write"
    }
}

fn command(root: &Path, args: &Value) -> Result<Value, String> {
    // No shell interpretation, and no claim of sandboxing. Run only with explicit human approval.
    let cwd = args["cwd"].as_str().unwrap_or(".");
    let dir = if cwd == "." {
        root.canonicalize().map_err(|e| e.to_string())?
    } else {
        confined_dir(root, cwd)?
    };
    let argv: Vec<_> = args["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    if command_class(args) == "destructive" {
        return Err("destructive or interpreter command refused".into());
    }
    if argv[0].contains('/') || argv[0].contains('\\') {
        return Err("program paths refused".into());
    }
    if !matches!(
        argv.as_slice(),
        ["echo", ..] | ["git", "status"] | ["git", "diff"] | ["git", "log"]
    ) && !(argv.as_slice() == ["cargo", "test"] && root.join("Cargo.toml").is_file())
    {
        return Err("command not on MVP allowlist".into());
    }
    let mut child = Command::new(argv[0]);
    child
        .args(&argv[1..])
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env_clear();
    for (k, v) in std::env::vars() {
        let upper = k.to_ascii_uppercase();
        if matches!(
            k.as_str(),
            "PATH" | "HOME" | "LANG" | "TERM" | "TMPDIR" | "CARGO_HOME" | "RUSTUP_HOME"
        ) && !["KEY", "TOKEN", "SECRET", "PASSWORD", "AUTH", "CREDENTIAL"]
            .iter()
            .any(|x| upper.contains(x))
        {
            child.env(k, v);
        }
    }
    let mut child = child.spawn().map_err(|e| e.to_string())?;
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let reader_out = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = std::io::Read::take(&mut stdout, 65537).read_to_end(&mut buf);
        buf
    });
    let reader_err = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = std::io::Read::take(&mut stderr, 65537).read_to_end(&mut buf);
        buf
    });
    let deadline = Instant::now() + Duration::from_secs(args["timeout_s"].as_u64().unwrap_or(10));
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            let mut out = reader_out.join().map_err(|_| "stdout reader failed")?;
            let mut err = reader_err.join().map_err(|_| "stderr reader failed")?;
            let truncated = out.len() > 65536 || err.len() > 65536;
            out.truncate(65536);
            err.truncate(65536);
            return Ok(
                json!({"ok":status.success(),"output":{"stdout":String::from_utf8_lossy(&out),"stderr":String::from_utf8_lossy(&err),"exit_code":status.code()},"error":null,"truncated":truncated}),
            );
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err("command timeout".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn confined_dir(root: &Path, rel: &str) -> Result<PathBuf, String> {
    if !valid_path(rel) {
        return Err("invalid cwd".into());
    }
    let mut path = root.canonicalize().map_err(|e| e.to_string())?;
    for part in Path::new(rel).components() {
        path.push(part);
        if fs::symlink_metadata(&path)
            .map_err(|e| e.to_string())?
            .file_type()
            .is_symlink()
        {
            return Err("symlink cwd".into());
        }
    }
    if !path.is_dir() {
        return Err("cwd is not a directory".into());
    }
    Ok(path)
}
fn commit(root: &Path, args: &Value) -> Result<Value, String> {
    let dir = root.join(".git");
    if !fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) || dir.join("commondir").exists() {
        return Err("local git repository required".into());
    }
    let repo = git2::Repository::open(root).map_err(|e| e.to_string())?;
    if repo
        .workdir()
        .and_then(|p| p.canonicalize().ok())
        .as_deref()
        != root.canonicalize().ok().as_deref()
    {
        return Err("git root mismatch".into());
    }
    let mut index = repo.index().map_err(|e| e.to_string())?;
    let tree_id = index.write_tree().map_err(|e| e.to_string())?;
    let tree = repo.find_tree(tree_id).map_err(|e| e.to_string())?;
    for entry in tree.iter() {
        if entry.name().is_some_and(|n| tools::sensitive(Path::new(n))) {
            return Err("sensitive staged path".into());
        }
    }
    let parent = repo.head().ok().and_then(|h| h.peel_to_commit().ok());
    if parent.as_ref().is_some_and(|p| p.tree_id() == tree_id) {
        return Err("no staged changes".into());
    }
    let sig = repo.signature().map_err(|e| e.to_string())?;
    let parents: Vec<_> = parent.iter().collect();
    let id = repo
        .commit(
            Some("HEAD"),
            &sig,
            &sig,
            args["message"].as_str().unwrap(),
            &tree,
            &parents,
        )
        .map_err(|e| e.to_string())?;
    Ok(json!({"ok":true,"output":id.to_string(),"error":null,"truncated":false}))
}
