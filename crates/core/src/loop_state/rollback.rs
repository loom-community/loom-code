//! Whole-run rollback reconstructed from the verified journal.
use crate::{journal::Journal, write_tools};
use anyhow::Result;
use serde_json::{Value, json};
use std::{collections::HashSet, path::Path};

pub(super) fn undo(
    root: &Path,
    store: &Path,
    history: &[Value],
    journal: &mut Journal,
) -> Result<Result<(), String>> {
    let completed: HashSet<u64> = history
        .iter()
        .filter(|e| e["kind"] == "rollback_completed" && e["reason"] == "completed")
        .filter_map(|e| e["target_seq"].as_u64())
        .collect();

    // verify guarantees seq == index. Ignore the open /undo and never join
    // outcomes across a run boundary, even after an interrupted session.
    let mut end = None;
    for (index, event) in history.iter().enumerate().rev() {
        match event["kind"].as_str() {
            Some("run_finished") => {
                end = Some(index);
                continue;
            }
            Some("run_started") => (),
            _ => continue,
        }
        let Some(stop) = end.take() else { continue };
        let target_seq = index as u64;
        if completed.contains(&target_seq) {
            continue;
        }
        let mut batches = Vec::new();
        for e in &history[index + 1..stop] {
            // Older clients targeted a single tool_outcome, not its run.
            if e["kind"] != "tool_outcome"
                || e["seq"]
                    .as_u64()
                    .is_some_and(|seq| completed.contains(&seq))
            {
                continue;
            }
            if let Some(records) = e["data"].get("snapshots")
                && !records.as_array().is_some_and(Vec::is_empty)
            {
                batches.push(records);
            }
        }
        if batches.is_empty() {
            continue;
        }
        journal.append("rollback_started", json!({"target_seq":target_seq}))?;
        let result = restore_run(root, store, batches);
        let fields = match &result {
            Ok(()) => json!({"target_seq":target_seq,"reason":"completed"}),
            Err(error) => json!({"target_seq":target_seq,"reason":"failed","data":{"error":error}}),
        };
        journal.append("rollback_completed", fields)?;
        return Ok(result);
    }
    Ok(Err("no recent write to undo".into()))
}

fn restore_run(root: &Path, store: &Path, batches: Vec<&Value>) -> Result<(), String> {
    let mut merged = Vec::<write_tools::Snapshot>::new();
    for records in batches {
        // Validate intermediate blobs too, before discarding their contents.
        for (index, snapshot) in write_tools::restore(store, records)?
            .into_iter()
            .enumerate()
        {
            if let Some(previous) = merged
                .iter_mut()
                .find(|s| Path::new(&s.path) == Path::new(&snapshot.path))
            {
                if records[index]["before_hash"] != previous.after_hash {
                    return Err("snapshot chain mismatch; undo refused".into());
                }
                previous.after_hash = snapshot.after_hash;
            } else {
                merged.push(snapshot);
            }
        }
    }
    write_tools::undo(root, &merged)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::verify;
    use sha2::{Digest, Sha256};
    use std::fs;

    fn write(root: &Path, journal: &mut Journal, path: &str, text: &str) -> u64 {
        let (_, snapshots) = write_tools::execute(
            root,
            &root.join("store"),
            "write_file",
            &json!({"path":path,"content":text,"overwrite":true}),
        )
        .unwrap();
        let s = &snapshots[0];
        let before = s
            .before
            .as_ref()
            .map(|b| format!("{:x}", Sha256::digest(b)));
        journal.append("tool_outcome",json!({"call_id":"c","output":{"ok":true},"data":{"snapshots":[{"path":path,"before_hash":before,"after_hash":s.after_hash}]}})).unwrap()["seq"].as_u64().unwrap()
    }

    fn attempt(root: &Path) -> Result<(), String> {
        let path = root.join("journal");
        let mut j = Journal::open(&path, "resume").unwrap();
        j.append("run_started", json!({"data":{"prompt":"/undo"}}))
            .unwrap();
        let history = verify(&path).unwrap();
        let result = undo(root, &root.join("store"), &history, &mut j).unwrap();
        let events = verify(&path).unwrap();
        if events.len() != history.len() {
            let audit = &events[history.len()..];
            assert_eq!(audit.len(), 2);
            assert_eq!(audit[0]["kind"], "rollback_started");
            assert_eq!(audit[1]["kind"], "rollback_completed");
            assert_eq!(audit[0]["target_seq"], audit[1]["target_seq"]);
            assert_eq!(
                audit[1]["reason"],
                if result.is_ok() {
                    "completed"
                } else {
                    "failed"
                }
            );
        }
        j.append("run_finished", json!({})).unwrap();
        result
    }

    #[test]
    fn resumes_whole_runs_in_reverse_with_legacy_undo() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let mut j = Journal::open(root.join("journal"), "original")?;
        j.append("run_started", json!({}))?;
        write(root, &mut j, "a", "original");
        j.append("run_finished", json!({}))?;
        let start = j.next_seq();
        j.append("run_started", json!({}))?;
        write(root, &mut j, "a", "one");
        write(root, &mut j, "b", "new");
        write(root, &mut j, "a", "two");
        let legacy = write(root, &mut j, "a", "three");
        j.append("run_finished", json!({}))?;
        fs::write(root.join("a"), "two")?;
        j.append(
            "rollback_completed",
            json!({"target_seq":legacy,"reason":"completed"}),
        )?;
        drop(j);
        assert_eq!(attempt(root), Ok(()));
        let h = verify(root.join("journal"))?;
        assert_eq!(h[h.len() - 2]["target_seq"], start);
        assert_eq!(fs::read_to_string(root.join("a"))?, "original");
        assert!(!root.join("b").exists());
        assert_eq!(attempt(root), Ok(()));
        assert!(!root.join("a").exists());
        assert!(attempt(root).is_err());
        Ok(())
    }

    #[test]
    fn rejects_missing_intermediate_blob_and_user_edits_before_any_undo() -> Result<()> {
        for conflict in ["missing", "during", "after"] {
            let dir = tempfile::tempdir()?;
            let root = dir.path();
            let mut j = Journal::open(root.join("journal"), "original")?;
            j.append("run_started", json!({}))?;
            write(root, &mut j, "a", "one");
            if conflict == "during" {
                fs::write(root.join("a"), "user")?;
            }
            write(root, &mut j, "a", "two");
            write(root, &mut j, "b", "new");
            j.append("run_finished", json!({}))?;
            drop(j);
            if conflict == "missing" {
                fs::remove_file(
                    root.join("store")
                        .join(format!("{:x}", Sha256::digest(b"one"))),
                )?;
            }
            if conflict == "after" {
                fs::write(root.join("a"), "user")?;
            }
            assert!(attempt(root).is_err(), "{conflict}");
            assert_eq!(
                fs::read_to_string(root.join("a"))?,
                if conflict == "after" { "user" } else { "two" }
            );
            assert_eq!(fs::read_to_string(root.join("b"))?, "new");
            if conflict == "after" {
                fs::write(root.join("a"), "two")?;
                assert_eq!(attempt(root), Ok(()));
            }
        }
        Ok(())
    }
}
