//! Read-only project inspection tools.
//!
//! All tools run in-process (no external programs), stay inside `root`,
//! refuse symlinks and sensitive paths, and return a uniform envelope:
//! `{ "ok": bool, "output": string|null, "error": string|null, "truncated": bool }`.

use serde_json::{Value, json};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

const READ_MAX_LINES: usize = 2000;
const READ_MAX_BYTES: usize = 256 * 1024;
const GREP_MAX_MATCHES: usize = 200;
const GLOB_MAX_ENTRIES: usize = 1000;
const DIFF_MAX_BYTES: usize = 256 * 1024;
const LOG_MAX_LIMIT: u64 = 1000;

/// OpenAI-compatible `tools` array for chat completions.
pub fn definitions() -> Value {
    fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": name,
                "description": description,
                "parameters": {
                    "type": "object",
                    "properties": properties,
                    "required": required,
                    "additionalProperties": false
                }
            }
        })
    }
    json!([
        tool(
            "read_file",
            "Read a UTF-8 text file inside the project. Optional 1-based inclusive line range. Binary files, symlinks and sensitive files (.env, keys) are refused. Output is truncated past 2000 lines / 256 KiB.",
            json!({
                "path": {"type": "string", "description": "Project-relative file path"},
                "start_line": {"type": "integer", "minimum": 1},
                "end_line": {"type": "integer", "minimum": 1}
            }),
            &["path"],
        ),
        tool(
            "glob",
            "List project-relative file paths matching a glob pattern (e.g. '**/*.rs'). Respects .gitignore; skips hidden, ignored and sensitive files. Never follows symlinks.",
            json!({"pattern": {"type": "string", "description": "Glob pattern, '*' also crosses directories"}}),
            &["pattern"],
        ),
        tool(
            "grep",
            "Search file contents with a Rust regex (ripgrep engine, in-process). Respects .gitignore; skips hidden, binary and sensitive files. Returns 'path:line:text' matches, capped at 200.",
            json!({"pattern": {"type": "string", "description": "Regular expression"}}),
            &["pattern"],
        ),
        tool(
            "git_status",
            "Show git status (porcelain-like) for the project repository. Sensitive paths are omitted.",
            json!({}),
            &[],
        ),
        tool(
            "git_diff",
            "Show a git diff. staged=false (default): HEAD vs working tree incl. untracked; staged=true: HEAD vs index. Diffs touching sensitive files are fully redacted.",
            json!({"staged": {"type": "boolean"}}),
            &[],
        ),
        tool(
            "git_log",
            "Show recent commits as '<short-sha> <subject>' lines, newest first.",
            json!({"limit": {"type": "integer", "minimum": 1, "maximum": LOG_MAX_LIMIT, "default": 20}}),
            &[],
        ),
    ])
}

/// True if a project-relative path names a sensitive file or lives in a
/// sensitive directory. Matching is case-insensitive on file names.
pub fn sensitive(path: &Path) -> bool {
    for comp in path.components() {
        let name = match comp {
            Component::Normal(s) => s.to_string_lossy().to_lowercase(),
            _ => continue,
        };
        if matches!(name.as_str(), ".git" | ".ssh" | ".aws" | ".gnupg") {
            return true;
        }
        if name.starts_with(".env")
            || name.ends_with(".env")
            || name.contains(".env.")
            || name.ends_with(".p8")
            || name.ends_with(".ppk")
            || name.ends_with(".jks")
            || name.starts_with("id_rsa")
            || name.starts_with("id_dsa")
            || name.starts_with("id_ecdsa")
            || name.starts_with("id_ed25519")
            || name.starts_with("secrets.")
            || matches!(
                name.as_str(),
                "secrets"
                    | "credentials"
                    | "credentials.json"
                    | ".netrc"
                    | "_netrc"
                    | ".npmrc"
                    | ".pypirc"
            )
            || name.ends_with(".pem")
            || name.ends_with(".key")
            || name.ends_with(".p12")
            || name.ends_with(".pfx")
            || name.ends_with(".kdbx")
        {
            return true;
        }
    }
    false
}

