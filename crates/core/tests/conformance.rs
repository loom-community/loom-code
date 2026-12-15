//! Conformance runners for the vendored LOOM M0 vectors.
//!
//! Vectors are copied from the loom repository `lane/spec` branch, spec commit
//! `408dc5e`, into `conformance/` at the workspace root. Three groups run here:
//! canonical-JSON hash vectors, policy decision vectors, and the golden journal.
//! Expected values come from the frozen fixtures, never from the code under test.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use loom_code_core::policy::{self, Decision, Mode};
use loom_code_core::{canonical, journal};
use serde::Deserialize;
use serde_json::Value;

/// Spec commit the vendored vectors were copied from (loom `lane/spec`).
const SPEC_COMMIT: &str = "408dc5e";

fn vector_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance")
        .join(name)
}

fn load(name: &str) -> Result<Value> {
    let path = vector_path(name);
    let text = fs::read_to_string(&path).with_context(|| {
        format!(
            "read vendored vector {} (spec {SPEC_COMMIT})",
            path.display()
        )
    })?;
    serde_json::from_str(&text).with_context(|| format!("parse {}", path.display()))
}

// ---------------------------------------------------------------------------
// Group 1: canonical JSON / SHA-256 hash vectors
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct HashVector {
    id: String,
    input: Value,
    canonical: String,
    sha256: String,
}

#[derive(Deserialize)]
struct HashFile {
    version: u32,
    vectors: Vec<HashVector>,
}

