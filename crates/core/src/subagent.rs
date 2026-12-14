//! M3 subagent core: role-scoped tool sets, git linked-worktree isolation,
//! parent/child association, child budget allocation and approval escalation.
//!
//! Pure data/API module: the parent agent loop owns dispatch, the approval
//! channel and the budget ledger; this module only decides and records.

use crate::budget::{Budget, Limits};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const READ_TOOLS: &[&str] = &[
    "read_file",
    "glob",
    "grep",
    "git_status",
    "git_diff",
    "git_log",
];
const IMPLEMENTER_TOOLS: &[&str] = &[
    "read_file",
    "glob",
    "grep",
    "git_status",
    "git_diff",
    "git_log",
    "edit_file",
    "write_file",
    "apply_patch",
    "run_command",
    "git_commit",
];

/// Subagent roles. `Explore` and `Reviewer` are read-only; `Implementer`
/// may write, but only inside its own git linked worktree and only with
/// approvals escalated to the parent session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Explore,
    Implementer,
    Reviewer,
}

impl Role {
    pub fn allows_tool(self, tool: &str) -> bool {
        self.tools().contains(&tool)
    }

    pub fn tools(self) -> &'static [&'static str] {
        match self {
            Self::Explore | Self::Reviewer => READ_TOOLS,
            Self::Implementer => IMPLEMENTER_TOOLS,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubagentError {
    /// A child tried to grant its own approval.
    SelfApproval,
    /// The tool is outside the role's narrowed set.
    ToolNotAllowed,
    /// The implementer path is not a valid linked worktree of the parent repo.
    NotLinkedWorktree,
    /// Allocation or usage exceeds the parent budget.
    BudgetExceeded,
    /// Missing/invalid parent-child association or arguments.
    InvalidAssociation,
}

impl std::fmt::Display for SubagentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for SubagentError {}

/// An approval the parent session must decide; identity is the exact M2
/// `(tool, canonical-args-hash)` pair, never a wildcard.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub child_id: String,
    pub parent_id: String,
    pub role: Role,
    pub tool: String,
    pub args: Value,
    pub identity: (String, String),
}

/// Where a validated child tool call goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApprovalRoute {
    /// Read-only tool inside the role set: no approval needed.
    NotRequired,
    /// Mutating tool: forward to the parent session's approval channel.
    Escalate(ApprovalRequest),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SubagentSpec {
    child_id: String,
    parent_id: String,
    pub role: Role,
}

impl SubagentSpec {
    pub fn new(child_id: impl Into<String>, parent_id: impl Into<String>, role: Role) -> Self {
        Self {
            child_id: child_id.into(),
            parent_id: parent_id.into(),
            role,
        }
    }

    pub fn child_id(&self) -> &str {
        &self.child_id
    }

    pub fn parent_id(&self) -> &str {
        &self.parent_id
    }

    /// Route a tool call: reads pass, implementer writes escalate to the
    /// parent with an exact approval identity, everything else is refused.
    pub fn approval_route(&self, tool: &str, args: &Value) -> Result<ApprovalRoute, SubagentError> {
        if self.child_id.is_empty() || self.parent_id.is_empty() || self.child_id == self.parent_id
        {
            return Err(SubagentError::InvalidAssociation);
        }
        if !self.role.allows_tool(tool) {
            return Err(SubagentError::ToolNotAllowed);
        }
        if READ_TOOLS.contains(&tool) {
            return Ok(ApprovalRoute::NotRequired);
        }
        let identity = crate::policy::approval_identity(tool, args)
            .map_err(|_| SubagentError::InvalidAssociation)?;
        Ok(ApprovalRoute::Escalate(ApprovalRequest {
            child_id: self.child_id.clone(),
            parent_id: self.parent_id.clone(),
            role: self.role,
            tool: tool.to_owned(),
            args: args.clone(),
            identity,
        }))
    }

    /// Children can never approve anything, including their own requests.
    pub fn self_approve(&self, _request: &ApprovalRequest) -> Result<(), SubagentError> {
        Err(SubagentError::SelfApproval)
    }

    /// An implementer may only run in `path` when it is a valid git linked
    /// worktree whose common repository is exactly `parent_root`.
    pub fn validate_worktree(&self, parent_root: &Path, path: &Path) -> Result<(), SubagentError> {
        if self.role != Role::Implementer {
            return Ok(());
        }
        Worktree::validate_linked(parent_root, path)
    }
}

/// A git linked worktree owned by one child, tied to the parent repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worktree {
    path: PathBuf,
    parent: PathBuf,
    child_id: String,
}

