use crate::journal::Journal;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub struct Session {
    pub id: String,
    pub dir: PathBuf,
    pub journal: Journal,
    pub history: Vec<Value>,
    pub instructions: String,
}
impl Session {
    pub fn open(cwd: &Path, resume: bool) -> Result<Self> {
        Self::open_in(
            &std::env::home_dir().context("home directory unavailable")?,
            cwd,
            resume,
        )
    }

    /// Open a known session without changing the `latest` pointer or journal.
    pub fn open_by_id(cwd: &Path, id: &str) -> Result<Self> {
        let home = std::env::home_dir().context("home directory unavailable")?;
        let cwd = cwd.canonicalize()?;
        let root = cwd
            .ancestors()
            .find(|p| p.join(".git").exists())
            .unwrap_or(&cwd);
        use sha2::{Digest, Sha256};
        let project = format!("{:x}", Sha256::digest(root.as_os_str().as_encoded_bytes()));
        let (instructions, _sources) = instructions(root, &cwd)?;
        let dir = home
            .join(".loom/code/projects")
            .join(&project)
            .join("sessions")
            .join(uuid::Uuid::parse_str(id)?.to_string());
        let id = dir
            .file_name()
            .context("invalid session id")?
            .to_string_lossy()
            .into_owned();
        let data: Value = serde_json::from_slice(&fs::read(dir.join("meta.json"))?)?;
        ensure!(
            data["id"] == id && data["project"] == project,
            "session metadata mismatch"
        );
        let (journal, history) =
            Journal::with_history(&dir.join("journal.jsonl"), id.clone(), false)?;
        ensure!(
            !history.is_empty() && history.iter().all(|e| e["run_id"] == id),
            "session journal mismatch"
        );
        Ok(Self {
            id,
            dir,
            journal,
            history,
            instructions,
        })
    }
    fn open_in(home: &Path, cwd: &Path, resume: bool) -> Result<Self> {
        use sha2::{Digest, Sha256};
        let cwd = cwd.canonicalize()?;
        let root = cwd
            .ancestors()
            .find(|p| p.join(".git").exists())
            .unwrap_or(&cwd);
        let project = format!("{:x}", Sha256::digest(root.as_os_str().as_encoded_bytes()));
        let sessions = home
            .join(".loom/code/projects")
            .join(&project)
            .join("sessions");
        let (instructions, sources) = instructions(root, &cwd)?;
        let latest = sessions.join("latest");
        let id = if resume {
            let id = fs::read_to_string(&latest).context("no previous session")?;
            uuid::Uuid::parse_str(&id)?.to_string()
        } else {
            uuid::Uuid::new_v4().to_string()
        };
        let dir = sessions.join(&id);
        let meta = dir.join("meta.json");
        if resume {
            let data: Value = serde_json::from_slice(&fs::read(meta)?)?;
            ensure!(
                data["id"] == id && data["project"] == project,
                "session metadata mismatch"
            );
        } else {
            fs::create_dir_all(&sessions)?;
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(&dir)?;
            fs::write(
                meta,
                json!({"id":id,"project":project,"created_at":chrono::Utc::now()}).to_string(),
            )?;
        }
        let (mut journal, history) =
            Journal::with_history(&dir.join("journal.jsonl"), id.clone(), !resume)?;
        if resume {
            ensure!(
                !history.is_empty() && history.iter().all(|e| e["run_id"] == id),
                "session journal mismatch"
            );
        }
        journal.append(
            "checkpoint_saved",
            json!({"data":{"sources":sources,"resumed":resume}}),
        )?;
        if !resume {
            let pointer = sessions.join(format!(".{id}.tmp"));
            fs::write(&pointer, &id)?;
            fs::rename(pointer, latest)?;
        }
        Ok(Self {
            id,
            dir,
            journal,
            history,
            instructions,
        })
    }
}

fn instructions(root: &Path, cwd: &Path) -> Result<(String, Vec<String>)> {
    let dirs: Vec<_> = cwd
        .ancestors()
        .take_while(|p| p.starts_with(root))
        .collect();
    let mut sources = Vec::new();
    let mut parts = Vec::new();
    for dir in dirs.into_iter().rev() {
        for name in ["AGENTS.md", "CLAUDE.md"] {
            let path = dir.join(name);
            if !path.try_exists()? || !fs::symlink_metadata(&path)?.is_file() {
                continue;
            }
            let source = path.strip_prefix(root)?.to_string_lossy().into_owned();
            let text = fs::read_to_string(&path)?;
            parts.push(format!("[{source}]\n{text}"));
            sources.push(source);
            break;
        }
    }
    Ok((parts.join("\n\n"), sources))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn loads_root_first_preferring_agents_and_journals_sources() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("project");
        let cwd = root.join("sub");
        fs::create_dir_all(root.join(".git"))?;
        fs::create_dir(&cwd)?;
        fs::write(root.join("AGENTS.md"), "root rule")?;
        fs::write(root.join("CLAUDE.md"), "ignored")?;
        fs::write(cwd.join("CLAUDE.md"), "child rule")?;
        let session = Session::open_in(tmp.path(), &cwd, false)?;
        let text = session.instructions;
        assert!(text.find("root rule").unwrap() < text.find("child rule").unwrap());
        assert!(!text.contains("ignored"));
        let line = fs::read_to_string(session.dir.join("journal.jsonl"))?;
        assert!(
            line.contains("AGENTS.md")
                && line.contains("CLAUDE.md")
                && !line.contains("child rule")
        );
        Ok(())
    }
    #[test]
    fn resume_restores_verified_events_and_rejects_corruption() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let open = |resume| Session::open_in(tmp.path(), tmp.path(), resume);
        assert!(open(true).is_err());
        let mut first = open(false)?;
        let dir = first.dir.clone();
        assert!(dir.join("meta.json").is_file());
        first
            .journal
            .append("model_completed", json!({"output":"hello"}))?;
        drop(first);
        let resumed = open(true)?;
        assert_eq!(resumed.dir, dir);
        assert_eq!(resumed.history.last().unwrap()["output"], "hello");
        drop(resumed);
        fs::write(dir.join("journal.jsonl"), "{}\n")?;
        assert!(open(true).is_err());
        Ok(())
    }
}
