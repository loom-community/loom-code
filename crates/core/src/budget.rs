use serde::Deserialize;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Limits {
    pub steps: Option<u64>,
    pub tokens: Option<u64>,
    pub cost: Option<f64>,
    pub wall_s: Option<f64>,
    pub per_tool: HashMap<String, u64>,
}

#[derive(Debug)]
pub struct Budget {
    limits: Limits,
    start: Instant,
    steps: u64,
    tokens: u64,
    cost: f64,
    calls: HashMap<String, u64>,
}

impl Budget {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            start: Instant::now(),
            steps: 0,
            tokens: 0,
            cost: 0.0,
            calls: HashMap::new(),
        }
    }

    fn count(&self, name: &str) -> u64 {
        self.calls.get(name).copied().unwrap_or_default()
    }

    /// Check all applicable limits before charging either counter.
    pub fn reserve(&mut self, tool: Option<&str>) -> Result<(), &'static str> {
        self.check()?;
        if self.limits.steps.is_some_and(|limit| self.steps >= limit) {
            return Err("steps");
        }
        if let Some(name) = tool {
            let used = self.count(name);
            if self
                .limits
                .per_tool
                .get(name)
                .is_some_and(|&limit| used >= limit)
            {
                return Err("per_tool");
            }
            self.calls.insert(name.to_owned(), used.saturating_add(1));
        }
        self.steps = self.steps.saturating_add(1);
        Ok(())
    }

    /// Completed work is charged even when it takes the run over budget.
    pub fn settle(&mut self, input: u64, output: u64, cost: f64) -> Result<(), &'static str> {
        self.tokens = self.tokens.saturating_add(input).saturating_add(output);
        self.cost += cost.max(0.0);
        self.check()
    }

    pub fn check(&self) -> Result<(), &'static str> {
        if self.remaining() == Some(Duration::ZERO) {
            return Err("wall_s");
        }
        if self.limits.tokens.is_some_and(|limit| self.tokens >= limit) {
            return Err("tokens");
        }
        if self.limits.cost.is_some_and(|limit| self.cost >= limit) {
            return Err("cost");
        }
        Ok(())
    }

    pub fn remaining(&self) -> Option<Duration> {
        self.limits.wall_s.map(|seconds| {
            Duration::try_from_secs_f64(seconds.max(0.0))
                .unwrap_or(Duration::MAX)
                .saturating_sub(self.start.elapsed())
        })
    }

    pub fn amount(&self, resource: &str, tool: Option<&str>) -> f64 {
        match resource {
            "steps" => self.steps as f64,
            "tokens" => self.tokens as f64,
            "cost" => self.cost,
            "wall_s" => self.start.elapsed().as_secs_f64(),
            "per_tool" => tool.map_or(0.0, |name| self.count(name) as f64),
            _ => 0.0,
        }
    }

    pub fn percent(&self) -> u8 {
        fn ratio(used: f64, limit: f64) -> u8 {
            if used >= limit {
                100
            } else {
                (used / limit * 100.0) as u8
            }
        }
        let limits = &self.limits;
        let mut peak = limits
            .steps
            .map_or(0, |n| ratio(self.steps as f64, n as f64));
        if let Some(n) = limits.tokens {
            peak = peak.max(ratio(self.tokens as f64, n as f64));
        }
        if let Some(n) = limits.cost {
            peak = peak.max(ratio(self.cost, n));
        }
        if let Some(n) = limits.wall_s {
            peak = peak.max(ratio(self.start.elapsed().as_secs_f64(), n));
        }
        for (name, &n) in &limits.per_tool {
            peak = peak.max(ratio(self.count(name) as f64, n as f64));
        }
        peak
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cost_warns_at_eighty_and_stops_at_limit() {
        let mut b = Budget::new(Limits {
            cost: Some(5.0),
            ..Limits::default()
        });
        b.settle(1, 1, 4.0).unwrap();
        assert_eq!(b.percent(), 80);
        assert_eq!(b.settle(0, 1, 1.0), Err("cost"));
        assert_eq!(b.reserve(None), Err("cost"));
    }

    #[test]
    fn expired_wall_blocks_dispatch() {
        let mut b = Budget::new(Limits {
            wall_s: Some(0.0),
            ..Limits::default()
        });
        assert_eq!(b.remaining(), Some(Duration::ZERO));
        assert_eq!(b.reserve(None), Err("wall_s"));
        assert_eq!(b.amount("steps", None), 0.0);
    }
    #[test]
    fn reserves_a_step_and_records_the_named_tool() {
        let mut budget = Budget::new(Limits {
            steps: Some(1),
            per_tool: HashMap::from([("read".into(), 1)]),
            ..Limits::default()
        });
        assert_eq!(budget.reserve(Some("read")), Ok(()));
        assert_eq!(budget.amount("steps", None), 1.0);
        assert_eq!(budget.amount("per_tool", Some("read")), 1.0);
        assert_eq!(budget.percent(), 100);
        assert_eq!(budget.reserve(Some("other")), Err("steps"));
        assert_eq!(budget.amount("per_tool", Some("other")), 0.0);
    }

    #[test]
    fn rejected_reservation_does_not_record_any_usage() {
        let mut budget = Budget::new(Limits {
            steps: Some(2),
            per_tool: HashMap::from([("read".into(), 0)]),
            ..Limits::default()
        });
        assert_eq!(budget.reserve(Some("read")), Err("per_tool"));
        assert_eq!(budget.amount("steps", None), 0.0);
        assert_eq!(budget.amount("per_tool", Some("read")), 0.0);
        assert_eq!(budget.reserve(None), Ok(()));
    }

    #[test]
    fn settle_allows_overshoot_then_check_stops_execution() {
        let mut budget = Budget::new(Limits {
            tokens: Some(10),
            cost: Some(0.02),
            ..Limits::default()
        });
        assert_eq!(budget.settle(8, 4, 0.03), Err("tokens"));
        assert_eq!(budget.amount("tokens", None), 12.0);
        assert_eq!(budget.check(), Err("tokens"));
        assert_eq!(budget.reserve(None), Err("tokens"));
    }

    #[test]
    fn remaining_reports_wall_time_until_the_limit() {
        let budget = Budget::new(Limits {
            wall_s: Some(60.0),
            ..Limits::default()
        });
        assert!(budget.remaining().unwrap() <= Duration::from_secs(60));
        assert!(budget.remaining().unwrap() > Duration::from_secs(59));
        assert_eq!(Budget::new(Limits::default()).remaining(), None);
    }

    #[test]
    fn missing_limits_deserialize_as_unbounded() {
        let limits: Limits = serde_json::from_str(r#"{"steps":2}"#).unwrap();
        assert_eq!(limits.steps, Some(2));
        assert_eq!(limits.tokens, None);
        assert_eq!(limits.cost, None);
        assert_eq!(limits.wall_s, None);
        assert!(limits.per_tool.is_empty());
    }

    #[test]
    fn unknown_resources_have_no_usage() {
        let budget = Budget::new(Limits::default());
        assert_eq!(budget.amount("unknown", None), 0.0);
        assert_eq!(budget.amount("per_tool", None), 0.0);
        assert_eq!(budget.percent(), 0);
    }
}
