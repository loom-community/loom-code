//! Serialized, approval-gated mutations. Never call these without an authorization check.
use crate::tools;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
};

pub fn mutating(name: &str) -> bool {
    matches!(
        name,
        "edit_file" | "write_file" | "apply_patch" | "run_command" | "git_commit"
    )
}

fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && !path.chars().any(char::is_control)
        && !path.split('/').any(|s| s.is_empty() || s == ".")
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
    if fs::symlink_metadata(path).is_ok_and(|m| !m.is_file() || m.len() > 8 * 1024 * 1024) {
        return Err("not a regular file or too large".into());
    }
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
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp).map_err(|e| e.to_string())?;
        if let Ok(meta) = fs::metadata(path) {
            file.set_permissions(meta.permissions())
                .map_err(|e| e.to_string())?;
        }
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
    let prepared = prepare(root, name, args)?;
    fs::create_dir_all(store).map_err(|e| e.to_string())?;
    if !fs::symlink_metadata(store).is_ok_and(|m| m.is_dir()) {
        return Err("invalid snapshot store".into());
    }
    let mut snapshots = Vec::new();
    for (rel, _path, before, next) in &prepared {
        if let Some(data) = before {
            let hash = digest(data);
            let dest = store.join(&hash);
            match bytes(&dest)? {
                Some(stored) if stored != *data => return Err("corrupt snapshot".into()),
                Some(_) => (),
                None => atomic_write(&dest, data)?,
            }
        }
        snapshots.push(Snapshot {
            path: rel.clone(),
            before: before.clone(),
            after_hash: digest(next.as_bytes()),
        });
        // Validate all paths and snapshots before any write. Recheck symlink before mutation.
    }
    for (index, (rel, _, before, next)) in prepared.iter().enumerate() {
        let result = (|| {
            let path = confined(root, rel, true)?;
            if bytes(&path)? != *before {
                return Err("file changed before mutation".into());
            }
            atomic_write(&path, next.as_bytes())
        })();
        if let Err(e) = result {
            let mut failures = Vec::new();
            for snapshot in snapshots[..index].iter().rev() {
                let rollback = (|| {
                    let path = confined(root, &snapshot.path, true)?;
                    if bytes(&path)?.as_deref().map(digest).as_ref() != Some(&snapshot.after_hash) {
                        return Err("file changed during rollback".into());
                    }
                    match &snapshot.before {
                        Some(b) => atomic_write(&path, b),
                        None => fs::remove_file(path).map_err(|e| e.to_string()),
                    }
                })();
                if let Err(error) = rollback {
                    failures.push(error);
                }
            }
            return Err(if failures.is_empty() {
                e
            } else {
                format!("{e}; rollback failed: {}", failures.join("; "))
            });
        }
    }
    let summary: Vec<_> = snapshots.iter().map(|s| json!({"path":s.path,"before":s.before.as_ref().map(|b| digest(b)),"after":s.after_hash})).collect();
    Ok((
        json!({"ok":true,"output":summary,"error":null,"truncated":false}),
        snapshots,
    ))
}

