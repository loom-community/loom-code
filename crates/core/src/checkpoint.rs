//! Checkpoint snapshots and deterministic journal replay.
use crate::canonical::canonical_hash;
use crate::journal::{self, Journal};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CheckpointThreshold {
    /// Save after this many journal events since the previous checkpoint.
    pub event_interval: u64,
    /// Save when at least this many files have changed. Zero disables this trigger.
    pub modified_files: usize,
    /// Save when at least this many approvals are pending. Zero disables this trigger.
    pub pending_approvals: usize,
    /// Save once budget usage reaches this percentage. Zero disables this trigger.
    pub budget_percent: u8,
}

/// Return whether a checkpoint should be emitted for the current state.
pub fn should_checkpoint(
    events_since_checkpoint: u64,
    _last_checkpoint_seq: u64,
    threshold: &CheckpointThreshold,
    modified_files: usize,
    pending_approvals: usize,
    budget_percent: u8,
) -> bool {
    (threshold.event_interval > 0 && events_since_checkpoint >= threshold.event_interval)
        || (threshold.modified_files > 0 && modified_files >= threshold.modified_files)
        || (threshold.pending_approvals > 0 && pending_approvals >= threshold.pending_approvals)
        || (threshold.budget_percent > 0 && budget_percent >= threshold.budget_percent)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApprovalBinding {
    pub approval_id: String,
    pub name: String,
    pub args_hash: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CheckpointSummary {
    pub modified_files: Vec<String>,
    pub pending_approvals: Vec<ApprovalBinding>,
    pub budget_remaining: Value,
    pub binding_hash: String,
}

impl CheckpointSummary {
    pub fn new(
        modified_files: Vec<String>,
        pending_approvals: Vec<ApprovalBinding>,
        budget_remaining: Value,
    ) -> Self {
        let mut summary = Self {
            modified_files,
            pending_approvals,
            budget_remaining,
            binding_hash: String::new(),
        };
        summary.binding_hash = summary.compute_binding_hash();
        summary
    }

    pub fn compute_binding_hash(&self) -> String {
        canonical_hash(&json!({
            "modified_files": self.modified_files,
            "pending_approvals": self.pending_approvals,
            "budget_remaining": self.budget_remaining,
        }))
    }

    pub fn as_data(&self) -> Value {
        serde_json::to_value(self).expect("checkpoint summary is serializable")
    }

    pub fn validate_binding(&self) -> bool {
        self.binding_hash == self.compute_binding_hash()
    }
}

/// Append a portable checkpoint event to the journal.
pub fn save(journal: &mut Journal, summary: &CheckpointSummary) -> Result<Value> {
    ensure!(
        summary.validate_binding(),
        "checkpoint binding hash mismatch"
    );
    journal.append("checkpoint_saved", json!({"data": summary.as_data()}))
}

/// Verify and replay a journal from disk, returning its latest checkpoint state.
pub fn recover(path: impl AsRef<Path>) -> Result<ReplayState> {
    let events = journal::verify(path)?;
    replay(&events)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct ReplayState {
    pub summary: CheckpointSummary,
    pub approvals: Vec<ApprovalBinding>,
    pub last_seq: u64,
}

impl Default for CheckpointSummary {
    fn default() -> Self {
        Self::new(Vec::new(), Vec::new(), Value::Null)
    }
}

/// Replay checkpoint and approval events from a verified journal history.
pub fn replay(events: &[Value]) -> Result<ReplayState> {
    let mut state = ReplayState::default();
    for event in events {
        state.last_seq = event["seq"].as_u64().unwrap_or(state.last_seq);
        match event["kind"].as_str() {
            Some("checkpoint_saved") => {
                let data = event.get("data").context("checkpoint missing data")?;
                let candidate = data.get("summary").unwrap_or(data);
                // Session-open checkpoint events contain metadata only. They do
                // not replace a previously materialized checkpoint summary.
                if candidate.get("modified_files").is_some()
                    || candidate.get("pending_approvals").is_some()
                {
                    state.summary = serde_json::from_value(candidate.clone())?;
                    ensure!(
                        state.summary.validate_binding(),
                        "checkpoint binding hash mismatch"
                    );
                    state.approvals = state.summary.pending_approvals.clone();
                }
            }
            Some("approval_pending") => {
                let data = event.get("data").and_then(Value::as_object);
                let name = data
                    .and_then(|d| d.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let binding = ApprovalBinding {
                    approval_id: event["approval_id"].as_str().unwrap_or_default().to_owned(),
                    name,
                    args_hash: event["args_hash"].as_str().unwrap_or_default().to_owned(),
                };
                if !state
                    .approvals
                    .iter()
                    .any(|a| a.approval_id == binding.approval_id)
                {
                    state.approvals.push(binding);
                }
            }
            Some("approval_resolved") => {
                if let Some(id) = event["approval_id"].as_str() {
                    state.approvals.retain(|a| a.approval_id != id);
                }
            }
            _ => {}
        }
    }
    Ok(state)
}

/// Re-check the exact `(tool name, args hash)` identity captured by a checkpoint.
pub fn verify_approval_bindings(state: &ReplayState, current: &[(String, String)]) -> Result<bool> {
    ensure!(
        state.summary.validate_binding(),
        "checkpoint binding hash mismatch"
    );
    Ok(state.approvals.iter().all(|expected| {
        current
            .iter()
            .any(|(name, hash)| name == &expected.name && hash == &expected.args_hash)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn summary_hash_is_stable() {
        let s = CheckpointSummary::new(vec!["a".into()], vec![], json!({"tokens": 1}));
        assert!(s.validate_binding());
    }
}
