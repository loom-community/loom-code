//! LOOM policy decisions (spec/policy-semantics.md, M0).
//!
//! Every validated action resolves to exactly one of [`Decision::Allow`],
//! [`Decision::Deny`], or [`Decision::RequireApproval`]. Deny rules are
//! monotonic: they may only tighten a decision, never grant or weaken one.
//! Approval identity is `(action name, SHA-256(canonical JSON(args)))` and is
//! checked only after argument validation.

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::canonical::canonical_hash;

/// The three possible policy outcomes for a validated action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Allow,
    Deny,
    RequireApproval,
}

/// Runtime mode restrictions. `Explore` and `DontAsk` are read-only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Default,
    Explore,
    DontAsk,
}

/// Portable approval identity: `(name, sha256(canonical_json(args)))`.
///
/// Any argument change, including `side_effect`, yields a different identity.
pub fn approval_identity(name: &str, args: &Value) -> Result<(String, String)> {
    ensure!(!name.is_empty(), "action name must not be empty");
    ensure!(args.is_object(), "tool args must be a JSON object");
    Ok((name.to_string(), canonical_hash(args)))
}

/// Resolve a validated action under the spec decision order.
///
/// 1. Validate action shape and tool arguments (invalid actions never enter policy).
/// 2. Apply deny rules; a match returns `deny`.
/// 3. Apply mode restrictions (`explore`/`dont_ask` are read-only).
/// 4. Match exact approval identity; a match returns `allow`.
/// 5. An unapproved `side_effect=external` returns `require_approval`.
/// 6. Otherwise return `allow`.
pub fn decide(
    name: &str,
    args: &Value,
    mode: Mode,
    deny_rule: bool,
    approvals: &[(String, String)],
) -> Result<Decision> {
    // Step 1: validation.
    ensure!(!name.is_empty(), "action name must not be empty");
    let object = args
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("tool args must be a JSON object"))?;
    let side_effect = match object.get("side_effect") {
        None => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(_) => anyhow::bail!("side_effect must be a string when present"),
    };

    // Step 2: deny rules are terminal and cannot be lifted by approval.
    if deny_rule {
        return Ok(Decision::Deny);
    }

    // Step 3: read-only modes deny anything that is not absent/read.
    if matches!(mode, Mode::Explore | Mode::DontAsk) && !matches!(side_effect, None | Some("read"))
    {
        return Ok(Decision::Deny);
    }

    // Step 4: exact approval identity.
    if !approvals.is_empty() && approvals.contains(&approval_identity(name, args)?) {
        return Ok(Decision::Allow);
    }

    // Step 5: unapproved external side effect needs approval.
    if side_effect == Some("external") {
        return Ok(Decision::RequireApproval);
    }

    // Step 6: default allow.
    Ok(Decision::Allow)
}

/// Read-only exploration entry point used by the runtime.
///
/// Equivalent to [`decide`] in [`Mode::Explore`] with no approvals: only absent
/// or `read` side effects are allowed, and a deny rule is terminal.
pub fn explore(name: &str, args: &Value, deny: bool) -> Result<Decision> {
    decide(name, args, Mode::Explore, deny, &[])
}

/// Orchestration-time tightening from tool metadata (spec step 7).
///
/// `requires_approval=true` turns an `allow` into `require_approval`; it never
/// weakens a `deny` and never removes an existing approval requirement.
pub fn tighten(decision: Decision, requires_approval: bool) -> Decision {
    match decision {
        Decision::Allow if requires_approval => Decision::RequireApproval,
        other => other,
    }
}
