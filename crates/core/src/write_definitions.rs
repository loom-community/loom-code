use serde_json::{Value, json};

pub fn definitions() -> Vec<Value> {
    fn def(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
        json!({"type":"function","function":{"name":name,"description":description,"parameters":{"type":"object","properties":properties,"required":required,"additionalProperties":false}}})
    }
    vec![
        def(
            "edit_file",
            "Replace one unique literal match in a project-relative text file; requires approval.",
            json!({"path":{"type":"string"},"old":{"type":"string"},"new":{"type":"string"}}),
            &["path", "old", "new"],
        ),
        def(
            "write_file",
            "Create or replace a project-relative UTF-8 text file; overwrite must be explicit; requires approval.",
            json!({"path":{"type":"string"},"content":{"type":"string"},"overwrite":{"type":"boolean"}}),
            &["path", "content", "overwrite"],
        ),
        def(
            "apply_patch",
            "Apply a complete-file unified diff with -1,N +1,M hunk, files must already exist; requires approval.",
            json!({"patch":{"type":"string"}}),
            &["patch"],
        ),
        def(
            "run_command",
            "Run approved argv without shell, up to 30s. Allowed: cargo test, echo, git status/diff/log, git add -- <one safe file>. Stage edits explicitly before git_commit. OS sandbox availability is platform dependent.",
            json!({"argv":{"type":"array","items":{"type":"string"}},"cwd":{"type":"string"},"timeout_s":{"type":"integer","minimum":1,"maximum":30}}),
            &["argv"],
        ),
        def(
            "git_commit",
            "Commit only staged changes with a single-line message; never pushes; requires approval.",
            json!({"message":{"type":"string"}}),
            &["message"],
        ),
    ]
}
