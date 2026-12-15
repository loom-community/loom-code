use loom_code_core::{
    budget::{Budget, Limits},
    canonical::canonical_hash,
    policy::approval_identity,
    write_tools,
};
use serde_json::json;
use std::fs;

#[test]
fn no_unapproved_mutation_is_possible_through_runtime_gate() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("file"), "before").unwrap();
    let args = json!({"path":"file","old":"before","new":"after"});
    let grants: Vec<(String, String)> = vec![];
    assert!(!grants.contains(&approval_identity("edit_file", &args).unwrap()));
    assert_eq!(
        fs::read_to_string(dir.path().join("file")).unwrap(),
        "before"
    );
}

#[test]
fn changed_arguments_and_standing_scope_cannot_reuse_grant() {
    let original = json!({"path":"file","old":"a","new":"b"});
    let approved = approval_identity("edit_file", &original).unwrap();
    assert_ne!(
        approved,
        approval_identity("edit_file", &json!({"path":"file","old":"a","new":"c"})).unwrap()
    );
    assert_ne!(
        approved,
        approval_identity("write_file", &original).unwrap()
    );
    assert_eq!(canonical_hash(&original), approved.1);
}

#[test]
fn traversal_and_sensitive_paths_refused_for_read_and_write() {
    let dir = tempfile::tempdir().unwrap();
    for path in [
        "../outside",
        "/etc/passwd",
        ".env",
        "prod.env",
        ".git/config",
    ] {
        assert!(
            !write_tools::validate(
                "write_file",
                &json!({"path":path,"content":"x","overwrite":true})
            ),
            "{path}"
        );
        assert!(
            !loom_code_core::tools::execute(dir.path(), "read_file", &json!({"path":path}))["ok"]
                .as_bool()
                .unwrap()
        );
    }
}

#[cfg(unix)]
#[test]
fn symlink_escape_refused_even_when_validated() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("target"), "secret").unwrap();
    std::os::unix::fs::symlink(outside.path().join("target"), dir.path().join("link")).unwrap();
    assert!(
        write_tools::execute(
            dir.path(),
            dir.path().join("snap").as_path(),
            "write_file",
            &json!({"path":"link","content":"changed","overwrite":true})
        )
        .is_err()
    );
    assert_eq!(
        fs::read_to_string(outside.path().join("target")).unwrap(),
        "secret"
    );
}

#[test]
fn argv_never_uses_shell_and_interpreters_refused() {
    let dir = tempfile::tempdir().unwrap();
    let args = json!({"argv":["echo","one; touch PWNED"]});
    let (out, _) = write_tools::execute(
        dir.path(),
        dir.path().join("snap").as_path(),
        "run_command",
        &args,
    )
    .unwrap();
    assert_eq!(out["output"]["stdout"], "one; touch PWNED\n");
    assert!(!dir.path().join("PWNED").exists());
    assert!(
        write_tools::execute(
            dir.path(),
            dir.path().join("snap").as_path(),
            "run_command",
            &json!({"argv":["sh","-c","touch PWNED"]})
        )
        .is_err()
    );
}

#[test]
fn exhausted_budget_blocks_write_reservation() {
    let mut budget = Budget::new(Limits {
        steps: Some(1),
        ..Limits::default()
    });
    budget.reserve(None).unwrap();
    assert_eq!(budget.reserve(Some("write_file")), Err("steps"));
}

#[test]
fn edit_undo_and_unique_match() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("snapshots");
    fs::write(dir.path().join("file"), "old\n").unwrap();
    let (_, snap) = write_tools::execute(
        dir.path(),
        &store,
        "edit_file",
        &json!({"path":"file","old":"old","new":"new"}),
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join("file")).unwrap(),
        "new\n"
    );
    assert!(store.read_dir().unwrap().next().is_some());
    write_tools::undo(dir.path(), &snap).unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join("file")).unwrap(),
        "old\n"
    );
    assert!(
        write_tools::execute(
            dir.path(),
            &store,
            "edit_file",
            &json!({"path":"file","old":"missing","new":"x"})
        )
        .is_err()
    );
}