impl Worktree {
    /// Create a real git linked worktree of `parent` at `path` for the child.
    /// The child directory must be independent of the parent working tree.
    pub fn create(
        parent: &Path,
        path: PathBuf,
        child_id: impl Into<String>,
    ) -> Result<Self, SubagentError> {
        let child_id = child_id.into();
        if child_id.is_empty() {
            return Err(SubagentError::InvalidAssociation);
        }
        let repo = git2::Repository::open(parent).map_err(|_| SubagentError::NotLinkedWorktree)?;
        let parent_root = canonical(repo.workdir().ok_or(SubagentError::NotLinkedWorktree)?)?;
        if canonical(parent)? != parent_root {
            return Err(SubagentError::NotLinkedWorktree);
        }
        if path.starts_with(&parent_root) {
            return Err(SubagentError::NotLinkedWorktree);
        }
        let mut opts = git2::WorktreeAddOptions::new();
        opts.lock(false);
        repo.worktree(&child_id, &path, Some(&opts))
            .map_err(|_| SubagentError::NotLinkedWorktree)?;
        Self::validate_linked(&parent_root, &path)?;
        Ok(Self {
            path: canonical(&path)?,
            parent: parent_root,
            child_id,
        })
    }

    /// Verify `path` is a valid linked worktree whose common repository is
    /// exactly `parent_root` (both compared as canonical paths).
    pub fn validate_linked(parent_root: &Path, path: &Path) -> Result<(), SubagentError> {
        let parent_root = canonical(parent_root)?;
        let path = canonical(path)?;
        if path == parent_root || path.starts_with(&parent_root) {
            return Err(SubagentError::NotLinkedWorktree);
        }
        let repo = git2::Repository::open(&path).map_err(|_| SubagentError::NotLinkedWorktree)?;
        let wt = git2::Worktree::open_from_repository(&repo)
            .map_err(|_| SubagentError::NotLinkedWorktree)?;
        wt.validate()
            .map_err(|_| SubagentError::NotLinkedWorktree)?;
        let workdir = canonical(repo.workdir().ok_or(SubagentError::NotLinkedWorktree)?)?;
        if workdir != path {
            return Err(SubagentError::NotLinkedWorktree);
        }
        // Same common repository: the linked worktree's commondir must be
        // exactly the parent root's git directory.
        let common = canonical(repo.commondir())?;
        if common != canonical(&parent_root.join(".git"))? {
            return Err(SubagentError::NotLinkedWorktree);
        }
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn parent(&self) -> &Path {
        &self.parent
    }

    pub fn child_id(&self) -> &str {
        &self.child_id
    }
}

fn canonical(path: &Path) -> Result<PathBuf, SubagentError> {
    path.canonicalize()
        .map_err(|_| SubagentError::NotLinkedWorktree)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChildBudgetState {
    Reserved,
    Settled,
    Released,
}

/// A budget carved out of the parent's [`Limits`]. Every dimension must fit
/// inside the parent's; usage is metered by a real [`Budget`] so the parent
/// loop can reserve steps and settle tokens/cost with M2 semantics.
#[derive(Debug)]
pub struct ChildBudget {
    child_id: String,
    parent_id: String,
    limits: Limits,
    budget: Budget,
    state: ChildBudgetState,
    returned_steps: u64,
}

impl ChildBudget {
    /// Allocate `child` limits from `parent`; refuses any dimension that is
    /// larger than, or unbounded against, a bounded parent dimension.
    pub fn allocate(
        child_id: impl Into<String>,
        parent_id: impl Into<String>,
        parent: &Limits,
        child: Limits,
    ) -> Result<Self, SubagentError> {
        let fits = |c: Option<u64>, p: Option<u64>| match (c, p) {
            (_, None) => true,
            (Some(c), Some(p)) => c <= p,
            (None, Some(_)) => false,
        };
        let ok = fits(child.steps, parent.steps)
            && fits(child.tokens, parent.tokens)
            && match (child.cost, parent.cost) {
                (_, None) => true,
                (Some(c), Some(p)) => c <= p,
                (None, Some(_)) => false,
            }
            && match (child.wall_s, parent.wall_s) {
                (_, None) => true,
                (Some(c), Some(p)) => c <= p,
                (None, Some(_)) => false,
            }
            && child
                .per_tool
                .iter()
                .all(|(tool, &n)| parent.per_tool.get(tool).is_none_or(|&p| n <= p));
        if !ok {
            return Err(SubagentError::BudgetExceeded);
        }
        Ok(Self {
            child_id: child_id.into(),
            parent_id: parent_id.into(),
            budget: Budget::new(clone_limits(&child)),
            limits: child,
            state: ChildBudgetState::Reserved,
            returned_steps: 0,
        })
    }

    pub fn child_id(&self) -> &str {
        &self.child_id
    }

    pub fn parent_id(&self) -> &str {
        &self.parent_id
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    pub fn state(&self) -> ChildBudgetState {
        self.state
    }

    /// Reserve one step (and optionally a named tool call), M2 semantics.
    pub fn reserve(&mut self, tool: Option<&str>) -> Result<(), SubagentError> {
        if self.state != ChildBudgetState::Reserved {
            return Err(SubagentError::BudgetExceeded);
        }
        self.budget
            .reserve(tool)
            .map_err(|_| SubagentError::BudgetExceeded)
    }

    /// Settle completed usage; overshoot is still charged, then reported.
    pub fn settle(&mut self, input: u64, output: u64, cost: f64) -> Result<(), SubagentError> {
        if self.state != ChildBudgetState::Reserved {
            return Err(SubagentError::BudgetExceeded);
        }
        let result = self.budget.settle(input, output, cost);
        self.state = ChildBudgetState::Settled;
        result.map_err(|_| SubagentError::BudgetExceeded)
    }

    /// Release the allocation back to the parent; returns unused steps.
    /// Idempotent: a second release returns 0.
    pub fn release(&mut self) -> u64 {
        if self.state == ChildBudgetState::Released {
            return 0;
        }
        let used = self.budget.amount("steps", None) as u64;
        self.returned_steps = self.limits.steps.map_or(0, |n| n.saturating_sub(used));
        self.state = ChildBudgetState::Released;
        self.returned_steps
    }

    /// Journal payload for `subagent_budget_allocated|settled|released`.
    pub fn event(&self, kind: &str) -> Value {
        json!({
            "kind": kind,
            "child_id": self.child_id,
            "parent_id": self.parent_id,
            "state": self.state,
            "limits": {
                "steps": self.limits.steps,
                "tokens": self.limits.tokens,
                "cost": self.limits.cost,
                "wall_s": self.limits.wall_s,
                "per_tool": self.limits.per_tool,
            },
            "steps_used": self.budget.amount("steps", None) as u64,
            "tokens": self.budget.amount("tokens", None) as u64,
            "cost": self.budget.amount("cost", None),
            "returned_steps": self.returned_steps,
        })
    }
}

fn clone_limits(limits: &Limits) -> Limits {
    Limits {
        steps: limits.steps,
        tokens: limits.tokens,
        cost: limits.cost,
        wall_s: limits.wall_s,
        per_tool: limits.per_tool.clone(),
    }
}