/// Schema/bounds check for tool arguments, run before policy evaluation.
/// No filesystem access; unknown tools, unknown keys and bad types fail.
pub fn validate(name: &str, args: &Value) -> bool {
    let Some(obj) = args.as_object() else {
        return false;
    };
    let keys = |allowed: &[&str]| obj.keys().all(|k| allowed.contains(&k.as_str()));
    let positive = |k: &str| -> bool {
        match obj.get(k) {
            None => true,
            Some(v) => v.as_u64().is_some_and(|n| n >= 1),
        }
    };
    let rel_path = |v: &Value| -> bool {
        let Some(s) = v.as_str() else { return false };
        if s.is_empty() || s.contains('\0') {
            return false;
        }
        Path::new(s)
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
    };
    match name {
        "read_file" => {
            if !keys(&["path", "start_line", "end_line"]) {
                return false;
            }
            let Some(path) = obj.get("path") else {
                return false;
            };
            if !rel_path(path) || !positive("start_line") || !positive("end_line") {
                return false;
            }
            match (obj.get("start_line"), obj.get("end_line")) {
                (Some(s), Some(e)) => s.as_u64().unwrap() <= e.as_u64().unwrap(),
                _ => true,
            }
        }
        "glob" | "grep" => {
            if !keys(&["pattern"]) {
                return false;
            }
            match obj.get("pattern").and_then(Value::as_str) {
                Some(p) if !p.is_empty() && p.len() <= 4096 && !p.contains('\0') => {
                    name == "grep" || rel_path(&args["pattern"])
                }
                _ => false,
            }
        }
        "git_status" => keys(&[]),
        "git_diff" => keys(&["staged"]) && obj.get("staged").is_none_or(Value::is_boolean),
        "git_log" => {
            keys(&["limit"])
                && obj
                    .get("limit")
                    .is_none_or(|v| v.as_u64().is_some_and(|n| (1..=LOG_MAX_LIMIT).contains(&n)))
        }
        _ => false,
    }
}

fn ok(output: String, truncated: bool) -> Value {
    json!({"ok": true, "output": output, "error": Value::Null, "truncated": truncated})
}

fn err(msg: impl std::fmt::Display) -> Value {
    json!({"ok": false, "output": Value::Null, "error": msg.to_string(), "truncated": false})
}

/// Execute a read-only tool synchronously; always returns the envelope.
pub fn execute(root: &Path, name: &str, args: &Value) -> Value {
    if !validate(name, args) {
        return err(format!("invalid arguments for tool '{name}'"));
    }
    let root = match fs::canonicalize(root) {
        Ok(r) if r.is_dir() => r,
        _ => return err("project root is not an accessible directory"),
    };
    let result = match name {
        "read_file" => read_file(&root, args),
        "glob" => glob_files(&root, args),
        "grep" => grep_files(&root, args),
        "git_status" | "git_diff" | "git_log" => git_tool(&root, name, args),
        _ => Err(format!("unknown tool '{name}'")),
    };
    match result {
        Ok((output, truncated)) => ok(output, truncated),
        Err(e) => err(e),
    }
}

type ToolResult = Result<(String, bool), String>;

