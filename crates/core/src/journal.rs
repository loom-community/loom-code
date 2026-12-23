use crate::canonical::{canonical_hash, canonical_json};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use regex::Regex;
use serde_json::{Value, json};
use std::{
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Write},
    path::Path,
    sync::LazyLock,
};

/// Check the portable schema independently of this writer's hash-chain extension.
pub fn validate_event(event: &Value) -> Result<()> {
    let fields = event.as_object().context("expected event object")?;
    let kind = event["kind"].as_str().context("expected kind")?;
    let required: &[&str] = match kind {
        "run_started"
        | "run_finished"
        | "model_requested"
        | "model_completed"
        | "checkpoint_saved"
        | "fork"
        | "error"
        | "plan_approved"
        | "plan_proposed"
        | "plan_deviation"
        | "subagent_budget_allocated"
        | "subagent_budget_settled"
        | "subagent_budget_released" => &[],
        "tool_intent" => &["call_id", "name", "args", "args_hash"],
        "tool_outcome" => &["call_id", "output"],
        "approval_pending" | "approval_resolved" => &["approval_id", "call_id", "args_hash"],
        "budget_reserved" | "budget_settled" | "budget_released" | "budget_exceeded" => {
            &["resource", "amount"]
        }
        "rollback_started" | "rollback_completed" => &["target_seq"],
        _ => anyhow::bail!("unknown journal kind"),
    };
    for key in ["seq", "run_id", "timestamp"].iter().chain(required) {
        ensure!(fields.contains_key(*key), "missing {key}")
    }
    let nonnegative = |v: &Value| v.as_f64().is_some_and(|n| n >= 0.0);
    for (key, v) in fields {
        let valid = match key.as_str() {
            "seq" | "target_seq" => v.is_u64(),
            "run_id" => v.as_str().is_some_and(|s| !s.is_empty()),
            "timestamp" => v
                .as_str()
                .is_some_and(|s| DateTime::parse_from_rfc3339(s).is_ok()),
            "kind" | "output" => true,
            "name" | "reason" | "call_id" | "approval_id" => v.is_string(),
            "plan_id" | "path" => v.as_str().is_some_and(|s| !s.is_empty()),
            "args" | "data" => v.is_object(),
            "args_hash" => v.as_str().is_some_and(|s| {
                s.len() == 64
                    && s.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            }),
            "decision" => matches!(
                v.as_str(),
                Some("allow" | "deny" | "require_approval" | "approved" | "rejected")
            ),
            "resource" => matches!(
                v.as_str(),
                Some("steps" | "tokens" | "cost" | "wall_s" | "per_tool")
            ),
            "amount" => nonnegative(v),
            "usage" => v
                .as_object()
                .is_some_and(|usage| usage.values().all(nonnegative)),
            _ => false,
        };
        ensure!(valid, "invalid journal field: {key}");
    }
    Ok(())
}

pub fn verify(path: impl AsRef<Path>) -> Result<Vec<Value>> {
    read_chain(&File::open(path)?)
}

fn read_chain(file: &File) -> Result<Vec<Value>> {
    let mut reader = BufReader::new(file);
    let mut history = Vec::<Value>::new();
    let mut line = String::new();
    let mut previous = Value::Null;
    while reader.read_line(&mut line)? != 0 {
        let seq = history.len();
        ensure!(line.ends_with('\n'), "incomplete journal at {seq}");
        let mut event: Value = serde_json::from_str(&line)?;
        validate_event(&event)?;
        ensure!(
            event["seq"] == seq && event["data"]["prev_hash"] == previous,
            "broken journal link at {seq}"
        );
        let hash = event["data"]
            .as_object_mut()
            .and_then(|m| m.remove("hash"))
            .context("missing journal hash")?;
        ensure!(
            hash == canonical_hash(&event),
            "journal hash mismatch at {seq}"
        );
        previous = hash;
        event["data"]["hash"] = previous.clone();
        history.push(event);
        line.clear();
    }
    Ok(history)
}

fn redact(v: &mut Value, secrets: &[String]) {
    static KEY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:api[_-]?key|password|authorization|secret|(?:^|[_-])token|private[_-]?key|cookie)$").unwrap()
    });
    static TEXT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)(?:bearer\s+[^\s,;"']+|sk-[a-z0-9_-]{8,}|(?:api[_-]?key|token|password|secret|authorization)["']?\s*[:=]\s*(?:(?:bearer|basic)\s+)?(?:"[^"]*"|'[^']*'|[^\s,;]+))"#).unwrap()
    });
    match v {
        Value::Object(map) => {
            for (k, mut value) in std::mem::take(map) {
                if KEY.is_match(&k) {
                    value = json!("[REDACTED]")
                } else {
                    redact(&mut value, secrets)
                }
                let mut key = k;
                for secret in secrets {
                    key = key.replace(secret, "[REDACTED]");
                }
                map.insert(key, value);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| redact(item, secrets)),
        Value::String(text) => {
            for secret in secrets {
                *text = text.replace(secret, "[REDACTED]");
            }
            *text = TEXT.replace_all(text, "[REDACTED]").into_owned();
        }
        _ => {}
    }
}