#[test]
fn hash_vectors_match_canonical_json_and_sha256() -> Result<()> {
    let file: HashFile = serde_json::from_value(load("hash-vectors.json")?)?;
    assert_eq!(file.version, 1);
    assert_eq!(file.vectors.len(), 12, "frozen M0 hash vector count");

    for vector in &file.vectors {
        let id = &vector.id;
        let canonical = canonical::canonical_json(&vector.input);
        assert_eq!(canonical, vector.canonical, "canonical bytes for {id}");

        let hash = canonical::canonical_hash(&vector.input);
        assert_eq!(hash, vector.sha256, "canonical_hash for {id}");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Group 2: policy decision vectors
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct Action {
    kind: String,
    name: String,
    args: Value,
}

#[derive(Deserialize)]
struct PolicyVector {
    id: String,
    mode: Mode,
    action: Action,
    deny_rule: bool,
    approvals: Vec<(String, String)>,
    expected: Decision,
}

#[derive(Deserialize)]
struct PolicyFile {
    version: u32,
    vectors: Vec<PolicyVector>,
}

#[test]
fn policy_vectors_match_spec_decision_order() -> Result<()> {
    let file: PolicyFile = serde_json::from_value(load("policy-vectors.json")?)?;
    assert_eq!(file.version, 1);
    assert_eq!(file.vectors.len(), 22, "frozen M0 policy vector count");

    for vector in &file.vectors {
        let id = &vector.id;
        assert_eq!(vector.action.kind, "tool", "action kind for {id}");
        let decision = policy::decide(
            &vector.action.name,
            &vector.action.args,
            vector.mode,
            vector.deny_rule,
            &vector.approvals,
        )
        .with_context(|| format!("policy::decide for {id}"))?;
        assert_eq!(decision, vector.expected, "decision for {id}");

        // The explore convenience entry point must agree with the general
        // decision function in explore mode with no approvals.
        if vector.mode == Mode::Explore && vector.approvals.is_empty() {
            let via_explore =
                policy::explore(&vector.action.name, &vector.action.args, vector.deny_rule)
                    .with_context(|| format!("policy::explore for {id}"))?;
            assert_eq!(via_explore, vector.expected, "explore() for {id}");
        }
    }
    Ok(())
}

#[test]
fn approval_identity_binds_name_and_canonical_args_hash() -> Result<()> {
    // Same args, different key order: identity must be identical.
    let a = serde_json::json!({"side_effect": "external", "to": "a@example.test"});
    let b = serde_json::json!({"to": "a@example.test", "side_effect": "external"});
    let id_a = policy::approval_identity("send", &a)?;
    let id_b = policy::approval_identity("send", &b)?;
    assert_eq!(id_a, id_b);
    assert_eq!(
        id_a.1,
        "52e05ae078e7b6d5d6be74d83dd2664a89af04018d937898779db8d1f797d2a9"
    );

    // Any argument change (here the recipient) yields a different identity.
    let c = serde_json::json!({"side_effect": "external", "to": "b@example.test"});
    assert_ne!(policy::approval_identity("send", &c)?, id_a);
    // The action name is part of the identity.
    assert_ne!(policy::approval_identity("send2", &a)?, id_a);
    Ok(())
}

#[test]
fn deny_and_metadata_only_tighten_never_weaken() {
    // A deny rule turns allow into deny and cannot be lifted by approval.
    let args = serde_json::json!({"side_effect": "read"});
    let approval = policy::approval_identity("tool", &args).unwrap();
    let denied = policy::decide("tool", &args, Mode::Default, true, &[approval]).unwrap();
    assert_eq!(denied, Decision::Deny);

    // Tool metadata may tighten allow to require_approval, never weaken deny.
    assert_eq!(
        policy::tighten(Decision::Allow, true),
        Decision::RequireApproval
    );
    assert_eq!(policy::tighten(Decision::Allow, false), Decision::Allow);
    assert_eq!(policy::tighten(Decision::Deny, true), Decision::Deny);
    assert_eq!(policy::tighten(Decision::Deny, false), Decision::Deny);
    assert_eq!(
        policy::tighten(Decision::RequireApproval, false),
        Decision::RequireApproval
    );
}

#[test]
fn invalid_arguments_are_rejected_before_policy() {
    // args must be a JSON object.
    assert!(policy::explore("tool", &serde_json::json!([]), false).is_err());
    assert!(policy::explore("tool", &serde_json::json!("x"), false).is_err());
    // side_effect, when present, must be a string.
    let bad = serde_json::json!({"side_effect": 3});
    assert!(policy::explore("tool", &bad, false).is_err());
    // Empty action name is invalid.
    assert!(policy::explore("", &serde_json::json!({}), false).is_err());
}

// ---------------------------------------------------------------------------
// Group 3: golden journal
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct GoldenFile {
    version: u32,
    events: Vec<Value>,
    sha256: String,
}

#[test]
fn golden_journal_events_validate_and_digest_matches() -> Result<()> {
    let file: GoldenFile = serde_json::from_value(load("golden-journal.json")?)?;
    assert_eq!(file.version, 1);
    assert_eq!(file.events.len(), 11, "frozen M0 golden event count");

    let mut intent_hashes: Vec<(String, String)> = Vec::new();
    let mut run_id: Option<String> = None;

    for (index, event) in file.events.iter().enumerate() {
        let label = format!("golden event seq {index}");
        journal::validate_event(event).with_context(|| label.clone())?;

        // Sequence numbers are contiguous from zero.
        assert_eq!(event["seq"].as_u64(), Some(index as u64), "{label}: seq");
        // All events belong to one run.
        let rid = event["run_id"].as_str().context("run_id")?;
        match &run_id {
            Some(prev) => assert_eq!(prev, rid, "{label}: run_id"),
            None => run_id = Some(rid.to_string()),
        }
        // Timestamps are RFC 3339.
        let ts = event["timestamp"].as_str().context("timestamp")?;
        chrono::DateTime::parse_from_rfc3339(ts).with_context(|| format!("{label}: timestamp"))?;

        let kind = event["kind"].as_str().context("kind")?;
        if kind == "tool_intent" {
            let args = &event["args"];
            let expected = canonical::canonical_hash(args);
            assert_eq!(
                event["args_hash"].as_str(),
                Some(expected.as_str()),
                "{label}: args_hash binds canonical args"
            );
            intent_hashes.push((event["call_id"].as_str().unwrap().to_string(), expected));
        }
        if kind == "approval_pending" || kind == "approval_resolved" {
            let call_id = event["call_id"].as_str().context("call_id")?;
            let bound = intent_hashes
                .iter()
                .find(|(id, _)| id == call_id)
                .map(|(_, hash)| hash.clone())
                .with_context(|| format!("{label}: approval must bind a prior intent"))?;
            assert_eq!(
                event["args_hash"].as_str(),
                Some(bound.as_str()),
                "{label}: approval args_hash matches intent"
            );
        }
    }

    // Whole-journal digest: sha256 over the canonical JSON of the events array.
    assert_eq!(
        canonical::canonical_hash(&Value::Array(file.events)),
        file.sha256
    );
    Ok(())
}

#[test]
fn golden_journal_roundtrips_through_runtime_journal() -> Result<()> {
    let file: GoldenFile = serde_json::from_value(load("golden-journal.json")?)?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("journal.jsonl");
    let run_id = file.events[0]["run_id"].as_str().context("run_id")?;
    let mut journal = journal::Journal::open(&path, run_id)?;
    let mut records = Vec::new();

    for (index, event) in file.events.iter().enumerate() {
        let kind = event["kind"].as_str().context("kind")?;
        // Strip runtime-managed fields; append() owns seq/timestamp/run_id.
        let mut fields = event.as_object().context("event object")?.clone();
        fields.remove("kind");
        fields.remove("seq");
        fields.remove("timestamp");
        fields.remove("run_id");
        let appended = journal
            .append(kind, Value::Object(fields))
            .with_context(|| format!("append golden event {index}"))?;
        journal::validate_event(&appended)
            .with_context(|| format!("runtime event {index} validates"))?;
        assert_eq!(appended["kind"].as_str(), Some(kind), "event {index}: kind");
        assert_eq!(
            appended["seq"].as_u64(),
            Some(index as u64),
            "event {index}: seq"
        );
        assert_eq!(
            appended["run_id"].as_str(),
            Some(run_id),
            "event {index}: run_id"
        );
        if let Some(expected_hash) = event.get("args_hash") {
            assert_eq!(
                appended.get("args_hash"),
                Some(expected_hash),
                "event {index}: args_hash preserved"
            );
        }
        records.push(appended);
    }
    drop(journal);
    assert_eq!(journal::verify(&path)?, records);
    Ok(())
}