fn io(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Resolve a validated relative path inside root, refusing symlinks,
/// escapes and sensitive targets.
fn resolve(root: &Path, rel: &str) -> Result<PathBuf, String> {
    if sensitive(Path::new(rel)) {
        return Err("access to sensitive file denied".into());
    }
    let mut joined = root.to_owned();
    for component in Path::new(rel).components() {
        joined.push(component);
        if fs::symlink_metadata(&joined).map_err(io)?.is_symlink() {
            return Err("symlinks are not allowed".into());
        }
    }
    let canon = fs::canonicalize(&joined).map_err(io)?;
    if !canon.starts_with(root) {
        return Err("path escapes project root".into());
    }
    if sensitive(canon.strip_prefix(root).unwrap_or(&canon)) {
        return Err("access to sensitive file denied".into());
    }
    Ok(canon)
}

fn read_file(root: &Path, args: &Value) -> ToolResult {
    let rel = args["path"].as_str().unwrap();
    let path = resolve(root, rel)?;
    if !path.is_file() {
        return Err("not a regular file".into());
    }
    const SCAN_LIMIT: usize = 8 * 1024 * 1024;
    let mut bytes = Vec::new();
    fs::File::open(&path)
        .map_err(io)?
        .take(SCAN_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(io)?;
    let partial = bytes.len() > SCAN_LIMIT;
    if partial {
        bytes.truncate(SCAN_LIMIT);
        if let Err(e) = std::str::from_utf8(&bytes)
            && e.error_len().is_none()
        {
            bytes.truncate(e.valid_up_to());
        }
    }
    if bytes.contains(&0) {
        return Err("binary file refused".into());
    }
    let text = String::from_utf8(bytes).map_err(|_| "binary or non-UTF-8 file refused")?;
    let start = args["start_line"].as_u64().unwrap_or(1) as usize;
    let end = args["end_line"].as_u64().map(|n| n as usize);
    let mut out = String::new();
    let mut truncated = partial;
    for (i, line) in text.split_inclusive('\n').enumerate() {
        let n = i + 1;
        if n < start {
            continue;
        }
        if end.is_some_and(|e| n > e) {
            truncated = false;
            break;
        }
        if n - start >= READ_MAX_LINES {
            truncated = true;
            break;
        }
        if out.len() + line.len() > READ_MAX_BYTES {
            let mut room = READ_MAX_BYTES - out.len();
            while !line.is_char_boundary(room) {
                room -= 1;
            }
            out.push_str(&line[..room]);
            truncated = true;
            break;
        }
        out.push_str(line);
    }
    if truncated {
        out.push_str("[output truncated]\n");
    }
    Ok((out, truncated))
}

/// Shared walker: respects .gitignore (even outside a git repo), skips
/// hidden entries and sensitive paths, never follows symlinks, and never
/// reads ignore files above the project root.
fn walker(root: &Path) -> ignore::WalkBuilder {
    let mut b = ignore::WalkBuilder::new(root);
    b.hidden(true)
        .parents(false)
        .follow_links(false)
        .git_ignore(true)
        .git_exclude(false)
        .git_global(false)
        .require_git(false);
    let base = root.to_path_buf();
    b.filter_entry(move |e| {
        e.path()
            .strip_prefix(&base)
            .map(|rel| !sensitive(rel))
            .unwrap_or(false)
    });
    b
}

fn glob_files(root: &Path, args: &Value) -> ToolResult {
    let pattern = args["pattern"].as_str().unwrap();
    let matcher = globset::Glob::new(pattern).map_err(io)?.compile_matcher();
    let mut hits: Vec<String> = Vec::new();
    let mut truncated = false;
    for entry in walker(root).build() {
        let entry = entry.map_err(io)?;
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let rel = entry.path().strip_prefix(root).unwrap_or(entry.path());
        if matcher.is_match(rel) {
            if hits.len() >= GLOB_MAX_ENTRIES {
                truncated = true;
                break;
            }
            hits.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    hits.sort();
    let mut out = hits.join("\n");
    if truncated {
        out.push_str("\n[output truncated]");
    } else if !out.is_empty() {
        out.push('\n');
    }
    Ok((out, truncated))
}

struct CollectSink {
    path: String,
    lines: Vec<String>,
    truncated: bool,
}

impl grep_searcher::Sink for CollectSink {
    type Error = std::io::Error;

    fn matched(
        &mut self,
        _searcher: &grep_searcher::Searcher,
        mat: &grep_searcher::SinkMatch<'_>,
    ) -> Result<bool, Self::Error> {
        if self.lines.len() >= GREP_MAX_MATCHES {
            self.truncated = true;
            return Ok(false);
        }
        let bytes = mat.bytes();
        let prefix = &bytes[..bytes.len().min(1024)];
        let text = match std::str::from_utf8(prefix) {
            Ok(s) => s,
            Err(e) => std::str::from_utf8(&prefix[..e.valid_up_to()]).unwrap_or_default(),
        };
        self.truncated |= bytes.len() > 1024;
        let text = text.trim_end_matches(['\r', '\n']);
        self.lines.push(format!(
            "{}:{}:{}",
            self.path,
            mat.line_number().unwrap_or(0),
            text
        ));
        Ok(true)
    }
}

fn grep_files(root: &Path, args: &Value) -> ToolResult {
    use grep_regex::RegexMatcher;
    use grep_searcher::{BinaryDetection, SearcherBuilder};

    let pattern = args["pattern"].as_str().unwrap();
    let matcher = RegexMatcher::new_line_matcher(pattern).map_err(io)?;
    let mut searcher = SearcherBuilder::new()
        .heap_limit(Some(4 * 1024 * 1024))
        .line_number(true)
        .binary_detection(BinaryDetection::quit(b'\0'))
        .build();
    let mut lines: Vec<String> = Vec::new();
    let mut truncated = false;
    for entry in walker(root).build() {
        let entry = entry.map_err(io)?;
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let rel = entry.path().strip_prefix(root).unwrap_or(entry.path());
        let mut sink = CollectSink {
            path: rel.to_string_lossy().replace('\\', "/"),
            lines: Vec::new(),
            truncated: false,
        };
        // Per-file errors (permissions, transient IO) skip the file.
        if searcher
            .search_path(&matcher, entry.path(), &mut sink)
            .is_err()
        {
            truncated = true;
        }
        truncated |= sink.truncated;
        let room = GREP_MAX_MATCHES.saturating_sub(lines.len());
        lines.extend(sink.lines.into_iter().take(room));
        if lines.len() >= GREP_MAX_MATCHES {
            truncated = true;
            break;
        }
    }
    let mut out = lines.join("\n");
    if out.len() > READ_MAX_BYTES {
        let mut end = READ_MAX_BYTES;
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
        truncated = true;
    }
    if truncated {
        out.push_str("\n[output truncated]");
    } else if !out.is_empty() {
        out.push('\n');
    }
    Ok((out, truncated))
}

fn open_repo(root: &Path) -> Result<git2::Repository, String> {
    let git_dir = root.join(".git");
    if !fs::symlink_metadata(&git_dir).is_ok_and(|m| m.is_dir())
        || git_dir.join("commondir").exists()
    {
        return Err("expected a local .git directory at project root".into());
    }
    let repo = git2::Repository::open(root).map_err(io)?;
    let workdir = repo
        .workdir()
        .ok_or("bare repositories are not supported")?;
    let workdir = fs::canonicalize(workdir).map_err(io)?;
    if workdir != root {
        return Err("repository workdir lies outside project root".into());
    }
    Ok(repo)
}

fn git_tool(root: &Path, name: &str, args: &Value) -> ToolResult {
    let repo = open_repo(root)?;
    match name {
        "git_status" => git_status(&repo),
        "git_diff" => git_diff(&repo, args["staged"].as_bool().unwrap_or(false)),
        "git_log" => git_log(&repo, args["limit"].as_u64().unwrap_or(20) as usize),
        _ => Err(format!("unknown git tool '{name}'")),
    }
}

fn status_code(s: git2::Status) -> &'static str {
    use git2::Status as S;
    if s.intersects(S::INDEX_NEW) {
        "A "
    } else if s.intersects(S::INDEX_MODIFIED) {
        "M "
    } else if s.intersects(S::INDEX_DELETED) {
        "D "
    } else if s.intersects(S::INDEX_RENAMED) {
        "R "
    } else if s.intersects(S::INDEX_TYPECHANGE) {
        "T "
    } else if s.intersects(S::WT_NEW) {
        "??"
    } else if s.intersects(S::WT_MODIFIED) {
        " M"
    } else if s.intersects(S::WT_DELETED) {
        " D"
    } else if s.intersects(S::WT_RENAMED) {
        " R"
    } else if s.intersects(S::WT_TYPECHANGE) {
        " T"
    } else {
        "  "
    }
}

fn git_status(repo: &git2::Repository) -> ToolResult {
    let mut opts = git2::StatusOptions::new();
    opts.include_untracked(true)
        .recurse_untracked_dirs(true)
        .exclude_submodules(true);
    let statuses = repo.statuses(Some(&mut opts)).map_err(io)?;
    let mut lines = Vec::new();
    for entry in statuses.iter() {
        let Some(path) = entry.path() else { continue };
        if sensitive(Path::new(path)) {
            continue;
        }
        lines.push(format!("{} {}", status_code(entry.status()), path));
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    Ok((out, false))
}

fn git_diff(repo: &git2::Repository, staged: bool) -> ToolResult {
    let head_tree = match repo.head() {
        Ok(h) => Some(h.peel_to_tree().map_err(io)?),
        Err(_) => None,
    };
    let mut opts = git2::DiffOptions::new();
    opts.include_untracked(true)
        .ignore_submodules(true)
        .max_size(DIFF_MAX_BYTES as i64)
        .recurse_untracked_dirs(true)
        .show_untracked_content(true);
    let diff = if staged {
        repo.diff_tree_to_index(head_tree.as_ref(), None, Some(&mut opts))
    } else {
        repo.diff_tree_to_workdir_with_index(head_tree.as_ref(), Some(&mut opts))
    }
    .map_err(io)?;

    let mut out = String::new();
    let mut redacted = 0usize;
    let mut truncated = false;
    for i in 0..diff.deltas().len() {
        let delta = diff.get_delta(i).unwrap();
        let touches_sensitive = [delta.old_file().path(), delta.new_file().path()]
            .iter()
            .flatten()
            .any(|p| sensitive(p));
        if touches_sensitive {
            redacted += 1;
            continue;
        }
        if let Some(mut patch) = git2::Patch::from_diff(&diff, i).map_err(io)? {
            let buf = patch.to_buf().map_err(io)?;
            let text = buf.as_str().unwrap_or("");
            if out.len() + text.len() > DIFF_MAX_BYTES {
                truncated = true;
                break;
            }
            out.push_str(text);
        }
    }
    if redacted > 0 {
        out.push_str(&format!("[{redacted} sensitive file diff(s) redacted]\n"));
    }
    if truncated {
        out.push_str("[output truncated]\n");
    }
    Ok((out, truncated))
}

fn git_log(repo: &git2::Repository, limit: usize) -> ToolResult {
    let mut walk = match repo.revwalk() {
        Ok(w) => w,
        Err(_) => return Ok((String::new(), false)),
    };
    if walk.push_head().is_err() {
        return Ok((String::new(), false)); // empty repository
    }
    let mut lines = Vec::new();
    let mut truncated = false;
    for oid in walk.take(limit + 1) {
        let oid = oid.map_err(io)?;
        if lines.len() >= limit {
            truncated = true;
            break;
        }
        let commit = repo.find_commit(oid).map_err(io)?;
        let id = oid.to_string();
        lines.push(format!("{} {}", &id[..7], commit.summary().unwrap_or("")));
    }
    let mut out = lines.join("\n");
    if truncated {
        out.push_str("\n[output truncated]");
    } else if !out.is_empty() {
        out.push('\n');
    }
    Ok((out, truncated))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn validates_known_tool_shapes() {
        assert!(validate("read_file", &json!({"path":"src/lib.rs"})));
        assert!(!validate("read_file", &json!({"path":"../secret"})));
        assert!(validate("grep", &json!({"pattern":"needle"})));
        assert!(!validate("grep", &json!({"pattern":123})));
        assert!(!validate("unknown", &json!({})));
        assert!(!validate("read_file", &json!({"path":"/etc/passwd"})));
        assert!(!validate("read_file", &json!({"path":"a","extra":1})));
        assert!(!validate("read_file", &json!({"path":"a","start_line":0})));
        assert!(!validate(
            "read_file",
            &json!({"path":"a","start_line":5,"end_line":2})
        ));
        assert!(validate(
            "read_file",
            &json!({"path":"a","start_line":2,"end_line":3})
        ));
        assert!(!validate("grep", &json!({"pattern":""})));
        assert!(!validate("glob", &json!({"pattern":"../**"})));
        assert!(validate("git_status", &json!({})));
        assert!(!validate("git_status", &json!({"x":1})));
        assert!(validate("git_diff", &json!({"staged":true})));
        assert!(!validate("git_diff", &json!({"staged":"yes"})));
        assert!(validate("git_log", &json!({"limit":5})));
        assert!(!validate("git_log", &json!({"limit":0})));
        assert!(!validate("git_log", &json!({"limit":1001})));
        assert!(!validate("git_log", &json!(null)));
        assert!(!validate("read_file", &json!({})));
    }

    #[test]
    fn definitions_are_openai_function_array() {
        let defs = definitions();
        let arr = defs.as_array().unwrap();
        assert_eq!(arr.len(), 6);
        let names: Vec<&str> = arr
            .iter()
            .map(|d| d["function"]["name"].as_str().unwrap())
            .collect();
        for want in [
            "read_file",
            "glob",
            "grep",
            "git_status",
            "git_diff",
            "git_log",
        ] {
            assert!(names.contains(&want), "missing {want}");
        }
        for d in arr {
            assert_eq!(d["type"], "function");
            assert_eq!(d["function"]["parameters"]["type"], "object");
        }
    }

    #[test]
    fn denies_sensitive_names_and_path_escape() {
        let root = tempdir().unwrap();
        fs::write(root.path().join(".env"), "TOKEN=secret").unwrap();
        fs::create_dir(root.path().join("src")).unwrap();
        fs::write(root.path().join("src/lib.rs"), "pub fn x() {}\n").unwrap();
        assert!(sensitive(Path::new(".env")));
        assert!(sensitive(Path::new("id_rsa")));
        assert!(!sensitive(Path::new("src/lib.rs")));
        assert!(
            !execute(root.path(), "read_file", &json!({"path":"../x"}))["ok"]
                .as_bool()
                .unwrap()
        );
        assert!(
            !execute(root.path(), "read_file", &json!({"path":".env"}))["ok"]
                .as_bool()
                .unwrap()
        );
        assert!(sensitive(Path::new("config/.env.production")));
        assert!(sensitive(Path::new("keys/server.pem")));
        assert!(sensitive(Path::new("a/id_ed25519")));
        assert!(sensitive(Path::new(".git/config")));
        assert!(sensitive(Path::new("secrets.yaml")));
        assert!(!sensitive(Path::new(".gitignore")));
        assert!(!sensitive(Path::new("README.md")));
        let denied = execute(root.path(), "read_file", &json!({"path":".env"}));
        assert!(!denied["error"].as_str().unwrap().is_empty());
        assert_eq!(denied["output"], serde_json::Value::Null);
    }

    #[test]
    fn reads_line_range_and_marks_truncation() {
        let root = tempdir().unwrap();
        fs::write(root.path().join("a.txt"), "a\nb\nc\nd\ne\n").unwrap();
        let r = execute(
            root.path(),
            "read_file",
            &json!({"path":"a.txt","start_line":2,"end_line":3}),
        );
        assert!(r["ok"].as_bool().unwrap());
        assert_eq!(r["output"], "b\nc\n");
        assert_eq!(r["truncated"], false);
        let big: String = (0..3000).map(|i| format!("line {i}\n")).collect();
        fs::write(root.path().join("big.txt"), big).unwrap();
        let r = execute(root.path(), "read_file", &json!({"path":"big.txt"}));
        assert!(r["ok"].as_bool().unwrap());
        assert_eq!(r["truncated"], true);
        assert!(r["output"].as_str().unwrap().contains("[output truncated]"));
    }

    #[test]
    fn rejects_binary_reads() {
        let root = tempdir().unwrap();
        fs::write(root.path().join("bin"), b"abc\0def").unwrap();
        let r = execute(root.path(), "read_file", &json!({"path":"bin"}));
        assert!(!r["ok"].as_bool().unwrap());
        assert!(r["error"].as_str().unwrap().contains("binary"));
    }

    #[test]
    fn glob_respects_gitignore_and_sensitive_files() {
        let root = tempdir().unwrap();
        fs::write(root.path().join(".gitignore"), "ignored.txt\n").unwrap();
        fs::write(root.path().join("a.rs"), "fn a(){}\n").unwrap();
        fs::write(root.path().join("ignored.txt"), "x\n").unwrap();
        fs::write(root.path().join(".env"), "K=V\n").unwrap();
        let r = execute(root.path(), "glob", &json!({"pattern":"*.rs"}));
        assert!(r["ok"].as_bool().unwrap());
        let out = r["output"].as_str().unwrap();
        assert!(out.contains("a.rs"));
        assert!(!out.contains("ignored.txt"));
        assert!(!out.contains(".env"));
        let all = execute(root.path(), "glob", &json!({"pattern":"*"}));
        let out = all["output"].as_str().unwrap();
        assert!(!out.contains("ignored.txt"));
        assert!(!out.contains(".env"));
    }

    #[test]
    fn bounds_large_read_and_grep() {
        let root = tempdir().unwrap();
        let text = "针".repeat(4096) + "\n";
        fs::write(root.path().join("a"), text.repeat(800)).unwrap();
        for (name, args) in [
            ("read_file", json!({"path":"a"})),
            ("grep", json!({"pattern":"针"})),
        ] {
            let result = execute(root.path(), name, &args);
            assert_eq!(result["truncated"], true);
            assert!(result["output"].as_str().unwrap().len() <= 256 * 1024 + 32);
            assert!(!result["output"].as_str().unwrap().contains('�'));
        }
    }

    #[test]
    fn grep_skips_ignored_and_sensitive_files() {
        let root = tempdir().unwrap();
        fs::write(root.path().join(".gitignore"), "ignored.txt\n").unwrap();
        fs::create_dir(root.path().join("src")).unwrap();
        fs::write(root.path().join("src/lib.rs"), "needle here\n").unwrap();
        fs::write(root.path().join("ignored.txt"), "needle\n").unwrap();
        fs::write(root.path().join(".env"), "needle=secret\n").unwrap();
        fs::write(root.path().join("bin.dat"), b"needle\0needle").unwrap();
        let r = execute(root.path(), "grep", &json!({"pattern":"needle"}));
        assert!(r["ok"].as_bool().unwrap());
        let out = r["output"].as_str().unwrap();
        assert!(out.contains("src/lib.rs:1:needle here"));
        assert!(!out.contains("ignored.txt"));
        assert!(!out.contains(".env"));
        assert!(!out.contains("secret"));
        let bad = execute(root.path(), "grep", &json!({"pattern":"("}));
        assert!(!bad["ok"].as_bool().unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_escape() {
        let root = tempdir().unwrap();
        let outside = tempdir().unwrap();
        fs::write(outside.path().join("secret.txt"), "outside").unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            root.path().join("link.txt"),
        )
        .unwrap();
        let r = execute(root.path(), "read_file", &json!({"path":"link.txt"}));
        assert!(!r["ok"].as_bool().unwrap());
    }

    #[test]
    fn unknown_tool_and_invalid_args_fail_cleanly() {
        let root = tempdir().unwrap();
        let r = execute(root.path(), "nope", &json!({}));
        assert!(!r["ok"].as_bool().unwrap());
        assert!(!r["error"].as_str().unwrap().is_empty());
        let r = execute(root.path(), "read_file", &json!({"path":42}));
        assert!(!r["ok"].as_bool().unwrap());
        let r = execute(root.path(), "git_status", &json!({}));
        assert!(!r["ok"].as_bool().unwrap()); // not a git repository
    }

    fn init_repo(dir: &Path) -> git2::Repository {
        let repo = git2::Repository::init(dir).unwrap();
        let mut cfg = repo.config().unwrap();
        cfg.set_str("user.name", "t").unwrap();
        cfg.set_str("user.email", "t@t").unwrap();
        repo
    }

    fn commit_all(repo: &git2::Repository, msg: &str) {
        let mut index = repo.index().unwrap();
        index
            .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let sig = repo.signature().unwrap();
        let parents: Vec<git2::Commit> =
            match repo.head().ok().and_then(|h| h.peel_to_commit().ok()) {
                Some(c) => vec![c],
                None => vec![],
            };
        let refs: Vec<&git2::Commit> = parents.iter().collect();
        repo.commit(Some("HEAD"), &sig, &sig, msg, &tree, &refs)
            .unwrap();
    }

    #[test]
    fn blocks_env_suffix_and_linked_git_directories() {
        assert!(sensitive(Path::new("prod.env")));
        assert!(sensitive(Path::new("private.p8")));
        let outside = tempdir().unwrap();
        let root = tempdir().unwrap();
        let _repo = init_repo(outside.path());
        fs::write(
            root.path().join(".git"),
            format!("gitdir: {}\n", outside.path().join(".git").display()),
        )
        .unwrap();
        assert_eq!(execute(root.path(), "git_log", &json!({}))["ok"], false);
    }

    #[test]
    fn git_status_diff_log_hide_sensitive_files() {
        let root = tempdir().unwrap();
        let repo = init_repo(root.path());
        fs::write(root.path().join("a.txt"), "one\n").unwrap();
        fs::write(root.path().join(".env"), "OLD=1\n").unwrap();
        commit_all(&repo, "init");
        fs::write(root.path().join("a.txt"), "one\ntwo\n").unwrap();
        fs::write(root.path().join(".env"), "OLD=SUPERSECRET\n").unwrap();
        fs::write(root.path().join("new.txt"), "fresh\n").unwrap();
        fs::write(root.path().join("id_rsa"), "PRIVATEKEYBODY\n").unwrap();
        for file in ["prod.env", "service.env.local", "private.ppk"] {
            fs::write(root.path().join(file), "HIDDEN_CONTENT\n").unwrap();
            assert_eq!(
                execute(root.path(), "read_file", &json!({"path":file}))["ok"],
                false
            );
        }
        let grep = execute(root.path(), "grep", &json!({"pattern":"HIDDEN_CONTENT"}));
        assert_eq!(grep["output"], "");

        let st = execute(root.path(), "git_status", &json!({}));
        assert!(st["ok"].as_bool().unwrap(), "{st}");
        let out = st["output"].as_str().unwrap();
        assert!(out.contains("a.txt"));
        assert!(out.contains("new.txt"));
        assert!(!out.contains(".env"));
        assert!(!out.contains("id_rsa"));

        let diff = execute(root.path(), "git_diff", &json!({}));
        assert!(diff["ok"].as_bool().unwrap(), "{diff}");
        let out = diff["output"].as_str().unwrap();
        assert!(out.contains("two"));
        assert!(out.contains("fresh"));
        assert!(!out.contains("SUPERSECRET"));
        assert!(!out.contains("PRIVATEKEYBODY"));
        assert!(!out.contains("HIDDEN_CONTENT"));
        assert!(!out.contains(".env"));
        assert!(!out.contains("id_rsa"));
        assert!(out.contains("redacted"));

        let mut index = repo.index().unwrap();
        index
            .add_all(["*"], git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        let staged = execute(root.path(), "git_diff", &json!({"staged":true}));
        assert!(staged["ok"].as_bool().unwrap(), "{staged}");
        assert!(!staged.to_string().contains("HIDDEN_CONTENT"));
        assert!(staged.to_string().contains("fresh"));

        let log = execute(root.path(), "git_log", &json!({"limit":1}));
        assert!(log["ok"].as_bool().unwrap(), "{log}");
        let out = log["output"].as_str().unwrap();
        assert!(out.contains("init"));
        assert_eq!(out.lines().count(), 1);
    }

    #[test]
    fn reads_and_searches_without_external_processes() {
        let root = tempdir().unwrap();
        fs::create_dir(root.path().join("src")).unwrap();
        fs::write(root.path().join("src/lib.rs"), "needle\nother\n").unwrap();
        let read = execute(root.path(), "read_file", &json!({"path":"src/lib.rs"}));
        assert!(read["ok"].as_bool().unwrap());
        assert!(read["output"].as_str().unwrap().contains("needle"));
        let found = execute(root.path(), "grep", &json!({"pattern":"needle"}));
        assert!(found["ok"].as_bool().unwrap());
        assert!(found["output"].as_str().unwrap().contains("src/lib.rs"));
    }
}