pub struct Journal {
    file: File,
    run_id: String,
    seq: usize,
    previous: Value,
    secrets: Vec<String>,
}
impl Journal {
    pub fn open(path: impl AsRef<Path>, run_id: impl Into<String>) -> Result<Self> {
        Ok(Self::with_history(path.as_ref(), run_id.into(), true)?.0)
    }
    pub(crate) fn with_history(
        path: &Path,
        run_id: String,
        create: bool,
    ) -> Result<(Self, Vec<Value>)> {
        ensure!(!run_id.is_empty(), "empty run id");
        let mut opts = OpenOptions::new();
        opts.append(true).read(true).create(create);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts.open(path)?;
        file.try_lock()
            .context("cannot acquire journal write lock")?;
        let history = read_chain(&file)?;
        let previous = history
            .last()
            .map(|e| e["data"]["hash"].clone())
            .unwrap_or_default();
        Ok((
            Self {
                file,
                run_id,
                seq: history.len(),
                previous,
                secrets: Vec::new(),
            },
            history,
        ))
    }
    pub fn next_seq(&self) -> u64 {
        self.seq as u64
    }
    pub fn add_secret(&mut self, secret: &str) {
        if !secret.is_empty() {
            self.secrets.push(secret.to_owned())
        }
    }
    pub fn append(&mut self, kind: &str, mut event: Value) -> Result<Value> {
        let fields = event.as_object_mut().context("expected event fields")?;
        for key in ["kind", "seq", "run_id", "timestamp"] {
            ensure!(!fields.contains_key(key), "reserved field: {key}");
        }
        let data = fields
            .entry("data")
            .or_insert_with(|| json!({}))
            .as_object()
            .context("invalid data")?;
        ensure!(
            !data.contains_key("prev_hash") && !data.contains_key("hash"),
            "reserved chain fields"
        );
        redact(&mut event, &self.secrets);
        event["seq"] = json!(self.seq);
        event["kind"] = json!(kind);
        event["run_id"] = json!(self.run_id);
        event["timestamp"] = json!(Utc::now().to_rfc3339());
        event["data"]["prev_hash"] = self.previous.clone();
        validate_event(&event)?;
        event["data"]["hash"] = json!(canonical_hash(&event));
        let mut line = canonical_json(&event);
        line.push('\n');
        self.file.write_all(line.as_bytes())?;
        self.file.sync_data()?;
        self.seq += 1;
        self.previous = event["data"]["hash"].clone();
        Ok(event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn chain_survives_reopen_and_detects_tampering() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("journal.jsonl");
        let start =
            Journal::open(&path, "run")?.append("run_started", json!({"data":{"task":"hello"}}))?;
        let end = Journal::open(&path, "run")?.append("run_finished", json!({}))?;
        assert_eq!(end["seq"], 1);
        assert_eq!(end["data"]["prev_hash"], start["data"]["hash"]);
        assert_eq!(verify(&path)?, vec![start, end]);
        fs::write(&path, fs::read_to_string(&path)?.replace("hello", "bye"))?;
        assert!(verify(&path).is_err());
        assert!(Journal::open(&path, "run").is_err());
        Ok(())
    }

    #[test]
    fn invalid_schema_never_advances_sequence() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut j = Journal::open(dir.path().join("events"), "run")?;
        for (kind, fields) in [
            ("other", json!({})),
            ("error", json!({"extra":1})),
            ("tool_intent", json!({"name":"grep"})),
            ("budget_settled", json!({"resource":"tokens","amount":-1})),
            ("error", json!({"seq":99})),
        ] {
            assert!(j.append(kind, fields).is_err());
        }
        assert_eq!(j.append("run_started", json!({}))?["seq"], 0);
        Ok(())
    }

    #[test]
    fn secrets_removed_before_hash_and_disk_write() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("events");
        let mut j = Journal::open(&path, "run")?;
        j.add_secret("opaqueCredential");
        j.append("tool_outcome",json!({"call_id":"42","output":[{"api_key":"hiddenKey"},"opaqueCredential","Bearer hiddenBearer", "SUB2API_KEY=hiddenVariable", "ok", "Authorization: Bearer hiddenSecret"]}))?;
        let raw = fs::read_to_string(&path)?;
        assert!(!raw.contains("hidden") && !raw.contains("opaqueCredential"));
        assert_eq!(verify(&path)?[0]["output"][4], "ok");
        Ok(())
    }

    #[test]
    fn refuses_second_writer_and_partial_tail() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("events");
        let mut j = Journal::open(&path, "run")?;
        assert!(Journal::open(&path, "run").is_err());
        j.append("run_started", json!({}))?;
        drop(j);
        let bytes = fs::read(&path)?;
        fs::write(&path, &bytes[..bytes.len() - 1])?;
        assert!(verify(&path).is_err());
        Ok(())
    }

    #[test]
    fn plan_events_validate_and_roundtrip() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("events");
        let mut journal = Journal::open(&path, "run")?;
        journal.append(
            "plan_proposed",
            json!({"plan_id":"plan-1","data":{"plan":{"steps":[]}}}),
        )?;
        journal.append("plan_approved", json!({"plan_id":"plan-1"}))?;
        journal.append(
            "plan_deviation",
            json!({"plan_id":"plan-1","path":"outside.txt","decision":"deny"}),
        )?;
        drop(journal);
        assert_eq!(verify(&path)?.len(), 3);
        Ok(())
    }
}
