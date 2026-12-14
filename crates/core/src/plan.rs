//! Structured execution plans and their path approval boundary.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Component, Path};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum PlanStatus {
    #[default]
    Pending,
    Approved,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlanStep {
    pub description: String,
    pub files: Vec<String>,
    pub risk: String,
}

impl PlanStep {
    pub fn new<I, S>(description: impl Into<String>, files: I, risk: impl Into<String>) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            description: description.into(),
            files: files.into_iter().map(Into::into).collect(),
            risk: risk.into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Plan {
    pub plan_id: String,
    pub steps: Vec<PlanStep>,
    #[serde(default)]
    pub status: PlanStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathDecision {
    Allowed,
    RequiresReapproval,
}

impl Plan {
    pub fn from_value(value: &Value) -> Result<Self, &'static str> {
        let candidate = value.get("plan").unwrap_or(value);
        let steps = candidate
            .get("steps")
            .and_then(Value::as_array)
            .ok_or("missing plan steps")?;
        if steps.is_empty() {
            return Err("empty plan");
        }
        let mut parsed = Vec::with_capacity(steps.len());
        for step in steps {
            let description = step
                .get("description")
                .and_then(Value::as_str)
                .ok_or("missing plan description")?;
            let risk = step
                .get("risk")
                .and_then(Value::as_str)
                .ok_or("missing plan risk")?;
            let files = step
                .get("files")
                .and_then(Value::as_array)
                .ok_or("missing plan files")?
                .iter()
                .map(|v| v.as_str().map(str::to_owned).ok_or("invalid plan file"))
                .collect::<Result<Vec<_>, _>>()?;
            parsed.push(PlanStep::new(description, files, risk));
        }
        Ok(Self::new(
            candidate
                .get("plan_id")
                .and_then(Value::as_str)
                .unwrap_or("plan-generated"),
            parsed,
        ))
    }

    pub fn from_text(text: &str) -> Result<Self, &'static str> {
        let trimmed = text.trim();
        if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
            return Self::from_value(&value);
        }
        let fenced = trimmed
            .strip_prefix("```json")
            .or_else(|| trimmed.strip_prefix("```"))
            .and_then(|body| body.strip_suffix("```"))
            .ok_or("plan is not JSON")?;
        let value = serde_json::from_str::<Value>(fenced.trim()).map_err(|_| "plan is not JSON")?;
        Self::from_value(&value)
    }
    pub fn new(plan_id: impl Into<String>, steps: Vec<PlanStep>) -> Self {
        Self {
            plan_id: plan_id.into(),
            steps,
            status: PlanStatus::Pending,
        }
    }

    pub fn draft(steps: Vec<PlanStep>) -> Self {
        Self::new(uuid::Uuid::new_v4().to_string(), steps)
    }

    pub fn approve(&mut self) -> Result<(), &'static str> {
        if self.status == PlanStatus::Approved {
            return Err("plan already approved");
        }
        self.status = PlanStatus::Approved;
        Ok(())
    }

    /// An approved plan returns the runtime to the normal default mode.
    pub fn is_default(&self) -> bool {
        self.status == PlanStatus::Approved
    }

    pub fn check_path(&self, path: impl AsRef<Path>) -> PathDecision {
        let path = path.as_ref();
        if self.status != PlanStatus::Approved || !safe_relative(path) {
            return PathDecision::RequiresReapproval;
        }
        let candidate = path.to_string_lossy();
        if self
            .steps
            .iter()
            .flat_map(|step| step.files.iter())
            .any(|allowed| allowed == candidate.as_ref())
        {
            PathDecision::Allowed
        } else {
            PathDecision::RequiresReapproval
        }
    }

    pub fn requires_reapproval(&self, path: impl AsRef<Path>) -> bool {
        self.check_path(path) == PathDecision::RequiresReapproval
    }
}

fn safe_relative(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}