type Prepared = (String, PathBuf, Option<Vec<u8>>, String);
fn prepare(root: &Path, name: &str, args: &Value) -> Result<Vec<Prepared>, String> {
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
            .any(|(prior, _, _, _): &Prepared| Path::new(prior) == Path::new(&rel))
        {
            return Err("duplicate path".into());
        }
        let path = confined(root, &rel, name == "write_file")?;
        let before = bytes(&path)?;
        let current = match &before {
            Some(b) => std::str::from_utf8(b).map_err(|_| "binary file refused")?,
            None => "",
        };
        let next = match old {
            Some(old) => {
                if name == "apply_patch" && current != old {
                    return Err("complete-file patch does not match entire file".into());
                }
                if old.is_empty()
                    || !current.contains(&old)
                    || current.find(&old) != current.rfind(&old)
                {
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
        if next.len() > 8 * 1024 * 1024 || current.contains('\0') || next.contains('\0') {
            return Err("binary file or oversized content refused".into());
        }
        prepared.push((rel, path, before, next));
    }
    if prepared.is_empty() {
        return Err("empty patch".into());
    }
    Ok(prepared)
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
    let mut lines = patch.lines();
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
        let (mut old_seen, mut new_seen) = (0usize, 0usize);
        while old_seen < old_count || new_seen < new_count {
            let line = lines.next().ok_or("truncated patch hunk")?;
            let body = line.get(1..).ok_or("invalid patch hunk")?;
            match line.as_bytes().first() {
                Some(b'-') => {
                    old.push_str(body);
                    old.push('\n');
                    old_seen += 1;
                }
                Some(b'+') => {
                    new.push_str(body);
                    new.push('\n');
                    new_seen += 1;
                }
                Some(b' ') => {
                    old.push_str(body);
                    old.push('\n');
                    old_seen += 1;
                    new.push_str(body);
                    new.push('\n');
                    new_seen += 1;
                }
                _ => return Err("invalid patch hunk".into()),
            }
            if old_seen > old_count || new_seen > new_count {
                return Err("patch hunk count mismatch".into());
            }
        }
        if old.is_empty() {
            return Err("empty old content".into());
        }
        out.push((rel.into(), Some(old), new));
    }
    Ok(out)
}

/// Render a bounded, human-readable preview of a mutating call without writing anything.
pub fn preview(root: &Path, name: &str, args: &Value) -> Result<String, String> {
    if !validate(name, args) {
        return Err("invalid arguments".into());
    }
    if name == "run_command" {
        root.canonicalize().map_err(|e| e.to_string())?;
        return Ok(bounded(&format!(
            "argv: {}\ncwd: {}\ntimeout: {}s",
            args["argv"],
            args["cwd"].as_str().unwrap_or("."),
            args["timeout_s"].as_u64().unwrap_or(10)
        )));
    }
    if name == "git_commit" {
        let repo = repository(root)?;
        let index = repo.index().map_err(|e| e.to_string())?;
        validate_index(&index)?;
        let head = repo.head().ok().and_then(|h| h.peel_to_tree().ok());
        let diff = repo
            .diff_tree_to_index(head.as_ref(), Some(&index), None)
            .map_err(|e| e.to_string())?;
        if diff.deltas().len() == 0 {
            return Err("no staged changes".into());
        }
        let mut output = format!(
            "Commit message: {}\nStaged changes:\n",
            args["message"].as_str().unwrap()
        );
        diff.print(git2::DiffFormat::Patch, |_, _, line| {
            if output.len() < PREVIEW_LIMIT {
                if matches!(line.origin(), '+' | '-' | ' ') {
                    output.push(line.origin());
                }
                output.push_str(&bounded(&String::from_utf8_lossy(line.content())));
            }
            true
        })
        .map_err(|e| e.to_string())?;
        return Ok(bounded(&output));
    }
    let prepared = prepare(root, name, args)?;
    let mut output = String::new();
    for (rel, _, before, next) in prepared {
        let mut patch = git2::Patch::from_buffers(
            before.as_deref().unwrap_or_default(),
            Some(Path::new(&rel)),
            next.as_bytes(),
            Some(Path::new(&rel)),
            None,
        )
        .map_err(|e| e.to_string())?;
        patch
            .print(&mut |_, _, line| {
                if output.len() < PREVIEW_LIMIT {
                    if matches!(line.origin(), '+' | '-' | ' ') {
                        output.push(line.origin());
                    }
                    output.push_str(&bounded(&String::from_utf8_lossy(line.content())));
                }
                true
            })
            .map_err(|e| e.to_string())?;
    }
    Ok(bounded(&output))
}

const PREVIEW_LIMIT: usize = 64 * 1024;
fn bounded(text: &str) -> String {
    let mut output = String::new();
    for c in text.chars() {
        if output.len() + c.len_utf8() > PREVIEW_LIMIT - 32 {
            output.push_str("\n[preview truncated]\n");
            break;
        }
        if c == '\n' || c == '\t' || !c.is_control() {
            output.push(c);
        } else {
            output.push('�');
        }
    }
    output
}

fn valid_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Validate every journal record and every referenced content-addressed blob.
pub fn restore(store: &Path, records: &Value) -> Result<Vec<Snapshot>, String> {
    let items = records
        .as_array()
        .filter(|a| !a.is_empty())
        .ok_or("empty or invalid snapshot records")?;
    let mut snapshots: Vec<Snapshot> = Vec::new();
    for item in items {
        let path = item["path"]
            .as_str()
            .filter(|p| valid_path(p))
            .ok_or("invalid snapshot path")?;
        if snapshots
            .iter()
            .any(|s| Path::new(&s.path) == Path::new(path))
        {
            return Err("duplicate snapshot path".into());
        }
        let after_hash = item["after_hash"]
            .as_str()
            .filter(|h| valid_hash(h))
            .ok_or("invalid after hash")?;
        let before = match item.get("before_hash") {
            Some(Value::Null) => None,
            Some(Value::String(hash)) if valid_hash(hash) => {
                let path = store.join(hash);
                if !fs::symlink_metadata(&path)
                    .map_err(|e| e.to_string())?
                    .file_type()
                    .is_file()
                {
                    return Err("snapshot is not a regular file".into());
                }
                let data = bytes(&path)?.ok_or("missing snapshot")?;
                if digest(&data) != *hash {
                    return Err("snapshot hash mismatch".into());
                }
                Some(data)
            }
            _ => return Err("invalid before hash".into()),
        };
        snapshots.push(Snapshot {
            path: path.into(),
            before,
            after_hash: after_hash.into(),
        });
    }
    Ok(snapshots)
}

mod command;
use command::command;
pub use command::{command_class, sandbox_status};

fn repository(root: &Path) -> Result<git2::Repository, String> {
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
    Ok(repo)
}

fn validate_index(index: &git2::Index) -> Result<(), String> {
    if index.has_conflicts() {
        return Err("index has conflicts".into());
    }
    for entry in index.iter() {
        let path = std::str::from_utf8(&entry.path).map_err(|_| "non UTF-8 staged path")?;
        if !valid_path(path) {
            return Err("sensitive or invalid staged path".into());
        }
    }
    Ok(())
}

fn commit(root: &Path, args: &Value) -> Result<Value, String> {
    let repo = repository(root)?;
    let mut index = repo.index().map_err(|e| e.to_string())?;
    validate_index(&index)?;
    let head_tree = repo.head().ok().and_then(|h| h.peel_to_tree().ok());
    let diff = repo
        .diff_tree_to_index(head_tree.as_ref(), Some(&index), None)
        .map_err(|e| e.to_string())?;
    if diff.deltas().len() == 0 {
        return Err("no staged changes".into());
    }
    let tree_id = index.write_tree().map_err(|e| e.to_string())?;
    let tree = repo.find_tree(tree_id).map_err(|e| e.to_string())?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    fn setup() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
        let dir = tempdir().unwrap();
        let root = dir.path().join("root");
        let store = dir.path().join("store");
        fs::create_dir_all(&root).unwrap();
        (dir, root, store)
    }

    fn patch_one(rel: &str, old: &str, new: &str) -> String {
        let oc = old.lines().count();
        let nc = new.lines().count();
        let mut s = format!("--- a/{rel}\n+++ b/{rel}\n@@ -1,{oc} +1,{nc} @@\n");
        for l in old.lines() {
            s.push_str(&format!("-{l}\n"));
        }
        for l in new.lines() {
            s.push_str(&format!("+{l}\n"));
        }
        s
    }

    #[test]
    fn reject_overlapping_matches() {
        let (_d, root, store) = setup();
        fs::write(root.join("a"), "aaa").unwrap();
        assert!(
            execute(
                &root,
                &store,
                "edit_file",
                &json!({"path":"a","old":"aa","new":"b"})
            )
            .is_err()
        );
    }

    #[test]
    fn patch_requires_entire_file_and_rejects_aliases() {
        let (_d, root, store) = setup();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("src/a"), "a\nb\n").unwrap();
        let partial = patch_one("src/a", "a\n", "c\n");
        let aliases = patch_one("src/a", "a\nb\n", "c\n") + &patch_one("src/./a", "a\nb\n", "d\n");
        for patch in [partial, aliases] {
            let args = json!({"patch":patch});
            assert!(preview(&root, "apply_patch", &args).is_err());
            assert!(execute(&root, &store, "apply_patch", &args).is_err());
        }
        assert_eq!(fs::read(root.join("src/a")).unwrap(), b"a\nb\n");
    }

    #[test]
    fn reject_corrupt_store_before_mutation() {
        let (_d, root, store) = setup();
        fs::create_dir(&store).unwrap();
        fs::write(root.join("a"), "old").unwrap();
        fs::write(store.join(digest(b"old")), "wrong").unwrap();
        assert!(
            execute(
                &root,
                &store,
                "edit_file",
                &json!({"path":"a","old":"old","new":"new"})
            )
            .is_err()
        );
        assert_eq!(fs::read(root.join("a")).unwrap(), b"old");
    }

    #[test]
    fn edit_requires_unique_match() {
        let (_d, root, store) = setup();
        fs::write(root.join("a.txt"), "x x x").unwrap();
        let args = json!({"path":"a.txt","old":"x","new":"y"});
        assert!(execute(&root, &store, "edit_file", &args).is_err());
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "x x x");
    }

    #[test]
    fn write_file_needs_overwrite_flag() {
        let (_d, root, store) = setup();
        fs::write(root.join("a.txt"), "old").unwrap();
        let args = json!({"path":"a.txt","content":"new","overwrite":false});
        assert!(execute(&root, &store, "write_file", &args).is_err());
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "old");
    }

    #[test]
    fn patch_applies_multiple_files() {
        let (_d, root, store) = setup();
        fs::write(root.join("a.txt"), "a1\n").unwrap();
        fs::write(root.join("b.txt"), "b1\n").unwrap();
        let patch = format!(
            "{}{}",
            patch_one("a.txt", "a1\n", "a2\n"),
            patch_one("b.txt", "b1\n", "b2\n")
        );
        let (out, snaps) = execute(&root, &store, "apply_patch", &json!({"patch":patch})).unwrap();
        assert_eq!(out["ok"], true);
        assert_eq!(snaps.len(), 2);
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "a2\n");
        assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "b2\n");
    }

    #[test]
    fn patch_rejects_mismatched_header() {
        let (_d, root, store) = setup();
        fs::write(root.join("a.txt"), "a1\n").unwrap();
        let patch = "--- a/a.txt\n+++ b/other.txt\n@@ -1,1 +1,1 @@\n-a1\n+a2\n";
        assert!(execute(&root, &store, "apply_patch", &json!({"patch":patch})).is_err());
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "a1\n");
    }

    #[test]
    fn patch_rejects_duplicate_path() {
        let (_d, root, store) = setup();
        fs::write(root.join("a.txt"), "a1\n").unwrap();
        let one = patch_one("a.txt", "a1\n", "a2\n");
        let patch = format!("{one}{one}");
        assert!(execute(&root, &store, "apply_patch", &json!({"patch":patch})).is_err());
    }

    #[test]
    fn patch_rejects_count_mismatch() {
        let (_d, root, store) = setup();
        fs::write(root.join("a.txt"), "a1\n").unwrap();
        let patch = "--- a/a.txt\n+++ b/a.txt\n@@ -1,5 +1,1 @@\n-a1\n+a2\n";
        assert!(execute(&root, &store, "apply_patch", &json!({"patch":patch})).is_err());
    }

    #[test]
    fn patch_empty_line_does_not_panic() {
        let (_d, root, store) = setup();
        fs::write(root.join("a.txt"), "a1\n").unwrap();
        // A bare empty line inside the hunk must be rejected, not panic via split_at.
        let patch = "--- a/a.txt\n+++ b/a.txt\n@@ -1,1 +1,1 @@\n\n+a2\n";
        let res = std::panic::catch_unwind(|| {
            execute(&root, &store, "apply_patch", &json!({"patch":patch}))
        });
        assert!(res.is_ok(), "must not panic");
        assert!(res.unwrap().is_err());
    }

    #[test]
    fn patch_non_ascii_prefix_does_not_panic() {
        let (_d, root, store) = setup();
        fs::write(root.join("a.txt"), "a1\n").unwrap();
        let patch = "--- a/a.txt\n+++ b/a.txt\n@@ -1,1 +1,1 @@\n\u{00e9}bad\n+a2\n";
        let res = std::panic::catch_unwind(|| {
            execute(&root, &store, "apply_patch", &json!({"patch":patch}))
        });
        assert!(res.is_ok(), "must not panic");
        assert!(res.unwrap().is_err());
    }

    #[test]
    fn patch_deletion_line_starting_with_dashes() {
        let (_d, root, store) = setup();
        // Old content contains a line "-- separator" whose diff form is "--- separator".
        fs::write(root.join("a.txt"), "-- separator\nkeep\n").unwrap();
        let patch = "--- a/a.txt\n+++ b/a.txt\n@@ -1,2 +1,1 @@\n--- separator\n keep\n";
        let (_out, _snaps) =
            execute(&root, &store, "apply_patch", &json!({"patch":patch})).unwrap();
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "keep\n");
    }

    #[test]
    fn patch_truncated_hunk_rejected() {
        let (_d, root, store) = setup();
        fs::write(root.join("a.txt"), "a1\n").unwrap();
        let patch = "--- a/a.txt\n+++ b/a.txt\n@@ -1,2 +1,1 @@\n-a1\n";
        assert!(execute(&root, &store, "apply_patch", &json!({"patch":patch})).is_err());
    }

    #[test]
    fn patch_atomic_on_second_file_failure() {
        let (_d, root, store) = setup();
        fs::write(root.join("a.txt"), "a1\n").unwrap();
        fs::write(root.join("b.txt"), "different\n").unwrap();
        // First file valid, second file's old content does not match -> nothing written.
        let patch = format!(
            "{}{}",
            patch_one("a.txt", "a1\n", "a2\n"),
            patch_one("b.txt", "b1\n", "b2\n")
        );
        assert!(execute(&root, &store, "apply_patch", &json!({"patch":patch})).is_err());
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "a1\n");
        assert_eq!(
            fs::read_to_string(root.join("b.txt")).unwrap(),
            "different\n"
        );
    }

    #[test]
    fn patch_sensitive_path_rejected_without_partial_write() {
        let (_d, root, store) = setup();
        fs::write(root.join("a.txt"), "a1\n").unwrap();
        let patch = format!(
            "{}{}",
            patch_one("a.txt", "a1\n", "a2\n"),
            patch_one(".env", "x\n", "y\n")
        );
        assert!(execute(&root, &store, "apply_patch", &json!({"patch":patch})).is_err());
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "a1\n");
    }

    #[cfg(unix)]
    #[test]
    fn edit_preserves_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let (_d, root, store) = setup();
        let p = root.join("script.sh");
        fs::write(&p, "echo hi\n").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        execute(
            &root,
            &store,
            "edit_file",
            &json!({"path":"script.sh","old":"hi","new":"bye"}),
        )
        .unwrap();
        let mode = fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755, "executable bit must survive atomic rewrite");
    }

    fn init_repo(root: &Path) -> git2::Repository {
        let repo = git2::Repository::init(root).unwrap();
        let mut cfg = repo.config().unwrap();
        cfg.set_str("user.name", "Test").unwrap();
        cfg.set_str("user.email", "test@example.com").unwrap();
        repo
    }

    #[test]
    fn commit_rejects_empty_staged_initial() {
        let (_d, root, store) = setup();
        let _repo = init_repo(&root);
        let res = execute(&root, &store, "git_commit", &json!({"message":"init"}));
        assert!(res.is_err(), "empty index must not produce an empty commit");
    }

    #[test]
    fn commit_rejects_recursive_sensitive_staged() {
        let (_d, root, store) = setup();
        let repo = init_repo(&root);
        fs::create_dir_all(root.join("nested/deep")).unwrap();
        fs::write(root.join("nested/deep/.env"), "SECRET=1").unwrap();
        fs::write(root.join("ok.txt"), "fine").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("nested/deep/.env")).unwrap();
        index.add_path(Path::new("ok.txt")).unwrap();
        index.write().unwrap();
        let res = execute(&root, &store, "git_commit", &json!({"message":"add"}));
        assert!(res.is_err(), "nested sensitive staged file must be refused");
    }

    #[test]
    fn commit_rejects_no_staged_changes() {
        let (_d, root, store) = setup();
        let repo = init_repo(&root);
        fs::write(root.join("a.txt"), "a").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("a.txt")).unwrap();
        index.write().unwrap();
        execute(&root, &store, "git_commit", &json!({"message":"first"})).unwrap();
        let res = execute(&root, &store, "git_commit", &json!({"message":"second"}));
        assert!(res.is_err());
    }

    #[test]
    fn restore_loads_valid_records() {
        let (_d, root, store) = setup();
        fs::create_dir_all(&store).unwrap();
        let before = b"old\n".to_vec();
        let bh = digest(&before);
        fs::write(store.join(&bh), &before).unwrap();
        let ah = digest(b"new\n");
        let records = json!([{"path":"a.txt","before_hash":bh,"after_hash":ah}]);
        let snaps = restore(&store, &records).unwrap();
        assert_eq!(snaps.len(), 1);
        assert_eq!(snaps[0].path, "a.txt");
        assert_eq!(snaps[0].before.as_deref(), Some(before.as_slice()));
        assert_eq!(snaps[0].after_hash, ah);
        let _ = root;
    }

    #[test]
    fn restore_null_before_hash_means_new_file() {
        let (_d, _root, store) = setup();
        fs::create_dir_all(&store).unwrap();
        let ah = digest(b"new\n");
        let records = json!([{"path":"a.txt","before_hash":null,"after_hash":ah}]);
        let snaps = restore(&store, &records).unwrap();
        assert!(snaps[0].before.is_none());
    }

    #[test]
    fn restore_rejects_corrupt_blob() {
        let (_d, _root, store) = setup();
        fs::create_dir_all(&store).unwrap();
        let bh = digest(b"old\n");
        fs::write(store.join(&bh), b"tampered").unwrap();
        let records = json!([{"path":"a.txt","before_hash":bh,"after_hash":digest(b"new\n")}]);
        assert!(restore(&store, &records).is_err());
    }

    #[test]
    fn restore_rejects_bad_hash_format() {
        let (_d, _root, store) = setup();
        let records = json!([{"path":"a.txt","before_hash":"zz","after_hash":"short"}]);
        assert!(restore(&store, &records).is_err());
    }

    #[test]
    fn restore_rejects_invalid_path() {
        let (_d, _root, store) = setup();
        let records = json!([{"path":"../escape","before_hash":null,"after_hash":digest(b"x")}]);
        assert!(restore(&store, &records).is_err());
    }

    #[test]
    fn restore_rejects_non_array_and_empty() {
        let (_d, _root, store) = setup();
        assert!(restore(&store, &json!({})).is_err());
        assert!(restore(&store, &json!([])).is_err());
    }

    #[test]
    fn preview_rejects_invalid_args() {
        let (_d, root, _store) = setup();
        assert!(preview(&root, "edit_file", &json!({"path":"a.txt"})).is_err());
        assert!(preview(&root, "bogus", &json!({})).is_err());
    }

    #[test]
    fn preview_edit_shows_diff_without_writing() {
        let (_d, root, store) = setup();
        fs::write(root.join("a.txt"), "hello\n").unwrap();
        let args = json!({"path":"a.txt","old":"hello","new":"world"});
        let text = preview(&root, "edit_file", &args).unwrap();
        assert!(text.contains("-hello"), "diff should show removal: {text}");
        assert!(text.contains("+world"), "diff should show addition: {text}");
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "hello\n");
        assert!(!store.exists(), "preview must not create snapshot store");
    }

    #[test]
    fn preview_command_shows_argv() {
        let (_d, root, _store) = setup();
        let args = json!({"argv":["cargo","test"],"cwd":".","timeout_s":10});
        let text = preview(&root, "run_command", &args).unwrap();
        assert!(text.contains("cargo"), "argv must be shown: {text}");
        assert!(text.contains("test"), "argv must be shown: {text}");
    }

    #[test]
    fn preview_commit_shows_staged() {
        let (_d, root, store) = setup();
        let repo = init_repo(&root);
        fs::write(root.join("a.txt"), "staged content\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("a.txt")).unwrap();
        index.write().unwrap();
        let text = preview(&root, "git_commit", &json!({"message":"add a"})).unwrap();
        assert!(
            text.contains("staged content"),
            "staged diff must be shown: {text}"
        );
        // No commit should have been created.
        assert!(repo.head().is_err());
        let _ = store;
    }

    #[test]
    fn preview_is_bounded() {
        let (_d, root, _store) = setup();
        let big = "x".repeat(2 * 1024 * 1024);
        fs::write(root.join("a.txt"), "small\n").unwrap();
        let args = json!({"path":"a.txt","content":big,"overwrite":true});
        let text = preview(&root, "write_file", &args).unwrap();
        assert!(
            text.len() <= 128 * 1024,
            "preview must be bounded, got {} bytes",
            text.len()
        );
    }
}
