use crate::{
    journal::{self, Journal},
    session::Session,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

/// A session created by branching an existing session journal.
pub struct ForkedSession {
    pub id: String,
    pub parent_session: String,
    pub fork_seq: u64,
    pub dir: PathBuf,
    pub journal: Journal,
    pub history: Vec<Value>,
}

impl ForkedSession {
    pub fn into_session(self, instructions: String) -> Session {
        Session {
            id: self.id,
            dir: self.dir,
            journal: self.journal,
            history: self.history,
            instructions,
        }
    }
}

/// Create a child session from `parent` through the event at `fork_seq`.
///
/// The source journal is verified before it is copied. The source directory is
/// never opened for writing, and standing-grant reuse records are deliberately
/// omitted from the child journal.
pub fn fork_session(parent: &Session, fork_seq: u64) -> Result<ForkedSession> {
    let parent_journal = parent.dir.join("journal.jsonl");
    let source = journal::verify(&parent_journal)
        .with_context(|| format!("verify parent journal {}", parent_journal.display()))?;
    ensure!(!source.is_empty(), "cannot fork an empty session");
    ensure!(
        fork_seq < source.len() as u64,
        "fork sequence {} is outside parent journal",
        fork_seq
    );

    let parent_meta_path = parent.dir.join("meta.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&parent_meta_path)?)?;
    let project = meta["project"].clone();
    let child_id = loop {
        let candidate = uuid::Uuid::new_v4().to_string();
        let dir = parent
            .dir
            .parent()
            .context("parent session has no sessions directory")?
            .join(&candidate);
        if !dir.exists() {
            break (candidate, dir);
        }
    };
    let (child_id, dir) = child_id;
    fs::create_dir(&dir)?;
    meta = json!({
        "id": child_id,
        "project": project,
        "created_at": chrono::Utc::now(),
        "parent_session": parent.id,
        "fork_seq": fork_seq,
    });
    fs::write(dir.join("meta.json"), serde_json::to_vec(&meta)?)?;

    let (mut journal, mut history) =
        Journal::with_history(&dir.join("journal.jsonl"), child_id.clone(), true)?;
    let fork = journal.append(
        "fork",
        json!({"data": {
            "parent_session": parent.id,
            "child_id": child_id,
            "fork_seq": fork_seq,
        }}),
    )?;
    history.push(fork);

    for event in source.into_iter().take(fork_seq as usize + 1) {
        if event["kind"] == "approval_resolved" && event["data"]["choice"] == "standing reuse" {
            continue;
        }
        let kind = event["kind"]
            .as_str()
            .context("parent event missing kind")?
            .to_owned();
        let mut payload = event;
        if let Some(fields) = payload.as_object_mut() {
            fields.remove("kind");
            fields.remove("seq");
            fields.remove("run_id");
            fields.remove("timestamp");
            if let Some(data) = fields.get_mut("data").and_then(Value::as_object_mut) {
                data.remove("prev_hash");
                data.remove("hash");
            }
        }
        history.push(journal.append(&kind, payload)?);
    }

    let sessions = dir
        .parent()
        .context("child session has no sessions directory")?;
    let pointer = sessions.join(format!(".{child_id}.tmp"));
    fs::write(&pointer, &child_id)?;
    fs::rename(pointer, sessions.join("latest"))?;

    Ok(ForkedSession {
        id: child_id,
        parent_session: parent.id.clone(),
        fork_seq,
        dir,
        journal,
        history,
    })
}
